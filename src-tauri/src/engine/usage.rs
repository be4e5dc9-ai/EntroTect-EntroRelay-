mod activity;

use super::{
    common::*,
    credentials,
    rpc::{Event, Rpc, OPEN_TIMEOUT},
    runtime::Mode,
    scratch,
    store::Store,
    Engine,
};
use anyhow::{anyhow, bail, Context, Result};
use reqwest::{StatusCode, Url};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

const UNAVAILABLE: &str = "此连接的用量和余额由对应供应商提供。";
const ZAI: &str = "https://api.z.ai";
const BIGMODEL: &str = "https://bigmodel.cn";

pub struct Usage {
    network: reqwest::Client,
    local: reqwest::Client,
    cache: Mutex<HashMap<(Harness, String), (tokio::time::Instant, Value)>>,
    activity: activity::Activity,
    deepseek_login: tokio::sync::Mutex<()>,
}

impl Usage {
    pub fn new() -> Result<Self> {
        let client = || {
            http()
                .timeout(Duration::from_secs(8))
                .redirect(reqwest::redirect::Policy::none())
        };
        Ok(Self {
            network: client().build()?,
            local: client().no_proxy().build()?,
            cache: Mutex::new(HashMap::new()),
            activity: activity::Activity::default(),
            deepseek_login: tokio::sync::Mutex::new(()),
        })
    }

    pub fn invalidate(&self) {
        self.cache.lock().unwrap().clear();
    }

    pub async fn read(
        &self,
        app: &Engine,
        harness: Harness,
        selection: &str,
        refresh: bool,
    ) -> Result<Value> {
        let cache_key = (harness, selection.to_owned());
        // Focus and initial selection can request the same native balance at
        // once. Let the second reader see the first result before spawning.
        let _probe = if harness == Harness::Deepseek
            && app
                .runtime()
                .preferences()
                .runtime_config(harness, selection)
                .auth_mode
                .login()
        {
            Some(self.deepseek_login.lock().await)
        } else {
            None
        };
        if !refresh {
            if let Some((time, value)) = self
                .cache
                .lock()
                .unwrap()
                .get(&cache_key)
                .filter(|(time, _)| time.elapsed() < Duration::from_secs(90))
            {
                let _ = time;
                return Ok(value.clone());
            }
        }
        let config = app
            .runtime()
            .preferences()
            .runtime_config(harness, selection);
        let api = app.runtime().api_credentials(harness, selection).await;
        let url = api
            .as_ref()
            .ok()
            .and_then(|api| api.as_ref())
            .and_then(|api| endpoint(&api.endpoint.base_url));
        let subject = if let Some(url) = &url {
            match origin(url).as_str() {
                "https://api.deepseek.com" => Harness::Deepseek,
                ZAI | BIGMODEL | "https://open.bigmodel.cn" => Harness::Zcode,
                "https://api.moonshot.cn"
                | "https://api.moonshot.ai"
                | "https://api.kimi.com"
                | "https://api.kimi.ai" => Harness::Kimi,
                "https://api.openai.com" => Harness::Codex,
                _ if local(url) => harness,
                _ => Harness::Opencode,
            }
        } else {
            harness
        };
        let mut result = json!({"harness":harness,"modelId":selection,"authMode":config.auth_mode,
            "checkedAt":now_ms(),"plan":section("unavailable",UNAVAILABLE),"balance":section("unavailable",UNAVAILABLE)});
        match subject {
            Harness::Deepseek => self.deepseek(app, &mut result, config.auth_mode, api).await,
            Harness::Zcode => {
                self.zcode(app, &mut result, config.auth_mode, api.ok().flatten())
                    .await
            }
            Harness::Codex => self.codex(app, &mut result, &config, selection).await,
            _ => {
                self.agent(app, subject, &mut result, &config, api.ok().flatten())
                    .await
            }
        }
        let mut cache = self.cache.lock().unwrap();
        if cache.len() >= 64 {
            cache.retain(|_, (time, _)| time.elapsed() < Duration::from_secs(90));
        }
        if cache.len() < 64 || cache.contains_key(&cache_key) {
            cache.insert(cache_key, (tokio::time::Instant::now(), result.clone()));
        }
        Ok(result)
    }

    async fn get(
        &self,
        base: &Url,
        path: &str,
        key: &str,
        bearer: bool,
    ) -> std::result::Result<Value, StatusCode> {
        let address = base.join(path).map_err(|_| StatusCode::BAD_GATEWAY)?;
        let client = if local(base) {
            &self.local
        } else {
            &self.network
        };
        let request = client.get(address).header("accept", "application/json");
        let request = if bearer {
            request.bearer_auth(key)
        } else {
            request.header("authorization", key)
        };
        let reply = request.send().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
        if !reply.status().is_success() {
            return Err(reply.status());
        }
        reply.json().await.map_err(|_| StatusCode::BAD_GATEWAY)
    }

    async fn deepseek(
        &self,
        app: &Engine,
        result: &mut Value,
        mode: AuthMode,
        api: Result<Option<Credentials>>,
    ) {
        result["plan"] = section("unavailable", "此连接使用账户余额计费。");
        if mode.login() {
            result["consoleUrl"] = json!("https://platform.deepseek.com/");
            result["balance"] = match self.deepseek_native(app).await {
                Ok(value) if value.is_null() => {
                    section("not-connected", "请在 DeepSeek Harness 中登录。")
                }
                Ok(value) if value["status"] == "unauthorized" => {
                    section("error", "DeepSeek 未接受原生登录，请检查登录状态。")
                }
                Ok(value) if value["status"] == "ready" => {
                    let primary = rows(&value["value"])
                        .iter()
                        .filter_map(|row| wallet("充值余额", &row["currency"], &row["balance"]));
                    let bonus = rows(&value["bonusWallets"])
                        .iter()
                        .filter_map(|row| wallet("赠金余额", &row["currency"], &row["balance"]));
                    ready("DeepSeek Harness", primary.chain(bonus).collect())
                }
                Ok(_) => section("error", "DeepSeek Harness 暂未返回账户余额。"),
                Err(_) => failure(StatusCode::BAD_GATEWAY),
            };
            return;
        }
        result["balance"] = match api {
            Ok(Some(api)) => {
                if let Some(url) = endpoint(&api.endpoint.base_url)
                    .filter(|host| origin(host) == "https://api.deepseek.com" || local(host))
                {
                    if !local(&url) {
                        result["consoleUrl"] = json!("https://platform.deepseek.com/");
                    }
                    match self.get(&url, "/user/balance", &api.key, true).await {
                        Ok(value) if value["balance_infos"].is_array() => {
                            let amounts = rows(&value["balance_infos"])
                                .iter()
                                .flat_map(|row| {
                                    [
                                        ("可用余额", "total_balance"),
                                        ("充值余额", "topped_up_balance"),
                                        ("赠金余额", "granted_balance"),
                                    ]
                                    .into_iter()
                                    .filter_map(
                                        |(label, key)| wallet(label, &row["currency"], &row[key]),
                                    )
                                })
                                .collect();
                            ready("DeepSeek API", amounts)
                        }
                        Ok(_) => failure(StatusCode::BAD_GATEWAY),
                        Err(status) => failure(status),
                    }
                } else {
                    section("unavailable", "第三方连接的余额请在对应供应商控制台查看。")
                }
            }
            Ok(None) if mode == AuthMode::Api => {
                section("not-connected", "请先保存 DeepSeek API Key。")
            }
            Ok(None) => section("unavailable", UNAVAILABLE),
            Err(_) => failure(StatusCode::BAD_GATEWAY),
        };
    }

    async fn deepseek_native(&self, app: &Engine) -> Result<Value> {
        // The bundled balance profile explicitly reads this file. An empty
        // profile cannot have a platform session. Avoid booting the entire SDK
        // while the workbench is still restoring the selected API provider.
        let managed_home = {
            let settings = app.runtime().settings.lock().unwrap();
            settings
                .uses_managed(Harness::Deepseek)
                .then(|| settings.value.deepseek.home.clone())
        };
        if managed_home.is_some_and(|home| !credentials::deepseek_may_have_login(&home)) {
            return Ok(Value::Null);
        }
        let mut chat = scratch(Harness::Deepseek, file_path(&app.store().root), "");
        let id = field(&chat, "id")?.to_owned();
        let directory = app.store().directory(&id)?;
        fs::create_dir_all(&directory)?;
        chat["workspace"] = json!(directory);
        let result=async{
            let (connection,_)=app.runtime().launch(&chat,Harness::Deepseek,Mode::Balance,None).await?;
            let read=async{
                connection.rpc.request("initialize",json!({"cwd":directory,"provider":"deepseek-official","model":"deepseek-flash"}),Duration::from_secs(12)).await?;
                connection.rpc.control("balance",None,None,Duration::from_secs(12)).await
            }.await;
            let closed=connection.rpc.close().await;
            read.and_then(|value|closed.map(|_|value))
        }.await;
        app.clean_scratch(&id);
        result
    }

    async fn zcode(
        &self,
        app: &Engine,
        result: &mut Value,
        mode: AuthMode,
        api: Option<Credentials>,
    ) {
        let settings = app.runtime().preferences();
        let url = if let Some(api) = &api {
            endpoint(&api.endpoint.base_url)
        } else {
            endpoint(&settings.zcode.base_url)
        };
        let origin_name = url.as_ref().map(origin).unwrap_or_default();
        let bigmodel = matches!(origin_name.as_str(), BIGMODEL | "https://open.bigmodel.cn");
        let official = origin_name == ZAI || bigmodel;
        let coding = url.as_ref().is_some_and(|url| {
            url.path().contains("/api/coding/") || url.path().ends_with("/api/coding")
        });
        let region = if settings.quota_region == "auto" {
            if bigmodel {
                "bigmodel"
            } else {
                "zai"
            }
        } else {
            &settings.quota_region
        };
        let quota_key = app.runtime().settings.lock().unwrap().key("zcodeUsage");
        let accepted = (coding && (official || url.as_ref().is_some_and(local)))
            .then(|| api.as_ref())
            .flatten();
        let plan = match quota_key {
            Ok(key) => {
                let path = if key.is_some() {
                    endpoint(if region == "bigmodel" { BIGMODEL } else { ZAI })
                } else {
                    url
                };
                let key = key
                    .as_deref()
                    .or_else(|| accepted.map(|api| api.key.as_str()));
                if let (Some(key), Some(base)) = (key, path) {
                    match self
                        .get(&base, "/api/monitor/usage/quota/limit", key, false)
                        .await
                    {
                        Ok(response) if matches!(response["code"].as_u64(), Some(401 | 403)) => {
                            failure(StatusCode::UNAUTHORIZED)
                        }
                        Ok(response)
                            if response["code"] == 200 && response["data"]["limits"].is_array() =>
                        {
                            let report = &response["data"];
                            let quota = rows(&report["limits"])
                                .iter()
                                .filter_map(quota_window)
                                .collect::<Vec<_>>();
                            let source = nonempty(&report["level"])
                                .filter(|tier| {
                                    tier.len() <= 24
                                        && tier.bytes().all(|byte| {
                                            byte.is_ascii_alphanumeric() || b"_-".contains(&byte)
                                        })
                                })
                                .map(|tier| format!("GLM Coding Plan · {tier}"))
                                .unwrap_or_else(|| "GLM Coding Plan".into());
                            if quota.is_empty() {
                                section("unavailable", "该密钥未返回可显示的套餐额度。")
                            } else {
                                ready(&source, quota)
                            }
                        }
                        Ok(_) => failure(StatusCode::BAD_GATEWAY),
                        Err(status) => failure(status),
                    }
                } else {
                    section(
                        "not-connected",
                        "在「用量」中配置 Coding Plan 查询密钥，或连接官方 Coding Plan API。",
                    )
                }
            }
            Err(_) => failure(StatusCode::BAD_GATEWAY),
        };
        if mode.login() || mode == AuthMode::Api && official || plan["status"] == "ready" {
            result["consoleUrl"] = json!(if region == "bigmodel" {
                "https://bigmodel.cn/usercenter/proj-mgmt/apikeys"
            } else {
                "https://z.ai/manage-apikey/apikey-list"
            });
        }
        result["plan"] = plan;
        result["balance"] = section(
            "unavailable",
            "GLM 的预付 API 余额请在供应商控制台查看。套餐额度单独显示。",
        );
    }

    async fn codex(
        &self,
        app: &Engine,
        result: &mut Value,
        config: &super::settings::Launch,
        selection: &str,
    ) {
        let settings = app.runtime().preferences();
        result["plan"] = section("unavailable", "ChatGPT 套餐额度由 Codex 原生登录提供。");
        result["balance"] = section(
            "unavailable",
            if config.auth_mode.login() {
                "此连接使用 ChatGPT 套餐额度。"
            } else {
                "API 余额由当前供应商提供。"
            },
        );
        if !config.auth_mode.login() {
            if config.auth_mode == AuthMode::Api
                && endpoint(&config.base_url)
                    .is_some_and(|url| origin(&url) == "https://api.openai.com")
            {
                result["consoleUrl"] = json!("https://platform.openai.com/usage");
            }
            return;
        }
        let read = async {
            let home = app.runtime().account_home(Harness::Codex, config);
            if !credentials::codex_uses_keychain(&home)?
                && credentials::codex_account(&home)?
                    .is_none_or(|account| account["type"] != "chatgptAuthTokens")
            {
                return Ok::<_, anyhow::Error>(None);
            }
            let connection = app
                .runtime()
                .connect_agent(Harness::Codex, &settings.default_workspace, true, selection)
                .await?;
            let limits = async {
                connection.ensure_account().await?;
                connection
                    .rpc
                    .request("account/rateLimits/read", Value::Null, OPEN_TIMEOUT)
                    .await
            }
            .await;
            let closed = connection.rpc.close().await;
            limits.and_then(|limits| closed.map(|_| Some(limits)))
        }
        .await;
        result["plan"] = match read {
            Ok(None) => section("not-connected", "请先在 Codex CLI 中登录 ChatGPT 账号。"),
            Ok(Some(limits)) => {
                let report = limits
                    .pointer("/rateLimitsByLimitId/codex")
                    .unwrap_or(&limits["rateLimits"]);
                let quota: Vec<_> = ["primary", "secondary"]
                    .into_iter()
                    .enumerate()
                    .filter_map(|(index, key)| {
                        let row = &report[key];
                        let percent = row["usedPercent"].as_f64()?;
                        let name = match row["windowDurationMins"].as_u64() {
                            Some(300) => "5 小时额度",
                            Some(10_080) => "每周额度",
                            _ if index == 0 => "主要额度",
                            _ => "次要额度",
                        };
                        Some(window(
                            name,
                            (100.0 - percent).clamp(0.0, 100.0),
                            row["resetsAt"]
                                .as_i64()
                                .filter(|time| *time > 0)
                                .map(|time| time.saturating_mul(1000)),
                        ))
                    })
                    .collect();
                if quota.is_empty() {
                    section("unavailable", "Codex 暂未返回可显示的套餐额度。")
                } else {
                    ready("Codex", quota)
                }
            }
            Err(_) => section("error", "暂时无法读取 Codex 套餐额度。"),
        };
    }

    async fn agent(
        &self,
        app: &Engine,
        harness: Harness,
        result: &mut Value,
        config: &super::settings::Launch,
        api: Option<Credentials>,
    ) {
        if config.auth_mode.login() {
            if harness != Harness::Kimi {
                return;
            }
            result["plan"] = match self.kimi_native(app, config).await {
                Ok(value)
                    if value.is_null()
                        || (value["kind"] == "error"
                            && text(&value["message"])
                                .to_lowercase()
                                .contains("no token for")) =>
                {
                    section("not-connected", "请先登录 Kimi Code 套餐账号。")
                }
                Ok(value) if value["kind"] == "ok" => {
                    let quota = &value["quota"];
                    let extra = &quota["extraUsage"];
                    if let Some(cents) = extra["balanceCents"].as_i64() {
                        if let Some(balance) = wallet(
                            "加量包余额",
                            &extra["currency"],
                            &json!(format!("{:.2}", cents as f64 / 100.0)),
                        ) {
                            result["balance"] = ready("Kimi Code", vec![balance]);
                        }
                    }
                    kimi_windows(&quota["usages"], true)
                }
                Ok(value) => failure(http_status(&value["status"])),
                Err(_) => failure(StatusCode::BAD_GATEWAY),
            };
            return;
        }
        let base = api
            .as_ref()
            .map(|api| api.endpoint.base_url.as_str())
            .unwrap_or(&config.base_url);
        let Some(base) = endpoint(base) else {
            return;
        };
        let origin = origin(&base);
        let coding = matches!(
            origin.as_str(),
            "https://api.kimi.com" | "https://api.kimi.ai"
        ) && base.path().trim_end_matches('/') == "/coding/v1";
        let platform = match origin.as_str() {
            "https://api.moonshot.cn" => Some(("CNY", "https://platform.kimi.com/console")),
            "https://api.moonshot.ai" => Some(("USD", "https://platform.kimi.ai/console")),
            _ => None,
        };
        if !coding && platform.is_none() {
            return;
        }
        let key = if let Some(api) = api {
            api.key
        } else {
            result[if coding { "plan" } else { "balance" }] =
                section("not-connected", "请先保存此连接的 API Key。");
            return;
        };
        if coding {
            result["plan"] = match self.get(&base, "/coding/v1/usages", &key, true).await {
                Ok(value) => kimi_windows(&value["usages"], false),
                Err(status) => failure(status),
            };
        } else if let Some((currency, console)) = platform {
            result["consoleUrl"] = json!(console);
            result["balance"] = match self.get(&base, "/v1/users/me/balance", &key, true).await {
                Ok(payload) if payload["code"] == 0 && !payload["data"].is_null() => {
                    let data = &payload["data"];
                    let amounts = [
                        ("可用余额", "available_balance"),
                        ("现金余额", "cash_balance"),
                        ("代金券余额", "voucher_balance"),
                    ]
                    .into_iter()
                    .filter_map(|(label, field)| {
                        wallet(
                            label,
                            &json!(currency),
                            &json!(portable_amount(&data[field])),
                        )
                    })
                    .collect::<Vec<_>>();
                    if amounts.is_empty() {
                        section("unavailable", UNAVAILABLE)
                    } else {
                        ready("Kimi API 开放平台", amounts)
                    }
                }
                Ok(_) => failure(StatusCode::BAD_GATEWAY),
                Err(status) => failure(status),
            };
        }
    }

    async fn kimi_native(&self, app: &Engine, config: &super::settings::Launch) -> Result<Value> {
        let home = app.runtime().account_home(Harness::Kimi, config);
        if !home.is_dir() {
            return Ok(Value::Null);
        }
        let private = credentials::account_location(&app.store().root, Harness::Kimi, &home)
            .join("account-usage");
        credentials::prepare_account(
            Harness::Kimi,
            &home,
            &private,
            if config.auth_mode == AuthMode::Native {
                AuthMode::Native
            } else {
                AuthMode::Login
            },
        )?;
        let mut command = app.runtime().command(Harness::Kimi, &private)?;
        if command.executable == app.runtime().settings.lock().unwrap().node() {
            command.args.truncate(1);
        } else {
            command.args.clear();
        }
        command.args.extend(
            ["web", "--host", "127.0.0.1", "--port", "0", "--no-open"]
                .into_iter()
                .map(str::to_owned),
        );
        command.env("KIMI_CODE_HOME", file_path(&private));
        command.raw_stdout = true;
        let (rpc, mut events) = Rpc::start(app.runtime().host.clone(), command).await?;
        let query = async {
            static HTTP: OnceLock<regex::Regex> = OnceLock::new();
            let pattern = HTTP
                .get_or_init(|| regex::Regex::new(r"http://127\.0\.0\.1:([0-9]{1,5})").unwrap());
            let url = tokio::time::timeout(Duration::from_secs(10), async {
                while let Ok(event) = events.recv().await {
                    if let Event::Diagnostic(log) = event {
                        if let Some(origin) = pattern
                            .find(&log)
                            .and_then(|matched| Url::parse(matched.as_str()).ok())
                            .filter(|url| url.port().is_some_and(|port| port > 0))
                        {
                            return Ok(origin);
                        }
                    }
                }
                Err(anyhow!("Kimi Code 用量服务未启动"))
            })
            .await
            .context("Kimi Code 用量服务启动超时")??;
            let key = fs::read_to_string(private.join("server.token"))?;
            let key = key.trim();
            if key.is_empty() || key.chars().any(char::is_whitespace) {
                bail!("Kimi Code 本地服务凭据无效");
            }
            let result = self.get(&url, "/api/v1/oauth/usage", key, true).await;
            let _ = self
                .local
                .post(url.join("/api/v1/shutdown")?)
                .bearer_auth(key)
                .timeout(Duration::from_secs(1))
                .send()
                .await;
            match result {
                Ok(message) if message["code"] == 0 => Ok(message["data"].clone()),
                Ok(_) => bail!("Kimi Code 返回了无效的用量信息"),
                Err(status) => Ok(json!({"kind":"error","status":status.as_u16()})),
            }
        }
        .await;
        let closed = rpc.close().await;
        query.and_then(|value| closed.map(|_| value))
    }

    pub async fn activity(&self, store: Arc<Store>, report: bool) -> Result<Value> {
        self.activity.read(store, report).await
    }
}

fn endpoint(value: &str) -> Option<Url> {
    Url::parse(value).ok().filter(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
    })
}
fn origin(url: &Url) -> String {
    url.origin().ascii_serialization()
}
fn local(url: &Url) -> bool {
    matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}
fn http_status(value: &Value) -> StatusCode {
    value
        .as_u64()
        .and_then(|value| u16::try_from(value).ok())
        .and_then(|value| StatusCode::from_u16(value).ok())
        .unwrap_or(StatusCode::BAD_GATEWAY)
}
fn section(status: &str, detail: &str) -> Value {
    json!({"status":status,"detail":detail})
}
fn ready(source: &str, rows: Vec<Value>) -> Value {
    json!({"status":"ready","source":source,"rows":rows})
}
fn failure(status: StatusCode) -> Value {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            section("error", "供应商未接受此凭据，请检查登录或查询密钥。")
        }
        StatusCode::NOT_FOUND => section("unavailable", "此连接未提供该用量接口。"),
        _ => section("error", "暂时无法读取供应商数据，请稍后刷新。"),
    }
}
fn portable_amount(value: &Value) -> String {
    if value.is_number() {
        value.to_string()
    } else {
        text(value).to_owned()
    }
}
fn wallet(name: &str, currency: &Value, amount: &Value) -> Option<Value> {
    let currency = nonempty(currency)?;
    let amount = nonempty(amount)?;
    (currency.len() == 3
        && currency.bytes().all(|byte| byte.is_ascii_uppercase())
        && amount.parse::<f64>().is_ok_and(f64::is_finite))
    .then(|| json!({"name":name,"currency":currency,"amount":amount}))
}
fn window(name: &str, remaining: f64, reset: Option<i64>) -> Value {
    let mut result = json!({"name":name,"remainingPercent":remaining});
    if let Some(reset) = reset {
        result["resetAt"] = json!(reset);
    }
    result
}
fn quota_window(row: &Value) -> Option<Value> {
    let (unit, count) = (row["unit"].as_u64()?, row["number"].as_u64()?);
    let label = match (text(&row["type"]), unit, count) {
        ("TIME_LIMIT", 5, 1) => "MCP 额度",
        ("CREDIT_LIMIT" | "TOKENS_LIMIT", 3, 5) => "5 小时额度",
        ("CREDIT_LIMIT" | "TOKENS_LIMIT", 6, 1) => "每周额度",
        ("CREDIT_LIMIT" | "TOKENS_LIMIT", 5, 1) => "月度额度",
        _ => return None,
    };
    let left = row["percentage"]
        .as_f64()
        .filter(|n| *n >= 0.0)
        .map(|n| 100.0 - n)
        .or_else(|| {
            Some(100.0 * row["remaining"].as_f64()? / row["usage"].as_f64().filter(|n| *n > 0.0)?)
        })?;
    Some(window(
        label,
        left.clamp(0.0, 100.0),
        row["nextResetTime"]
            .as_i64()
            .filter(|time| (1_000_000_000_000..100_000_000_000_000).contains(time)),
    ))
}
fn kimi_windows(body: &Value, native: bool) -> Value {
    let limits = [
        ("5 小时额度", "limit5h", "limit_5h"),
        ("每周额度", "limit7d", "limit_7d"),
        ("月度总额度", "monthTotal", "limit_month_total"),
        ("月度代码额度", "monthCode", "limit_month_code"),
    ];
    let rows = limits
        .into_iter()
        .filter_map(|(name, local, api)| {
            let row = &body[if native { local } else { api }];
            let used = &row[if native { "usedRatio" } else { "used_ratio" }];
            let used = used
                .as_f64()
                .or_else(|| text(used).parse::<f64>().ok())
                .filter(|used| used.is_finite() && *used >= 0.0)?;
            let reset = chrono::DateTime::parse_from_rfc3339(text(
                &row[if native { "resetAt" } else { "reset_time" }],
            ))
            .ok()
            .map(|value| value.timestamp_millis())
            .filter(|time| *time > 0);
            Some(window(name, (100.0 * (1.0 - used)).max(0.0), reset))
        })
        .collect::<Vec<_>>();
    if rows.is_empty() {
        section("unavailable", "Kimi Code 暂未返回可显示的套餐额度。")
    } else {
        ready("Kimi Code", rows)
    }
}
