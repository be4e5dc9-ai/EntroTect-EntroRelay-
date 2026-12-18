use crate::{
    context::{completed_tool, empty, portable_text},
    native::atomic_write,
};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const SEED_START: &str = "plugin:entrotect/resume-start";
const SEED_END: &str = "plugin:entrotect/resume-end";
const MAX_LOG: u64 = 128 * 1024 * 1024;
const LOG_NAMES: [&str; 6] = [
    "session.v4.jsonl.zstd",
    "session.v4.jsonl",
    "session.v3.jsonl.zstd",
    "session.v3.jsonl",
    "session.jsonl.zstd",
    "session.jsonl",
];

pub(crate) fn project_key(workspace: &str) -> String {
    // The native path encoding uses UTF-16, including a code unit for each
    // half of an astral character. Match it for profiles created on Windows.
    let mut key = String::new();
    let mut separator = false;
    for unit in workspace.encode_utf16() {
        match unit {
            0x2f | 0x5c | 0x3a => {
                if !separator {
                    key.push('-');
                }
                separator = true;
            }
            0x2d | 0x2e | 0x30..=0x39 | 0x41..=0x5a | 0x5f | 0x61..=0x7a => {
                key.push(unit as u8 as char);
                separator = false;
            }
            _ => {
                key.push_str(&format!("~{unit:04X}"));
                separator = false;
            }
        }
    }
    let trimmed = key.trim_start_matches('-');
    if trimmed.is_empty() {
        return "--root--".into();
    }
    format!("--{}--", &trimmed[..trimmed.len().min(251)])
}

fn within(parent: &Path, child: PathBuf) -> io::Result<PathBuf> {
    let actual = child.canonicalize()?;
    if actual.parent() != Some(parent) {
        return Err(io::Error::other("DeepSeek 会话文件不在应用的对话目录中"));
    }
    Ok(actual)
}

fn log_file(directory: &Path) -> io::Result<PathBuf> {
    for name in LOG_NAMES {
        match within(directory, directory.join(name)) {
            Ok(file) if file.is_file() => return Ok(file),
            Ok(_) => continue,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "找不到 DeepSeek 原生会话",
    ))
}

fn read_rows(path: &Path) -> io::Result<Vec<Value>> {
    let file = File::open(path)?;
    let too_large = || io::Error::other("DeepSeek 会话日志超过 128 MB，请先压缩上下文");
    if file.metadata()?.len() > MAX_LOG {
        return Err(too_large());
    }
    let source: Box<dyn Read> = if path.extension().is_some_and(|ext| ext == "zstd") {
        Box::new(zstd::stream::read::Decoder::new(file)?)
    } else {
        Box::new(file)
    };
    let mut rows = Vec::new();
    let mut read = BufReader::new(source.take(MAX_LOG + 1));
    let mut size = 0_u64;
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        let len = read.read_until(b'\n', &mut buffer)?;
        if len == 0 {
            break;
        }
        size += len as u64;
        if size > MAX_LOG {
            return Err(too_large());
        }
        if !buffer.iter().all(u8::is_ascii_whitespace) {
            rows.push(serde_json::from_slice(&buffer)?);
        }
    }
    Ok(rows)
}

fn text_blocks(content: &Value, kind: &str) -> String {
    if kind == "text" {
        if let Some(text) = content.as_str() {
            return text.to_owned();
        }
    }
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["type"] == kind)
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn body(data: &Value) -> &Value {
    data.get("message").filter(|v| !v.is_null()).unwrap_or(data)
}

fn entries(rows: &[&Value], resume: bool, created_at: u64) -> Vec<Value> {
    let mut result = Vec::<Value>::new();
    let mut tools = HashMap::new();
    let user_ids: HashSet<_> = rows
        .iter()
        .filter(|row| row["type"] == "user/message")
        .filter_map(|row| body(&row["data"])["id"].as_str())
        .collect();
    fn user(message: &Value, resume: bool, time: u64) -> Option<Value> {
        let text = text_blocks(&message["content"], "text");
        if empty(&text) {
            return None;
        }
        match message["source"]["kind"].as_str() {
            None | Some("" | "user" | "user-approval" | "user_prompt") => {
                Some(json!({"role":"user","text":text,"time":time}))
            }
            Some("compact-checkpoint")
                if resume && !text.starts_with("The retained migration context follows") =>
            {
                Some(json!({"role":"assistant","text":text,"time":time}))
            }
            _ => None,
        }
    }
    fn tool<'a>(
        items: &mut Vec<Value>,
        calls: &mut HashMap<&'a str, usize>,
        id: &'a Value,
        name: &Value,
        arguments: &Value,
        time: u64,
    ) {
        if let (Some(id), Some(name)) = (id.as_str(), name.as_str()) {
            if !calls.contains_key(id) {
                let args = if arguments.is_null() {
                    "{}".into()
                } else {
                    portable_text(arguments)
                };
                calls.insert(id, items.len());
                items.push(
                    json!({"kind":"tool","callId":id,"name":name,"arguments":args,"time":time}),
                );
            }
        }
    }
    for row in rows {
        let time = row["time"].as_u64().unwrap_or(created_at);
        let data = &row["data"];
        let message = body(data);
        match row["type"].as_str() {
            Some("user/message") => {
                tools.clear();
                result.extend(user(message, resume, time));
            }
            Some("agent/inbox/spliced") if !resume => {
                for inserted in data["inserted"].as_array().into_iter().flatten() {
                    if !inserted["id"]
                        .as_str()
                        .is_some_and(|id| user_ids.contains(id))
                    {
                        result.extend(user(inserted, resume, time));
                    }
                }
            }
            Some("assistant/message") => {
                let content = &message["content"];
                let reasoning = text_blocks(content, "reasoning");
                let text = text_blocks(content, "text");
                if !empty(&reasoning) {
                    result.push(json!({"kind":"reasoning","text":reasoning,"time":time}));
                }
                if !empty(&text) {
                    result.push(json!({"role":"assistant","text":text,"time":time}));
                }
                for part in content
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|part| part["type"] == "tool-call")
                {
                    tool(
                        &mut result,
                        &mut tools,
                        &part["id"],
                        &part["name"],
                        &part["arguments"],
                        time,
                    );
                }
            }
            Some("tool/call") => tool(
                &mut result,
                &mut tools,
                &data["callId"],
                &data["name"],
                &data["arguments"],
                time,
            ),
            Some("tool/result") => {
                let id = message["toolCallId"]
                    .as_str()
                    .or_else(|| message["callId"].as_str());
                if let Some(index) = id.and_then(|id| tools.get(id)) {
                    let item = &mut result[*index];
                    let text = text_blocks(&message["content"], "text");
                    if message["isError"] == true {
                        item["status"] = json!("error");
                    }
                    let prior = item["output"].as_str().filter(|s| !s.is_empty());
                    item["output"] = json!(match prior {
                        Some(prior) if text.is_empty() => prior.to_owned(),
                        Some(prior) => format!("{prior}\n{text}"),
                        None => text,
                    });
                    item["endedAt"] = json!(time);
                }
            }
            _ => {}
        }
    }
    result
}

pub(crate) fn read(
    project: &Path,
    id: &str,
    created_at: u64,
) -> io::Result<(Vec<Value>, Vec<Value>)> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    {
        return Err(io::Error::other("DeepSeek 会话 ID 无效"));
    }
    let directory = within(project, project.join(id))?;
    let rows = read_rows(&log_file(&directory)?)?;
    let (header, rows) = rows
        .split_first()
        .ok_or_else(|| io::Error::other("DeepSeek 原生日志为空"))?;
    if header["type"] != "session" || header["id"] != id {
        return Err(io::Error::other("DeepSeek 原生日志头无效"));
    }
    let created_at = header["createdAt"].as_u64().unwrap_or(created_at);
    let mut seed = false;
    let visible: Vec<_> = rows
        .iter()
        .filter(|row| match row["type"].as_str() {
            Some(SEED_START) => {
                seed = true;
                false
            }
            Some(SEED_END) => {
                seed = false;
                false
            }
            _ => !seed,
        })
        .collect();
    let mut surface = Vec::<&Value>::new();
    for row in rows {
        let operation = &row["surfaceOp"];
        if operation == "append" {
            surface.push(row);
        } else if operation["op"] == "replace" {
            let start = surface
                .iter()
                .position(|entry| entry["seq"] == operation["startSeq"]);
            let end = surface
                .iter()
                .position(|entry| entry["seq"] == operation["endSeq"]);
            match start.zip(end) {
                Some((start, end)) if start <= end => {
                    surface.splice(start..=end, [row]);
                }
                _ => return Err(io::Error::other("DeepSeek 压缩后的上下文范围不完整")),
            }
        } else if !operation.is_null() {
            return Err(io::Error::other("不支持的 DeepSeek 上下文操作"));
        }
    }
    let history = entries(&visible, false, created_at);
    let retained = if surface.is_empty() {
        if rows.iter().any(|row| row["type"] == "compaction/summary") {
            return Err(io::Error::other("DeepSeek 压缩日志缺少可恢复的上下文"));
        }
        history.clone()
    } else {
        entries(&surface, true, created_at)
    };
    Ok((history, retained))
}

struct Log<'a> {
    rows: Vec<Value>,
    source: &'a str,
    created_at: u64,
    end_time: u64,
}

impl Log<'_> {
    fn add(&mut self, kind: &str, data: Value, time: u64, extra: Value) -> usize {
        let seq = self.rows.len();
        let mut row = json!({"type":kind,"seq":seq,"time":time,"data":data});
        if let Some(fields) = extra.as_object() {
            row.as_object_mut().unwrap().extend(fields.clone());
        }
        self.rows.push(row);
        self.end_time = self.end_time.max(time);
        seq
    }

    fn assistant(&mut self, content: Vec<Value>, time: u64) -> usize {
        let mut stream = Vec::with_capacity(content.len() * 2 + 1);
        for (index, part) in content.iter().enumerate() {
            stream.push(json!({"type":"chunk","time":time,"chunk":{"type":"block-start","index":index,"blockType":part["type"]}}));
            stream.push(json!({"type":"chunk","time":time,"chunk":{"type":"block-end","index":index,"block":part}}));
        }
        stream.push(
            json!({"type":"chunk","time":time,"chunk":{"type":"finish","reason":{"kind":"stop"}}}),
        );
        self.add("assistant/message", json!({
            "turn":1,"step":1,"stream":stream,
            "message":{"id":Uuid::new_v4().to_string(),"role":"assistant","content":content,
                "source":{"kind":"model","provider":format!("imported:{}", self.source),"model":"unknown"}}
        }), time, json!({"surfaceOp":"append"}))
    }

    fn write(&mut self, list: &Value) -> Vec<usize> {
        let mut surface = Vec::new();
        let mut thoughts = Vec::new();
        let mut seen = HashSet::new();
        for entry in list.as_array().into_iter().flatten() {
            let time = entry["time"]
                .as_u64()
                .filter(|time| *time > 0)
                .unwrap_or(self.created_at);
            if entry["role"] == "user" {
                if !thoughts.is_empty() {
                    surface.push(self.assistant(std::mem::take(&mut thoughts), time));
                }
                surface.push(self.add(
                    "user/message",
                    user(&entry["text"], "user"),
                    time,
                    json!({"surfaceOp":"append"}),
                ));
            } else if entry["role"] == "assistant" {
                thoughts.push(json!({"type":"text","text":entry["text"]}));
                surface.push(self.assistant(std::mem::take(&mut thoughts), time));
            } else if entry["kind"] == "reasoning" {
                thoughts.push(json!({"type":"reasoning","text":entry["text"]}));
            } else if completed_tool(entry, &mut seen) {
                let cid = &entry["callId"];
                let name = &entry["name"];
                let args = &entry["arguments"];
                thoughts.push(json!({"type":"tool-call","id":cid,"name":name,"arguments":args}));
                surface.push(self.assistant(std::mem::take(&mut thoughts), time));
                self.add(
                    "tool/call",
                    json!({"turn":1,"step":1,"callId":cid,"name":name,"arguments":args}),
                    time,
                    Value::Null,
                );
                let end = entry["endedAt"]
                    .as_u64()
                    .filter(|time| *time > 0)
                    .unwrap_or(time);
                surface.push(self.add("tool/result", json!({"turn":1,"step":1,"message":{
                    "id":Uuid::new_v4().to_string(),"role":"tool","source":{"kind":"tool","callId":cid},
                    "toolCallId":cid,"isError":matches!(entry["status"].as_str(),Some("error"|"failed"|"cancelled"|"interrupted")),"content":[{"type":"text","text":entry["output"]}]
                }}), end, json!({"surfaceOp":"append"})));
            }
        }
        if !thoughts.is_empty() {
            surface.push(self.assistant(thoughts, self.end_time));
        }
        surface
    }
}

fn user(text: &Value, kind: &str) -> Value {
    json!({"id":Uuid::new_v4().to_string(),"role":"user","source":{"kind":kind},"content":[{"type":"text","text":text}]})
}

pub(crate) fn seed(
    project: &Path,
    workspace: &str,
    source: &str,
    created_at: u64,
    context: &Value,
) -> io::Result<Value> {
    let id = Uuid::new_v4().to_string();
    let directory = project.join(&id);
    fs::create_dir(&directory)?;
    let file = directory.join("session.v4.jsonl");
    let header = json!({"type":"session","version":4,"id":id,"cwd":workspace,"createdAt":created_at,"isSeeded":false,"delegationDepth":0});
    let mut log = Log {
        rows: Vec::new(),
        source,
        created_at,
        end_time: created_at,
    };
    log.add("turn/start", json!({"turn":1}), created_at, Value::Null);
    log.add(
        "step/start",
        json!({"turn":1,"step":1}),
        created_at,
        Value::Null,
    );
    log.add("system/message", json!({"turn":1,"step":1,"message":{
        "id":Uuid::new_v4().to_string(),"role":"system","content":[],"source":{"kind":"system-prompt"}
    }}), created_at, json!({"surfaceOp":"append"}));
    let archived = log.write(&context["archive"]);
    if context["separate"] == true {
        log.add(
            SEED_START,
            json!({}),
            log.end_time,
            json!({"ignorable":true}),
        );
        let marker = archived.first().zip(archived.last()).map(|(start,end)| {
            json!({"surfaceOp":{"op":"replace","startSeq":start,"endSeq":end},"sourceEventSeqs":archived})
        }).unwrap_or_else(|| json!({"surfaceOp":"append"}));
        log.add(
            "user/message",
            user(&json!("以下是当前对话保留的上下文。"), "context-import"),
            log.end_time,
            marker,
        );
        log.write(&context["retained"]);
        log.add(SEED_END, json!({}), log.end_time, json!({"ignorable":true}));
    }
    log.add(
        "step/end",
        json!({"turn":1,"step":1}),
        log.end_time,
        Value::Null,
    );
    log.add(
        "turn/end",
        json!({"turn":1,"reason":{"kind":"completed"}}),
        log.end_time,
        Value::Null,
    );
    let written = atomic_write(&file, |out| {
        let mut writer = BufWriter::new(out);
        for row in std::iter::once(&header).chain(&log.rows) {
            serde_json::to_writer(&mut writer, row)?;
            writer.write_all(b"\n")?;
        }
        writer.flush()
    });
    if written.is_err() {
        let _ = fs::remove_dir(&directory);
    }
    written?;
    Ok(json!(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_compacted_history_across_concatenated_zstandard_frames() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().canonicalize().unwrap();
        let workspace = r"D:\项目\A😀";
        assert_eq!(project_key(workspace), "--D-~9879~76EE-A~D83D~DE00--");
        let only_archive = json!({"role":"user","text":"old","time":4});
        let kept = json!({"role":"user","text":"keep","time":5});
        let context = json!({"archive":[only_archive,kept],"retained":[kept],"separate":true});
        let id = seed(&project, workspace, "zcode", 4, &context).unwrap();
        let id = id.as_str().unwrap();
        let directory = project.join(id);
        let file = directory.join("session.v4.jsonl");
        let bytes = fs::read(&file).unwrap();
        let split = bytes.iter().position(|byte| *byte == b'\n').unwrap() + 1;
        let mut frames = zstd::stream::encode_all(&bytes[..split], 1).unwrap();
        frames.extend(zstd::stream::encode_all(&bytes[split..], 1).unwrap());
        fs::write(directory.join("session.v4.jsonl.zstd"), frames).unwrap();
        fs::remove_file(file).unwrap();
        let (archive, retained) = read(&project, id, 0).unwrap();
        assert_eq!(archive, vec![only_archive, kept.clone()]);
        assert_eq!(retained, vec![kept]);
    }
}
