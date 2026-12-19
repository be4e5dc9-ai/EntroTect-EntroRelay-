use super::*;

#[test]
fn kimi_replays_the_active_view_without_duplicate_prompts_or_injections() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = file_path(dir.path());
    let session = kimi_seed(
        dir.path(),
        cwd,
        "test",
        &[json!({"role":"user","text":"initial"})],
    )
    .unwrap();
    let path = kimi_directory(dir.path(), cwd, &session)
        .unwrap()
        .join("agents/main/wire.jsonl");
    let mut file = OpenOptions::new().append(true).open(path).unwrap();
    let message =
        |role: &str, body: &str| json!({"role":role,"content":[{"type":"text","text":body}]});
    for id in ["a", "b"] {
        let mut user = message("user", "twice");
        user["id"] = json!(id);
        writeln!(
            file,
            "{}",
            json!({"type":"context.append_message","agentId":"main","message":user})
        )
        .unwrap();
        writeln!(file,"{}",json!({"type":"agent.message.appended","message":{"meta":{"userMessageId":id},"message":message("user","twice")}})).unwrap();
    }
    let mut injected = message("user", "private reminder");
    injected["origin"] = json!({"kind":"injection"});
    for row in [
        json!({"type":"context.append_message","agentId":"main","message":injected}),
        json!({"type":"context.append_message","agentId":"child","message":message("assistant","side task")}),
        json!({"type":"context.append_message","message":message("assistant","old answer")}),
        json!({"type":"context.apply_compaction","agentId":"main","summary":"kept summary","contextSummary":"local path","keptUserMessageCount":2,"keptHeadUserMessageCount":1,"compactedCount":5}),
        json!({"type":"context.append_message","message":message("user","undo")}),
        json!({"type":"context.append_message","message":message("assistant","stale")}),
        json!({"type":"context.undo","count":1}),
        json!({"type":"context.append_message","message":message("user","new")}),
    ] {
        writeln!(file, "{row}").unwrap();
    }
    let read = || kimi_read(dir.path(), cwd, &session).unwrap();
    let history = read();
    let texts = |entries: &[Value]| {
        entries
            .iter()
            .map(|e| text(&e["text"]).to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        texts(&history.archive),
        [
            "initial",
            "twice",
            "twice",
            "old answer",
            "undo",
            "stale",
            "new"
        ]
    );
    assert_eq!(
        texts(&history.retained),
        ["initial", "twice", "之前的会话摘要\nkept summary", "new"]
    );
    writeln!(
        file,
        "{}",
        json!({"type":"context.apply_compaction","count":3,"summary":message("user","legacy")})
    )
    .unwrap();
    assert_eq!(texts(&read().retained), ["之前的会话摘要\nlegacy", "new"]);
    writeln!(file, "{}", json!({"type":"context.clear"})).unwrap();
    assert!(read().retained.is_empty());
}

#[test]
fn opencode_keeps_only_the_completed_summary_tail_and_later_messages() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("opencode.db");
    let db = Database::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE session(id TEXT,time_created INTEGER);
        INSERT INTO session VALUES('s',0);
        CREATE TABLE message(id TEXT,session_id TEXT,time_created INTEGER,data TEXT);
        CREATE TABLE part(id TEXT,session_id TEXT,message_id TEXT,time_created INTEGER,data TEXT);",
    )
    .unwrap();
    let add = |id: &str, info: Value, part: Value| {
        db.execute(
            "INSERT INTO message VALUES(?1,'s',0,?2)",
            params![id, info.to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO part VALUES(?1,'s',?1,0,?2)",
            params![id, part.to_string()],
        )
        .unwrap();
    };
    let user = json!({"role":"user"});
    let plain = |value: &str| json!({"type":"text","text":value});
    add("a", user.clone(), plain("archived"));
    add("b", user.clone(), plain("kept"));
    add(
        "c",
        user.clone(),
        json!({"type":"compaction","tail_start_id":"b"}),
    );
    add(
        "d",
        json!({"role":"assistant","summary":true,"parentID":"c","finish":"stop"}),
        plain("summary"),
    );
    add("e", user.clone(), plain("new"));
    add(
        "ee",
        json!({"role":"assistant"}),
        json!({"type":"tool","callID":"t1","tool":"read","state":{"status":"completed",
            "time":{"compacted":1},"input":{},"output":"original output"}}),
    );
    add("f", user, json!({"type":"compaction"}));
    add(
        "g",
        json!({"role":"assistant","summary":true,"parentID":"f","error":{"name":"aborted"}}),
        plain("incomplete"),
    );
    let history = opencode_read(&path, "s").unwrap();
    assert_eq!(
        history
            .archive
            .iter()
            .filter_map(|r| r["text"].as_str())
            .collect::<Vec<_>>(),
        ["archived", "kept", "new"]
    );
    assert_eq!(
        history
            .retained
            .iter()
            .filter_map(|r| r["text"].as_str())
            .collect::<Vec<_>>(),
        ["之前的会话摘要\nsummary", "kept", "new"]
    );
    assert_eq!(history.archive.last().unwrap()["output"], "original output");
    assert_eq!(
        history.retained.last().unwrap()["output"],
        "[旧工具输出已清除]"
    );
}

#[test]
fn kimi_upgraded_session_reads_complete_steps_once_and_pairs_tool_results() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = file_path(dir.path());
    let session = kimi_seed(
        dir.path(),
        cwd,
        "test",
        &[json!({"role":"user","text":"legacy"})],
    )
    .unwrap();
    let path = kimi_directory(dir.path(), cwd, &session)
        .unwrap()
        .join("agents/main/wire.jsonl");
    let mut file = OpenOptions::new().append(true).open(path).unwrap();
    let event = |value: Value| json!({"type":"context.append_loop_event","agentId":"main","event":value,"time":10});
    for row in [
        event(json!({"type":"step.begin","uuid":"old"})),
        event(
            json!({"type":"content.part","stepUuid":"old","part":{"type":"text","text":"first"}}),
        ),
        event(json!({"type":"step.end","uuid":"old"})),
        json!({"type":"agent.message.appended","message":{"message":{"role":"assistant","content":[{"type":"text","text":"first"}]}}}),
        json!({"type":"turn.prompt","agentId":"main","input":"new","turnId":1}),
        json!({"type":"context.append_message","message":{"role":"user","content":[{"type":"text","text":"new"}]}}),
        event(json!({"type":"step.begin","uuid":"tools"})),
        event(
            json!({"type":"tool.call","stepUuid":"tools","toolCallId":"c","name":"read","args":{"path":"test"}}),
        ),
        event(
            json!({"type":"tool.result","stepUuid":"tools","toolCallId":"c","result":{"output":"ok"}}),
        ),
        event(json!({"type":"step.end","uuid":"tools"})),
        event(json!({"type":"step.begin","uuid":"new"})),
        event(
            json!({"type":"content.part","stepUuid":"new","part":{"type":"text","text":"second"}}),
        ),
        event(json!({"type":"step.end","uuid":"new"})),
        json!({"type":"turn.ended","agentId":"main","turnId":1}),
        event(json!({"type":"step.begin","uuid":"partial"})),
        event(
            json!({"type":"content.part","stepUuid":"partial","part":{"type":"text","text":"incomplete"}}),
        ),
    ] {
        writeln!(file, "{row}").unwrap();
    }
    let history = kimi_read(dir.path(), cwd, &session).unwrap();
    assert_eq!(history.archive, history.retained);
    assert_eq!(history.archive.len(), 5);
    assert_eq!(history.archive[1]["text"], "first");
    assert_eq!(history.archive[3]["output"], "ok");
    assert_eq!(history.archive[4]["text"], "second");
}
