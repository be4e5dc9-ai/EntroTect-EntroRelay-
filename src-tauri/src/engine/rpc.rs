use super::common::{file_path, nonempty, text};
use crate::runtime_host::RuntimeHost;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Map, Value};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::{broadcast, oneshot};
use uuid::Uuid;

pub const OPEN_TIMEOUT: Duration = Duration::from_secs(30);
pub const TURN_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

pub struct Command {
    pub executable: PathBuf,
    pub cwd: PathBuf,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub jsonrpc: bool,
    pub deepseek_control: bool,
    pub raw_stdout: bool,
}

impl Command {
    pub fn environment() -> HashMap<String, String> {
        let mut environment: HashMap<_, _> = std::env::vars().collect();
        environment.retain(|key, _| !key.eq_ignore_ascii_case("ELECTRON_RUN_AS_NODE"));
        environment.insert("NO_COLOR".into(), "1".into());
        environment
    }

    pub fn env(&mut self, key: &str, value: impl Into<String>) {
        self.remove(key);
        self.env.insert(key.into(), value.into());
    }

    pub fn remove(&mut self, key: &str) {
        self.env.retain(|entry, _| !entry.eq_ignore_ascii_case(key));
    }

    pub fn bypass_loopback(&mut self) {
        let value = self
            .env
            .iter()
            .find(|(entry, _)| entry.eq_ignore_ascii_case("NO_PROXY"))
            .map(|(_, value)| format!("{value},127.0.0.1"))
            .unwrap_or_else(|| "127.0.0.1".into());
        self.env("NO_PROXY", value);
    }
}

#[derive(Clone)]
pub enum Event {
    Frame(Arc<Value>),
    Diagnostic(String),
    Closed(String),
}

type Waiters = HashMap<String, oneshot::Sender<Result<Value>>>;

pub struct Rpc {
    host: RuntimeHost,
    token: String,
    pub pid: AtomicU32,
    pub closed: AtomicBool,
    jsonrpc: bool,
    deepseek_control: bool,
    raw_stdout: bool,
    sequence: AtomicU64,
    waiters: Mutex<Waiters>,
    events: broadcast::Sender<Event>,
    diagnostics: Mutex<VecDeque<String>>,
    writes: tokio::sync::Mutex<()>,
    closing: tokio::sync::Mutex<()>,
}

impl Rpc {
    pub async fn start(
        host: RuntimeHost,
        command: Command,
    ) -> Result<(Arc<Self>, broadcast::Receiver<Event>)> {
        let (events, receiver) = broadcast::channel(4096);
        let rpc = Arc::new(Self {
            host,
            token: Uuid::new_v4().to_string(),
            pid: AtomicU32::new(0),
            closed: AtomicBool::new(false),
            jsonrpc: command.jsonrpc,
            deepseek_control: command.deepseek_control,
            raw_stdout: command.raw_stdout,
            sequence: AtomicU64::new(0),
            waiters: Mutex::new(HashMap::new()),
            events,
            diagnostics: Mutex::new(VecDeque::with_capacity(30)),
            writes: tokio::sync::Mutex::new(()),
            closing: tokio::sync::Mutex::new(()),
        });
        let request = json!({"executable":file_path(&command.executable),"cwd":file_path(&command.cwd),"args":command.args,
            "env":command.env,"token":rpc.token,"deepseekControl":command.deepseek_control});
        let weak = Arc::downgrade(&rpc);
        let notification = Arc::new(move |frame: Value| {
            if let Some(rpc) = weak.upgrade() {
                rpc.receive(frame);
            }
        });
        let host = rpc.host.clone();
        let pid = tokio::task::spawn_blocking(move || {
            host.dispatch("runtime:start", &request, notification)
        })
        .await??
        .as_u64()
        .context("桌面宿主未返回执行器进程 ID")?;
        rpc.pid.store(pid as u32, Ordering::Release);
        Ok((rpc, receiver))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }
    pub fn available(&self) -> bool {
        !self.closed.load(Ordering::Acquire)
    }

    pub fn job_counters(&self) -> Option<Value> {
        self.host.job_counters(&self.token)
    }

    fn receive(&self, frame: Value) {
        let raw = text(&frame["text"]);
        match text(&frame["kind"]) {
            "line" if self.raw_stdout => {
                let _ = self.events.send(Event::Diagnostic(raw.into()));
            }
            "line" if !raw.trim().is_empty() => {
                let Ok(message) = serde_json::from_str::<Value>(raw) else {
                    self.fail(format!(
                        "协议输出不是有效 JSON：{}",
                        raw.chars().take(200).collect::<String>()
                    ));
                    return;
                };
                if message["method"].is_null() && !message["id"].is_null() {
                    let id = message["id"]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| message["id"].to_string());
                    if let Some(sender) = self.waiters.lock().unwrap().remove(&id) {
                        let result = if message["error"].is_null() {
                            Ok(message["result"].clone())
                        } else {
                            let error = &message["error"];
                            let reason = nonempty(&error["message"])
                                .or_else(|| nonempty(error))
                                .unwrap_or("原生协议请求失败");
                            Err(anyhow!("{reason}"))
                        };
                        let _ = sender.send(result);
                    }
                } else {
                    let _ = self.events.send(Event::Frame(Arc::new(message)));
                }
            }
            "diagnostic" => {
                let mut diagnostics = self.diagnostics.lock().unwrap();
                if diagnostics.len() == 30 {
                    diagnostics.pop_front();
                }
                diagnostics.push_back(raw.chars().take(900).collect());
                let _ = self.events.send(Event::Diagnostic(raw.into()));
            }
            "exit" => {
                let output = self
                    .diagnostics
                    .lock()
                    .unwrap()
                    .iter()
                    .cloned()
                    .collect::<String>();
                let detail: String = output
                    .chars()
                    .rev()
                    .take(1800)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                self.fail(format!("{raw}\n{detail}"));
            }
            "error" | "controlError" => self.fail(raw.to_owned()),
            _ => {}
        }
    }

    fn fail(&self, reason: String) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        for (_, sender) in self.waiters.lock().unwrap().drain() {
            let _ = sender.send(Err(anyhow!(reason.clone())));
        }
        let _ = self.events.send(Event::Closed(reason));
    }

    async fn dispatch(&self, method: &'static str, frame: Value) -> Result<Value> {
        let host = self.host.clone();
        let request = json!({"token":self.token,"frame":frame});
        Ok(
            tokio::task::spawn_blocking(move || host.dispatch(method, &request, Arc::new(|_| {})))
                .await??,
        )
    }

    async fn send(&self, route: &'static str, body: Value) -> Result<()> {
        let _ordered = self.writes.lock().await;
        if !self.available() {
            bail!("执行器连接已关闭");
        }
        self.dispatch(route, body).await?;
        Ok(())
    }

    async fn reply(
        &self,
        route: &'static str,
        label: &str,
        mut body: Value,
        timeout: Duration,
    ) -> Result<Value> {
        let id = format!("e{}", self.sequence.fetch_add(1, Ordering::Relaxed) + 1);
        body["id"] = json!(id);
        let (sender, receiver) = oneshot::channel();
        self.waiters.lock().unwrap().insert(id.clone(), sender);
        // Dropping an interrupted preparation must also remove its response slot.
        let _guard = Pending {
            waiters: &self.waiters,
            id,
        };
        self.send(route, body).await?;
        match tokio::time::timeout(timeout, receiver).await {
            Ok(result) => result.context("执行器连接已关闭")?,
            Err(_) => bail!("{label} 等待响应超时，操作可能仍在后台执行"),
        }
    }

    fn frame(&self, mut body: Map<String, Value>) -> Value {
        if self.jsonrpc {
            body.insert("jsonrpc".into(), json!("2.0"));
        }
        Value::Object(body)
    }

    fn method(&self, method: &str, params: Value) -> Value {
        let mut body = Map::from_iter([("method".to_owned(), json!(method))]);
        if !params.is_null() {
            body.insert("params".into(), params);
        }
        self.frame(body)
    }

    pub async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        self.reply(
            "runtime:write",
            method,
            self.method(method, params),
            timeout,
        )
        .await
    }

    pub async fn notify(&self, method: &str, params: Value) -> Result<()> {
        self.send("runtime:write", self.method(method, params))
            .await
    }

    pub async fn respond(&self, request: &Value, result: Value) -> Result<()> {
        let frame = self.frame(Map::from_iter([
            ("id".into(), request["id"].clone()),
            ("result".into(), result),
        ]));
        self.send("runtime:write", frame).await
    }

    pub async fn reject(&self, request: &Value, message: &str) -> Result<()> {
        let frame = self.frame(Map::from_iter([
            ("id".into(), request["id"].clone()),
            ("error".into(), json!({"code":-32601,"message":message})),
        ]));
        self.send("runtime:write", frame).await
    }

    pub async fn control(
        &self,
        action: &str,
        session: Option<&str>,
        line: Option<&str>,
        timeout: Duration,
    ) -> Result<Value> {
        if !self.deepseek_control {
            bail!("当前执行器不提供 DeepSeek 命令通道");
        }
        let mut frame = json!({"channel":"entrotect.commands","action":action});
        if let Some(session) = session {
            frame["sessionId"] = json!(session);
        }
        if let Some(line) = line {
            frame["line"] = json!(line);
        }
        self.reply("runtime:control", action, frame, timeout).await
    }

    pub async fn close(&self) -> Result<()> {
        let _closing = self.closing.lock().await;
        if self.available() && self.deepseek_control {
            let _ = self
                .send(
                    "runtime:control",
                    json!({"channel":"entrotect.commands","action":"cancel"}),
                )
                .await;
            let _ = self
                .request("shutdown", Value::Null, Duration::from_millis(2500))
                .await;
        }
        self.dispatch("runtime:close", Value::Null).await?;
        self.fail("执行器已退出".into());
        Ok(())
    }
}

struct Pending<'a> {
    waiters: &'a Mutex<Waiters>,
    id: String,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.waiters.lock().unwrap().remove(&self.id);
    }
}

pub async fn frame(receiver: &mut broadcast::Receiver<Event>) -> Result<Arc<Value>> {
    loop {
        match receiver.recv().await? {
            Event::Frame(frame) => return Ok(frame),
            Event::Closed(reason) => bail!("{reason}"),
            Event::Diagnostic(_) => {}
        }
    }
}
