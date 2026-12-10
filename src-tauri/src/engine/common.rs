use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Harness {
    Deepseek,
    Zcode,
    Kimi,
    Opencode,
    Codex,
}

impl Harness {
    pub const ALL: [Self; 5] = [
        Self::Deepseek,
        Self::Zcode,
        Self::Kimi,
        Self::Opencode,
        Self::Codex,
    ];

    pub fn parse(value: &Value) -> Result<Self> {
        serde_json::from_value(value.clone()).context("不支持的 Harness")
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Deepseek => "deepseek",
            Self::Zcode => "zcode",
            Self::Kimi => "kimi",
            Self::Opencode => "opencode",
            Self::Codex => "codex",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Deepseek => "DeepSeek Harness",
            Self::Zcode => "ZCode",
            Self::Kimi => "Kimi Code",
            Self::Opencode => "OpenCode",
            Self::Codex => "Codex",
        }
    }

    pub fn runtime_slot(self) -> &'static str {
        if self == Self::Deepseek {
            "dsh"
        } else {
            self.id()
        }
    }

    pub fn agent(self) -> bool {
        matches!(self, Self::Kimi | Self::Opencode | Self::Codex)
    }

    pub fn isolated_login(self) -> bool {
        matches!(self, Self::Kimi | Self::Codex)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuthMode {
    Native,
    #[default]
    Login,
    Api,
    NativeApi,
}

impl AuthMode {
    pub fn login(self) -> bool {
        matches!(self, Self::Native | Self::Login)
    }

    pub fn explicit_native(self) -> bool {
        matches!(self, Self::Login | Self::NativeApi)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Protocol {
    ChatCompletions,
    Responses,
    Messages,
}

impl Protocol {
    pub fn harness(harness: Harness) -> Self {
        match harness {
            Harness::Deepseek => Self::Messages,
            Harness::Codex => Self::Responses,
            _ => Self::ChatCompletions,
        }
    }

    pub fn from_config(value: &Value, fallback: Self) -> Self {
        let wire = text(value).to_ascii_lowercase();
        if wire.contains("anthropic") || wire.contains("messages") {
            Self::Messages
        } else if wire.contains("responses") || wire == "@ai-sdk/openai" {
            Self::Responses
        } else if wire.contains("completions") || wire == "openai" {
            Self::ChatCompletions
        } else {
            fallback
        }
    }

    pub fn endpoint(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat/completions",
            Self::Responses => "responses",
            Self::Messages => "messages",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Endpoint {
    pub base_url: String,
    pub model: String,
    pub protocol: Protocol,
}

impl Endpoint {
    pub fn url(&self, compact: bool) -> Result<reqwest::Url> {
        let mut url = reqwest::Url::parse(self.base_url.trim())
            .context("共享 API 地址必须是有效的 HTTP(S) 地址。")?;
        if !matches!(url.scheme(), "https" | "http")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            bail!("共享 API 地址必须是有效的 HTTP(S) 地址。");
        }
        let base = url.path().trim_end_matches('/');
        let endpoint = self.protocol.endpoint();
        let full = ["/messages", "/chat/completions", "/responses"]
            .into_iter()
            .find(|suffix| base.ends_with(suffix));
        if full.is_some_and(|path| path.trim_start_matches('/') != endpoint) {
            bail!("共享 API 地址与所选协议不匹配。");
        }
        let mut path = base.to_owned();
        if full.is_none() {
            if path.is_empty() || self.protocol == Protocol::Messages && !path.ends_with("/v1") {
                path.push_str("/v1");
            }
            path.push('/');
            path.push_str(endpoint);
        }
        if compact {
            path.push_str("/compact");
        }
        url.set_path(&path);
        Ok(url)
    }
}

pub struct Credentials {
    pub endpoint: Endpoint,
    pub key: String,
}

pub fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

pub fn nonempty(value: &Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

pub fn field<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key].as_str().with_context(|| format!("缺少 {key}"))
}

pub fn rows(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub fn object(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

pub fn home() -> PathBuf {
    env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(r"C:\")))
}

pub fn from_env(name: &str, fallback: PathBuf) -> PathBuf {
    env::var_os(name)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .unwrap_or(fallback)
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub fn timestamp() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn optional_file(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn native_json(path: &Path, context: &str) -> Result<Value> {
    match optional_file(path)? {
        Some(content) => json5::from_str(content.trim_start_matches('\u{feff}'))
            .map_err(|_| anyhow::anyhow!("{context}")),
        None => Ok(Value::Null),
    }
}

pub fn native_toml(path: &Path, context: &str) -> Result<Value> {
    let content = optional_file(path)?.unwrap_or_default();
    toml::from_str(content.trim_start_matches('\u{feff}')).map_err(|_| anyhow::anyhow!("{context}"))
}

pub fn native_model(model: &str) -> Option<&str> {
    if let Some((_, id)) = entrotect_core::api_selection(model) {
        return Some(id);
    }
    if let Some((_, id)) = entrotect_core::login_selection(model) {
        return (!id.is_empty()).then_some(id);
    }
    if model.is_empty()
        || Harness::ALL
            .into_iter()
            .any(|h| model == format!("{}:default", h.id()))
    {
        return None;
    }
    Some(
        Harness::ALL
            .into_iter()
            .filter(|h| h.agent())
            .find_map(|h| model.strip_prefix(&format!("{}:model:", h.id())))
            .unwrap_or(model),
    )
}

pub fn file_path(path: &Path) -> &str {
    path.to_str().unwrap_or_default()
}

pub fn http() -> reqwest::ClientBuilder {
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder().connect_timeout(std::time::Duration::from_secs(15))
}
