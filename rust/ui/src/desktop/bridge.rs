use js_sys::{Function, Object, Promise, Reflect};
use serde::Serialize;
use serde_json::{json, Map, Value};
use wasm_bindgen::{closure::Closure, prelude::*};
use wasm_bindgen_futures::{future_to_promise, JsFuture};

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch, js_namespace = ["window", "__TAURI__", "core"], js_name = invoke)]
    async fn invoke(command: &str, arguments: JsValue) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_namespace = ["window", "__TAURI__", "event"], js_name = listen)]
    fn listen_inner(name: &str, callback: &Function) -> Result<Promise, JsValue>;
}

fn encode(value: &Value) -> Result<JsValue, JsValue> {
    value
        .serialize(&serde_wasm_bindgen::Serializer::json_compatible())
        .map_err(|error| JsValue::from_str(&error.to_string()))
}

fn decode(value: JsValue) -> Result<Value, JsValue> {
    if value.is_null() || value.is_undefined() {
        return Ok(Value::Null);
    }
    serde_wasm_bindgen::from_value(value).map_err(|error| JsValue::from_str(&error.to_string()))
}

fn locale() -> String {
    web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.document_element())
        .and_then(|root| root.get_attribute("lang"))
        .unwrap_or_default()
}

async fn dispatch(method: &str, params: Value) -> Result<JsValue, JsValue> {
    invoke(
        "desktop_call",
        encode(&json!({"method":method,"params":params,"locale":locale()}))?,
    )
    .await
}

pub async fn call(method: &str, params: Value) -> Result<Value, String> {
    dispatch(method, params)
        .await
        .and_then(decode)
        .map_err(|error| error.as_string().unwrap_or_else(|| format!("{error:?}")))
}

pub async fn action(name: &str, arguments: Value) -> Result<Value, String> {
    let window = web_sys::window().ok_or("Missing desktop window")?;
    let facade = Reflect::get(&window, &"entrotect".into()).map_err(message)?;
    let function = Reflect::get(&facade, &name.into())
        .map_err(message)?
        .dyn_into::<Function>()
        .map_err(message)?;
    let value = function
        .call1(&facade, &encode(&arguments).map_err(message)?)
        .map_err(message)?;
    JsFuture::from(Promise::resolve(&value))
        .await
        .and_then(decode)
        .map_err(message)
}

pub async fn subscribe(
    name: &str,
    handler: impl Fn(Value) + 'static,
) -> Result<Subscription, String> {
    let callback = Closure::<dyn Fn(JsValue)>::new(move |event: JsValue| {
        if let Ok(payload) = Reflect::get(&event, &JsValue::from_str("payload")).and_then(decode) {
            handler(payload);
        }
    });
    let listener = listen_inner(name, callback.as_ref().unchecked_ref()).map_err(message)?;
    let unlisten = JsFuture::from(listener)
        .await
        .map_err(message)?
        .dyn_into::<Function>()
        .map_err(message)?;
    Ok(Subscription {
        unlisten,
        _callback: callback,
    })
}

fn message(error: JsValue) -> String {
    error.as_string().unwrap_or_else(|| format!("{error:?}"))
}

pub struct Subscription {
    unlisten: Function,
    _callback: Closure<dyn Fn(JsValue)>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let _ = self.unlisten.call0(&JsValue::UNDEFINED);
    }
}

// Keep the existing automation/test interface as a thin Tauri IPC facade.
// UI components call the same desktop commands directly.
pub fn expose() {
    let Some(window) = web_sys::window() else {
        return;
    };
    let facade = Object::new();
    let commands: &[(&str, &str, &[&str])] = &[
        ("bootstrap", "bootstrap", &[]),
        ("rememberRuntime", "runtime:selection", &[""]),
        ("saveWorkbench", "workbench:save", &["value"]),
        (
            "addProject",
            "project:add",
            &["workspace", "preferredHarness"],
        ),
        (
            "createProject",
            "project:create",
            &["parent", "name", "preferredHarness"],
        ),
        (
            "createConversation",
            "conversation:create",
            &["workspace", "harness"],
        ),
        ("loadConversation", "conversation:load", &["id"]),
        ("send", "conversation:send", &["id", "text", "submission"]),
        ("stop", "conversation:stop", &["id"]),
        ("switchHarness", "conversation:switch", &["id", "harness"]),
        ("selectModel", "conversation:selection", &["id", "modelId"]),
        (
            "selectReasoning",
            "conversation:reasoning",
            &["id", "level"],
        ),
        (
            "relocateConversation",
            "conversation:workspace",
            &["id", "workspace"],
        ),
        ("context", "conversation:context", &["id"]),
        (
            "answerApproval",
            "approval:answer",
            &["id", "allow", "answer"],
        ),
        ("saveSettings", "settings:save", &["settings", "keys"]),
        ("chooseDirectory", "dialog:directory", &[]),
        ("chooseExecutable", "dialog:executable", &[]),
        ("launchAgentLogin", "agent:login", &["harness"]),
        ("openPath", "path:open", &["path"]),
        ("openLink", "link:open", &["url"]),
        ("nativeModels", "models:native", &[""]),
        ("listCommands", "commands:list", &[""]),
        ("listPermissions", "permissions:list", &[""]),
        (
            "selectPermission",
            "conversation:permission",
            &["id", "harness", "mode"],
        ),
        ("listFiles", "workspace:files", &["workspace", "path"]),
        ("readFile", "workspace:read", &["workspace", "path"]),
        (
            "readFileReference",
            "workspace:read-reference",
            &["workspace", "reference"],
        ),
        (
            "searchFiles",
            "workspace:search",
            &["workspace", "query", "ticket"],
        ),
        ("cancelSearch", "workspace:cancel-search", &["ticket"]),
        (
            "reviewVersions",
            "workspace:versions",
            &["workspace", "paths"],
        ),
        ("gitStatus", "workspace:git", &["workspace"]),
        ("gitDiff", "workspace:diff", &["workspace", "path"]),
        ("accountUsage", "account:usage", &["harness", "refresh"]),
        ("tokenActivity", "account:activity", &[]),
        ("usageReport", "account:usage-report", &[]),
        ("harnessUpdateStatus", "runtime:updateStatus", &[]),
        ("checkHarnessUpdates", "runtime:checkUpdates", &[]),
        ("appUpdateStatus", "app:updateStatus", &[]),
        ("checkAppUpdate", "app:checkUpdate", &[]),
        ("installAppUpdate", "app:installUpdate", &[]),
    ];
    for &(name, method, keys) in commands {
        let function = Closure::<dyn Fn(JsValue, JsValue, JsValue) -> Promise>::new(
            move |a: JsValue, b: JsValue, c: JsValue| {
                future_to_promise(async move {
                    let params = if keys == [""] {
                        decode(a)?
                    } else {
                        let mut map = Map::new();
                        for (key, value) in keys.iter().zip([a, b, c]) {
                            if !value.is_undefined() {
                                map.insert((*key).to_owned(), decode(value)?);
                            }
                        }
                        Value::Object(map)
                    };
                    dispatch(method, params).await
                })
            },
        );
        let _ = Reflect::set(&facade, &JsValue::from_str(name), function.as_ref());
        function.forget();
    }
    let _ = Reflect::set(&window, &JsValue::from_str("entrotect"), &facade);
}
