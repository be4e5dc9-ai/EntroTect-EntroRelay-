use super::{common::*, history::portable_text};
use serde_json::{json, Value};
use std::collections::HashMap;
use uuid::Uuid;

pub fn text_blocks(blocks: &Value) -> String {
    if let Some(value) = blocks.as_str() {
        return value.into();
    }
    rows(blocks)
        .iter()
        .filter(|part| part["type"] == "text")
        .map(|part| text(&part["text"]))
        .collect::<Vec<_>>()
        .join("\n")
}

/// One entry per completed model request, including all steps of a tool-using turn.
#[derive(Default)]
pub struct TurnMetrics {
    pub changed: bool,
    requests: HashMap<String, (Option<u64>, Option<u64>, Option<u64>)>,
}

impl TurnMetrics {
    pub fn record(
        &mut self,
        id: String,
        output: Option<u64>,
        input: Option<u64>,
        cached: Option<u64>,
    ) {
        let reading = (output, input, cached);
        if self.requests.get(&id) != Some(&reading) {
            self.requests.insert(id, reading);
            self.changed = true;
        }
    }

    pub fn finish(&self, seconds: f64) -> Value {
        if self.requests.is_empty() {
            return Value::Null;
        }
        let output: Option<u64> = self.requests.values().map(|row| row.0).sum();
        let input: Option<u64> = self.requests.values().map(|row| row.1).sum();
        let cached: Option<u64> = self.requests.values().map(|row| row.2).sum();
        let speed = output.filter(|_| seconds > 0.).map(|n| n as f64 / seconds);
        let hit = input
            .zip(cached)
            .filter(|(total, hit)| *total > 0 && hit <= total)
            .map(|(total, hit)| 100. * hit as f64 / total as f64);
        json!({"tokensPerSecond":speed,"cacheHitPercent":hit})
    }
}
pub struct Projection {
    pub metrics: TurnMetrics,
    engine: Harness,
    run: String,
    items: HashMap<String, Value>,
    attempts: HashMap<String, (i64, i64)>,
    pub window: Option<u64>,
    pub context: Option<Value>,
    model: String,
    revision: u64,
}

impl Projection {
    pub fn new(engine: Harness, model: String, chat: &Value) -> Self {
        let revision = chat["revision"].as_u64().unwrap_or_default();
        let previous = &chat["contextUsage"];
        let window = if previous["harness"] == engine.id()
            && previous["modelId"] == model
            && previous["revision"].as_u64() == revision.checked_sub(1)
        {
            previous["windowTokens"].as_u64()
        } else {
            None
        };
        Self {
            metrics: TurnMetrics::default(),
            engine,
            run: Uuid::new_v4().to_string(),
            items: HashMap::new(),
            attempts: HashMap::new(),
            window,
            context: None,
            model,
            revision,
        }
    }

    pub fn update(&mut self, key: &str, patch: Value) -> Value {
        let id = format!("{}:{key}", self.run);
        let mut value = self.items.remove(&id).unwrap_or_else(|| {
            json!({"id":id,"kind":"assistant","text":"","time":now_ms(),
            "harness":self.engine,"runId":self.run})
        });
        value.as_object_mut().unwrap().extend(object(&patch));
        if value["kind"] == "tool" && (value["files"].is_null() || rows(&value["files"]).is_empty())
        {
            if let Ok(input) = serde_json::from_str::<Value>(text(&value["input"])) {
                let path = ["file_path", "filePath", "path"]
                    .iter()
                    .find_map(|key| nonempty(&input[*key]));
                let tool = text(&value["toolName"]).to_ascii_lowercase();
                let first = ["read", "edit", "write", "create", "replace"]
                    .into_iter()
                    .find(|prefix| {
                        tool.strip_prefix(prefix).is_some_and(|tail| {
                            tail.is_empty() || tail.starts_with("file") || tail.starts_with('_')
                        })
                    });
                if let (Some(path), Some(first)) = (path, first) {
                    value["files"] =
                        json!([{"path":path,"action":if first=="read"{"read"}else{"write"}}]);
                }
            }
        }
        self.items.insert(id, value.clone());
        value
    }

    fn delta(&mut self, key: &str, kind: &str, delta: &Value) -> Vec<Value> {
        let delta = text(delta);
        if delta.is_empty() {
            return vec![];
        }
        let previous = self
            .items
            .get(&format!("{}:{key}", self.run))
            .map(|old| text(&old["text"]))
            .unwrap_or_default();
        vec![self.update(
            key,
            json!({"kind":kind,"text":format!("{previous}{delta}")}),
        )]
    }

    pub fn has_text(&self, value: &str) -> bool {
        self.items
            .values()
            .any(|item| item["kind"] == "assistant" && item["text"] == value)
    }

    fn context(&mut self, used: Option<u64>, source: &str) {
        if let (Some(window), Some(used)) = (self.window.filter(|value| *value > 0), used) {
            self.context = Some(
                json!({"harness":self.engine,"modelId":self.model,"revision":self.revision,"usedTokens":used,"windowTokens":window,"source":source}),
            );
        }
    }

    pub fn native_usage(&mut self, report: &Value) {
        self.window = report["windowTokens"].as_u64();
        self.context(report["usedTokens"].as_u64(), "native-estimate");
    }

    pub fn agent(&mut self, frame: &Value) -> Vec<Value> {
        let data = &frame["params"];
        let id = text(&data["itemId"]);
        match text(&frame["method"]) {
            "thread/tokenUsage/updated" => {
                let usage = &data["tokenUsage"];
                if let Some(window) = usage["modelContextWindow"].as_u64() {
                    self.window = Some(window);
                }
                let last = &usage["last"];
                if let Some(sequence) = usage["total"]["totalTokens"].as_u64() {
                    self.metrics.record(
                        sequence.to_string(),
                        last["outputTokens"].as_u64(),
                        last["inputTokens"].as_u64(),
                        last["cachedInputTokens"].as_u64(),
                    );
                }
                self.context(total(&usage["last"]), "reported");
                Vec::new()
            }
            "session/update" => {
                let update = &data["update"];
                match text(&update["sessionUpdate"]) {
                    "agent_message_chunk" => {
                        self.delta("assistant", "assistant", &update["content"]["text"])
                    }
                    "agent_thought_chunk" => {
                        self.delta("reasoning", "reasoning", &update["content"]["text"])
                    }
                    "tool_call" | "tool_call_update" => {
                        let key = format!("tool:{}", text(&update["toolCallId"]));
                        let mut patch = json!({"kind":"tool"});
                        let kind = text(&update["kind"]);
                        if matches!(kind, "read" | "edit" | "delete" | "move")
                            && update["locations"].is_array()
                        {
                            patch["files"]=json!(rows(&update["locations"]).iter().filter_map(|location| {
                                Some(json!({"path":location["path"].as_str()?,"action":if kind=="read"{"read"}else{"write"}}))
                            }).collect::<Vec<_>>());
                        }
                        if let Some(title) = nonempty(&update["title"]) {
                            patch["toolName"] = json!(title);
                        }
                        if let Some(input) = update.get("rawInput") {
                            patch["input"] = json!(portable_text(input));
                        }
                        if let Some(status) = nonempty(&update["status"]) {
                            patch["status"] = json!(if status == "failed" {
                                "error"
                            } else if status == "completed" {
                                "done"
                            } else {
                                "running"
                            });
                        }
                        let output = rows(&update["content"])
                            .iter()
                            .filter_map(|item| {
                                nonempty(&item["content"]["text"])
                                    .or_else(|| nonempty(&item["diff"]))
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        if !output.is_empty() {
                            patch["text"] = json!(output);
                        } else if !update["rawOutput"].is_null() {
                            patch["text"] = json!(portable_text(&update["rawOutput"]));
                        }
                        vec![self.update(&key, patch)]
                    }
                    "usage_update" => {
                        self.native_usage(
                            &json!({"windowTokens":update["size"],"usedTokens":update["used"]}),
                        );
                        Vec::new()
                    }
                    _ => Vec::new(),
                }
            }
            "item/agentMessage/delta" => {
                self.delta(&format!("item:{id}"), "assistant", &data["delta"])
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                self.delta(&format!("thought:{id}"), "reasoning", &data["delta"])
            }
            "item/commandExecution/outputDelta" => {
                self.delta(&format!("tool:{id}"), "tool", &data["delta"])
            }
            "item/started" | "item/completed" => {
                let item = &data["item"];
                let id = text(&item["id"]);
                let done = frame["method"] == "item/completed";
                let status = if !done {
                    "running"
                } else if matches!(text(&item["status"]), "failed" | "declined" | "interrupted") {
                    "error"
                } else {
                    "done"
                };
                let (key, patch) = match text(&item["type"]) {
                    "agentMessage" if nonempty(&item["text"]).is_some() => (
                        format!("item:{id}"),
                        json!({"text":item["text"],"status":status}),
                    ),
                    "exitedReviewMode" if done && item["review"].is_string() => (
                        format!("review:{id}"),
                        json!({"text":item["review"],"status":status}),
                    ),
                    "reasoning" if done => {
                        let value = rows(&item["summary"])
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join("\n");
                        if value.is_empty() {
                            return Vec::new();
                        }
                        (
                            format!("thought:{id}"),
                            json!({"kind":"reasoning","text":value,"status":status}),
                        )
                    }
                    "commandExecution" | "fileChange" | "mcpToolCall" | "dynamicToolCall"
                    | "webSearch" => {
                        let mut patch = json!({"kind":"tool","status":status,"toolName":nonempty(&item["tool"]).unwrap_or(text(&item["type"]))});
                        if item["type"] == "fileChange" {
                            patch["files"] = json!(rows(&item["changes"])
                                .iter()
                                .filter_map(|change| Some(
                                    json!({"path":change["path"].as_str()?,"action":"write"})
                                ))
                                .collect::<Vec<_>>());
                        }
                        if item["command"].is_string() {
                            patch["input"] = item["command"].clone();
                        } else if let Some(args) = item.get("arguments") {
                            patch["input"] = json!(portable_text(args));
                        }
                        if let Some(output) = ["aggregatedOutput", "result", "output"]
                            .iter()
                            .find_map(|key| item.get(*key).filter(|value| !value.is_null()))
                        {
                            patch["text"] = json!(portable_text(output));
                        }
                        (format!("tool:{id}"), patch)
                    }
                    _ => return Vec::new(),
                };
                vec![self.update(&key, patch)]
            }
            _ => Vec::new(),
        }
    }

    pub fn deepseek_stream(&mut self, frame: &Value) -> Vec<Value> {
        let attempt = text(&frame["attemptId"]);
        if frame["type"] == "start" {
            self.attempts.insert(
                attempt.into(),
                (
                    frame["turn"].as_i64().unwrap_or_default(),
                    frame["step"].as_i64().unwrap_or_default(),
                ),
            );
            return Vec::new();
        }
        let Some((turn, step)) = self
            .attempts
            .get(attempt)
            .copied()
            .filter(|_| frame["type"] == "chunk")
        else {
            return Vec::new();
        };
        let chunk = &frame["chunk"];
        let (suffix, kind) = match text(&chunk["type"]) {
            "text-delta" => ("", "assistant"),
            "reasoning-delta" => (":thought", "reasoning"),
            _ => return Vec::new(),
        };
        self.delta(
            &format!("assistant:{turn}:{step}{suffix}"),
            kind,
            &chunk["text"],
        )
    }

    pub fn deepseek(&mut self, event: &Value) -> Vec<Value> {
        let data = &event["data"];
        match text(&event["type"]){
            "request/context"=>{self.window=data["contextWindow"].as_u64();Vec::new()},
            "assistant/message"=>{
                self.context(total(&data["usage"]),"reported");
                let key=format!("assistant:{}:{}",data["turn"],data["step"]);
                let usage=&data["usage"];
                self.metrics.record(key.clone(),usage["outputTokens"].as_u64(),prompt_tokens(usage),usage["cacheReadTokens"].as_u64());
                let content=&data["message"]["content"];
                let response=text_blocks(content);
                let mut out=Vec::new();
                if !response.is_empty(){out.push(self.update(&key,json!({"text":response})));}
                let thought=rows(content).iter().filter(|part|part["type"]=="reasoning").map(|part|text(&part["text"])).collect::<Vec<_>>().join("\n");
                if !thought.is_empty(){out.push(self.update(&format!("{key}:thought"),json!({"kind":"reasoning","text":thought})));}
                out
            },
            "tool/call"=>vec![self.update(&format!("tool:{}",text(&data["callId"])),
                json!({"kind":"tool","toolName":data["name"],"input":portable_text(&data["arguments"]),"status":"running"}))],
            "tool/result"=>{
                let result=&data["message"];
                let call=nonempty(&result["callId"]).or_else(||nonempty(&result["toolCallId"])).unwrap_or_default();
                vec![self.update(&format!("tool:{call}"),json!({"kind":"tool","text":text_blocks(&result["content"]),
                    "status":if result["isError"]==true{"error"}else{"done"}}))]
            }
            "command/run"=>vec![self.update(&format!("command:{}",text(&data["commandId"])),json!({"kind":"command",
                "commandName":data["name"],"input":portable_text(&data["args"]),"status":"running"}))],
            "command/done"=>vec![self.update(&format!("command:{}",text(&data["commandId"])),json!({"kind":"command",
                "text":text(&data["text"]),"status":if data["kind"]=="error"{"error"}else{"done"}}))],
            "turn/end" if data["reason"]["kind"]=="error"=>vec![self.update("error",json!({"kind":"error",
                "text":nonempty(&data["reason"]["error"]["message"]).unwrap_or("DeepSeek 本轮执行失败")}))],
            _=>Vec::new(),
        }
    }

    pub fn zcode(&mut self, event: &Value) -> Vec<Value> {
        let data = &event["payload"];
        match text(&event["type"]){
            "session.updated"=>{
                if data["type"]=="model_request_completed" {
                    if let Some(id)=data["requestId"].as_str(){
                        let usage=&data["usage"];
                        self.metrics.record(format!("{id}:{}",data["attempt"]),usage["outputTokens"].as_u64(),
                            prompt_tokens(usage),usage["cacheReadTokens"].as_u64());
                    }
                }
                let window=data["contextWindow"].as_u64().filter(|value|*value>0);
                if window.is_some(){self.window=window;}
                if data["status"]=="completed"&&data["operationId"].is_string()&&data["compactReason"].is_string(){
                    self.context(data["truePostCompactTokenCount"].as_u64().or_else(||data["postCompactTokenCount"].as_u64()),"native-estimate");
                }else if window.is_some()&&data["querySource"]!="compact"{self.context(total(&data["usage"]),"reported");}
                Vec::new()
            }
            "model.streaming"=>{
                let key=format!("stream:{}:{}",nonempty(&data["assistantMessageId"]).unwrap_or(text(&event["turnId"])),text(&data["kind"]));
                match text(&data["kind"]){
                    "text_delta"=>self.delta(&key,"assistant",&data["delta"]),
                    "reasoning_delta"=>self.delta(&key,"reasoning",&data["delta"]),
                    _=>Vec::new(),
                }
            }
            "part.delta"=>{
                let key=format!("part:{}",text(&data["partId"]));
                let kind=if data["field"]=="reasoning"{"reasoning"}else{"assistant"};
                self.delta(&key,kind,&data["delta"])
            }
            "part.upserted"|"part.started"=>{
                let part=data.get("part").unwrap_or(data);
                if !matches!(text(&part["type"]),"text"|"reasoning"){return Vec::new();}
                let id=nonempty(&part["id"]).unwrap_or(text(&data["partId"]));
                vec![self.update(&format!("part:{id}"),json!({"kind":if part["type"]=="reasoning"{"reasoning"}else{"assistant"},
                    "text":nonempty(&part["text"]).unwrap_or(text(&part["reasoning"]))}))]
            }
            "tool.updated"=>{
                let Some(id)=nonempty(&data["toolCallId"])else{return Vec::new();};
                let mut patch=json!({"kind":"tool","status":match text(&data["kind"]){
                    "failed"|"error"=>"error","completed"|"finished"|"result"=>"done",_=>"running"
                }});
                if !data["toolName"].is_null(){patch["toolName"]=data["toolName"].clone();}
                if let Some(input)=data.get("input"){patch["input"]=json!(portable_text(input));}
                if let Some(output)=data.get("result").or_else(||data.get("output")){patch["text"]=json!(portable_text(output));}
                vec![self.update(&format!("tool:{id}"),patch)]
            }
            "turn.failed"=>vec![self.update("error",json!({"kind":"error","text":nonempty(&data["error"]["message"]).unwrap_or(text(&data["message"]))}))],
            _=>Vec::new(),
        }
    }
}

fn total(usage: &Value) -> Option<u64> {
    usage["totalTokens"].as_u64().or_else(|| {
        let input = usage["inputTokens"].as_u64()?;
        Some(
            ["outputTokens", "cacheReadTokens", "cacheWriteTokens"]
                .iter()
                .filter_map(|key| usage[*key].as_u64())
                .fold(input, u64::saturating_add),
        )
    })
}

pub(super) fn prompt_tokens(usage: &Value) -> Option<u64> {
    usage["totalTokens"]
        .as_u64()?
        .checked_sub(usage["outputTokens"].as_u64()?)
}

#[cfg(test)]
mod metrics_tests {
    use super::*;
    #[test]
    fn multiple_requests_weight_the_cache_by_input_and_ignore_replayed_events() {
        let mut usage = TurnMetrics::default();
        assert!(usage.finish(1.).is_null());
        usage.record("a".into(), Some(12), Some(100), Some(80));
        usage.record("a".into(), Some(12), Some(100), Some(80));
        usage.record("b".into(), Some(8), Some(300), Some(0));
        assert_eq!(
            usage.finish(2.),
            json!({"tokensPerSecond":10.,"cacheHitPercent":20.})
        );
        usage.record("b".into(), Some(8), Some(300), None);
        assert!(usage.finish(2.)["cacheHitPercent"].is_null());
    }
}
