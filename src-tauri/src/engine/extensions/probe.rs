use super::*;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
pub fn requests() -> [Value; 3] {
    [
        json!({"jsonrpc":"2.0","method":"initialize","id":1,"params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"EntroTect","version":env!("CARGO_PKG_VERSION")}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
    ]
}
#[derive(Default)]
pub struct RemoteSession {
    id: Option<reqwest::header::HeaderValue>,
    stream: Option<reqwest::Response>,
    endpoint: Option<reqwest::Url>,
    pending: Vec<u8>,
    protocol: Option<String>,
}
impl RemoteSession {
    async fn next_event(&mut self) -> Result<(String, String)> {
        loop {
            let mut delimiter = self
                .pending
                .windows(2)
                .position(|w| w == b"\n\n")
                .map(|i| i + 2);
            if let Some(end) = self.pending.windows(4).position(|w| w == b"\r\n\r\n") {
                delimiter = Some(delimiter.map_or(end + 4, |d| d.min(end + 4)));
            }
            if let Some(end) = delimiter {
                let frame = String::from_utf8(self.pending.drain(..end).collect())
                    .context("Invalid MCP event")?;
                let kind = frame
                    .lines()
                    .find_map(|s| s.strip_prefix("event:"))
                    .unwrap_or("message")
                    .trim();
                let data = frame
                    .lines()
                    .filter_map(|s| s.strip_prefix("data:"))
                    .map(str::trim_start)
                    .collect::<Vec<_>>()
                    .join("\n");
                if !data.is_empty() {
                    return Ok((kind.to_owned(), data));
                }
                continue;
            }
            let chunk = self
                .stream
                .as_mut()
                .context("No MCP event stream")?
                .chunk()
                .await
                .map_err(|_| anyhow!("MCP event stream disconnected"))?
                .context("MCP event stream ended")?;
            ensure!(
                self.pending.len() + chunk.len() <= 4 * 1024 * 1024,
                "MCP event too large"
            );
            self.pending.extend_from_slice(&chunk);
        }
    }
}
pub async fn http(
    client: &reqwest::Client,
    c: &Value,
    session: &mut RemoteSession,
    req: &Value,
) -> Result<Value> {
    let url = reqwest::Url::parse(text(&c["url"])).map_err(|_| anyhow!("Invalid MCP URL"))?;
    if c["transport"] == "sse" && session.endpoint.is_none() {
        let mut connect = client
            .get(url.clone())
            .header("Accept", "text/event-stream");
        for (k, v) in object(&c["headers"]) {
            connect = connect.header(k, text(&v));
        }
        let stream = connect
            .send()
            .await
            .map_err(|_| anyhow!("MCP SSE connection failed"))?;
        ensure!(stream.status().is_success(), "MCP SSE connection refused");
        session.stream = Some(stream);
        let (event, data) = session.next_event().await?;
        ensure!(event == "endpoint", "Missing SSE endpoint");
        let endpoint = url
            .join(data.trim())
            .map_err(|_| anyhow!("Invalid SSE endpoint"))?;
        ensure!(
            endpoint.origin() == url.origin()
                && endpoint.username().is_empty()
                && endpoint.password().is_none(),
            "MCP SSE endpoint changed origin"
        );
        session.endpoint = Some(endpoint);
    }
    let mut request = client
        .post(session.endpoint.clone().unwrap_or(url))
        .header("Accept", "application/json, text/event-stream")
        .json(req);
    for (k, v) in object(&c["headers"]) {
        request = request.header(k, text(&v));
    }
    if let Some(version) = &session.protocol {
        request = request.header("MCP-Protocol-Version", version);
    }
    if let Some(id) = session.id.as_ref() {
        request = request.header("Mcp-Session-Id", id);
    }
    let mut res = request
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|_| anyhow!("MCP HTTP request failed"))?;
    if let Some(id) = res.headers().get("mcp-session-id") {
        session.id = Some(id.clone())
    }
    if req["id"].is_null() {
        return Ok(Value::Null);
    }
    if session.stream.is_some() {
        loop {
            let (_, data) = session.next_event().await?;
            let v: Value = serde_json::from_str(&data).map_err(|_| anyhow!("Invalid MCP event"))?;
            if v["id"] == req["id"] {
                return Ok(v);
            }
        }
    }
    let mut bytes = Vec::new();
    while let Some(part) = res
        .chunk()
        .await
        .map_err(|_| anyhow!("MCP response failed"))?
    {
        bytes.extend_from_slice(&part);
        ensure!(bytes.len() < 4 * 1024 * 1024, "MCP response too large");
        if let Some(v) = serde_json::from_slice::<Value>(&bytes).ok().or_else(|| {
            String::from_utf8_lossy(&bytes)
                .lines()
                .filter_map(|s| serde_json::from_str(s.strip_prefix("data:")?.trim()).ok())
                .find(|v: &Value| v["id"] == req["id"])
        }) {
            ensure!(v["id"] == req["id"], "Unexpected MCP response ID");
            if req["method"] == "initialize" {
                session.protocol = nonempty(&v["result"]["protocolVersion"]).map(str::to_owned);
            }
            return Ok(v);
        }
    }
    bail!("MCP response incomplete")
}
fn tools(v: &Value) -> Result<Value> {
    let list = v["result"]["tools"]
        .as_array()
        .context("MCP tools/list failed")?;
    Ok(json!(list
        .iter()
        .filter_map(|t| nonempty(&t["name"]))
        .take(300)
        .collect::<Vec<_>>()))
}
pub fn process(c: &Value) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let executable = text(&c["command"]);
    // cmd shims are frequently the only executables shipped for npm on Windows.
    let shim = if matches!(executable, "npx" | "npm" | "pnpm" | "yarn" | "bunx") {
        std::env::var_os("PATH").and_then(|p| {
            std::env::split_paths(&p)
                .flat_map(|base| {
                    [
                        base.join(format!("{executable}.exe")),
                        base.join(format!("{executable}.cmd")),
                    ]
                })
                .find(|p| p.is_file())
        })
    } else {
        None
    };
    let mut proc = std::process::Command::new(shim.unwrap_or_else(|| PathBuf::from(executable)));
    for name in std::env::vars_os().map(|(name, _)| name) {
        if name
            .to_string_lossy()
            .to_uppercase()
            .starts_with("ENTROTECT_DEEPSEEK_API_KEY_")
        {
            proc.env_remove(name);
        }
    }
    for name in [
        "OPENCODE_CONFIG_CONTENT",
        "OPENCODE_AUTH_CONTENT",
        "KIMI_MODEL_API_KEY",
        "DEEPSEEK_API_KEY",
        "ENTROTECT_CODEX_API_KEY",
        "ZCODE_PERSONAL_PROVIDER_CONFIG_FILE",
    ] {
        proc.env_remove(name);
    }
    proc.creation_flags(0x08000000)
        .args(rows(&c["args"]).iter().map(text));
    for (k, v) in object(&c["env"]) {
        proc.env(k, text(&v));
    }
    if let Some(dir) = nonempty(&c["cwd"]) {
        proc.current_dir(dir);
    }
    proc
}
pub async fn test(c: Value) -> Result<Value> {
    let c = mcp::resolve(c)?;
    tokio::time::timeout(Duration::from_secs(20), async {
        if c["command"].is_string() {
            let mut proc = tokio::process::Command::from(process(&c));
            proc.kill_on_drop(true)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            let mut child = proc.spawn().context("MCP process failed to start")?;
            let mut input = child.stdin.take().unwrap();
            let mut out =
                BufReader::new(child.stdout.take().unwrap().take(4 * 1024 * 1024)).lines();
            for req in requests() {
                input.write_all(format!("{req}\n").as_bytes()).await?;
                if req["id"].is_null() {
                    continue;
                }
                loop {
                    let line = out.next_line().await?.context("MCP process exited")?;
                    let Ok(v) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    if v["id"] != req["id"] {
                        continue;
                    }
                    ensure!(v["result"].is_object(), "MCP handshake failed");
                    if v["id"] == 2 {
                        return tools(&v);
                    }
                    break;
                }
            }
        } else {
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()?;
            let mut session = RemoteSession::default();
            for req in requests() {
                let v = http(&client, &c, &mut session, &req).await?;
                if req["id"].is_null() {
                    continue;
                }
                ensure!(
                    v["id"] == req["id"] && v["result"].is_object(),
                    "MCP handshake failed"
                );
                if v["id"] == 2 {
                    return tools(&v);
                }
            }
        }
        bail!("MCP response incomplete")
    })
    .await
    .context("MCP timeout")?
}
