use super::super::{common::*, store::Store};
use anyhow::Result;
use chrono::{DateTime, Local, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io::{BufRead, BufReader},
    path::Path,
    sync::{Arc, Mutex},
    time::SystemTime,
};

#[derive(Default)]
pub(super) struct Activity(Arc<Mutex<HashMap<String, Log>>>);

struct Log {
    stamp: (Option<SystemTime>, u64),
    requests: Vec<Request>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    harness: Harness,
    time: i64,
    provider: Option<String>,
    model: Option<String>,
    tokens: u64,
    input: Option<u64>,
    output: Option<u64>,
    cached: Option<u64>,
    duration_ms: Option<u64>,
    first_content_ms: Option<u64>,
}

impl Activity {
    pub async fn read(&self, store: Arc<Store>, report: bool) -> Result<Value> {
        let cache = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let mut logs = cache.lock().unwrap();
            let chats = store.list();
            let mut active = HashSet::new();
            for chat in &chats {
                let id = field(chat, "id")?;
                let file = store.directory(id)?.join("native.jsonl");
                let Ok(meta) = fs::metadata(&file) else { continue };
                active.insert(id);
                let stamp = (meta.modified().ok(), meta.len());
                if logs.get(id).is_none_or(|log| log.stamp != stamp) {
                    let requests = read_log(&file)?;
                    logs.insert(id.to_owned(), Log { stamp, requests });
                }
            }
            logs.retain(|id, _| active.contains(id.as_str()));
            let records = logs.values().flat_map(|log| &log.requests);
            if report {
                let mut records: Vec<_> = records.collect();
                records.sort_unstable_by_key(|row| std::cmp::Reverse(row.time));
                return Ok(json!(records));
            }
            let mut daily = BTreeMap::<String, [u64; 5]>::new();
            for row in records {
                let Some(time) = DateTime::<Utc>::from_timestamp_millis(row.time) else { continue };
                let day = time.with_timezone(&Local).format("%Y-%m-%d").to_string();
                let counts = daily.entry(day).or_default();
                let index = Harness::ALL.iter().position(|h| *h == row.harness).unwrap();
                counts[index] = counts[index].saturating_add(row.tokens);
            }
            Ok(json!(daily.into_iter().map(|(day, t)| json!({"day":day,"deepseek":t[0],"zcode":t[1],"kimi":t[2],"opencode":t[3],"codex":t[4]})).collect::<Vec<_>>()))
        }).await?
    }
}

fn identified_provider(value: &Value) -> Option<&str> {
    nonempty(value)
        .filter(|key| !matches!(*key, "entrotect" | "entrotect_api" | "entrotect-shared"))
}

fn read_log(file: &Path) -> Result<Vec<Request>> {
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    let mut codex = HashMap::<String, Option<u64>>::new();
    let mut routes = HashMap::<(Harness, String), Value>::new();
    for line in BufReader::new(File::open(file)?).lines() {
        let line = line?;
        // Most lines in this file contain transcripts or tool events.
        if ![
            "summary-usage",
            "usage-route",
            "model-usage",
            "assistant/message",
            "model_request_completed",
            "thread/tokenUsage/updated",
            "turn/started",
        ]
        .iter()
        .any(|key| line.contains(key))
        {
            continue;
        }
        let Ok(row) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Ok(harness) = Harness::parse(&row["harness"]) else {
            continue;
        };
        let session = text(&row["runSessionId"]);
        let route_key = (harness, session.to_owned());
        if row["kind"] == "usage-route" {
            routes.insert(route_key, row);
            continue;
        }
        let route = routes.get(&route_key).unwrap_or(&Value::Null);
        let frame = &row["frame"];
        let p = &frame["params"];
        let mut record = |key: String, report: &Value, at: &Value| {
            let (Some(time), Some(tokens)) =
                (at.as_i64(), report["tokens"].as_u64().filter(|n| *n > 0))
            else {
                return;
            };
            if seen.insert((harness, session.to_owned(), key)) {
                result.push(Request {
                    harness,
                    time,
                    tokens,
                    provider: nonempty(&route["provider"])
                        .or_else(|| identified_provider(&report["provider"]))
                        .map(str::to_owned),
                    model: nonempty(&report["model"])
                        .or_else(|| nonempty(&route["model"]))
                        .map(str::to_owned),
                    input: report["input"].as_u64(),
                    output: report["output"].as_u64(),
                    cached: report["cached"].as_u64(),
                    duration_ms: report["durationMs"].as_u64(),
                    first_content_ms: report["firstContentMs"].as_u64(),
                });
            }
        };
        if row["kind"] == "summary-usage" {
            record("summary".into(), &row, &row["time"]);
            continue;
        }
        match harness {
            Harness::Deepseek
                if frame["method"] == "session.event"
                    && p["event"]["type"] == "assistant/message" =>
            {
                let data = &p["event"]["data"];
                let source = &data["message"]["source"];
                let id = nonempty(&data["message"]["id"])
                    .map(str::to_owned)
                    .or_else(|| p["event"]["seq"].as_u64().map(|seq| seq.to_string()));
                if let Some(id) = id {
                    let usage = &data["usage"];
                    record(
                        format!("{}:{id}", p["sessionId"]),
                        &json!({
                            "tokens":usage["totalTokens"], "input":super::super::projection::prompt_tokens(usage),
                            "output":usage["outputTokens"], "cached":usage["cacheReadTokens"],
                            "model":source["model"], "provider":source["provider"],
                        }),
                        &row["time"],
                    );
                }
            }
            Harness::Zcode => {
                let event = if frame["method"] == "session/event" {
                    p
                } else {
                    frame
                };
                let data = &event["payload"];
                if event["type"] == "session.updated"
                    && data["type"] == "model_request_completed"
                    && data["requestId"].is_string()
                {
                    let usage = &data["usage"];
                    record(
                        format!("{}:{}", data["requestId"], data["attempt"]),
                        &json!({
                            "tokens":usage["totalTokens"],"input":super::super::projection::prompt_tokens(usage),
                            "output":usage["outputTokens"],"cached":usage["cacheReadTokens"],
                            "model":data["modelId"],"provider":data["providerId"],"durationMs":data["durationMs"],
                            "firstContentMs":data.get("timeToFirstTextMs").or_else(||data.get("timeToFirstContentMs")),
                        }),
                        &row["time"],
                    );
                }
            }
            Harness::Kimi | Harness::Opencode if row["kind"] == "model-usage" => {
                for report in rows(&row["reports"]) {
                    if let Some(id) = nonempty(&report["id"]) {
                        record(id.to_owned(), report, &report["time"]);
                    }
                }
            }
            Harness::Codex if frame["method"] == "turn/started" => {
                codex
                    .entry(format!("{}:{}", p["threadId"], p["turn"]["id"]))
                    .or_insert(None);
            }
            Harness::Codex if frame["method"] == "thread/tokenUsage/updated" => {
                let key = format!("{}:{}", p["threadId"], p["turnId"]);
                let usage = &p["tokenUsage"];
                let last = &usage["last"];
                if let (Some(previous), Some(total), Some(count)) = (
                    codex.get_mut(&key),
                    usage["total"]["totalTokens"].as_u64(),
                    last["totalTokens"].as_u64(),
                ) {
                    if previous.is_some_and(|value| total <= value) {
                        continue;
                    }
                    let tokens = previous.map(|prev| total - prev).unwrap_or(count);
                    *previous = Some(total);
                    // If multiple updates were coalesced, only the total delta is known.
                    let known = last["totalTokens"].as_u64() == Some(tokens);
                    record(
                        format!("{key}:{total}"),
                        &json!({"tokens":tokens,
                            "input":known.then(||last["inputTokens"].as_u64()).flatten(),
                            "output":known.then(||last["outputTokens"].as_u64()).flatten(),
                            "cached":known.then(||last["cachedInputTokens"].as_u64()).flatten(),
                        }),
                        &row["time"],
                    );
                }
            }
            _ => {}
        }
    }
    Ok(result)
}
