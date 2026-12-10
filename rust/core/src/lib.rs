use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub type Extensions = BTreeMap<String, Value>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiPreset {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub protocol: String,
    pub models: Vec<String>,
}

pub fn api_presets() -> &'static [ApiPreset] {
    static PRESETS: std::sync::OnceLock<Vec<ApiPreset>> = std::sync::OnceLock::new();
    PRESETS.get_or_init(|| {
        serde_json::from_str(include_str!("api_presets.json")).expect("bundled API preset catalog")
    })
}

pub fn api_selection(value: &str) -> Option<(&str, &str)> {
    let (provider, model) = value.strip_prefix("api:")?.split_once(':')?;
    (!provider.is_empty() && !model.is_empty()).then_some((provider, model))
}

pub fn login_selection(value: &str) -> Option<(&str, &str)> {
    let (harness, model) = value.strip_prefix("login:")?.split_once(':')?;
    (!harness.is_empty()).then_some((harness, model))
}

pub const ZCODE_CONNECTION_REQUIRED: &str = "请为 ZCode 配置支持所选模型的连接。";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Annotation {
    pub id: String,
    pub kind: String,
    pub path: String,
    pub quote: String,
    pub comment: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<usize>,
    #[serde(flatten)]
    pub extra: Extensions,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Draft {
    pub text: String,
    pub notes: Vec<Annotation>,
    pub submission: String,
    #[serde(flatten)]
    pub extra: Extensions,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Workbench {
    #[serde(rename = "favoriteModels", skip_serializing_if = "Vec::is_empty")]
    pub favorite_models: Vec<String>,
    pub pins: Vec<String>,
    pub archived: Vec<String>,
    pub drafts: BTreeMap<String, Draft>,
    pub reviewed: BTreeMap<String, String>,
    pub view: String,
    #[serde(flatten)]
    pub extra: Extensions,
}
impl Default for Workbench {
    fn default() -> Self {
        Self {
            favorite_models: vec![],
            pins: vec![],
            archived: vec![],
            drafts: BTreeMap::new(),
            reviewed: BTreeMap::new(),
            view: "projects".into(),
            extra: Extensions::new(),
        }
    }
}

pub fn project_key(directory: &str) -> String {
    let mut key = String::new();
    for ch in directory.replace('\\', "/").to_lowercase().chars() {
        if ch != '/' || !key.ends_with('/') {
            key.push(ch);
        }
    }
    key.trim_end_matches('/').to_owned()
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Chat {
    pub id: String,
    pub workspace: String,
    pub title: String,
    #[serde(default)]
    pub updated_at: u64,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Message {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub text: String,
    #[serde(flatten)]
    pub extra: Extensions,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub kind: String,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Listing {
    pub entries: Vec<Entry>,
    pub truncated: bool,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Image {
    pub mime: String,
    pub base64: String,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Preview {
    pub path: String,
    pub parent: String,
    pub size: u64,
    pub text: String,
    pub binary: bool,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<Image>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Catalog {
    pub projects: Vec<String>,
    pub chats: Vec<Chat>,
    pub board: Workbench,
    pub language: String,
    pub theme: String,
}

#[cfg(feature = "native")]
pub mod context;
#[cfg(feature = "deepseek")]
mod deepseek;
#[cfg(feature = "native")]
pub mod native;
#[cfg(feature = "zcode")]
pub mod zcode;
