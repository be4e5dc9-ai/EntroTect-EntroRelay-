use super::*;
pub fn oc_root() -> PathBuf {
    from_env("XDG_CONFIG_HOME", home().join(".config")).join("opencode")
}
pub fn roots(s: &Settings, h: Harness, scope: &str) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let dir = &s.connection(h).home;
    let mut folders = vec![home().join(".agents/skills"), dir.join("skills")];
    let mut files = vec![];
    let project = Path::new(scope);
    let scoped = project.is_absolute() && project.is_dir();
    if scoped {
        folders.push(project.join(".agents/skills"))
    }
    match h {
        Harness::Codex => {
            files.push(dir.join("config.toml"));
            if scoped {
                files.push(project.join(".codex/config.toml"));
                folders.push(project.join(".codex/skills"));
            }
        }
        Harness::Kimi => {
            files.push(dir.join("mcp.json"));
            if scoped {
                files.extend([
                    project.join(".mcp.json"),
                    project.join(".kimi-code/mcp.json"),
                ]);
                folders.push(project.join(".kimi-code/skills"));
            }
        }
        Harness::Zcode => {
            folders.push(dir.join(".zcode/skills"));
            files.extend([
                dir.join(".zcode/cli/config.json"),
                dir.join(".zcode/mcp.json"),
            ]);
            if scoped {
                folders.push(project.join(".zcode/skills"));
                files.push(project.join(".zcode/cli/config.json"));
            }
        }
        Harness::Opencode => {
            let base = oc_root();
            folders.extend([base.join("skills"), base.join("skill")]);
            for file in ["opencode.json", "opencode.jsonc", "config.json"] {
                files.extend([base.join(file), dir.join(file)]);
            }
            if let Some(file) = std::env::var_os("OPENCODE_CONFIG") {
                files.push(file.into())
            }
            if scoped {
                folders.extend([
                    project.join(".opencode/skills"),
                    project.join(".opencode/skill"),
                ]);
                files.extend([
                    project.join("opencode.json"),
                    project.join("opencode.jsonc"),
                    project.join(".opencode/opencode.json"),
                ]);
            }
        }
        Harness::Deepseek => {
            files.extend(
                [
                    "mcp.json",
                    "settings.yaml",
                    "cordis.patch.yml",
                    "profiles/sdk/cordis.patch.yml",
                ]
                .map(|p| dir.join(p)),
            );
            if scoped {
                folders.push(project.join(".dsh/skills"));
            }
        }
    }
    (folders, files)
}
fn plugins(v: &Value, list: &mut Vec<(String, Value)>) {
    for r in rows(v) {
        let cfg = &r["config"];
        if let Some(name) = nonempty(&cfg["serverName"]) {
            let mut c = cfg.clone();
            c["disabled"] = r["disabled"].clone();
            c["_plugin"] = r["id"].clone();
            list.push((name.into(), c));
        }
        plugins(&r["insert"], list);
        plugins(cfg, list);
    }
}
pub(super) fn read(path: &Path) -> Result<Vec<Candidate>> {
    ensure!(
        fs::metadata(path)?.len() < 8 * 1024 * 1024,
        "Config too large"
    );
    let raw = fs::read_to_string(path)?;
    let yaml = matches!(
        path.extension().and_then(|p| p.to_str()),
        Some("yml" | "yaml")
    );
    let v: Value = if yaml {
        serde_yaml_ng::from_str(&raw)?
    } else {
        mcp::parse(raw.trim_start_matches('\u{feff}'))?
    };
    let origin = file_path(path);
    let mut out = vec![];
    if yaml {
        let mut list = vec![];
        plugins(&v, &mut list);
        for (name, c) in list {
            if let Ok(mut row) = Candidate::mcp(&name, &c, origin.into()) {
                row.disabled = c["disabled"] == true;
                row.config["_plugin"] = c["_plugin"].clone();
                out.push(row)
            }
        }
    }
    if v["mcp_servers"].is_object() || v["mcpServers"].is_object() || v["mcp"].is_object() {
        out.extend(mcp::candidates(&v, "", origin));
    }
    Ok(out)
}
pub fn scan(s: &Settings, h: Harness, scope: &str, kind: &str) -> Vec<Candidate> {
    let (folders, files) = roots(s, h, scope);
    let mut found = vec![];
    let mut seen = std::collections::HashSet::new();
    if kind != "skill" {
        for file in files {
            if file.is_file() && seen.insert(project_key(file_path(&file))) {
                match read(&file) {
                    Ok(mut list) => found.append(&mut list),
                    Err(_) => found.push(Candidate::invalid(
                        file_path(&file),
                        "Cannot read configuration",
                    )),
                }
            }
        }
    }
    if kind != "mcp" {
        for root in folders {
            for path in skills::folders(&root, 4) {
                if !seen.insert(project_key(file_path(&path))) {
                    continue;
                }
                let origin = file_path(&path).to_owned();
                match skills::inspect(&path) {
                    Ok((name, hash, files, desc)) => found.push(Candidate {
                        kind: "skill".into(),
                        name,
                        desc,
                        path,
                        hash,
                        origin,
                        files,
                        ..Default::default()
                    }),
                    Err(_) => found.push(Candidate::invalid(&origin, "Cannot import this skill")),
                }
            }
        }
    }
    found
}
