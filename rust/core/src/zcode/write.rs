use super::Result;
use rusqlite::{params, Connection, OpenFlags, Transaction, TransactionBehavior};
use serde_json::{json, Value};
use std::{
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

pub(super) fn string<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("缺少 {key}").into())
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn id(prefix: &str) -> String {
    format!("{prefix}{}", Uuid::new_v4())
}

fn project(workspace: &str) -> String {
    // ZCode's existing project key operates on UTF-16 code units.
    let suffix: String = workspace
        .to_lowercase()
        .encode_utf16()
        .filter_map(|unit| match unit {
            0x28 | 0x29 | 0x3a => None,
            0x2e | 0x30..=0x39 | 0x61..=0x7a => Some(unit as u8 as char),
            _ => Some('-'),
        })
        .take(80)
        .collect();
    format!("proj_{suffix}")
}

fn writable(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.busy_timeout(Duration::from_secs(10))?;
    db.pragma_update(None, "foreign_keys", true)?;
    Ok(db)
}

fn add_entry(
    tx: &Transaction<'_>,
    entry: &str,
    session: &str,
    kind: &str,
    time: i64,
    data: Value,
) -> Result<()> {
    tx.execute(
        "INSERT INTO session_entry (id,session_id,type,time_created,time_updated,data) VALUES (?,?,?,?,?,?)",
        params![entry, session, kind, time, time, data.to_string()],
    )?;
    Ok(())
}

pub(super) fn edit(target: &Path, request: &Value, action: &str) -> Result<Value> {
    let mut db = writable(target)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let session = string(request, "sessionId")?;
    let now = now();
    let result = if action == "create" {
        create(&tx, request, session, now)?;
        json!({"sessionId":session})
    } else {
        let latest: Option<i64> = tx.query_row(
            "SELECT max(time_updated) FROM session_entry WHERE session_id=?",
            [session],
            |r| r.get(0),
        )?;
        let time = now.max(latest.unwrap_or(0).saturating_add(1));
        tx.execute(
            "INSERT INTO session_entry (id,session_id,type,time_created,time_updated,data) VALUES (?,?,'runtime/model_selection',?,?,?)
             ON CONFLICT(id) DO UPDATE SET time_updated=excluded.time_updated,data=excluded.data",
            params![format!("{session}:entrotect-model"), session, time, time, json!({"modelSelection":request["modelSelection"]}).to_string()],
        )?;
        json!({})
    };
    tx.commit()?;
    Ok(result)
}

fn create(tx: &Transaction<'_>, request: &Value, session: &str, now: i64) -> Result<()> {
    let workspace = string(request, "workspace")?;
    tx.execute(
        "INSERT INTO session(id,project_id,slug,directory,path,title,version,permission,time_created,time_updated,task_type,title_source)
         VALUES (?,?,?,?,?,?,'0.17.1','{\"mode\":\"build\"}',?,?,'interactive','first_input')",
        params![session, project(workspace), session, workspace, workspace, string(request, "title")?,
            request["createdAt"].as_i64().filter(|time| *time != 0).unwrap_or(now), now],
    )?;
    add_entry(
        tx,
        &id("entry_"),
        session,
        "runtime/execution_state",
        now,
        json!({"mode":"build","planEnabled":false}),
    )?;
    if !request["modelSelection"].is_null() {
        add_entry(
            tx,
            &format!("{session}:entrotect-model"),
            session,
            "runtime/model_selection",
            now,
            json!({"modelSelection":request["modelSelection"]}),
        )?;
    }
    let Some(messages) = request["messages"].as_array() else {
        return Ok(());
    };
    let ids: Vec<_> = messages.iter().map(|_| id("msg_")).collect();
    let mut insert_message = tx.prepare("INSERT INTO message(id,session_id,time_created,time_updated,data,sequence) VALUES (?,?,?,?,?,?)")?;
    let mut insert_part = tx.prepare("INSERT INTO part(id,message_id,session_id,time_created,time_updated,data,sequence) VALUES (?,?,?,?,?,?,?)")?;
    let mut part_sequence = 0;
    for (sequence, message) in messages.iter().enumerate() {
        let message_id = &ids[sequence];
        let time = message["time"]
            .as_i64()
            .filter(|time| *time != 0)
            .unwrap_or(now);
        let mut info = message["info"]
            .as_object()
            .ok_or("缺少 ZCode 消息元数据")?
            .clone();
        info.extend([
            ("time".into(), json!({"created":time,"completed":time})),
            ("agent".into(), json!("zcode-agent")),
            ("path".into(), json!({"cwd":workspace,"root":workspace})),
            ("mode".into(), json!("build")),
            ("planEnabled".into(), json!(false)),
        ]);
        insert_message.execute(params![
            message_id,
            session,
            time,
            time,
            Value::Object(info).to_string(),
            sequence
        ])?;
        let mut write_part = |part: &Value| -> Result<()> {
            insert_part.execute(params![
                id("part_"),
                message_id,
                session,
                time,
                time,
                part.to_string(),
                part_sequence
            ])?;
            part_sequence += 1;
            Ok(())
        };
        for part in message["parts"].as_array().ok_or("缺少 ZCode 消息内容")? {
            write_part(part)?;
        }
        if message["info"]["entrotectCheckpoint"] == true {
            let previous = sequence.checked_sub(1).and_then(|i| ids.get(i));
            let mut part = json!({"type":"compaction","auto":false,"trigger":"manual","phase":"standalone_turn",
                "compactBoundary":{"boundaryId":id("compact_"),"trigger":"manual","phase":"standalone_turn",
                    "preCompactTokenCount":0,"summarizedMessageCount":sequence,"keptMessageCount":0,
                    "summaryMessageIds":[message_id],"traceId":id("")}});
            if let Some(previous) = previous {
                part["tail_start_id"] = json!(previous);
                part["compactBoundary"]["lastSummarizedMessageId"] = json!(previous);
            }
            write_part(&part)?;
        }
    }
    Ok(())
}
