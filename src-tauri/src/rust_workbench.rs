#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use entrotect_core::{native, project_key, Catalog, Draft, Workbench};
use serde_json::{json, Value};
use std::{
    env, io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};
use tauri::Manager;

struct Profile {
    source: PathBuf,
    private: PathBuf,
    catalog: Mutex<Catalog>,
    ready: AtomicBool,
}

impl Profile {
    fn new() -> io::Result<Self> {
        let appdata = PathBuf::from(
            env::var_os("APPDATA").ok_or_else(|| io::Error::other("APPDATA unavailable"))?,
        );
        let source = env::var_os("ENTROTECT_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| appdata.join("EntroTectNative"));
        let private = env::var_os("ENTROTECT_RUST_PROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| appdata.join("EntroTectRustPreview"));
        std::fs::create_dir_all(&private)?;
        if source.exists() && source.canonicalize()? == private.canonicalize()? {
            return Err(io::Error::other("请选择独立的预览资料目录"));
        }
        let catalog = Mutex::new(native::catalog(&source, &private)?);
        Ok(Self {
            source,
            private,
            catalog,
            ready: AtomicBool::new(false),
        })
    }
    fn browse(&self, method: &str, p: &Value) -> io::Result<Value> {
        let requested = field(p, "workspace")?;
        let project = self
            .catalog
            .lock()
            .unwrap()
            .projects
            .iter()
            .find(|w| project_key(w) == project_key(requested))
            .cloned()
            .ok_or_else(|| io::Error::other("请先打开项目"))?;
        let relative = field(p, "path")?;
        if method == "files" {
            Ok(json!(native::files(Path::new(&project), relative)?))
        } else {
            Ok(json!(native::preview(Path::new(&project), relative)?))
        }
    }
    fn save(&self, scope: &str, draft: Draft) -> io::Result<()> {
        let mut catalog = self.catalog.lock().unwrap();
        let valid = catalog.chats.iter().any(|c| c.id == scope)
            || catalog
                .projects
                .iter()
                .any(|p| scope.strip_prefix("project:") == Some(project_key(p).as_str()));
        if !valid {
            return Err(io::Error::other("无效的草稿位置"));
        }
        let mut next: Workbench = catalog.board.clone();
        if draft.text.is_empty() && draft.notes.is_empty() {
            next.drafts.remove(scope);
        } else {
            next.drafts.insert(scope.into(), draft);
        }
        native::write_json(&self.private.join("workbench.json"), &next)?;
        catalog.board = next;
        Ok(())
    }
    fn call(&self, method: &str, p: Value) -> io::Result<Value> {
        match method {
            "catalog" => Ok(json!(*self.catalog.lock().unwrap())),
            "ready" => {
                self.ready.store(true, Ordering::Release);
                Ok(Value::Null)
            }
            "files" | "preview" => self.browse(method, &p),
            "messages" => {
                let id = field(&p, "id")?;
                if !self
                    .catalog
                    .lock()
                    .unwrap()
                    .chats
                    .iter()
                    .any(|c| c.id == id)
                {
                    return Err(io::Error::other("无效的对话 ID"));
                }
                Ok(json!(native::messages(&self.source, id)?))
            }
            "open_project" => {
                let Some(path) = rfd::FileDialog::new().pick_folder() else {
                    return Ok(Value::Null);
                };
                let name = path.to_string_lossy().into_owned();
                let mut catalog = self.catalog.lock().unwrap();
                if !catalog
                    .projects
                    .iter()
                    .any(|p| project_key(p) == project_key(&name))
                {
                    let path = self.private.join("opened-projects.json");
                    let mut list: Vec<String> = native::read_json(&path)?;
                    list.insert(0, name.clone());
                    native::write_json(&path, &list)?;
                    catalog.projects.insert(0, name.clone());
                }
                Ok(json!(name))
            }
            "save_draft" => {
                self.save(
                    field(&p, "scope")?,
                    serde_json::from_value(p["draft"].clone())?,
                )?;
                Ok(Value::Null)
            }
            _ => Err(io::Error::other("Unknown workbench action")),
        }
    }
}
fn field<'a>(p: &'a Value, key: &str) -> io::Result<&'a str> {
    p[key]
        .as_str()
        .ok_or_else(|| io::Error::other(format!("Missing {key}")))
}
#[tauri::command]
async fn rust_workbench(
    app: tauri::AppHandle,
    method: String,
    params: Value,
) -> Result<Value, String> {
    if method == "finish_close" {
        app.exit(0);
        return Ok(Value::Null);
    }
    tauri::async_runtime::spawn_blocking(move || app.state::<Profile>().call(&method, params))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}
fn main() {
    let profile = Profile::new().expect("Rust workbench profile");
    let mut context = tauri::generate_context!("rust-preview/tauri.conf.json");
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    profile
        .private
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .to_lowercase()
        .hash(&mut hash);
    context.config_mut().identifier =
        format!("app.entrotect.rustpreview.profile-{:x}", hash.finish());
    tauri::Builder::default()
        .manage(profile)
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.set_focus();
            }
        }))
        .invoke_handler(tauri::generate_handler![rust_workbench])
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.state::<Profile>().ready.load(Ordering::Acquire) {
                    if let Some(w) = window.get_webview_window("main") {
                        if w.eval("window.dispatchEvent(new Event('workbenchclose'))")
                            .is_ok()
                        {
                            api.prevent_close();
                        }
                    }
                }
            }
        })
        .run(context)
        .expect("EntroTect Rust workbench");
}
