use super::super::rpc::Command;
use super::*;
use std::io::BufRead;

pub(super) fn compatible(kind: &str, name: &str, _transport: &str, h: Harness) -> bool {
    kind == "skill"
        || match h {
            Harness::Deepseek => {
                name.len() <= 32
                    && name
                        .chars()
                        .all(|v| v.is_ascii_alphanumeric() || v == '_' || v == '-')
            }
            Harness::Codex => name
                .chars()
                .all(|v| v.is_ascii_alphanumeric() || v == '_' || v == '-'),
            _ => true,
        }
}
#[derive(Default)]
pub(in crate::engine) struct Effective {
    pub servers: BTreeMap<String, Value>,
    skills: BTreeMap<String, PathBuf>,
    hidden: Vec<PathBuf>,
    plugins: Vec<String>,
    pub stamp: String,
    native_servers: BTreeMap<String, Value>,
    native_skills: BTreeMap<String, PathBuf>,
}
impl Library {
    pub(in crate::engine) fn effective(
        &self,
        s: &Settings,
        h: Harness,
        scope: &str,
    ) -> Result<Effective> {
        let db = self.load()?;
        let mut out = Effective::default();
        let mut stamp = Vec::new();
        let dir = &s.connection(h).home;
        let native = discover::scan(s, h, scope, "");
        let mut found = BTreeMap::new();
        for row in &native {
            if row.error.is_empty() {
                found.insert((row.kind.as_str(), row.name.to_lowercase()), row);
            }
        }
        for row in found.values().filter(|v| !v.disabled) {
            // Only mirror user-level configuration into isolated homes. The Harness
            // must continue to decide whether to trust a project's own files.
            let path = Path::new(&row.origin);
            let user = path.starts_with(dir) && (!path.starts_with(scope) || scope.is_empty())
                || (h == Harness::Opencode && path.starts_with(discover::oc_root()));
            if !user {
                continue;
            }
            if matches!(h, Harness::Zcode | Harness::Deepseek) {
                if row.kind == "skill" {
                    out.native_skills.insert(row.name.clone(), row.path.clone());
                } else if h != Harness::Deepseek || !row.config["_plugin"].is_string() {
                    // Runtime already passes the original DSH patch layers, including
                    // on the shared API path. Never register the same plugin twice.
                    out.native_servers
                        .insert(row.name.clone(), row.config.clone());
                }
            }
            if row.kind == "skill"
                && matches!(h, Harness::Kimi | Harness::Codex | Harness::Opencode)
            {
                out.skills.insert(row.name.clone(), row.path.clone());
            }
            if row.kind == "mcp" && matches!(h, Harness::Kimi | Harness::Codex | Harness::Opencode)
            {
                out.servers.insert(row.name.clone(), row.config.clone());
            }
            stamp.push(format!(
                "{}:{}:{}:{}",
                row.kind, row.name, row.origin, row.hash
            ));
        }
        for item in db.entries.iter().filter(|v| v.active(h, scope)) {
            let cfg = if item.kind == "mcp" {
                unseal(&item.secret)?
            } else {
                Value::Null
            };
            if !compatible(&item.kind, &item.name, text(&cfg["transport"]), h) {
                continue;
            }
            let row = found
                .get(&(item.kind.as_str(), item.name.to_lowercase()))
                .copied();
            if let Some(row) = row.filter(|r| !r.disabled) {
                stamp.push(row.hash.clone());
                if row.hash == item.hash {
                    continue;
                }
                match item.choice(h, scope, row) {
                    Some(true) => continue,
                    None => bail!(
                        "{} · {} 需要选择扩展来源 / Choose a source in Settings",
                        h.label(),
                        item.name
                    ),
                    Some(false) => {
                        if item.kind == "mcp"
                            && !scope.is_empty()
                            && Path::new(&row.origin).starts_with(scope)
                            && matches!(h, Harness::Kimi | Harness::Codex | Harness::Zcode)
                        {
                            bail!("{} · 无法保证覆盖项目原生配置，请更名后使用 / Rename to avoid a project server collision", item.name)
                        }
                        if item.kind == "skill" {
                            out.hidden.push(row.path.join("SKILL.md"));
                            if !row.path.starts_with(dir)
                                && h != Harness::Codex
                                && h != Harness::Zcode
                                && h != Harness::Deepseek
                            {
                                bail!(
                                    "{} · Cannot override shared skill in this Harness",
                                    item.name
                                )
                            }
                        } else if h == Harness::Deepseek {
                            if let Some(id) = nonempty(&row.config["_plugin"]) {
                                out.plugins.push(id.to_owned())
                            } else if row.config.get("_plugin").is_some() {
                                bail!("{} · Cannot override an unnamed DeepSeek plugin", item.name)
                            }
                        }
                        if row.kind == "skill" {
                            out.skills.remove(&row.name);
                            out.native_skills.remove(&row.name);
                        } else {
                            out.servers.remove(&row.name);
                            out.native_servers.remove(&row.name);
                        }
                    }
                }
            }
            stamp.push(format!("{}:{}", item.id, item.hash));
            if item.kind == "skill" {
                out.skills
                    .insert(item.name.clone(), item.directory(&self.root)?);
            } else {
                out.servers.insert(item.name.clone(), cfg);
            }
        }
        out.stamp = digest(stamp.join("|"));
        Ok(out)
    }
}
// Runtime files contain opaque, user-bound tickets only. A child can serve
// stdio (including a remote HTTP service) without exposing its credentials
// in command arguments, project files, or the Harness environment.
pub(crate) fn worker(ticket: &str) -> Result<()> {
    let sealed = fs::read_to_string(ticket)?;
    let value = unseal(&sealed)?;
    if value["purpose"] == "entrotect.history.v1" {
        return super::super::library::serve(
            Path::new(text(&value["root"])),
            text(&value["scope"]),
        );
    }
    ensure!(value["purpose"] == "entrotect.mcp.v1", "Invalid ticket");
    let config = mcp::resolve(value["server"].clone())?;
    if config["command"].is_string() {
        let status = probe::process(&config).status()?;
        ensure!(status.success(), "MCP server exited");
    } else {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let client = {
            let _g = rt.enter();
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(15))
                .build()?
        };
        let mut session = probe::RemoteSession::default();
        for line in std::io::stdin().lock().lines() {
            let request: Value = serde_json::from_str(&line?)?;
            // Limit the wait for each response, not the lifetime of the SSE stream.
            let res = rt.block_on(async {
                tokio::time::timeout(
                    Duration::from_secs(120),
                    probe::http(&client, &config, &mut session, &request),
                )
                .await
                .context("MCP response timed out")?
            });
            if !request["id"].is_null() {
                println!("{}",res.unwrap_or_else(|_|json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32000,"message":"MCP request failed"}})));
            }
        }
    }
    Ok(())
}
fn mount(src: &Path, target: &Path) -> Result<()> {
    fs::create_dir_all(src)?;
    if fs::symlink_metadata(target).is_err() {
        junction::create(src, target)?;
    }
    ensure!(
        fs::canonicalize(src)? == fs::canonicalize(target)?,
        "Extension path already occupied"
    );
    Ok(())
}
fn skill_root(folder: &Path, paths: &BTreeMap<String, PathBuf>) -> Result<PathBuf> {
    let dest = folder.join("skills");
    fs::create_dir_all(&dest)?;
    for (name, path) in paths {
        valid_name(name)?;
        mount(path, &dest.join(name))?;
    }
    Ok(dest)
}
impl Effective {
    pub(in crate::engine) fn apply(
        &self,
        root: &Path,
        cmd: &mut Command,
        h: Harness,
        scope: &str,
        home: &Path,
    ) -> Result<Vec<Value>> {
        let isolated_dsh = h == Harness::Deepseek
            && cmd
                .env
                .get("DSH_HOME")
                .is_some_and(|p| Path::new(p) != home);
        let mut paths = self.skills.clone();
        let mut configured = self.servers.clone();
        if isolated_dsh || h == Harness::Zcode {
            configured.extend(self.native_servers.clone());
            paths.extend(self.native_skills.clone());
        }
        let builtin = "entrotect_history";
        if Path::new(scope).is_absolute() && Path::new(scope).is_dir() {
            ensure!(
                !configured.contains_key(builtin),
                "Reserved MCP name: entrotect_history"
            );
            configured.insert(
                builtin.into(),
                json!({"command":std::env::current_exe()?,"transport":"stdio","args":[],"env":{}}),
            );
        }
        if paths.is_empty() && configured.is_empty() {
            return Ok(vec![]);
        }
        let id = digest(format!(
            "{}|{}|{}|{}",
            h.id(),
            project_key(scope),
            file_path(home),
            self.stamp
        ));
        let dir = root.join("extensions/runtime").join(&id[..24]);
        let skills = skill_root(&dir, &paths)?;
        let mut servers = BTreeMap::new();
        for (name, c) in &configured {
            let resolved = mcp::resolve(c.clone())?;
            let direct = matches!(h, Harness::Opencode | Harness::Kimi)
                && c["command"].is_null()
                && c["transport"] != "sse"
                && object(&c["headers"]).is_empty()
                && c["url"] == resolved["url"]
                && !text(&c["url"]).contains(['?', '#']);
            let cfg = if direct {
                resolved
            } else {
                let ticket = dir.join(format!("{}.sealed", digest(name)));
                native::write_text(
                    &ticket,
                    &seal(&if name == builtin {
                        json!({"purpose":"entrotect.history.v1","root":root,"scope":scope})
                    } else {
                        json!({"purpose":"entrotect.mcp.v1","server":c})
                    })?,
                )?;
                json!({"command":std::env::current_exe()?,"args":["--extension-mcp",ticket],"transport":"stdio","env":{}})
            };
            servers.insert(name.clone(), cfg);
        }
        let mut acp = vec![];
        match h {
            Harness::Codex | Harness::Kimi => {
                fs::create_dir_all(home)?;
                for sub in ["sessions", "archived_sessions"] {
                    mount(&home.join(sub), &dir.join(sub))?;
                }
                if home.join("credentials").is_dir() {
                    mount(&home.join("credentials"), &dir.join("credentials"))?;
                }
                let config = home.join("config.toml");
                let raw = if config.is_file() {
                    fs::read_to_string(config)?
                } else {
                    String::new()
                };
                if h == Harness::Codex {
                    let mut config = toml::from_str::<toml::Table>(&raw)
                        .map_err(|_| anyhow!("Cannot merge Codex config.toml"))?;
                    let table = config
                        .entry("mcp_servers")
                        .or_insert_with(|| toml::Value::Table(Default::default()))
                        .as_table_mut()
                        .context("Invalid mcp_servers")?;
                    for (name, c) in &servers {
                        let source = &configured[name];
                        let mut row = json!({"command":c["command"],"args":c["args"]});
                        for k in [
                            "enabled_tools",
                            "disabled_tools",
                            "tool_timeout_sec",
                            "startup_timeout_sec",
                        ] {
                            if !source[k].is_null() {
                                row[k] = source[k].clone()
                            }
                        }
                        table.insert(name.clone(), toml::Value::try_from(row)?);
                    }
                    if !self.hidden.is_empty() {
                        let skills = config
                            .entry("skills")
                            .or_insert_with(|| toml::Value::Table(Default::default()))
                            .as_table_mut()
                            .context("Invalid skills")?;
                        let disabled = skills
                            .entry("config")
                            .or_insert_with(|| toml::Value::Array(vec![]))
                            .as_array_mut()
                            .context("Invalid skill config")?;
                        for path in &self.hidden {
                            disabled
                                .push(toml::Value::try_from(json!({"path":path,"enabled":false}))?);
                        }
                    }
                    native::write_text(&dir.join("config.toml"), &toml::to_string(&config)?)?;
                    cmd.env("CODEX_HOME", file_path(&dir));
                    cmd.env("CODEX_SQLITE_HOME", file_path(home));
                } else {
                    native::write_text(&dir.join("config.toml"), &raw)?;
                    cmd.env("KIMI_CODE_HOME", file_path(&dir));
                    for (name, c) in &servers {
                        acp.push(mcp::acp(name, c));
                    }
                }
            }
            Harness::Opencode => {
                let mut cfg = match cmd.env.get("OPENCODE_CONFIG_CONTENT") {
                    Some(v) => mcp::parse(v)?,
                    None => json!({}),
                };
                if !self.skills.is_empty() {
                    cfg["skills"]["paths"] = json!([skills]);
                }
                for (name, c) in &servers {
                    let v = if let Some(command) = nonempty(&c["command"]) {
                        let mut args = vec![json!(command)];
                        args.extend_from_slice(rows(&c["args"]));
                        json!({"type":"local","command":args,"environment":c["env"],"enabled":true})
                    } else {
                        json!({"type":"remote","url":c["url"],"headers":c["headers"],"enabled":true})
                    };
                    cfg["mcp"][name] = v;
                }
                cmd.env("OPENCODE_CONFIG_CONTENT", cfg.to_string());
            }
            Harness::Zcode => {
                let cfg_path = home.join(".zcode/cli/config.json");
                let mut cfg = if cfg_path.is_file() {
                    mcp::parse(&fs::read_to_string(cfg_path)?)?
                } else {
                    json!({})
                };
                for path in &self.hidden {
                    cfg["skill"][file_path(path)] = json!({"enable":false})
                }
                // Only project extension settings into the isolated CLI home.
                // Never persist the original provider settings or MCP environment.
                let mut roots = rows(&cfg["skills"]["roots"]).to_vec();
                cfg = json!({"skills":{},"skill":object(&cfg["skill"]),"mcp":{"servers":{}}});
                roots.push(json!(skills));
                if home.join(".agents/skills").is_dir() {
                    roots.push(json!(home.join(".agents/skills")));
                }
                cfg["skills"]["roots"] = json!(roots);
                for (name, c) in &servers {
                    cfg["mcp"]["servers"][name] = json!({"command":c["command"],"args":c["args"]});
                }
                native::write_json(&dir.join(".zcode/cli/config.json"), &cfg)?;
                cmd.env("USERPROFILE", file_path(&dir));
                cmd.env("HOME", file_path(&dir));
            }
            Harness::Deepseek => {
                let mut patch = vec![];
                if !paths.is_empty() {
                    let mut roots = vec![skills];
                    if !self.hidden.is_empty() {
                        for source in [
                            home.join("skills"),
                            super::home().join(".agents/skills"),
                            Path::new(scope).join(".agents/skills"),
                        ] {
                            for skill in skills::folders(&source, 2) {
                                if !self.hidden.contains(&skill.join("SKILL.md")) {
                                    if let Some(name) = skill.file_name() {
                                        let dest = dir.join("native-skills");
                                        fs::create_dir_all(&dest)?;
                                        if !dest.join(name).exists() {
                                            mount(&skill, &dest.join(name))?
                                        }
                                    }
                                }
                            }
                        }
                        roots.push(dir.join("native-skills"));
                    }
                    patch.push(json!({"id":"skill-filesystem","config":{"includeDefaultRoots":self.hidden.is_empty(),"customSkillDirs":roots}}));
                }
                for name in &self.plugins {
                    patch.push(json!({"id":name,"disabled":true}));
                }
                for (name, c) in &servers {
                    patch.push(json!({"insert":[{"id":format!("entrotect-mcp-{name}"),"name":"@deepseek-ai/dsh-mcp-client",
                "config":{"serverName":name,"transport":"stdio","command":c["command"],"args":c["args"]}}]}));
                }
                let file = dir.join("desktop.patch.yml");
                native::write_json(&file, &patch)?;
                cmd.args.extend(["--patch".into(), file_path(&file).into()]);
            }
        }
        Ok(acp)
    }
}
