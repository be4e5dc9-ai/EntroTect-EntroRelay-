use super::{common::*, settings::ApiRoute, wire};
use anyhow::{bail, Context, Result};
use bytes::{Bytes, BytesMut};
use futures_util::{stream, StreamExt};
use http_body_util::{combinators::UnsyncBoxBody, BodyExt, Full, Limited, StreamBody};
use hyper::{
    body::{Frame, Incoming},
    header,
    service::service_fn,
    Method, Request, Response, StatusCode,
};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    future::Future,
    io::{self, Read},
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{mpsc, OnceCell},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const LIMIT: usize = 64 * 1024 * 1024;
type Body = UnsyncBoxBody<Bytes, io::Error>;
type Resolve = Arc<
    dyn Fn(ApiRoute) -> Pin<Box<dyn Future<Output = Result<Credentials>> + Send>> + Send + Sync,
>;

pub(super) struct Relay {
    routes: Mutex<HashMap<ApiRoute, String>>,
    address: OnceCell<SocketAddr>,
    cancel: CancellationToken,
    client: reqwest::Client,
    resolve: Resolve,
}

#[derive(Clone)]
pub(super) struct ApiAccess {
    pub base_url: String,
    pub key: String,
}

impl Relay {
    pub fn new(resolve: Resolve) -> Result<Arc<Self>> {
        Ok(Arc::new(Self {
            routes: Mutex::new(HashMap::new()),
            address: OnceCell::new(),
            cancel: CancellationToken::new(),
            client: http().redirect(reqwest::redirect::Policy::none()).build()?,
            resolve,
        }))
    }

    pub async fn access(self: &Arc<Self>, mode: ApiRoute) -> Result<ApiAccess> {
        let addr = self
            .address
            .get_or_try_init(|| async {
                let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
                let addr = listener.local_addr()?;
                let relay = self.clone();
                tokio::spawn(relay.listen(listener));
                Ok::<_, io::Error>(addr)
            })
            .await?;
        let mut routes = self.routes.lock().unwrap();
        let key = routes
            .entry(mode)
            .or_insert_with(|| format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple()));
        Ok(ApiAccess {
            base_url: format!("http://{addr}/{key}/v1"),
            key: key.clone(),
        })
    }

    pub async fn credentials(&self, route: ApiRoute) -> Result<Credentials> {
        (self.resolve)(route).await
    }

    pub fn reset(&self) {
        self.routes.lock().unwrap().clear();
    }

    pub fn close(&self) {
        self.reset();
        self.cancel.cancel();
    }

    async fn listen(self: Arc<Self>, listener: TcpListener) {
        loop {
            let stream = tokio::select! {
                result = listener.accept() => match result { Ok((stream,_)) => stream, Err(_) => return },
                _ = self.cancel.cancelled() => return,
            };
            let relay = self.clone();
            tokio::spawn(async move {
                let cancellation = relay.cancel.clone();
                let reply = service_fn(move |request| {
                    let relay = relay.clone();
                    async move { Ok::<_, std::convert::Infallible>(relay.respond(request).await) }
                });
                let mut http = hyper::server::conn::http1::Builder::new();
                http.keep_alive(true);
                tokio::select! {
                    _ = http.serve_connection(TokioIo::new(stream),reply) => {},
                    _ = cancellation.cancelled() => {},
                }
            });
        }
    }

    async fn respond(&self, request: Request<Incoming>) -> Response<Body> {
        let route = request.uri().path().trim_start_matches('/').split_once('/');
        let Some((token, path)) = route else {
            return problem(StatusCode::UNAUTHORIZED, "无效的共享 API 会话。");
        };
        if request
            .headers()
            .get("x-api-key")
            .and_then(|value| value.to_str().ok())
            != Some(token)
            && request
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("Bearer "))
                != Some(token)
        {
            return problem(StatusCode::UNAUTHORIZED, "无效的共享 API 会话。");
        }
        let mode = self
            .routes
            .lock()
            .unwrap()
            .iter()
            .find_map(|(mode, key)| (key == token).then(|| mode.clone()));
        let Some(mode) = mode else {
            return problem(StatusCode::UNAUTHORIZED, "无效的共享 API 会话。");
        };
        let path = path.trim_start_matches("v1/");
        let models = request.method() == Method::GET && path == "models";
        let wire = match path {
            "messages" => Some(Protocol::Messages),
            "chat/completions" => Some(Protocol::ChatCompletions),
            "responses" | "responses/compact" => Some(Protocol::Responses),
            _ => None,
        };
        if !models && (request.method() != Method::POST || wire.is_none()) {
            return problem(StatusCode::NOT_FOUND, "共享 API 路由不存在。");
        }
        let source = match (self.resolve)(mode).await {
            Ok(source) => source,
            Err(error) => return problem(StatusCode::BAD_GATEWAY, &safe(&error.to_string(), "")),
        };
        if models {
            return json_response(
                StatusCode::OK,
                json!({"object":"list","data":[{"id":source.endpoint.model,"object":"model","owned_by":"shared"}]}),
            );
        }
        let compact = path == "responses/compact";
        let result = self.forward(request, &source, wire.unwrap(), compact).await;
        result.unwrap_or_else(|error| {
            problem(
                StatusCode::BAD_GATEWAY,
                &safe(&error.to_string(), &source.key),
            )
        })
    }

    async fn forward(
        &self,
        request: Request<Incoming>,
        source: &Credentials,
        from: Protocol,
        compact: bool,
    ) -> Result<Response<Body>> {
        let to = source.endpoint.protocol;
        let (metadata, body) = request.into_parts();
        let compressed = Limited::new(body, LIMIT)
            .collect()
            .await
            .map_err(|_| anyhow::anyhow!("共享 API 请求超过 64 MB 或已中断。"))?
            .to_bytes();
        let encoding = metadata
            .headers
            .get(header::CONTENT_ENCODING)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        let input = read_request(&compressed, encoding)?;
        let translate = from != to;
        let streaming = !compact && input["stream"] == true;
        let model = nonempty(&input["model"])
            .unwrap_or(&source.endpoint.model)
            .to_owned();
        let (body, tools) = wire::request(input, from, to, &model, compact)?;
        let url = source.endpoint.url(compact && !translate)?;
        let content = if body["stream"] == true {
            "text/event-stream"
        } else {
            "application/json"
        };
        let mut request = self
            .client
            .post(url)
            .header(header::ACCEPT, content)
            .json(&body);
        if to == Protocol::Messages {
            request = request.header("x-api-key", &source.key).header(
                "anthropic-version",
                metadata
                    .headers
                    .get("anthropic-version")
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or("2023-06-01"),
            );
            if !translate {
                if let Some(beta) = metadata.headers.get("anthropic-beta") {
                    request = request.header("anthropic-beta", beta);
                }
            }
        } else {
            request = request.bearer_auth(&source.key);
        }
        let upstream = tokio::time::timeout(Duration::from_secs(120), request.send())
            .await
            .context("共享 API 连接超时。")?
            .map_err(|error| error.without_url())
            .context("无法连接共享 API。")?;
        let status = upstream.status();
        if !status.is_success() {
            let body: Value = upstream.json().await.unwrap_or_default();
            let fallback = format!("共享 API 返回 HTTP {}。", status.as_u16());
            let message = nonempty(&body["error"]["message"])
                .or_else(|| nonempty(&body["message"]))
                .unwrap_or(&fallback);
            let kind = nonempty(&body["error"]["type"]).unwrap_or("api_error");
            let code = nonempty(&body["error"]["code"]).map(|code| safe(code, &source.key));
            let status = if status.is_redirection() {
                StatusCode::BAD_GATEWAY
            } else {
                status
            };
            return Ok(json_response(
                status,
                json!({"type":"error","error":{"message":safe(message,&source.key),"type":safe(kind,&source.key),"code":code}}),
            ));
        }
        let media = upstream
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("application/json")
            .to_owned();
        if !translate {
            let body = StreamBody::new(upstream.bytes_stream().map(|bytes| {
                bytes
                    .map(Frame::data)
                    .map_err(|_| io::Error::other("共享 API 流已中断。"))
            }))
            .boxed_unsync();
            return Ok(response(status, &media, body));
        }
        let event_stream = media.contains("text/event-stream");
        let mut reply = wire::Reply::new(from, model, tools);
        if streaming {
            let (tx, rx) = mpsc::channel::<Bytes>(32);
            let key = source.key.clone();
            tokio::spawn(async move {
                let result = tokio::select! {
                    result = translate_reply(upstream,to,event_stream,&mut reply,Some(&tx)) => result,
                    _ = tx.closed() => return,
                };
                if let Err(error) = result {
                    let value = json!({"type":"error","error":{"type":"api_error","message":safe(&error.to_string(),&key)}});
                    let _ = tx.send(event_text("error", value)).await;
                    return;
                }
                reply.finish(false);
                let _ = flush(&tx, reply.drain()).await;
            });
            let body = StreamBody::new(stream::unfold(rx, |mut channel| async move {
                channel
                    .recv()
                    .await
                    .map(|bytes| (Ok::<_, io::Error>(Frame::data(bytes)), channel))
            }))
            .boxed_unsync();
            return Ok(response(StatusCode::OK, "text/event-stream", body));
        }
        translate_reply(upstream, to, event_stream, &mut reply, None).await?;
        Ok(json_response(StatusCode::OK, reply.finish(compact)))
    }
}

fn read_request(bytes: &[u8], encoding: &str) -> Result<Value> {
    fn decode(stream: impl Read) -> Result<Vec<u8>> {
        let mut output = Vec::new();
        stream.take(LIMIT as u64 + 1).read_to_end(&mut output)?;
        if output.len() > LIMIT {
            bail!("共享 API 请求超过 64 MB。");
        }
        Ok(output)
    }
    let decompressed = match encoding {
        "zstd" => Some(decode(zstd::stream::read::Decoder::new(bytes)?)?),
        "gzip" => Some(decode(flate2::read::GzDecoder::new(bytes))?),
        "" | "identity" => None,
        _ => bail!("不支持的共享 API 请求压缩格式。"),
    };
    let value: Value = serde_json::from_slice(decompressed.as_deref().unwrap_or(bytes))
        .context("共享 API 请求必须是 JSON 对象。")?;
    if !value.is_object() {
        bail!("共享 API 请求必须是 JSON 对象。");
    }
    Ok(value)
}

fn response(status: StatusCode, media: &str, body: Body) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, media)
        .header(header::CACHE_CONTROL, "no-store")
        .body(body)
        .unwrap_or_else(|_| {
            Response::new(
                Full::new(Bytes::new())
                    .map_err(|e| match e {})
                    .boxed_unsync(),
            )
        })
}

fn json_response(status: StatusCode, value: Value) -> Response<Body> {
    let bytes = Bytes::from(value.to_string());
    response(
        status,
        "application/json; charset=utf-8",
        Full::new(bytes).map_err(|e| match e {}).boxed_unsync(),
    )
}

fn problem(status: StatusCode, message: &str) -> Response<Body> {
    json_response(
        status,
        json!({"type":"error","error":{"type":"api_error","message":message}}),
    )
}

fn safe(message: &str, key: &str) -> String {
    let text = if key.is_empty() {
        message.to_owned()
    } else {
        message.replace(key, "[API Key]")
    };
    text.chars().take(800).collect()
}

fn event_text(event: &str, data: Value) -> Bytes {
    let data = if data == "[DONE]" {
        "[DONE]".into()
    } else {
        data.to_string()
    };
    let event = if event.is_empty() {
        String::new()
    } else {
        format!("event: {event}\n")
    };
    Bytes::from(format!("{event}data: {data}\n\n"))
}

async fn flush(tx: &mpsc::Sender<Bytes>, events: Vec<(String, Value)>) -> Result<()> {
    for (event, data) in events {
        tx.send(event_text(&event, data))
            .await
            .context("客户端已中断请求。")?;
    }
    Ok(())
}

async fn translate_reply(
    upstream: reqwest::Response,
    protocol: Protocol,
    event_stream: bool,
    reply: &mut wire::Reply,
    tx: Option<&mpsc::Sender<Bytes>>,
) -> Result<()> {
    if !event_stream {
        let body = upstream
            .json::<Value>()
            .await
            .map_err(|error| error.without_url())
            .context("无法读取上游模型回复。")?;
        reply.complete(&body, protocol)?;
        if let Some(tx) = tx {
            flush(tx, reply.drain()).await?;
        } else {
            reply.drain();
        }
        return Ok(());
    }
    let mut chunks = upstream.bytes_stream();
    let mut pending = BytesMut::new();
    let mut event = String::new();
    let mut data = String::new();
    let mut finished = false;
    'stream: while let Some(chunk) = chunks.next().await {
        pending.extend_from_slice(
            &chunk
                .map_err(|error| error.without_url())
                .context("上游模型流已中断。")?,
        );
        if pending.len() + data.len() > LIMIT {
            bail!("上游模型事件超过 64 MB。");
        }
        while let Some(index) = pending.iter().position(|byte| *byte == b'\n') {
            let mut line = pending.split_to(index + 1);
            line.truncate(index);
            if line.last() == Some(&b'\r') {
                line.truncate(line.len() - 1);
            }
            if line.is_empty() {
                if data == "[DONE]" {
                    finished = true;
                    break 'stream;
                }
                if !data.is_empty() {
                    let mut frame = serde_json::from_str::<Value>(&data)
                        .context("上游发出了无效的模型事件。")?;
                    if frame["type"].is_null() && !event.is_empty() {
                        frame["type"] = json!(event);
                    }
                    finished |= reply.stream(&frame, protocol)?;
                    if let Some(tx) = tx {
                        flush(tx, reply.drain()).await?;
                    } else {
                        reply.drain();
                    }
                }
                data.clear();
                event.clear();
                continue;
            }
            let line = std::str::from_utf8(&line).context("上游模型事件不是 UTF-8。")?;
            if let Some(value) = line.strip_prefix("data:") {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(value.trim_start());
            } else if let Some(value) = line.strip_prefix("event:") {
                event = value.trim().to_owned();
            }
        }
    }
    if !finished {
        bail!("上游模型流在结束标记前断开。");
    }
    Ok(())
}
