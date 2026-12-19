use super::{
    agent::Agent,
    common::*,
    credentials,
    relay::{ApiAccess, Relay},
    rpc::{self, Command, Event, Rpc, OPEN_TIMEOUT},
    settings::{
        model_reasoning, ApiRoute, Launch, Settings, SettingsStore, SharedMode, SHARED_PROVIDER,
    },
};
use crate::runtime_host::RuntimeHost;
use anyhow::{anyhow, bail, Context, Result};
use entrotect_core::{login_selection, native, project_key, ZCODE_CONNECTION_REQUIRED};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{broadcast, OnceCell};
use uuid::Uuid;

const SDK_PLUGIN: &str = include_str!("dsh-plugin.mjs");

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Turn,
    Resident,
    Offline,
    Balance,
}

#[derive(Clone)]
pub struct Runtime {
    pub(super) extensions: Arc<super::extensions::Library>,
    pub host: RuntimeHost,
    pub settings: Arc<Mutex<SettingsStore>>,
    pub(super) relay: Arc<Relay>,
    codex_start: Arc<tokio::sync::Mutex<()>>,
    opencode_ready: Arc<tokio::sync::Mutex<Option<(PathBuf, PathBuf)>>>,
    account_reads: Arc<tokio::sync::Mutex<()>>,
}

pub struct Connection {
    pub extension_stamp: String,
    pub rpc: Arc<Rpc>,
    pub agent: Option<Arc<Agent>>,
    pub location: PathBuf,
    pub session: Mutex<Option<String>>,
    pub headless: bool,
    account: Option<Arc<CodexAccount>>,
}

struct CodexAccount {
    runtime: Runtime,
    home: PathBuf,
    cwd: PathBuf,
    mode: AuthMode,
    value: tokio::sync::Mutex<Option<Value>>,
    attached: OnceCell<()>,
}

impl Connection {
    pub async fn ensure_account(&self) -> Result<()> {
        let Some(account) = &self.account else {
            return Ok(());
        };
        account
            .attached
            .get_or_try_init(|| async {
                let value = account.read(false).await?;
                match account.mode {
                    AuthMode::Login
                        if value
                            .as_ref()
                            .is_none_or(|account| account["type"] != "chatgptAuthTokens") =>
                    {
                        bail!("请先在 Codex CLI 中登录 ChatGPT 账号。")
                    }
                    AuthMode::NativeApi
                        if value
                            .as_ref()
                            .is_none_or(|account| account["type"] != "apiKey") =>
                    {
                        bail!("请先在独立 Codex CLI 中保存 API Key。")
                    }
                    _ => {}
                }
                if let Some(value) = value {
                    *account.value.lock().await = Some(value.clone());
                    self.rpc
                        .request("account/login/start", value, Duration::from_secs(15))
                        .await?;
                }
                Ok::<_, anyhow::Error>(())
            })
            .await?;
        Ok(())
    }
}

impl CodexAccount {
    async fn read(&self, refresh: bool) -> Result<Option<Value>> {
        if refresh || credentials::codex_uses_keychain(&self.home)? {
            let _lock = self.runtime.account_reads.lock().await;
            self.runtime
                .codex_status(&self.home, &self.cwd, refresh)
                .await
        } else {
            credentials::codex_account(&self.home)
        }
    }

    async fn refresh(&self, params: &Value) -> Result<Value> {
        let mut lock = self.value.lock().await;
        let current = lock.as_ref().context("当前没有 Codex 登录")?;
        let mut next = self.read(false).await?;
        if next.as_ref().is_none_or(|next| {
            next["type"] != "chatgptAuthTokens" || next["accessToken"] == current["accessToken"]
        }) {
            next = self.read(true).await?;
        }
        let next = next.context("Codex 登录暂时无法刷新")?;
        if next["type"] != "chatgptAuthTokens"
            || next["chatgptAccountId"] != current["chatgptAccountId"]
            || (params["previousAccountId"].is_string()
                && params["previousAccountId"] != next["chatgptAccountId"])
        {
            bail!("Codex 登录账号已变更");
        }
        let response = json!({"accessToken":next["accessToken"],"chatgptAccountId":next["chatgptAccountId"],"chatgptPlanType":next["chatgptPlanType"]});
        *lock = Some(next);
        Ok(response)
    }
}

impl Runtime {
    pub fn new(settings: Arc<Mutex<SettingsStore>>) -> Result<Self> {
        let host = RuntimeHost::default();
        let config = settings.clone();
        let native = host.clone();
        let account_reads = Arc::new(tokio::sync::Mutex::new(()));
        let auth_lock = account_reads.clone();
        let relay = Relay::new(Arc::new(move |mode| {
            let config = config.clone();
            let native = native.clone();
            let auth_lock = auth_lock.clone();
            Box::pin(async move {
                let mode = match mode {
                    ApiRoute::Legacy(mode) => mode,
                    ApiRoute::Provider(id) => {
                        return config.lock().unwrap().provider_connection(&id)
                    }
                };
                let source = if mode == SharedMode::Standalone {
                    source_codex_home(&config)
                } else {
                    None
                };
                let key = match source {
                    Some(home) if credentials::codex_uses_keychain(&home)? => {
                        let _read = auth_lock.lock().await;
                        let cwd = config.lock().unwrap().root.clone();
                        codex_status(&native, &config, &home, &cwd, false)
                            .await?
                            .as_ref()
                            .and_then(|account| nonempty(&account["apiKey"]))
                            .map(str::to_owned)
                    }
                    _ => None,
                };
                config
                    .lock()
                    .unwrap()
                    .shared_connection(mode, key.as_deref())
            })
        }))?;
        Ok(Self {
            extensions: Arc::new(super::extensions::Library::new(
                &settings.lock().unwrap().root,
            )),
            host,
            settings: settings.clone(),
            relay,
            codex_start: Arc::new(tokio::sync::Mutex::new(())),
            opencode_ready: Arc::default(),
            account_reads,
        })
    }

    pub fn preferences(&self) -> Settings {
        self.settings.lock().unwrap().value.clone()
    }
    pub fn root(&self) -> PathBuf {
        self.settings.lock().unwrap().root.clone()
    }

    pub fn configuration(&self, chat: &Value, engine: Harness) -> Launch {
        let settings = self.preferences();
        let selection = text(&chat["modelId"]);
        let mut config = settings.runtime_config(engine, selection);
        if let Some(model) = native_model(selection) {
            config.model = model.to_owned();
        }
        if config.model.is_empty()
            && !matches!(
                config.auth_mode,
                AuthMode::Native | AuthMode::Login | AuthMode::NativeApi
            )
        {
            let model = settings.default_model(engine);
            config.model = native_model(&model).unwrap_or(&model).into();
        }
        if engine == Harness::Deepseek && config.auth_mode != AuthMode::Native {
            config.provider = (if config.auth_mode == AuthMode::Login {
                "deepseek-account"
            } else {
                "deepseek-official"
            })
            .into();
        }
        if !engine.agent() {
            let declaration = model_reasoning(engine, &config.model);
            let model = nonempty(&chat["modelId"])
                .map(str::to_owned)
                .unwrap_or_else(|| settings.default_model(engine));
            let key = format!("{}:{}", engine.id(), model.to_ascii_lowercase());
            let selected = nonempty(&chat["reasoningByModel"][key]).or_else(|| {
                config
                    .reasoning
                    .as_deref()
                    .filter(|value| !value.is_empty())
            });
            let level = rows(&declaration["levels"]).iter().find(|row| {
                selected.is_some()
                    && (nonempty(&row["id"]) == selected
                        || nonempty(&row["nativeValue"]) == selected)
            });
            config.reasoning = level
                .and_then(|row| nonempty(&row["nativeValue"]))
                .map(str::to_owned);
            if engine == Harness::Zcode
                && settings.api_route(engine, selection).is_some()
                && config.reasoning.is_none()
            {
                config.reasoning = Some(
                    rows(&declaration["levels"])
                        .iter()
                        .find(|row| row["id"] == declaration["defaultLevel"])
                        .and_then(|row| nonempty(&row["nativeValue"]))
                        .unwrap_or("disabled")
                        .into(),
                );
            }
        }
        config
    }

    pub fn account_home(&self, harness: Harness, config: &Launch) -> PathBuf {
        if config.isolated_native == Some(true) && config.auth_mode.login() {
            self.root()
                .join("agents")
                .join(format!("{}-account", harness.id()))
        } else {
            config.home.clone()
        }
    }

    pub fn location(&self, harness: Harness, selection: &str) -> PathBuf {
        let settings = self.preferences();
        let config = settings.runtime_config(harness, selection);
        let root = self.root();
        if settings.api_route(harness, selection).is_some() {
            return root
                .join("agents")
                .join(format!("{}-shared-api", harness.id()));
        }
        if harness.isolated_login() && config.auth_mode != AuthMode::Api {
            let home = self.account_home(harness, &config);
            if config.auth_mode == AuthMode::Native && config.isolated_native == Some(true) {
                return home;
            }
            let runtime = credentials::account_location(&root, harness, &home);
            return if harness == Harness::Codex && config.auth_mode.explicit_native() {
                runtime.join(if config.auth_mode == AuthMode::Login {
                    "login"
                } else {
                    "native-api"
                })
            } else {
                runtime
            };
        }
        root.join("agents").join(harness.id())
    }

    pub fn agent_model(&self, engine: Harness, requested: &str) -> Option<String> {
        let settings = self.preferences();
        let config = settings.runtime_config(engine, requested);
        if config.auth_mode == AuthMode::Api && engine == Harness::Kimi {
            return None;
        }
        if settings.api_route(engine, requested).is_some() {
            let model = shared_model(&config.model, requested);
            return Some(if engine == Harness::Opencode {
                format!("{SHARED_PROVIDER}/{model}")
            } else {
                model.into()
            });
        }
        let model = native_model(requested).or_else(|| {
            (!config.auth_mode.explicit_native())
                .then(|| native_model(&config.model))
                .flatten()
        });
        if config.auth_mode == AuthMode::Api && engine == Harness::Opencode {
            let (provider, model) = open_code_model(
                model?,
                if config.provider.is_empty() {
                    "entrotect"
                } else {
                    &config.provider
                },
            )?;
            return Some(format!("{provider}/{model}"));
        }
        model.map(str::to_owned)
    }

    pub async fn api_credentials(
        &self,
        engine: Harness,
        selection: &str,
    ) -> Result<Option<Credentials>> {
        let route = self.preferences().api_route(engine, selection);
        if let Some(route) = route {
            return self.relay.credentials(route).await.map(Some);
        }
        if login_selection(selection).is_some() {
            return Ok(None);
        }
        self.settings.lock().unwrap().legacy_api(engine)
    }

    pub(super) async fn access(&self, engine: Harness, selection: &str) -> Result<Option<ApiAccess>> {
        let route = self.preferences().api_route(engine, selection);
        if let Some(route) = route {
            if let ApiRoute::Provider(id) = &route {
                self.settings
                    .lock()
                    .unwrap()
                    .provider_with_key(id)
                    .context("请在「API 供应商」中配置此连接。")?;
            }
            return Ok(Some(self.relay.access(route).await?));
        }
        Ok(self
            .api_credentials(engine, selection)
            .await?
            .map(|route| ApiAccess {
                base_url: route.endpoint.base_url,
                key: route.key,
            }))
    }

    pub fn command(&self, engine: Harness, workspace: &Path) -> Result<Command> {
        let settings = self.settings.lock().unwrap();
        command(&settings, engine, workspace)
    }

    pub fn login(&self, engine: Harness) -> Result<Value> {
        let settings = self.preferences();
        let config = settings.connection(engine);
        if !engine.isolated_login()
            || !config.auth_mode.login()
            || config.isolated_native != Some(true)
        {
            bail!("请先保存独立登录设置");
        }
        let home = self.account_home(engine, config);
        fs::create_dir_all(&home)?;
        let mut command = self.command(engine, &home)?;
        if command.executable == self.settings.lock().unwrap().node() {
            command.args.truncate(1);
        } else {
            command.args.clear();
        }
        command.args.push("login".into());
        Ok(json!({"executable":command.executable,"args":command.args,"home":home}))
    }

    pub async fn codex_key_for(&self, document: &Value) -> Result<Option<String>> {
        if document["sharedApi"]["standalone"]["source"] != "codex" {
            return Ok(None);
        }
        self.read_codex_key(document).await
    }

    async fn read_codex_key(&self, document: &Value) -> Result<Option<String>> {
        let default = self.preferences().connection(Harness::Codex).home.clone();
        let home = nonempty(&document["agents"]["codex"]["home"])
            .map(PathBuf::from)
            .unwrap_or(default);
        if !credentials::codex_uses_keychain(&home)? {
            return Ok(None);
        }
        let _read = self.account_reads.lock().await;
        Ok(self
            .codex_status(&home, &self.root(), false)
            .await?
            .as_ref()
            .and_then(|account| nonempty(&account["apiKey"]))
            .map(str::to_owned))
    }

    pub async fn import_api(
        &self,
        engine: Harness,
        document: &Value,
        model: Option<&str>,
    ) -> Result<Credentials> {
        let mut config = self.preferences().connection(engine).clone();
        let row = if engine.agent() {
            &document["agents"][engine.id()]
        } else {
            &document[engine.id()]
        };
        if let Some(home) = nonempty(&row["home"]) {
            config.home = PathBuf::from(home);
            if !config.home.is_absolute() {
                bail!("执行路径、参数数组或原生数据目录无效");
            }
        }
        let key = if engine == Harness::Codex {
            self.read_codex_key(document).await?
        } else {
            None
        };
        credentials::standalone(engine, &config, key.as_deref(), model)
    }

    async fn codex_status(&self, home: &Path, cwd: &Path, refresh: bool) -> Result<Option<Value>> {
        codex_status(&self.host, &self.settings, home, cwd, refresh).await
    }

    pub(super) async fn agent_command(
        &self,
        engine: Harness,
        workspace: &Path,
        location: &Path,
        probe: bool,
        selected: &str,
    ) -> Result<(Command, Option<ApiAccess>, Option<PathBuf>)> {
        let settings = self.preferences();
        let config = settings.runtime_config(engine, selected);
        let shared = settings.api_route(engine, selected).is_some();
        let owns = project_key(file_path(location))
            == project_key(file_path(&self.location(engine, selected)));
        let account_home = (owns
            && engine.isolated_login()
            && config.auth_mode != AuthMode::Api
            && !(config.auth_mode == AuthMode::Native && config.isolated_native == Some(true)))
        .then(|| self.account_home(engine, &config));
        if let Some(home) = &account_home {
            credentials::prepare_account(engine, home, location, config.auth_mode)?;
        } else if owns {
            fs::create_dir_all(location)?;
        }
        let mut command = self.command(engine, workspace)?;
        match engine {
            Harness::Kimi => {
                command.env("KIMI_CODE_HOME", file_path(location));
                if config.auth_mode.explicit_native() {
                    for key in [
                        "KIMI_MODEL_NAME",
                        "KIMI_MODEL_API_KEY",
                        "KIMI_MODEL_BASE_URL",
                        "KIMI_MODEL_PROVIDER_TYPE",
                    ] {
                        command.remove(key);
                    }
                }
            }
            Harness::Codex => {
                command.env("CODEX_HOME", file_path(location));
                if owns {
                    command.env("CODEX_SQLITE_HOME", file_path(location));
                }
                if owns && config.auth_mode == AuthMode::Login {
                    command.remove("OPENAI_API_KEY");
                }
            }
            Harness::Opencode => {
                let db = location.join("opencode.db");
                command.env(
                    "OPENCODE_DB",
                    if probe { ":memory:" } else { file_path(&db) },
                );
                let data = if config.auth_mode != AuthMode::Api && owns {
                    &config.home
                } else {
                    location
                };
                if owns && shared {
                    command.env("XDG_DATA_HOME", file_path(location));
                    // The child may update its configuration on startup.
                    // Standalone credentials are read by the desktop host.
                    command.env("XDG_CONFIG_HOME", file_path(&location.join("config")));
                    command.remove("OPENCODE_CONFIG");
                    command.remove("OPENCODE_CONFIG_DIR");
                } else if let Some(parent) = data.parent() {
                    command.env("XDG_DATA_HOME", file_path(parent));
                }
                if owns && config.auth_mode != AuthMode::Native {
                    command.remove("OPENCODE_AUTH_CONTENT");
                }
                if owns && config.auth_mode.explicit_native() {
                    command.env(
                        "OPENCODE_CONFIG_CONTENT",
                        credentials::open_code_profile(&config.home, workspace, config.auth_mode)?
                            .to_string(),
                    );
                }
            }
            _ => bail!("当前 Harness 不使用原生客户端连接"),
        }
        let api = if owns && config.auth_mode == AuthMode::Api {
            Some(
                self.access(engine, selected)
                    .await?
                    .with_context(|| format!("请先在设置中保存 {} API Key", engine.label()))?,
            )
        } else {
            None
        };
        let model = if shared {
            shared_model(&config.model, selected)
        } else {
            &config.model
        };
        if let Some(api) = api.as_ref() {
            let url =
                reqwest::Url::parse(&api.base_url).context("API 地址必须是有效的 HTTP(S) 地址")?;
            if !matches!(url.scheme(), "https" | "http")
                || !url.username().is_empty()
                || url.password().is_some()
            {
                bail!("API 地址必须是有效的 HTTP(S) 地址");
            }
            if matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")) {
                command.bypass_loopback();
            }
            if engine == Harness::Kimi {
                if model.is_empty() {
                    bail!("请在 Kimi Code 连接中填写 API 模型");
                }
                command.env("KIMI_MODEL_API_KEY", &api.key);
                command.env("KIMI_MODEL_PROVIDER_TYPE", "openai");
                command.env("KIMI_MODEL_BASE_URL", &api.base_url);
                command.env("KIMI_MODEL_NAME", model);
            }
            if engine == Harness::Opencode {
                let (provider, id) = if shared {
                    (SHARED_PROVIDER, model)
                } else {
                    open_code_model(
                        model,
                        if config.provider.is_empty() {
                            "entrotect"
                        } else {
                            &config.provider
                        },
                    )
                    .context("请在 OpenCode 连接中填写 API 模型")?
                };
                command.env("OPENCODE_CONFIG_CONTENT",json!({"model":format!("{provider}/{id}"),"enabled_providers":[provider],
                    "provider":{(provider):{"npm":"@ai-sdk/openai-compatible","name":"EntroTect","options":{"apiKey":api.key,"baseURL":api.base_url},
                        "models":{(id):{"name":id}}}}}).to_string());
            }
        }
        if engine == Harness::Codex {
            let mut overrides = Vec::new();
            if account_home.is_some() || api.is_some() {
                overrides.extend([
                    "-c".into(),
                    "cli_auth_credentials_store=\"ephemeral\"".into(),
                ]);
            }
            if account_home.is_some() && config.auth_mode == AuthMode::Login {
                overrides.extend(["-c".into(), "model_provider=\"openai\"".into()]);
            }
            if let Some(api) = api
                .as_ref()
                .filter(|api| api.base_url.trim_end_matches('/') != "https://api.openai.com/v1")
            {
                command.env("ENTROTECT_CODEX_API_KEY", &api.key);
                for value in [
                    "model_provider=\"entrotect_api\"".into(),
                    "model_providers.entrotect_api.name=\"EntroTect API\"".into(),
                    format!(
                        "model_providers.entrotect_api.base_url={}",
                        json!(api.base_url)
                    ),
                    "model_providers.entrotect_api.env_key=\"ENTROTECT_CODEX_API_KEY\"".into(),
                    "model_providers.entrotect_api.wire_api=\"responses\"".into(),
                ] {
                    overrides.extend(["-c".into(), value]);
                }
            }
            if shared && !model.is_empty() {
                overrides.extend(["-c".into(), format!("model={}", json!(model))]);
            }
            let script = usize::from(command.executable == self.settings.lock().unwrap().node());
            command.args.splice(script..script, overrides);
        }
        Ok((command, api, account_home))
    }

    // Import and ACP both run OpenCode's schema migrations. Serialize the first
    // successful open of each database/runtime pair, then allow parallel reads.
    pub(super) async fn opencode_database<T>(
        &self,
        location: &Path,
        executable: PathBuf,
        task: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        let key = (location.join("opencode.db"), executable);
        let mut ready = self.opencode_ready.lock().await;
        if ready.as_ref() == Some(&key) && key.0.is_file() {
            drop(ready);
            return task.await;
        }
        let result = task.await?;
        *ready = Some(key);
        Ok(result)
    }

    pub async fn connect_agent(
        &self,
        engine: Harness,
        workspace: &Path,
        probe: bool,
        selected: &str,
    ) -> Result<Arc<Connection>> {
        let guard = if engine == Harness::Codex {
            Some(self.codex_start.lock().await)
        } else {
            None
        };
        let location = self.location(engine, selected);
        let (mut command, api, account_home) = self
            .agent_command(engine, workspace, &location, probe, selected)
            .await?;
        let settings = self.preferences();
        let config = settings.runtime_config(engine, selected);
        let (servers, extension_stamp) = if probe {
            (Vec::new(), String::new())
        } else {
            let extensions = self
                .extensions
                .effective(&settings, engine, file_path(workspace))?;
            let servers = extensions.apply(
                &self.root(),
                &mut command,
                engine,
                file_path(workspace),
                &location,
            )?;
            (servers, extensions.stamp)
        };
        let executable = command.executable.clone();
        let connect = async {
            let (channel, _) = Rpc::start(self.host.clone(), command).await?;
            let ready = async {
                let client = Agent::initialize(
                    channel.clone(),
                    engine,
                    config.auth_mode.explicit_native()
                        || settings.api_route(engine, selected).is_some(),
                )
                .await?;
                *client.servers.lock().unwrap() = servers;
                if engine == Harness::Codex {
                    if let Some(api) = api.filter(|api| {
                        api.base_url.trim_end_matches('/') == "https://api.openai.com/v1"
                    }) {
                        channel
                            .request(
                                "account/login/start",
                                json!({"type":"apiKey","apiKey":api.key}),
                                Duration::from_secs(15),
                            )
                            .await?;
                    }
                }
                Ok::<_, anyhow::Error>(client)
            }
            .await;
            match ready {
                Ok(agent) => Ok((channel, agent)),
                Err(error) => {
                    let _ = channel.close().await;
                    Err(error)
                }
            }
        };
        let (channel, agent) = if engine == Harness::Opencode && !probe {
            self.opencode_database(&location, executable, connect)
                .await?
        } else {
            connect.await?
        };
        drop(guard);
        let account = account_home
            .filter(|_| engine == Harness::Codex)
            .map(|home| {
                Arc::new(CodexAccount {
                    runtime: self.clone(),
                    home,
                    cwd: workspace.to_owned(),
                    mode: config.auth_mode,
                    value: tokio::sync::Mutex::new(None),
                    attached: OnceCell::new(),
                })
            });
        let connection = Arc::new(Connection {
            rpc: channel,
            extension_stamp,
            agent: Some(agent),
            location,
            session: Mutex::new(None),
            headless: false,
            account,
        });
        install_host_calls(&connection);
        Ok(connection)
    }

    pub async fn launch(
        &self,
        chat: &Value,
        engine: Harness,
        mode: Mode,
        prompt: Option<&str>,
    ) -> Result<(Arc<Connection>, broadcast::Receiver<Event>)> {
        let config = self.configuration(chat, engine);
        let dir = self.root().join("conversations").join(field(chat, "id")?);
        let native_root = dir.join("native");
        let workspace = PathBuf::from(field(chat, "workspace")?);
        let cwd = if mode == Mode::Resident && self.settings.lock().unwrap().uses_managed(engine) {
            fs::create_dir_all(&dir)?;
            dir.clone()
        } else {
            workspace
        };
        let mut command = self.command(engine, &cwd)?;
        let offline = matches!(mode, Mode::Offline | Mode::Balance);
        let selected = text(&chat["modelId"]);
        let shared = self.preferences().api_route(engine, selected).is_some();
        let mut headless = false;
        match engine {
            Harness::Deepseek => {
                let account = mode == Mode::Balance;
                let home = if account {
                    dir.join("account-home")
                } else if shared {
                    self.root().join("agents/deepseek-shared-api")
                } else {
                    config.home.clone()
                };
                command.env("DSH_HOME", file_path(&home));
                let integration = dir.join("integration");
                let plugin = integration.join("stream.mjs");
                native::write_text(&plugin, SDK_PLUGIN)?;
                let location = reqwest::Url::from_file_path(&plugin)
                    .map_err(|_| anyhow!("无效的 DeepSeek 插件路径"))?;
                let patch = integration.join("desktop.patch.json");
                let mut patches = vec![
                    json!({"id":"session-persistence-jsonl","config":{"root":native_root.join("deepseek/sessions"),"compression":"none"}}),
                ];
                if !offline && config.auth_mode == AuthMode::Api {
                    let api = self
                        .access(engine, selected)
                        .await?
                        .context("请先在设置中保存 DeepSeek API Key")?;
                    let reference =
                        format!("ENTROTECT_DEEPSEEK_API_KEY_{}", Uuid::new_v4().simple());
                    command.env(&reference, &api.key);
                    command.env("DEEPSEEK_API_KEY", &api.key);
                    command.env("DEEPSEEK_BASE_URL", &api.base_url);
                    let mut provider = json!({"id":"llm-deepseek","config":{"apiKeyEnv":reference,"baseURL":api.base_url}});
                    if shared {
                        provider["config"]["models"] = json!([{"id":config.model}]);
                        command.bypass_loopback();
                    }
                    patches.push(provider);
                } else if config.auth_mode == AuthMode::NativeApi {
                    command.remove("DEEPSEEK_API_KEY");
                }
                if account {
                    patches.extend([json!({"id":"connection","disabled":true}),
                        json!({"id":"credentials","config":{"path":config.home.join(".credentials.yaml"),"watch":false}})]);
                }
                patches
                    .push(json!({"insert":[{"id":"entrotect-desktop","name":location.as_str()}]}));
                native::write_json(&patch, &patches)?;
                if shared && !account {
                    for relative in ["profiles/sdk/cordis.patch.yml", "cordis.patch.yml"] {
                        let path = config.home.join(relative);
                        if path.is_file() {
                            command
                                .args
                                .extend(["--patch".into(), file_path(&path).into()]);
                        }
                    }
                }
                command
                    .args
                    .extend(["--patch".into(), file_path(&patch).into()]);
            }
            Harness::Zcode => {
                let db = native_root.join("zcode/db.sqlite");
                let database_home = db.parent().unwrap();
                fs::create_dir_all(database_home)?;
                command.env("ZCODE_DATA_BASE_DIR", file_path(&config.home));
                command.env("ZCODE_SESSION_DB_PATH", file_path(&db));
                command.env("ZCODE_STORAGE_DIR", file_path(database_home));
                let file = database_home.join("provider.runtime.json");
                if offline {
                    command.remove("ZCODE_PERSONAL_PROVIDER_CONFIG_FILE");
                } else if config.auth_mode.explicit_native() {
                    let profile = credentials::zcode_profile(
                        &config,
                        config.auth_mode,
                        native_model(text(&chat["modelId"])),
                    )?;
                    let mut document = profile.document;
                    if let Some(reasoning) = &config.reasoning {
                        document["config"]["defaultModelSelection"]["options"]["reasoningLevel"] =
                            json!(reasoning);
                    }
                    native::write_json(&file, &document)?;
                    command.env("ZCODE_PERSONAL_PROVIDER_CONFIG_FILE", file_path(&file));
                } else if config.auth_mode == AuthMode::Api {
                    let api = self
                        .access(engine, selected)
                        .await?
                        .context("请先在设置中保存 GLM API Key")?;
                    let model = zcode_model(&config).context("请先选择 ZCode 模型")?;
                    let document = provider_file(&model, &api, shared);
                    native::write_json(&file, &document)?;
                    command.env("ZCODE_PERSONAL_PROVIDER_CONFIG_FILE", file_path(&file));
                    if shared {
                        command.bypass_loopback();
                        let no_proxy = command.env.get("NO_PROXY").cloned().unwrap_or_default();
                        command.env("ZCODE_NO_PROXY", no_proxy);
                        command.env("NODE_USE_ENV_PROXY", "0");
                    }
                }
                if let Some(prompt) = prompt.filter(|_| config.auth_mode != AuthMode::Api) {
                    headless = true;
                    command.args.retain(|arg| {
                        !matches!(arg.as_str(), "agent-server" | "app-server" | "--stdio")
                    });
                    if (prompt.encode_utf16().count()
                        + command
                            .args
                            .iter()
                            .map(|arg| arg.encode_utf16().count())
                            .sum::<usize>()
                        + command.cwd.as_os_str().len())
                        > 27_000
                    {
                        bail!("ZCode 原生登录模式受 Windows 命令行长度限制，请缩短本条输入，或改用 API Key 模式");
                    }
                    command.args.extend([
                        "--prompt".into(),
                        prompt.into(),
                        "--cwd".into(),
                        field(chat, "workspace")?.into(),
                        "--mode".into(),
                        super::permissions::selected(chat, engine)
                            .unwrap_or("build")
                            .into(),
                        "--output-format".into(),
                        "stream-json".into(),
                    ]);
                    if let Some(id) = nonempty(&chat["bindings"]["zcode"]["sessionId"]) {
                        command.args.extend(["--resume".into(), id.into()]);
                    }
                }
            }
            _ => bail!("当前执行器使用原生客户端连接"),
        }
        let extension_stamp = if matches!(mode, Mode::Resident | Mode::Turn) {
            let scope = field(chat, "workspace")?;
            let extensions = self
                .extensions
                .effective(&self.preferences(), engine, scope)?;
            extensions.apply(&self.root(), &mut command, engine, scope, &config.home)?;
            extensions.stamp
        } else {
            String::new()
        };
        let (rpc, receiver) = Rpc::start(self.host.clone(), command).await?;
        let connection = Arc::new(Connection {
            rpc,
            extension_stamp,
            agent: None,
            location: native_root,
            session: Mutex::new(None),
            headless,
            account: None,
        });
        install_host_calls(&connection);
        Ok((connection, receiver))
    }

    pub async fn initialize_deepseek(&self, chat: &Value, connection: &Connection) -> Result<()> {
        let settings = self.configuration(chat, Harness::Deepseek);
        let mut args = json!({"cwd":chat["workspace"],"provider":settings.provider,"model":settings.model,"approvalRequests":true,
            "capabilities":{"userQuestions":true}});
        if let Some(effort) = settings.reasoning {
            args["reasoningEffort"] = json!(effort);
        }
        connection
            .rpc
            .request("initialize", args, OPEN_TIMEOUT)
            .await?;
        Ok(())
    }

    pub fn zcode_selection(&self, chat: &Value) -> Result<Value> {
        let config = self.configuration(chat, Harness::Zcode);
        let selected = native_model(text(&chat["modelId"]));
        if config.auth_mode == AuthMode::Api {
            let settings = self.settings.lock().unwrap();
            let route = settings
                .value
                .api_route(Harness::Zcode, text(&chat["modelId"]));
            let available = match route {
                Some(ApiRoute::Provider(id)) => settings.provider_with_key(&id).is_some(),
                Some(ApiRoute::Legacy(_)) => true,
                None => settings.legacy_api(Harness::Zcode)?.is_some(),
            };
            if !available {
                bail!("{ZCODE_CONNECTION_REQUIRED}");
            }
        }
        let mut model = if config.auth_mode.explicit_native() {
            credentials::zcode_profile(&config, config.auth_mode, selected)
                .context(ZCODE_CONNECTION_REQUIRED)?
                .selection
        } else if let Some(model) = zcode_model(&config) {
            model
        } else {
            native_json(
                &config.home.join(".zcode/v2/provider_config.json"),
                "无法读取 ZCode 原生供应商配置。",
            )?["config"]["defaultModelSelection"]
                .clone()
        };
        if nonempty(&model["providerId"]).is_none() || nonempty(&model["modelId"]).is_none() {
            bail!("{ZCODE_CONNECTION_REQUIRED}");
        }
        if let Some(selected) =
            selected.filter(|value| !text(&model["modelId"]).eq_ignore_ascii_case(value))
        {
            model["modelId"] = json!(selected);
        }
        if let Some(reasoning) = config.reasoning {
            model["options"]["reasoningLevel"] = json!(reasoning);
        }
        Ok(model)
    }

    pub async fn refresh_zcode_provider(&self, chat: &Value) -> Result<()> {
        let engine = Harness::Zcode;
        let config = self.configuration(chat, engine);
        if config.auth_mode != AuthMode::Api {
            return Ok(());
        }
        let selected = text(&chat["modelId"]);
        let api = self
            .access(engine, selected)
            .await?
            .context("请先在设置中保存 GLM API Key")?;
        let model = zcode_model(&config).context("请先选择 ZCode 模型")?;
        let path = self
            .root()
            .join("conversations")
            .join(field(chat, "id")?)
            .join("native/zcode/provider.runtime.json");
        native::write_json(
            &path,
            &provider_file(
                &model,
                &api,
                self.preferences().api_route(engine, selected).is_some(),
            ),
        )?;
        Ok(())
    }
}

fn source_codex_home(settings: &Mutex<SettingsStore>) -> Option<PathBuf> {
    let store = settings.lock().unwrap();
    let source = store.value.shared_api.as_ref()?.standalone.as_ref()?;
    (source.source == Harness::Codex).then(|| store.value.connection(Harness::Codex).home.clone())
}

fn command(settings: &SettingsStore, harness: Harness, cwd: &Path) -> Result<Command> {
    let config = settings.value.connection(harness);
    let file = settings
        .executable(harness)
        .with_context(|| format!("{} 的启动文件不可用。", harness.label()))?;
    let script = file
        .extension()
        .is_some_and(|ext| ["js", "mjs", "cjs"].iter().any(|name| ext == *name));
    let mut args = Vec::new();
    if script {
        args.push(file_path(&file).into());
    }
    args.extend(config.args.iter().cloned());
    // ZCode forwards execArgv to its bundled MCP hosts. Keep their young
    // generations small without imposing a hard heap limit on large tools.
    if harness == Harness::Zcode && settings.uses_managed(harness) {
        args.splice(
            0..0,
            [
                "--optimize-for-size".into(),
                "--max-semi-space-size=2".into(),
            ],
        );
    }
    Ok(Command {
        executable: if script { settings.node() } else { file },
        cwd: cwd.to_owned(),
        args,
        env: Command::environment(),
        jsonrpc: matches!(
            harness,
            Harness::Deepseek | Harness::Kimi | Harness::Opencode
        ),
        deepseek_control: harness == Harness::Deepseek,
        raw_stdout: false,
    })
}

#[tokio::test]
async fn opencode_serializes_migrations_but_not_warm_imports() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let settings = SettingsStore::open(base.to_owned(), base.join("runtimes")).unwrap();
    let runtime = Runtime::new(Arc::new(Mutex::new(settings))).unwrap();
    let exe = base.join("opencode.exe");
    let db = base.join("opencode.db");
    let gate = tokio::sync::Notify::new();
    let first = runtime.opencode_database(base, exe.clone(), async {
        fs::write(&db, [])?;
        gate.notified().await;
        Ok(())
    });
    let second = runtime.opencode_database(base, exe.clone(), async { Ok(()) });
    tokio::pin!(first, second);
    assert!(futures_util::poll!(&mut first).is_pending());
    assert!(futures_util::poll!(&mut second).is_pending());
    gate.notify_one();
    first.await.unwrap();
    second.await.unwrap();

    let warm = runtime.opencode_database(base, exe.clone(), async {
        gate.notified().await;
        Ok(())
    });
    tokio::pin!(warm);
    assert!(futures_util::poll!(&mut warm).is_pending());
    let import = runtime.opencode_database(base, exe, async { Ok(()) });
    tokio::pin!(import);
    assert!(matches!(futures_util::poll!(&mut import), std::task::Poll::Ready(Ok(()))));
    gate.notify_one();
    warm.await.unwrap();
}

#[test]
fn zcode_memory_flags_are_only_for_the_managed_node_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let mut settings = SettingsStore::open(base.to_path_buf(), base.join("runtimes")).unwrap();
    let node = settings.node();
    fs::create_dir_all(node.parent().unwrap()).unwrap();
    fs::write(node, []).unwrap();
    let managed = command(&settings, Harness::Zcode, base).unwrap();
    assert_eq!(&managed.args[..2], ["--optimize-for-size", "--max-semi-space-size=2"]);
    assert_eq!(managed.args[2..], settings.value.zcode.args);
    settings.value.zcode.args = vec!["custom.js".into()];
    assert_eq!(command(&settings, Harness::Zcode, base).unwrap().args, ["custom.js"]);
    assert_eq!(command(&settings, Harness::Deepseek, base).unwrap().args, settings.value.deepseek.args);
}

async fn codex_status(
    host: &RuntimeHost,
    settings: &Mutex<SettingsStore>,
    home: &Path,
    cwd: &Path,
    refresh: bool,
) -> Result<Option<Value>> {
    let (mut command, root) = {
        let settings = settings.lock().unwrap();
        (
            command(&settings, Harness::Codex, cwd)?,
            settings.root.clone(),
        )
    };
    let sqlite = credentials::account_location(&root, Harness::Codex, home).join("account-service");
    fs::create_dir_all(&sqlite)?;
    command.env("CODEX_HOME", file_path(home));
    command.env("CODEX_SQLITE_HOME", file_path(&sqlite));
    let (rpc, _) = Rpc::start(host.clone(), command).await?;
    let result = async {
        let _client = Agent::initialize(rpc.clone(), Harness::Codex, false).await?;
        let status = rpc
            .request(
                "getAuthStatus",
                json!({"includeToken":true,"refreshToken":refresh}),
                OPEN_TIMEOUT,
            )
            .await?;
        let Some(token) = nonempty(&status["authToken"]) else {
            return Ok(None);
        };
        match text(&status["authMethod"]) {
            "apikey" => Ok(Some(json!({"type":"apiKey","apiKey":token}))),
            "chatgpt" | "chatgptAuthTokens" => Ok(Some(credentials::codex_access(token, None)?)),
            _ => bail!("当前 Codex 账号类型不支持工作台登录复用"),
        }
    }
    .await;
    let closed = rpc.close().await;
    result.and_then(|result| closed.map(|_| result))
}

fn install_host_calls(connection: &Arc<Connection>) {
    let mut frames = connection.rpc.subscribe();
    let weak = Arc::downgrade(connection);
    tokio::spawn(async move {
        while let Ok(message) = rpc::frame(&mut frames).await {
            if message["id"].is_null() {
                continue;
            }
            let Some(connection) = weak.upgrade() else {
                break;
            };
            match text(&message["method"]) {
                "session/requestRuntimePreferences" => {
                    let _=connection.rpc.respond(&message,json!({"nativeSearchEnhancementsEnabled":true,"toolSearchMode":"off",
                        "subagentRuntimeConfigEnabled":false,"memoryEnabled":false,"askUserQuestionAutoResolutionEnabled":false,
                        "modelContextBudgetStrategy":"preflight-v1"})).await;
                }
                "account/chatgptAuthTokens/refresh" => {
                    let result = match &connection.account {
                        Some(account) => account.refresh(&message["params"]).await,
                        None => Err(anyhow!("没有原生账号")),
                    };
                    if let Ok(result) = result {
                        let _ = connection.rpc.respond(&message, result).await;
                    } else {
                        let _ = connection
                            .rpc
                            .reject(&message, "原生账号暂时无法刷新，请检查独立端登录状态")
                            .await;
                    }
                }
                _ => {}
            }
        }
    });
}

pub fn workspace_ref(chat: &Value) -> Value {
    json!({"workspacePath":chat["workspace"],"workspaceKey":format!("entrotect:{}",text(&chat["id"]))})
}

pub fn zcode_model(config: &Launch) -> Option<Value> {
    let provider = if config.provider.is_empty() && config.auth_mode == AuthMode::Api {
        "entrotect-glm"
    } else {
        &config.provider
    };
    let model = if config.model.is_empty() && config.auth_mode == AuthMode::Api {
        "glm-5.3"
    } else {
        &config.model
    };
    if provider.is_empty() || model.is_empty() {
        return None;
    }
    let mut row = json!({"providerId":provider,"modelId":model});
    if let Some(reasoning) = &config.reasoning {
        row["options"] = json!({"reasoningLevel":reasoning});
    }
    Some(row)
}

fn provider_file(model: &Value, api: &ApiAccess, shared: bool) -> Value {
    let provider = text(&model["providerId"]);
    let id = text(&model["modelId"]);
    let declared = model_reasoning(Harness::Zcode, id);
    let toggles = rows(&declared["levels"])
        .iter()
        .any(|option| option["id"] == "enabled");
    let mut values: Vec<_> = rows(&declared["levels"])
        .iter()
        .map(|option| text(&option["nativeValue"]))
        .collect();
    let map = if toggles {
        r#"{"thinking":{"type":reasoningLevel == "disabled" ? "disabled" : "enabled"}}"#
    } else {
        r#"reasoningLevel == "disabled" ? {"thinking":{"type":"disabled"}} : {"thinking":{"type":"enabled"},"reasoning_effort":reasoningLevel}"#
    };
    let map = if shared && values.is_empty() {
        values.push("disabled");
        "{}"
    } else {
        map
    };
    let rules = if values.is_empty() {
        json!([])
    } else {
        json!([{"providerId":provider,"modelId":id,
        "config":{"optionSpecs":{"reasoningLevel":{"values":values,"map":map}}}}])
    };
    json!({"schemaVersion":1,"config":{"providerConfigRules":{"providerRules":[{"providerId":provider,"providerName":if shared{"EntroTect API"}else{"GLM API"},
        "config":{"group":"standard-personal","access":{"type":"api-key","apiKey":api.key},"api":{"type":"openai-chat-completions","baseUrl":api.base_url},
            "personalModelIds":[id]}}]},"modelConfigRules":{"providerModelRules":rules,"manualProviderModelRules":[]},"defaultModelSelection":model}})
}

fn shared_model<'a>(configured: &'a str, requested: &'a str) -> &'a str {
    let id = native_model(requested).unwrap_or(configured);
    id.strip_prefix("entrotect-shared/").unwrap_or(id)
}

pub fn open_code_model<'a>(model: &'a str, provider: &'a str) -> Option<(&'a str, &'a str)> {
    if let Some((provider, model)) = model.split_once('/') {
        if !provider.is_empty() && !model.is_empty() {
            return Some((provider, model));
        }
    }
    (!provider.is_empty() && !model.is_empty()).then_some((provider, model))
}
