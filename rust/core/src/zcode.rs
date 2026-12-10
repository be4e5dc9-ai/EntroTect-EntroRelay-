use rusqlite::{Connection, OpenFlags, Transaction};
use serde_json::{json, Value};
use std::{error::Error, path::Path};

mod archive;
mod write;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub fn dispatch(request: &Value) -> Result<Value> {
    fn path<'a>(request: &'a Value, key: &str) -> Result<&'a Path> {
        Ok(Path::new(
            request[key].as_str().ok_or_else(|| format!("缺少 {key}"))?,
        ))
    }
    match request["action"].as_str().unwrap_or("") {
        "readContext" => read(
            path(request, "source")?,
            write::string(request, "sessionId")?,
        ),
        action @ ("create" | "configureModel") => {
            write::edit(path(request, "target")?, request, action)
        }
        _ => Err("无效的 ZCode 数据库操作".into()),
    }
}

fn read(path: &Path, id: &str) -> Result<Value> {
    let mut connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let tx = connection.transaction()?;
    let value = context(&tx, id)?;
    tx.commit()?;
    Ok(value)
}

fn context(tx: &Transaction<'_>, id: &str) -> Result<Value> {
    let exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM session WHERE id=? AND time_deleted IS NULL)",
        [id],
        |r| r.get(0),
    )?;
    if !exists {
        return Err("ZCode 原生会话不存在".into());
    }
    let mut messages = tx.prepare(
        "SELECT id,time_created,data FROM message WHERE session_id=? ORDER BY sequence,id",
    )?;
    let messages = messages.query_map([id], |r| Ok(json!({"id":r.get_ref(0)?.as_str()?,"time":r.get::<_,Option<i64>>(1)?,"data":r.get_ref(2)?.as_str()?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut parts =
        tx.prepare("SELECT message_id,data FROM part WHERE session_id=? ORDER BY sequence,id")?;
    let parts = parts
        .query_map([id], |r| {
            Ok(json!({"messageId":r.get_ref(0)?.as_str()?,"data":r.get_ref(1)?.as_str()?}))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(json!({"messages":messages,"parts":parts}))
}

pub(crate) fn relay_snapshot(path: &Path, id: &str) -> Result<(Vec<Value>, Vec<Value>)> {
    archive::read(read(path, id)?)
}

pub(crate) fn relay_seed(path: &Path, mut request: Value, context: &Value) -> Result<Value> {
    request["messages"] = Value::Array(archive::encode(context));
    write::edit(path, &request, "create")
}
