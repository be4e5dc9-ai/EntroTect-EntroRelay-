use crate::native::{atomic_write, conversation_dir};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const RESUME_BUDGET: usize = 750_000;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Session {
    id: String,
    title: String,
    cwd: String,
    created_at: u64,
    updated_at: u64,
    source: String,
    revision: u64,
}

pub fn storage(root: &Path, request: &Value) -> io::Result<Value> {
    let id = request["id"]
        .as_str()
        .ok_or_else(|| invalid("缺少对话 ID"))?;
    let action = request["action"].as_str().unwrap_or_default();
    if action == "save" {
        let archive = request["archive"]
            .as_array()
            .ok_or_else(|| invalid("缺少对话归档"))?;
        let retained = request["retained"].as_array().map(Vec::as_slice);
        return save_snapshot(
            root,
            id,
            request["session"].clone(),
            archive,
            retained,
            &request["exportedAt"],
        );
    }
    #[cfg(feature = "zcode")]
    if action == "snapshotZcode" {
        let session: Session = serde_json::from_value(request["session"].clone())?;
        let database = zcode_database(root, id)?;
        let (archive, retained) = crate::zcode::relay_snapshot(&database, &session.id)
            .map_err(|error| io::Error::other(error.to_string()))?;
        return save(
            root,
            id,
            &session,
            &archive,
            Some(&retained),
            &request["exportedAt"],
        );
    }
    #[cfg(feature = "deepseek")]
    if action == "snapshotDeepseek" {
        let session: Session = serde_json::from_value(request["session"].clone())?;
        let directory = deepseek_directory(root, id, &session.cwd, false)?;
        let (archive, retained) =
            crate::deepseek::read(&directory, &session.id, session.created_at)?;
        return save(
            root,
            id,
            &session,
            &archive,
            Some(&retained),
            &request["exportedAt"],
        );
    }
    // The stored path may predate a move of the app-data folder. Resolve its
    // filename only inside this conversation's own context directory.
    let file = match locate(root, id, request["file"].as_str().unwrap_or_default()) {
        Ok(file) => file,
        Err(error) if action == "locate" && error.kind() == io::ErrorKind::NotFound => {
            return Ok(Value::Null);
        }
        Err(error) => return Err(error),
    };
    if action == "locate" {
        return Ok(json!(file.to_string_lossy()));
    }
    let document: Value = serde_json::from_reader(BufReader::new(File::open(file)?))?;
    validate(&document)?;
    match action {
        "read" => Ok(document),
        "entries" => {
            let resume = request["view"] != "archive";
            Ok(Value::Array(entries(&document, resume)?))
        }
        "agentEntries" => Ok(Value::Array(transfer(&document, false)?)),
        "views" | "agentViews" => {
            let retained = if action == "agentViews" {
                transfer(&document, false)?
            } else {
                entries(&document, true)?
            };
            Ok(Value::Object(Map::from_iter([
                ("archive".into(), Value::Array(entries(&document, false)?)),
                ("retained".into(), Value::Array(retained)),
            ])))
        }
        "bundle" => bundle(&document),
        #[cfg(feature = "zcode")]
        "seedZcode" => {
            let database = zcode_database(root, id)?;
            crate::zcode::relay_seed(&database, request["seed"].clone(), &bundle(&document)?)
                .map_err(|error| io::Error::other(error.to_string()))
        }
        #[cfg(feature = "deepseek")]
        "seedDeepseek" => {
            let workspace = request["workspace"]
                .as_str()
                .ok_or_else(|| invalid("缺少项目路径"))?;
            let created = request["createdAt"]
                .as_u64()
                .ok_or_else(|| invalid("缺少对话创建时间"))?;
            let context = bundle(&document)?;
            let directory = deepseek_directory(root, id, workspace, true)?;
            let source = root_session(&document)?["source"]
                .as_str()
                .unwrap_or("entrotect");
            crate::deepseek::seed(&directory, workspace, source, created, &context)
        }
        _ => Err(invalid("无效的上下文操作")),
    }
}

// The host already owns the history. Avoid cloning it into a JSON request.
pub fn save_snapshot(
    root: &Path,
    id: &str,
    session: Value,
    archive: &[Value],
    retained: Option<&[Value]>,
    exported_at: &Value,
) -> io::Result<Value> {
    save(
        root,
        id,
        &serde_json::from_value(session)?,
        archive,
        retained,
        exported_at,
    )
}

fn save(
    root: &Path,
    id: &str,
    session: &Session,
    archive: &[Value],
    retained: Option<&[Value]>,
    exported_at: &Value,
) -> io::Result<Value> {
    let file = directory(root, id, "context", true)?.join(format!(
        "revision-{}-{}.entrotect.json",
        session.revision,
        Uuid::new_v4()
    ));
    let document = snapshot(session, archive, retained, exported_at)?;
    atomic_write(&file, |out| {
        let mut writer = BufWriter::with_capacity(64 * 1024, out);
        serde_json::to_writer(&mut writer, &document)?;
        writer.flush()
    })?;
    Ok(json!(file.to_string_lossy()))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn directory(root: &Path, id: &str, subdir: &str, create: bool) -> io::Result<PathBuf> {
    // Validate the legacy conversation identifier before traversing the profile.
    conversation_dir(root, id)?;
    let mut dir = root.canonicalize()?;
    for name in ["conversations", id].into_iter().chain(subdir.split('/')) {
        let next = dir.join(name);
        if create {
            match fs::create_dir(&next) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        let actual = next.canonicalize()?;
        if actual.parent() != Some(dir.as_path()) || !actual.is_dir() {
            return Err(invalid("上下文不在应用的对话目录中"));
        }
        dir = actual;
    }
    Ok(dir)
}

fn locate(root: &Path, id: &str, path: &str) -> io::Result<PathBuf> {
    let name = Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| name.ends_with(".entrotect.json") || name.ends_with(".hbridge.json"))
        .ok_or_else(|| invalid("统一上下文文件无效"))?;
    let dir = directory(root, id, "context", false)?;
    let actual = dir.join(name).canonicalize()?;
    if actual.parent() != Some(dir.as_path()) || !actual.is_file() {
        return Err(invalid("上下文不在应用的对话目录中"));
    }
    Ok(actual)
}

#[cfg(feature = "zcode")]
fn zcode_database(root: &Path, id: &str) -> io::Result<PathBuf> {
    let dir = directory(root, id, "native/zcode", false)?;
    let file = dir.join("db.sqlite").canonicalize()?;
    if file.parent() != Some(dir.as_path()) || !file.is_file() {
        return Err(invalid("ZCode 数据库不在应用的对话目录中"));
    }
    Ok(file)
}

fn snapshot(
    session: &Session,
    archive: &[Value],
    retained: Option<&[Value]>,
    exported_at: &Value,
) -> io::Result<Value> {
    let retained = retained.filter(|rows| *rows != archive);
    let archive = events(archive, session.created_at);
    let resume = retained
        .map(|rows| events(rows, session.created_at))
        .filter(|rows| rows != &archive);
    let mut payload = json!({
        "root_session_id": session.id,
        "sessions": [{
            "source": session.source, "id": session.id, "title": session.title, "cwd": session.cwd,
            "agent_preset": null, "parent_session": null, "origin": null,
            "created_ms": session.created_at, "updated_ms": session.updated_at,
            "events": null, "resume_events": null
        }]
    });
    // The earlier writer sorted keys before hashing. Preserve the checksum and
    // envelope so previous builds can read a snapshot written by the Rust host.
    payload["sessions"][0]["events"] = Value::Array(archive);
    if let Some(resume) = resume {
        payload["sessions"][0]["resume_events"] = Value::Array(resume);
    }
    let mut doc = json!({
        "format":"entrotect-context","version":1,"exported_at":exported_at,
        "sha256":checksum(&payload)?
    });
    doc["payload"] = payload;
    Ok(doc)
}

struct Sorted<'a>(&'a Value);

impl Serialize for Sorted<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Object(fields) => {
                let mut items: Vec<_> = fields.iter().collect();
                items.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
                serializer.collect_map(items.into_iter().map(|(k, v)| (k, Sorted(v))))
            }
            Value::Array(items) => serializer.collect_seq(items.iter().map(Sorted)),
            v => v.serialize(serializer),
        }
    }
}

fn checksum(payload: &Value) -> io::Result<String> {
    let mut digest = Sha256::new();
    serde_json::to_writer(&mut digest, &Sorted(payload))?;
    Ok(format!("{:x}", digest.finalize()))
}

fn validate(document: &Value) -> io::Result<()> {
    if document["format"] == "entrotect-context" {
        if document["version"] != 1 {
            return Err(invalid("不支持此版本的统一上下文"));
        }
        if document["sha256"] != checksum(&document["payload"])? {
            return Err(invalid("统一上下文校验失败，已停止转换并保留原会话"));
        }
    }
    let session = root_session(document)?;
    if !session["events"].is_array()
        || !(session["resume_events"].is_null() || session["resume_events"].is_array())
    {
        return Err(invalid("统一上下文的归档或续聊记录无效"));
    }
    Ok(())
}

fn event(time: u64, kind: Value) -> Value {
    json!({"time_ms":time,"kind":kind})
}

fn events(entries: &[Value], created_at: u64) -> Vec<Value> {
    let mut rows = Vec::new();
    let mut running = false;
    let mut last = created_at;
    let mut reason = "completed";
    let end = |reason: &str| json!({"TurnEnd":{"reason":reason}});
    for entry in entries {
        if entry["text"].as_str().is_some_and(empty) {
            continue;
        }
        let time = entry["time"].as_u64().unwrap_or(created_at);
        if entry["role"] == "user" || !running {
            if running {
                rows.push(event(last, end(reason)));
            }
            reason = "completed";
            rows.push(event(time, json!("TurnStart")));
            running = true;
        }
        last = time;
        if let Some(s) = entry["turnStatus"].as_str() {
            reason = s;
        }
        if let Some(role) = entry["role"].as_str() {
            let user = role == "user";
            rows.push(event(
                time,
                json!({"Message":{
                    "role":if user {"User"} else {"Assistant"},
                    "text":entry["text"],"source_kind":user.then_some("user")
                }}),
            ));
        } else if entry["kind"] == "reasoning" {
            rows.push(event(time, json!({"Reasoning":{"text":entry["text"]}})));
        } else {
            rows.push(event(
                time,
                json!({"ToolCall":{
                    "call_id":entry["callId"],"name":entry["name"],"arguments":entry["arguments"],"status":entry["status"]
                }}),
            ));
            if let Some(output) = entry.get("output") {
                last = entry["endedAt"].as_u64().unwrap_or(time);
                rows.push(event(
                    last,
                    json!({"ToolResult":{"call_id":entry["callId"],"text":output}}),
                ));
            }
        }
    }
    if running {
        rows.push(event(last, end(reason)));
    }
    rows
}

pub(crate) fn empty(text: &str) -> bool {
    text.trim_matches(|ch: char| ch.is_whitespace() || ch == '\u{feff}')
        .is_empty()
}

pub(crate) fn portable_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        Value::Array(parts) if parts.iter().all(|part| part["text"].is_string()) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        value => value.to_string(),
    }
}

pub(crate) fn completed_tool(entry: &Value, seen: &mut HashSet<String>) -> bool {
    entry["kind"] == "tool"
        && entry.get("output").is_some()
        && entry["callId"]
            .as_str()
            .is_some_and(|id| seen.insert(id.to_owned()))
}

fn root_session(document: &Value) -> io::Result<&Value> {
    let payload = &document["payload"];
    let id = payload["root_session_id"]
        .as_str()
        .ok_or_else(|| invalid("统一上下文缺少主会话"))?;
    payload["sessions"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == id))
        .ok_or_else(|| invalid("统一上下文缺少主会话"))
}

#[cfg(feature = "deepseek")]
fn deepseek_directory(root: &Path, id: &str, workspace: &str, create: bool) -> io::Result<PathBuf> {
    let key = crate::deepseek::project_key(workspace);
    directory(root, id, &format!("native/deepseek/sessions/{key}"), create)
}

fn entries(document: &Value, resume: bool) -> io::Result<Vec<Value>> {
    let session = root_session(document)?;
    let rows = if resume {
        session["resume_events"].as_array()
    } else {
        None
    }
    .or_else(|| session["events"].as_array())
    .ok_or_else(|| invalid("统一上下文缺少对话记录"))?;
    let mut result = Vec::<Value>::new();
    let mut calls = HashMap::new();
    let mut ids = HashSet::new();
    let mut turn_start = 0;
    let created = session["created_ms"].as_u64().unwrap_or_default();
    for row in rows {
        let time = row["time_ms"]
            .as_u64()
            .filter(|time| *time != 0)
            .unwrap_or(created);
        let kind = &row["kind"];
        if kind == "TurnStart" {
            turn_start = result.len();
            calls.clear();
        }
        if let Some(reason) = kind["TurnEnd"]["reason"]
            .as_str()
            .filter(|s| *s != "completed")
        {
            if let Some(last) = result[turn_start..].last_mut() {
                last["turnStatus"] = json!(reason);
            }
        }
        let message = &kind["Message"];
        let source = message["source_kind"].as_str().unwrap_or_default();
        if let Some(text) = message["text"].as_str().filter(|text| !empty(text)) {
            let entry = match source {
                "system_reminder" | "system-prompt" | "runtime-context" | "skill-catalog"
                | "time-context" | "timeline_event" | "context-import" => None,
                "compact_summary" | "compact-summary" => Some(
                    json!({"role":"assistant","text":format!("之前的会话摘要\n{text}"),"time":time}),
                ),
                _ if message["role"] == "User" || source == "user_prompt" => {
                    Some(json!({"role":"user","text":text,"time":time}))
                }
                _ if message["role"] == "Assistant" => {
                    Some(json!({"role":"assistant","text":text,"time":time}))
                }
                _ => None,
            };
            result.extend(entry);
        }
        let call = &kind["ToolCall"];
        if let (Some(id), Some(name)) = (
            call["call_id"].as_str().filter(|s| !s.is_empty()),
            call["name"].as_str().filter(|s| !s.is_empty()),
        ) {
            calls.insert(id, result.len());
            let mut unique = id.to_owned();
            let mut n = result.len();
            while !ids.insert(unique.clone()) {
                unique = format!("er_{n}_{:x}", Sha256::digest(id.as_bytes()))[..32].to_owned();
                n += 1;
            }
            let mut tool = json!({"kind":"tool","callId":unique,"name":name,"arguments":call["arguments"].as_str().unwrap_or("{}"),"time":time});
            if let Some(status) = call["status"].as_str() {
                tool["status"] = json!(status);
            }
            result.push(tool);
        }
        let reply = &kind["ToolResult"];
        if let (Some(id), Some(output)) = (reply["call_id"].as_str(), reply["text"].as_str()) {
            if let Some(index) = calls.get(id) {
                result[*index]["output"] = json!(output);
                result[*index]["endedAt"] = json!(time);
            }
        }
        if let Some(reasoning) = kind["Reasoning"]["text"]
            .as_str()
            .filter(|text| !empty(text))
        {
            result.push(json!({"kind":"reasoning","text":reasoning,"time":time}));
        }
    }
    Ok(result)
}

fn text_size(value: &Value) -> usize {
    value
        .as_str()
        .map(|s| s.encode_utf16().count())
        .unwrap_or_default()
}

fn resume_size(items: &[Value]) -> usize {
    items
        .iter()
        .map(|item| {
            if let Some(text) = item.get("text") {
                text_size(text)
            } else {
                text_size(&item["name"])
                    + text_size(&item["arguments"])
                    + text_size(&item["output"])
            }
        })
        .sum()
}

fn shorten(value: &Value) -> Option<String> {
    let text = value.as_str()?;
    if text.encode_utf16().count() <= 8_000 {
        return None;
    }
    // Use UTF-16 units as before, keeping whole characters at cut points.
    let mut width = 0;
    let end = text
        .char_indices()
        .find(|(_, ch)| {
            width += ch.len_utf16();
            width > 5_500
        })
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    let mut width = 0;
    let start = text
        .char_indices()
        .rev()
        .find(|(_, ch)| {
            width += ch.len_utf16();
            width > 2_400
        })
        .map(|(i, ch)| i + ch.len_utf8())
        .unwrap_or(0);
    Some(format!(
        "{}\n[EntroTect 已缩短历史输出]\n{}",
        &text[..end],
        &text[start..]
    ))
}

fn transfer(document: &Value, include_reasoning: bool) -> io::Result<Vec<Value>> {
    let mut seen = HashSet::new();
    let mut retained: Vec<_> = entries(document, true)?
        .into_iter()
        .filter(|entry| {
            entry.get("role").is_some()
                || (include_reasoning && entry["kind"] == "reasoning")
                || completed_tool(entry, &mut seen)
        })
        .collect();
    if resume_size(&retained) > RESUME_BUDGET {
        for entry in &mut retained {
            if entry["kind"] == "reasoning" {
                if let Some(text) = shorten(&entry["text"]) {
                    entry["text"] = json!(text);
                }
            } else if entry["kind"] == "tool" {
                if let Some(arguments) = shorten(&entry["arguments"]) {
                    entry["arguments"] = json!(json!({"shortened":arguments}).to_string());
                }
                if let Some(output) = shorten(&entry["output"]) {
                    entry["output"] = json!(output);
                }
            }
        }
        if resume_size(&retained) > RESUME_BUDGET {
            return Err(invalid(
                "续聊上下文超过目标 Harness 的安全上限。请先在当前会话压缩上下文，再切换。",
            ));
        }
    }
    Ok(retained)
}

fn bundle(document: &Value) -> io::Result<Value> {
    let retained = transfer(document, true)?;
    let archive = entries(document, false)?;
    // Value equality ignores object key order, like the fields produced above.
    let separate = archive != retained;
    Ok(Value::Object(Map::from_iter([
        ("archive".into(), Value::Array(archive)),
        ("retained".into(), Value::Array(retained)),
        ("separate".into(), json!(separate)),
    ])))
}
