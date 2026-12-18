mod discover;
mod launch;
mod mcp;
mod probe;
mod skills;
#[cfg(test)]
mod tests;
pub(crate) use launch::worker;
mod actions;
use super::{common::*, settings::Settings, Engine};
use anyhow::{anyhow, bail, ensure, Context, Result};
use entrotect_core::{native, project_key};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use uuid::Uuid;

fn valid_name(s: &str) -> Result<String> {
    let s = s.trim();
    ensure!(
        !s.is_empty()
            && s.len() <= 120
            && skills::safe(Path::new(s))
            && s.chars()
                .all(|ch| ch.is_alphanumeric() || "_-.".contains(ch))
            && !s.starts_with('.')
            && !s.ends_with('.'),
        "Invalid extension name"
    );
    Ok(s.into())
}
fn digest(s: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(s))
}
fn seal(c: &Value) -> Result<String> {
    crate::crypt("protect", &c.to_string()).map_err(anyhow::Error::msg)
}
fn unseal(s: &str) -> Result<Value> {
    Ok(serde_json::from_str(
        &crate::crypt("unprotect", s).map_err(anyhow::Error::msg)?,
    )?)
}
fn key(scope: &str, h: Harness) -> String {
    format!("{}|{}", project_key(scope), h.id())
}
fn fresh() -> String {
    Uuid::new_v4().to_string()
}
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct Catalog {
    rev: u64,
    entries: Vec<Item>,
    repos: Vec<String>,
}
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct Item {
    id: String,
    kind: String,
    name: String,
    desc: String,
    hash: String,
    // Only the encrypted configuration and references leave the backend's staging area.
    secret: String,
    sources: BTreeMap<String, String>,
    enabled: Vec<Harness>,
    overrides: BTreeMap<String, bool>,
    choices: BTreeMap<String, Choice>,
}
#[derive(Clone, Default, Deserialize, Serialize)]
struct Choice {
    version: String,
    native: bool,
}
impl Item {
    fn active(&self, h: Harness, scope: &str) -> bool {
        self.overrides
            .get(&key(scope, h))
            .copied()
            .unwrap_or_else(|| self.enabled.contains(&h))
    }
    fn version(&self, other: &Candidate) -> String {
        digest(format!("{}:{}:{}", self.hash, other.origin, other.hash))
    }
    fn choice(&self, h: Harness, scope: &str, other: &Candidate) -> Option<bool> {
        [scope, ""].iter().find_map(|s| {
            self.choices
                .get(&key(s, h))
                .filter(|v| v.version == self.version(other))
                .map(|v| v.native)
        })
    }
    fn directory(&self, root: &Path) -> Result<PathBuf> {
        ensure!(
            self.hash.len() == 64 && self.hash.bytes().all(|v| v.is_ascii_hexdigit()),
            "Invalid skill version"
        );
        Ok(root.join("objects").join(&self.hash))
    }
}
#[derive(Clone, Default)]
struct Candidate {
    // Keep the preview tree alive only until the token is committed/discarded.
    staging: Option<Arc<tempfile::TempDir>>,
    kind: String,
    name: String,
    desc: String,
    hash: String,
    origin: String,
    path: PathBuf,
    config: Value,
    files: Vec<String>,
    disabled: bool,
    error: String,
}
impl Candidate {
    fn mcp(name: &str, c: &Value, origin: String) -> Result<Self> {
        let config = mcp::normalize(c)?;
        Ok(Self {
            kind: "mcp".into(),
            name: valid_name(name)?,
            hash: digest(config.to_string()),
            origin,
            desc: mcp::summary(&config),
            config,
            ..Default::default()
        })
    }
    fn skill(root: &Path, path: Option<&Path>, doc: Option<&str>, origin: String) -> Result<Self> {
        let (name, path, files, desc) = skills::package(root, path, doc)?;
        Ok(Self {
            kind: "skill".into(),
            name,
            path: path.clone(),
            files,
            desc,
            hash: path.file_name().unwrap().to_string_lossy().into_owned(),
            origin,
            ..Default::default()
        })
    }
    fn invalid(name: &str, error: &str) -> Self {
        Self {
            name: name.into(),
            error: error.into(),
            ..Default::default()
        }
    }
    fn same_name(&self, item: &Item) -> bool {
        self.kind == item.kind && self.name.eq_ignore_ascii_case(&item.name)
    }
    fn source(&self) -> String {
        if self.kind == "mcp" {
            format!("{}#{}", self.origin, self.name)
        } else {
            self.origin.clone()
        }
    }
    fn public(&self) -> Value {
        json!({"name":self.name,"kind":self.kind,"description":self.desc,"source":self.origin,"files":self.files,
    "disabled":self.disabled,"error":self.error,"config":if self.kind=="mcp"{mcp::masked(&self.config)}else{Value::Null}})
    }
}
struct Preview {
    candidate: Candidate,
    revision: u64,
    edit: String,
}
pub struct Library {
    root: PathBuf,
    write: Mutex<()>,
    pending: Mutex<BTreeMap<String, Preview>>,
    pub(super) state: Mutex<BTreeMap<String, String>>,
}
impl Library {
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.join("extensions"),
            write: Mutex::new(()),
            pending: Default::default(),
            state: Default::default(),
        }
    }
    fn load(&self) -> Result<Catalog> {
        Ok(native::read_json(&self.root.join("index.json"))?)
    }
    fn change<T>(&self, rev: u64, mutate: impl FnOnce(&mut Catalog) -> Result<T>) -> Result<T> {
        let _lock = self.write.lock().unwrap();
        let mut db = self.load()?;
        ensure!(
            db.rev == rev,
            "Configuration changed. Refresh and try again."
        );
        let result = mutate(&mut db)?;
        db.rev += 1;
        native::write_json(&self.root.join("index.json"), &db)?;
        Ok(result)
    }
    fn stage(&self, db: &Catalog, candidates: Vec<Candidate>, edit: &str) -> Result<Value> {
        ensure!(candidates.len() <= 500, "Too many extensions");
        let mut pending = self.pending.lock().unwrap();
        pending.retain(|_, entry| entry.revision == db.rev);
        if pending.len() > 1000 {
            pending.clear();
        }
        let mut out = vec![];
        let mut batch = BTreeMap::new();
        for c in candidates {
            let mut view = c.public();
            if c.error.is_empty() {
                let token = fresh();
                view["token"] = json!(token);
                let unique = (c.kind.clone(), c.name.to_lowercase());
                if let Some((prior_hash, desc, config)) = batch.get(&unique) {
                    if prior_hash != &c.hash {
                        view["status"] = json!("different");
                        view["old"] = json!(desc);
                        view["previous"] = mcp::masked(config);
                    } else {
                        view["status"] = json!("same");
                    }
                } else {
                    batch.insert(unique, (c.hash.clone(), c.desc.clone(), c.config.clone()));
                }
                let old = db.entries.iter().find(|item| {
                    if edit.is_empty() {
                        c.same_name(item)
                    } else {
                        item.id == edit && item.kind == c.kind
                    }
                });
                if let Some(item) = old {
                    view["status"] = json!(if c.hash == item.hash {
                        "same"
                    } else {
                        "different"
                    });
                    view["old"] = json!(item.desc);
                    if c.kind == "mcp" {
                        let old = unseal(&item.secret)?;
                        let mut fields = object(&old)
                            .keys()
                            .chain(object(&c.config).keys())
                            .filter(|k| old[*k] != c.config[*k])
                            .cloned()
                            .collect::<Vec<_>>();
                        fields.sort();
                        fields.dedup();
                        view["old"] = json!(format!("{} · Δ {}", item.desc, fields.join(", ")));
                        view["previous"] = mcp::masked(&old);
                    } else {
                        view["changedFiles"] =
                            json!(skills::changes(&item.directory(&self.root)?, &c.path)?);
                        view["previousBody"] = json!(fs::read_to_string(
                            item.directory(&self.root)?.join("SKILL.md")
                        )?
                        .chars()
                        .take(12000)
                        .collect::<String>());
                    }
                }
                if c.kind == "skill" {
                    view["body"] = json!(fs::read_to_string(c.path.join("SKILL.md"))?
                        .chars()
                        .take(12000)
                        .collect::<String>());
                }
                pending.insert(
                    token,
                    Preview {
                        candidate: c,
                        revision: db.rev,
                        edit: edit.into(),
                    },
                );
            }
            out.push(view);
        }
        Ok(json!(out))
    }
    fn commit(&self, p: &Value) -> Result<Value> {
        let rev = p["revision"].as_u64().context("Missing revision")?;
        let result = self.change(rev, |db| {
            let pending = self.pending.lock().unwrap();
            let mut count = 0;
            for spec in rows(&p["items"]) {
                let preview = pending
                    .get(field(spec, "token")?)
                    .context("Preview expired")?;
                ensure!(preview.revision == rev, "Preview expired");
                let mut c = preview.candidate.clone();
                let origin = c.source();
                if c.kind == "skill" && c.staging.is_some() && Path::new(&origin).is_dir() {
                    ensure!(
                        skills::inspect(Path::new(&origin))?.1 == c.hash,
                        "Source changed. Preview again."
                    );
                }
                let source_hash = c.hash.clone();
                if c.kind == "mcp" && !c.origin.is_empty() && Path::new(&c.origin).is_absolute() {
                    ensure!(
                        discover::read(Path::new(&c.origin))?
                            .iter()
                            .any(|r| r.name == c.name && r.hash == c.hash),
                        "Source changed. Preview again."
                    );
                }
                if c.kind == "skill" {
                    if c.path.parent() != Some(self.root.join("objects").as_path()) {
                        let staged =
                            Candidate::skill(&self.root, Some(&c.path), None, c.origin.clone())?;
                        ensure!(c.hash == staged.hash, "Source changed. Preview again.");
                        c = staged;
                    }
                    ensure!(skills::inspect(&c.path)?.1 == c.hash, "Skill changed");
                }
                let mode = text(&spec["mode"]);
                if mode == "skip" {
                    continue;
                }
                if mode == "rename" {
                    let new_name = valid_name(field(spec, "name")?)?;
                    if c.kind == "skill" {
                        let body = fs::read_to_string(c.path.join("SKILL.md"))?;
                        let re = regex::Regex::new(r"(?m)^name\s*:[^\r\n]*")?;
                        let edited = re.replace(&body, format!("name: {new_name}"));
                        c = Candidate::skill(
                            &self.root,
                            Some(&c.path),
                            Some(&edited),
                            c.origin.clone(),
                        )?;
                        ensure!(c.name == new_name, "Cannot rename this skill");
                    }
                    c.name = new_name;
                }
                let pos = db.entries.iter().position(|e| c.same_name(e));
                let mut item = if let Some(i) = pos {
                    let old = &db.entries[i];
                    if c.hash == old.hash {
                        if !c.origin.is_empty() {
                            db.entries[i].sources.insert(origin, c.hash);
                        }
                        count += 1;
                        continue;
                    }
                    ensure!(
                        mode == "replace" && (preview.edit.is_empty() || preview.edit == old.id),
                        "Name conflict. Choose replace, rename or skip."
                    );
                    old.clone()
                } else {
                    ensure!(
                        preview.edit.is_empty() || mode == "rename",
                        "Editing requires the existing name"
                    );
                    let mut entry = Item {
                        id: fresh(),
                        kind: c.kind.clone(),
                        name: c.name.clone(),
                        ..Default::default()
                    };
                    let targets: Vec<Harness> = serde_json::from_value(
                        p.get("targets")
                            .cloned()
                            .unwrap_or_else(|| json!(Harness::ALL)),
                    )?;
                    if let Some(project) = nonempty(&p["project"]) {
                        for h in targets {
                            entry.overrides.insert(key(project, h), true);
                        }
                    } else {
                        entry.enabled = targets
                    }
                    entry
                };
                if !c.origin.is_empty() {
                    item.sources.insert(origin, source_hash);
                }
                item.desc = c.desc;
                item.hash = c.hash;
                item.choices.clear();
                if c.kind == "mcp" {
                    item.secret = seal(&c.config)?;
                }
                if let Some(i) = pos {
                    db.entries[i] = item
                } else {
                    db.entries.push(item)
                }
                count += 1;
            }
            ensure!(count > 0, "Select an extension");
            Ok(json!(count))
        })?;
        self.pending
            .lock()
            .unwrap()
            .retain(|_, p| p.revision != rev);
        Ok(result)
    }
}
