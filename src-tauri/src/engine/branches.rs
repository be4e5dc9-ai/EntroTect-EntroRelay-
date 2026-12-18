use super::{
    attachments::{blob, digest, read},
    common::*,
    Engine, Work,
};
use anyhow::{ensure, Context, Result};
use entrotect_core::native;
use serde_json::{json, Value};
use std::{
    fs,
    path::{Component, Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;
use walkdir::WalkDir;

fn regular(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}

fn safe_path(root: &Path, relative: &str) -> Result<PathBuf> {
    let mut path = root.canonicalize()?;
    ensure!(
        !relative.is_empty() && !relative.contains(':'),
        "Invalid project path"
    );
    for part in Path::new(relative).components() {
        ensure!(matches!(part, Component::Normal(_)), "Invalid project path");
        path.push(part);
        ensure!(regular(&path), "文件已移动或链接目标已变化");
    }
    ensure!(
        path.is_file() && path.metadata()?.len() <= 512 * 1024,
        "文件已变化"
    );
    Ok(path)
}

fn capture(root: &Path, workspace: &Path) -> Result<Value> {
    let mut files = json!({});
    let mut total = 0;
    let dir = workspace.canonicalize()?;
    if dir.parent().is_none()
        || dir == root
        || std::env::var_os("USERPROFILE")
            .is_some_and(|s| Path::new(&s).canonicalize().ok().as_ref() == Some(&dir))
    {
        return Ok(files);
    }
    for item in WalkDir::new(&dir)
        .min_depth(1)
        .max_depth(16)
        .into_iter()
        .filter_entry(|v| {
            let name = v.file_name().to_string_lossy().to_ascii_lowercase();
            !name.starts_with('.')
                && !matches!(
                    name.as_str(),
                    "node_modules"
                        | "vendor"
                        | "target"
                        | "dist"
                        | "release"
                        | "build"
                        | "credentials"
                        | "secrets"
                        | "auth.json"
                        | "credentials.json"
                )
                && !name.ends_with(".pem")
                && !name.ends_with(".key")
                && v.path() != root
                && regular(v.path())
        })
        .take(3000)
        .flatten()
    {
        if !item.file_type().is_file() || !item.metadata().is_ok_and(|m| m.len() <= 512 * 1024) {
            continue;
        }
        let Ok(data) = fs::read(item.path()) else {
            continue;
        };
        if data.contains(&0) || std::str::from_utf8(&data).is_err() {
            continue;
        }
        total += data.len();
        if total > 16 * 1024 * 1024 {
            break;
        }
        let key = item
            .path()
            .strip_prefix(&dir)?
            .to_string_lossy()
            .replace('\\', "/");
        files[key] = json!(blob(&root.join("versions"), &data)?);
    }
    Ok(files)
}
fn diff(a: &str, b: &str) -> String {
    let before: Vec<_> = a.split('\n').collect();
    let after: Vec<_> = b.split('\n').collect();
    let start = before
        .iter()
        .zip(&after)
        .take_while(|(a, b)| a == b)
        .count();
    let end = before[start..]
        .iter()
        .rev()
        .zip(after[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let mut s = format!("@@ {} @@\n", start + 1);
    for (prefix, lines) in [("-", before), ("+", after)] {
        for line in &lines[start..lines.len() - end] {
            s.push_str(prefix);
            s.push_str(line);
            s.push('\n');
        }
    }
    s
}
fn outcome(v: &mut Value, kind: &str, prompt: &str) {
    let Some(entries) = v.as_array_mut() else {
        return;
    };
    let Some(pos) = entries
        .iter()
        .rposition(|row| row["role"] == "user" && row["text"] == prompt)
    else {
        return;
    };
    for row in &mut entries[pos..] {
        if row["kind"] == "tool" && row["output"].is_null() {
            row["status"] = json!(kind);
        }
    }
    entries.last_mut().unwrap()["turnStatus"] = json!(kind);
}

impl Engine {
    pub(super) fn stamp_outcome(
        &self,
        chat: &mut Value,
        h: Harness,
        kind: &str,
        prompt: &str,
    ) -> Result<()> {
        if chat["revision"] != chat["canonicalRevision"] {
            return Ok(());
        }
        let mut v = self.context.call(chat, "views", &chat["canonicalPath"])?;
        outcome(&mut v["archive"], kind, prompt);
        outcome(&mut v["retained"], kind, prompt);
        chat["canonicalPath"] = self.context.save(
            chat,
            field(chat, "id")?,
            h,
            rows(&v["archive"]),
            Some(rows(&v["retained"])),
        )?;
        Ok(())
    }
    fn points(&self, id: &str) -> Result<Vec<Value>> {
        Ok(native::read_json(
            &self.store().directory(id)?.join("timeline.json"),
        )?)
    }
    pub(super) fn restore_prior_attachments(&self, chat: &mut Value) -> Result<()> {
        let points = self.points(field(chat, "id")?)?;
        if let Some(row) = points.iter().rev().nth(1) {
            chat["activeAttachments"] = row["attachments"].clone();
        }
        Ok(())
    }
    pub(super) async fn checkpoint(&self, chat: &Value) -> Result<()> {
        let id = field(chat, "id")?;
        let mut points = self.points(id)?;
        let root = self.store().root.clone();
        let workspace = PathBuf::from(field(chat, "workspace")?);
        let files = tokio::task::spawn_blocking(move || capture(&root, &workspace))
            .await?
            .unwrap_or_else(|_| json!({}));
        let items = self.store().items(id)?;
        let label = rows(&items)
            .iter()
            .rev()
            .find(|v| matches!(text(&v["kind"]), "user" | "command"))
            .map(|v| {
                if v["kind"] == "command" {
                    format!("/{}", text(&v["commandName"]))
                } else {
                    text(&v["text"]).chars().take(72).collect()
                }
            })
            .unwrap_or_default();
        points.retain(|v| v["revision"] != chat["revision"]);
        points.push(json!({"revision":chat["revision"],"file":chat["canonicalPath"],"label":label,"count":rows(&items).len(),"workspace":chat["workspace"],"attachments":chat["activeAttachments"],"files":files,"time":now_ms()}));
        native::write_json(&self.store().directory(id)?.join("timeline.json"), &points)?;
        Ok(())
    }
    fn file_preview(&self, workspace: &Path, point: &Value, head: &Value) -> Result<Value> {
        let mut files = Vec::new();
        if let Some(map) = point["files"].as_object() {
            for (name, hash) in map {
                let Ok(path) = safe_path(workspace, name) else {
                    continue;
                };
                let Ok(raw) = fs::read(path) else { continue };
                let current = digest(&raw);
                if hash == &current {
                    continue;
                }
                let Ok(saved) = read(&self.store().root.join("versions"), text(hash)) else {
                    continue;
                };
                let (Ok(now), Ok(old)) = (std::str::from_utf8(&raw), std::str::from_utf8(&saved))
                else {
                    continue;
                };
                files.push(json!({"path":name,"before":current,"after":hash,"conflict":head["files"][name]!=current,"diff":diff(now,old)}));
            }
        }
        Ok(json!(files))
    }
    pub(super) async fn timeline(self: &Arc<Self>, method: &str, p: &Value) -> Result<Value> {
        let id = field(p, "id")?;
        let _guard = self.reservation(id, Work::Edit)?;
        let mut chat = self.store().get(id)?;
        if method == "conversation:acknowledge" {
            chat["uncertain"] = json!(false);
            chat["rebuild"] = json!(true);
            self.state(&mut chat, "idle", None)?;
            return Ok(chat);
        }
        ensure!(chat["uncertain"] != true, "请先核对上次任务");
        let mut points = self.points(id)?;
        if points.is_empty()
            && chat["canonicalPath"].is_string()
            && chat["canonicalRevision"] == chat["revision"]
        {
            points.push(json!({"revision":chat["revision"],"file":chat["canonicalPath"],"label":chat["title"],"count":rows(&self.store().items(id)?).len(),"attachments":chat["activeAttachments"]}));
        }
        if method == "conversation:timeline" {
            return Ok(
                json!({"parent":chat["parent"],"points":points.iter().map(|v|json!({"label":v["label"],"revision":v["revision"],"time":v["time"],"files":v["files"].as_object().map(|m|m.len()).unwrap_or(0)})).collect::<Vec<_>>()}),
            );
        }
        let mode = field(p, "mode")?;
        ensure!(
            matches!(mode, "branch" | "rewind" | "merge"),
            "Invalid action"
        );
        let merge = mode == "merge";
        let point = points
            .iter()
            .find(|v| v["revision"] == p["revision"])
            .context("找不到指定轮次")?;
        let parent = if merge { field(&chat, "parent")? } else { id };
        let _other = if parent != id {
            Some(self.reservation(parent, Work::Edit)?)
        } else {
            None
        };
        let base = self.store().get(parent)?;
        ensure!(
            base["workspace"] == chat["workspace"] && base["uncertain"] != true,
            "项目已变化或仍有任务待核对"
        );
        let workspace = Path::new(field(&chat, "workspace")?);
        let selected = self.context.call(&chat, "views", &point["file"])?;
        ensure!(
            p["withFiles"] != true
                || point["workspace"].is_null()
                || point["workspace"] == chat["workspace"],
            "项目已迁移，不能恢复原目录的文件"
        );
        let conclusion = if merge {
            rows(&selected["retained"])
                .iter()
                .rev()
                .find(|e| e["role"] == "assistant")
                .and_then(|v| nonempty(&v["text"]))
                .context("该轮没有可合并的结论")?
        } else {
            ""
        };
        let head = if merge {
            self.points(parent)?.pop().unwrap_or_default()
        } else {
            points.last().cloned().unwrap_or_default()
        };
        let files = if p["withFiles"] == true && point["workspace"] == chat["workspace"] {
            self.file_preview(workspace, point, &head)?
        } else {
            json!([])
        };
        let token = digest(
            json!([
                id,
                mode,
                point["file"],
                chat["revision"],
                base["canonicalPath"],
                base["revision"],
                files,
                conclusion
            ])
            .to_string()
            .as_bytes(),
        );
        if method == "conversation:preview" {
            return Ok(
                json!({"files":files,"token":token,"conclusion":conclusion,"count":point["count"]}),
            );
        }
        ensure!(p["token"] == token, "预览后文件或会话已变化，请重新预览");
        let mut changes = Vec::new();
        for file in rows(&files) {
            if !rows(&p["files"]).contains(&file["path"]) {
                continue;
            }
            ensure!(
                file["conflict"] != true || p["confirmConflict"] == true,
                "存在手动修改，请确认冲突"
            );
            let path = safe_path(workspace, field(file, "path")?)?;
            let data = read(&self.store().root.join("versions"), field(file, "after")?)?;
            let old = fs::read(&path)?;
            ensure!(digest(&old) == file["before"], "预览后文件已变化");
            blob(&self.store().root.join("versions"), &old)?;
            changes.push((path, old, data));
        }
        let mut views = if merge {
            self.context.call(&base, "views", &base["canonicalPath"])?
        } else {
            selected.clone()
        };
        let mut items = rows(&self.store().items(parent)?).to_vec();
        let mut child = base.clone();
        let new = Uuid::new_v4().to_string();
        if merge {
            let summary = format!("分支结论 · {}\n{}", text(&chat["title"]), conclusion);
            for key in ["archive", "retained"] {
                views[key]
                    .as_array_mut()
                    .context("Invalid context")?
                    .push(json!({"role":"assistant","text":summary,"time":now_ms()}));
            }
            items.push(json!({"id":Uuid::new_v4().to_string(),"kind":"assistant","text":summary,"harness":base["harness"],"time":now_ms()}));
            child["revision"] = json!(base["revision"].as_u64().unwrap_or_default() + 1);
        } else {
            items.truncate(point["count"].as_u64().unwrap_or_default() as usize);
            child["activeAttachments"] = point["attachments"].clone();
            child["revision"] = point["revision"].clone();
        }
        for key in [
            "lastSubmission",
            "turnMetrics",
            "contextUsage",
            "handoff",
            "error",
            "attachmentWarnings",
            "rebuild",
            "uncertain",
            "permissionByHarness",
            "permissions",
        ] {
            child.as_object_mut().unwrap().remove(key);
        }
        child["id"] = json!(new);
        child["bindings"] = json!({});
        child["parent"] = json!(parent);
        child["lineage"] = base
            .get("lineage")
            .cloned()
            .unwrap_or_else(|| json!(parent));
        child["branchHidden"] = json!(false);
        child["branchMode"] = json!(mode);
        child["state"] = json!("idle");
        child["title"] = json!(format!(
            "{} · {} #{}",
            text(&base["title"]),
            match mode {
                "merge" => "合并",
                "rewind" => "回退",
                _ => "分支",
            },
            p["revision"]
        ));
        child["createdAt"] = json!(now_ms());
        child["updatedAt"] = json!(now_ms());
        child["canonicalPath"] = self.context.save(
            &child,
            &new,
            Harness::parse(&base["harness"])?,
            rows(&views["archive"]),
            Some(rows(&views["retained"])),
        )?;
        child["canonicalRevision"] = child["revision"].clone();
        native::store(
            &self.store().root,
            &json!({"action":"replaceItems","id":new,"items":items}),
        )?;
        for (i, (path, old, bytes)) in changes.iter().enumerate() {
            let result = (|| -> Result<()> {
                ensure!(regular(path) && fs::read(path)? == *old, "文件已变化");
                native::write_text(path, std::str::from_utf8(bytes)?)?;
                Ok(())
            })();
            if let Err(err) = result {
                for (prev, was, applied) in changes[..i].iter().rev() {
                    if fs::read(prev).is_ok_and(|v| v == *applied) {
                        let _ = native::write_text(prev, std::str::from_utf8(was)?);
                    }
                }
                return Err(err);
            }
        }
        if let Err(error) = self.store().save_branch(child.clone()) {
            for (path, old, applied) in changes.iter().rev() {
                if regular(path) && fs::read(path).is_ok_and(|v| v == *applied) {
                    native::write_text(path, std::str::from_utf8(old)?)?;
                }
            }
            return Err(error);
        }
        if let Err(e) = self.checkpoint(&child).await {
            self.diagnostic(&new, e.to_string());
        }
        Ok(child)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_files_and_conflicts() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("a.txt"), "first").unwrap();
        fs::write(project.join(".env"), "no").unwrap();
        let before = capture(root, &project).unwrap();
        fs::write(project.join("a.txt"), "second").unwrap();
        assert_eq!(before.as_object().unwrap().len(), 1);
        assert_ne!(capture(root, &project).unwrap(), before);
        assert!(safe_path(&project, "../versions").is_err());
        assert!(diff("line\nold", "line\nnew").contains("-old\n+new"));
    }
}
