use super::{
    agent::{self, slash},
    common::*,
    context::Cursor,
    history, permissions,
    projection::Projection,
    rpc::{self, Event, OPEN_TIMEOUT, TURN_TIMEOUT},
    runtime::{workspace_ref, zcode_model, Connection, Mode},
    wait_turn, zcode_commands, Approval, Engine, Turn, Work,
};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Map, Value};
use std::{path::Path, sync::Arc, time::Duration};
use tokio::sync::{broadcast, oneshot, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const PAUSE: Duration = Duration::from_secs(10);

struct Input {
    files: Value,
    text: String,
    submission: Option<String>,
    ready: Option<oneshot::Sender<Result<(), String>>>,
}

impl Input {
    fn signal(&mut self, result: Result<(), String>) {
        if let Some(ready) = self.ready.take() {
            let _ = ready.send(result);
        }
    }
}

struct Running<'a> {
    desk: &'a Engine,
    delivery: &'a super::attachments::Delivery,
    id: String,
    engine: Harness,
    connection: Arc<Connection>,
    projection: Projection,
    started: std::time::Instant,
    session: String,
    cursor: Cursor,
    compact: bool,
    turn: Arc<Turn>,
    engaged: bool,
    native_error: Option<String>,
    command_item: Option<Value>,
    native_command: Option<String>,
    last_acp_phase: &'static str,
}

impl Engine {
    pub(super) async fn send(
        self: &Arc<Self>,
        id: &str,
        text: &str,
        submission: Option<&str>,
        files: &Value,
    ) -> Result<Value> {
        let text = if text.trim().is_empty() && !rows(files).is_empty() {
            "请查看附件"
        } else {
            text.trim()
        };
        if text.is_empty() {
            bail!("请输入任务内容");
        }
        if text == "/" {
            bail!("请选择一条斜杠命令");
        }
        let chat = self.store().get(id)?;
        if slash(text).is_some() && !rows(files).is_empty() {
            bail!("请分开发送斜杠命令和附件")
        }
        if submission.is_some_and(|value| chat["lastSubmission"] == value) {
            return Ok(Value::Null);
        }
        if chat["uncertain"] == true {
            bail!("上次任务的执行结果未知，请在上下文中核对后继续。")
        }
        if chat["workspaceMissing"] == true || !Path::new(field(&chat, "workspace")?).is_dir() {
            bail!("项目目录已不存在，请点击项目目录按钮重新选择");
        }
        self.allowance(&chat, text)?;
        let engine = Harness::parse(&chat["harness"])?;
        let (done, _) = watch::channel(false);
        let turn = Arc::new(Turn {
            cancel: CancellationToken::new(),
            done,
        });
        let permit = self.reservation(id, Work::Turn(turn.clone()))?;
        if engine == Harness::Zcode {
            self.runtime().zcode_selection(&chat)?;
        }
        self.remember(engine, Some(id));
        let (sender, ack) = oneshot::channel();
        let service = self.clone();
        let input = Input {
            files: files.clone(),
            text: text.into(),
            submission: submission.map(str::to_owned),
            ready: Some(sender),
        };
        tokio::spawn(async move {
            let _permit = permit;
            service.run(chat, engine, input, turn).await;
        });
        ack.await
            .context("任务启动结束前连接已关闭")?
            .map_err(|error| anyhow!(error))?;
        Ok(Value::Null)
    }

    pub(super) async fn stop(&self, id: &str) -> Result<Value> {
        let mut chat = self.store().get(id)?;
        let turn = self
            .operations
            .lock()
            .unwrap()
            .work
            .get(id)
            .and_then(|work| match work {
                Work::Turn(turn) => Some(turn.clone()),
                _ => None,
            });
        if let Some(turn) = turn {
            if matches!(text(&chat["state"]), "starting" | "running" | "waiting") {
                self.state(&mut chat, "stopping", None)?;
            }
            turn.cancel.cancel();
            wait_turn(&turn, Duration::from_secs(18)).await?;
        }
        Ok(Value::Null)
    }

    async fn run(&self, mut chat: Value, engine: Harness, mut input: Input, turn: Arc<Turn>) {
        let id = text(&chat["id"]).to_owned();
        if chat["branchHidden"] == true {
            chat["branchHidden"] = json!(false);
            if let Err(e) = self.store().save_branch(chat.clone()) {
                input.signal(Err(e.to_string()));
                return;
            }
        }
        let initial = chat.clone();
        let mut task = self
            .run_turn(&mut chat, engine, &mut input, turn.clone())
            .await;
        if input.ready.is_some()
            && !turn.cancel.is_cancelled()
            && initial["canonicalRevision"] == initial["revision"]
            && initial["canonicalPath"].is_string()
            && task.as_ref().err().is_some_and(super::handoff::missing)
        {
            let _ = self.release(&id).await;
            chat = initial.clone();
            chat["bindings"][engine.id()] = Value::Null;
            task = self
                .run_turn(&mut chat, engine, &mut input, turn.clone())
                .await;
        }
        let error = task.as_ref().err().map(ToString::to_string);
        if input.ready.is_some() {
            chat = initial;
        } else if error.as_deref().is_some_and(|e| {
            let reason = e.to_ascii_lowercase();
            [
                "connection closed",
                "broken pipe",
                "timed out",
                "rpc timeout",
                "超时",
                "连接已关闭",
                "进程意外退出",
            ]
            .iter()
            .any(|s| reason.contains(s))
        }) && !turn.cancel.is_cancelled()
        {
            chat["uncertain"] = json!(true);
        }
        if task.is_err() {
            let _ = self.release(&id).await;
        }
        self.clear_approvals(&id);
        if engine == Harness::Zcode {
            if let Err(error) = self.context.cleanup_provider(&chat) {
                self.diagnostic(&id, error.to_string());
            }
        }
        self.trim_residents(&id, engine).await;
        if let Err(failure) = self.state(
            &mut chat,
            if error.is_some() && !turn.cancel.is_cancelled() {
                "error"
            } else {
                "idle"
            },
            error.as_deref().filter(|_| !turn.cancel.is_cancelled()),
        ) {
            self.diagnostic(&id, failure.to_string());
        }
        input.signal(match error {
            Some(e) if !turn.cancel.is_cancelled() => Err(e),
            _ => Ok(()),
        });
    }

    async fn run_turn(
        &self,
        chat: &mut Value,
        engine: Harness,
        input: &mut Input,
        turn: Arc<Turn>,
    ) -> Result<()> {
        let recover =
            engine == Harness::Codex && chat["state"] == "error" && slash(&input.text).is_none();
        let overflow =
            agent::overflow(&chat["error"]) || text(&chat["error"]).contains("上下文已满");
        chat.as_object_mut().unwrap().remove("turnMetrics");
        self.state(chat, "starting", None)?;
        let id = field(chat, "id")?.to_owned();
        let workspace = field(chat, "workspace")?.to_owned();
        let model = nonempty(&chat["modelId"])
            .map(str::to_owned)
            .unwrap_or_else(|| self.runtime().preferences().default_model(engine));
        let command = slash(&input.text).map(|(name, args)| (name.to_owned(), args.to_owned()));
        let compact = matches!(
            command.as_ref().map(|(name, _)| name.as_str()),
            Some("compact")
        );
        let local = engine == Harness::Kimi
            && command.as_ref().is_some_and(|(name, _)| {
                matches!(name.as_str(), "help" | "status" | "usage" | "mcp" | "tasks")
            });
        let headless = engine == Harness::Zcode
            && self.runtime().configuration(chat, engine).auth_mode != AuthMode::Api;
        let revision = chat["revision"].as_u64().unwrap_or_default();
        if compact && revision == 0 && engine.agent() {
            bail!("请先开始对话，再压缩上下文");
        }
        let budget = self.allowance(chat, &input.text)?;
        let previous = self.context.binding(chat, engine);
        let used = chat["contextUsage"]["usedTokens"]
            .as_u64()
            .or_else(|| chat["bindings"][engine.id()]["estimate"].as_u64())
            .unwrap_or_default() as usize;
        let mut replay =
            previous.is_none() || chat["bindings"][engine.id()]["replayAttachments"] == true;
        let mut delivery = self.delivery(
            chat,
            engine,
            &input.text,
            &input.files,
            budget,
            replay && command.is_none(),
        );
        if revision > 0
            && (previous.is_none()
                || command.is_none()
                    && (overflow || used + delivery.reserve > budget || chat["rebuild"] == true))
        {
            self.context.prepare(chat, engine, None).await?;
            if recover {
                self.context.recover_codex(chat)?;
            }
            self.release(&id).await?;
            replay = command.is_none();
            chat["bindings"][engine.id()]["delivered"] = json!([]);
            delivery = self.delivery(chat, engine, &input.text, &input.files, budget, replay);
            chat["attachmentReserve"] = json!(delivery.reserve);
            chat["forceShrink"] = json!(overflow || used + delivery.reserve > budget);
            let source = chat.clone();
            self.handoff(chat, &source, engine, &input.text, true, None)
                .await?;
            for key in [
                "contextUsage",
                "attachmentReserve",
                "forceShrink",
                "rebuild",
            ] {
                chat.as_object_mut().unwrap().remove(key);
            }
        }
        if headless && self.context.binding(chat, engine).is_none() {
            chat["bindings"][engine.id()] = self.context.create_headless(chat).await?;
        }
        if headless {
            let session = field(&chat["bindings"][engine.id()], "sessionId")?;
            self.context.configure_zcode(chat, session)?;
            if let Some((name, _)) = &command {
                let commands = self
                    .commands(&json!({"harness":engine,"workspace":workspace,"modelId":model}))
                    .await?;
                require_command(engine, name, &commands)?;
            }
        }
        if turn.cancel.is_cancelled() {
            bail!("已暂停启动");
        }
        let (connection, mut events) = if headless {
            self.runtime()
                .launch(chat, engine, Mode::Turn, Some(&delivery.text))
                .await?
        } else {
            let mut connection = self.resident(chat, engine, false).await?;
            if engine == Harness::Zcode {
                self.runtime().refresh_zcode_provider(chat).await?;
                let refreshed = connection
                    .rpc
                    .request(
                        "provider/refreshRegistry",
                        json!({"reason":"entrotect-turn"}),
                        Duration::from_secs(15),
                    )
                    .await;
                if let Err(error) = refreshed {
                    self.diagnostic(&id, format!("ZCode 将重新启动。{error}"));
                    self.release(&id).await?;
                    if turn.cancel.is_cancelled() {
                        bail!("已暂停启动");
                    }
                    connection = self.resident(chat, engine, false).await?;
                }
            }
            let events = connection.rpc.subscribe();
            (connection, events)
        };
        // Kimi retains the tool registry in a resumed native session.
        // Re-seed from the last canonical snapshot only when that registry
        // changes. Keep the workbench conversation and its full display log.
        let mut binding = self.context.binding(chat, engine);
        if engine == Harness::Kimi {
            let stamp = &connection.extension_stamp;
            if let Some(prior) = binding.as_ref() {
                if revision > 0 && prior["extensionStamp"].as_str().is_some_and(|s| s != stamp) {
                    self.context.prepare(chat, engine, None).await?;
                    let source = chat.clone();
                    self.handoff(chat, &source, engine, &input.text, true, None)
                        .await?;
                    binding = self.context.binding(chat, engine);
                    delivery = self.delivery(
                        chat,
                        engine,
                        &input.text,
                        &input.files,
                        budget,
                        command.is_none(),
                    );
                }
            }
        }
        if connection
            .agent
            .as_ref()
            .is_some_and(|agent| !agent.supports_images())
            && !delivery.images.is_empty()
        {
            delivery.skip_images();
        }
        chat["attachmentWarnings"] = json!(delivery.notices);
        let previous = binding.as_ref().and_then(|row| nonempty(&row["sessionId"]));
        let mut session = previous
            .map(str::to_owned)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let mut agent_session = Value::Null;
        let selected = self.runtime().agent_model(engine, text(&chat["modelId"]));
        let config = self.runtime().configuration(chat, engine);
        let known_session = connection.session.lock().unwrap().clone();
        let mut effort = None;
        let mut default_effort = None;
        if let Some(agent) = &connection.agent {
            connection.ensure_account().await?;
            agent_session = agent
                .open(&workspace, previous, selected.as_deref())
                .await?;
            if let Some(mode) = permissions::selected(chat, engine).filter(|_| !local) {
                agent.configure_permissions(&agent_session, mode).await?;
            }
            session = field(&agent_session, "id")?.to_owned();
            if let Some((name, _)) = &command {
                require_command(engine, name, &agent.commands(&session).await)?;
            }
            if engine == Harness::Codex
                && compact
                && command.as_ref().is_some_and(|(_, args)| !args.is_empty())
            {
                bail!("Codex 的 /compact 不接收参数");
            }
            if !local {
                let level = format!("{}:{}", engine.id(), model.to_ascii_lowercase());
                let requested =
                    nonempty(&chat["reasoningByModel"][&level]).or(config.reasoning.as_deref());
                if requested.is_some() || chat["reasoningByModel"][&level].is_string() {
                    let declaration = if engine == Harness::Codex {
                        self.models(engine, &workspace, &model).await?["reasoning"].clone()
                    } else {
                        agent.reasoning(&agent_session, &model)
                    };
                    effort = requested
                        .and_then(|value| {
                            rows(&declaration["levels"])
                                .iter()
                                .find(|item| item["id"] == value || item["nativeValue"] == value)
                        })
                        .and_then(|item| nonempty(&item["nativeValue"]))
                        .map(str::to_owned);
                    default_effort = nonempty(&declaration["defaultLevel"]).map(str::to_owned);
                    if requested.is_some() && effort.is_none() {
                        self.diagnostic(&id, "原生模型已调整思考档位，本轮使用默认值。");
                    }
                }
            }
        } else if engine == Harness::Deepseek {
            if known_session.as_deref() != Some(&session) {
                if previous.is_some() {
                    connection
                        .rpc
                        .request("session/resume", json!({"sessionId":session}), OPEN_TIMEOUT)
                        .await?;
                } else if command.is_some() || permissions::selected(chat, engine).is_some() {
                    connection
                        .rpc
                        .request(
                            "session/working-directory/get",
                            json!({"sessionId":session}),
                            OPEN_TIMEOUT,
                        )
                        .await?;
                }
            }
            if let Some(mode) = permissions::selected(chat, engine) {
                connection
                    .rpc
                    .control("set-permission", Some(&session), Some(mode), OPEN_TIMEOUT)
                    .await?;
            }
            if let Some((name, _)) = &command {
                let commands = connection
                    .rpc
                    .control("list", Some(&session), None, Duration::from_secs(8))
                    .await?;
                require_command(engine, name, &commands)?;
            }
        } else if !headless {
            if let Some((name, _)) = &command {
                require_command(engine, name, &zcode_commands(chat, &connection).await?)?;
            }
            let model = zcode_model(&config);
            if known_session.as_deref() != Some(&session) {
                if previous.is_some() {
                    connection
                        .rpc
                        .request(
                            "session/resume",
                            json!({"sessionId":session,"workspace":workspace_ref(chat)}),
                            OPEN_TIMEOUT,
                        )
                        .await?;
                } else {
                    let mut params = json!({"sessionId":session,"workspace":workspace_ref(chat),"mode":"build","titleGenerationEnabled":false});
                    if let Some(model) = &model {
                        params["model"] = model.clone();
                    }
                    let result = connection
                        .rpc
                        .request("session/create", params, OPEN_TIMEOUT)
                        .await?;
                    if let Some(value) = nonempty(&result["session"]["id"])
                        .or_else(|| nonempty(&result["sessionId"]))
                    {
                        session = value.into();
                    }
                }
            }
            if let Some(model) = model {
                connection
                    .rpc
                    .request(
                        "session/setModel",
                        json!({"sessionId":session,"model":model}),
                        OPEN_TIMEOUT,
                    )
                    .await?;
            }
            if let Some(mode) = permissions::selected(chat, engine) {
                connection
                    .rpc
                    .request(
                        "session/setMode",
                        json!({"sessionId":session,"mode":mode}),
                        OPEN_TIMEOUT,
                    )
                    .await?;
            }
            if known_session.as_deref() != Some(&session) {
                connection.rpc.request("session/subscribe",json!({"sessionId":session,"deliveryKind":"desktop-continuous","includeSnapshot":false}),OPEN_TIMEOUT).await?;
            }
        }
        if turn.cancel.is_cancelled() {
            if headless {
                connection.rpc.close().await?;
            }
            bail!("已暂停启动");
        }
        let cursor = match engine {
            Harness::Kimi if !local => {
                let previous = binding
                    .as_ref()
                    .and_then(|row| row["nativeCheckpoint"]["turnId"].as_i64())
                    .or_else(|| {
                        previous.and_then(|previous| {
                            history::kimi_read(&connection.location, &workspace, previous)
                                .ok()?
                                .turn
                        })
                    })
                    .unwrap_or(-1);
                Cursor::Kimi(previous)
            }
            Harness::Opencode => Cursor::OpenCode(
                history::opencode_cursor(&connection.location.join("opencode.db"), &session)
                    .unwrap_or_default(),
            ),
            _ => Cursor::None,
        };
        *connection.session.lock().unwrap() = Some(session.clone());
        let mut binding = binding.unwrap_or_else(|| json!({}));
        binding["sessionId"] = json!(session);
        binding["revision"] = json!(revision);
        binding["extensionStamp"] = json!(connection.extension_stamp);
        if engine.agent() {
            binding["location"] = json!(connection.location);
        }
        chat["bindings"][engine.id()] = binding;
        if !local {
            if chat["title"] == "新对话" {
                chat["title"] = json!(input.text.chars().take(30).collect::<String>());
            }
            chat["updatedAt"] = json!(now_ms());
            chat["revision"] = json!(revision + 1);
        }
        let input_id = input
            .submission
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let item = if let Some((name, args)) = &command {
            json!({"id":input_id,"kind":"command","commandName":name,"input":args,"text":"",
            "status":"running","harness":engine,"time":now_ms()})
        } else {
            json!({"id":input_id,"kind":"user","revision":chat["revision"],"attachments":input.files,"text":input.text,"harness":engine,"time":now_ms()})
        };
        if command.is_none() {
            let mut active = rows(&chat["activeAttachments"]).to_vec();
            for file in rows(&input.files) {
                let mut f = file.clone();
                f["promptHash"] = json!(super::attachments::digest(input.text.as_bytes()));
                active.retain(|prior| prior["hash"] != f["hash"]);
                active.push(f);
            }
            chat["activeAttachments"] = json!(active);
            chat["bindings"][engine.id()]["replayAttachments"] = json!(false);
        }
        self.insert(&id, item.clone())?;
        if let Some(submission) = &input.submission {
            chat["lastSubmission"] = json!(submission);
        }
        if !local {
            let settings = self.runtime().preferences();
            let provider = match settings.api_route(engine, &model) {
                Some(super::settings::ApiRoute::Provider(id)) => {
                    settings.provider(&id).map(|entry| entry.name.as_str())
                }
                _ => None,
            };
            let native = nonempty(&json!(config.model))
                .map(str::to_owned)
                .or(selected.clone());
            self.store().append(
                &id,
                "native",
                &json!({"kind":"usage-route","harness":engine,"runSessionId":session,
                "provider":provider,"model":native,"time":now_ms()}),
            )?;
        }
        self.state(chat, "running", None)?;
        input.signal(Ok(()));
        let mut running = Running {
            desk: self,
            delivery: &delivery,
            id: id.clone(),
            engine,
            connection: connection.clone(),
            started: std::time::Instant::now(),
            projection: Projection::new(
                engine,
                if config.model.is_empty() {
                    model
                } else {
                    config.model
                },
                chat,
            ),
            session,
            cursor,
            compact,
            turn: turn.clone(),
            engaged: false,
            native_error: None,
            command_item: command.as_ref().map(|_| item.clone()),
            native_command: None,
            last_acp_phase: "prompt",
        };
        let mut result = match engine {
            Harness::Deepseek => {
                running
                    .deepseek(&mut events, chat, &delivery.text, command.as_ref())
                    .await
            }
            Harness::Zcode => {
                running
                    .zcode(&mut events, chat, &delivery.text, command.as_ref())
                    .await
            }
            Harness::Codex => {
                running
                    .codex(
                        &mut events,
                        chat,
                        command.as_ref(),
                        selected.as_deref(),
                        effort.or(default_effort).as_deref(),
                    )
                    .await
            }
            _ => {
                running
                    .acp(
                        &mut events,
                        chat,
                        &mut agent_session,
                        selected.as_deref(),
                        effort.as_deref(),
                        default_effort.as_deref(),
                    )
                    .await
            }
        };
        let elapsed = running.started.elapsed().as_secs_f64();
        if turn.cancel.is_cancelled() && result.is_err() {
            self.diagnostic(&id, "原生暂停尚未确认，将关闭执行器。");
            let closed = connection.rpc.close().await;
            result = closed.map(|_| false);
        }
        if headless {
            let closed = connection.rpc.close().await;
            if result.is_ok() {
                result = closed.map(|_| false);
            }
        }
        while let Ok(event) = events.try_recv() {
            if let Event::Frame(frame) = event {
                running.record(chat, &frame).await?;
            }
        }
        let unconfirmed_compaction =
            engine == Harness::Kimi && compact && (result.is_err() || turn.cancel.is_cancelled());
        if let Some(mut item) = running.command_item.take() {
            if item["status"] == "running" || result.is_err() {
                item["status"] = json!(if result.is_ok() { "done" } else { "error" });
            }
            if unconfirmed_compaction && turn.cancel.is_cancelled() {
                item["text"] = json!("已停止等待 Kimi Code 保存压缩摘要");
            } else if compact && result.is_ok() && (item["text"] == "" || engine == Harness::Kimi) {
                item["text"] = json!(format!("{} 已结束上下文压缩", engine.label()));
            }
            if let Err(error) = &result {
                item["text"] = json!(error.to_string());
            }
            self.insert(&id, item)?;
        }
        if result.is_ok() && engine == Harness::Deepseek {
            if let Some((_, args)) = command
                .as_ref()
                .filter(|(name, args)| name == "permission" && !args.trim().is_empty())
            {
                if let Ok(mode) = connection
                    .rpc
                    .control("permissions", Some(&running.session), None, PAUSE)
                    .await
                {
                    if mode["current"] == args.trim() {
                        chat["permissionByHarness"][engine.id()] = mode["current"].clone();
                    }
                }
            }
        }
        self.state(chat, "syncing", None)?;
        if engine == Harness::Deepseek && result.is_ok() && connection.rpc.available() {
            if !turn.cancel.is_cancelled() {
                let _ = connection
                    .rpc
                    .request("session/wait", json!({"sessionId":running.session}), PAUSE)
                    .await;
            }
            if let Err(error) = connection
                .rpc
                .control("flush", Some(&running.session), None, PAUSE)
                .await
            {
                self.diagnostic(
                    &id,
                    format!("DeepSeek 写盘尚未确认，将在进程退出后保存。{error}"),
                );
                self.release(&id).await?;
            } else if let Ok(usage) = connection
                .rpc
                .control(
                    "context",
                    Some(&running.session),
                    None,
                    Duration::from_secs(3),
                )
                .await
            {
                running.projection.native_usage(&usage);
            }
        }
        if let Some(usage) = running.projection.context.take() {
            if usage["windowTokens"].as_u64().is_some_and(|n| n > 0) {
                let model = nonempty(&chat["modelId"]).unwrap_or_else(|| text(&usage["modelId"]));
                let key = format!("{}|{}", engine.id(), model);
                chat["reportedWindows"][key] = usage["windowTokens"].clone();
            }
            chat["contextUsage"] = usage;
        }
        if !local
            && !unconfirmed_compaction
            && chat["bindings"][engine.id()]["sessionId"].is_string()
        {
            let prompt = if !turn.cancel.is_cancelled() && result.is_ok() && command.is_none() {
                Some(delivery.text.as_str())
            } else {
                None
            };
            let saved = self
                .context
                .snapshot(chat, engine, Some(&connection), prompt, &running.cursor)
                .await;
            if result.is_ok() {
                for report in saved? {
                    running.projection.metrics.record(
                        text(&report["id"]).to_owned(),
                        report["output"].as_u64(),
                        report["input"].as_u64(),
                        report["cached"].as_u64(),
                    );
                }
            }
        }
        if result.is_ok() && !turn.cancel.is_cancelled() {
            if command.as_ref().is_some_and(|(name, _)| {
                matches!(name.as_str(), "undo" | "clear" | "reset" | "rewind" | "new")
            }) {
                chat["historyBoundary"] = json!(true);
                chat["activeAttachments"] = json!([]);
                if command
                    .as_ref()
                    .is_some_and(|(name, _)| matches!(name.as_str(), "undo" | "rewind"))
                {
                    self.restore_prior_attachments(chat)?;
                }
            }
            if compact && chat["canonicalRevision"] == chat["revision"] {
                self.filter_attachments(chat)?;
            }
            if command.is_none() {
                let mut confirmed = rows(&chat["bindings"][engine.id()]["delivered"]).to_vec();
                for hash in &delivery.sent {
                    if !confirmed.contains(hash) {
                        confirmed.push(hash.clone());
                    }
                }
                chat["bindings"][engine.id()]["delivered"] = json!(confirmed);
            }
        } else if !local {
            chat["bindings"][engine.id()]["replayAttachments"] = json!(true);
            self.stamp_outcome(
                chat,
                engine,
                if turn.cancel.is_cancelled() {
                    "cancelled"
                } else {
                    "error"
                },
                &delivery.text,
            )?;
        }
        if !local && chat["canonicalRevision"] == chat["revision"] {
            if !rows(&chat["activeAttachments"]).is_empty() && !compact {
                self.filter_attachments(chat)?;
            }
            if let Err(e) = self.checkpoint(chat).await {
                self.diagnostic(&id, e.to_string());
            }
        }
        chat["turnMetrics"] = running.projection.metrics.finish(elapsed);
        result.map(|_| ())
    }

    async fn approval(
        &self,
        chat: &mut Value,
        rpc: &Arc<rpc::Rpc>,
        frame: &Arc<Value>,
    ) -> Result<()> {
        let method = text(&frame["method"]);
        if matches!(
            method,
            "session/requestRuntimePreferences" | "account/chatgptAuthTokens/refresh"
        ) {
            return Ok(());
        }
        let lower = method.to_ascii_lowercase();
        let question = lower.contains("question") || lower.contains("userinput");
        let permission = lower.contains("approval") || lower.contains("permission");
        if !question && !permission {
            rpc.reject(frame, &format!("EntroTect 尚未实现此宿主请求：{method}"))
                .await?;
            return Ok(());
        }
        let id = Uuid::new_v4().to_string();
        let params = &frame["params"];
        let title = if question {
            "Agent 需要你的输入".into()
        } else {
            format!(
                "允许执行 {}？",
                nonempty(&params["toolName"])
                    .or_else(|| nonempty(&params["request"]["toolName"]))
                    .unwrap_or("此操作")
            )
        };
        let value = json!({"id":id,"conversationId":chat["id"],"kind":if question{"question"}else{"permission"},"title":title,
            "raw":params,"detail":serde_json::to_string_pretty(params)?});
        self.operations.lock().unwrap().approvals.insert(
            id,
            Approval {
                value: value.clone(),
                frame: frame.clone(),
                rpc: rpc.clone(),
            },
        );
        self.state(chat, "waiting", None)?;
        self.emit(json!({"type":"approval","approval":value}));
        Ok(())
    }

    pub(super) async fn answer(&self, id: &str, allow: bool, answer: &str) -> Result<Value> {
        let pending = {
            let mut state = self.operations.lock().unwrap();
            let pending = state.approvals.get(id).cloned().context("此请求已经结束")?;
            let chat = text(&pending.value["conversationId"]);
            if !matches!(state.work.get(chat),Some(Work::Turn(current))if !current.cancel.is_cancelled())
            {
                bail!("此请求已经结束");
            }
            state.approvals.remove(id).unwrap()
        };
        let chat_id = field(&pending.value, "conversationId")?;
        let mut chat = self.store().get(chat_id)?;
        let engine = Harness::parse(&chat["harness"])?;
        let request = &pending.frame;
        let method = text(&request["method"]);
        let params = &request["params"];
        let result = match engine {
            Harness::Codex if method.to_ascii_lowercase().contains("userinput") => {
                let answers: Map<_, _> = if allow {
                    rows(&params["questions"])
                        .iter()
                        .filter_map(|item| {
                            Some((nonempty(&item["id"])?.into(), json!({"answers":[answer]})))
                        })
                        .collect()
                } else {
                    Map::new()
                };
                json!({"answers":answers})
            }
            Harness::Codex if method == "item/permissions/requestApproval" => {
                json!({"permissions":if allow&&!params["permissions"].is_null(){params["permissions"].clone()}else{json!({})},"scope":"turn"})
            }
            Harness::Codex => json!({"decision":if allow{"accept"}else{"decline"}}),
            Harness::Kimi | Harness::Opencode => {
                let option = rows(&params["options"])
                    .iter()
                    .find(|item| item["kind"] == if allow { "allow_once" } else { "reject_once" });
                json!({"outcome":option.map(|option|json!({"outcome":"selected","optionId":option["optionId"]})).unwrap_or_else(||json!({"outcome":"cancelled"}))})
            }
            Harness::Deepseek if pending.value["kind"] == "question" => {
                if allow {
                    json!({"answers":rows(&params["questions"]).iter().map(|row|json!({"id":row["id"],"selected":[],"custom":answer})).collect::<Vec<_>>()})
                } else {
                    json!({"cancelled":true})
                }
            }
            Harness::Deepseek => json!({"outcome":if allow{"allowed-once"}else{"rejected"}}),
            Harness::Zcode if pending.value["kind"] == "question" => {
                if allow {
                    let answers: Map<_, _> = rows(&params["questions"])
                        .iter()
                        .filter_map(|row| Some((nonempty(&row["question"])?.into(), json!(answer))))
                        .collect();
                    json!({"action":"accept","content":{"answer":answer,"answers":answers}})
                } else {
                    json!({"action":"cancel"})
                }
            }
            Harness::Zcode => json!({"decision":if allow{"allow"}else{"deny"}}),
        };
        pending.rpc.respond(request, result).await?;
        self.emit(json!({"type":"approval-cleared","id":id}));
        self.state(&mut chat, "running", None)?;
        Ok(Value::Null)
    }

    fn clear_approvals(&self, chat: &str) {
        let mut state = self.operations.lock().unwrap();
        let ids: Vec<_> = state
            .approvals
            .iter()
            .filter(|(_, pending)| pending.value["conversationId"] == chat)
            .map(|(id, _)| id.clone())
            .collect();
        for id in &ids {
            state.approvals.remove(id);
        }
        drop(state);
        for id in ids {
            self.emit(json!({"type":"approval-cleared","id":id}));
        }
    }
}

fn require_command(engine: Harness, name: &str, commands: &Value) -> Result<()> {
    if !rows(commands).iter().any(|command| command["name"] == name) {
        bail!("{} 当前不支持 /{name}", engine.label());
    }
    Ok(())
}

impl Running<'_> {
    async fn record(&mut self, chat: &mut Value, frame: &Arc<Value>) -> Result<()> {
        if frame["id"].is_string() || frame["id"].is_number() {
            if !frame["method"].is_null() {
                self.desk
                    .approval(chat, &self.connection.rpc, frame)
                    .await?;
            }
            return Ok(());
        }
        let params = &frame["params"];
        let relevant = nonempty(&params["sessionId"])
            .or_else(|| nonempty(&params["threadId"]))
            .is_none_or(|id| id == self.session);
        if !relevant {
            return Ok(());
        }
        let items = match self.engine {
            Harness::Deepseek if frame["method"] == "entrotect.stream" => {
                for item in self.projection.deepseek_stream(&params["frame"]) {
                    self.desk
                        .emit(json!({"type":"item","conversationId":self.id,"item":item}));
                }
                return Ok(());
            }
            Harness::Deepseek if frame["method"] == "session.event" => {
                let event = &params["event"];
                if event["type"] == "turn/start" {
                    self.engaged = true;
                }
                if event["type"] == "turn/end" && event["data"]["reason"]["kind"] == "error" {
                    self.native_error = Some(
                        nonempty(&event["data"]["reason"]["error"]["message"])
                            .unwrap_or("DeepSeek 本轮执行失败")
                            .into(),
                    );
                }
                let data = &event["data"];
                if let Some(item) = self.command_item.as_mut() {
                    let id = nonempty(&data["commandId"]);
                    if event["type"] == "command/run"
                        && self.native_command.is_none()
                        && id.is_some()
                        && data["source"]["kind"] == "user"
                        && data["name"] == item["commandName"]
                    {
                        self.native_command = id.map(str::to_owned);
                    }
                    if id.is_some()
                        && id == self.native_command.as_deref()
                        && matches!(text(&event["type"]), "command/run" | "command/done")
                    {
                        if event["type"] == "command/done" {
                            item["text"] = data["text"].clone();
                            item["status"] = json!(if data["kind"] == "error" {
                                "error"
                            } else {
                                "done"
                            });
                        }
                        vec![item.clone()]
                    } else {
                        self.projection.deepseek(event)
                    }
                } else {
                    self.projection.deepseek(event)
                }
            }
            Harness::Zcode => {
                let event = if self.connection.headless {
                    frame.as_ref()
                } else {
                    params
                };
                if self.connection.headless {
                    if let Some(session) = nonempty(&frame["sessionId"]) {
                        self.session = session.into();
                        chat["bindings"]["zcode"]["sessionId"] = json!(session);
                    }
                }
                if event["type"] == "turn.failed" {
                    self.native_error = Some(
                        nonempty(&event["payload"]["error"]["message"])
                            .or_else(|| nonempty(&event["payload"]["message"]))
                            .unwrap_or("ZCode 本轮执行失败")
                            .into(),
                    );
                }
                if self.connection.headless && frame["type"] == "result" && !self.compact {
                    if let Some(reply) = nonempty(&frame["response"])
                        .filter(|value| !self.projection.has_text(value))
                    {
                        vec![self.projection.update("result", json!({"text":reply}))]
                    } else {
                        Vec::new()
                    }
                } else {
                    self.projection.zcode(event)
                }
            }
            engine if engine.agent() => self.projection.agent(frame),
            _ => Vec::new(),
        };
        if std::mem::take(&mut self.projection.metrics.changed) {
            chat["turnMetrics"] = self
                .projection
                .metrics
                .finish(self.started.elapsed().as_secs_f64());
            self.desk
                .emit(json!({"type":"conversation","conversation":chat}));
        }
        self.desk.store().append(&self.id,"native",&json!({"harness":self.engine,"runSessionId":self.session,"frame":frame.as_ref(),"time":now_ms()}))?;
        for item in items {
            self.desk.insert(&self.id, item)?;
        }
        Ok(())
    }

    async fn recv(
        &mut self,
        events: &mut broadcast::Receiver<Event>,
        chat: &mut Value,
    ) -> Result<Arc<Value>> {
        let since = std::time::Instant::now();
        loop {
            // A quiet ACP stream can mean a slow model, a tool or local processing.
            // Sample only prolonged gaps. Never cancel or replay an accepted prompt.
            let event = if self.engine == Harness::Opencode {
                match tokio::time::timeout(Duration::from_secs(15), events.recv()).await {
                    Ok(event) => event?,
                    Err(_) => {
                        let _ = self.desk.store().append(&self.id, "native", &json!({
                            "kind":"acp-quiet","harness":self.engine,"time":now_ms(),
                            "revision":chat["revision"],"phase":self.last_acp_phase,
                            "quietMs":since.elapsed().as_millis(),
                            "job":self.connection.rpc.job_counters(),
                        }));
                        continue;
                    }
                }
            } else {
                events.recv().await?
            };
            match event {
                Event::Frame(frame) => {
                    if self.engine == Harness::Opencode && frame["params"]["sessionId"] == self.session {
                        let update = &frame["params"]["update"];
                        self.last_acp_phase = match text(&update["sessionUpdate"]) {
                            "tool_call" => "tool",
                            "tool_call_update" if matches!(text(&update["status"]), "completed" | "failed") => "after-tool",
                            "tool_call_update" => "tool",
                            "agent_message_chunk" | "agent_thought_chunk" => "stream",
                            _ => self.last_acp_phase,
                        };
                    }
                    self.record(chat, &frame).await?;
                    return Ok(frame);
                }
                Event::Diagnostic(text) => {
                    let clipped = text
                        .chars()
                        .rev()
                        .take(2000)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect::<String>();
                    self.desk.diagnostic(&self.id, clipped);
                }
                Event::Closed(reason) => bail!("{reason}"),
            }
        }
    }

    fn finish(&self) -> Result<bool> {
        if let Some(error) = &self.native_error {
            bail!("{error}");
        }
        Ok(true)
    }

    async fn deepseek(
        &mut self,
        events: &mut broadcast::Receiver<Event>,
        chat: &mut Value,
        input: &str,
        command: Option<&(String, String)>,
    ) -> Result<bool> {
        let rpc = self.connection.rpc.clone();
        let session = self.session.clone();
        let cancel = self.turn.cancel.clone();
        let run = async {
            if command.is_some() {
                rpc.control("execute", Some(&session), Some(input), TURN_TIMEOUT)
                    .await?;
                rpc.request("session/wait", json!({"sessionId":session}), TURN_TIMEOUT)
                    .await?;
            } else {
                rpc.request(
                    "session/prompt",
                    json!({"sessionId":session,"contentBlocks":[{"type":"text","text":input}]}),
                    OPEN_TIMEOUT,
                )
                .await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        tokio::pin!(run);
        let mut submitted = false;
        let deadline = tokio::time::sleep(TURN_TIMEOUT);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                _=cancel.cancelled()=>{
                    rpc.control("pause",Some(&session),None,PAUSE).await?;
                    rpc.request("session/working-directory/get",json!({"sessionId":session}),PAUSE).await?;
                    return Ok(true);
                }
                reply=&mut run,if !submitted=>{
                    reply?;
                    submitted=true;
                    if command.is_some(){return self.finish();}
                }
                frame=self.recv(events,chat)=>{
                    let frame=frame?;
                    if command.is_none()&&frame["method"]=="session.status"&&frame["params"]["sessionId"]==session&&
                        frame["params"]["status"]=="idle"&&self.engaged{return self.finish();}
                }
                _=&mut deadline=>bail!("DeepSeek 本轮等待完成超时"),
            }
        }
    }

    async fn zcode(
        &mut self,
        events: &mut broadcast::Receiver<Event>,
        chat: &mut Value,
        input: &str,
        command: Option<&(String, String)>,
    ) -> Result<bool> {
        let rpc = self.connection.rpc.clone();
        let headless = self.connection.headless;
        let session = self.session.clone();
        let compact = self.compact;
        let cancel = self.turn.cancel.clone();
        if !headless && cancel.is_cancelled() {
            return Ok(true);
        }
        let run = async {
            if !headless {
                if compact {
                    rpc.request("session/compact",json!({"sessionId":session,"instructions":command.map(|(_,args)|args.as_str()).unwrap_or_default()}),OPEN_TIMEOUT).await?;
                } else {
                    rpc.request(
                        "session/send",
                        json!({"sessionId":session,"content":input}),
                        OPEN_TIMEOUT,
                    )
                    .await?;
                }
            }
            Ok::<_, anyhow::Error>(())
        };
        tokio::pin!(run);
        let mut submitted = headless;
        let mut ending = false;
        let mut pause_deadline = None;
        let mut terminal_deadline = None;
        let until = tokio::time::sleep(TURN_TIMEOUT);
        tokio::pin!(until);
        loop {
            tokio::select! {
                // Stop bypasses ZCode's request queue. Wait for send or compact
                // admission so the stop can reach the active controller.
                _=cancel.cancelled(),if submitted&&pause_deadline.is_none()=>{
                    if ending{return Ok(true);}
                    if headless{
                        // Standalone stream-json has no interactive pause RPC.
                        rpc.close().await?;
                        return Ok(false);
                    }
                    pause_deadline=Some(tokio::time::Instant::now()+PAUSE);
                    rpc.request("session/stop",json!({"sessionId":session}),PAUSE).await?;
                }
                reply=&mut run,if !submitted=>{reply?;submitted=true;}
                frame=self.recv(events,chat)=>{
                    let frame=frame?;
                    if headless&&frame["type"]=="result"{return self.finish();}
                    if !headless&&frame["params"]["sessionId"]==session{
                        let params=&frame["params"];
                        if frame["method"]=="session/event"&&matches!(text(&params["type"]),"turn.completed"|"turn.failed"|"turn.cancelled"){
                            ending=true;
                            if pause_deadline.is_none()&&!compact&&self.native_error.is_some(){return self.finish();}
                        }
                        if frame["method"]=="state.updated"{
                            match text(&params["reason"]){
                                "session_compacted"=>return self.finish(),
                                "session_compact_failed"=>bail!("{}",self.native_error.as_deref().unwrap_or("ZCode 压缩失败或已取消")),
                                "session_compact_cancelled" if compact=>{
                                    if cancel.is_cancelled(){return Ok(true);}
                                    bail!("ZCode 压缩失败或已取消");
                                }
                                "prompt_completed"|"prompt_failed"|"prompt_cancelled" if ending||pause_deadline.is_some()=>{
                                    if pause_deadline.is_some(){return Ok(true);}
                                    if !compact{return self.finish();}
                                }
                                _=>{},
                            }
                        }
                        if ending&&!compact&&pause_deadline.is_none()&&terminal_deadline.is_none(){
                            // Current SDKs send the idle state just after the turn event.
                            // Older versions only send the terminal turn event.
                            terminal_deadline=Some(tokio::time::Instant::now()+Duration::from_millis(250));
                        }
                    }
                }
                _=until_pause(pause_deadline)=>bail!("等待原生暂停超时"),
                _=until_pause(terminal_deadline)=>return self.finish(),
                _=&mut until=>bail!("ZCode 本轮等待完成超时"),
            }
        }
    }

    async fn acp(
        &mut self,
        events: &mut broadcast::Receiver<Event>,
        chat: &mut Value,
        session: &mut Value,
        model: Option<&str>,
        effort: Option<&str>,
        default_effort: Option<&str>,
    ) -> Result<bool> {
        let agent = self.connection.agent.as_ref().unwrap().clone();
        agent.configure_model(session, model).await?;
        agent
            .configure_effort(session, effort, default_effort)
            .await?;
        let rpc = agent.rpc.clone();
        let id = self.session.clone();
        let compaction = if self.engine == Harness::Kimi && self.compact {
            Some(
                history::kimi_tail(&self.connection.location, field(chat, "workspace")?, &id)
                    .await?,
            )
        } else {
            None
        };
        let prompt = rpc.request(
            "session/prompt",
            json!({"sessionId":id,"prompt":self.delivery.blocks(false)}),
            TURN_TIMEOUT,
        );
        tokio::pin!(prompt);
        let cancel = self.turn.cancel.clone();
        let mut deadline = None;
        loop {
            tokio::select! {
                _=cancel.cancelled(),if deadline.is_none()=>{
                    rpc.notify("session/cancel",json!({"sessionId":id})).await?;
                    deadline=Some(tokio::time::Instant::now()+PAUSE);
                }
                reply=&mut prompt=>{
                    let reply=reply?;
                    if reply["stopReason"]=="cancelled"&&!cancel.is_cancelled(){bail!("原生任务已取消");}
                    if let Some(file)=compaction {
                        tokio::select! {
                            result=history::wait_kimi_summary(file)=>result?,
                            _=cancel.cancelled()=>{
                                rpc.notify("session/cancel",json!({"sessionId":id})).await?;
                                return Ok(false);
                            }
                        }
                    }
                    return Ok(true);
                }
                reply=self.recv(events,chat)=>{let _=reply?;}
                _=until_pause(deadline)=>bail!("等待原生暂停超时"),
            }
        }
    }

    async fn codex(
        &mut self,
        events: &mut broadcast::Receiver<Event>,
        chat: &mut Value,
        command: Option<&(String, String)>,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<bool> {
        let rpc = self.connection.rpc.clone();
        let thread = self.session.clone();
        let mut params = json!({"threadId":thread});
        let method = match command.map(|(name, args)| (name.as_str(), args.as_str())) {
            Some(("compact", _)) => "thread/compact/start",
            Some(("review", args)) => {
                params["delivery"] = json!("inline");
                params["target"] = if args.is_empty() {
                    json!({"type":"uncommittedChanges"})
                } else {
                    json!({"type":"custom","instructions":args})
                };
                "review/start"
            }
            _ => {
                params["input"] = self.delivery.blocks(true);
                if let Some(model) = model {
                    params["model"] = json!(model);
                }
                if let Some(effort) = effort {
                    params["effort"] = json!(effort);
                }
                "turn/start"
            }
        };
        let sent = rpc.request(method, params, OPEN_TIMEOUT);
        tokio::pin!(sent);
        let cancel = self.turn.cancel.clone();
        let timeout = tokio::time::sleep(TURN_TIMEOUT);
        tokio::pin!(timeout);
        let mut turn = None;
        let mut deadline = None;
        let mut submitted = false;
        let mut interrupt_sent = false;
        loop {
            if cancel.is_cancelled() && deadline.is_none() {
                deadline = Some(tokio::time::Instant::now() + PAUSE);
            }
            if cancel.is_cancelled() && !interrupt_sent {
                if let Some(turn) = turn.as_deref() {
                    rpc.request(
                        "turn/interrupt",
                        json!({"threadId":thread,"turnId":turn}),
                        PAUSE,
                    )
                    .await?;
                    interrupt_sent = true;
                }
            }
            tokio::select! {
                reply=&mut sent,if !submitted=>{
                    let reply=reply.map_err(|error|if agent::overflow(&json!(error.to_string())){anyhow!(agent::CODEX_OVERFLOW)}else{error})?;
                    submitted=true;
                    if let Some(id)=nonempty(&reply["turn"]["id"]){turn=Some(id.to_owned());}
                    if turn.is_none()&&method!="thread/compact/start"{bail!("Codex 未返回运行回合 ID");}
                }
                frame=self.recv(events,chat)=>{
                    let frame=frame?;
                    let data=&frame["params"];
                    if data["threadId"]!=thread{continue;}
                    if frame["method"]=="turn/started"&&turn.is_none(){
                        turn=nonempty(&data["turn"]["id"]).map(str::to_owned);
                    }
                    if frame["method"]=="turn/completed"&&nonempty(&data["turn"]["id"])==turn.as_deref(){
                        let result=&data["turn"];
                        if result["status"]=="failed"{
                            let error=&result["error"];
                            bail!("{}",if agent::overflow(error){agent::CODEX_OVERFLOW}else{nonempty(&error["message"]).unwrap_or("Codex 本轮执行失败")});
                        }
                        return Ok(true);
                    }
                }
                _=cancel.cancelled(),if deadline.is_none()=>{},
                _=until_pause(deadline)=>bail!("等待原生暂停超时"),
                _=&mut timeout=>bail!("Codex 本轮等待完成超时"),
            }
        }
    }
}

async fn until_pause(deadline: Option<tokio::time::Instant>) {
    if let Some(deadline) = deadline {
        tokio::time::sleep_until(deadline).await;
    } else {
        std::future::pending::<()>().await;
    }
}
