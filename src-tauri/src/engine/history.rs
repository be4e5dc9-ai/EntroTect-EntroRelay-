use super::{
    common::*,
    rpc::{Command, OPEN_TIMEOUT},
    runtime::{open_code_model, Connection, Runtime},
};
use anyhow::{anyhow, bail, Context, Result};
use entrotect_core::native;
use rusqlite::{params, Connection as Database, OpenFlags, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub struct History {
    pub archive: Vec<Value>,
    pub retained: Vec<Value>,
    pub reports: Vec<Value>,
    pub checkpoint: Value,
    pub turn: Option<i64>,
    pub last_prompt: Option<(String, i64)>,
    pub busy: bool,
    pub opaque: bool,
}

pub fn portable_text(value: &Value) -> String {
    if let Some(value) = value.as_str() {
        value.into()
    } else if value.is_null() {
        String::new()
    } else if value.is_array() && rows(value).iter().all(|part| part["text"].is_string()) {
        rows(value)
            .iter()
            .map(|part| text(&part["text"]))
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        value.to_string()
    }
}

pub fn completed(entries: &[Value]) -> Vec<&Value> {
    let mut calls = HashSet::new();
    entries
        .iter()
        .filter(|entry| {
            entry.get("role").is_some()
                || (entry["kind"] == "tool"
                    && entry.get("output").is_some()
                    && calls.insert(text(&entry["callId"])))
        })
        .collect()
}

fn arguments(entry: &Value) -> Value {
    serde_json::from_str::<Value>(text(&entry["arguments"]))
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({"input":entry["arguments"]}))
}

fn fingerprint(value: &impl serde::Serialize) -> Result<String> {
    let mut digest = Sha256::new();
    serde_json::to_writer(&mut digest, value)?;
    Ok(format!("{:x}", digest.finalize()))
}

fn canonical(value: &Value) -> Value {
    match value {
        Value::Array(items) => json!(items.iter().map(canonical).collect::<Vec<_>>()),
        Value::Object(entries) => {
            let mut names: Vec<_> = entries.keys().collect();
            names.sort_unstable();
            Value::Object(
                names
                    .into_iter()
                    .map(|name| (name.clone(), canonical(&value[name])))
                    .collect(),
            )
        }
        _ => value.clone(),
    }
}

pub fn prefix_matches(old: &[&Value], new: &[&Value]) -> bool {
    if old.len() != new.len() {
        return false;
    }
    let describe = |entries: &[&Value]| {
        let messages = entries
            .iter()
            .filter(|row| row["role"].is_string())
            .map(|row| json!([row["role"], row["text"]]))
            .collect::<Vec<_>>();
        let mut tools = entries
            .iter()
            .filter(|row| row["kind"] == "tool")
            .map(|row| {
                json!([
                    row["callId"],
                    row["name"],
                    canonical(&arguments(row)),
                    row["output"]
                ])
                .to_string()
            })
            .collect::<Vec<_>>();
        tools.sort_unstable();
        (messages, tools)
    };
    describe(old) == describe(new)
}

pub fn same_content(current: &[Value], saved: &[Value]) -> bool {
    fn entry(row: &Value) -> Value {
        if row["kind"] == "tool" {
            json!([
                "tool",
                row["callId"],
                row["name"],
                canonical(&arguments(row)),
                row["output"]
            ])
        } else {
            json!([row.get("role").unwrap_or(&row["kind"]), row["text"]])
        }
    }
    current.len() == saved.len() && current.iter().zip(saved).all(|(a, b)| entry(a) == entry(b))
}

fn codex_item(entries: &mut Vec<Value>, calls: &mut HashMap<String, usize>, item: &Value, at: i64) {
    match text(&item["type"]) {
        "message" if matches!(text(&item["role"]), "user" | "assistant") => {
            let value = rows(&item["content"])
                .iter()
                .filter(|block| {
                    matches!(text(&block["type"]), "input_text" | "output_text" | "text")
                })
                .map(|block| text(&block["text"]))
                .collect::<Vec<_>>()
                .join("\n");
            let value_trim = value.trim();
            let system = item["role"] == "user"
                && ["environment_context", "user_instructions"]
                    .iter()
                    .any(|tag| {
                        value_trim.starts_with(&format!("<{tag}>"))
                            && value_trim.ends_with(&format!("</{tag}>"))
                    });
            if !value_trim.is_empty() && !system {
                entries.push(json!({"role":item["role"],"text":value,"time":at}));
            }
        }
        "function_call" | "custom_tool_call" => {
            if let (Some(id), Some(name)) = (nonempty(&item["call_id"]), nonempty(&item["name"])) {
                let args = portable_text(item.get("arguments").unwrap_or(&item["input"]));
                calls.insert(id.into(), entries.len());
                entries.push(
                    json!({"kind":"tool","callId":id,"name":name,"arguments":args,"time":at}),
                );
            }
        }
        "function_call_output" | "custom_tool_call_output" => {
            if let Some(index) = calls
                .get(text(&item["call_id"]))
                .copied()
                .filter(|_| !item["output"].is_null())
            {
                entries[index]["output"] = json!(portable_text(&item["output"]));
                entries[index]["endedAt"] = json!(at);
            }
        }
        "reasoning" => {
            let value = portable_text(&item["summary"]);
            if !value.trim().is_empty() {
                entries.push(json!({"kind":"reasoning","text":value,"time":at}));
            }
        }
        _ => {}
    }
}

pub async fn codex_read(client: &Connection, id: &str) -> Result<History> {
    let result = client
        .rpc
        .request(
            "thread/read",
            json!({"threadId":id}),
            Duration::from_secs(15),
        )
        .await?;
    let thread = &result["thread"];
    let path = PathBuf::from(field(thread, "path")?);
    if thread["id"] != id || !path.is_absolute() {
        bail!("Codex 尚未保存此会话");
    }
    let root = fs::canonicalize(&client.location)?;
    let file = fs::canonicalize(path)?;
    if !file.starts_with(&root) || file.extension().is_none_or(|ext| ext != "jsonl") {
        bail!("Codex 返回了会话目录以外的路径");
    }
    let raw = fs::read_to_string(file)?;
    let mut history = History::default();
    let mut archive_calls = HashMap::new();
    let mut retained_calls = HashMap::new();
    for line in raw.lines().filter(|line| !line.trim().is_empty()) {
        let row: Value = serde_json::from_str(line)?;
        let time = chrono::DateTime::parse_from_rfc3339(text(&row["timestamp"]))
            .map(|value| value.timestamp_millis())
            .unwrap_or_default();
        let item = &row["payload"];
        match text(&row["type"]) {
            "response_item" => {
                codex_item(&mut history.archive, &mut archive_calls, item, time);
                codex_item(&mut history.retained, &mut retained_calls, item, time);
            }
            "compacted" => {
                history.opaque = item["encrypted_content"].is_string()
                    || rows(&item["replacement_history"])
                        .iter()
                        .any(|i| i["encrypted_content"].is_string() && i["type"] == "compaction");
                retained_calls.clear();
                history.retained.clear();
                if let Some(replacement) = item["replacement_history"].as_array() {
                    for item in replacement {
                        codex_item(&mut history.retained, &mut retained_calls, item, time);
                    }
                }
                if history.retained.is_empty() {
                    if let Some(message) = nonempty(&item["message"]) {
                        history.retained.push(json!({"role":"assistant","text":format!("之前的会话摘要\n{message}"),"time":time}));
                    } else if !history.opaque {
                        bail!("Codex 压缩记录缺少可恢复的摘要");
                    }
                }
            }
            _ => {}
        }
    }
    history.checkpoint = json!({"version":format!("{:x}",Sha256::digest(raw.as_bytes())),"content":fingerprint(&[&history.archive,&history.retained])?});
    Ok(history)
}

pub async fn codex_seed(
    connection: &Connection,
    cwd: &str,
    title: &str,
    entries: &[Value],
    model: Option<&str>,
) -> Result<String> {
    if entries.is_empty() {
        bail!("没有可导入 Codex 的上下文");
    }
    connection.ensure_account().await?;
    let agent = connection.agent.as_ref().context("Codex 尚未就绪")?;
    let session = agent.open(cwd, None, model).await?;
    let id = field(&session, "id")?;
    codex_inject(connection, id, entries).await?;
    connection
        .rpc
        .request(
            "thread/name/set",
            json!({"threadId":id,"name":title}),
            Duration::from_secs(15),
        )
        .await?;
    Ok(id.to_owned())
}

pub async fn codex_inject(connection: &Connection, id: &str, entries: &[Value]) -> Result<()> {
    let mut items = Vec::new();
    for entry in completed(entries) {
        if let Some(role) = nonempty(&entry["role"]) {
            items.push(json!({"type":"message","role":role,"content":[{"type":if role=="user"{"input_text"}else{"output_text"},"text":entry["text"]}]}));
        } else {
            items.push(json!({"type":"function_call","call_id":entry["callId"],"name":entry["name"],"arguments":arguments(entry).to_string()}));
            items.push(json!({"type":"function_call_output","call_id":entry["callId"],"output":entry["output"]}));
        }
    }
    connection
        .rpc
        .request(
            "thread/inject_items",
            json!({"threadId":id,"items":items}),
            OPEN_TIMEOUT,
        )
        .await?;
    Ok(())
}

fn kimi_bucket(workspace: &str) -> String {
    let normalized = workspace.replace('\\', "/");
    let normalized = normalized.trim_end_matches('/');
    let name = normalized
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut slug = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || "._-".contains(ch) {
            slug.push(ch);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-');
    let slug = slug
        .get(..slug.len().min(40))
        .unwrap_or(slug)
        .trim_end_matches('-');
    let slug = if ["", ".", ".."].contains(&slug) {
        "workspace"
    } else {
        slug
    };
    let hash = format!("{:x}", Sha256::digest(normalized.as_bytes()));
    format!("wd_{slug}_{}", &hash[..12])
}

fn kimi_directory(home: &Path, cwd: &str, id: &str) -> Result<PathBuf> {
    if id.is_empty()
        || id.len() > 120
        || !id
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"_-".contains(&ch))
    {
        bail!("Kimi Code 会话 ID 无效");
    }
    let root = fs::canonicalize(home)?.join("sessions");
    let implicit = kimi_bucket(cwd);
    let find = |bucket: &str| -> Result<Option<PathBuf>> {
        let path = root.join(bucket).join(id);
        match fs::canonicalize(&path) {
            Ok(real) if real == path => Ok(Some(real)),
            Ok(_) => bail!("Kimi Code 会话不在预期的历史目录中"),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    };
    if let Some(path) = find(&implicit)? {
        return Ok(path);
    }
    let mut matches = Vec::new();
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !entry.file_type()?.is_dir()
            || name == implicit
            || (!name.starts_with("wm_") && !name.starts_with("wd_"))
        {
            continue;
        }
        if let Some(found) = find(&name)? {
            matches.push(found);
        }
    }
    if matches.len() > 1 {
        bail!("Kimi Code 历史目录包含重复的会话 ID");
    }
    matches.pop().context("找不到 Kimi Code 会话目录")
}

// Native compaction counts messages, not text/tool blocks. Keep ranges into the
// archive so a later tool result is visible without replaying discarded turns.
enum KimiSlot {
    Message {
        user: bool,
        entries: std::ops::Range<usize>,
    },
    Summary(Value),
    Hidden,
}

impl KimiSlot {
    fn compact(active: &mut Vec<Self>, record: &Value, at: i64) -> Result<()> {
        // contextSummary may include runtime instructions and local log paths.
        let summary = &record["summary"];
        let legacy = portable_text(&summary["content"]);
        let content = nonempty(summary)
            .or_else(|| (!legacy.trim().is_empty()).then_some(legacy.as_str()))
            .or_else(|| nonempty(&record["contextSummary"]))
            .context("Kimi Code 压缩记录缺少可恢复的摘要")?;
        let marker = Self::Summary(
            json!({"role":"assistant","text":format!("之前的会话摘要\n{content}"),"time":at}),
        );
        if let Some(count) = record["keptUserMessageCount"].as_u64() {
            active.retain(|v| matches!(v, Self::Message { user: true, .. }));
            let keep = active.len().min(count as usize);
            let head = keep.min(record["keptHeadUserMessageCount"].as_u64().unwrap_or(0) as usize);
            active.drain(head..active.len() - (keep - head));
            active.push(marker);
        } else {
            let count = record["compactedCount"]
                .as_u64()
                .or_else(|| record["count"].as_u64())
                .context("Kimi Code 压缩记录缺少消息边界")?;
            active.splice(..active.len().min(count as usize), [marker]);
        }
        Ok(())
    }

    fn undo(active: &mut Vec<Self>, mut turns: u64) {
        while turns > 0 {
            match active.last() {
                None | Some(Self::Summary(_)) => break,
                Some(Self::Message { user: true, .. }) => turns -= 1,
                _ => {}
            }
            active.pop();
        }
    }
}

// Kimi acknowledges /compact before the summary is durable. Observe only
// records appended after this command, including writes split across polls.
pub async fn kimi_tail(home: &Path, cwd: &str, id: &str) -> Result<tokio::fs::File> {
    use tokio::io::AsyncSeekExt;
    let path = kimi_directory(home, cwd, id)?.join("agents/main/wire.jsonl");
    let mut file = tokio::fs::File::open(path).await?;
    file.seek(io::SeekFrom::End(0)).await?;
    Ok(file)
}

pub async fn wait_kimi_summary(file: tokio::fs::File) -> Result<()> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let mut started = false;
    let mut applied = false;
    let begin = tokio::time::Instant::now();
    loop {
        let size = reader.read_until(b'\n', &mut line).await?;
        if size == 0 {
            if !started && begin.elapsed() >= Duration::from_secs(5) {
                bail!("Kimi Code 未开始压缩，已保留之前的上下文");
            }
            if begin.elapsed() >= Duration::from_secs(180) {
                bail!("等待 Kimi Code 保存压缩摘要超时，已保留之前的上下文");
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
            continue;
        }
        if line.last() != Some(&b'\n') {
            continue;
        }
        if !line.iter().all(u8::is_ascii_whitespace) {
            let event: Value = serde_json::from_slice(&line)?;
            if nonempty(&event["agentId"]).is_none_or(|v| v == "main") {
                match text(&event["type"]) {
                    "full_compaction.begin" => started = true,
                    "full_compaction.cancel" => bail!("Kimi Code 压缩已取消"),
                    "context.apply_compaction" if !started => return Ok(()),
                    "context.apply_compaction" => applied = true,
                    "full_compaction.complete" if applied => return Ok(()),
                    "full_compaction.complete" => bail!("Kimi Code 压缩结束但未保存摘要"),
                    _ => {}
                }
            }
        }
        line.clear();
    }
}

// Kimi 2.5 also persisted an assistant message after each step. A single
// session may span upgrades, so prefer those records only in their own turns.
fn kimi_legacy_turns(wire: &str) -> HashSet<usize> {
    let mut legacy = HashSet::new();
    if !wire.contains("agent.message.appended") {
        return legacy;
    }
    let mut turn = 0;
    for line in wire
        .lines()
        .filter(|s| s.contains("turn.prompt") || s.contains("agent.message.appended"))
    {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if nonempty(&row["agentId"]).is_some_and(|agent| agent != "main") {
            continue;
        }
        if row["type"] == "turn.prompt" && row["agentId"] == "main" {
            turn += 1;
        } else if row["type"] == "agent.message.appended"
            && row["message"]["message"]["role"] == "assistant"
        {
            legacy.insert(turn);
        }
    }
    legacy
}

#[derive(Default)]
struct KimiStep {
    id: String,
    parts: Vec<Value>,
    calls: Vec<Value>,
    results: HashMap<String, (Value, i64)>,
}

impl KimiStep {
    // Only seal complete steps. Never turn partial stream data into a reply.
    fn accept(&mut self, event: &Value, time: i64) -> Option<Value> {
        let kind = text(&event["type"]);
        if kind == "step.begin" {
            *self = Self {
                id: nonempty(&event["uuid"])?.into(),
                ..Self::default()
            };
            return None;
        }
        let id = nonempty(&event["stepUuid"]).or_else(|| nonempty(&event["uuid"]))?;
        if id != self.id {
            return None;
        }
        match kind {
            "content.part" => self.parts.push(event["part"].clone()),
            "tool.call" => self.calls.push(json!({
                "id":event["toolCallId"],"name":event["name"],
                "arguments":event.get("argsRaw").filter(|v|!v.is_null()).unwrap_or(&event["args"])
            })),
            "tool.result" => {
                self.results.insert(
                    nonempty(&event["toolCallId"])?.into(),
                    (event["result"].clone(), time),
                );
            }
            "step.end" => {
                self.id.clear();
                return Some(
                    json!({"role":"assistant","content":std::mem::take(&mut self.parts),
                    "toolCalls":std::mem::take(&mut self.calls)}),
                );
            }
            _ => {}
        }
        None
    }
}

fn kimi_tool_output(row: &mut Value, result: &Value, time: i64) {
    let content = result.get("output").unwrap_or(&result["content"]);
    let parts: Vec<_> = rows(content)
        .iter()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .collect();
    row["output"] = if parts.is_empty() {
        json!(portable_text(content))
    } else {
        json!(parts.join("\n"))
    };
    row["endedAt"] = json!(time);
    if result["isError"] == true || result["is_error"] == true {
        row["status"] = json!("error");
    }
}

pub fn kimi_read(home: &Path, cwd: &str, id: &str) -> Result<History> {
    let directory = kimi_directory(home, cwd, id)?;
    let raw = optional_file(&directory.join("state.json"))?
        .or(optional_file(&directory.join("session-meta/state.json"))?)
        .context("Kimi Code 尚未保存会话状态")?;
    let state: Value = serde_json::from_str(&raw)?;
    if state["id"] != id || state["version"] != 2 {
        bail!("Kimi Code 会话元数据版本不兼容");
    }
    let wire = fs::read_to_string(directory.join("agents/main/wire.jsonl"))?;
    let mut result = History::default();
    let mut at = state["createdAt"].as_i64().unwrap_or_default();
    let mut turn = -1;
    let mut prompt = None;
    let mut calls = HashMap::new();
    let mut users = HashSet::new();
    let mut active = Vec::new();
    let legacy = kimi_legacy_turns(&wire);
    let mut ordinal = 0;
    let mut step = KimiStep::default();
    for record in wire.lines().filter(|row| !row.trim().is_empty()) {
        let record: Value = serde_json::from_str(record)?;
        if nonempty(&record["agentId"]).is_some_and(|agent| agent != "main") {
            continue;
        }
        if let Some(id) = record["turnId"].as_i64() {
            turn = turn.max(id);
        }
        match text(&record["type"]) {
            "context.apply_compaction" | "context.clear" | "context.undo" => {
                calls.clear();
                step = KimiStep::default();
                match text(&record["type"]) {
                    "context.clear" => active.clear(),
                    "context.undo" => {
                        KimiSlot::undo(&mut active, record["count"].as_u64().unwrap_or(0))
                    }
                    _ => KimiSlot::compact(
                        &mut active,
                        &record,
                        record["time"].as_i64().unwrap_or(at),
                    )?,
                }
                continue;
            }
            "turn.prompt" if record["agentId"] == "main" => {
                ordinal += 1;
                step = KimiStep::default();
                result.busy = true;
                if let Some(time) = record["time"].as_i64() {
                    at = time;
                }
                prompt = Some(portable_text(&record["input"]));
            }
            "turn.ended" if record["agentId"] == "main" => {
                result.busy = false;
                if let (Some(prompt), Some(id)) = (&prompt, record["turnId"].as_i64()) {
                    result.last_prompt = Some((prompt.clone(), id));
                }
            }
            "context.append_loop_event"
                if record["agentId"] == "main" && record["event"]["type"] == "step.end" =>
            {
                let event = &record["event"];
                let id = nonempty(&event["stepUuid"]).or_else(|| nonempty(&event["uuid"]));
                let turn_id = event["turnId"]
                    .as_i64()
                    .or_else(|| text(&event["turnId"]).parse().ok());
                if let (Some(id), Some(turn_id), Some(tokens)) = (
                    id,
                    turn_id,
                    token_count(
                        &event["usage"],
                        &["inputOther", "output"],
                        &["inputCacheRead", "inputCacheCreation"],
                    ),
                ) {
                    result.reports.push(
                        json!({"id":id,"turn":turn_id,"tokens":tokens,"time":record["time"],
                            "output":event["usage"]["output"],"input": event["usage"]["output"].as_u64().and_then(|out|tokens.checked_sub(out)),
                            "cached":event["usage"]["inputCacheRead"]}),
                    );
                }
            }
            _ => {}
        }
        let time = record["time"].as_i64().unwrap_or(at);
        let assembled;
        let message = match text(&record["type"]) {
            "context.append_loop_event" if !legacy.contains(&ordinal) => {
                let event = &record["event"];
                if event["type"] == "tool.result" {
                    if let Some(&index) = calls.get(text(&event["toolCallId"])) {
                        kimi_tool_output(&mut result.archive[index], &event["result"], time);
                        active.push(KimiSlot::Hidden);
                        continue;
                    }
                }
                let Some(message) = step.accept(event, time) else {
                    continue;
                };
                assembled = message;
                &assembled
            }
            "agent.message.appended" => &record["message"]["message"],
            "context.append_message" => &record["message"],
            _ => continue,
        };
        let meta = &record["message"]["meta"];
        if message["role"] == "user" {
            // Kimi 2.5 emits both the persisted input and a display event.
            if nonempty(&meta["userMessageId"])
                .or_else(|| nonempty(&message["id"]))
                .is_some_and(|id| !users.insert(id.to_owned()))
            {
                continue;
            }
            if message["origin"]["kind"] == "injection" || meta["origin"]["kind"] == "injection" {
                active.push(KimiSlot::Hidden);
                continue;
            }
        }
        let blocks = rows(&message["content"]);
        let values = blocks
            .iter()
            .filter(|part| part["type"] == "text")
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>();
        let value = values.join("\n");
        if message["role"] == "tool" {
            active.push(KimiSlot::Hidden);
            if let Some(&index) = calls.get(text(&message["toolCallId"])) {
                kimi_tool_output(&mut result.archive[index], message, time);
            }
            continue;
        }
        if !matches!(text(&message["role"]), "user" | "assistant") {
            continue;
        }
        let start = result.archive.len();
        let thought = blocks
            .iter()
            .filter(|part| part["type"] == "think")
            .filter_map(|part| nonempty(&part["think"]))
            .collect::<Vec<_>>()
            .join("\n");
        if !thought.is_empty() {
            result
                .archive
                .push(json!({"kind":"reasoning","text":thought,"time":time}));
        }
        if !value.trim().is_empty() {
            result
                .archive
                .push(json!({"role":message["role"],"text":value,"time":time}));
        }
        if message["role"] == "assistant" {
            for call in rows(&message["toolCalls"]) {
                let definition = call.get("function").unwrap_or(call);
                if let (Some(id), Some(name)) =
                    (nonempty(&call["id"]), nonempty(&definition["name"]))
                {
                    calls.insert(id.to_owned(), result.archive.len());
                    result.archive.push(json!({"kind":"tool","callId":id,"name":name,"arguments":portable_text(&definition["arguments"]),"time":time}));
                }
            }
        }
        active.push(KimiSlot::Message {
            user: message["role"] == "user",
            entries: start..result.archive.len(),
        });
        if record["type"] == "context.append_loop_event" {
            for (id, (output, at)) in step.results.drain() {
                if let Some(&index) = calls.get(&id) {
                    kimi_tool_output(&mut result.archive[index], &output, at);
                    active.push(KimiSlot::Hidden);
                }
            }
        }
    }
    let mut version = Sha256::new();
    version.update(raw.as_bytes());
    version.update([0]);
    version.update(wire.as_bytes());
    result.turn = Some(turn);
    for slot in active {
        match slot {
            KimiSlot::Message { entries, .. } => {
                result.retained.extend_from_slice(&result.archive[entries])
            }
            KimiSlot::Summary(entry) => result.retained.push(entry),
            KimiSlot::Hidden => {}
        }
    }
    result.checkpoint = json!({"version":format!("{:x}",version.finalize()),"content":fingerprint(&[&result.archive,&result.retained])?,"turnId":turn});
    Ok(result)
}

pub async fn kimi_checkpoint(
    home: &Path,
    cwd: &str,
    id: &str,
    expected: Option<(&str, i64)>,
) -> Result<History> {
    let mut error = None;
    for _ in 0..20 {
        match kimi_read(home, cwd, id) {
            Ok(report)
                if expected.is_none_or(|(text, after)| {
                    !report.busy
                        && report
                            .last_prompt
                            .as_ref()
                            .is_some_and(|(actual, turn)| actual == text && *turn > after)
                }) =>
            {
                return Ok(report)
            }
            Ok(_) => {}
            Err(current) => error = Some(current),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(error.unwrap_or_else(|| anyhow!("Kimi Code 尚未写完本轮原生记录，已保留之前的统一上下文")))
}

pub fn kimi_seed(home: &Path, cwd: &str, title: &str, entries: &[Value]) -> Result<String> {
    if !home.is_absolute() || !Path::new(cwd).is_absolute() || entries.is_empty() {
        bail!("Kimi Code 历史目录或上下文无效");
    }
    let id = format!("ses_{}", Uuid::new_v4());
    let parent = home.join("sessions").join(kimi_bucket(cwd));
    let directory = parent.join(&id);
    let now = now_ms();
    let mut wire = vec![json!({"type":"metadata","protocol_version":"1.0","created_at":now})];
    let mut turn = -1;
    let mut response = false;
    let mut prompt = String::new();
    let end = |turn, response, time| json!({"type":"turn.ended","agentId":"main","turnId":turn,"reason":if response{"completed"}else{"cancelled"},"time":time});
    for entry in completed(entries) {
        let user = entry["role"] == "user";
        let time = entry["time"].as_i64().unwrap_or(now);
        if user {
            prompt = text(&entry["text"]).chars().take(200).collect();
        }
        if user || turn < 0 {
            if turn >= 0 {
                wire.push(end(turn, response, time));
            }
            turn += 1;
            response = false;
            wire.push(json!({"type":"turn.prompt","agentId":"main","input":if user{json!([{"type":"text","text":entry["text"]}])}else{json!([])},
                "origin":if user{json!({"kind":"user"})}else{json!({"kind":"system_trigger","name":"imported_orphan"})},"time":time}));
        }
        if entry["role"].is_string() {
            wire.push(json!({"type":"context.append_message","message":{"role":entry["role"],"content":[{"type":"text","text":entry["text"]}],"toolCalls":[]}}));
        } else {
            wire.push(json!({"type":"context.append_message","message":{"role":"assistant","content":[],"toolCalls":[
                {"type":"function","id":entry["callId"],"function":{"name":entry["name"],"arguments":arguments(entry).to_string()}}]}}));
            wire.push(json!({"type":"context.append_message","message":{"role":"tool","content":[{"type":"text","text":entry["output"]}],
                "toolCalls":[],"isError":matches!(text(&entry["status"]),"error"|"failed"|"cancelled"|"interrupted"),"toolCallId":entry["callId"]}}));
        }
        if !user {
            response = true;
        }
    }
    if turn >= 0 {
        wire.push(end(turn, response, now));
    }
    let state = json!({"id":id,"version":2,"cwd":cwd,"createdAt":now,"updatedAt":now,"archived":false,"title":title,
        "titleKind":"generated","isCustomTitle":false,"lastPrompt":prompt,"lastTurnReason":if response{"completed"}else{"cancelled"},
        "agents":{"main":{"homedir":directory.join("agents/main"),"type":"main","parentAgentId":null}}});
    fs::create_dir_all(&parent)?;
    let staging = tempfile::Builder::new()
        .prefix(".entrotect-")
        .tempdir_in(&parent)?;
    let mut data = wire
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    data.push('\n');
    native::write_text(&staging.path().join("agents/main/wire.jsonl"), &data)?;
    native::write_json(&staging.path().join("state.json"), &state)?;
    fs::rename(staging.path(), &directory)?;
    let mut index = OpenOptions::new()
        .create(true)
        .append(true)
        .open(home.join("session_index.jsonl"))?;
    let mut row = json!({"sessionId":id,"sessionDir":directory,"workDir":cwd}).to_string();
    row.push('\n');
    index.write_all(row.as_bytes())?;
    Ok(id)
}

pub fn database(path: &Path) -> Result<Database> {
    let db = Database::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(Duration::from_secs(3))?;
    Ok(db)
}

pub fn opencode_cursor(path: &Path, id: &str) -> Result<String> {
    let db = database(path)?;
    Ok(db
        .query_row(
            "SELECT MAX(id) FROM part WHERE session_id=?1",
            params![id],
            |row| row.get::<_, Option<String>>(0),
        )?
        .unwrap_or_default())
}

pub fn opencode_read(path: &Path, id: &str) -> Result<History> {
    let mut db = database(path)?;
    let tx = db.transaction()?;
    let created = tx
        .query_row(
            "SELECT time_created FROM session WHERE id=?1",
            params![id],
            |row| row.get::<_, i64>(0),
        )
        .optional()?
        .context("OpenCode 原生会话不存在")?;
    if tx
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='session_message'",
            [],
            |_| Ok(()),
        )
        .optional()?
        .is_some()
        && tx
            .query_row(
                "SELECT 1 FROM session_message WHERE session_id=?1 LIMIT 1",
                params![id],
                |_| Ok(()),
            )
            .optional()?
            .is_some()
    {
        bail!("此 OpenCode 会话使用了更新的历史存储格式");
    }
    let mut result = History::default();
    let mut parts: HashMap<String, Vec<Value>> = HashMap::new();
    {
        let mut query = tx.prepare(
            "SELECT id,message_id,time_created,data FROM part WHERE session_id=?1 ORDER BY id",
        )?;
        let rows = query.query_map(params![id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (key, message, time, data) = row?;
            let part: Value = serde_json::from_str(&data)?;
            if part["type"] == "step-finish" {
                let usage = &part["tokens"];
                let total = token_count(usage, &["total"], &[]).or_else(|| {
                    token_count(
                        usage,
                        &["input", "output"],
                        &["reasoning", "/cache/read", "/cache/write"],
                    )
                });
                if let Some(tokens) = total {
                    result
                        .reports
                        .push(json!({"id":key,"tokens":tokens,"time":time,
                            "output":usage["output"],"input":token_count(usage,&["input"], &["/cache/read","/cache/write"]),
                            "cached":usage["cache"]["read"]}));
                }
            }
            parts.entry(message).or_default().push(part);
        }
    }
    let mut offsets = HashMap::new();
    let mut markers = HashMap::new();
    let mut compacted = None;
    let mut pruned = Vec::new();
    {
        let mut query =
            tx.prepare("SELECT id,data FROM message WHERE session_id=?1 ORDER BY time_created,id")?;
        let messages = query.query_map(params![id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in messages {
            let (message, data) = row?;
            let info: Value = serde_json::from_str(&data)?;
            let Some(parts) = parts.get(&message) else {
                continue;
            };
            let role = text(&info["role"]);
            if !matches!(role, "user" | "assistant") {
                continue;
            }
            offsets.insert(message.clone(), result.archive.len());
            if role == "user" {
                if let Some(marker) = parts.iter().find(|part| part["type"] == "compaction") {
                    let tail = nonempty(&marker["tail_start_id"])
                        .or_else(|| nonempty(&marker["tailStartID"]))
                        .map(str::to_owned);
                    markers.insert(message, (result.archive.len(), tail));
                    continue;
                }
            }
            let time = info["time"]["created"].as_i64().unwrap_or(created);
            let is_text = |part: &Value| {
                part["type"] == "text"
                    && part["ignored"] != true
                    && part["synthetic"] != true
                    && part["text"].is_string()
            };
            let text_value = parts
                .iter()
                .filter(|part| is_text(part))
                .map(|part| text(&part["text"]))
                .collect::<Vec<_>>()
                .join("\n");
            if role == "assistant" && info["summary"] == true {
                // A failed/cancelled compaction must not hide the last valid window.
                if info["error"].is_null()
                    && nonempty(&info["finish"]).is_some()
                    && !text_value.trim().is_empty()
                {
                    let (end, tail) = markers
                        .get(text(&info["parentID"]))
                        .context("OpenCode 压缩记录缺少对应的消息边界")?;
                    let start = match tail {
                        Some(id) => *offsets
                            .get(id)
                            .filter(|index| *index <= end)
                            .context("OpenCode 压缩记录缺少保留的消息")?,
                        None => *end,
                    };
                    compacted = Some((
                        start,
                        json!({"role":"assistant","text":format!("之前的会话摘要\n{text_value}"),"time":time}),
                    ));
                }
                continue;
            }
            let mut read_text = false;
            for part in parts {
                if is_text(part) && !read_text {
                    read_text = true;
                    if !text_value.trim().is_empty() {
                        result
                            .archive
                            .push(json!({"role":role,"text":text_value,"time":time}));
                    }
                }
                if part["type"] == "reasoning" {
                    if let Some(value) = nonempty(&part["text"]) {
                        result.archive.push(json!({"kind":"reasoning","text":value,
                        "time":part["time"]["start"].as_i64().unwrap_or(time)}));
                    }
                } else if part["type"] == "tool"
                    && part["callID"].is_string()
                    && part["tool"].is_string()
                {
                    let state = &part["state"];
                    if state["status"] == "completed"
                        && state["time"]["compacted"].as_u64().is_some_and(|n| n > 0)
                    {
                        pruned.push(result.archive.len());
                    }
                    let mut item = json!({"kind":"tool","callId":part["callID"],"name":part["tool"],"arguments":state["input"].to_string(),
                        "time":state["time"]["start"].as_i64().unwrap_or(time),"endedAt":state["time"]["end"]});
                    match text(&state["status"]) {
                        "completed" => item["output"] = json!(portable_text(&state["output"])),
                        "error" => {
                            item["status"] = json!("error");
                            item["output"] = json!(portable_text(&state["error"]));
                        }
                        _ => {}
                    }
                    result.archive.push(item);
                }
            }
        }
    }
    let start = if let Some((start, summary)) = compacted {
        result.retained.push(summary);
        start
    } else {
        0
    };
    let mut pruned = pruned.into_iter().filter(|i| *i >= start).peekable();
    for (index, entry) in result.archive.iter().enumerate().skip(start) {
        let mut entry = entry.clone();
        if pruned.next_if_eq(&index).is_some() {
            entry["output"] = json!("[旧工具输出已清除]");
        }
        result.retained.push(entry);
    }
    let hash = fingerprint(&[&result.archive, &result.retained])?;
    result.checkpoint = json!({"version":hash,"content":hash});
    Ok(result)
}

pub fn token_count(usage: &Value, main: &[&str], optional: &[&str]) -> Option<u64> {
    let read = |key: &str| {
        if key.starts_with('/') {
            usage.pointer(key).and_then(Value::as_u64)
        } else {
            usage[key].as_u64()
        }
    };
    let mut any = false;
    let mut total = 0u64;
    for key in main.iter().chain(optional) {
        if let Some(value) = read(key) {
            any = true;
            total = total.saturating_add(value);
        }
    }
    (any && total > 0).then_some(total)
}

fn opencode_id(kind: &str, stamp: i64) -> String {
    let bits = (stamp as u64).wrapping_mul(4096);
    let bits = if kind == "ses" { !bits } else { bits };
    let random = Uuid::new_v4().simple().to_string();
    format!(
        "{kind}_{:012x}{}",
        bits & 0x0000_ffff_ffff_ffff,
        &random[..14]
    )
}

pub async fn opencode_seed(
    runtime: &Runtime,
    workspace: &Path,
    title: &str,
    entries: &[Value],
    selected: &str,
) -> Result<String> {
    if entries.is_empty() {
        bail!("OpenCode 工作目录或上下文无效");
    }
    let location = runtime.location(Harness::Opencode, selected);
    let model = runtime.agent_model(Harness::Opencode, selected);
    let mut model = model
        .as_deref()
        .and_then(|model| open_code_model(model, ""))
        .map(|(provider, model)| (provider.to_owned(), model.to_owned()));
    if model.is_none() {
        let client = runtime
            .connect_agent(Harness::Opencode, workspace, true, selected)
            .await?;
        let detected = async {
            let agent = client.agent.as_ref().unwrap();
            let session = agent.open(file_path(workspace), None, None).await?;
            let (_, id) = agent.models(&session);
            Ok::<_, anyhow::Error>(
                id.as_deref()
                    .and_then(|model| open_code_model(model, ""))
                    .map(|(provider, model)| (provider.to_owned(), model.to_owned())),
            )
        }
        .await;
        client.rpc.close().await?;
        model = detected?;
    }
    let (provider, model) = model.context("OpenCode 尚未提供默认模型，请先在连接设置中配置")?;
    let (cli, _, _) = runtime
        .agent_command(Harness::Opencode, workspace, &location, false, selected)
        .await?;
    let code_model = json!({"providerID":provider,"modelID":model});
    let now = now_ms();
    let id = opencode_id("ses", now);
    let mut source: Vec<_> = completed(entries).into_iter().cloned().collect();
    let synthetic = source.first().is_some_and(|first| first["role"] != "user");
    if synthetic {
        source.insert(0,json!({"role":"user","text":"以下是此前对话保留下来的上下文。","time":source[0]["time"]}));
    }
    let start = now - source.len() as i64 - 1000;
    let mut parent = String::new();
    let mut messages = Vec::new();
    for (index, entry) in source.iter().enumerate() {
        let role = nonempty(&entry["role"]).unwrap_or("assistant");
        // OpenCode sorts by creation time first. Give imports increasing
        // native times even when a summary precedes an older retained tail.
        // The source timestamps remain available in the canonical archive.
        let created = start + index as i64;
        let message = opencode_id("msg", created);
        let mut info = json!({"id":message,"sessionID":id,"role":role,"agent":"build"});
        if role == "user" {
            parent = message.clone();
            info["time"] = json!({"created":created});
            info["model"] = code_model.clone();
        } else {
            info["parentID"] = json!(parent);
            info["time"] = json!({"created":created,"completed":created});
            info["mode"] = json!("build");
            info["providerID"] = json!(provider);
            info["modelID"] = json!(model);
            info["path"] = json!({"cwd":workspace,"root":workspace});
            info["cost"] = json!(0);
            info["tokens"] =
                json!({"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}});
            info["finish"] = json!("stop");
        }
        let mut part = if entry["role"].is_string() {
            json!({"type":"text","text":entry["text"]})
        } else {
            json!({"type":"tool","tool":entry["name"],"callID":entry["callId"],"state":{"status":"completed",
                "input":arguments(entry),"output":entry["output"],"title":entry["name"],"metadata":{},
                "time":{"start":created,"end":created.max(entry["endedAt"].as_i64().unwrap_or(created))}}})
        };
        if entry["kind"] == "tool"
            && matches!(
                text(&entry["status"]),
                "error" | "failed" | "cancelled" | "interrupted"
            )
        {
            let state = &mut part["state"];
            state["status"] = json!("error");
            state["error"] = entry["output"].clone();
            state.as_object_mut().unwrap().remove("output");
        }
        if synthetic && index == 0 {
            part["synthetic"] = json!(true);
        }
        part["id"] = json!(opencode_id("prt", created));
        part["sessionID"] = json!(id);
        part["messageID"] = json!(message);
        messages.push(json!({"info":info,"parts":[part]}));
    }
    let document = json!({"info":{"id":id,"slug":id,"projectID":"global","directory":workspace,"title":title,
        "version":"1.19.5","time":{"created":now,"updated":now}},"messages":messages});
    let scratch = tempfile::Builder::new()
        .prefix("entrotect-opencode-")
        .tempdir()?;
    let file = scratch.path().join("session.json");
    native::write_json(&file, &document)?;
    let output = runtime
        .opencode_database(
            &location,
            cli.executable.clone(),
            open_code_cli(cli, &["import", file_path(&file)]),
        )
        .await?;
    if !output.contains(&format!("Imported session: {id}")) {
        bail!("OpenCode 没有确认导入会话");
    }
    Ok(id)
}

async fn open_code_cli(cli: Command, args: &[&str]) -> Result<String> {
    let mut command = tokio::process::Command::new(cli.executable);
    command
        .current_dir(cli.cwd)
        .env_clear()
        .envs(cli.env)
        .arg("--pure")
        .args(args)
        .creation_flags(0x08000000)
        .kill_on_drop(true);
    let output = tokio::time::timeout(OPEN_TIMEOUT, command.output())
        .await
        .context("OpenCode 会话导入超时")??;
    if !output.status.success() {
        bail!("OpenCode 会话导入失败 ({})", output.status);
    }
    Ok(String::from_utf8(output.stdout)?)
}
