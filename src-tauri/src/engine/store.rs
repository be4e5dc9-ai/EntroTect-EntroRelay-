use super::common::{file_path, now_ms, rows, text, Harness};
use anyhow::{bail, Context, Result};
use entrotect_core::{native, project_key};
use serde_json::{json, Map, Value};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
};
use uuid::Uuid;

#[derive(Default)]
struct Index {
    chats: HashMap<String, Value>,
    order: Vec<String>,
    projects: Vec<String>,
    origins: Map<String, Value>,
}

pub struct Store {
    pub root: PathBuf,
    index: Mutex<Index>,
    display: Mutex<()>,
}

impl Store {
    pub fn open(root: PathBuf) -> Result<Self> {
        let chats = native::store(
            &root,
            &json!({"action":"loadIndex","index":"conversations"}),
        )?;
        let projects = native::store(&root, &json!({"action":"loadIndex","index":"projects"}))?;
        let mut index = Index::default();
        for chat in rows(&chats) {
            let id = text(&chat["id"]);
            if Uuid::parse_str(id).is_err() {
                continue;
            }
            let mut value = chat.clone();
            if active(&value) {
                value["uncertain"] = json!(matches!(
                    text(&value["state"]),
                    "running" | "waiting" | "stopping"
                ));
                value["state"] = json!("error");
                value["error"] = json!("上次运行被中断。请核对执行结果后继续。");
            }
            if index.chats.insert(id.into(), value).is_none() {
                index.order.push(id.into());
            }
        }
        for entry in rows(&projects) {
            let directory = entry.as_str().unwrap_or_else(|| text(&entry["workspace"]));
            if !Path::new(directory).is_absolute() {
                continue;
            }
            index.projects.push(directory.to_owned());
            if let Ok(origin) = Harness::parse(&entry["origin"]) {
                index.origins.insert(project_key(directory), json!(origin));
            }
        }
        Ok(Self {
            root,
            index: Mutex::new(index),
            display: Mutex::new(()),
        })
    }

    pub fn directory(&self, id: &str) -> Result<PathBuf> {
        if id.len() != 36 || Uuid::parse_str(id).is_err() {
            bail!("无效的对话 ID");
        }
        Ok(self.root.join("conversations").join(id))
    }

    pub fn create(&self, workspace: &str, harness: Harness, id: Option<&str>) -> Result<Value> {
        workspace_path(workspace, "请选择有效的工作目录")?;
        let now = now_ms();
        let id = id
            .map(str::to_owned)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let chat = json!({"id":id,"title":"新对话","workspace":workspace,"harness":harness,
            "createdAt":now,"updatedAt":now,"revision":0,"state":"idle","bindings":{}});
        self.save(chat.clone())?;
        Ok(chat)
    }

    pub fn get(&self, id: &str) -> Result<Value> {
        self.index
            .lock()
            .unwrap()
            .chats
            .get(id)
            .cloned()
            .context("对话不存在")
    }

    pub fn list(&self) -> Vec<Value> {
        sorted(&self.index.lock().unwrap())
    }

    pub fn save(&self, row: Value) -> Result<()> {
        let id = text(&row["id"]).to_owned();
        self.directory(&id)?;
        let mut index = self.index.lock().unwrap();
        let prior = index.chats.insert(id.clone(), row);
        if prior.is_none() {
            index.order.insert(0, id.clone());
        }
        let result = native::store(
            &self.root,
            &json!({"action":"saveIndex","index":"conversations","rows":sorted(&index)}),
        );
        if let Err(error) = result {
            if let Some(prior) = prior {
                index.chats.insert(id, prior);
            } else {
                index.chats.remove(&id);
                index.order.retain(|saved| saved != &id);
            }
            return Err(error.into());
        }
        Ok(())
    }

    pub fn save_branch(&self, mut row: Value) -> Result<()> {
        let id = text(&row["id"]).to_owned();
        self.directory(&id)?;
        let mut index = self.index.lock().unwrap();
        let mut next = Index {
            order: index.order.clone(),
            chats: index.chats.clone(),
            ..Default::default()
        };
        let root = row.get("lineage").cloned().unwrap_or_else(|| json!(id));
        for old in next.chats.values_mut() {
            if old["id"] == root || old["lineage"] == root {
                old["branchHidden"] = json!(true);
            }
        }
        row["branchHidden"] = json!(false);
        if next.chats.insert(id.clone(), row).is_none() {
            next.order.insert(0, id);
        }
        native::store(
            &self.root,
            &json!({"action":"saveIndex","index":"conversations","rows":sorted(&next)}),
        )?;
        index.chats = next.chats;
        index.order = next.order;
        Ok(())
    }

    pub fn projects(&self) -> (Vec<String>, Map<String, Value>) {
        let index = self.index.lock().unwrap();
        (index.projects.clone(), index.origins.clone())
    }

    pub fn add_project(&self, workspace: &str, harness: Option<Harness>) -> Result<String> {
        let directory = workspace_path(workspace, "请选择有效的项目目录")?;
        let directory = file_path(&directory).to_owned();
        let key = project_key(&directory);
        let mut index = self.index.lock().unwrap();
        let existing = index
            .projects
            .iter()
            .find(|entry| project_key(entry) == key)
            .cloned();
        if let Some(existing) = existing.as_ref() {
            if harness.is_none() || index.origins.contains_key(&key) {
                return Ok(existing.clone());
            }
        }
        let mut projects = index.projects.clone();
        let mut origins = index.origins.clone();
        if existing.is_none() {
            projects.insert(0, directory.clone());
        }
        if let Some(engine) = harness {
            origins.insert(key, json!(engine));
        }
        let stored: Vec<_> = projects
            .iter()
            .map(|workspace| {
                origins
                    .get(&project_key(workspace))
                    .map(|origin| json!({"workspace":workspace,"origin":origin}))
                    .unwrap_or_else(|| json!(workspace))
            })
            .collect();
        native::store(
            &self.root,
            &json!({"action":"saveIndex","index":"projects","rows":stored}),
        )?;
        index.projects = projects;
        index.origins = origins;
        Ok(existing.unwrap_or(directory))
    }

    pub fn create_project(
        &self,
        parent: &str,
        name: &str,
        origin: Option<Harness>,
    ) -> Result<String> {
        let parent = workspace_path(parent, "请选择有效的上级目录")?;
        let folder = name.trim();
        let stem = folder
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if folder.is_empty()
            || folder.ends_with('.')
            || folder
                .chars()
                .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
            || ["con", "conin$", "conout$", "prn", "aux", "nul"].contains(&stem.as_str())
            || ["com", "lpt"].iter().any(|prefix| {
                stem.strip_prefix(prefix)
                    .is_some_and(|n| n.chars().count() == 1 && "123456789¹²³".contains(n))
            })
        {
            bail!("请输入有效的 Windows 文件夹名称");
        }
        let directory = parent.join(folder);
        if let Err(error) = fs::create_dir(&directory) {
            if error.kind() == io::ErrorKind::AlreadyExists {
                bail!("该目录已存在，可在「打开目录」中选择它");
            }
            return Err(error.into());
        }
        let added = self.add_project(file_path(&directory), origin);
        if added.is_err() {
            let _ = fs::remove_dir(directory);
        }
        added
    }

    pub fn items(&self, id: &str) -> Result<Value> {
        let _order = self.display.lock().unwrap();
        Ok(native::store(
            &self.root,
            &json!({"action":"items","id":id}),
        )?)
    }

    pub fn append(&self, id: &str, channel: &str, value: &Value) -> Result<()> {
        let _order = self.display.lock().unwrap();
        native::store(
            &self.root,
            &json!({"action":"append","id":id,"channel":channel,"value":value}),
        )?;
        Ok(())
    }
}

fn sorted(index: &Index) -> Vec<Value> {
    let mut list: Vec<_> = index
        .order
        .iter()
        .filter_map(|id| index.chats.get(id))
        .cloned()
        .collect();
    list.sort_by(|a, b| b["updatedAt"].as_i64().cmp(&a["updatedAt"].as_i64()));
    list
}

pub fn active(value: &Value) -> bool {
    matches!(
        text(&value["state"]),
        "starting" | "running" | "waiting" | "stopping" | "syncing"
    )
}

pub fn workspace_path(workspace: &str, error: &str) -> Result<PathBuf> {
    let dir = PathBuf::from(workspace);
    if !dir.is_absolute() || !dir.is_dir() {
        bail!("{error}");
    }
    Ok(std::path::absolute(dir)?)
}
