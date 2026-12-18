use super::*;
use std::io::Write;
fn preview(lib: &Library, items: Vec<Candidate>) -> Value {
    let db = lib.load().unwrap();
    let staged = lib.stage(&db, items, "").unwrap();
    let batch = rows(&staged)
        .iter()
        .map(|v| json!({"token":v["token"],"mode":"add"}))
        .collect::<Vec<_>>();
    json!({"revision":db.rev,"items":batch})
}
#[test]
fn normalize_and_protect_mcp() {
    let app = tempfile::tempdir().unwrap();
    let lib = Library::new(app.path());
    let toml = r#"[mcp_servers.server]
command = "python"
args = ["local.py"]
[mcp_servers.server.env]
API_TOKEN = "test-secret"
"#;
    let a = mcp::candidates(&mcp::parse(toml).unwrap(), "", "")
        .pop()
        .unwrap();
    let b=Candidate::mcp("server",&json!({"type":"local","command":["python","local.py"],"environment":{"API_TOKEN":"test-secret"}}),"".into()).unwrap();
    assert_eq!(a.hash, b.hash);
    assert!(!a.public().to_string().contains("test-secret"));
    let request = preview(&lib, vec![a, b]);
    lib.commit(&request).unwrap();
    assert!(lib.commit(&request).is_err());
    let data = lib.load().unwrap();
    assert_eq!(data.entries.len(), 1);
    assert_eq!(
        unseal(&data.entries[0].secret).unwrap()["env"]["API_TOKEN"],
        "test-secret"
    );
    assert!(!fs::read_to_string(lib.root.join("index.json"))
        .unwrap()
        .contains("test-secret"));
    let other = Candidate::mcp("server", &json!({"command":"other"}), "".into()).unwrap();
    let mut pending = preview(&lib, vec![other]);
    assert!(lib.commit(&pending).is_err());
    pending["items"][0]["mode"] = json!("rename");
    pending["items"][0]["name"] = json!("another");
    lib.commit(&pending).unwrap();
    assert_eq!(lib.load().unwrap().entries.len(), 2);
}
#[test]
fn project_override_and_conflict_memory() {
    let mut item = Item {
        hash: "a".into(),
        enabled: vec![Harness::Codex],
        ..Default::default()
    };
    let h = Harness::Kimi;
    let key_a = key("D:/Work/Example", h);
    item.overrides.insert(key_a.clone(), true);
    assert!(item.active(h, r"d:\work\example\"));
    assert!(!item.active(h, "d:/other"));
    item.overrides.remove(&key_a);
    assert!(!item.active(h, "D:/Work/Example"));
    let mut source = Candidate::mcp("a", &json!({"command":"original"}), "x".into()).unwrap();
    item.choices.insert(
        key_a,
        Choice {
            version: item.version(&source),
            native: false,
        },
    );
    assert_eq!(item.choice(h, "d:/work/example", &source), Some(false));
    assert_eq!(item.choice(h, "d:/other", &source), None);
    source.hash = "updated".into();
    assert_eq!(item.choice(h, "d:/work/example", &source), None);
}
#[test]
fn full_skill_updates_and_zip_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("bundle");
    fs::create_dir_all(&src).unwrap();
    let doc = "---\nname: demo\ndescription: sample\n---\nBody";
    fs::write(src.join("SKILL.md"), doc).unwrap();
    fs::write(src.join("data.txt"), "before").unwrap();
    let lib = Library::new(dir.path());
    let a = Candidate::skill(&lib.root, Some(&src), None, String::new()).unwrap();
    fs::write(src.join("data.txt"), "after").unwrap();
    let b = Candidate::skill(&lib.root, Some(&src), None, String::new()).unwrap();
    assert_ne!(a.hash, b.hash);
    assert_eq!(
        fs::read_to_string(a.path.join("data.txt")).unwrap(),
        "before"
    );
    for (name, ok) in [
        ("../escape/SKILL.md", false),
        ("bundle/SKILL.md", true),
        ("C:/escape/SKILL.md", false),
    ] {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(doc.as_bytes()).unwrap();
        assert_eq!(
            skills::archive(&lib.root, zip.finish().unwrap().into_inner(), "test").is_ok(),
            ok
        );
    }
    assert!(Candidate::skill(&lib.root, None, Some("bad"), String::new()).is_err());
}

#[test]
fn batch_failure_does_not_publish_partial_changes() {
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::new(dir.path());
    let a = Candidate::mcp("service", &json!({"command":"a"}), String::new()).unwrap();
    let b = Candidate::mcp("service", &json!({"command":"b"}), String::new()).unwrap();
    let mut request = preview(&lib, vec![a, b]);
    assert!(lib.commit(&request).is_err());
    assert_eq!(lib.load().unwrap().rev, 0);
    assert!(lib.load().unwrap().entries.is_empty());
    request["items"][1]["mode"] = json!("rename");
    request["items"][1]["name"] = json!("second");
    lib.commit(&request).unwrap();
    assert_eq!(lib.load().unwrap().entries.len(), 2);
    assert!(lib.commit(&request).is_err());
}

#[test]
fn secret_refs_are_resolved_only_for_launch_and_errors_are_redacted() {
    let key = format!("ENTROTECT_MISSING_{}", Uuid::new_v4().simple());
    let stored = mcp::normalize(&json!({
        "url":"https://example.invalid/fixture-secret?token=test",
        "http_headers":{"X-Key":"fixture-key"},
        "bearer_token_env_var":key
    }))
    .unwrap();
    let display = mcp::masked(&stored).to_string();
    assert!(!display.contains("fixture"));
    let error = mcp::resolve(stored).unwrap_err().to_string();
    assert!(error.contains(&key));
    assert!(!error.contains("fixture"));
    for invalid in ["..", "con", "a/b", "name:ads", "x.", "PrN.txt", "NUL"] {
        assert!(valid_name(invalid).is_err());
    }
}
#[test]
fn a_changed_source_invalidates_preview_and_does_not_overwrite_an_import() {
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::new(dir.path());
    let config = dir.path().join("mcp.json");
    fs::write(&config, r#"{"mcpServers":{"one":{"command":"a"}}}"#).unwrap();
    let request = preview(&lib, discover::read(&config).unwrap());
    fs::write(&config, r#"{"mcpServers":{"one":{"command":"b"}}}"#).unwrap();
    assert!(lib.commit(&request).is_err());
    assert!(lib.load().unwrap().entries.is_empty());
    let fresh = preview(&lib, discover::read(&config).unwrap());
    lib.commit(&fresh).unwrap();
    assert_eq!(
        unseal(&lib.load().unwrap().entries[0].secret).unwrap()["command"],
        "b"
    );
}
