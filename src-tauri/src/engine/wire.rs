use super::common::{nonempty, now_ms, rows, text, Protocol};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Clone, Debug)]
enum Part {
    Text(String),
    Thinking(String),
    Image(String),
    Call {
        id: String,
        name: String,
        args: String,
    },
    Result {
        id: String,
        body: String,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum Role {
    System,
    User,
    Assistant,
}

impl Role {
    fn from(value: &Value) -> Self {
        match text(value) {
            "system" | "developer" => Self::System,
            "assistant" => Self::Assistant,
            _ => Self::User,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

struct Message {
    role: Role,
    parts: Vec<Part>,
}

#[derive(Clone)]
pub(super) struct Tool {
    name: String,
    wire: String,
    namespace: Option<String>,
    custom: bool,
    schema: Value,
    description: Value,
}

fn as_json(value: &Value) -> String {
    value.as_str().map(str::to_owned).unwrap_or_else(|| {
        if value.is_null() {
            "{}".into()
        } else {
            value.to_string()
        }
    })
}

fn as_arguments(value: &str) -> Value {
    serde_json::from_str(value).unwrap_or_else(|_| json!({}))
}

fn collect_tools(array: &Value, namespace: Option<&str>, result: &mut Vec<Tool>) {
    for row in rows(array) {
        match text(&row["type"]) {
            "namespace" => {
                collect_tools(&row["tools"], nonempty(&row["name"]), result);
                continue;
            }
            "" | "function" | "custom" => {}
            _ => continue,
        }
        let spec = row.get("function").unwrap_or(row);
        let Some(name) = nonempty(&spec["name"]) else {
            continue;
        };
        let qualified = if let Some(namespace) = namespace {
            format!("{namespace}__{name}")
        } else {
            name.to_owned()
        };
        let mut wire: String = qualified
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if wire != qualified || wire.len() > 64 {
            wire.truncate(54);
            let fingerprint = format!("{:x}", Sha256::digest(qualified.as_bytes()));
            wire.push('_');
            wire.push_str(&fingerprint[..9]);
        }
        let custom = row["type"] == "custom";
        let schema = if custom {
            json!({"type":"object","properties":{"input":{"type":"string"}},"required":["input"]})
        } else {
            spec.get("parameters")
                .or_else(|| spec.get("input_schema"))
                .cloned()
                .unwrap_or_else(|| json!({"type":"object","properties":{}}))
        };
        result.push(Tool {
            name: name.into(),
            wire,
            namespace: namespace.map(str::to_owned),
            custom,
            schema,
            description: spec["description"].clone(),
        });
    }
}

fn wire_name<'a>(tools: &'a [Tool], name: &'a str, namespace: Option<&str>) -> &'a str {
    tools
        .iter()
        .find(|tool| tool.name == name && tool.namespace.as_deref() == namespace)
        .map(|tool| tool.wire.as_str())
        .unwrap_or(name)
}

fn output(value: &Value) -> String {
    if value.is_array()
        && rows(value)
            .iter()
            .all(|part| matches!(text(&part["type"]), "text" | "input_text" | "output_text"))
    {
        return rows(value)
            .iter()
            .filter_map(|part| nonempty(&part["text"]))
            .collect::<Vec<_>>()
            .join("\n");
    }
    as_json(value)
}

fn parts(value: &Value, tools: &[Tool]) -> Result<Vec<Part>> {
    if let Some(content) = nonempty(value) {
        return Ok(vec![Part::Text(content.to_owned())]);
    }
    let mut content = Vec::new();
    for block in rows(value) {
        let part = match text(&block["type"]) {
            "text" | "input_text" | "output_text" => Part::Text(text(&block["text"]).into()),
            "thinking" | "reasoning_text" | "summary_text" => Part::Thinking(
                block
                    .get("thinking")
                    .or_else(|| block.get("text"))
                    .map(text)
                    .unwrap_or_default()
                    .into(),
            ),
            "input_image" | "image_url" | "image" => {
                let source = &block["source"];
                let mut url = String::new();
                if source["type"] == "base64" {
                    url = format!(
                        "data:{};base64,{}",
                        text(&source["media_type"]),
                        text(&source["data"])
                    );
                } else if let Some(value) = [
                    &source["url"],
                    &block["image_url"]["url"],
                    &block["image_url"],
                ]
                .into_iter()
                .find_map(nonempty)
                {
                    url = value.to_owned();
                }
                if url.is_empty()
                    && (source.get("file_id").is_some() || block.get("file_id").is_some())
                {
                    bail!("切换 API 协议时，请使用内联图片或图片 URL。");
                }
                if url.is_empty() {
                    continue;
                }
                Part::Image(url)
            }
            "document" | "input_file" | "file" => {
                bail!("此 API 协议转换支持文本与图片。请用工作区文件路径提供文档。")
            }
            "tool_use" => Part::Call {
                id: text(&block["id"]).into(),
                name: wire_name(tools, text(&block["name"]), None).into(),
                args: as_json(&block["input"]),
            },
            "tool_result" => Part::Result {
                id: text(&block["tool_use_id"]).into(),
                body: output(&block["content"]),
            },
            _ => continue,
        };
        content.push(part);
    }
    Ok(content)
}

fn reasoning(frame: &Value) -> Vec<&str> {
    let raw = rows(&frame["content"]);
    let source = if raw.is_empty() {
        rows(&frame["summary"])
    } else {
        raw
    };
    source
        .iter()
        .filter_map(|part| nonempty(&part["text"]))
        .collect()
}

fn push(messages: &mut Vec<Message>, role: Role, mut parts: Vec<Part>) {
    if parts.is_empty() {
        return;
    }
    if let Some(tail) = messages.last_mut().filter(|tail| tail.role == role) {
        tail.parts.append(&mut parts);
    } else {
        messages.push(Message { role, parts });
    }
}

fn messages(body: &Value, from: Protocol, tools: &[Tool]) -> Result<Vec<Message>> {
    let mut result = Vec::new();
    if from == Protocol::Responses {
        push(
            &mut result,
            Role::System,
            parts(&body["instructions"], tools)?,
        );
        if body["input"].is_string() {
            push(&mut result, Role::User, parts(&body["input"], tools)?);
        }
        for item in rows(&body["input"]) {
            let (role, parts) = match text(&item["type"]) {
                "reasoning" => (
                    Role::Assistant,
                    reasoning(item)
                        .into_iter()
                        .map(|s| Part::Thinking(s.into()))
                        .collect(),
                ),
                "function_call" | "custom_tool_call" => {
                    let args = if item["type"] == "custom_tool_call" {
                        json!({"input":item["input"]}).to_string()
                    } else {
                        as_json(&item["arguments"])
                    };
                    (
                        Role::Assistant,
                        vec![Part::Call {
                            id: text(&item["call_id"]).into(),
                            name: wire_name(
                                tools,
                                text(&item["name"]),
                                nonempty(&item["namespace"]),
                            )
                            .into(),
                            args,
                        }],
                    )
                }
                "function_call_output" | "custom_tool_call_output" => (
                    Role::User,
                    vec![Part::Result {
                        id: text(&item["call_id"]).into(),
                        body: output(&item["output"]),
                    }],
                ),
                _ if item.get("role").is_some() => {
                    (Role::from(&item["role"]), parts(&item["content"], tools)?)
                }
                _ => continue,
            };
            push(&mut result, role, parts);
        }
    } else {
        if from == Protocol::Messages {
            push(&mut result, Role::System, parts(&body["system"], tools)?);
        }
        for item in rows(&body["messages"]) {
            if item["role"] == "tool" {
                push(
                    &mut result,
                    Role::User,
                    vec![Part::Result {
                        id: text(&item["tool_call_id"]).into(),
                        body: output(&item["content"]),
                    }],
                );
                continue;
            }
            let mut content = parts(&item["content"], tools)?;
            if let Some(reasoning) = nonempty(&item["reasoning_content"]) {
                content.insert(0, Part::Thinking(reasoning.into()));
            }
            for call in rows(&item["tool_calls"]) {
                let function = &call["function"];
                content.push(Part::Call {
                    id: text(&call["id"]).into(),
                    name: wire_name(tools, text(&function["name"]), None).into(),
                    args: as_json(&function["arguments"]),
                });
            }
            push(&mut result, Role::from(&item["role"]), content);
        }
    }
    Ok(result)
}

#[derive(Default)]
struct ChatParts {
    media: Vec<Value>,
    calls: Vec<Value>,
    thinking: Vec<String>,
}

impl ChatParts {
    fn finish(self, role: Role, target: &mut Vec<Value>) {
        if self.media.is_empty() && self.calls.is_empty() && self.thinking.is_empty() {
            return;
        }
        let content = if self.media.iter().all(|media| media["type"] == "text") {
            let text = self
                .media
                .iter()
                .map(|item| text(&item["text"]))
                .collect::<Vec<_>>()
                .join("\n");
            if text.is_empty() {
                Value::Null
            } else {
                json!(text)
            }
        } else {
            json!(self.media)
        };
        let mut item = json!({"role":role.name(),"content":content});
        if !self.calls.is_empty() {
            item["tool_calls"] = json!(self.calls);
        }
        if !self.thinking.is_empty() {
            item["reasoning_content"] = json!(self.thinking.join("\n"));
        }
        target.push(item);
    }
}

fn chat_request(messages: &[Message], preserve_thinking: bool) -> Vec<Value> {
    let mut result = Vec::new();
    for message in messages {
        let mut group = ChatParts::default();
        for part in &message.parts {
            match part {
                Part::Text(value) => group.media.push(json!({"type":"text","text":value})),
                Part::Image(url) => group
                    .media
                    .push(json!({"type":"image_url","image_url":{"url":url}})),
                Part::Thinking(value) if preserve_thinking => group.thinking.push(value.clone()),
                Part::Thinking(_) => {}
                Part::Call { id, name, args } => group.calls.push(
                    json!({"id":id,"type":"function","function":{"name":name,"arguments":args}}),
                ),
                Part::Result { id, body } => {
                    std::mem::take(&mut group).finish(message.role, &mut result);
                    result.push(json!({"role":"tool","tool_call_id":id,"content":body}));
                }
            }
        }
        group.finish(message.role, &mut result);
    }
    result
}

fn message_request(message: &Message, thinking: bool) -> Option<Value> {
    let mut content = Vec::new();
    for part in &message.parts {
        let value = match part {
            Part::Text(value) => json!({"type":"text","text":value}),
            Part::Image(url) => {
                let source = url
                    .strip_prefix("data:")
                    .and_then(|value| value.split_once(";base64,"))
                    .map(|(mime, data)| json!({"type":"base64","media_type":mime,"data":data}))
                    .unwrap_or_else(|| json!({"type":"url","url":url}));
                json!({"type":"image","source":source})
            }
            Part::Call { id, name, args } => {
                json!({"type":"tool_use","id":id,"name":name,"input":as_arguments(args)})
            }
            Part::Result { id, body } => {
                json!({"type":"tool_result","tool_use_id":id,"content":body})
            }
            Part::Thinking(value) if thinking => json!({"type":"thinking","thinking":value}),
            Part::Thinking(_) => continue,
        };
        content.push(value);
    }
    (!content.is_empty()).then(|| json!({"role":message.role.name(),"content":content}))
}

fn responses_request(messages: &[Message], thinking: bool) -> Vec<Value> {
    let mut result = Vec::new();
    for message in messages {
        let mut blocks = Vec::new();
        let flush = |blocks: &mut Vec<Value>, target: &mut Vec<Value>| {
            if !blocks.is_empty() {
                target.push(json!({"role":message.role.name(),"content":std::mem::take(blocks)}));
            }
        };
        for part in &message.parts {
            let item = match part {
                Part::Text(value) => {
                    blocks.push(json!({"type":if message.role == Role::Assistant {"output_text"} else {"input_text"}, "text":value}));
                    continue;
                }
                Part::Image(url) => {
                    blocks.push(json!({"type":"input_image","image_url":url}));
                    continue;
                }
                Part::Thinking(value) if thinking => {
                    json!({"type":"reasoning","content":[{"type":"reasoning_text","text":value}],"summary":[]})
                }
                Part::Thinking(_) => continue,
                Part::Call { id, name, args } => {
                    json!({"type":"function_call","call_id":id,"name":name,"arguments":args})
                }
                Part::Result { id, body } => {
                    json!({"type":"function_call_output","call_id":id,"output":body})
                }
            };
            flush(&mut blocks, &mut result);
            result.push(item);
        }
        flush(&mut blocks, &mut result);
    }
    result
}

fn chosen_tool(choice: &Value, protocol: Protocol, tools: &[Tool]) -> Option<Value> {
    if let Some(name) = nonempty(&choice["function"]["name"]).or_else(|| nonempty(&choice["name"]))
    {
        let name = wire_name(tools, name, nonempty(&choice["namespace"]));
        return Some(match protocol {
            Protocol::ChatCompletions => json!({"type":"function","function":{"name":name}}),
            Protocol::Messages => json!({"type":"tool","name":name}),
            Protocol::Responses => json!({"type":"function","name":name}),
        });
    }
    let value = if choice.is_string() {
        text(choice)
    } else {
        text(&choice["type"])
    };
    match (protocol, value) {
        (Protocol::Messages, "any" | "required") => Some(json!({"type":"any"})),
        (Protocol::Messages, "none" | "auto") => Some(json!({"type":value})),
        (_, "any" | "required") => Some(json!("required")),
        (_, "none" | "auto") => Some(json!(value)),
        _ => None,
    }
}

pub(super) fn request(
    input: Value,
    from: Protocol,
    to: Protocol,
    model: &str,
    compact: bool,
) -> Result<(Value, Vec<Tool>)> {
    let mut tools = Vec::new();
    collect_tools(&input["tools"], None, &mut tools);
    if from == to {
        let mut input = input;
        input["model"] = json!(model);
        return Ok((input, tools));
    }
    let mut messages = messages(&input, from, &tools)?;
    if compact {
        push(&mut messages, Role::User, vec![Part::Text(
            "Summarize this conversation for continuation. Preserve open requests, constraints, decisions, file paths, and tool results. Return only the summary.".into()
        )]);
    }
    let model_id = model.to_ascii_lowercase();
    let family = model_id.rsplit('/').next().unwrap_or_default();
    let deepseek = family.starts_with("deepseek-");
    let glm = family.starts_with("glm-");
    let openai = family.starts_with("gpt-5")
        || family.starts_with("gpt-6")
        || ["o1", "o3", "o4"]
            .iter()
            .any(|id| family == *id || family.starts_with(&format!("{id}-")));
    let effort = [
        &input["reasoning_effort"],
        &input["reasoning"]["effort"]["value"],
        &input["reasoning"]["effort"],
        &input["output_config"]["effort"],
    ]
    .into_iter()
    .find_map(nonempty)
    .unwrap_or_default();
    let off =
        matches!(effort, "none" | "off" | "disabled") || input["thinking"]["type"] == "disabled";
    let deepseek_effort = match effort {
        "minimal" | "low" => Some("low"),
        "medium" | "high" | "xhigh" => Some("high"),
        "max" | "ultra" => Some("max"),
        _ => None,
    }
    .filter(|_| !off);
    let thinking = if off {
        Some("disabled")
    } else if deepseek_effort.is_some()
        || matches!(text(&input["thinking"]["type"]), "enabled" | "adaptive")
    {
        Some("enabled")
    } else {
        None
    };
    let standard_effort = matches!(
        effort,
        "none" | "minimal" | "low" | "medium" | "high" | "xhigh"
    ) || (openai && matches!(effort, "max" | "disabled"));
    let max = ["max_output_tokens", "max_completion_tokens", "max_tokens"]
        .iter()
        .find_map(|key| input[*key].as_u64())
        .filter(|value| *value > 0);
    let mut body = json!({"model":model,"stream":!compact && input["stream"] == true});
    if !compact {
        if let Some(choice) = chosen_tool(&input["tool_choice"], to, &tools) {
            if !tools.is_empty() || choice == "none" {
                body["tool_choice"] = choice;
            }
        }
        if !tools.is_empty() {
            body["tools"] = json!(tools.iter().map(|tool| match to {
                Protocol::ChatCompletions => json!({"type":"function","function":{"name":tool.wire,"description":tool.description,"parameters":tool.schema}}),
                Protocol::Messages => json!({"name":tool.wire,"description":tool.description,"input_schema":tool.schema}),
                Protocol::Responses => json!({"type":"function","name":tool.wire,"description":tool.description,"parameters":tool.schema,"strict":false}),
            }).collect::<Vec<_>>());
        }
    }
    match to {
        Protocol::ChatCompletions => {
            if body["stream"] == true {
                body["stream_options"] = json!({"include_usage":true});
            }
            let preserve =
                deepseek || glm || family.starts_with("kimi-") || family.starts_with("moonshot-");
            body["messages"] = json!(chat_request(&messages, preserve));
            if let Some(max) = max {
                body[if openai {
                    "max_completion_tokens"
                } else {
                    "max_tokens"
                }] = json!(max);
            }
            if let Some(effort) = deepseek_effort.filter(|_| deepseek) {
                body["reasoning_effort"] = json!(effort);
            }
            if openai && standard_effort {
                body["reasoning_effort"] = json!(effort);
            }
            if let Some(thinking) = thinking.filter(|_| deepseek || glm) {
                body["thinking"] = json!({"type":thinking});
            }
        }
        Protocol::Messages => {
            let system = messages
                .iter()
                .filter(|message| message.role == Role::System)
                .flat_map(|message| &message.parts)
                .filter_map(|part| {
                    if let Part::Text(text) = part {
                        Some(text.as_str())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            if !system.is_empty() {
                body["system"] = json!(system);
            }
            body["messages"] = json!(messages
                .iter()
                .filter(|item| item.role != Role::System)
                .filter_map(|item| message_request(item, deepseek))
                .collect::<Vec<_>>());
            body["max_tokens"] = json!(max.unwrap_or(8192));
            if let Some(thinking) = thinking.filter(|_| deepseek) {
                body["thinking"] = json!({"type":thinking});
            }
            if let Some(effort) = deepseek_effort.filter(|_| deepseek) {
                body["output_config"] = json!({"effort":effort});
            }
        }
        Protocol::Responses => {
            body["input"] = json!(responses_request(&messages, deepseek));
            body["store"] = json!(false);
            if let Some(max) = max {
                body["max_output_tokens"] = json!(max);
            }
            if deepseek && off {
                body["reasoning"] = json!({"effort":"none"});
            } else if let Some(effort) = deepseek_effort.filter(|_| deepseek) {
                body["reasoning"] = json!({"effort":effort});
            } else if !deepseek && standard_effort {
                body["reasoning"] = json!({"effort":effort});
            }
        }
    }
    Ok((body, tools))
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Text,
    Thinking,
    Tool,
}

struct Block {
    source: String,
    kind: Kind,
    value: String,
    id: String,
    item_id: String,
    name: String,
    tool: Option<Tool>,
    tool_index: usize,
}

pub(super) struct Reply {
    wire: Protocol,
    model: String,
    tools: Vec<Tool>,
    id: String,
    time: i64,
    blocks: Vec<Block>,
    events: Vec<(String, Value)>,
    started: bool,
    stop: String,
    input: u64,
    output: u64,
    cached: Option<u64>,
    cache_written: u64,
    input_excludes_cache: bool,
    reasoning_tokens: u64,
}

impl Reply {
    pub fn new(wire: Protocol, model: String, tools: Vec<Tool>) -> Self {
        Self {
            wire,
            model,
            tools,
            id: format!("resp_ent_{}", Uuid::new_v4().simple()),
            time: now_ms() / 1000,
            blocks: Vec::new(),
            events: Vec::new(),
            started: false,
            stop: String::new(),
            input: 0,
            output: 0,
            cached: None,
            cache_written: 0,
            input_excludes_cache: false,
            reasoning_tokens: 0,
        }
    }

    fn event(&mut self, kind: &str, mut body: Value) {
        if !kind.is_empty() && body.is_object() {
            body["type"] = json!(kind);
        }
        self.events.push((kind.to_owned(), body));
    }

    pub fn drain(&mut self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.events)
    }

    fn usage(&mut self, usage: &Value, wire: Protocol) {
        let count = |paths: &[&str], old| {
            paths
                .iter()
                .find_map(|path| usage.pointer(path)?.as_u64())
                .unwrap_or(old)
        };
        self.input = count(&["/prompt_tokens", "/input_tokens"], self.input);
        self.output = count(&["/completion_tokens", "/output_tokens"], self.output);
        self.input_excludes_cache = wire == Protocol::Messages;
        self.cached = [
            "/cache_read_input_tokens",
            "/prompt_cache_hit_tokens",
            "/prompt_tokens_details/cached_tokens",
            "/input_tokens_details/cached_tokens",
        ]
        .iter()
        .find_map(|path| usage.pointer(path)?.as_u64())
        .or(self.cached);
        self.cache_written = count(&["/cache_creation_input_tokens"], self.cache_written);
        self.reasoning_tokens = count(
            &[
                "/completion_tokens_details/reasoning_tokens",
                "/output_tokens_details/reasoning_tokens",
            ],
            self.reasoning_tokens,
        );
    }

    fn usage_body(&self) -> Value {
        let cached = self.cached.unwrap_or(0);
        let all_input = if self.input_excludes_cache {
            self.input
                .saturating_add(cached)
                .saturating_add(self.cache_written)
        } else {
            self.input
        };
        let total = all_input.saturating_add(self.output);
        let mut body = match self.wire {
            Protocol::ChatCompletions => {
                json!({"prompt_tokens":all_input,"completion_tokens":self.output,"total_tokens":total,
                "completion_tokens_details":{"reasoning_tokens":self.reasoning_tokens}})
            }
            Protocol::Responses => {
                json!({"input_tokens":all_input,"output_tokens":self.output,"total_tokens":total,
                "output_tokens_details":{"reasoning_tokens":self.reasoning_tokens}})
            }
            Protocol::Messages => {
                json!({"input_tokens":all_input.saturating_sub(cached).saturating_sub(self.cache_written),"output_tokens":self.output})
            }
        };
        if let Some(cached) = self.cached {
            match self.wire {
                Protocol::ChatCompletions => {
                    body["prompt_tokens_details"] = json!({"cached_tokens":cached})
                }
                Protocol::Responses => {
                    body["input_tokens_details"] = json!({"cached_tokens":cached})
                }
                Protocol::Messages => body["cache_read_input_tokens"] = json!(cached),
            }
        }
        if self.wire == Protocol::Messages && self.cache_written > 0 {
            body["cache_creation_input_tokens"] = json!(self.cache_written);
        }
        body
    }

    fn has_tools(&self) -> bool {
        self.blocks.iter().any(|block| block.kind == Kind::Tool)
    }
    fn truncated(&self) -> bool {
        matches!(self.stop.as_str(), "length" | "max_tokens")
    }

    fn chat_delta(&mut self, delta: Value, finish: Option<&str>) {
        let mut body = json!({"id":self.id,"object":"chat.completion.chunk","model":self.model,"created":self.time,
            "choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
        if finish.is_some() {
            body["usage"] = self.usage_body();
        }
        self.event("", body);
    }

    fn start(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        match self.wire {
            Protocol::ChatCompletions => self.chat_delta(json!({"role":"assistant","content":""}), None),
            Protocol::Messages => self.event("message_start", json!({"message":{"id":self.id,"type":"message","role":"assistant",
                "model":self.model,"content":[],"stop_reason":null,"stop_sequence":null,"usage":self.usage_body()}})),
            Protocol::Responses => self.event("response.created", json!({"response":self.responses(false)})),
        }
    }

    fn message_block(block: &Block) -> Value {
        match block.kind {
            Kind::Text => json!({"type":"text","text":block.value}),
            Kind::Thinking => json!({"type":"thinking","thinking":block.value}),
            Kind::Tool => {
                json!({"type":"tool_use","id":block.id,"name":block.name,"input":as_arguments(&block.value)})
            }
        }
    }

    fn response_item(block: &Block, done: bool) -> Value {
        let status = if done { "completed" } else { "in_progress" };
        match block.kind {
            Kind::Text => {
                let content = if done {
                    json!([{"type":"output_text","text":block.value,"annotations":[]}])
                } else {
                    json!([])
                };
                json!({"id":block.item_id,"type":"message","role":"assistant","status":status,"content":content})
            }
            Kind::Thinking => {
                let content = if done {
                    json!([{"type":"summary_text","text":block.value}])
                } else {
                    json!([])
                };
                json!({"id":block.item_id,"type":"reasoning","status":status,"summary":content})
            }
            Kind::Tool => {
                let mut item = json!({"id":block.item_id,"type":"function_call","status":status,"call_id":block.id,"name":block.name,"arguments":block.value});
                if let Some(tool) = &block.tool {
                    if let Some(namespace) = &tool.namespace {
                        item["namespace"] = json!(namespace);
                    }
                    if tool.custom {
                        item["type"] = json!("custom_tool_call");
                        item["input"] = json!(text(&as_arguments(&block.value)["input"]));
                        item.as_object_mut().unwrap().remove("arguments");
                    }
                }
                item
            }
        }
    }

    fn responses(&self, done: bool) -> Value {
        let status = if !done {
            "in_progress"
        } else if self.truncated() {
            "incomplete"
        } else {
            "completed"
        };
        let mut response = json!({"id":self.id,"object":"response","model":self.model,"created_at":self.time,"status":status,"output":[],"usage":null});
        if done {
            response["output"] = json!(self
                .blocks
                .iter()
                .map(|block| Self::response_item(block, true))
                .collect::<Vec<_>>());
            response["usage"] = self.usage_body();
        }
        if status == "incomplete" {
            response["incomplete_details"] = json!({"reason":"max_output_tokens"});
        }
        response
    }

    fn add(&mut self, source: &str, kind: Kind, delta: &str, id: &str, name: &str) {
        if delta.is_empty() && kind != Kind::Tool {
            return;
        }
        self.start();
        let index = if let Some(index) = self.blocks.iter().position(|block| block.source == source)
        {
            index
        } else {
            let index = self.blocks.len();
            let tool_index = self
                .blocks
                .iter()
                .filter(|block| block.kind == Kind::Tool)
                .count();
            let tool = if kind == Kind::Tool {
                self.tools.iter().find(|tool| tool.wire == name).cloned()
            } else {
                None
            };
            let block = Block {
                source: source.into(),
                kind,
                value: String::new(),
                id: if id.is_empty() {
                    format!("call_{}_{index}", self.id)
                } else {
                    id.into()
                },
                item_id: format!("item_{}_{index}", self.id),
                name: tool
                    .as_ref()
                    .map(|tool| tool.name.clone())
                    .unwrap_or_else(|| name.into()),
                tool,
                tool_index,
            };
            match self.wire {
                Protocol::ChatCompletions if kind == Kind::Tool =>
                    self.chat_delta(json!({"tool_calls":[{"index":tool_index,"id":block.id,"type":"function","function":{"name":block.name,"arguments":""}}]}),None),
                Protocol::Messages => self.event("content_block_start", json!({"index":index,"content_block":Self::message_block(&block)})),
                Protocol::Responses => {
                    self.event("response.output_item.added", json!({"output_index":index,"item":Self::response_item(&block,false)}));
                    if kind == Kind::Text { self.event("response.content_part.added", json!({"item_id":block.item_id,"output_index":index,"content_index":0,
                        "part":{"type":"output_text","text":"","annotations":[]}})); }
                    if kind == Kind::Thinking { self.event("response.reasoning_summary_part.added", json!({"item_id":block.item_id,"output_index":index,"summary_index":0,
                        "part":{"type":"summary_text","text":""}})); }
                }
                _ => {}
            }
            self.blocks.push(block);
            index
        };
        if delta.is_empty() {
            return;
        }
        let block = &mut self.blocks[index];
        block.value.push_str(delta);
        let tool_index = block.tool_index;
        let item_id = block.item_id.clone();
        let custom = block.tool.as_ref().is_some_and(|tool| tool.custom);
        match self.wire {
            Protocol::ChatCompletions => self.chat_delta(match kind {
                Kind::Text => json!({"content":delta}), Kind::Thinking => json!({"reasoning_content":delta}),
                Kind::Tool => json!({"tool_calls":[{"index":tool_index,"function":{"arguments":delta}}]}),
            }, None),
            Protocol::Messages => self.event("content_block_delta", json!({"index":index,"delta":match kind {
                Kind::Text => json!({"type":"text_delta","text":delta}), Kind::Thinking => json!({"type":"thinking_delta","thinking":delta}),
                Kind::Tool => json!({"type":"input_json_delta","partial_json":delta}),
            }})),
            Protocol::Responses if !custom => self.event(match kind {
                Kind::Text => "response.output_text.delta", Kind::Thinking => "response.reasoning_summary_text.delta",
                Kind::Tool => "response.function_call_arguments.delta",
            }, json!({"item_id":item_id,"output_index":index,"content_index":0,"summary_index":0,"delta":delta})),
            _ => {},
        }
    }

    fn complete_block(&mut self, key: &str, kind: Kind, value: &str, id: &str, name: &str) {
        let length = self
            .blocks
            .iter()
            .find(|block| block.source == key)
            .map(|block| value.starts_with(&block.value).then_some(block.value.len()))
            .unwrap_or(Some(0));
        if let Some(length) = length {
            self.add(key, kind, &value[length..], id, name);
        }
    }

    pub fn stream(&mut self, frame: &Value, wire: Protocol) -> Result<bool> {
        if !frame["error"].is_null() || matches!(text(&frame["type"]), "error" | "response.failed")
        {
            bail!(
                "{}",
                nonempty(&frame["error"]["message"])
                    .or_else(|| nonempty(&frame["response"]["error"]["message"]))
                    .unwrap_or("上游模型流已中断。")
            );
        }
        match wire {
            Protocol::ChatCompletions => {
                self.usage(&frame["usage"], wire);
                let choice = &frame["choices"][0];
                self.chat_result(&choice["delta"], choice);
                Ok(nonempty(&choice["finish_reason"]).is_some())
            }
            Protocol::Messages => {
                let key = format!("block:{}", frame["index"].as_u64().unwrap_or_default());
                match text(&frame["type"]) {
                    "message_start" => self.usage(&frame["message"]["usage"], wire),
                    "content_block_start" => {
                        self.anthropic_block(&key, &frame["content_block"], true)
                    }
                    "content_block_delta" => {
                        let delta = &frame["delta"];
                        let (kind, value) = match text(&delta["type"]) {
                            "text_delta" => (Kind::Text, text(&delta["text"])),
                            "thinking_delta" => (Kind::Thinking, text(&delta["thinking"])),
                            "input_json_delta" => (Kind::Tool, text(&delta["partial_json"])),
                            _ => return Ok(false),
                        };
                        self.add(&key, kind, value, "", "");
                    }
                    "message_delta" => {
                        self.usage(&frame["usage"], wire);
                        self.stop = text(&frame["delta"]["stop_reason"]).into();
                    }
                    "message_stop" => return Ok(true),
                    _ => {}
                }
                Ok(false)
            }
            Protocol::Responses => {
                let item = &frame["item"];
                let index = frame["output_index"].as_u64().unwrap_or_default();
                let key = format!("item:{index}");
                let block = frame["summary_index"]
                    .as_u64()
                    .or_else(|| frame["content_index"].as_u64())
                    .unwrap_or_default();
                match text(&frame["type"]) {
                    "response.output_item.added" if item["type"] == "function_call" => self.add(
                        &key,
                        Kind::Tool,
                        text(&item["arguments"]),
                        text(&item["call_id"]),
                        text(&item["name"]),
                    ),
                    "response.function_call_arguments.delta" => {
                        self.add(&key, Kind::Tool, text(&frame["delta"]), "", "")
                    }
                    "response.output_text.delta" | "response.refusal.delta" => self.add(
                        &format!("{key}:{block}"),
                        Kind::Text,
                        text(&frame["delta"]),
                        "",
                        "",
                    ),
                    "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                        self.add(
                            &format!("{key}:{block}"),
                            Kind::Thinking,
                            text(&frame["delta"]),
                            "",
                            "",
                        )
                    }
                    "response.output_item.done" => self.response_result(&key, item),
                    "response.completed" | "response.incomplete" => {
                        self.usage(&frame["response"]["usage"], wire);
                        if frame["type"] == "response.incomplete" {
                            self.stop = "length".into();
                        }
                        if self.blocks.is_empty() {
                            self.complete(&frame["response"], wire)?;
                        }
                        return Ok(true);
                    }
                    _ => {}
                }
                Ok(false)
            }
        }
    }

    fn chat_result(&mut self, result: &Value, choice: &Value) {
        let fallback = |first: &str, second: &str| {
            nonempty(&result[first])
                .or_else(|| nonempty(&result[second]))
                .unwrap_or_default()
        };
        self.add(
            "thinking",
            Kind::Thinking,
            fallback("reasoning_content", "reasoning"),
            "",
            "",
        );
        self.add("text", Kind::Text, fallback("content", "refusal"), "", "");
        for (index, call) in rows(&result["tool_calls"]).iter().enumerate() {
            let index = call["index"].as_u64().unwrap_or(index as u64);
            self.add(
                &format!("tool:{index}"),
                Kind::Tool,
                text(&call["function"]["arguments"]),
                text(&call["id"]),
                text(&call["function"]["name"]),
            );
        }
        if let Some(stop) = nonempty(&choice["finish_reason"]) {
            self.stop = stop.to_owned();
        }
    }

    fn anthropic_block(&mut self, key: &str, block: &Value, streaming: bool) {
        match text(&block["type"]) {
            "text" => self.add(key, Kind::Text, text(&block["text"]), "", ""),
            "thinking" => self.add(key, Kind::Thinking, text(&block["thinking"]), "", ""),
            "tool_use" => {
                let initial = if streaming
                    && block["input"]
                        .as_object()
                        .is_none_or(|input| input.is_empty())
                {
                    String::new()
                } else {
                    as_json(&block["input"])
                };
                self.add(
                    key,
                    Kind::Tool,
                    &initial,
                    text(&block["id"]),
                    text(&block["name"]),
                );
            }
            _ => {}
        }
    }

    fn response_result(&mut self, key: &str, item: &Value) {
        match text(&item["type"]) {
            "function_call" => self.complete_block(
                key,
                Kind::Tool,
                &as_json(&item["arguments"]),
                text(&item["call_id"]),
                text(&item["name"]),
            ),
            "message" => {
                for (index, part) in rows(&item["content"]).iter().enumerate() {
                    let value = nonempty(&part["text"])
                        .or_else(|| nonempty(&part["refusal"]))
                        .unwrap_or_default();
                    self.complete_block(&format!("{key}:{index}"), Kind::Text, value, "", "");
                }
            }
            "reasoning" => {
                for (index, part) in reasoning(item).into_iter().enumerate() {
                    self.complete_block(&format!("{key}:{index}"), Kind::Thinking, part, "", "");
                }
            }
            _ => {}
        }
    }

    pub fn complete(&mut self, body: &Value, wire: Protocol) -> Result<()> {
        if !body["error"].is_null() {
            bail!(
                "{}",
                nonempty(&body["error"]["message"]).unwrap_or("上游模型请求失败。")
            );
        }
        self.usage(&body["usage"], wire);
        match wire {
            Protocol::ChatCompletions => {
                self.chat_result(&body["choices"][0]["message"], &body["choices"][0])
            }
            Protocol::Messages => {
                self.stop = text(&body["stop_reason"]).into();
                for (index, part) in rows(&body["content"]).iter().enumerate() {
                    self.anthropic_block(&format!("block:{index}"), part, false);
                }
            }
            Protocol::Responses => {
                if body["status"] == "incomplete" {
                    self.stop = "length".into();
                }
                for (index, item) in rows(&body["output"]).iter().enumerate() {
                    self.response_result(&format!("item:{index}"), item);
                }
            }
        }
        Ok(())
    }

    pub fn finish(&mut self, compact: bool) -> Value {
        self.start();
        let content = self
            .blocks
            .iter()
            .filter(|block| block.kind == Kind::Text)
            .map(|block| block.value.as_str())
            .collect::<String>();
        if compact {
            return json!({"id":self.id,"object":"response.compaction","created_at":self.time,"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":content}]}]});
        }
        match self.wire {
            Protocol::ChatCompletions => {
                let stop = if self.has_tools() {
                    "tool_calls"
                } else if self.truncated() {
                    "length"
                } else {
                    "stop"
                };
                let mut message = json!({"role":"assistant","content": if content.is_empty() {Value::Null} else {json!(content)}});
                let thinking = self
                    .blocks
                    .iter()
                    .filter(|block| block.kind == Kind::Thinking)
                    .map(|block| block.value.as_str())
                    .collect::<String>();
                if !thinking.is_empty() {
                    message["reasoning_content"] = json!(thinking);
                }
                if self.has_tools() {
                    message["tool_calls"] = json!(self.blocks.iter().filter(|block|block.kind==Kind::Tool)
                        .map(|block|json!({"id":block.id,"type":"function","function":{"name":block.name,"arguments":block.value}})).collect::<Vec<_>>());
                }
                self.chat_delta(json!({}), Some(stop));
                self.event("", json!("[DONE]"));
                json!({"id":self.id,"object":"chat.completion","created":self.time,"model":self.model,"usage":self.usage_body(),
                    "choices":[{"index":0,"message":message,"finish_reason":stop}]})
            }
            Protocol::Messages => {
                let stop = if self.has_tools() {
                    "tool_use"
                } else if self.truncated() {
                    "max_tokens"
                } else {
                    "end_turn"
                };
                for index in 0..self.blocks.len() {
                    self.event("content_block_stop", json!({"index":index}));
                }
                self.event("message_delta",json!({"delta":{"stop_reason":stop,"stop_sequence":null},"usage":self.usage_body()}));
                self.event("message_stop", json!({}));
                json!({"id":self.id,"type":"message","role":"assistant","model":self.model,"content":self.blocks.iter().map(Self::message_block).collect::<Vec<_>>(),
                    "stop_reason":stop,"stop_sequence":null,"usage":self.usage_body()})
            }
            Protocol::Responses => {
                let response = self.responses(true);
                for index in 0..self.blocks.len() {
                    let block = &self.blocks[index];
                    let item = Self::response_item(block, true);
                    let mut event = json!({"item_id":block.item_id,"output_index":index});
                    match block.kind {
                        Kind::Text => {
                            event["content_index"] = json!(0);
                            event["text"] = json!(block.value);
                            let fragment = json!({"item_id":block.item_id,"output_index":index,"content_index":0,"part":item["content"][0]});
                            self.event("response.output_text.done", event);
                            self.event("response.content_part.done", fragment);
                        }
                        Kind::Tool => {
                            let kind = if item["type"] == "custom_tool_call" {
                                "input"
                            } else {
                                "arguments"
                            };
                            event[kind] = item[kind].clone();
                            self.event(
                                if kind == "input" {
                                    "response.custom_tool_call_input.done"
                                } else {
                                    "response.function_call_arguments.done"
                                },
                                event,
                            );
                        }
                        _ => {}
                    }
                    self.event(
                        "response.output_item.done",
                        json!({"output_index":index,"item":item}),
                    );
                }
                self.event(
                    if self.truncated() {
                        "response.incomplete"
                    } else {
                        "response.completed"
                    },
                    json!({"response":response}),
                );
                response
            }
        }
    }
}

#[cfg(test)]
mod usage_tests {
    use super::*;

    #[test]
    fn cache_reads_and_writes_cross_protocols_without_double_counting() {
        let mut reply = Reply::new(Protocol::Responses, "fixture".into(), vec![]);
        reply.usage(&json!({"input_tokens":50,"cache_read_input_tokens":30,"cache_creation_input_tokens":20}),Protocol::Messages);
        reply.usage(&json!({"output_tokens":5}), Protocol::Messages);
        let usage = reply.usage_body();
        assert_eq!(usage["input_tokens"], 100);
        assert_eq!(usage["input_tokens_details"]["cached_tokens"], 30);
        assert_eq!(usage["total_tokens"], 105);
        let mut reply = Reply::new(Protocol::Messages, "fixture".into(), vec![]);
        reply.usage(
            &json!({"prompt_tokens":100,"completion_tokens":5}),
            Protocol::ChatCompletions,
        );
        assert!(reply.usage_body().get("cache_read_input_tokens").is_none());
        reply.usage(
            &json!({"prompt_cache_hit_tokens":30}),
            Protocol::ChatCompletions,
        );
        assert_eq!(reply.usage_body()["input_tokens"], 70);
        assert_eq!(reply.usage_body()["cache_read_input_tokens"], 30);
    }
}
