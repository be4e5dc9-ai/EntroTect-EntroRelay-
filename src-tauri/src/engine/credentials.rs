use super::{
    common::*,
    settings::{model_reasoning, Launch},
};
use anyhow::{anyhow, bail, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use entrotect_core::{native, project_key};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashMap},
    env, fs,
    path::{Path, PathBuf},
};

#[derive(Debug)]
struct ZCodeProvider {
    id: String,
    models: Vec<String>,
    mode: AuthMode,
    family: Option<String>,
    key: String,
    api: Value,
}

pub struct ZCodeProfile {
    pub document: Value,
    pub selection: Value,
    api: Value,
    key: String,
}

fn provider_rules(document: &Value) -> &[Value] {
    rows(&document["config"]["providerConfigRules"]["providerRules"])
}

fn provider_id(id: &str) -> String {
    let Some(id) = id.strip_prefix("builtin:") else {
        return id.to_owned();
    };
    for family in ["zai", "bigmodel"] {
        if id == family {
            return format!("{family}-api");
        }
        if id == format!("{family}-coding-plan") {
            return format!("account:{family}-individual-coding-plan");
        }
        if id == format!("{family}-start-plan") {
            return format!("account:{family}-start-plan");
        }
    }
    format!("builtin:{id}")
}

pub fn zcode_profile(config: &Launch, mode: AuthMode, model: Option<&str>) -> Result<ZCodeProfile> {
    let profile = config.home.join(".zcode/v2");
    let personal = native_json(
        &profile.join("provider_config.json"),
        "无法读取 ZCode 原生供应商配置。",
    )?;
    let credentials = native_json(
        &profile.join("credentials.json"),
        "无法读取 ZCode 原生凭据。",
    )?;
    let builtin = env::var_os("ZCODE_BUILTIN_PROVIDER_CONFIG_FILE")
        .map(PathBuf::from)
        .or_else(|| {
            config
                .args
                .first()
                .map(Path::new)
                .filter(|p| p.is_absolute())
                .and_then(Path::parent)
                .map(|p| p.join("provider/zcode-builtin.json"))
        })
        .map(|p| native_json(&p, "无法读取 ZCode 内置供应商配置。"))
        .transpose()?
        .unwrap_or_default();
    let builtin: HashMap<_, _> = provider_rules(&builtin)
        .iter()
        .filter_map(|row| Some((nonempty(&row["providerId"])?, &row["config"])))
        .collect();
    let default = &personal["config"]["defaultModelSelection"];
    let default_id = provider_id(text(&default["providerId"]));
    let mut providers = Vec::new();
    let personal_rules = provider_rules(&personal);
    for row in personal_rules {
        let rule = &row["config"];
        let access = &rule["access"];
        let (Some(id), Some(key)) = (nonempty(&row["providerId"]), nonempty(&access["apiKey"]))
        else {
            continue;
        };
        if !matches!(
            text(&access["type"]),
            "api-key" | "zhipu-coding-plan-api-key"
        ) {
            continue;
        }
        let fallback = builtin.get(id).copied().unwrap_or(&Value::Null);
        let mut api = object(&fallback["api"]);
        api.extend(object(&rule["api"]));
        let models = [
            &rule["personalModelIds"],
            &rule["builtinModelIds"],
            &fallback["builtinModelIds"],
        ]
        .into_iter()
        .flat_map(rows)
        .filter_map(nonempty)
        .map(str::to_owned)
        .collect();
        providers.push(ZCodeProvider {
            id: id.into(),
            models,
            mode: AuthMode::NativeApi,
            family: None,
            key: key.into(),
            api: Value::Object(api),
        });
    }
    for (&id, rule) in &builtin {
        let access = &rule["access"];
        if access["type"] != "zhipu-account" {
            continue;
        }
        let (Some(family), Some(identity)) = (
            nonempty(&access["accountType"]),
            nonempty(&credentials[format!("account-provider:{id}:identity")]),
        ) else {
            continue;
        };
        let manual = credentials[format!("account-provider:{id}:auth-source")] == "manual";
        let encoded: String = identity
            .bytes()
            .map(|byte| {
                if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
                    (byte as char).to_string()
                } else {
                    format!("%{byte:02X}")
                }
            })
            .collect();
        let entry = if manual {
            format!("account-provider:coding-plan:{id}:account:{encoded}:api-key")
        } else {
            format!("oauth:{family}:access_token")
        };
        if let Some(key) = nonempty(&credentials[entry]) {
            providers.push(ZCodeProvider {
                id: id.into(),
                family: Some(family.into()),
                key: key.into(),
                mode: if manual {
                    AuthMode::NativeApi
                } else {
                    AuthMode::Login
                },
                api: rule["api"].clone(),
                models: rows(&rule["builtinModelIds"])
                    .iter()
                    .filter_map(nonempty)
                    .map(str::to_owned)
                    .collect(),
            });
        }
    }
    let matching: Vec<_> = providers
        .iter()
        .filter(|provider| provider.mode == mode)
        .collect();
    if matching.is_empty() {
        bail!(
            "{}",
            if mode == AuthMode::Login {
                "请先在独立 ZCode 中登录套餐账号。"
            } else {
                "请先在独立 ZCode 中保存 API Key 并配置模型。"
            }
        );
    }
    let accepts = |provider: &ZCodeProvider, model: &str| {
        provider
            .models
            .iter()
            .any(|id| id.eq_ignore_ascii_case(model))
    };
    let by_model: Vec<_> = matching
        .iter()
        .copied()
        .filter(|p| model.is_some_and(|m| accepts(p, m)))
        .collect();
    let active: Vec<_> = matching
        .iter()
        .copied()
        .filter(|p| {
            mode == AuthMode::Login
                && p.family.as_deref() == nonempty(&credentials["oauth:active_provider"])
        })
        .collect();
    let provider = matching
        .iter()
        .copied()
        .find(|p| {
            p.id == default_id && (p.models.is_empty() || model.is_none_or(|m| accepts(p, m)))
        })
        .or_else(|| unique(&by_model))
        .or_else(|| unique(&active))
        .or_else(|| unique(&matching))
        .context("独立 ZCode 有多个可用连接，请在独立端为此凭据来源设定默认模型。")?;
    let native_default = (provider.id == default_id)
        .then(|| nonempty(&default["modelId"]))
        .flatten();
    if let Some(model) = model {
        if !provider.models.is_empty()
            && !accepts(provider, model)
            && !native_default.is_some_and(|m| m.eq_ignore_ascii_case(model))
        {
            bail!("所选 ZCode 模型不属于当前凭据来源。");
        }
    }
    let model = model
        .map(|m| {
            provider
                .models
                .iter()
                .find(|id| id.eq_ignore_ascii_case(m))
                .map(String::as_str)
                .unwrap_or(m)
        })
        .or(native_default)
        .or_else(|| provider.models.first().map(String::as_str))
        .context("请在独立 ZCode 中为当前凭据来源选择模型。")?;
    let model_efforts = model_reasoning(Harness::Zcode, model);
    let effort = (provider.id == default_id)
        .then(|| nonempty(&default["options"]["reasoningLevel"]))
        .flatten()
        .or_else(|| {
            let preference = config
                .reasoning
                .as_deref()
                .or_else(|| nonempty(&model_efforts["defaultLevel"]));
            rows(&model_efforts["levels"]).iter().find_map(|row| {
                let value = nonempty(&row["nativeValue"]);
                (preference.is_some()
                    && (preference == value || preference == nonempty(&row["id"])))
                .then_some(value)
                .flatten()
            })
        });
    let mut selection = json!({ "providerId":provider.id, "modelId":model });
    if let Some(effort) = effort {
        selection["options"] = json!({"reasoningLevel":effort});
    }
    let rules: Vec<_> = personal_rules
        .iter()
        .filter(|rule| rule["providerId"] == provider.id)
        .cloned()
        .collect();
    let mut model_rules = personal["config"]["modelConfigRules"].clone();
    if model_rules.is_null() {
        model_rules = json!({"providerModelRules":[],"manualProviderModelRules":[]});
    }
    Ok(ZCodeProfile {
        selection: selection.clone(),
        api: provider.api.clone(),
        key: provider.key.clone(),
        document: json!({ "schemaVersion":1, "config":{
            "providerOrder":[provider.id], "providerConfigRules":{"providerRules":rules},
            "modelConfigRules":model_rules, "defaultModelSelection":selection
        }}),
    })
}

fn unique<'a, T>(rows: &[&'a T]) -> Option<&'a T> {
    (rows.len() == 1).then(|| rows[0])
}

fn either<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| nonempty(&value[key]))
}

fn kimi_credential(value: &Value) -> Result<Option<AuthMode>> {
    let key = either(value, &["api_key", "apiKey", "api_key_env", "apiKeyEnv"])
        .or_else(|| nonempty(&value["env"]["KIMI_API_KEY"]));
    let oauth = nonempty(&value["oauth"]["key"]);
    match (key, oauth) {
        (Some(_), Some(_)) => bail!("Kimi Code 原生配置为同一个模型同时设置了账号和 API Key。"),
        (Some(_), None) => Ok(Some(AuthMode::NativeApi)),
        (None, Some(_)) => Ok(Some(AuthMode::Login)),
        _ => Ok(None),
    }
}

pub fn kimi_config(home: &Path, mode: AuthMode) -> Result<Value> {
    let mut config = native_toml(&home.join("config.toml"), "无法读取 Kimi Code 原生配置。")?;
    let providers = object(&config["providers"]);
    let models = object(&config["models"]);
    let preferred = either(&config, &["default_model", "defaultModel"]);
    let default = either(&config, &["default_provider", "defaultProvider"]);
    let mut matching = Vec::new();
    for (id, model) in &models {
        let Some(provider) = nonempty(&model["provider"]).or(default) else {
            continue;
        };
        if let Some(options) = providers.get(provider) {
            if kimi_credential(model)?.or(kimi_credential(options)?) == Some(mode) {
                matching.push((id.clone(), provider.to_owned()));
            }
        }
    }
    let (model, provider) = matching
        .iter()
        .find(|(id, _)| Some(id.as_str()) == preferred)
        .or_else(|| matching.first())
        .with_context(|| {
            if mode == AuthMode::Login {
                "请先登录 Kimi Code 套餐账号。"
            } else {
                "请先在独立 Kimi Code 中保存 API Key 并配置模型。"
            }
        })?;
    config["default_model"] = json!(model);
    config["default_provider"] = json!(provider);
    config["providers"] = Value::Object(
        providers
            .into_iter()
            .filter(|(id, _)| matching.iter().any(|(_, provider)| provider == id))
            .collect(),
    );
    config["models"] = Value::Object(
        matching
            .into_iter()
            .map(|(id, _)| (id.clone(), models[&id].clone()))
            .collect(),
    );
    if let Some(row) = config.as_object_mut() {
        row.remove("defaultModel");
        row.remove("defaultProvider");
    }
    Ok(config)
}

fn open_code_mode(record: &Value, provider: &Value) -> Option<AuthMode> {
    let has_key = nonempty(&provider["options"]["apiKey"]).is_some();
    let oauth = (record["type"] == "oauth" && nonempty(&record["access"]).is_some())
        || (record["type"] == "wellknown" && nonempty(&record["token"]).is_some());
    if oauth {
        return (!has_key).then_some(AuthMode::Login);
    }
    (has_key || (record["type"] == "api" && nonempty(&record["key"]).is_some()))
        .then_some(AuthMode::NativeApi)
}

fn open_code_files(cwd: Option<&Path>) -> Result<(Map<String, Value>, Option<String>)> {
    let home = from_env("XDG_CONFIG_HOME", home().join(".config")).join("opencode");
    let mut files = ["config.json", "opencode.json", "opencode.jsonc"]
        .map(|file| home.join(file))
        .to_vec();
    files.extend(env::var_os("OPENCODE_CONFIG").map(PathBuf::from));
    if let Some(cwd) = cwd {
        files.extend(["opencode.json", "opencode.jsonc"].map(|file| cwd.join(file)));
    }
    let mut providers = Map::new();
    let mut model = None;
    for file in files {
        let config = native_json(&file, "无法读取 OpenCode 原生配置。")?;
        for (id, rule) in object(&config["provider"]) {
            if let Some(previous) = providers.get_mut(&id) {
                merge(previous, rule);
            } else {
                providers.insert(id, rule);
            }
        }
        if let Some(id) = nonempty(&config["model"]) {
            model = Some(id.to_owned());
        }
    }
    Ok((providers, model))
}

fn merge(target: &mut Value, added: Value) {
    match (target, added) {
        (Value::Object(target), Value::Object(added)) => {
            for (key, value) in added {
                merge(target.entry(key).or_insert(Value::Null), value);
            }
        }
        (target, value) => *target = value,
    }
}

fn open_code_eligible(data: &Value, providers: &Map<String, Value>, mode: AuthMode) -> Vec<String> {
    let names: BTreeSet<_> = data
        .as_object()
        .into_iter()
        .flat_map(|data| data.keys())
        .chain(providers.keys())
        .collect();
    names
        .into_iter()
        .filter(|id| {
            open_code_mode(&data[*id], providers.get(*id).unwrap_or(&Value::Null)) == Some(mode)
        })
        .cloned()
        .collect()
}

pub fn open_code_profile(home: &Path, cwd: &Path, mode: AuthMode) -> Result<Value> {
    let auth = native_json(&home.join("auth.json"), "无法读取 OpenCode 原生凭据。")?;
    let (providers, model) = open_code_files(Some(cwd))?;
    let allowed = open_code_eligible(&auth, &providers, mode);
    if allowed.is_empty() {
        bail!(
            "{}",
            if mode == AuthMode::Login {
                "请先在独立 OpenCode 中登录供应商账号。"
            } else {
                "请先在独立 OpenCode 中保存 API Key。"
            }
        );
    }
    let selected = model.filter(|name| {
        name.split('/')
            .next()
            .is_some_and(|id| allowed.iter().any(|item| item == id))
    });
    let providers: Map<String, Value> = allowed.iter().map(|id| (id.clone(), json!({}))).collect();
    Ok(
        json!({"enabled_providers":allowed,"provider":providers,"model":selected.unwrap_or_default()}),
    )
}

pub fn codex_account(home: &Path) -> Result<Option<Value>> {
    let auth: Value = native::read_json(&home.join("auth.json"))
        .context("无法读取 Codex 原生登录凭据，请检查独立端登录状态")?;
    if matches!(
        text(&auth["auth_mode"]),
        "" | "chatgpt" | "chatgptAuthTokens"
    ) {
        if let Some(token) = nonempty(&auth["tokens"]["access_token"]) {
            return Ok(Some(codex_access(
                token,
                nonempty(&auth["tokens"]["account_id"]),
            )?));
        }
    }
    Ok(nonempty(&auth["OPENAI_API_KEY"]).map(|key| json!({"type":"apiKey","apiKey":key})))
}

pub fn codex_access(token: &str, id: Option<&str>) -> Result<Value> {
    let claims: Value = token
        .split('.')
        .nth(1)
        .and_then(|part| URL_SAFE_NO_PAD.decode(part.trim_end_matches('=')).ok())
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default();
    let claims = &claims["https://api.openai.com/auth"];
    let id = id
        .or_else(|| nonempty(&claims["chatgpt_account_id"]))
        .context("无法从 Codex 登录中识别工作区账号")?;
    let mut account = json!({"type":"chatgptAuthTokens","accessToken":token,"chatgptAccountId":id});
    if let Some(plan) = nonempty(&claims["chatgpt_plan_type"]) {
        account["chatgptPlanType"] = json!(plan);
    }
    Ok(account)
}

pub fn codex_uses_keychain(home: &Path) -> Result<bool> {
    let config = native_toml(&home.join("config.toml"), "无法读取 Codex 原生 API 配置。")?;
    Ok(matches!(
        text(&config["cli_auth_credentials_store"]),
        "keyring" | "auto"
    ))
}

pub fn account_location(root: &Path, harness: Harness, source: &Path) -> PathBuf {
    let id = format!(
        "{:x}",
        Sha256::digest(project_key(file_path(source)).as_bytes())
    );
    root.join("agents")
        .join(format!("{}-shared", harness.id()))
        .join(&id[..32])
}

pub fn prepare_account(
    harness: Harness,
    home: &Path,
    runtime: &Path,
    mode: AuthMode,
) -> Result<()> {
    fs::create_dir_all(runtime)?;
    let path = runtime.join("config.toml");
    let document = if harness == Harness::Kimi && mode.explicit_native() {
        Some(toml::to_string(&kimi_config(home, mode)?)?)
    } else {
        optional_file(&home.join("config.toml"))?
    };
    if let Some(mut document) = document {
        // MCP is applied separately after account preparation. Never duplicate
        // independent MCP tokens into the account or probe configuration.
        if harness == Harness::Codex && document.contains("mcp_servers") {
            let mut table = toml::from_str::<toml::Table>(&document)
                .map_err(|_| anyhow!("无法读取 Codex 配置"))?;
            if table.remove("mcp_servers").is_some() {
                document = toml::to_string(&table)?;
            }
        }
        if optional_file(&path)?.as_deref() != Some(document.as_str()) {
            native::write_text(&path, &document)?;
        }
    } else if path.is_file() {
        fs::remove_file(path)?;
    }
    if harness == Harness::Kimi && home.join("credentials").is_dir() {
        let target = fs::canonicalize(home.join("credentials"))?;
        let mounted = runtime.join("credentials");
        if fs::symlink_metadata(&mounted).is_ok() {
            if !junction::exists(&mounted)? || fs::canonicalize(&mounted)? != target {
                bail!("Kimi Code 运行目录的账号绑定不匹配");
            }
        } else {
            junction::create(&target, &mounted)?;
        }
    }
    Ok(())
}

fn yaml(path: &Path) -> Result<Value> {
    match optional_file(path)? {
        Some(body) => {
            serde_yaml_ng::from_str(&body).map_err(|_| anyhow!("无法读取 DeepSeek 原生 API 配置。"))
        }
        None => Ok(Value::Null),
    }
}

// DSH v1 stores API references in refs and login grants in records. Leave
// future formats and unreadable files to the SDK, including its diagnostics.
pub(super) fn deepseek_may_have_login(home: &Path) -> bool {
    match yaml(&home.join(".credentials.yaml")) {
        Ok(value) if value.is_null() => false,
        Ok(value) if value["version"] == 1 => {
            let records = &value["records"];
            !records.is_null() && !records.as_object().is_some_and(Map::is_empty)
        }
        _ => true,
    }
}

#[test]
fn deepseek_balance_skips_empty_and_api_only_homes() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let path = home.join(".credentials.yaml");
    assert!(!deepseek_may_have_login(home));
    for body in ["version: 1\nrefs: {DEEPSEEK_API_KEY: example}", "version: 1\nrecords: {}"] {
        fs::write(&path, body).unwrap();
        assert!(!deepseek_may_have_login(home));
    }
    for body in ["version: 1\nrecords: {account: {}}", "version: 2", "records: ["] {
        fs::write(&path, body).unwrap();
        assert!(deepseek_may_have_login(home));
    }
}

fn deepseek_api(config: &Launch) -> Result<(String, String, String)> {
    let home = &config.home;
    let mut provider = object(&yaml(&home.join("settings.yaml.imported"))?["llm-deepseek"]);
    provider.extend(object(&yaml(&home.join("settings.yaml"))?["llm-deepseek"]));
    let layers = ["sdk", "tui", "web", "desktop"]
        .map(|p| home.join("profiles").join(p).join("cordis.patch.yml"));
    for layer in layers.into_iter().chain([home.join("cordis.patch.yml")]) {
        let layer = yaml(&layer)?;
        for entry in rows(&layer)
            .iter()
            .filter(|entry| entry["id"] == "llm-deepseek")
        {
            provider.extend(object(&entry["config"]));
        }
    }
    let provider = Value::Object(provider);
    let reference = nonempty(&provider["apiKeyEnv"]).unwrap_or("DEEPSEEK_API_KEY");
    let credentials = yaml(&home.join(".credentials.yaml"))?;
    let key = text(&credentials["refs"][reference]).to_owned();
    let address = nonempty(&provider["baseURL"]).unwrap_or("https://api.deepseek.com/anthropic");
    let model = nonempty(&provider["models"][0]["id"]).unwrap_or_else(|| {
        if config.model.is_empty() {
            "deepseek-flash"
        } else {
            &config.model
        }
    });
    Ok((key, address.into(), model.into()))
}

fn kimi_api(config: &Launch) -> Result<Credentials> {
    let projected = kimi_config(&config.home, AuthMode::NativeApi)?;
    let model = &projected["models"][text(&projected["default_model"])];
    let provider = &projected["providers"]
        [nonempty(&model["provider"]).unwrap_or(text(&projected["default_provider"]))];
    let mut options = object(provider);
    options.extend(object(model));
    let options = Value::Object(options);
    let key = either(&options, &["api_key", "apiKey"])
        .or_else(|| nonempty(&options["env"]["KIMI_API_KEY"]))
        .map(str::to_owned)
        .or_else(|| {
            either(&options, &["api_key_env", "apiKeyEnv"]).and_then(|key| env::var(key).ok())
        })
        .unwrap_or_default();
    Ok(Credentials {
        key,
        endpoint: Endpoint {
            base_url: either(&options, &["base_url", "baseURL"])
                .unwrap_or_default()
                .into(),
            model: text(&model["model"]).into(),
            protocol: Protocol::from_config(&provider["type"], Protocol::ChatCompletions),
        },
    })
}

fn open_code_api(config: &Launch) -> Result<Credentials> {
    let auth = native_json(
        &config.home.join("auth.json"),
        "无法读取 OpenCode 原生凭据。",
    )?;
    let (providers, model) = open_code_files(None)?;
    let eligible = open_code_eligible(&auth, &providers, AuthMode::NativeApi);
    let selected = model.as_deref().and_then(|name| name.split_once('/'));
    let id = selected
        .map(|(id, _)| id)
        .filter(|id| eligible.iter().any(|name| name == id))
        .or_else(|| (eligible.len() == 1).then(|| eligible[0].as_str()))
        .context("请在独立 OpenCode 中为 API Key 选择默认模型。")?;
    let provider = providers.get(id).unwrap_or(&Value::Null);
    let key = nonempty(&provider["options"]["apiKey"])
        .and_then(|key| {
            if let Some(name) = key.strip_prefix("{env:").and_then(|s| s.strip_suffix('}')) {
                env::var(name).ok()
            } else if key.starts_with('{') || key.starts_with("${") {
                None
            } else {
                Some(key.to_owned())
            }
        })
        .or_else(|| {
            if auth[id]["type"] == "api" {
                nonempty(&auth[id]["key"]).map(str::to_owned)
            } else {
                None
            }
        })
        .unwrap_or_default();
    let model = selected
        .filter(|(name, _)| *name == id)
        .map(|(_, model)| model)
        .or_else(|| {
            provider["models"]
                .as_object()
                .and_then(|models| models.keys().next().map(String::as_str))
        })
        .unwrap_or_default();
    let catalog = from_env("XDG_CACHE_HOME", home().join(".cache")).join("opencode/models.json");
    let catalog = native_json(&catalog, "无法读取 OpenCode 模型目录。").unwrap_or_default();
    let model_api = &provider["models"][model]["provider"];
    let listed = &catalog[id];
    let (url, wire) = match id {
        "openai" => ("https://api.openai.com/v1", "@ai-sdk/openai"),
        "anthropic" => ("https://api.anthropic.com/v1", "@ai-sdk/anthropic"),
        "opencode" => ("https://opencode.ai/zen/v1", "@ai-sdk/openai-compatible"),
        "deepseek" => ("https://api.deepseek.com/v1", "@ai-sdk/openai-compatible"),
        _ => ("", ""),
    };
    let address = [
        &provider["options"]["baseURL"],
        &model_api["api"],
        &provider["api"],
        &listed["api"],
    ]
    .into_iter()
    .find_map(nonempty)
    .unwrap_or(url);
    let protocol = [&model_api["npm"], &provider["npm"], &listed["npm"]]
        .into_iter()
        .find(|value| nonempty(value).is_some())
        .cloned()
        .unwrap_or_else(|| json!(wire));
    Ok(Credentials {
        key,
        endpoint: Endpoint {
            base_url: address.into(),
            model: model.into(),
            protocol: Protocol::from_config(&protocol, Protocol::ChatCompletions),
        },
    })
}

fn codex_api(config: &Launch, keychain: Option<&str>) -> Result<Credentials> {
    let settings = native_toml(
        &config.home.join("config.toml"),
        "无法读取 Codex 原生 API 配置。",
    )?;
    let id = nonempty(&settings["model_provider"]).unwrap_or("openai");
    let provider = &settings["model_providers"][id];
    let key = nonempty(&provider["env_key"])
        .and_then(|name| env::var(name).ok())
        .filter(|key| !key.trim().is_empty());
    let key = if let Some(key) = key {
        key
    } else if codex_uses_keychain(&config.home)? {
        keychain.unwrap_or_default().into()
    } else {
        codex_account(&config.home)?
            .as_ref()
            .and_then(|account| nonempty(&account["apiKey"]))
            .unwrap_or_default()
            .into()
    };
    let address = nonempty(&provider["base_url"])
        .or_else(|| nonempty(&settings["openai_base_url"]))
        .unwrap_or(if id == "openai" {
            "https://api.openai.com/v1"
        } else {
            ""
        });
    Ok(Credentials {
        key,
        endpoint: Endpoint {
            base_url: address.into(),
            model: nonempty(&settings["model"]).unwrap_or(&config.model).into(),
            protocol: Protocol::from_config(&provider["wire_api"], Protocol::Responses),
        },
    })
}

pub fn standalone(
    harness: Harness,
    config: &Launch,
    keychain: Option<&str>,
    model: Option<&str>,
) -> Result<Credentials> {
    let mut result = match harness {
        Harness::Deepseek => {
            let (key, base_url, model) = deepseek_api(config)?;
            Credentials {
                key,
                endpoint: Endpoint {
                    base_url,
                    model,
                    protocol: Protocol::Messages,
                },
            }
        }
        Harness::Zcode => {
            let profile = zcode_profile(config, AuthMode::NativeApi, None)?;
            Credentials {
                key: profile.key,
                endpoint: Endpoint {
                    base_url: text(&profile.api["baseUrl"]).into(),
                    model: text(&profile.selection["modelId"]).into(),
                    protocol: Protocol::from_config(
                        &profile.api["type"],
                        Protocol::ChatCompletions,
                    ),
                },
            }
        }
        Harness::Kimi => kimi_api(config)?,
        Harness::Opencode => open_code_api(config)?,
        Harness::Codex => codex_api(config, keychain)?,
    };
    if let Some(model) = model {
        result.endpoint.model = model.to_owned();
    }
    result.key = result.key.trim().to_owned();
    if result.key.is_empty()
        || result.key.contains(['\r', '\n'])
        || result.key.starts_with("${")
        || result.key.starts_with("{env:")
        || result.key.starts_with("{file:")
        || result.endpoint.base_url.is_empty()
        || result.endpoint.model.is_empty()
    {
        bail!(
            "请在独立 {} 中保存可读取的 API Key、地址和默认模型。",
            harness.label()
        );
    }
    Ok(result)
}
