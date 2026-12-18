use super::*;
fn strings(v: &Value) -> Result<Value> {
    ensure!(
        v.is_null()
            || v.as_object()
                .is_some_and(|m| m.values().all(Value::is_string)),
        "Expected a string map"
    );
    Ok(Value::Object(object(v)))
}
pub fn normalize(v: &Value) -> Result<Value> {
    let mut c = json!({});
    if let Some(url) = nonempty(&v["url"]) {
        let uri = reqwest::Url::parse(url).map_err(|_| anyhow!("Invalid URL"))?;
        ensure!(
            v["command"].is_null()
                && matches!(uri.scheme(), "http" | "https")
                && uri.username().is_empty()
                && uri.password().is_none(),
            "Invalid HTTP endpoint"
        );
        c["url"] = json!(url);
        c["transport"] = json!(if v["type"] == "sse" || v["transport"] == "sse" {
            "sse"
        } else {
            "http"
        });
        c["headers"] = strings(if v["http_headers"].is_object() {
            &v["http_headers"]
        } else {
            &v["headers"]
        })?;
        for (k, val) in object(&v["env_http_headers"]) {
            c["headers"][k] = json!(format!("{{env:{}}}", text(&val)));
        }
        if let Some(key) = nonempty(&v["bearer_token_env_var"]) {
            c["headers"]["Authorization"] = json!(format!("Bearer {{env:{key}}}"));
        }
    } else {
        let parts = rows(&v["command"]);
        let cmd = nonempty(&v["command"])
            .or_else(|| parts.first().and_then(nonempty))
            .context("Missing command or URL")?;
        let args = if parts.is_empty() {
            ensure!(v["args"].is_null() || v["args"].is_array(), "Invalid args");
            rows(&v["args"])
        } else {
            &parts[1..]
        };
        ensure!(args.iter().all(Value::is_string), "Invalid arguments");
        c = json!({"transport":"stdio","command":cmd,"args":args,"env":strings(if v["environment"].is_object(){&v["environment"]}else{&v["env"]})?});
        for k in rows(&v["env_vars"]).iter().filter_map(nonempty) {
            c["env"][k] = json!(format!("{{env:{k}}}"));
        }
        if let Some(dir) = nonempty(&v["cwd"]) {
            c["cwd"] = json!(dir);
        }
    }
    for k in [
        "enabled_tools",
        "disabled_tools",
        "tools",
        "tool_timeout_sec",
        "startup_timeout_sec",
        "oauth",
    ] {
        if !v[k].is_null() {
            c[k] = v[k].clone();
        }
    }
    Ok(c)
}
pub fn parse(body: &str) -> Result<Value> {
    if let Ok(v) = serde_json::from_str(body) {
        return Ok(v);
    }
    if let Ok(t) = toml::from_str::<toml::Value>(body) {
        return Ok(serde_json::to_value(t)?);
    }
    json5::from_str(body).map_err(|_| anyhow!("Invalid JSON / TOML"))
}
pub fn candidates(v: &Value, name: &str, origin: &str) -> Vec<Candidate> {
    let map = if v["mcpServers"].is_object() {
        &v["mcpServers"]
    } else if v["mcp_servers"].is_object() {
        &v["mcp_servers"]
    } else if v["mcp"]["servers"].is_object() {
        &v["mcp"]["servers"]
    } else if v["mcp"].is_object() {
        &v["mcp"]
    } else if v["command"].is_string() || v["command"].is_array() || v["url"].is_string() {
        return vec![make(name, v, origin)];
    } else {
        v
    };
    object(map)
        .into_iter()
        .map(|(k, value)| make(&k, &value, origin))
        .collect()
}
fn make(name: &str, v: &Value, origin: &str) -> Candidate {
    let mut item = Candidate::mcp(name, v, origin.to_string())
        .unwrap_or_else(|_| Candidate::invalid(name, "Invalid MCP configuration"));
    item.disabled = v["disabled"] == true || v["enabled"] == false || v["enable"] == false;
    item
}
pub fn resolve(mut c: Value) -> Result<Value> {
    let pattern =
        regex::Regex::new(r"\$\{([A-Za-z_][A-Za-z_0-9]*)\}|\{env:([A-Za-z_][A-Za-z_0-9]*)\}")?;
    fn visit(v: &mut Value, re: &regex::Regex) -> Result<()> {
        match v {
            Value::Object(m) => {
                for val in m.values_mut() {
                    visit(val, re)?
                }
            }
            Value::Array(a) => {
                for val in a {
                    visit(val, re)?
                }
            }
            Value::String(s) => {
                let mut missing = None;
                let result = re
                    .replace_all(s, |c: &regex::Captures| {
                        let key = c.get(1).or_else(|| c.get(2)).unwrap().as_str();
                        std::env::var(key).unwrap_or_else(|_| {
                            missing = Some(key.to_owned());
                            String::new()
                        })
                    })
                    .into_owned();
                if let Some(key) = missing {
                    bail!("Missing environment variable: {key}")
                }
                *s = result;
            }
            _ => {}
        }
        Ok(())
    }
    visit(&mut c, &pattern)?;
    Ok(c)
}
pub fn summary(c: &Value) -> String {
    if let Some(s) = nonempty(&c["command"]) {
        return format!(
            "{} · {} args · env [{}]",
            Path::new(s)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy(),
            rows(&c["args"]).len(),
            object(&c["env"])
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    reqwest::Url::parse(text(&c["url"]))
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_default()
}
pub fn changes(a: &Value, b: &Value) -> Vec<String> {
    let mut keys = object(a)
        .keys()
        .chain(object(b).keys())
        .filter(|k| a[*k] != b[*k] && !k.starts_with('_'))
        .cloned()
        .collect::<Vec<_>>();
    keys.sort();
    keys.dedup();
    keys
}
pub fn masked(c: &Value) -> Value {
    let mut v = c.clone();
    if v["oauth"].is_object() {
        v["oauth"] = json!("••••••");
    }
    for k in ["headers", "env"] {
        if let Some(m) = v.get_mut(k).and_then(Value::as_object_mut) {
            for val in m.values_mut() {
                *val = json!("••••••")
            }
        }
    }
    if let Some(args) = v.get_mut("args").and_then(Value::as_array_mut) {
        for a in args {
            if !text(a).starts_with('-') || text(a).contains('=') || text(a).len() > 40 {
                *a = json!("••••••")
            }
        }
    }
    if v["url"].is_string() {
        v["url"] = json!(format!("{}/…", summary(c)))
    }
    v
}
pub fn pairs(v: &Value) -> Value {
    json!(object(v)
        .into_iter()
        .map(|(k, v)| json!({"name":k,"value":v}))
        .collect::<Vec<_>>())
}
pub fn acp(name: &str, c: &Value) -> Value {
    if c["command"].is_string() {
        json!({"name":name,"command":c["command"],"args":c["args"],"env":pairs(&c["env"])})
    } else {
        json!({"name":name,"type":c["transport"],"url":c["url"],"headers":pairs(&c["headers"])})
    }
}
