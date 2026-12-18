use super::{common::*, credentials};
use anyhow::{anyhow, bail, Context, Result};
use entrotect_core::{api_selection, login_selection, native, project_key};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{
    collections::{HashMap, HashSet},
    env, fs,
    path::{Path, PathBuf},
};

pub const SHARED_PROVIDER: &str = "entrotect-shared";
pub const DEFAULT_ACCENT: &str = "pink";

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Launch {
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub home: PathBuf,
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    pub auth_mode: AuthMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_provider_id: Option<String>,
    pub base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolated_native: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeSource {
    pub source: Harness,
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_override: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Shared {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub application: Option<Endpoint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub standalone: Option<NativeSource>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SharedMode {
    Application,
    Standalone,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiProvider {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub preset: String,
    #[serde(flatten)]
    pub endpoint: Endpoint,
    #[serde(default)]
    pub models: Vec<String>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum ApiRoute {
    Provider(String),
    Legacy(SharedMode),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_providers: Option<Vec<ApiProvider>>,
    pub deepseek: Launch,
    pub zcode: Launch,
    pub agents: HashMap<Harness, Launch>,
    pub default_workspace: PathBuf,
    pub language: String,
    pub theme: String,
    pub accent_color: String,
    #[serde(default = "enabled")]
    pub show_token_speed: bool,
    #[serde(default = "enabled")]
    pub show_cache_hit_rate: bool,
    #[serde(default)]
    pub summary_model: String,
    #[serde(default)]
    pub context_windows: HashMap<String, u64>,
    pub quota_region: String,
    pub startup: Startup,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_api: Option<Shared>,
    pub harness_updates: HashMap<Harness, bool>,
    pub auto_app_update: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Startup {
    #[serde(default = "enabled")]
    pub follow_last: bool,
    #[serde(default)]
    pub additional: Vec<Harness>,
}

const fn enabled() -> bool {
    true
}

impl Settings {
    pub fn connection(&self, harness: Harness) -> &Launch {
        match harness {
            Harness::Deepseek => &self.deepseek,
            Harness::Zcode => &self.zcode,
            agent => &self.agents[&agent],
        }
    }

    fn connection_mut(&mut self, harness: Harness) -> &mut Launch {
        match harness {
            Harness::Deepseek => &mut self.deepseek,
            Harness::Zcode => &mut self.zcode,
            agent => self.agents.get_mut(&agent).unwrap(),
        }
    }

    pub fn shared_mode(&self, harness: Harness) -> Option<SharedMode> {
        let shared = self.shared_api.as_ref()?;
        match self.connection(harness).auth_mode {
            AuthMode::Api if shared.application.is_some() => Some(SharedMode::Application),
            AuthMode::NativeApi if shared.standalone.is_some() => Some(SharedMode::Standalone),
            _ => None,
        }
    }

    pub fn providers(&self) -> &[ApiProvider] {
        self.api_providers.as_deref().unwrap_or_default()
    }

    pub fn provider(&self, id: &str) -> Option<&ApiProvider> {
        self.providers().iter().find(|provider| provider.id == id)
    }

    pub fn api_route(&self, harness: Harness, selection: &str) -> Option<ApiRoute> {
        if let Some((provider, _)) = api_selection(selection) {
            return Some(ApiRoute::Provider(provider.into()));
        }
        if login_selection(selection).is_some() {
            return None;
        }
        let config = self.connection(harness);
        if config.auth_mode == AuthMode::Api {
            if let Some(id) = &config.api_provider_id {
                return Some(ApiRoute::Provider(id.clone()));
            }
        }
        self.shared_mode(harness).map(ApiRoute::Legacy)
    }

    pub fn default_model(&self, harness: Harness) -> String {
        if let Some(ApiRoute::Provider(id)) = self.api_route(harness, "") {
            if let Some(provider) = self.provider(&id) {
                return format!("api:{id}:{}", provider.endpoint.model);
            }
        }
        if let Some(shared) = &self.shared_api {
            match self.shared_mode(harness) {
                Some(SharedMode::Application) => {
                    return shared.application.as_ref().unwrap().model.clone()
                }
                Some(SharedMode::Standalone) => {
                    return shared
                        .standalone
                        .as_ref()
                        .unwrap()
                        .model
                        .clone()
                        .unwrap_or_else(|| format!("{}:default", harness.id()))
                }
                None => {}
            }
        }
        let connection = self.connection(harness);
        if !(connection.auth_mode.explicit_native() && harness != Harness::Deepseek)
            && !connection.model.is_empty()
        {
            return connection.model.clone();
        }
        match harness {
            Harness::Deepseek => "deepseek-flash".into(),
            Harness::Zcode if !connection.auth_mode.explicit_native() => "glm-5.3".into(),
            _ => format!("{}:default", harness.id()),
        }
    }

    pub fn runtime_config(&self, harness: Harness, selection: &str) -> Launch {
        let mut config = self.connection(harness).clone();
        if login_selection(selection).is_some() {
            config.auth_mode = AuthMode::Login;
            if harness == Harness::Deepseek && config.model.is_empty() {
                config.model = "deepseek-flash".into();
            }
            return config;
        }
        let Some(route) = self.api_route(harness, selection) else {
            return config;
        };
        let endpoint = match &route {
            ApiRoute::Provider(id) => self.provider(id).map(|provider| &provider.endpoint),
            ApiRoute::Legacy(SharedMode::Application) => self
                .shared_api
                .as_ref()
                .and_then(|shared| shared.application.as_ref()),
            ApiRoute::Legacy(SharedMode::Standalone) => None,
        };
        config.auth_mode = AuthMode::Api;
        config.provider = SHARED_PROVIDER.into();
        config.base_url = endpoint.map_or_else(String::new, |api| api.base_url.clone());
        config.model = native_model(selection)
            .or_else(|| endpoint.map(|api| api.model.as_str()))
            .map(str::to_owned)
            .unwrap_or_else(|| self.default_model(harness));
        config
    }
}

pub struct SettingsStore {
    pub root: PathBuf,
    pub runtime: PathBuf,
    pub value: Settings,
    keys: HashMap<String, String>,
    updated: HashMap<Harness, PathBuf>,
}

pub fn entry(harness: Harness, directory: &Path) -> PathBuf {
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    let vendor_arch = if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        "x86_64"
    };
    match harness {
        Harness::Deepseek => directory.join("node_modules/@deepseek-ai/dsh/lib/bin.js"),
        Harness::Zcode => directory.join("resources/glm/zcode.cjs"),
        Harness::Kimi => directory.join("node_modules/@moonshot-ai/kimi-code/dist/main.mjs"),
        Harness::Opencode => directory.join(format!("node_modules/opencode-windows-{arch}/bin/opencode.exe")),
        Harness::Codex => directory.join(format!(
            "node_modules/@openai/codex-win32-{arch}/vendor/{vendor_arch}-pc-windows-msvc/bin/codex.exe"
        )),
    }
}

fn merge_launch(value: &mut Value, defaults: &Launch) {
    let mut merged = object(&json!(defaults));
    merged.extend(object(value));
    *value = Value::Object(merged);
}

impl SettingsStore {
    pub fn open(root: PathBuf, runtime: PathBuf) -> Result<Self> {
        fs::create_dir_all(&root)?;
        let mut saved: Value = native::read_json(&root.join("settings.json"))?;
        if saved.is_null() {
            saved = json!({});
        }
        let node = runtime.join("node/node.exe");
        let local = home();
        let deepseek = Launch {
            executable: node.clone(),
            args: bundled_args(Harness::Deepseek, &runtime),
            home: local.join(".dsh"),
            provider: "deepseek-account".into(),
            model: "deepseek-flash".into(),
            reasoning: None,
            auth_mode: AuthMode::Login,
            api_provider_id: None,
            base_url: "https://api.deepseek.com/anthropic".into(),
            isolated_native: None,
        };
        let zcode = Launch {
            executable: node,
            args: bundled_args(Harness::Zcode, &runtime),
            home: local.clone(),
            provider: String::new(),
            model: String::new(),
            reasoning: Some("high".into()),
            auth_mode: AuthMode::Login,
            api_provider_id: None,
            base_url: "https://api.z.ai/api/coding/paas/v4".into(),
            isolated_native: None,
        };
        merge_launch(&mut saved["deepseek"], &deepseek);
        merge_launch(&mut saved["zcode"], &zcode);
        if saved["deepseek"]["authMode"] == "native"
            && saved["deepseek"]["provider"] == "deepseek-account"
        {
            saved["deepseek"]["authMode"] = json!("login");
        }
        for engine in Harness::ALL.into_iter().filter(|h| h.agent()) {
            let row = &mut saved["agents"][engine.id()];
            merge_launch(
                row,
                &agent_default(
                    engine,
                    if row.is_null() {
                        AuthMode::Login
                    } else {
                        AuthMode::Native
                    },
                ),
            );
        }
        for (key, fallback) in [
            ("defaultWorkspace", json!(local)),
            ("startup", json!({ "followLast": true, "additional": [] })),
            ("autoAppUpdate", json!(true)),
        ] {
            if saved[key].is_null() {
                saved[key] = fallback;
            }
        }
        if !matches!(text(&saved["language"]), "system" | "zh-CN" | "en") {
            saved["language"] = json!("system");
        }
        if !matches!(text(&saved["theme"]), "light" | "dark" | "system") {
            saved["theme"] = json!("light");
        }
        if !valid_accent(text(&saved["accentColor"])) {
            saved["accentColor"] = json!(DEFAULT_ACCENT);
        }
        if !matches!(text(&saved["quotaRegion"]), "auto" | "zai" | "bigmodel") {
            saved["quotaRegion"] = json!("auto");
        }
        let updates: Map<String, Value> = Harness::ALL
            .into_iter()
            .map(|h| {
                (
                    h.id().to_owned(),
                    json!(saved["harnessUpdates"][h.id()] != false),
                )
            })
            .collect();
        saved["harnessUpdates"] = Value::Object(updates);
        let value = serde_json::from_value(saved).context("无法读取连接设置")?;
        let keys = native::read_json(&root.join("credentials.v2.json"))?;
        let mut store = Self {
            root,
            runtime,
            value,
            keys,
            updated: HashMap::new(),
        };
        store.expand();
        Ok(store)
    }

    pub fn node(&self) -> PathBuf {
        self.runtime.join("node/node.exe")
    }

    pub fn bundled_entry(&self, harness: Harness) -> PathBuf {
        self.updated
            .get(&harness)
            .cloned()
            .unwrap_or_else(|| entry(harness, &self.runtime.join(harness.runtime_slot())))
    }

    pub fn uses_managed(&self, harness: Harness) -> bool {
        let config = self.value.connection(harness);
        if harness.agent() {
            let defaults = agent_default(harness, config.auth_mode);
            return project_key(file_path(&config.executable))
                == project_key(file_path(&defaults.executable))
                && config.args == defaults.args;
        }
        project_key(file_path(&config.executable)) == project_key(file_path(&self.node()))
            && config.args.first().is_some_and(|arg| {
                project_key(arg) == project_key(file_path(&self.bundled_entry(harness)))
            })
            && config.args.get(1..) == Some(&bundled_args(harness, &self.runtime)[1..])
    }

    pub fn use_managed(&mut self, harness: Harness, directory: PathBuf) {
        let managed = self.uses_managed(harness);
        let path = entry(harness, &directory);
        self.updated.insert(harness, path.clone());
        if managed && !harness.agent() {
            self.value.connection_mut(harness).args[0] = file_path(&path).to_owned();
        }
    }

    pub fn executable(&self, harness: Harness) -> Option<PathBuf> {
        let config = self.value.connection(harness);
        let bundled = self.bundled_entry(harness);
        if harness.agent() && self.uses_managed(harness) && bundled.is_file() {
            return Some(bundled);
        }
        if config.executable.is_absolute() {
            return config
                .executable
                .is_file()
                .then(|| config.executable.clone());
        }
        env::var_os("PATH")
            .into_iter()
            .flat_map(|paths| env::split_paths(&paths).collect::<Vec<_>>())
            .filter(|directory| directory.is_absolute())
            .find_map(|directory| {
                [
                    directory.join(&config.executable),
                    entry(harness, &directory),
                ]
                .into_iter()
                .find(|file| file.is_file())
            })
    }

    fn expand(&mut self) {
        for engine in [Harness::Deepseek, Harness::Zcode] {
            let node = self.node();
            let entry = self.bundled_entry(engine);
            let configuration = self.value.connection_mut(engine);
            if configuration.executable == Path::new("@bundled/node") {
                configuration.executable = node;
            }
            if let Some(first) = configuration.args.first_mut() {
                if *first == format!("@bundled/{}", engine.id()) {
                    *first = file_path(&entry).to_owned();
                }
            }
        }
    }

    pub fn view(&self) -> Value {
        let mut settings = json!(self.value);
        settings["apiProviders"] = json!(self
            .value
            .providers()
            .iter()
            .filter(|p| { self.keys.contains_key(&provider_slot(&p.id)) })
            .collect::<Vec<_>>());
        settings["hasDeepseekKey"] = json!(self.keys.contains_key("deepseek"));
        settings["hasZcodeKey"] = json!(self.keys.contains_key("zcode"));
        settings["hasZcodeUsageKey"] = json!(self.keys.contains_key("zcodeUsage"));
        settings["hasSharedApiKey"] = json!(self.keys.contains_key("sharedApi"));
        settings["hasAgentKeys"] = Value::Object(
            Harness::ALL
                .into_iter()
                .filter(|h| h.agent())
                .map(|h| (h.id().to_owned(), json!(self.keys.contains_key(h.id()))))
                .collect(),
        );
        settings
    }

    pub fn health(&self) -> Vec<Value> {
        Harness::ALL.into_iter().map(|h| {
            let config = self.value.connection(h);
            let executable = self.executable(h);
            let available = executable.is_some() && (h.agent() || config.args.first().is_none_or(|arg| {
                ![".js", ".mjs", ".cjs"].iter().any(|suffix| arg.ends_with(suffix)) || Path::new(arg).is_file()
            }));
            let detail = match (available, config.auth_mode, self.uses_managed(h)) {
                (false, _, true) => "内置运行时缺失，请重新解压 EntroTect",
                (false, _, false) => "请检查连接设置中的启动文件",
                (true, AuthMode::Login, _) => "使用账号登录",
                (true, AuthMode::Native, _) => "使用原生账号配置",
                (true, AuthMode::NativeApi, _) => "使用独立 Harness 的 API Key",
                (true, AuthMode::Api, _) => "使用 API Key",
            };
            json!({ "harness": h, "available": available, "detail": detail, "executable": executable.as_ref().unwrap_or(&config.executable) })
        }).collect()
    }

    pub fn key(&self, slot: &str) -> Result<Option<String>> {
        self.keys
            .get(slot)
            .map(|value| crate::crypt("unprotect", value).map_err(|e| anyhow!(e)))
            .transpose()
    }

    pub fn shared_connection(
        &self,
        mode: SharedMode,
        codex_key: Option<&str>,
    ) -> Result<Credentials> {
        let shared = self
            .value
            .shared_api
            .as_ref()
            .context("请先在「共享 API」中保存连接。")?;
        match mode {
            SharedMode::Application => Ok(Credentials {
                endpoint: shared
                    .application
                    .clone()
                    .context("请先在「共享 API」中保存应用内连接。")?,
                key: self
                    .key("sharedApi")?
                    .context("请先在「共享 API」中保存应用内连接。")?,
            }),
            SharedMode::Standalone => {
                let source = shared
                    .standalone
                    .as_ref()
                    .context("请先在「共享 API」中选择独立端来源。")?;
                credentials::standalone(
                    source.source,
                    self.value.connection(source.source),
                    codex_key,
                    source.model_override.as_deref(),
                )
            }
        }
    }

    pub fn provider_connection(&self, id: &str) -> Result<Credentials> {
        let provider = self
            .provider_with_key(id)
            .context("请在「API 供应商」中配置此连接。")?;
        Ok(Credentials {
            endpoint: provider.endpoint.clone(),
            key: self
                .key(&provider_slot(id))?
                .context("请为此供应商保存 API Key。")?,
        })
    }

    pub fn provider_with_key(&self, id: &str) -> Option<&ApiProvider> {
        self.value
            .provider(id)
            .filter(|_| self.keys.contains_key(&provider_slot(id)))
    }

    pub fn needs_provider_upgrade(&self) -> bool {
        self.value.api_providers.is_none()
            && (self.value.shared_api.is_some()
                || Harness::ALL
                    .into_iter()
                    .any(|engine| self.keys.contains_key(engine.id())))
    }

    pub fn legacy_api(&self, harness: Harness) -> Result<Option<Credentials>> {
        let route = self.value.connection(harness);
        if route.auth_mode != AuthMode::Api {
            return Ok(None);
        }
        Ok(self.key(harness.id())?.map(|key| Credentials {
            endpoint: Endpoint {
                base_url: route.base_url.clone(),
                model: route.model.clone(),
                protocol: Protocol::harness(harness),
            },
            key,
        }))
    }

    pub fn save(
        &mut self,
        data: &Value,
        secrets: &Value,
        codex_key: Option<&str>,
        import: Option<Credentials>,
    ) -> Result<Value> {
        let mut combined = object(&json!(self.value));
        combined.extend(object(data));
        let mut value: Settings =
            serde_json::from_value(Value::Object(combined)).context("无效的连接设置")?;
        for engine in Harness::ALL {
            if engine.agent() && !value.agents.contains_key(&engine) {
                value
                    .agents
                    .insert(engine, self.value.connection(engine).clone());
            }
            let launch = value.connection(engine);
            if launch.executable.as_os_str().is_empty() || !launch.home.is_absolute() {
                bail!("执行路径、参数数组或原生数据目录无效");
            }
        }
        if !value.default_workspace.is_absolute() {
            bail!("默认工作目录无效");
        }
        if !matches!(value.theme.as_str(), "light" | "dark" | "system") {
            bail!("主题选项无效");
        }
        if !matches!(value.language.as_str(), "system" | "zh-CN" | "en") {
            bail!("界面语言选项无效");
        }
        if !matches!(value.quota_region.as_str(), "auto" | "zai" | "bigmodel") {
            bail!("用量地区选项无效");
        }
        if !valid_accent(&value.accent_color) {
            bail!("强调色选项无效");
        }
        let mut seen = HashSet::new();
        value.startup.additional.retain(|h| seen.insert(*h));
        for h in Harness::ALL {
            value.harness_updates.entry(h).or_insert(true);
        }

        let mut keys = self.keys.clone();
        if !secrets["reuseApiFrom"].is_null() {
            let origin = Harness::parse(&secrets["reuseApiFrom"])?;
            let encrypted = keys
                .get(origin.id())
                .context("此连接没有可沿用的 API Key。")?
                .clone();
            keys.insert("sharedApi".into(), encrypted);
        }
        for name in Harness::ALL
            .into_iter()
            .map(Harness::id)
            .chain(["sharedApi", "zcodeUsage"])
        {
            if let Some(secret) = nonempty(&secrets[name]) {
                if secret.contains(['\r', '\n']) {
                    bail!("API Key 必须为单行。");
                }
                keys.insert(
                    name.into(),
                    crate::crypt("protect", secret).map_err(|e| anyhow!(e))?,
                );
            }
        }
        if secrets.get("zcodeUsage").is_some_and(Value::is_null) {
            keys.remove("zcodeUsage");
        }
        let native = value
            .shared_api
            .as_ref()
            .and_then(|api| api.standalone.clone());
        if let Some(mut source) = native {
            source.model_override = source
                .model_override
                .map(|model| model.trim().to_owned())
                .filter(|model| !model.is_empty());
            let previous = self
                .value
                .shared_api
                .as_ref()
                .and_then(|api| api.standalone.as_ref());
            let config = value.connection(source.source);
            if source.model.is_none()
                || previous.is_none_or(|old| {
                    old.source != source.source || old.model_override != source.model_override
                })
                || config.home != self.value.connection(source.source).home
            {
                let resolved = credentials::standalone(
                    source.source,
                    config,
                    codex_key,
                    source.model_override.as_deref(),
                )?;
                resolved.endpoint.url(false)?;
                source.model = Some(resolved.endpoint.model);
            } else if let Some(previous) = previous {
                source.model = previous.model.clone();
            }
            value.shared_api.as_mut().unwrap().standalone = Some(source);
        }
        if let Some(endpoint) = value
            .shared_api
            .as_mut()
            .and_then(|shared| shared.application.as_mut())
        {
            endpoint.base_url = endpoint.base_url.trim().into();
            endpoint.model = endpoint.model.trim().into();
            if endpoint.model.is_empty() {
                bail!("请填写共享 API 的地址、协议和默认模型。");
            }
            endpoint.url(false)?;
            if !keys.contains_key("sharedApi") {
                bail!("请先在「共享 API」中保存应用内连接。");
            }
        }
        let legacy_edit = nonempty(&secrets["sharedApi"]).is_some()
            || secrets["reuseApiFrom"].is_string()
            || Harness::ALL
                .into_iter()
                .any(|engine| nonempty(&secrets[engine.id()]).is_some())
            || data
                .get("sharedApi")
                .is_some_and(|saved| *saved != json!(self.value.shared_api));
        if self.needs_provider_upgrade() || legacy_edit {
            migrate_providers(&mut value, &mut keys, codex_key, legacy_edit)?;
        }
        if let Some(import) = import {
            import_provider(&mut value, &mut keys, import)?;
        }
        if let Some(providers) = &mut value.api_providers {
            let mut ids = HashSet::new();
            for provider in providers.iter_mut() {
                provider.validate()?;
                if !ids.insert(provider.id.clone()) {
                    bail!("供应商标识重复。");
                }
                let slot = provider_slot(&provider.id);
                if let Some(key) = nonempty(&secrets["providerKeys"][&provider.id]) {
                    keys.insert(slot.clone(), encrypt_api_key(key)?);
                } else if self.value.provider(&provider.id).is_some_and(|old| {
                    old.endpoint.url(false).ok().map(|url| url.origin())
                        != provider.endpoint.url(false).ok().map(|url| url.origin())
                }) {
                    bail!("更改供应商域名时，请重新填写 API Key。");
                }
                if !keys.contains_key(&slot) {
                    bail!("请为 {} 保存 API Key。", provider.name);
                }
            }
            keys.retain(|slot, _| {
                slot.strip_prefix("provider:")
                    .is_none_or(|id| ids.contains(id))
            });
            for harness in Harness::ALL {
                let config = value.connection_mut(harness);
                if config
                    .api_provider_id
                    .as_ref()
                    .is_some_and(|id| !ids.contains(id))
                {
                    config.api_provider_id = None;
                    config.auth_mode = AuthMode::Login;
                }
            }
        }
        let mut disk = value.clone();
        for engine in [Harness::Deepseek, Harness::Zcode] {
            let config = disk.connection_mut(engine);
            if config.executable == self.node() {
                config.executable = PathBuf::from("@bundled/node");
            }
            if let Some(first) = config.args.first_mut() {
                if Path::new(first) == self.bundled_entry(engine) {
                    *first = format!("@bundled/{}", engine.id());
                }
            }
        }
        let credentials_file = self.root.join("credentials.v2.json");
        if keys != self.keys {
            native::write_json(&credentials_file, &keys)?;
        }
        if let Err(error) = native::write_json(&self.root.join("settings.json"), &disk) {
            if keys != self.keys {
                native::write_json(&credentials_file, &self.keys)?;
            }
            return Err(error.into());
        }
        self.keys = keys;
        self.value = value;
        self.expand();
        Ok(self.view())
    }

    pub fn connections_changed(&self, settings: &Value, keys: &Value) -> bool {
        let current = json!(self.value);
        [
            "deepseek",
            "zcode",
            "agents",
            "sharedApi",
            "apiProviders",
            "defaultWorkspace",
        ]
        .iter()
        .any(|field| {
            settings
                .get(field)
                .is_some_and(|value| value != &current[field])
        }) || secrets_have_provider_keys(keys)
            || Harness::ALL
                .into_iter()
                .map(Harness::id)
                .chain(["sharedApi", "reuseApiFrom"])
                .any(|key| nonempty(&keys[key]).is_some())
    }
}

fn secrets_have_provider_keys(keys: &Value) -> bool {
    keys["providerKeys"]
        .as_object()
        .is_some_and(|keys| !keys.is_empty())
}

fn provider_slot(id: &str) -> String {
    format!("provider:{id}")
}

fn encrypt_api_key(secret: &str) -> Result<String> {
    if secret.contains(['\r', '\n']) {
        bail!("API Key 必须为单行。");
    }
    crate::crypt("protect", secret.trim()).map_err(|error| anyhow!(error))
}

impl ApiProvider {
    fn validate(&mut self) -> Result<()> {
        if self.id.is_empty()
            || self.id.len() > 80
            || !self
                .id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            bail!("无效的供应商标识。");
        }
        self.name = self.name.trim().to_owned();
        self.endpoint.base_url = self.endpoint.base_url.trim().to_owned();
        self.endpoint.model = self.endpoint.model.trim().to_owned();
        if self.name.is_empty() || self.endpoint.model.is_empty() {
            bail!("请填写供应商名称和默认模型。");
        }
        self.endpoint.url(false)?;
        let mut seen = HashSet::new();
        self.models.insert(0, self.endpoint.model.clone());
        self.models = self
            .models
            .iter()
            .map(|model| model.trim())
            .filter(|model| !model.is_empty() && seen.insert(*model))
            .map(str::to_owned)
            .collect();
        Ok(())
    }

    fn for_endpoint(id: String, endpoint: Endpoint) -> Result<Self> {
        let url = endpoint.url(false)?;
        let mut nearest = None;
        let preset = entrotect_core::api_presets().iter().find(|entry| {
            let protocol = Protocol::from_config(&json!(entry.protocol), Protocol::ChatCompletions);
            let target = Endpoint {
                base_url: entry.base_url.clone(),
                model: String::new(),
                protocol,
            };
            let Ok(candidate) = target.url(false) else {
                return false;
            };
            if nearest.is_none() && candidate.origin() == url.origin() {
                nearest = Some(*entry);
            }
            candidate == url && protocol == endpoint.protocol
        });
        let (preset, name, models) = if let Some(entry) = preset {
            (entry.id.clone(), entry.name.clone(), entry.models.clone())
        } else if let Some(entry) = nearest {
            (entry.id.clone(), entry.name.clone(), Vec::new())
        } else {
            let host = url.host_str().unwrap_or("API");
            let label = url
                .port()
                .map_or_else(|| host.into(), |port| format!("{host}:{port}"));
            (String::new(), label, Vec::new())
        };
        let mut provider = Self {
            id,
            name,
            preset,
            endpoint,
            models,
        };
        provider.validate()?;
        Ok(provider)
    }
}

fn import_provider(
    settings: &mut Settings,
    keys: &mut HashMap<String, String>,
    connection: Credentials,
) -> Result<()> {
    let providers = settings.api_providers.get_or_insert_with(Vec::new);
    let mut incoming =
        ApiProvider::for_endpoint(uuid::Uuid::new_v4().to_string(), connection.endpoint)?;
    let endpoint = incoming.endpoint.url(false)?;
    let matching = providers.iter_mut().find(|provider| {
        provider.endpoint.url(false).ok().as_ref() == Some(&endpoint)
            && keys
                .get(&provider_slot(&provider.id))
                .is_some_and(|encrypted| {
                    crate::crypt("unprotect", encrypted).is_ok_and(|key| key == connection.key)
                })
    });
    if let Some(provider) = matching {
        provider.models.extend(incoming.models);
        return provider.validate();
    }
    let label = incoming.name.clone();
    let mut suffix = 2;
    while providers
        .iter()
        .any(|provider| provider.name == incoming.name)
    {
        incoming.name = format!("{label} · {suffix}");
        suffix += 1;
    }
    keys.insert(
        provider_slot(&incoming.id),
        encrypt_api_key(&connection.key)?,
    );
    providers.push(incoming);
    Ok(())
}

fn migrate_providers(
    settings: &mut Settings,
    keys: &mut HashMap<String, String>,
    codex_key: Option<&str>,
    legacy_edit: bool,
) -> Result<()> {
    let mut providers = settings.api_providers.take().unwrap_or_default();
    let application = settings
        .shared_api
        .as_ref()
        .and_then(|api| api.application.clone());
    let standalone = settings
        .shared_api
        .as_ref()
        .and_then(|api| api.standalone.as_ref())
        .and_then(|s| {
            credentials::standalone(
                s.source,
                settings.connection(s.source),
                codex_key,
                s.model_override.as_deref(),
            )
            .ok()
        });
    let app_key = keys.get("sharedApi").cloned();
    let legacy_keys: HashMap<_, _> = Harness::ALL
        .into_iter()
        .filter_map(|engine| Some((engine, keys.get(engine.id())?.clone())))
        .collect();
    let mut add = |id: &str, endpoint: Endpoint, encrypted: String| {
        if let Ok(mut provider) = ApiProvider::for_endpoint(id.to_owned(), endpoint) {
            if let Some(existing) = providers.iter_mut().find(|provider| provider.id == id) {
                if legacy_edit {
                    provider.models.extend(existing.models.iter().cloned());
                    provider.validate()?;
                    *existing = provider;
                }
            } else {
                providers.push(provider);
            }
            keys.insert(provider_slot(id), encrypted);
            Ok::<_, anyhow::Error>(Some(id.to_owned()))
        } else {
            Ok(None)
        }
    };
    let app = if let Some((endpoint, key)) = application.zip(app_key) {
        add("legacy-shared", endpoint, key)?
    } else {
        None
    };
    let imported = if let Some(connection) = standalone {
        add(
            "legacy-standalone",
            connection.endpoint,
            encrypt_api_key(&connection.key)?,
        )?
    } else {
        None
    };
    for engine in Harness::ALL {
        let current = settings.connection(engine);
        let previous_id = current.api_provider_id.clone();
        let mode = current.auth_mode;
        if let Some(key) = legacy_keys.get(&engine) {
            // Keep legacy CLI provider IDs and native sessions usable in old chats.
            // Selecting a provider model explicitly uses the new shared API route.
            add(
                &format!("legacy-{}", engine.id()),
                Endpoint {
                    base_url: current.base_url.clone(),
                    model: if current.model.is_empty() && engine == Harness::Zcode {
                        "glm-5.3".into()
                    } else {
                        current.model.clone()
                    },
                    protocol: Protocol::harness(engine),
                },
                key.clone(),
            )?;
        }
        let selected = match mode {
            AuthMode::NativeApi => imported.clone(),
            AuthMode::Api => app.clone(),
            _ => None,
        };
        if let Some(id) = selected.filter(|_| previous_id.is_none() || legacy_edit) {
            let config = settings.connection_mut(engine);
            config.api_provider_id = Some(id);
            config.auth_mode = AuthMode::Api;
        }
    }
    settings.api_providers = Some(providers);
    Ok(())
}

fn valid_accent(value: &str) -> bool {
    matches!(
        value,
        "pink" | "blue" | "violet" | "teal" | "amber" | "graphite"
    )
}

fn bundled_args(engine: Harness, runtime: &Path) -> Vec<String> {
    let file = entry(engine, &runtime.join(engine.runtime_slot()));
    let [mode, option] = if engine == Harness::Deepseek {
        ["--profile", "sdk"]
    } else {
        ["agent-server", "--stdio"]
    };
    vec![file_path(&file).into(), mode.into(), option.into()]
}

fn agent_default(harness: Harness, auth_mode: AuthMode) -> Launch {
    let local = home();
    let home = match harness {
        Harness::Codex => from_env("CODEX_HOME", local.join(".codex")),
        Harness::Kimi => from_env("KIMI_CODE_HOME", local.join(".kimi-code")),
        _ => from_env("XDG_DATA_HOME", local.join(".local/share")).join("opencode"),
    };
    let args = if harness == Harness::Codex {
        vec!["app-server", "--listen", "stdio://"]
    } else {
        vec!["acp"]
    };
    Launch {
        executable: PathBuf::from(format!("{}.exe", harness.id())),
        args: args.into_iter().map(str::to_owned).collect(),
        home,
        provider: String::new(),
        model: String::new(),
        reasoning: None,
        auth_mode,
        api_provider_id: None,
        base_url: (if harness == Harness::Kimi {
            "https://api.moonshot.ai/v1"
        } else {
            "https://api.openai.com/v1"
        })
        .into(),
        isolated_native: None,
    }
}

pub fn model_reasoning(harness: Harness, model: &str) -> Value {
    let id = native_model(model).unwrap_or(model).to_ascii_lowercase();
    let zcode = "https://github.com/zai-org/ZCode/blob/main/config/provider/zcode-builtin.json";
    let (levels, url): (&[&str], &str) = if harness.agent() {
        (&[], "")
    } else {
        match id.as_str() {
            "deepseek-flash"
            | "deepseek-v4.1-flash"
            | "deepseek-v4-flash"
            | "deepseek-v4-flash-0731"
            | "deepseek-v4-pro"
            | "deepseek-v4-pro-0813" => (
                &["off", "low", "high", "max"],
                "https://api-docs.deepseek.com/guides/thinking_mode/",
            ),
            "glm-5.3" | "glm-5.3-flash" | "glm-5.3-flashx" => (&["low", "high", "max"], zcode),
            "glm-5.2" => (&["off", "high", "max"], zcode),
            "glm-5" | "glm-5.1" | "glm-5.1-highspeed" | "glm-5-turbo" | "glm-4.7"
            | "glm-4.7-flash" | "glm-4.7-flashx"
                if harness == Harness::Zcode =>
            {
                (&["off", "enabled"], zcode)
            }
            _ => (&[], ""),
        }
    };
    let options = levels.iter().map(|id| json!({"id":id,"label":id,"nativeValue":if *id == "off" && harness == Harness::Zcode { "disabled" } else { id }})).collect::<Vec<_>>();
    let mut output = json!({"harness":harness,"modelId":model,"levels":options});
    if !levels.is_empty() {
        output["defaultLevel"] = json!(if levels.contains(&"high") {
            "high"
        } else {
            "enabled"
        });
        output["sourceUrl"] = json!(url);
        output["verifiedAt"] = json!("2026-11-07");
    }
    output
}
