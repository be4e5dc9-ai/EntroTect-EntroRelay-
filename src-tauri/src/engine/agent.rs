use super::{
    common::*,
    rpc::{Event, Rpc, OPEN_TIMEOUT},
};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

pub const CODEX_OVERFLOW: &str =
    "Codex 的上下文已满。可以输入 /compact 压缩，或在同一项目中新建对话继续。";

pub fn overflow(error: &Value) -> bool {
    let message = error
        .as_str()
        .or_else(|| nonempty(&error["message"]))
        .unwrap_or_default();
    error["codexErrorInfo"] == "contextWindowExceeded"
        || [
            "context_length_exceeded",
            "context_window_exceeded",
            "Codex ran out of room in the model's context window",
        ]
        .iter()
        .any(|reason| message.contains(reason))
}

pub fn codex_commands() -> Value {
    json!([
        {"name":"compact","description":"压缩当前 Codex 会话的上下文"},
        {"name":"review","description":"审查未提交的改动，或按指令审查","inputHint":"可选审查指令"},
    ])
}

pub fn slash(input: &str) -> Option<(&str, &str)> {
    let input = input.strip_prefix('/')?;
    let end = input.find(char::is_whitespace).unwrap_or(input.len());
    let name = &input[..end];
    (!name.is_empty()
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-:".contains(&c)))
    .then(|| (name, input[end..].trim()))
}

#[derive(Default)]
struct Notices {
    sessions: HashMap<String, Value>,
    commands: HashMap<String, Value>,
    options: HashMap<String, Value>,
}

pub struct Agent {
    pub servers: Mutex<Vec<Value>>,
    pub rpc: Arc<Rpc>,
    pub harness: Harness,
    capabilities: Value,
    notices: Mutex<Notices>,
    scoped_models: bool,
}

impl Agent {
    pub fn supports_images(&self) -> bool {
        self.harness == Harness::Codex || self.capabilities["promptCapabilities"]["image"] == true
    }

    pub async fn initialize(
        rpc: Arc<Rpc>,
        harness: Harness,
        scoped_models: bool,
    ) -> Result<Arc<Self>> {
        let info =
            json!({"name":"entrotect","title":"EntroTect","version":env!("CARGO_PKG_VERSION")});
        let mut events = rpc.subscribe();
        let params = if harness == Harness::Codex {
            json!({"clientInfo":info,"capabilities":{"experimentalApi":true}})
        } else {
            json!({"protocolVersion":1,"clientInfo":info,"clientCapabilities":{}})
        };
        let hello = rpc.request("initialize", params, OPEN_TIMEOUT).await?;
        if harness == Harness::Codex {
            rpc.notify("initialized", Value::Null).await?;
        } else if hello["protocolVersion"] != 1 {
            bail!("当前执行器使用不受支持的 ACP 协议版本");
        }
        let agent = Arc::new(Self {
            servers: Mutex::default(),
            rpc,
            harness,
            capabilities: hello["agentCapabilities"].clone(),
            notices: Mutex::new(Notices::default()),
            scoped_models,
        });
        let weak = Arc::downgrade(&agent);
        tokio::spawn(async move {
            while let Ok(event) = events.recv().await {
                let Some(agent) = weak.upgrade() else { break };
                match event {
                    Event::Frame(frame) => agent.notice(&frame),
                    Event::Closed(_) => break,
                    _ => {}
                }
            }
        });
        Ok(agent)
    }

    fn notice(&self, frame: &Value) {
        let params = &frame["params"];
        let mut notices = self.notices.lock().unwrap();
        match text(&frame["method"]) {
            "thread/closed" => {
                notices.sessions.remove(text(&params["threadId"]));
            }
            "session/update" => {
                let update = &params["update"];
                let session = text(&params["sessionId"]).to_owned();
                match text(&update["sessionUpdate"]) {
                    "available_commands_update" => {
                        let commands:Vec<_>=rows(&update["availableCommands"]).iter().filter_map(|item|{
                            Some(json!({"name":nonempty(&item["name"])?,"description": text(&item["description"]),"inputHint":item["input"]["hint"]}))
                        }).collect();
                        notices.commands.insert(session, json!(commands));
                    }
                    "config_option_update" => {
                        notices
                            .options
                            .insert(session, update["configOptions"].clone());
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    pub async fn open(
        &self,
        cwd: &str,
        session: Option<&str>,
        model: Option<&str>,
    ) -> Result<Value> {
        if let Some(saved) =
            session.and_then(|id| self.notices.lock().unwrap().sessions.get(id).cloned())
        {
            return Ok(saved);
        }
        let mut params = json!({"cwd":cwd});
        let (method, id_field) = if self.harness == Harness::Codex {
            if let Some(model) = model {
                params["model"] = json!(model);
            }
            if let Some(id) = session {
                params["threadId"] = json!(id);
                params["excludeTurns"] = json!(true);
                ("thread/resume", "/thread/id")
            } else {
                ("thread/start", "/thread/id")
            }
        } else {
            params["mcpServers"] = json!(*self.servers.lock().unwrap());
            let method = if let Some(id) = session {
                params["sessionId"] = json!(id);
                if !self.capabilities["sessionCapabilities"]["resume"].is_null() {
                    "session/resume"
                } else if self.capabilities["loadSession"] == true {
                    "session/load"
                } else {
                    bail!("当前 ACP 运行时没有续聊接口")
                }
            } else {
                "session/new"
            };
            (method, "/sessionId")
        };
        let mut reply = self.rpc.request(method, params, OPEN_TIMEOUT).await?;
        let id = reply
            .pointer(id_field)
            .and_then(nonempty)
            .or(session)
            .context("原生运行时未返回会话 ID")?
            .to_owned();
        if reply.is_null() {
            reply = json!({});
        }
        reply["id"] = json!(id);
        self.notices
            .lock()
            .unwrap()
            .sessions
            .insert(id, reply.clone());
        Ok(reply)
    }

    pub async fn remove_probe(&self, session: &Value) -> Result<()> {
        let id = text(&session["id"]);
        if self.harness == Harness::Kimi {
            self.rpc
                .request("session/delete", json!({"sessionId":id}), OPEN_TIMEOUT)
                .await?;
        }
        let mut state = self.notices.lock().unwrap();
        state.options.remove(id);
        state.commands.remove(id);
        state.sessions.remove(id);
        Ok(())
    }

    pub fn can_probe(&self) -> bool {
        self.harness != Harness::Kimi
            || !self.capabilities["sessionCapabilities"]["delete"].is_null()
    }

    pub async fn commands(&self, session: &str) -> Value {
        if self.harness == Harness::Codex {
            return codex_commands();
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        let mut receiver = self.rpc.subscribe();
        loop {
            let value = self.notices.lock().unwrap().commands.get(session).cloned();
            if let Some(value) = value {
                return value;
            }
            match tokio::time::timeout_at(deadline, receiver.recv()).await {
                Ok(Ok(Event::Frame(frame))) => self.notice(&frame),
                Ok(Ok(_)) => {}
                _ => return json!([]),
            }
        }
    }

    fn option(&self, session: &Value, category: &str) -> Option<Value> {
        let notice = self.notices.lock().unwrap();
        let options = notice
            .options
            .get(text(&session["id"]))
            .unwrap_or(&session["configOptions"]);
        rows(options)
            .iter()
            .find(|item| {
                item["category"] == category
                    || match category {
                        "model" | "mode" => item["id"] == category,
                        "thought_level" => matches!(text(&item["id"]), "effort" | "thinking"),
                        _ => false,
                    }
            })
            .cloned()
    }

    pub fn permission_modes(&self, session: &Value) -> Value {
        if let Some(mode) = self.option(session, "mode") {
            let mut options = Vec::new();
            mode_choices(&mode["options"], &mut options);
            return json!({"current":mode["currentValue"],"options":options});
        }
        let modes = &session["modes"];
        let options: Vec<_> = rows(&modes["availableModes"]).iter().filter_map(|mode| {
            let id = nonempty(&mode["id"])?;
            Some(json!({"id":id,"label":nonempty(&mode["name"]).unwrap_or(id),"description":mode["description"],
                "fullAccess":self.harness == Harness::Kimi && id == "yolo"}))
        }).collect();
        json!({"current":modes["currentModeId"],"options":options})
    }

    pub async fn configure_permissions(&self, session: &Value, mode: &str) -> Result<()> {
        if self.harness == Harness::Codex {
            let params = super::permissions::codex_parameters(text(&session["id"]), mode)
                .context("当前 Codex 不支持此权限模式")?;
            self.rpc
                .request("thread/settings/update", params, OPEN_TIMEOUT)
                .await?;
            return Ok(());
        }
        let catalog = self.permission_modes(session);
        if !rows(&catalog["options"])
            .iter()
            .any(|option| option["id"] == mode)
        {
            bail!("当前 Harness 没有提供此权限模式");
        }
        // Explicit selection is reapplied even if an older ACP server reports a stale current mode.
        let mut params = json!({"sessionId":session["id"]});
        let method = if let Some(config) = self.option(session, "mode") {
            params["configId"] = config["id"].clone();
            params["value"] = json!(mode);
            "session/set_config_option"
        } else {
            params["modeId"] = json!(mode);
            "session/set_mode"
        };
        self.rpc.request(method, params, OPEN_TIMEOUT).await?;
        Ok(())
    }

    pub fn models(&self, session: &Value) -> (Vec<Value>, Option<String>) {
        if let Some(option) = self.option(session, "model") {
            let mut models = Vec::new();
            choices(&option["options"], &mut models);
            return (models, nonempty(&option["currentValue"]).map(str::to_owned));
        }
        let models = &session["models"];
        (
            rows(&models["availableModels"])
                .iter()
                .filter_map(|model| {
                    let id = nonempty(&model["modelId"])?;
                    Some(json!({"id":id,"label":nonempty(&model["name"]).unwrap_or(id)}))
                })
                .collect(),
            nonempty(&models["currentModelId"]).map(str::to_owned),
        )
    }

    pub fn reasoning(&self, session: &Value, model: &str) -> Value {
        let mut result = json!({"modelId":model,"harness":self.harness,"levels":[]});
        if let Some(option) = self.option(session, "thought_level") {
            let mut levels = Vec::new();
            choices(&option["options"], &mut levels);
            let has_default = levels.iter().any(|level| level["id"] == "default");
            result["levels"] = json!(levels
                .iter()
                .filter(|level| level["id"] != "default")
                .map(
                    |level| json!({"id":level["id"],"label":level["id"],"nativeValue":level["id"]})
                )
                .collect::<Vec<_>>());
            result["defaultLevel"] = if self.harness == Harness::Opencode && has_default {
                json!("default")
            } else {
                option["currentValue"].clone()
            };
        }
        result
    }

    async fn configure(&self, session: &mut Value, option: &Value, value: &str) -> Result<()> {
        if option["currentValue"] == value {
            return Ok(());
        }
        let result = self
            .rpc
            .request(
                "session/set_config_option",
                json!({"sessionId":session["id"],"configId":option["id"],"value":value}),
                OPEN_TIMEOUT,
            )
            .await?;
        if result["configOptions"].is_array() {
            session["configOptions"] = result["configOptions"].clone();
            self.notices
                .lock()
                .unwrap()
                .options
                .insert(text(&session["id"]).into(), result["configOptions"].clone());
        }
        Ok(())
    }

    pub async fn configure_model(&self, session: &mut Value, model: Option<&str>) -> Result<()> {
        if self.harness == Harness::Codex {
            return Ok(());
        }
        let (models, current) = self.models(session);
        let model = model.or_else(|| {
            (self.scoped_models
                && !models
                    .iter()
                    .any(|option| nonempty(&option["id"]) == current.as_deref()))
            .then(|| models.first().and_then(|option| nonempty(&option["id"])))
            .flatten()
        });
        if let Some(model) = model {
            if let Some(option) = self.option(session, "model") {
                self.configure(session, &option, model).await?;
            } else if current.as_deref() != Some(model)
                && session["models"]["availableModels"].is_array()
            {
                self.rpc
                    .request(
                        "session/set_model",
                        json!({"sessionId":session["id"],"modelId":model}),
                        OPEN_TIMEOUT,
                    )
                    .await?;
                session["models"]["currentModelId"] = json!(model);
            }
        }
        Ok(())
    }

    pub async fn configure_effort(
        &self,
        session: &mut Value,
        effort: Option<&str>,
        default: Option<&str>,
    ) -> Result<()> {
        if let Some(value) = effort.or(default) {
            let option = self.option(session, "thought_level");
            let mut options = Vec::new();
            if let Some(option) = &option {
                choices(&option["options"], &mut options);
            }
            if let Some(option) =
                option.filter(|_| options.iter().any(|level| level["id"] == value))
            {
                self.configure(session, &option, value).await?;
            } else if effort.is_some() {
                bail!("原生运行时当前未提供所选思考档位");
            }
        }
        Ok(())
    }

    pub async fn catalog(&self) -> Result<Vec<Value>> {
        let mut result = Vec::new();
        let mut visited = std::collections::HashSet::new();
        let mut cursor = Value::Null;
        loop {
            let mut params = json!({"includeHidden":false});
            if !cursor.is_null() {
                params["cursor"] = cursor;
            }
            let page = self.rpc.request("model/list", params, OPEN_TIMEOUT).await?;
            result.extend(
                page["data"]
                    .as_array()
                    .context("Codex 模型目录响应无效")?
                    .iter()
                    .cloned(),
            );
            let Some(next) = nonempty(&page["nextCursor"]) else {
                return Ok(result);
            };
            if !visited.insert(next.to_owned()) {
                bail!("Codex 模型目录重复返回分页游标");
            }
            cursor = json!(next);
        }
    }
}

fn choices(options: &Value, target: &mut Vec<Value>) {
    for option in rows(options) {
        if option["options"].is_array() {
            choices(&option["options"], target);
        } else if let Some(value) = nonempty(&option["value"]) {
            target.push(json!({"id":value,"label":nonempty(&option["name"]).unwrap_or(value)}));
        }
    }
}

fn mode_choices(options: &Value, target: &mut Vec<Value>) {
    for option in rows(options) {
        if option["options"].is_array() {
            mode_choices(&option["options"], target);
        } else if let Some(id) = nonempty(&option["value"]) {
            target.push(json!({"id":id,"label":nonempty(&option["name"]).unwrap_or(id),"description":option["description"]}));
        }
    }
}
