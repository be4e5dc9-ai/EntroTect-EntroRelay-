use super::Result;
use crate::context::{completed_tool, empty, portable_text};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

struct Message {
    id: String,
    time: Value,
    info: Value,
    parts: Vec<Value>,
}

impl Message {
    fn visible(&self) -> bool {
        self.info["semantics"]["providerVisibility"] != "hidden"
    }
    fn summary(&self) -> bool {
        self.info["summary"] == true
            || matches!(
                self.info["semantics"]["kind"].as_str(),
                Some("compact_summary" | "compact-summary")
            )
    }
    fn marker(&self) -> Option<&Value> {
        self.parts.iter().rev().find(|part| {
            part["type"] == "compaction"
                && (part["timelineStatus"].is_null()
                    || part["compactBoundary"]["summaryMessageIds"]
                        .as_array()
                        .is_some_and(|ids| ids.iter().any(|id| id == &self.id)))
        })
    }
    fn entries(&self) -> Vec<Value> {
        let info = &self.info;
        let role = &info["role"];
        if !matches!(role.as_str(), Some("user" | "assistant"))
            || matches!(
                info["semantics"]["kind"].as_str(),
                Some(
                    "system_reminder"
                        | "system-prompt"
                        | "runtime-context"
                        | "skill-catalog"
                        | "time-context"
                        | "timeline_event"
                        | "context-import"
                )
            )
        {
            return Vec::new();
        }
        self.parts.iter().filter_map(|part| {
            let at = part["time"].get("start").filter(|v| !v.is_null()).unwrap_or(&self.time);
            let text = part["text"].as_str().filter(|text| !empty(text));
            match part["type"].as_str() {
                Some("text") => text.map(|text| json!({"role":role,"text":text,"time":at})),
                Some("reasoning") => text.map(|text| json!({"kind":"reasoning","text":text,"time":at})),
                Some("tool") => {
                    let state = &part["state"];
                    let time = state["time"].get("start").filter(|value| !value.is_null()).unwrap_or(&self.time);
                    let input = state.get("input").filter(|value| !value.is_null()).cloned().unwrap_or_else(|| json!({}));
                    let mut tool = json!({
                        "kind":"tool","callId":part["callID"].as_str()?,"name":part["tool"].as_str()?,
                        "arguments":portable_text(&input),"time":time,
                    });
                    if matches!(state["status"].as_str(), Some("completed" | "error")) {
                        tool["status"]=state["status"].clone(); let result = state.get("output").filter(|value| !value.is_null()).unwrap_or(&state["error"]);
                        tool["output"] = json!(portable_text(result));
                    }
                    if let Some(end) = state["time"].get("end") {
                        tool["endedAt"] = end.clone();
                    }
                    Some(tool)
                }
                _ => None,
            }
        }).collect()
    }
}

pub(super) fn read(data: Value) -> Result<(Vec<Value>, Vec<Value>)> {
    let mut ordered = Vec::new();
    let mut positions = HashMap::new();
    for row in data["messages"].as_array().ok_or("ZCode 消息记录无效")? {
        let id = row["id"].as_str().ok_or("ZCode 消息缺少 ID")?;
        positions.insert(id, ordered.len());
        ordered.push(Message {
            id: id.to_owned(),
            time: row["time"].clone(),
            info: serde_json::from_str(row["data"].as_str().ok_or("ZCode 消息内容无效")?)?,
            parts: Vec::new(),
        });
    }
    for row in data["parts"].as_array().ok_or("ZCode 内容记录无效")? {
        if let Some(index) = row["messageId"].as_str().and_then(|key| positions.get(key)) {
            ordered[*index].parts.push(serde_json::from_str(
                row["data"].as_str().ok_or("ZCode 内容无效")?,
            )?);
        }
    }
    let archive = ordered
        .iter()
        .filter(|message| message.info["entrotectResume"] != true && !message.summary())
        .flat_map(Message::entries)
        .collect();
    let Some((at, marker)) = ordered
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, message)| message.marker().map(|marker| (index, marker)))
    else {
        return Ok((
            archive,
            ordered
                .iter()
                .filter(|message| message.visible())
                .flat_map(Message::entries)
                .collect(),
        ));
    };

    let boundary = &marker["compactBoundary"];
    let mut summaries: HashSet<&str> = boundary["summaryMessageIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut retained = Vec::new();
    let mut following = at + 1;
    if marker["harnessBridgeResume"] != true && ordered[at].info["entrotectCheckpoint"] != true {
        let inline = marker["summary"].as_str().filter(|text| !empty(text));
        if summaries.is_empty() {
            if let Some(id) = marker["summaryMessageId"].as_str() {
                summaries.insert(id);
            } else if inline.is_none() {
                if let Some((index, summary)) = ordered
                    .iter()
                    .enumerate()
                    .skip(following)
                    .find(|(_, message)| message.summary())
                {
                    summaries.insert(&summary.id);
                    following = index + 1;
                }
            }
        }
        let text = inline.map(str::to_owned).unwrap_or_else(|| {
            ordered
                .iter()
                .filter(|message| summaries.contains(message.id.as_str()))
                .flat_map(|message| &message.parts)
                .filter(|part| part["type"] == "text")
                .filter_map(|part| part["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        });
        if empty(&text) {
            return Err("ZCode 压缩边界缺少已保存的摘要".into());
        }
        retained.push(json!({"role":"assistant","text":format!("之前的会话摘要\n{text}"),"time":ordered[at].time}));
    }
    let find = |value: &Value| {
        value
            .as_str()
            .and_then(|id| ordered.iter().position(|message| message.id == id))
    };
    let tail = find(&boundary["preservedSegment"]["headMessageId"]).or_else(|| {
        if boundary.is_null() || boundary["keptMessageCount"].as_u64().unwrap_or_default() > 0 {
            find(&marker["tail_start_id"])
        } else {
            None
        }
    });
    let tail_end = find(&boundary["preservedSegment"]["tailMessageId"]);
    for (index, message) in ordered.iter().enumerate() {
        let in_tail = tail.is_some_and(|head| {
            index >= head && index <= tail_end.filter(|end| *end >= head).unwrap_or(at)
        });
        if (index >= following || in_tail)
            && message.visible()
            && !summaries.contains(message.id.as_str())
        {
            retained.extend(message.entries());
        }
    }
    Ok((archive, retained))
}

pub(super) fn encode(context: &Value) -> Vec<Value> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum View {
        Both,
        Archive,
        Resume,
    }
    fn records(entries: &Value, view: View) -> Vec<Value> {
        let mut seen = HashSet::new();
        entries
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let role = entry["role"].as_str().unwrap_or("assistant");
                let user = role == "user";
                let present = if view == View::Resume {
                    "hidden"
                } else {
                    "visible"
                };
                let mut info = json!({"role":role,"semantics":{
                    "origin":if user {"real_user"} else {"agent_runtime"},
                    "kind":if user {"user_prompt"} else {"assistant_response"},
                    "uiVisibility":present,"transcriptVisibility":present,
                    "providerVisibility":if view == View::Archive {"hidden"} else {"visible"}
                }});
                if view == View::Resume {
                    info["entrotectResume"] = json!(true);
                }
                if !user {
                    info["cost"] = json!(0);
                    info["tokens"] =
                        json!({"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}});
                }
                let time = &entry["time"];
                let span = json!({"start":time,"end":time});
                let part = if entry["role"].is_string() {
                    json!({"type":"text","text":entry["text"],"time":span})
                } else if entry["kind"] == "reasoning" {
                    json!({"type":"reasoning","text":entry["text"],"time":span})
                } else if completed_tool(entry, &mut seen) {
                    let args = entry["arguments"].as_str().unwrap_or_default();
                    let input = serde_json::from_str::<Value>(args)
                        .ok()
                        .filter(Value::is_object)
                        .unwrap_or_else(|| json!({"input":args}));
                    if matches!(entry["status"].as_str(),Some("error"|"failed"|"cancelled"|"interrupted")){
                    json!({"type":"tool","callID":entry["callId"],"tool":entry["name"],"state":{"status":"error","input":input,"error":entry["output"],"time":span}})
                    }else{ json!({"type":"tool","callID":entry["callId"],"tool":entry["name"],
                    "state":{"status":"completed","input":input,"output":entry["output"],
                        "time":{"start":time,"end":entry.get("endedAt").unwrap_or(time)}}})}
                } else {
                    return None;
                };
                Some(json!({"time":time,"info":info,"parts":[part]}))
            })
            .collect()
    }
    let retained = &context["retained"];
    if context["separate"] != true {
        return records(retained, View::Both);
    }
    let mut archive = records(&context["archive"], View::Archive);
    if archive.is_empty() {
        return records(retained, View::Both);
    }
    archive.push(json!({
        "time":retained.get(0).and_then(|entry| entry["time"].as_u64()).unwrap_or_default(),
        "info":{"role":"user","entrotectCheckpoint":true,"semantics":{
            "origin":"agent_runtime","kind":"compact_summary","uiVisibility":"hidden",
            "transcriptVisibility":"hidden","providerVisibility":"visible"
        }},
        "parts":[{"type":"text","text":"以下是该会话保留的续聊上下文。"}]
    }));
    archive.extend(records(retained, View::Resume));
    archive
}
