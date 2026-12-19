mod agent;
mod common;
mod context;
mod credentials;
mod extensions;
pub(crate) use extensions::worker as extension_worker;
mod attachments;
mod branches;
mod handoff;
mod history;
mod library;
mod permissions;
mod projection;
mod relay;
mod rpc;
mod runtime;
mod settings;
mod store;
mod turns;
mod updates;
mod usage;
mod wire;
mod workspace;

use self::{
    common::*,
    context::ContextStore,
    rpc::OPEN_TIMEOUT,
    runtime::{workspace_ref, Connection, Mode, Runtime},
    settings::{model_reasoning, ApiRoute, SettingsStore},
    store::{workspace_path, Store},
};
use anyhow::{bail, Context, Result};
use entrotect_core::{api_selection, login_selection, native, project_key};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::{watch, OnceCell};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

type Emit = Arc<dyn Fn(Value) + Send + Sync>;

struct Turn {
    cancel: CancellationToken,
    done: watch::Sender<bool>,
}

enum Work {
    Turn(Arc<Turn>),
    Edit,
}

#[derive(Default)]
struct Operations {
    closing: bool,
    reconfiguring: bool,
    work: HashMap<String, Work>,
    approvals: HashMap<String, Approval>,
    selection: Value,
    prewarmed: HashMap<Harness, (String, String)>,
}

struct Resident {
    claimed: AtomicBool,
    warm_returns: AtomicUsize,
    chat: Value,
    engine: Harness,
    key: Value,
    connection: OnceCell<Arc<Connection>>,
    cancel: CancellationToken,
}

// Only managed SDKs with isolated API sessions can be held across a switch.
// The timestamp also distinguishes successive leases of the same Arc.
const SWITCH_GRACE: Duration = Duration::from_secs(90);
// ZCode can retain an MCP worker group per resumed session. Even if the
// grace timer keeps getting renewed, recycle the server on a later switch.
const MAX_ZCODE_WARM_RETURNS: usize = 4;
type Standby = HashMap<Harness, (tokio::time::Instant, Arc<Resident>)>;

#[derive(Clone)]
struct Approval {
    value: Value,
    frame: Arc<Value>,
    rpc: Arc<rpc::Rpc>,
}

pub struct Engine {
    pub context: ContextStore,
    emit: Emit,
    operations: Mutex<Operations>,
    residents: tokio::sync::Mutex<HashMap<String, Arc<Resident>>>,
    standby: tokio::sync::Mutex<Standby>,
    catalog: Mutex<HashMap<String, (tokio::time::Instant, Value)>>,
    workspace: workspace::Workspace,
    usage: usage::Usage,
    updates: Arc<updates::Updates>,
}

struct Reservation {
    engine: Arc<Engine>,
    id: String,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut tasks = self.engine.operations.lock().unwrap();
        if let Some(Work::Turn(turn)) = tasks.work.remove(&self.id) {
            turn.done.send_replace(true);
        }
    }
}

impl Engine {
    pub fn open(root: PathBuf, runtimes: PathBuf, emit: Emit) -> Result<Arc<Self>> {
        let store = Arc::new(Store::open(root.clone())?);
        let settings = Arc::new(Mutex::new(SettingsStore::open(root.clone(), runtimes)?));
        let mut selection: Value = native::read_json(&root.join("runtime-selection.json"))?;
        if Harness::parse(&selection["harness"]).is_err() {
            selection = Value::Null;
        }
        let updates = updates::Updates::open(settings.clone(), emit.clone())?;
        let runtime = Runtime::new(settings)?;
        let context = ContextStore { store, runtime };
        let engine = Arc::new(Self {
            context,
            emit,
            operations: Mutex::new(Operations {
                selection,
                ..Operations::default()
            }),
            residents: tokio::sync::Mutex::new(HashMap::new()),
            standby: Default::default(),
            catalog: Mutex::new(HashMap::new()),
            workspace: workspace::Workspace::default(),
            usage: usage::Usage::new()?,
            updates,
        });
        Ok(engine)
    }

    fn runtime(&self) -> &Runtime {
        &self.context.runtime
    }
    fn store(&self) -> &Store {
        &self.context.store
    }
    fn emit(&self, value: Value) {
        (self.emit)(value);
    }

    pub fn force_close(&self) {
        self.runtime().relay.close();
        self.runtime().host.stop_all();
    }

    fn reservation(self: &Arc<Self>, id: &str, work: Work) -> Result<Reservation> {
        let mut state = self.operations.lock().unwrap();
        if state.closing {
            bail!("应用正在退出");
        }
        if state.reconfiguring {
            bail!("连接设置正在保存，请稍后重试");
        }
        if state.work.contains_key(id) {
            bail!("请等待本轮结束或暂停完成后再迁移对话");
        }
        state.work.insert(id.into(), work);
        Ok(Reservation {
            engine: self.clone(),
            id: id.into(),
        })
    }

    fn state(&self, chat: &mut Value, state: &str, error: Option<&str>) -> Result<()> {
        chat["state"] = json!(state);
        if let Some(error) = error {
            chat["error"] = json!(error);
        } else if let Some(fields) = chat.as_object_mut() {
            fields.remove("error");
        }
        self.store().save(chat.clone())?;
        self.emit(json!({"type":"conversation","conversation":chat}));
        Ok(())
    }

    fn insert(&self, id: &str, item: Value) -> Result<()> {
        self.store().append(id, "display", &item)?;
        self.emit(json!({"type":"item","conversationId":id,"item":item}));
        Ok(())
    }

    fn diagnostic(&self, id: &str, message: impl AsRef<str>) {
        self.emit(json!({"type":"diagnostic","conversationId":id,"message":message.as_ref()}));
    }

    fn remember(&self, harness: Harness, chat: Option<&str>) {
        if let Some(id) = chat {
            if self
                .store()
                .get(id)
                .ok()
                .is_none_or(|chat| chat["harness"] != harness.id())
            {
                return;
            }
        }
        let mut state = self.operations.lock().unwrap();
        if !state.closing {
            state.selection = json!({"harness":harness,"conversationId":chat});
        }
    }

    fn startup_route(&self) -> Option<Value> {
        if !self.runtime().preferences().startup.follow_last {
            return None;
        }
        let selection = self.operations.lock().unwrap().selection.clone();
        let harness = Harness::parse(&selection["harness"]).ok()?;
        let mut value = json!({"harness":harness});
        if let Some(id) = nonempty(&selection["conversationId"]).filter(|id| {
            self.store()
                .get(id)
                .is_ok_and(|chat| chat["harness"] == harness.id())
        }) {
            value["conversationId"] = json!(id);
        }
        Some(value)
    }

    pub fn start(self: &Arc<Self>) {
        self.updates.start();
        let settings = self.runtime().preferences();
        let route = self.startup_route();
        let mut engines = settings.startup.additional.clone();
        if let Some(engine) = route
            .as_ref()
            .and_then(|route| Harness::parse(&route["harness"]).ok())
        {
            if !engines.contains(&engine) {
                engines.push(engine);
            }
        }
        for engine in engines {
            let engine_service = self.clone();
            let chat = route
                .as_ref()
                .filter(|route| route["harness"] == engine.id())
                .and_then(|route| nonempty(&route["conversationId"]))
                .and_then(|id| self.store().get(id).ok())
                .filter(|chat| chat["workspaceMissing"] != true);
            let selection = chat.as_ref().map_or("", |chat| text(&chat["modelId"]));
            if engine == Harness::Zcode
                && settings.runtime_config(engine, selection).auth_mode != AuthMode::Api
            {
                continue;
            }
            let chat = chat.unwrap_or_else(|| {
                let chat = scratch(engine, file_path(&settings.default_workspace), "");
                self.operations.lock().unwrap().prewarmed.insert(
                    engine,
                    (
                        project_key(text(&chat["workspace"])),
                        text(&chat["id"]).to_owned(),
                    ),
                );
                chat
            });
            if !Path::new(text(&chat["workspace"])).is_dir() {
                continue;
            }
            tokio::spawn(async move {
                if let Err(error) = engine_service.resident(&chat, engine, true).await {
                    engine_service.diagnostic(
                        text(&chat["id"]),
                        format!("{} 预热失败：{error}", engine.label()),
                    );
                }
            });
        }
    }

    fn resident_key(&self, chat: &Value, harness: Harness) -> Result<Value> {
        let ext = self.runtime().extensions.effective(
            &self.runtime().preferences(),
            harness,
            field(chat, "workspace")?,
        )?;
        Ok(json!([
            harness,
            project_key(field(chat, "workspace")?),
            self.runtime().configuration(chat, harness),
            text(&chat["modelId"]),
            ext.stamp
        ]))
    }

    // Reserve a single, unbound SDK process while typing. The normal send path
    // joins the same OnceCell, including when the first send beats initialize.
    async fn prepare_deepseek(self: &Arc<Self>, p: &Value) -> Result<()> {
        let engine = Harness::Deepseek;
        let model = field(p, "modelId")?;
        let workspace = field(p, "workspace")?;
        if api_selection(model).is_none()
            || !self.runtime().settings.lock().unwrap().uses_managed(engine)
            || !Path::new(workspace).is_dir()
            || self
                .residents
                .lock()
                .await
                .values()
                .any(|s| s.engine == engine)
        {
            return Ok(());
        }
        self.validate_model(engine, workspace, model).await?;
        let draft = nonempty(&p["id"]).is_none();
        let chat = if draft {
            let mut chat = scratch(engine, workspace, model);
            if let Some(level) = nonempty(&p["level"]) {
                chat["reasoningByModel"][format!("deepseek:{}", model.to_ascii_lowercase())] =
                    json!(level);
            }
            chat
        } else {
            let chat = self.store().get(field(p, "id")?)?;
            if chat["harness"] != engine.id()
                || chat["modelId"] != model
                || chat["workspace"] != workspace
                || chat["state"] != "idle"
                || chat["uncertain"] == true
            {
                return Ok(());
            }
            chat
        };
        let id = field(&chat, "id")?.to_owned();
        let slot = Arc::new(Resident {
            key: self.resident_key(&chat, engine)?,
            chat,
            engine,
            claimed: false.into(),
            warm_returns: 0.into(),
            connection: OnceCell::new(),
            cancel: CancellationToken::new(),
        });
        {
            let mut entries = self.residents.lock().await;
            let mut ops = self.operations.lock().unwrap();
            if ops.closing
                || ops.reconfiguring
                || ops.work.contains_key(&id)
                || entries.contains_key(&id)
                || entries.values().any(|s| s.engine == engine)
                || (!draft && self.store().get(&id)? != slot.chat)
            {
                return Ok(());
            }
            if draft {
                ops.prewarmed
                    .insert(engine, (project_key(workspace), id.clone()));
            }
            entries.insert(id.clone(), slot.clone());
        }
        let result = self.initialize_resident(&slot, true).await;
        let weak = Arc::downgrade(self);
        let pending = Arc::downgrade(&slot);
        let initialized = result.is_ok();
        tokio::spawn(async move {
            if initialized {
                tokio::time::sleep(Duration::from_secs(90)).await;
            }
            let Some(app) = weak.upgrade() else { return };
            let retired = {
                let mut entries = app.residents.lock().await;
                let mut ops = app.operations.lock().unwrap();
                if draft {
                    if !ops
                        .prewarmed
                        .get(&engine)
                        .is_some_and(|(_, key)| key == &id)
                    {
                        return;
                    }
                    ops.prewarmed.remove(&engine);
                }
                if entries.get(&id).is_some_and(|s| {
                    pending.ptr_eq(&Arc::downgrade(s)) && !s.claimed.load(Ordering::Relaxed)
                }) && !ops.work.contains_key(&id)
                {
                    entries.remove(&id)
                } else {
                    None
                }
            };
            if let Some(old) = retired {
                let _ = close_resident(old).await;
            }
            if draft {
                app.clean_scratch(&id);
            }
        });
        result.map(|_| ())
    }

    async fn resident(
        &self,
        chat: &Value,
        harness: Harness,
        prewarming: bool,
    ) -> Result<Arc<Connection>> {
        let id = field(chat, "id")?;
        let key = self.resident_key(chat, harness)?;
        let (slot, previous) = {
            let mut entries = self.residents.lock().await;
            if let Some(active) = entries.get(id).filter(|slot| {
                slot.key == key
                    && !slot.cancel.is_cancelled()
                    && slot.connection.get().is_none_or(|c| c.rpc.available())
            }) {
                active.claimed.store(true, Ordering::Relaxed);
                (active.clone(), None)
            } else {
                let slot = Arc::new(Resident {
                    chat: chat.clone(),
                    engine: harness,
                    key,
                    claimed: true.into(),
                    warm_returns: 0.into(),
                    connection: OnceCell::new(),
                    cancel: CancellationToken::new(),
                });
                let replaced = entries.insert(id.into(), slot.clone());
                (slot, replaced)
            }
        };
        if let Some(previous) = previous {
            close_resident(previous).await?;
        }
        self.initialize_resident(&slot, prewarming).await
    }

    async fn initialize_resident(
        &self,
        slot: &Arc<Resident>,
        prewarming: bool,
    ) -> Result<Arc<Connection>> {
        let chat = &slot.chat;
        let id = field(chat, "id")?;
        let harness = slot.engine;
        let ready = slot
            .connection
            .get_or_try_init(|| async {
                if slot.cancel.is_cancelled() {
                    bail!("已暂停启动");
                }
                let connection = if harness.agent() {
                    self.runtime()
                        .connect_agent(
                            harness,
                            Path::new(field(chat, "workspace")?),
                            false,
                            text(&chat["modelId"]),
                        )
                        .await?
                } else {
                    let (connection, _) = self
                        .runtime()
                        .launch(chat, harness, Mode::Resident, None)
                        .await?;
                    let init = if harness == Harness::Deepseek {
                        self.runtime().initialize_deepseek(chat, &connection).await
                    } else if prewarming {
                        let probe = connection
                            .rpc
                            .request(
                                "session/list",
                                json!({"workspace":workspace_ref(chat)}),
                                Duration::from_secs(15),
                            )
                            .await
                            .map(|_| ());
                        probe.and(self.context.cleanup_provider(chat))
                    } else {
                        Ok(())
                    };
                    if let Err(error) = init {
                        let _ = connection.rpc.close().await;
                        return Err(error);
                    }
                    connection
                };
                if slot.cancel.is_cancelled() {
                    connection.rpc.close().await?;
                    bail!("已暂停启动");
                }
                Ok::<_, anyhow::Error>(connection)
            })
            .await;
        match ready {
            Ok(connection) => Ok(connection.clone()),
            Err(error) => {
                let mut entries = self.residents.lock().await;
                if entries
                    .get(id)
                    .is_some_and(|value| Arc::ptr_eq(value, slot))
                {
                    entries.remove(id);
                }
                Err(error)
            }
        }
    }

    async fn current(&self, id: &str) -> Option<Arc<Connection>> {
        self.residents
            .lock()
            .await
            .get(id)
            .and_then(|slot| slot.connection.get())
            .cloned()
    }

    async fn release(&self, id: &str) -> Result<()> {
        let slot = self.residents.lock().await.remove(id);
        if let Some(slot) = slot {
            close_resident(slot).await?;
        }
        Ok(())
    }

    async fn leave_for_switch(self: &Arc<Self>, id: &str, chat: &Value) -> Result<()> {
        let Some(slot) = self.residents.lock().await.remove(id) else {
            return Ok(());
        };
        let h = slot.engine;
        if !matches!(h, Harness::Deepseek | Harness::Zcode)
            || (h == Harness::Zcode
                && slot.warm_returns.load(Ordering::Relaxed) >= MAX_ZCODE_WARM_RETURNS)
            || chat["state"] != "idle"
            || !chat["bindings"][h.id()]["sessionId"].is_string()
            || !slot
                .connection
                .get()
                .is_some_and(|c| c.rpc.available() && !c.headless)
            || self.runtime().configuration(chat, h).auth_mode != AuthMode::Api
            || !self.runtime().settings.lock().unwrap().uses_managed(h)
        {
            return close_resident(slot).await;
        }
        let deadline = tokio::time::Instant::now() + SWITCH_GRACE;
        let mut idle = self.standby.lock().await;
        if self.operations.lock().unwrap().closing {
            drop(idle);
            return close_resident(slot).await;
        }
        let old = idle.insert(h, (deadline, slot));
        drop(idle);
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep_until(deadline).await;
            let Some(app) = weak.upgrade() else { return };
            let mut idle = app.standby.lock().await;
            if idle
                .get(&h)
                .is_some_and(|(expires, _)| *expires == deadline)
            {
                // Finish releasing the SDK's exclusive writer before any new resume.
                if let Some((_, expired)) = idle.remove(&h) {
                    let _ = close_resident(expired).await;
                }
            }
        });
        if let Some((_, old)) = old {
            close_resident(old).await?;
        }
        Ok(())
    }

    async fn switch_candidate(&self, chat: Value, h: Harness) -> Result<Arc<Resident>> {
        let key = self.resident_key(&chat, h)?;
        if matches!(h, Harness::Deepseek | Harness::Zcode) {
            let parked = self.standby.lock().await.remove(&h);
            if let Some((deadline, slot)) = parked {
                if deadline > tokio::time::Instant::now()
                    && slot.chat["id"] == chat["id"]
                    && slot.key == key
                    && !slot.cancel.is_cancelled()
                    && slot.connection.get().is_some_and(|c| c.rpc.available())
                {
                    if h == Harness::Zcode {
                        slot.warm_returns.fetch_add(1, Ordering::Relaxed);
                    }
                    return Ok(slot);
                }
                close_resident(slot).await?;
            }
        }
        Ok(Arc::new(Resident {
            key,
            chat,
            engine: h,
            claimed: true.into(),
            warm_returns: 0.into(),
            connection: OnceCell::new(),
            cancel: CancellationToken::new(),
        }))
    }

    async fn drain_standby(&self) -> Result<()> {
        let mut idle = self.standby.lock().await;
        let results =
            futures_util::future::join_all(idle.drain().map(|(_, (_, slot))| close_resident(slot)))
                .await;
        results.into_iter().collect()
    }

    async fn trim_residents(&self, id: &str, harness: Harness) {
        let busy = {
            let state = self.operations.lock().unwrap();
            state
                .work
                .keys()
                .cloned()
                .collect::<std::collections::HashSet<_>>()
        };
        let mut table = self.residents.lock().await;
        let ids: Vec<_> = table
            .iter()
            .filter(|(other, slot)| {
                other.as_str() != id && slot.engine == harness && !busy.contains(*other)
            })
            .map(|(id, _)| id.clone())
            .collect();
        let retired: Vec<_> = ids.into_iter().filter_map(|id| table.remove(&id)).collect();
        drop(table);
        for process in retired {
            let _ = close_resident(process).await;
        }
    }

    async fn shutdown(&self, for_update: bool) -> Result<Value> {
        let (running, selection) = {
            let mut state = self.operations.lock().unwrap();
            if for_update && (!state.work.is_empty() || state.reconfiguring) {
                bail!("请等待当前任务结束，再重启更新");
            }
            if state.closing {
                return Ok(json!(true));
            }
            state.closing = true;
            let running: Vec<_> = state
                .work
                .values()
                .filter_map(|work| match work {
                    Work::Turn(turn) => Some(turn.clone()),
                    _ => None,
                })
                .collect();
            (running, state.selection.clone())
        };
        for turn in &running {
            turn.cancel.cancel();
        }
        self.updates.close();
        let wait = futures_util::future::join_all(
            running
                .iter()
                .map(|turn| wait_turn(turn, Duration::from_secs(12))),
        );
        let _ = wait.await;
        self.runtime().relay.close();
        let _ = self.drain_standby().await;
        let slots = std::mem::take(&mut *self.residents.lock().await);
        let _ = futures_util::future::join_all(slots.into_values().map(close_resident)).await;
        self.runtime().host.stop_all();
        if selection.is_object() {
            native::write_json(
                &self.store().root.join("runtime-selection.json"),
                &selection,
            )?;
        }
        Ok(json!(true))
    }

    async fn update_settings(
        &self,
        settings: &Value,
        keys: &Value,
        import: &Value,
    ) -> Result<Value> {
        let changed = {
            let current = self.runtime().settings.lock().unwrap();
            current.connections_changed(settings, keys)
                || current.needs_provider_upgrade()
                || !import.is_null()
        };
        if changed {
            let mut state = self.operations.lock().unwrap();
            if state.closing || state.reconfiguring || !state.work.is_empty() {
                bail!("请等待运行结束后再修改连接设置");
            }
            state.reconfiguring = true;
        }
        let result = async {
            let key = self.runtime().codex_key_for(settings).await?;
            let provider = if import.is_null() {
                None
            } else {
                let harness = Harness::parse(&import["harness"])?;
                Some(
                    self.runtime()
                        .import_api(harness, settings, nonempty(&import["model"]))
                        .await?,
                )
            };
            if changed {
                self.drain_standby().await?;
                let slots = std::mem::take(&mut *self.residents.lock().await);
                for result in
                    futures_util::future::join_all(slots.into_values().map(close_resident)).await
                {
                    result?;
                }
            }
            let saved = self.runtime().settings.lock().unwrap().save(
                settings,
                keys,
                key.as_deref(),
                provider,
            )?;
            if changed {
                self.runtime().relay.reset();
                self.catalog.lock().unwrap().clear();
            }
            self.usage.invalidate();
            self.updates.preferences();
            Ok(saved)
        }
        .await;
        if changed {
            self.operations.lock().unwrap().reconfiguring = false;
        }
        result
    }

    async fn switch(
        self: &Arc<Self>,
        id: &str,
        target: Option<Harness>,
        new_model: Option<&str>,
        workspace: Option<&str>,
    ) -> Result<Value> {
        let _reserved = self.reservation(id, Work::Edit)?;
        let original = self.store().get(id)?;
        let mut chat = original.clone();
        if chat["uncertain"] == true {
            bail!("上次任务的执行结果未知，请在上下文中核对后继续。")
        }
        let current = Harness::parse(&chat["harness"])?;
        let target = target.unwrap_or(current);
        let switching = target != current;
        let relocating = workspace.is_some();
        if switching && chat["workspaceMissing"] == true {
            bail!("项目目录已不存在，请先为对话重新选择目录");
        }
        let model = if let Some(model) = new_model {
            self.validate_model(target, text(&chat["workspace"]), model)
                .await?;
            Some(model.to_owned())
        } else if switching {
            let selection = text(&original["modelId"]);
            let settings = self.runtime().preferences();
            if login_selection(selection).is_some() {
                Some(format!("login:{}:", target.id()))
            } else if let Some(ApiRoute::Provider(id)) = settings.api_route(current, selection) {
                settings
                    .provider(&id)
                    .map(|provider| {
                        let model = native_model(selection).unwrap_or(&provider.endpoint.model);
                        format!("api:{id}:{model}")
                    })
                    .or_else(|| nonempty(&original["modelId"]).map(str::to_owned))
            } else {
                nonempty(&original["modelId"]).map(str::to_owned)
            }
        } else {
            nonempty(&original["modelId"]).map(str::to_owned)
        };
        if let Some(model) = model {
            chat["modelId"] = json!(model);
        }
        if !switching && !relocating && chat["modelId"] == original["modelId"] {
            return Ok(chat);
        }
        if switching && target == Harness::Zcode {
            self.runtime().zcode_selection(&chat)?;
        }
        let revision = chat["revision"].as_u64().unwrap_or_default();
        let moving_session = switching
            || self.runtime().location(current, text(&original["modelId"]))
                != self.runtime().location(target, text(&chat["modelId"]));
        let mut destination = chat.clone();
        destination["harness"] = json!(target);
        let used = original["contextUsage"]["usedTokens"]
            .as_u64()
            .unwrap_or_default()
            .max(
                original["bindings"][target.id()]["estimate"]
                    .as_u64()
                    .unwrap_or_default(),
            );
        // An unknown window gets a conservative default. A smaller default alone
        // is not evidence that a healthy live session needs rebuilding.
        let window_shrank = self.window(&destination) < self.window(&original)
            && (used > self.allowance(&destination, "")? as u64
                || self
                    .runtime()
                    .preferences()
                    .context_windows
                    .contains_key(text(&destination["modelId"])));
        let needs_seed = revision > 0
            && ((moving_session
                && self
                    .context
                    .binding(&chat, target)
                    .is_none_or(|row| row["revision"] != chat["revision"]))
                || window_shrank
                || chat["rebuild"] == true);
        let moving_session = moving_session || needs_seed;
        // Keep the source available until the target has passed native verification.
        // ZCode login uses a per-prompt CLI and cannot adopt a server connection.
        let candidate = if switching
            && revision > 0
            && (target != Harness::Zcode
                || self.runtime().configuration(&destination, target).auth_mode == AuthMode::Api)
        {
            Some(self.switch_candidate(destination, target).await?)
        } else {
            None
        };
        if switching {
            let mut progress = original.clone();
            progress["state"] = json!("syncing");
            self.emit(json!({"type":"conversation","conversation":progress}));
        }
        let prepared = async {
            if needs_seed || relocating && revision > 0 {
                let live = self.current(id).await;
                let target_model = chat["modelId"].clone();
                chat["modelId"] = original["modelId"].clone();
                self.context
                    .prepare(&mut chat, current, live.as_ref())
                    .await?;
                if current == Harness::Codex && original["state"] == "error" {
                    self.context.recover_codex(&mut chat)?;
                }
                chat["modelId"] = target_model;
            }
            chat["harness"] = json!(target);
            if let Some(directory) = workspace {
                let directory = workspace_path(directory, "请选择有效的工作目录")?;
                chat["workspace"] = json!(directory);
                chat["workspaceMissing"] = json!(false);
                chat["bindings"] = json!({});
            }
            // Changing provider can move the runtime while preserving the same
            // DeepSeek session. Its SDK grants only one writer, including resume
            // probes. Finish the source snapshot before giving up this handle.
            // A new draft may already be running the destination provider.
            let prepared_draft = revision == 0
                && target == Harness::Deepseek
                && !switching
                && !relocating
                && moving_session
                && self.residents.lock().await.get(id).is_some_and(|s| {
                    !s.claimed.load(Ordering::Relaxed) && s.chat["modelId"] == chat["modelId"]
                });
            if !switching
                && !prepared_draft
                && (moving_session || relocating || target == Harness::Zcode)
            {
                self.release(id).await?;
            }
            if needs_seed {
                chat.as_object_mut().unwrap().remove("rebuild");
                self.handoff(&mut chat, &original, target, "", false, candidate.as_ref())
                    .await?;
            } else if moving_session && revision > 0 && !relocating {
                chat["handoff"] = json!({"mode":"resume","target":target,"revision":revision});
                let live = if let Some(slot) = &candidate {
                    Some(self.initialize_resident(slot, true).await?)
                } else {
                    None
                };
                if let Err(error) = self.context.verify(&chat, target, live.as_ref()).await {
                    if !handoff::missing(&error) {
                        return Err(error);
                    }
                    self.handoff(&mut chat, &original, target, "", true, candidate.as_ref())
                        .await?;
                }
            }
            if switching {
                self.leave_for_switch(id, &original).await?;
            }
            if !switching && !relocating && target == Harness::Zcode {
                if let Some(id) = nonempty(&chat["bindings"]["zcode"]["sessionId"]) {
                    self.context.configure_zcode(&chat, id)?;
                }
            }
            if !needs_seed && chat["modelId"] != original["modelId"] {
                let delivered = rows(&chat["bindings"][target.id()]["delivered"]);
                if rows(&chat["activeAttachments"])
                    .iter()
                    .any(|item| !delivered.contains(&item["hash"]))
                {
                    chat["bindings"][target.id()]["replayAttachments"] = json!(true);
                }
            }
            chat.as_object_mut().unwrap().remove("contextUsage");
            chat.as_object_mut().unwrap().remove("turnMetrics");
            if let Some(slot) = candidate.as_ref().filter(|s| s.connection.initialized()) {
                let mut entries = self.residents.lock().await;
                if self.operations.lock().unwrap().closing {
                    bail!("应用正在退出");
                }
                self.state(&mut chat, "idle", None)?;
                entries.insert(id.to_owned(), slot.clone());
            } else {
                self.state(&mut chat, "idle", None)?;
            }
            self.remember(target, Some(id));
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if let Err(error) = prepared {
            if let Some(slot) = candidate {
                let _ = close_resident(slot).await;
                if target == Harness::Zcode {
                    let _ = self.context.cleanup_provider(&chat);
                }
            }
            if switching {
                self.emit(json!({"type":"conversation","conversation":original}));
            }
            return Err(error);
        }
        Ok(chat)
    }

    async fn validate_model(&self, harness: Harness, workspace: &str, model: &str) -> Result<()> {
        if model.trim().is_empty() {
            bail!("无效模型");
        }
        if let Some((id, native)) = api_selection(model) {
            let current = self.runtime().settings.lock().unwrap();
            let provider = current
                .provider_with_key(id)
                .context("请在「API 供应商」中配置此连接。")?;
            if !provider.models.iter().any(|model| model == native) {
                bail!("请先把此模型添加到对应的 API 供应商。");
            }
            return Ok(());
        }
        let engine = if let Some((id, native)) = login_selection(model) {
            if id != harness.id() {
                bail!("请使用当前 Harness 的账号登录。");
            }
            if native.is_empty()
                || harness == Harness::Deepseek
                    && matches!(native, "deepseek-flash" | "deepseek-v4-pro")
            {
                return Ok(());
            }
            harness.agent().then_some(harness)
        } else {
            // Unqualified selections from existing conversations and integrations.
            let settings = self.runtime().preferences();
            if Harness::ALL.into_iter().any(|h| {
                let default = settings.default_model(h);
                default == model
                    || native_model(&default) == Some(model)
                    || settings.connection(h).model == model
            }) || matches!(
                model,
                "deepseek-flash" | "deepseek-v4-pro" | "glm-5.3" | "glm-5.3-flash"
            ) {
                return Ok(());
            }
            Harness::ALL
                .into_iter()
                .find(|h| h.agent() && model.starts_with(&format!("{}:model:", h.id())))
        };
        if let Some(engine) = engine {
            let catalog = self.models(engine, workspace, model).await?;
            if rows(&catalog["models"])
                .iter()
                .any(|entry| native_model(model) == nonempty(&entry["id"]))
            {
                return Ok(());
            }
        }
        bail!("请先在连接设置中配置此模型")
    }

    async fn models(&self, harness: Harness, workspace: &str, model: &str) -> Result<Value> {
        if !harness.agent() || model.trim().is_empty() {
            bail!("无效模型");
        }
        if login_selection(model).is_some_and(|(id, _)| id != harness.id()) {
            bail!("请使用当前 Harness 的账号登录。");
        }
        let directory = workspace_path(workspace, "请先选择有效的工作目录")?;
        let key = json!([harness, project_key(workspace), model]).to_string();
        if let Some((when, value)) = self.catalog.lock().unwrap().get(&key) {
            if when.elapsed() < Duration::from_secs(120) {
                return Ok(value.clone());
            }
        }
        let connection = self
            .runtime()
            .connect_agent(harness, &directory, true, model)
            .await?;
        let result=async{
            connection.ensure_account().await?;
            let agent=connection.agent.as_ref().unwrap();
            let model_selected=self.runtime().agent_model(harness,model);
            if harness==Harness::Codex{
                let config=self.runtime().preferences().runtime_config(harness,model);
                let is_custom=config.auth_mode==AuthMode::Api&&config.base_url.trim_end_matches('/')!="https://api.openai.com/v1";
                let catalog=agent.catalog().await?;
                let available:Vec<_>=catalog.iter().filter(|row|row["hidden"]!=true&&
                    nonempty(&row["model"]).or_else(||nonempty(&row["id"])).is_some_and(|model|!is_custom||model==config.model)).collect();
                let selected=available.iter().copied().find(|row|{
                    let id=nonempty(&row["model"]).or_else(||nonempty(&row["id"]));
                    model_selected.as_deref().map_or(row["isDefault"]==true,|expected|id==Some(expected))
                }).or_else(||if model_selected.is_none(){available.first().copied()}else{None});
                let levels=selected.map(|row|rows(&row["supportedReasoningEfforts"]).iter().filter_map(|item|{
                    let effort=nonempty(&item["reasoningEffort"])?;
                    Some(json!({"id":effort,"label":effort,"nativeValue":effort}))
                }).collect::<Vec<_>>()).unwrap_or_default();
                let current=selected.and_then(|row|nonempty(&row["model"]).or_else(||nonempty(&row["id"]))).or(model_selected.as_deref());
                return Ok(json!({"models":available.iter().filter_map(|row|{
                    let id=nonempty(&row["model"]).or_else(||nonempty(&row["id"]))?;
                    Some(json!({"id":id,"label":nonempty(&row["displayName"]).unwrap_or(id)}))
                }).collect::<Vec<_>>(),"currentModel":current,"reasoning":{"harness":harness,"modelId":model,"levels":levels,
                    "defaultLevel":selected.and_then(|row|row.get("defaultReasoningEffort")),
                    "sourceUrl":"https://learn.chatgpt.com/docs/app-server#models"}}));
            }
            if !agent.can_probe(){bail!("此 Kimi Code 版本无法安全清理探测会话");}
            let mut session=agent.open(file_path(&directory),None,None).await?;
            let result=async{
                agent.configure_model(&mut session,model_selected.as_deref()).await?;
                let (mut models,mut current)=agent.models(&session);
                if harness==Harness::Kimi&&self.runtime().preferences().runtime_config(harness,model).auth_mode==AuthMode::Api{
                    current=Some(self.runtime().preferences().runtime_config(harness,model).model);models.clear();
                }
                Ok(json!({"models":models,"currentModel":current,"reasoning":agent.reasoning(&session,model)}))
            }.await;
            let deleted=agent.remove_probe(&session).await;
            result.and_then(|row|deleted.map(|_|row))
        }.await;
        let closed = connection.rpc.close().await;
        let result = result.and_then(|value| closed.map(|_| value))?;
        let mut cache = self.catalog.lock().unwrap();
        if cache.len() >= 64 {
            cache.retain(|_, (time, _)| time.elapsed() < Duration::from_secs(120));
        }
        if cache.len() < 64 {
            cache.insert(key, (tokio::time::Instant::now(), result.clone()));
        }
        Ok(result)
    }

    pub async fn call(self: &Arc<Self>, method: &str, p: Value) -> Result<Value> {
        if self.operations.lock().unwrap().closing && method != "shutdown" {
            bail!("应用正在退出");
        }
        let engine = || Harness::parse(&p["harness"]);
        let id = || field(&p, "id");
        match method {
            "bootstrap" => {
                let upgrade = {
                    let settings = self.runtime().settings.lock().unwrap();
                    settings.needs_provider_upgrade().then(|| settings.view())
                };
                if let Some(settings) = upgrade {
                    let _ = self
                        .update_settings(&settings, &Value::Null, &Value::Null)
                        .await;
                }
                let (projects, origins) = self.store().projects();
                let (settings, health, reasoning) = {
                    let settings = self.runtime().settings.lock().unwrap();
                    let known: Vec<_> = [Harness::Deepseek, Harness::Zcode]
                        .into_iter()
                        .map(|engine| settings.value.default_model(engine))
                        .chain(
                            [
                                "deepseek-flash",
                                "deepseek-v4-pro",
                                "glm-5.3",
                                "glm-5.3-flash",
                            ]
                            .map(str::to_owned),
                        )
                        .collect();
                    let reasoning: Vec<_> = [Harness::Deepseek, Harness::Zcode]
                        .into_iter()
                        .flat_map(|h| known.iter().map(move |model| model_reasoning(h, model)))
                        .collect();
                    (settings.view(), settings.health(), reasoning)
                };
                let approvals: Vec<_> = self
                    .operations
                    .lock()
                    .unwrap()
                    .approvals
                    .values()
                    .map(|approval| approval.value.clone())
                    .collect();
                Ok(
                    json!({"conversations":self.store().list(),"projects":projects,"projectOrigins":origins,"settings":settings,
                    "health":health,"dataDir":self.store().root,"approvals":approvals,"reasoning":reasoning,"startupRoute":self.startup_route()}),
                )
            }
            "extensions" => self.extension_action(p).await,
            "app:updatePreference" => Ok(json!(self.runtime().preferences().auto_app_update)),
            "app:shutdownForUpdate" | "shutdown" => {
                self.shutdown(method == "app:shutdownForUpdate").await
            }
            "settings:save" => {
                self.update_settings(&p["settings"], &p["keys"], &p["importProvider"])
                    .await
            }
            "agent:login" => self.runtime().login(engine()?),
            "runtime:prepareDeepSeek" => {
                self.prepare_deepseek(&p).await?;
                Ok(Value::Null)
            }
            "runtime:selection" => {
                self.remember(engine()?, nonempty(&p["conversationId"]));
                Ok(Value::Null)
            }
            "runtime:updateStatus" => Ok(self.updates.status()),
            "runtime:checkUpdates" => {
                self.updates.check();
                Ok(self.updates.status())
            }
            "project:add" | "project:create" => {
                let source = p
                    .get("preferredHarness")
                    .filter(|h| !h.is_null())
                    .map(Harness::parse)
                    .transpose()?;
                let path = if method == "project:add" {
                    self.store().add_project(field(&p, "workspace")?, source)?
                } else {
                    self.store()
                        .create_project(field(&p, "parent")?, field(&p, "name")?, source)?
                };
                Ok(json!(path))
            }
            "conversation:create" => {
                let workspace = field(&p, "workspace")?;
                let harness = engine()?;
                let warmed = {
                    let mut operations = self.operations.lock().unwrap();
                    if operations
                        .prewarmed
                        .get(&harness)
                        .is_some_and(|(path, _)| *path == project_key(workspace))
                    {
                        operations.prewarmed.remove(&harness)
                    } else {
                        None
                    }
                };
                let result = self.store().create(
                    workspace,
                    harness,
                    warmed.as_ref().map(|(_, id)| id.as_str()),
                );
                if result.is_err() {
                    if let Some(warmed) = warmed {
                        self.operations
                            .lock()
                            .unwrap()
                            .prewarmed
                            .entry(harness)
                            .or_insert(warmed);
                    }
                }
                result
            }
            "conversation:load" => {
                let id = id()?;
                Ok(json!({"conversation":self.store().get(id)?,"items":self.store().items(id)?}))
            }
            "conversation:timeline"
            | "conversation:preview"
            | "conversation:apply"
            | "conversation:acknowledge" => self.timeline(method, &p).await,
            "attachment:pick" | "attachment:add" => {
                self.add_files(&p, method == "attachment:pick").await
            }
            "conversation:send" => {
                self.send(
                    id()?,
                    field(&p, "text")?,
                    nonempty(&p["submission"]),
                    &p["attachments"],
                )
                .await
            }
            "conversation:stop" => self.stop(id()?).await,
            "conversation:switch" => self.switch(id()?, Some(engine()?), None, None).await,
            "conversation:selection" => {
                self.switch(id()?, None, Some(field(&p, "modelId")?), None)
                    .await
            }
            "conversation:workspace" => {
                self.switch(id()?, None, None, Some(field(&p, "workspace")?))
                    .await
            }
            "conversation:context" => self.context.details(&self.store().get(id()?)?),
            "conversation:reasoning" => {
                let id = id()?;
                let _lease = self.reservation(id, Work::Edit)?;
                let mut chat = self.store().get(id)?;
                let harness = Harness::parse(&chat["harness"])?;
                let model = nonempty(&chat["modelId"])
                    .map(str::to_owned)
                    .unwrap_or_else(|| self.runtime().preferences().default_model(harness));
                let level = nonempty(&p["level"]);
                if let Some(level) = level {
                    let options = if harness.agent() {
                        self.models(harness, field(&chat, "workspace")?, &model)
                            .await?["reasoning"]
                            .clone()
                    } else {
                        let config = self.runtime().configuration(&chat, harness);
                        model_reasoning(harness, &config.model)
                    };
                    if !rows(&options["levels"])
                        .iter()
                        .any(|option| option["id"] == level)
                    {
                        bail!("此模型没有经过核实的该思考档位");
                    }
                }
                chat["reasoningByModel"]
                    [format!("{}:{}", harness.id(), model.to_ascii_lowercase())] =
                    json!(level.unwrap_or_default());
                self.state(&mut chat, "idle", None)?;
                Ok(chat)
            }
            "models:native" => {
                self.models(engine()?, field(&p, "workspace")?, field(&p, "modelId")?)
                    .await
            }
            "account:usage" => {
                self.usage
                    .read(self, engine()?, text(&p["modelId"]), p["refresh"] == true)
                    .await
            }
            "account:activity" | "account:usage-report" => {
                self.usage
                    .activity(self.context.store.clone(), method == "account:usage-report")
                    .await
            }
            "commands:list" => self.commands(&p).await,
            "permissions:list" => self.permission_options(&p).await,
            "conversation:permission" => {
                self.select_permission(id()?, engine()?, field(&p, "mode")?)
                    .await
            }
            "approval:answer" => {
                self.answer(id()?, p["allow"] == true, text(&p["answer"]))
                    .await
            }
            "workspace:search" => {
                self.workspace
                    .search(
                        field(&p, "workspace")?,
                        text(&p["query"]),
                        field(&p, "ticket")?,
                    )
                    .await
            }
            "workspace:cancel-search" => {
                self.workspace.cancel(field(&p, "ticket")?);
                Ok(Value::Null)
            }
            "workspace:git" => self.workspace.overview(field(&p, "workspace")?).await,
            "workspace:diff" => {
                self.workspace
                    .diff(field(&p, "workspace")?, field(&p, "path")?)
                    .await
            }
            "workspace:versions" => {
                self.workspace
                    .versions(field(&p, "workspace")?, &p["paths"])
                    .await
            }
            _ => bail!("未知请求：{method}"),
        }
    }

    async fn commands(&self, p: &Value) -> Result<Value> {
        let engine = Harness::parse(&p["harness"])?;
        let workspace = field(p, "workspace")?;
        let model = text(&p["modelId"]);
        let directory = workspace_path(workspace, "请先选择有效的工作目录")?;
        let chat = nonempty(&p["id"])
            .map(|id| self.store().get(id))
            .transpose()?;
        if chat.as_ref().is_some_and(|chat| {
            chat["harness"] != engine.id()
                || chat["workspace"] != workspace
                || nonempty(&chat["modelId"]).is_some_and(|selected| selected != model)
        }) {
            bail!("当前执行环境已切换，请重新打开命令菜单");
        }
        if engine == Harness::Codex {
            return Ok(agent::codex_commands());
        }
        if engine.agent() {
            let matching = chat
                .as_ref()
                .and_then(|chat| self.context.binding(chat, engine));
            let resident = if let Some(id) = nonempty(&p["id"]).filter(|_| matching.is_some()) {
                self.current(id).await
            } else {
                None
            };
            let connection = if let Some(connection) = &resident {
                connection.clone()
            } else {
                self.runtime()
                    .connect_agent(engine, &directory, matching.is_none(), model)
                    .await?
            };
            let result = async {
                let agent = connection.agent.as_ref().unwrap();
                if matching.is_none() && !agent.can_probe() {
                    bail!("此 Kimi Code 版本无法安全清理探测会话");
                }
                let binding = matching
                    .as_ref()
                    .and_then(|row| nonempty(&row["sessionId"]));
                let session = agent.open(workspace, binding, None).await?;
                let commands = agent.commands(field(&session, "id")?).await;
                if matching.is_none() {
                    agent.remove_probe(&session).await?;
                }
                Ok::<_, anyhow::Error>(commands)
            }
            .await;
            if resident.is_none() {
                connection.rpc.close().await?;
            }
            return result;
        }
        let scratch = scratch(engine, workspace, model);
        let (connection, _) = self
            .runtime()
            .launch(&scratch, engine, Mode::Offline, None)
            .await?;
        let result = async {
            if engine == Harness::Zcode {
                return zcode_commands(&scratch, &connection).await;
            }
            self.runtime()
                .initialize_deepseek(&scratch, &connection)
                .await?;
            let session = Uuid::new_v4().to_string();
            connection
                .rpc
                .request(
                    "session/working-directory/get",
                    json!({"sessionId":session}),
                    OPEN_TIMEOUT,
                )
                .await?;
            connection
                .rpc
                .control("list", Some(&session), None, Duration::from_secs(8))
                .await
        }
        .await;
        let closed = connection.rpc.close().await;
        self.clean_scratch(field(&scratch, "id")?);
        result.and_then(|value| closed.map(|_| value))
    }

    fn clean_scratch(&self, id: &str) {
        let Ok(directory) = self.store().directory(id) else {
            return;
        };
        if self.store().get(id).is_ok() {
            return;
        }
        let Ok(base) = self.store().root.join("conversations").canonicalize() else {
            return;
        };
        let Ok(target) = directory.canonicalize() else {
            return;
        };
        if target.parent() == Some(base.as_path())
            && target.file_name().and_then(|name| name.to_str()) == Some(id)
        {
            let _ = fs::remove_dir_all(target);
        }
    }
}

pub fn scratch(harness: Harness, workspace: &str, model: &str) -> Value {
    json!({"id":Uuid::new_v4(),"title":"","workspace":workspace,"modelId":model,"harness":harness,
        "createdAt":0,"updatedAt":0,"revision":0,"state":"idle","bindings":{}})
}

async fn close_resident(resident: Arc<Resident>) -> Result<()> {
    resident.cancel.cancel();
    if let Some(connection) = resident.connection.get() {
        connection.rpc.close().await?;
    }
    Ok(())
}

async fn wait_turn(turn: &Turn, limit: Duration) -> Result<()> {
    let mut state = turn.done.subscribe();
    tokio::time::timeout(limit, state.wait_for(|done| *done))
        .await
        .context("等待原生暂停超时")??;
    Ok(())
}

async fn zcode_commands(chat: &Value, connection: &Connection) -> Result<Value> {
    let result = connection
        .rpc
        .request(
            "workspace/readPresentation",
            json!({"workspace":workspace_ref(chat)}),
            Duration::from_secs(15),
        )
        .await?;
    let commands = result["slashCommands"]
        .as_array()
        .context("当前 ZCode 版本没有返回斜杠命令目录")?;
    Ok(json!(commands.iter().filter(|command|command["source"]=="custom"||matches!(text(&command["name"]),"init"|"compact"))
        .map(|command|{
            let name=text(&command["name"]);let hint=text(&command["inputHint"]);
            json!({"name":name,"description":text(&command["description"]),"inputHint":hint.strip_prefix(&format!("/{name}")).map(str::trim).unwrap_or(hint)})
        }).collect::<Vec<_>>()))
}
