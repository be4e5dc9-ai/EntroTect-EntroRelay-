#![cfg(feature = "native")]

use entrotect_core::context::{save_snapshot, storage};
use serde_json::{json, Value};
use std::{fs, path::Path};
use uuid::Uuid;

fn save(root: &Path, id: &str, archive: &[Value], retained: Option<&[Value]>) -> Value {
    save_snapshot(root,id,json!({"id":id,"title":"转换","cwd":"D:/project","createdAt":1,"updatedAt":2,"source":"kimi","revision":3}),
        archive,retained,&json!("fixture")).unwrap()
}

#[test]
fn transfer_bounds_the_injected_tool_but_keeps_the_original_for_archive_merging() {
    let root = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4().to_string();
    let tool = json!({"kind":"tool","callId":"call-1","name":"read","arguments":r#"{"x":1}"#,
        "output":format!("start{}end","🦀".repeat(380000))});
    let archive = [
        json!({"role":"user","text":"before"}),
        tool.clone(),
        json!({"role":"assistant","text":"after"}),
    ];
    let file = save(root.path(), &id, &archive, None);
    let request =
        |action: &str| storage(root.path(), &json!({"action":action,"id":id,"file":file})).unwrap();
    let entries = request("agentEntries");
    let views = request("agentViews");
    assert_eq!(views["retained"], entries);
    assert_eq!(views["archive"][1]["output"], tool["output"]);
    assert_eq!(entries[0]["text"], "before");
    assert_eq!(entries[2]["text"], "after");
    let shorter = entries[1]["output"].as_str().unwrap();
    assert!(
        shorter.starts_with("start")
            && shorter.ends_with("end")
            && shorter.encode_utf16().count() < 8000
    );
    assert_eq!(request("bundle")["retained"], entries);
}

#[test]
fn corrupt_or_empty_resume_never_silently_falls_back_to_the_archive() {
    let root = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4().to_string();
    let archive = [json!({"role":"user","text":"archive only"})];
    let file = save(root.path(), &id, &archive, Some(&[]));
    let read = |action: &str| storage(root.path(), &json!({"action":action,"id":id,"file":file}));
    let mut doc = read("read").unwrap();
    assert_eq!(read("agentEntries").unwrap(), json!([]));
    assert_eq!(read("bundle").unwrap()["retained"], json!([]));
    doc["payload"]["sessions"][0]["resume_events"] = Value::Null;
    fs::write(file.as_str().unwrap(), doc.to_string()).unwrap();
    for action in ["read", "agentViews", "agentEntries", "bundle"] {
        assert!(read(action).unwrap_err().to_string().contains("校验失败"));
    }
}

#[test]
fn oversized_user_text_is_never_cut_or_replaced_by_a_tool_summary() {
    let root = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4().to_string();
    let archive = [json!({"role":"user","text":"x".repeat(750001)})];
    let file = save(root.path(), &id, &archive, None);
    for action in ["agentEntries", "bundle"] {
        assert!(
            storage(root.path(), &json!({"action":action,"id":id,"file":file}))
                .unwrap_err()
                .to_string()
                .contains("安全上限")
        );
    }
}

#[test]
fn repeated_ids_across_turns_keep_distinct_outcomes() {
    let root = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4().to_string();
    let history = [
        json!({"role":"user","text":"check"}),
        json!({"kind":"tool","name":"test","callId":"x","arguments":"{}","status":"error","output":"failed"}),
        json!({"role":"user","text":"retry"}),
        json!({"kind":"tool","name":"test","callId":"x","arguments":"{}","status":"completed","output":"ok"}),
    ];
    let file = save(root.path(), &id, &history, None);
    let items = storage(
        root.path(),
        &json!({"action":"agentEntries","id":id,"file":file}),
    )
    .unwrap();
    assert_eq!(items.as_array().unwrap().len(), 4);
    assert_eq!(items[1]["status"], "error");
    assert_eq!(items[3]["output"], "ok");
    assert_ne!(items[1]["callId"], items[3]["callId"]);
}
