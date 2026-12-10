#![cfg(feature = "native")]
use entrotect_core::{native, project_key, Workbench};
use serde_json::{json, Value};
use std::fs;
use tempfile::tempdir;

#[test]
fn legacy_projects_stream_replacements_and_unknown_fields() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let private = root.join("private");
    let alpha = root.join("alpha").to_str().unwrap().to_owned();
    let beta = root.join("beta").to_str().unwrap().to_owned();
    native::write_json(
        &root.join("projects.json"),
        &json!([alpha,{"workspace":alpha,"origin":"kimi"}]),
    )
    .unwrap();
    let id = "11111111-1111-4111-8111-111111111111";
    native::write_json(
        &root.join("conversations.json"),
        &json!([{"id":id,"title":"chat","workspace":beta}]),
    )
    .unwrap();
    let board = json!({"pins":["abc"],"future":{"schema":7},"drafts":{"abc":{"text":"prior","notes":[{"id":"n","kind":"web","path":"example.com","comment":"x","quote":"y","selector":"#header"}],"submission":"s","extension":"retain"}}});
    native::write_json(&root.join("workbench.json"), &board).unwrap();
    let cat = native::catalog(root, &private).unwrap();
    assert_eq!(cat.projects, vec![alpha, beta]);
    assert_eq!(
        cat.board.drafts["abc"].notes[0].extra["selector"],
        "#header"
    );
    native::write_json(&private.join("workbench.json"), &cat.board).unwrap();
    let reopened: Workbench = native::read_json(&private.join("workbench.json")).unwrap();
    assert_eq!(reopened, cat.board);
    assert_eq!(reopened.extra["future"]["schema"], 7);
    assert_eq!(
        native::read_json::<Value>(&root.join("workbench.json")).unwrap(),
        board
    );
    let history = root.join("conversations").join(id);
    fs::create_dir_all(&history).unwrap();
    fs::write(history.join("display.jsonl"),"{\"id\":\"a\",\"kind\":\"assistant\",\"text\":\"part\"}\n{\"id\":\"b\",\"kind\":\"tool\",\"text\":\"output\"}\n{\"id\":\"a\",\"kind\":\"assistant\",\"text\":\"complete\"}\n").unwrap();
    let rows = native::messages(root, id).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].text, "complete");
    assert_eq!(project_key(r"C:\\Mixed/ABC/"), "c:/mixed/abc");
    assert!(native::messages(root, "../sample").is_err());
}

#[test]
fn bounded_preview_preserves_bom_hash_and_blocks_external_files() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("utf16.txt"), [255, 254, 0x2d, 0x4e, 13, 0, 10, 0]).unwrap();
    assert_eq!(native::preview(&root, "utf16.txt").unwrap().text, "中\n");
    fs::write(root.join("invalid.txt"), [255, 255]).unwrap();
    assert!(native::preview(&root, "invalid.txt").unwrap().binary);
    let mut bytes = vec![97; 512 * 1024 - 1];
    bytes.extend("好".as_bytes());
    fs::write(root.join("large.txt"), bytes).unwrap();
    let large = native::preview(&root, "large.txt").unwrap();
    assert!(large.truncated && !large.binary);
    assert_eq!(large.text.len(), 512 * 1024 - 1);
    fs::write(root.join("image.png"), b"\x89PNG\r\n\x1a\n").unwrap();
    assert!(native::preview(&root, "image.png").unwrap().image.is_some());
    fs::write(dir.path().join("outside"), "private").unwrap();
    assert!(native::preview(&root, "../outside").is_err());
    assert!(native::preview(&root, dir.path().join("outside").to_str().unwrap()).is_err());
    fs::create_dir(root.join(".git")).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    let list = native::files(&root, "").unwrap();
    assert_eq!(list.entries[0].name, "src");
    assert!(!list.entries.iter().any(|v| v.name == ".git"));
}
#[test]
fn malformed_boards_fail_without_replacement() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("workbench.json");
    fs::write(&path, b"{").unwrap();
    assert!(native::catalog(dir.path(), &dir.path().join("private")).is_err());
    assert_eq!(fs::read(path).unwrap(), b"{");
}

#[test]
fn production_store_keeps_native_frames_and_tool_fields() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let id = "11111111-1111-4111-8111-111111111111";
    let action = |args| native::store(root, &args).unwrap();
    let row = json!({"id":"part","kind":"tool","text":"working","toolName":"read","files":[{"path":"main.rs","action":"read"}],"status":"running"});
    action(json!({"action":"append","id":id,"channel":"display","value":row}));
    let mut updated = row.clone();
    updated["text"] = json!("done");
    updated["status"] = json!("done");
    action(json!({"action":"append","id":id,"channel":"display","value":updated}));
    assert_eq!(action(json!({"action":"items","id":id})), json!([updated]));
    action(json!({"action":"replaceItems","id":id,"items":[row]}));
    assert_eq!(action(json!({"action":"items","id":id})), json!([row]));
    action(json!({"action":"append","id":id,"channel":"native","value":{"method":"turn/started"}}));
    let frame = fs::read(root.join("conversations").join(id).join("native.jsonl")).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&frame).unwrap()["method"],
        "turn/started"
    );
    for index in ["projects", "conversations"] {
        let rows = json!([{"workspace":"D:/demo","future":42}]);
        action(json!({"action":"saveIndex","index":index,"rows":rows}));
        assert_eq!(action(json!({"action":"loadIndex","index":index})), rows);
    }
}

#[cfg(windows)]
#[test]
fn junctions_cannot_expose_files_outside_the_project() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("project");
    let elsewhere = temp.path().join("elsewhere");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&elsewhere).unwrap();
    fs::write(elsewhere.join("outside.txt"), "outside").unwrap();
    let junction = root.join("linked");
    let status=std::process::Command::new("powershell.exe")
        .args(["-NoProfile","-NonInteractive","-Command","New-Item -ItemType Junction -Path $env:ENTROTECT_FIXTURE_LINK -Target $env:ENTROTECT_FIXTURE_TARGET -ErrorAction Stop | Out-Null"])
        .env("ENTROTECT_FIXTURE_LINK",&junction).env("ENTROTECT_FIXTURE_TARGET",&elsewhere)
        .status().unwrap();
    assert!(status.success());
    assert!(native::preview_reference(&root, "linked/outside.txt").is_err());
    assert!(native::preview(&root, "linked/outside.txt").is_err());
    assert!(native::files(&root, "linked").is_err());
    assert_eq!(native::files(&root, "").unwrap().entries[0].kind, "link");
}
