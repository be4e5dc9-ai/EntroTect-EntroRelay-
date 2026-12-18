use super::common::*;
use anyhow::{bail, Context, Result};
use entrotect_core::native;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime},
};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

const PREVIEW: usize = 512 * 1024;

#[derive(Default)]
pub struct Workspace {
    searches: Mutex<HashMap<String, CancellationToken>>,
    cache: Mutex<HashMap<PathBuf, Version>>,
}

struct Version {
    basis: String,
    time: Option<SystemTime>,
    length: u64,
    result: String,
}

fn relative(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn root(path: &str) -> Result<PathBuf> {
    let path = Path::new(path);
    if !path.is_absolute() {
        bail!("无效的项目路径");
    }
    Ok(fs::canonicalize(path)?)
}

fn scoped(root: &Path, value: &str, allow_missing: bool) -> Result<PathBuf> {
    if value.contains('\0') {
        bail!("无效的项目路径");
    }
    let mut target = root.to_owned();
    for component in Path::new(value).components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => target.push(part),
            Component::ParentDir if target != root => {
                target.pop();
            }
            _ => bail!("只能访问当前项目内的文件"),
        }
    }
    let mut ancestor = target.as_path();
    loop {
        match fs::canonicalize(ancestor) {
            Ok(actual) if actual.starts_with(root) => return Ok(target),
            Ok(_) => bail!("该链接指向项目目录之外"),
            Err(error)
                if allow_missing
                    && matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    )
                    && ancestor != root =>
            {
                ancestor = ancestor.parent().context("无效的项目路径")?;
            }
            Err(error) => return Err(error.into()),
        }
    }
}

struct GitOutput {
    bytes: Vec<u8>,
    status: std::process::ExitStatus,
    error: String,
    truncated: bool,
}

async fn git(path: &Path, args: &[&str], limit: usize) -> Result<GitOutput> {
    let mut process = tokio::process::Command::new("git.exe");
    process
        .args([
            "--no-optional-locks",
            "-c",
            "core.quotepath=false",
            "-c",
            "core.fsmonitor=false",
            "-C",
        ])
        .arg(path)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_LITERAL_PATHSPECS", "1")
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .creation_flags(0x08000000)
        .kill_on_drop(true);
    let mut child = process.spawn()?;
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let result = async move {
        let output = async {
            let mut value = Vec::new();
            (&mut stdout)
                .take(limit as u64 + 1)
                .read_to_end(&mut value)
                .await?;
            let truncated = value.len() > limit;
            value.truncate(limit);
            tokio::io::copy(&mut stdout, &mut tokio::io::sink()).await?;
            Ok::<_, io::Error>((value, truncated))
        };
        let errors = async {
            let mut value = Vec::new();
            (&mut stderr).take(4096).read_to_end(&mut value).await?;
            tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await?;
            Ok::<_, io::Error>(String::from_utf8_lossy(&value).into_owned())
        };
        let (status, (bytes, truncated), error) = tokio::try_join!(child.wait(), output, errors)?;
        Ok::<_, io::Error>(GitOutput {
            bytes,
            status,
            error,
            truncated,
        })
    };
    Ok(tokio::time::timeout(Duration::from_secs(30), result)
        .await
        .context("Git 操作超时")??)
}

async fn output(root: &Path, args: &[&str]) -> Result<String> {
    let result = git(root, args, 8 * 1024 * 1024).await?;
    if !result.status.success() {
        bail!("{}", result.error.trim());
    }
    if result.truncated {
        bail!("Git 输出超过限制");
    }
    Ok(String::from_utf8_lossy(&result.bytes).into_owned())
}

impl Workspace {
    pub fn cancel(&self, ticket: &str) {
        if let Some(token) = self.searches.lock().unwrap().get(ticket) {
            token.cancel();
        }
    }

    pub async fn search(&self, workspace: &str, query: &str, ticket: &str) -> Result<Value> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Ok(json!([]));
        }
        let root = root(workspace)?;
        let stop = CancellationToken::new();
        if let Some(previous) = self
            .searches
            .lock()
            .unwrap()
            .insert(ticket.into(), stop.clone())
        {
            previous.cancel();
        }
        let result = async {
            let in_repo = output(&root, &["rev-parse", "--show-toplevel"])
                .await
                .is_ok();
            if in_repo {
                let result = git(
                    &root,
                    &["ls-files", "-co", "--exclude-standard", "-z", "--", "."],
                    64 * 1024 * 1024,
                )
                .await?;
                if !result.status.success() {
                    bail!("{}", result.error);
                }
                let value = String::from_utf8_lossy(&result.bytes);
                let mut known = HashSet::new();
                return Ok(json!(value
                    .split('\0')
                    .filter(|path| path.to_lowercase().contains(&needle) && known.insert(*path))
                    .take(200)
                    .collect::<Vec<_>>()));
            }
            let cancel = stop.clone();
            let result = tokio::task::spawn_blocking(move || {
                let walker = walkdir::WalkDir::new(&root)
                    .follow_links(false)
                    .into_iter()
                    .filter_entry(|entry| entry.file_name() != ".git");
                let mut found = Vec::new();
                for entry in walker {
                    if cancel.is_cancelled() {
                        break;
                    }
                    let Ok(entry) = entry else {
                        continue;
                    };
                    if !entry.file_type().is_file() {
                        continue;
                    }
                    let Ok(path) = entry.path().strip_prefix(&root) else {
                        continue;
                    };
                    let name = relative(path);
                    if name.to_lowercase().contains(&needle) {
                        found.push(name);
                    }
                    if found.len() >= 200 {
                        break;
                    }
                }
                found
            })
            .await?;
            Ok::<_, anyhow::Error>(json!(result))
        };
        let value = tokio::select! {result=result=>result,_=stop.cancelled()=>Ok(json!([]))};
        let mut tasks = self.searches.lock().unwrap();
        if let Some(current) = tasks.get(ticket) {
            // Tickets supplied by the workbench are unique. A replaced search
            // must not remove its newer token after cancellation.
            if !stop.is_cancelled() || current.is_cancelled() {
                tasks.remove(ticket);
            }
        }
        value
    }

    pub async fn overview(&self, workspace: &str) -> Result<Value> {
        let mut status = self.status(workspace).await?;
        let Some(rows) = status["changes"].as_array_mut() else { return Ok(status) };
        // One bounded Git call for the whole tree, only when tracked files changed.
        if rows.iter().any(|row| row["index"] != "?") {
            if let Ok(stats) = output(&root(workspace)?, &[
                "diff", "--no-ext-diff", "--no-textconv", "--relative", "--numstat", "-z", "HEAD", "--", "."
            ]).await {
                let mut fields = stats.split_terminator('\0');
                let mut counts = HashMap::new();
                while let Some(entry) = fields.next() {
                    let mut parts = entry.splitn(3, '\t');
                    let (Some(plus), Some(minus), Some(mut path)) = (parts.next(),parts.next(),parts.next()) else { break };
                    if path.is_empty() {
                        let (Some(_from), Some(to)) = (fields.next(), fields.next()) else { break };
                        path = to;
                    }
                    if let (Ok(a),Ok(d)) = (plus.parse::<u64>(),minus.parse::<u64>()) {
                        counts.insert(path, (a,d));
                    }
                }
                for row in rows {
                    if let Some(&(a,d)) = row["path"].as_str().and_then(|p|counts.get(p)) {
                        row["added"] = json!(a);
                        row["removed"] = json!(d);
                    }
                }
            }
        }
        Ok(status)
    }

    pub async fn status(&self, workspace: &str) -> Result<Value> {
        let root = root(workspace)?;
        let result = match git(&root, &["rev-parse", "--show-toplevel"], 32768).await {
            Ok(result) => result,
            Err(error)
                if error
                    .downcast_ref::<io::Error>()
                    .is_some_and(|error| error.kind() == io::ErrorKind::NotFound) =>
            {
                return Ok(json!({"available":false,"repository":false,"branch":"","changes":[]}))
            }
            Err(error) => return Err(error),
        };
        if !result.status.success() {
            if result.error.contains("not a git repository")
                || result.error.contains("not a git directory")
            {
                return Ok(json!({"available":true,"repository":false,"branch":"","changes":[]}));
            }
            bail!("{}", result.error.trim());
        }
        let path = String::from_utf8_lossy(&result.bytes);
        let repo = fs::canonicalize(path.trim())?;
        let (raw, branch) = tokio::join!(
            output(
                &root,
                &[
                    "status",
                    "--porcelain=v1",
                    "-z",
                    "--untracked-files=all",
                    "--",
                    "."
                ]
            ),
            output(&root, &["symbolic-ref", "--short", "HEAD"])
        );
        let branch = match branch {
            Ok(value) => value,
            Err(_) => output(&root, &["rev-parse", "--short", "HEAD"])
                .await
                .unwrap_or_default(),
        };
        let raw = raw?;
        let mut entries = raw.split('\0').filter(|row| !row.is_empty());
        let mut changes = Vec::new();
        while let Some(row) = entries.next() {
            let Some(status) = row.get(..2) else {
                continue;
            };
            let Some(path) = row.get(3..) else {
                continue;
            };
            let old = if status.contains(['R', 'C']) {
                entries.next()
            } else {
                None
            };
            let scoped_repo =
                |filename: &str| repo.join(filename).strip_prefix(&root).ok().map(relative);
            if let Some(path) = scoped_repo(path) {
                let mut item = json!({"path":path,"index":&status[..1],"worktree":&status[1..]});
                if let Some(old) = old.and_then(scoped_repo) {
                    item["oldPath"] = json!(old);
                }
                changes.push(item);
            } else if let Some(old) = old.and_then(scoped_repo) {
                changes.push(json!({"path":old,"index":"D","worktree":" "}));
            }
        }
        Ok(json!({"available":true,"repository":true,"branch":branch.trim(),"changes":changes}))
    }

    pub async fn versions(&self, workspace: &str, paths: &Value) -> Result<Value> {
        let status = self.status(workspace).await?;
        let selected: HashSet<_> = rows(paths).iter().filter_map(nonempty).collect();
        let changes = rows(&status["changes"])
            .iter()
            .filter(|row| selected.contains(text(&row["path"])))
            .collect::<Vec<_>>();
        self.versions_of(&root(workspace)?, &changes, true).await
    }

    async fn versions_of(&self, root: &Path, changes: &[&Value], reuse: bool) -> Result<Value> {
        let mut result = Map::new();
        for batch in changes.chunks(24) {
            let paths = batch
                .iter()
                .flat_map(|row| [&row["path"], &row["oldPath"]])
                .filter_map(nonempty)
                .collect::<Vec<_>>();
            let mut index = vec!["ls-files", "--stage", "-z", "--"];
            index.extend(&paths);
            let mut head = vec!["ls-tree", "-z", "HEAD", "--"];
            head.extend(&paths);
            let (index, head) = tokio::join!(output(root, &index), output(root, &head));
            let all = index? + &head.unwrap_or_default();
            let mut identities: HashMap<&str, Vec<&str>> = HashMap::new();
            for row in all.split('\0') {
                if let Some((_, path)) = row.split_once('\t') {
                    identities.entry(path).or_default().push(row);
                }
            }
            for change in batch {
                let path = field(change, "path")?;
                let file = scoped(root, path, true)?;
                let meta = fs::symlink_metadata(&file).ok();
                let time = meta.as_ref().and_then(|meta| meta.modified().ok());
                let length = meta.as_ref().map(|meta| meta.len()).unwrap_or_default();
                let basis = json!([
                    change,
                    identities.get(path),
                    identities.get(text(&change["oldPath"]))
                ])
                .to_string();
                let cached = self
                    .cache
                    .lock()
                    .unwrap()
                    .get(&file)
                    .filter(|value| {
                        reuse
                            && value.basis == basis
                            && value.time == time
                            && value.length == length
                    })
                    .map(|value| value.result.clone());
                let version = if let Some(version) = cached {
                    version
                } else {
                    let mut hash = Sha256::new();
                    hash.update(basis.as_bytes());
                    if meta.as_ref().is_some_and(|meta| meta.is_symlink()) {
                        hash.update(fs::read_link(&file)?.to_string_lossy().as_bytes());
                    } else if meta.is_some_and(|meta| meta.is_file()) {
                        let mut source = File::open(&file)?;
                        let mut buffer = [0u8; 32768];
                        loop {
                            let count = source.read(&mut buffer)?;
                            if count == 0 {
                                break;
                            }
                            hash.update(&buffer[..count]);
                        }
                    }
                    let result = format!("{:x}", hash.finalize());
                    let mut cache = self.cache.lock().unwrap();
                    if cache.len() >= 2048 {
                        cache.clear();
                    }
                    cache.insert(
                        file,
                        Version {
                            basis,
                            time,
                            length,
                            result: result.clone(),
                        },
                    );
                    result
                };
                result.insert(path.into(), json!(version));
            }
        }
        Ok(Value::Object(result))
    }

    pub async fn diff(&self, workspace: &str, requested: &str) -> Result<Value> {
        let root = root(workspace)?;
        let path = relative(Path::new(requested));
        let target = scoped(&root, &path, true)?;
        let status = self.status(workspace).await?;
        let change = rows(&status["changes"])
            .iter()
            .find(|row| row["path"] == path)
            .context("该文件已不在改动列表中，请刷新")?;
        let versions = self.versions_of(&root, &[change], false).await?;
        let (a, b, truncated) = if change["index"] == "?" && change["worktree"] == "?" {
            let file = native::preview(&root, &path)?;
            let mut patch = String::new();
            if file.binary {
                patch.push_str("二进制或非 UTF-8 文件，无法显示文本差异。");
            } else {
                patch.push_str(&format!("--- /dev/null\n+++ b/{path}\n"));
                let lines: Vec<_> = file.text.lines().collect();
                if !lines.is_empty() {
                    patch.push_str(&format!("@@ -0,0 +1,{} @@\n", lines.len()));
                    for line in lines {
                        patch.push('+');
                        patch.push_str(line);
                        patch.push('\n');
                    }
                    if !file.truncated && !file.text.ends_with('\n') {
                        patch.push_str("\\ No newline at end of file");
                    }
                }
            }
            (String::new(), patch, file.truncated)
        } else {
            let mut paths = vec![path.as_str()];
            if let Some(old) =
                nonempty(&change["oldPath"]).filter(|file| scoped(&root, file, true).is_ok())
            {
                paths.push(old);
            }
            let args = [
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--no-renames",
            ];
            let mut cached = args.to_vec();
            cached.extend(["--cached", "--"]);
            cached.extend(paths.iter());
            let mut working = args.to_vec();
            working.push("--");
            working.extend(paths);
            let (a, b) = tokio::join!(git(&root, &cached, PREVIEW), git(&root, &working, PREVIEW));
            let a = patch(a?)?;
            let b = patch(b?)?;
            (a.0, b.0, a.1 || b.1)
        };
        if versions != self.versions_of(&root, &[change], false).await? {
            bail!("改动已更新，请刷新");
        }
        let mut result = json!({"path":path,"parent":target.parent(),"staged":a,"unstaged":b,"truncated":truncated,"version":versions[&path]});
        if let Some(old) = change.get("oldPath") {
            result["oldPath"] = old.clone();
        }
        Ok(result)
    }
}

fn patch(source: GitOutput) -> Result<(String, bool)> {
    if !source.status.success() {
        bail!("Git diff failed: {}", source.error);
    }
    let value = String::from_utf8_lossy(&source.bytes);
    let mut lines = value.split('\n');
    let text = lines.by_ref().take(5000).collect::<Vec<_>>().join("\n");
    Ok((text, source.truncated || lines.next().is_some()))
}
