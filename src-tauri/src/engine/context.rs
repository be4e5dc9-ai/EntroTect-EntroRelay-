use super::{
    agent,
    common::*,
    history::{self, History},
    rpc::OPEN_TIMEOUT,
    runtime::{workspace_ref, Connection, Mode, Runtime},
    store::Store,
};
use anyhow::{bail, Context, Result};
use entrotect_core::{context, project_key, zcode};
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;

#[derive(Default)]
pub enum Cursor {
    #[default]
    None,
    Kimi(i64),
    OpenCode(String),
}

pub struct ContextStore {
    pub store: Arc<Store>,
    pub runtime: Runtime,
}

impl ContextStore {
    pub fn call(&self, chat: &Value, action: &str, file: &Value) -> Result<Value> {
        Ok(context::storage(
            &self.store.root,
            &json!({"action":action,"id":chat["id"],"file":file}),
        )?)
    }

    pub fn database(&self, chat: &Value) -> Result<PathBuf> {
        Ok(self
            .store
            .directory(field(chat, "id")?)?
            .join("native/zcode/db.sqlite"))
    }

    pub fn binding(&self, chat: &Value, harness: Harness) -> Option<Value> {
        let binding = &chat["bindings"][harness.id()];
        let empty_seed = harness.agent()
            && binding["seed"]["policy"] == "bounded-v1"
            && nonempty(&binding["seed"]["file"]).is_some();
        if nonempty(&binding["sessionId"]).is_none() && !empty_seed {
            return None;
        }
        if harness.agent()
            && project_key(text(&binding["location"]))
                != project_key(file_path(
                    &self.runtime.location(harness, text(&chat["modelId"])),
                ))
        {
            return None;
        }
        Some(binding.clone())
    }

    pub async fn create_database(&self, chat: &Value) -> Result<()> {
        let (connection, _) = self
            .runtime
            .launch(chat, Harness::Zcode, Mode::Offline, None)
            .await?;
        let initialized = connection
            .rpc
            .request(
                "session/list",
                json!({"workspace":workspace_ref(chat)}),
                OPEN_TIMEOUT,
            )
            .await;
        let closed = connection.rpc.close().await;
        initialized?;
        closed
    }

    pub fn configure_zcode(&self, chat: &Value, session: &str) -> Result<()> {
        zcode::dispatch(
            &json!({"action":"configureModel","target":self.database(chat)?,"sessionId":session,
            "modelSelection":self.runtime.zcode_selection(chat)?}),
        )
        .map_err(|error| anyhow::anyhow!("{error}"))?;
        Ok(())
    }

    pub async fn create_headless(&self, chat: &Value) -> Result<Value> {
        self.create_database(chat).await?;
        let session = format!("sess_{}", Uuid::new_v4());
        zcode::dispatch(
            &json!({"action":"create","target":self.database(chat)?,"sessionId":session,
            "workspace":chat["workspace"],"title":chat["title"],"createdAt":chat["createdAt"]}),
        )
        .map_err(|error| anyhow::anyhow!("{error}"))?;
        self.configure_zcode(chat, &session)?;
        Ok(json!({"sessionId":session,"revision":chat["revision"]}))
    }

    fn description(chat: &Value, session: &str, harness: Harness) -> Value {
        json!({"id":session,"title":chat["title"],"cwd":chat["workspace"],"createdAt":chat["createdAt"],
            "updatedAt":chat["updatedAt"],"source":harness,"revision":chat["revision"]})
    }

    pub(super) fn save(
        &self,
        chat: &Value,
        session: &str,
        harness: Harness,
        archive: &[Value],
        retained: Option<&[Value]>,
    ) -> Result<Value> {
        Ok(context::save_snapshot(
            &self.store.root,
            field(chat, "id")?,
            Self::description(chat, session, harness),
            archive,
            retained,
            &json!(timestamp()),
        )?)
    }

    pub async fn snapshot(
        &self,
        chat: &mut Value,
        harness: Harness,
        live: Option<&Arc<Connection>>,
        prompt: Option<&str>,
        cursor: &Cursor,
    ) -> Result<Vec<Value>> {
        let binding = self.binding(chat, harness).context("尚未创建原生会话")?;
        let session = field(&binding, "sessionId")?;
        let mut checkpoint = Value::Null;
        let mut reports = Vec::new();
        let path = if harness.agent() {
            let history = self
                .read_agent(chat, harness, &binding, live, prompt, cursor)
                .await?;
            if !history
                .archive
                .iter()
                .any(|entry| entry["role"].is_string())
            {
                bail!("{} 尚未保存可转译的对话内容", harness.label());
            }
            chat["opaqueSummary"] = json!(history.opaque);
            let mut archive = history.archive;
            let mut retained = history.retained;
            if binding["seed"]["file"].is_string() {
                // Match exactly what was injected, including any shortened tool
                // output. Old bindings used the full, unbounded resume view.
                let view = if binding["seed"]["policy"] == "bounded-v1" {
                    "agentViews"
                } else {
                    "views"
                };
                let mut source = self.call(chat, view, &binding["seed"]["file"])?;
                let retained_source = if binding["seed"]["view"] == "archive" {
                    &source["archive"]
                } else {
                    &source["retained"]
                };
                let transferred = history::completed(rows(retained_source));
                let matching = history::completed(&archive);
                if matching.len() < transferred.len()
                    || !history::prefix_matches(&matching[..transferred.len()], &transferred)
                {
                    bail!(
                        "{} 的原生历史与导入记录不一致，已保留之前的统一上下文",
                        harness.label()
                    );
                }
                let boundary = transferred
                    .last()
                    .and_then(|_| matching.get(transferred.len() - 1))
                    .and_then(|entry| archive.iter().position(|item| std::ptr::eq(*entry, item)))
                    .map(|value| value + 1)
                    .unwrap_or(0);
                for (row, old) in retained
                    .iter_mut()
                    .zip(retained_source.as_array().into_iter().flatten())
                {
                    if row["callId"] == old["callId"]
                        && row["text"] == old["text"]
                        && row["output"] == old["output"]
                    {
                        for key in ["status", "turnStatus"] {
                            if !old[key].is_null() {
                                row[key] = old[key].clone();
                            }
                        }
                    }
                }
                let Value::Array(mut original) = source["archive"].take() else {
                    bail!("统一上下文缺少对话归档");
                };
                original.extend(archive.into_iter().skip(boundary));
                archive = original;
            }
            reports = history
                .reports
                .into_iter()
                .filter(|report| match cursor {
                    Cursor::Kimi(last) => report["turn"].as_i64().is_some_and(|turn| turn > *last),
                    Cursor::OpenCode(last) => text(&report["id"]) > last.as_str(),
                    Cursor::None => false,
                })
                .collect();
            if !reports.is_empty() {
                self.store.append(field(chat,"id")?,"native",
                &json!({"kind":"model-usage","harness":harness,"runSessionId":session,"reports":reports}))?;
            }
            checkpoint = history.checkpoint;
            self.save(chat, session, harness, &archive, Some(&retained))?
        } else {
            let action = if harness == Harness::Deepseek {
                "snapshotDeepseek"
            } else {
                "snapshotZcode"
            };
            context::storage(
                &self.store.root,
                &json!({"action":action,"id":chat["id"],
                "session":Self::description(chat,session,harness),"exportedAt":timestamp()}),
            )?
        };
        chat["canonicalPath"] = path;
        chat["canonicalRevision"] = chat["revision"].clone();
        chat["lastSyncAt"] = json!(now_ms());
        chat["bindings"][harness.id()]["revision"] = chat["revision"].clone();
        if !checkpoint.is_null() {
            chat["bindings"][harness.id()]["nativeCheckpoint"] = checkpoint;
        }
        Ok(reports)
    }

    pub(super) async fn read_agent(
        &self,
        chat: &Value,
        harness: Harness,
        binding: &Value,
        live: Option<&Arc<Connection>>,
        prompt: Option<&str>,
        cursor: &Cursor,
    ) -> Result<History> {
        let location = PathBuf::from(field(binding, "location")?);
        let session = field(binding, "sessionId")?;
        let workspace = field(chat, "workspace")?;
        match harness {
            Harness::Kimi => {
                let expected = match cursor {
                    Cursor::Kimi(last) => prompt.map(|text| (text, *last)),
                    _ => None,
                };
                history::kimi_checkpoint(&location, workspace, session, expected).await
            }
            Harness::Opencode => history::opencode_read(&location.join("opencode.db"), session),
            Harness::Codex => {
                if let Some(connection) = live.filter(|ready| ready.rpc.available()) {
                    return history::codex_read(connection, session).await;
                }
                let agent = self
                    .runtime
                    .connect_agent(harness, Path::new(workspace), false, text(&chat["modelId"]))
                    .await?;
                let result = history::codex_read(&agent, session).await;
                let closed = agent.rpc.close().await;
                result.and_then(|value| closed.map(|_| value))
            }
            _ => bail!("当前执行器不使用 ACP 会话"),
        }
    }

    pub fn details(&self, chat: &Value) -> Result<Value> {
        let file = if chat["canonicalPath"].is_string() {
            self.call(chat, "locate", &chat["canonicalPath"])?
        } else {
            Value::Null
        };
        let content = if file.is_null() {
            Value::Null
        } else {
            self.call(chat, "read", &file)?
        };
        let events = self
            .store
            .directory(field(chat, "id")?)?
            .join("native.jsonl");
        let native_events = optional_file(&events)?
            .map(|raw| raw.lines().filter(|line| !line.trim().is_empty()).count())
            .unwrap_or_default();
        Ok(json!({"canonical":content,"path":file,"nativeEvents":native_events}))
    }

    pub async fn prepare(
        &self,
        chat: &mut Value,
        harness: Harness,
        live: Option<&Arc<Connection>>,
    ) -> Result<()> {
        let binding = self.binding(chat, harness);
        if chat["canonicalPath"].is_string()
            && (chat["canonicalRevision"] == chat["revision"]
                || (chat["canonicalRevision"].is_null()
                    && binding
                        .as_ref()
                        .is_none_or(|reference| reference["revision"] == chat["revision"])))
        {
            let local = self.call(chat, "locate", &chat["canonicalPath"])?;
            if local.is_string() {
                chat["canonicalPath"] = local;
                chat["canonicalRevision"] = chat["revision"].clone();
                return Ok(());
            }
        }
        if binding.is_some() {
            return self
                .snapshot(chat, harness, live, None, &Cursor::None)
                .await
                .map(|_| ());
        }
        let id = field(chat, "id")?;
        let items = self.store.items(id)?;
        let convert = |item: &Value| {
            let value = nonempty(&item["text"])?;
            match text(&item["kind"]) {
                "user" | "assistant" => {
                    Some(json!({"role":item["kind"],"text":value,"time":item["time"]}))
                }
                "reasoning" => Some(json!({"kind":"reasoning","text":value,"time":item["time"]})),
                "tool" if item["toolName"].is_string() && item["status"] != "running" => {
                    Some(json!({"kind":"tool","callId":item["id"],
                    "name":item["toolName"],"arguments":nonempty(&item["input"]).unwrap_or("{}"),"output":value,"status":item["status"],"time":item["time"]}))
                }
                _ => None,
            }
        };
        let archive: Vec<_> = rows(&items).iter().filter_map(convert).collect();
        let mut retained = Vec::new();
        for item in rows(&items)
            .iter()
            .skip(chat["historyStart"].as_u64().unwrap_or_default() as usize)
        {
            if item["kind"] == "command"
                && !matches!(text(&item["status"]), "failed" | "error" | "cancelled")
            {
                match text(&item["commandName"]).trim_start_matches('/') {
                    "clear" | "reset" | "new" => retained.clear(),
                    "undo" | "rewind" => retained.truncate(
                        retained
                            .iter()
                            .rposition(|v: &Value| v["role"] == "user")
                            .unwrap_or(0),
                    ),
                    _ => (),
                }
            } else if item["hidden"] != true && item["revoked"] != true {
                retained.extend(convert(item))
            }
        }
        if !archive.iter().any(|item| item["role"].is_string()) {
            bail!("工作台中没有这条旧对话的本地上下文");
        }
        chat["canonicalPath"] = self.save(chat, id, harness, &archive, Some(&retained))?;
        chat["canonicalRevision"] = chat["revision"].clone();
        chat["lastSyncAt"] = json!(now_ms());
        Ok(())
    }

    pub fn recover_codex(&self, chat: &mut Value) -> Result<bool> {
        let Some(binding) = self
            .binding(chat, Harness::Codex)
            .filter(|value| value["seed"]["view"] == "archive")
        else {
            return Ok(false);
        };
        let Some(file) = nonempty(&chat["canonicalPath"]) else {
            return Ok(false);
        };
        let session = field(&binding, "sessionId")?;
        let directory = self.store.directory(field(chat, "id")?)?;
        let native = match fs::File::open(directory.join("native.jsonl")) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        let mut overflowed = false;
        for line in BufReader::new(native).lines() {
            let line = line?;
            if !line.contains(r#""method":"turn/completed""#) {
                continue;
            }
            let Ok(event) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let frame = &event["frame"]["params"];
            if event["harness"] == "codex"
                && event["runSessionId"] == session
                && frame["threadId"] == session
            {
                overflowed =
                    frame["turn"]["status"] == "failed" && agent::overflow(&frame["turn"]["error"]);
            }
        }
        if !overflowed {
            return Ok(false);
        }
        let source = self.call(chat, "views", &binding["seed"]["file"])?;
        let archive = rows(&source["archive"]);
        let retained = rows(&source["retained"]);
        if retained.is_empty()
            || history::completed(retained).len() >= history::completed(archive).len()
        {
            return Ok(false);
        }
        let current = self.call(chat, "views", &json!(file))?;
        let current = rows(&current["archive"]);
        let Some((last, prefix)) = current.split_last() else {
            return Ok(false);
        };
        if last["role"] != "user" || !history::same_content(prefix, archive) {
            return Ok(false);
        }
        chat["canonicalPath"] =
            self.save(chat, session, Harness::Codex, current, Some(retained))?;
        chat["canonicalRevision"] = chat["revision"].clone();
        Ok(true)
    }

    pub async fn seed(
        &self,
        chat: &Value,
        target: Harness,
        live: Option<&Arc<Connection>>,
    ) -> Result<Value> {
        let file = field(chat, "canonicalPath")?;
        let workspace = field(chat, "workspace")?;
        let workspace_path = Path::new(workspace);
        let session = match target {
            Harness::Deepseek => {
                let response = context::storage(
                    &self.store.root,
                    &json!({"action":"seedDeepseek","id":chat["id"],
                    "file":file,"workspace":workspace,"createdAt":chat["createdAt"]}),
                )?;
                text(&response).to_owned()
            }
            Harness::Zcode => {
                if !self
                    .database(chat)?
                    .metadata()
                    .is_ok_and(|meta| meta.len() > 0)
                {
                    self.create_database(chat).await?;
                }
                let session = format!("sess_{}", Uuid::new_v4());
                context::storage(
                    &self.store.root,
                    &json!({"action":"seedZcode","id":chat["id"],"file":file,
                    "seed":{"sessionId":session,"workspace":chat["workspace"],"title":chat["title"],
                        "modelSelection":self.runtime.zcode_selection(chat)?,"createdAt":chat["createdAt"]}}),
                )?;
                session
            }
            engine => {
                let entries = self.call(chat, "agentEntries", &chat["canonicalPath"])?;
                let location = self.runtime.location(engine, text(&chat["modelId"]));
                // An empty resume window (after a clear or a local command) can
                // still have an archive. Let the first turn open the native
                // session and merge into that archive from entry zero.
                if rows(&entries).is_empty() {
                    return Ok(json!({"revision":chat["revision"],"location":location,
                        "seed":{"file":file,"view":"resume","policy":"bounded-v1"}}));
                }
                let title = field(chat, "title")?;
                let selected = text(&chat["modelId"]);
                match engine {
                    Harness::Kimi => {
                        history::kimi_seed(&location, workspace, title, rows(&entries))?
                    }
                    Harness::Opencode => {
                        history::opencode_seed(
                            &self.runtime,
                            workspace_path,
                            title,
                            rows(&entries),
                            selected,
                        )
                        .await?
                    }
                    Harness::Codex => {
                        let client = match live {
                            Some(client) => client.clone(),
                            None => {
                                self.runtime
                                    .connect_agent(engine, workspace_path, false, selected)
                                    .await?
                            }
                        };
                        let model = self.runtime.agent_model(engine, selected);
                        let result = history::codex_seed(
                            &client,
                            workspace,
                            title,
                            rows(&entries),
                            model.as_deref(),
                        )
                        .await;
                        if live.is_none() {
                            client.rpc.close().await?;
                        }
                        result?
                    }
                    _ => unreachable!(),
                }
            }
        };
        if session.is_empty() {
            bail!("缺少原生会话绑定");
        }
        let mut binding = json!({"sessionId":session,"revision":chat["revision"]});
        if target.agent() {
            binding["location"] = json!(self.runtime.location(target, text(&chat["modelId"])));
            binding["seed"] = json!({"file":file,"view":"resume","policy":"bounded-v1"});
        }
        Ok(binding)
    }

    pub async fn verify(
        &self,
        chat: &Value,
        harness: Harness,
        live: Option<&Arc<Connection>>,
    ) -> Result<()> {
        let binding = self.binding(chat, harness).context("缺少原生会话绑定")?;
        let Some(id) = nonempty(&binding["sessionId"]) else {
            // A deferred seed has no native session to resume yet.
            return Ok(());
        };
        let workspace = field(chat, "workspace")?;
        let connection = if let Some(client) = live {
            client.clone()
        } else if harness.agent() {
            self.runtime
                .connect_agent(harness, Path::new(workspace), false, text(&chat["modelId"]))
                .await?
        } else {
            self.runtime
                .launch(chat, harness, Mode::Turn, None)
                .await?
                .0
        };
        let result = async {
            if let Some(agent) = &connection.agent {
                connection.ensure_account().await?;
                let model = self.runtime.agent_model(harness, text(&chat["modelId"]));
                let opened = agent.open(workspace, Some(id), model.as_deref()).await?;
                if opened["id"] != id {
                    bail!("执行器恢复了不同的会话");
                }
            } else if harness == Harness::Deepseek {
                if live.is_some() && connection.session.lock().unwrap().as_deref() == Some(id) {
                    return Ok(());
                }
                if live.is_none() {
                    self.runtime.initialize_deepseek(chat, &connection).await?;
                }
                connection
                    .rpc
                    .request("session/resume", json!({"sessionId":id}), OPEN_TIMEOUT)
                    .await?;
                *connection.session.lock().unwrap() = Some(id.to_owned());
            } else {
                if live.is_some() && connection.session.lock().unwrap().as_deref() == Some(id) {
                    return Ok(());
                }
                connection
                    .rpc
                    .request(
                        "session/resume",
                        json!({"sessionId":id,"workspace":workspace_ref(chat)}),
                        OPEN_TIMEOUT,
                    )
                    .await?;
                if live.is_some() {
                    connection.rpc.request(
                        "session/subscribe",
                        json!({"sessionId":id,"deliveryKind":"desktop-continuous","includeSnapshot":false}),
                        OPEN_TIMEOUT,
                    ).await?;
                    *connection.session.lock().unwrap() = Some(id.to_owned());
                }
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if live.is_some() {
            return result;
        }
        let closed = connection.rpc.close().await;
        let cleaned = if harness == Harness::Zcode {
            self.cleanup_provider(chat)
        } else {
            Ok(())
        };
        result.and(closed).and(cleaned)
    }

    pub fn cleanup_provider(&self, chat: &Value) -> Result<()> {
        let path = self
            .database(chat)?
            .parent()
            .unwrap()
            .join("provider.runtime.json");
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}
