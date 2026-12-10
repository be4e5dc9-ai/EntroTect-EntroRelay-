use super::{
    agent::Agent,
    common::*,
    rpc::{Command, Rpc, OPEN_TIMEOUT},
    settings::{entry, SettingsStore},
    Emit,
};
use crate::runtime_host::RuntimeHost;
use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use entrotect_core::{native, project_key, zcode};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    env, fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const REGISTRY: &str = "https://registry.npmjs.org";
const API: &str = "https://api.github.com/repos/zai-org/ZCode";
const REPO: &str = "https://github.com/zai-org/ZCode";
const ARCH: &str = if cfg!(target_arch = "aarch64") {
    "arm64"
} else {
    "x64"
};
const METADATA: Duration = Duration::from_secs(20);
const INSTALL: Duration = Duration::from_secs(600);
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

#[derive(Clone, Default, Deserialize, Serialize)]
struct Versions {
    #[serde(skip_serializing_if = "Option::is_none")]
    active: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending: Option<String>,
}

struct Release {
    version: String,
    digest: Option<String>,
    asset: Option<u64>,
}

#[derive(Default)]
struct Status {
    base: Option<String>,
    versions: Versions,
    stage: String,
    detail: Option<String>,
    job: Option<CancellationToken>,
}

pub struct Updates {
    root: PathBuf,
    settings: Arc<Mutex<SettingsStore>>,
    state: Mutex<HashMap<Harness, Status>>,
    emit: Emit,
    cancel: CancellationToken,
    enabled: Mutex<HashSet<Harness>>,
    network: reqwest::Client,
}

fn version(value: &str) -> Option<semver::Version> {
    (value.len() <= 70)
        .then(|| semver::Version::parse(value).ok())
        .flatten()
        .filter(|version| {
            version.build.is_empty()
                && [version.major, version.minor, version.patch]
                    .into_iter()
                    .all(|part| part < 1_000_000_000)
        })
}
fn newer(next: &str, current: &str) -> bool {
    match (version(next), version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

impl Updates {
    pub fn open(settings: Arc<Mutex<SettingsStore>>, emit: Emit) -> Result<Arc<Self>> {
        let root = settings.lock().unwrap().root.join("harness-runtimes");
        let updates = Arc::new(Self {
            root,
            settings,
            state: Mutex::new(HashMap::new()),
            emit,
            cancel: CancellationToken::new(),
            enabled: Mutex::new(HashSet::new()),
            network: http()
                .user_agent("EntroTect")
                .redirect(reqwest::redirect::Policy::custom(|attempt| {
                    if attempt.previous().len() >= 8 || attempt.url().scheme() != "https" {
                        attempt.stop()
                    } else {
                        attempt.follow()
                    }
                }))
                .build()?,
        });
        updates.init();
        Ok(updates)
    }

    fn directory(&self, harness: Harness) -> PathBuf {
        self.root.join(harness.id())
    }
    fn manifest(&self, harness: Harness) -> PathBuf {
        self.directory(harness).join("versions.json")
    }

    fn enabled(&self, harness: Harness) -> bool {
        let settings = self.settings.lock().unwrap();
        settings.uses_managed(harness)
            && settings.value.harness_updates.get(&harness) != Some(&false)
    }

    fn init(&self) {
        let file = self.settings.lock().unwrap().runtime.join("versions.json");
        let bundled: Value = native::read_json(&file).unwrap_or_default();
        for harness in Harness::ALL {
            let base = nonempty(&bundled[harness.runtime_slot()]).filter(|v| version(v).is_some());
            let result = base
                .context("内置 Harness 缺少版本信息")
                .and_then(|base| self.activate(harness, base));
            let row = match result {
                Ok(versions) => Status {
                    base: base.map(str::to_owned),
                    stage: "idle".into(),
                    versions,
                    ..Status::default()
                },
                Err(error) => Status {
                    base: base.map(str::to_owned),
                    stage: "error".into(),
                    detail: Some(error.to_string()),
                    ..Status::default()
                },
            };
            self.state.lock().unwrap().insert(harness, row);
            if self.enabled(harness) {
                self.enabled.lock().unwrap().insert(harness);
            }
        }
    }

    fn activate(&self, harness: Harness, base: &str) -> Result<Versions> {
        owned(&self.root)?;
        let directory = self.directory(harness);
        owned(&directory)?;
        let mut saved: Versions = native::read_json(&self.manifest(harness))?;
        if saved
            .active
            .iter()
            .chain(&saved.pending)
            .any(|v| version(v).is_none())
        {
            bail!("Harness 更新记录无效");
        }
        let mut active = saved
            .active
            .clone()
            .filter(|v| newer(v, base) && self.present(harness, v));
        if self.enabled(harness) {
            if let Some(next) = saved.pending.as_ref().filter(|next| {
                newer(next, active.as_deref().unwrap_or(base)) && self.present(harness, next)
            }) {
                active = Some(next.clone());
            }
        }
        if saved.pending.is_some() || saved.active != active {
            saved = Versions {
                active: active.clone(),
                pending: None,
            };
            native::write_json(&self.manifest(harness), &saved)?;
        }
        if let Some(active) = &active {
            self.settings
                .lock()
                .unwrap()
                .use_managed(harness, directory.join(active));
        }
        let config = self
            .settings
            .lock()
            .unwrap()
            .value
            .connection(harness)
            .clone();
        let paths = [file_path(&config.executable)]
            .into_iter()
            .chain(config.args.iter().map(String::as_str))
            .filter(|path| Path::new(path).is_absolute())
            .map(project_key)
            .collect::<Vec<_>>();
        for item in fs::read_dir(&directory)? {
            let item = item?;
            let name = item.file_name().to_string_lossy().into_owned();
            if (name == "staging" || version(&name).is_some()) && active.as_deref() != Some(&name) {
                let path = project_key(file_path(&item.path()));
                if paths
                    .iter()
                    .any(|value| value == &path || value.starts_with(&format!("{path}/")))
                {
                    continue;
                }
                remove_slot(&directory, &item.path())?;
            }
        }
        Ok(saved)
    }

    fn present(&self, harness: Harness, version: &str) -> bool {
        let slot = self.directory(harness).join(version);
        fs::symlink_metadata(&slot).is_ok_and(|meta| meta.is_dir() && is_plain(&meta))
            && entry(harness, &slot).is_file()
    }

    pub fn status(&self) -> Value {
        let settings = self.settings.lock().unwrap();
        let state = self.state.lock().unwrap();
        Value::Object(Harness::ALL.into_iter().map(|harness|{
            let row=&state[&harness];
            let version=row.versions.active.as_ref().or(row.base.as_ref());
            let result=if !settings.uses_managed(harness){json!({"state":"external"})}
                else if settings.value.harness_updates.get(&harness)==Some(&false){json!({"state":"idle","version":version})}
                else{json!({"state":row.stage,"version":version,"pending":row.versions.pending,"detail":row.detail})};
            (harness.id().into(),result)
        }).collect())
    }

    fn broadcast(&self) {
        if !self.cancel.is_cancelled() {
            (self.emit)(json!({"type":"harness-updates","status":self.status()}));
        }
    }

    pub fn start(self: &Arc<Self>) {
        let updates = self.clone();
        tokio::spawn(async move {
            tokio::select! {_=updates.cancel.cancelled()=>return,_=tokio::time::sleep(Duration::from_secs(8))=>{}}
            loop {
                updates.check();
                tokio::select! {_=updates.cancel.cancelled()=>return,_=tokio::time::sleep(Duration::from_secs(6*60*60))=>{}}
            }
        });
    }

    pub fn preferences(self: &Arc<Self>) {
        for harness in Harness::ALL {
            let enabled = self.enabled(harness);
            let change = if enabled {
                self.enabled.lock().unwrap().insert(harness)
            } else {
                self.enabled.lock().unwrap().remove(&harness)
            };
            if change && enabled {
                self.check_harness(harness);
            } else if change {
                if let Some(job) = self
                    .state
                    .lock()
                    .unwrap()
                    .get(&harness)
                    .and_then(|row| row.job.clone())
                {
                    job.cancel();
                }
            }
        }
        self.broadcast();
    }

    pub fn check(self: &Arc<Self>) {
        for engine in Harness::ALL {
            self.check_harness(engine);
        }
    }

    fn check_harness(self: &Arc<Self>, engine: Harness) {
        if self.cancel.is_cancelled() || !self.enabled(engine) {
            return;
        }
        let (current, job) = {
            let mut state = self.state.lock().unwrap();
            let row = state.get_mut(&engine).unwrap();
            let Some(current) = row.versions.active.clone().or(row.base.clone()) else {
                return;
            };
            if row.job.is_some() || row.versions.pending.is_some() {
                return;
            }
            let job = self.cancel.child_token();
            row.job = Some(job.clone());
            row.stage = "checking".into();
            row.detail = None;
            (current, job)
        };
        self.broadcast();
        let updates = self.clone();
        tokio::spawn(async move {
            let directory = updates.directory(engine);
            let staging = directory.join("staging");
            let result = updates.prepare(engine, &current, &staging, &job).await;
            let removed = remove_slot(&directory, &staging);
            {
                let mut state = updates.state.lock().unwrap();
                let row = state.get_mut(&engine).unwrap();
                row.job = None;
                match result {
                    Ok(Some(version)) => {
                        row.versions.pending = Some(version);
                        row.stage = "ready".into();
                        row.detail = None;
                    }
                    Ok(None) => {
                        row.stage = "current".into();
                        row.detail = None;
                    }
                    Err(_) if job.is_cancelled() => {
                        row.stage = "idle".into();
                        row.detail = None;
                    }
                    Err(error) => {
                        row.stage = "error".into();
                        row.detail = Some(error.to_string());
                    }
                }
                if let Err(error) = removed {
                    if row.detail.is_none() {
                        row.detail = Some(format!("暂存目录将在下次启动清理：{error}"));
                    }
                }
            }
            updates.broadcast();
        });
    }

    pub fn close(&self) {
        self.cancel.cancel();
    }

    async fn prepare(
        &self,
        harness: Harness,
        current: &str,
        staging: &Path,
        cancel: &CancellationToken,
    ) -> Result<Option<String>> {
        owned(&self.root)?;
        owned(&self.directory(harness))?;
        fs::create_dir(staging)?;
        let release = self.latest(harness, staging, cancel).await?;
        ensure(cancel)?;
        if !newer(&release.version, current) {
            return Ok(None);
        }
        {
            let mut state = self.state.lock().unwrap();
            let row = state.get_mut(&harness).unwrap();
            row.stage = "preparing".into();
            row.detail = Some(release.version.clone());
        }
        self.broadcast();
        let runtime = staging.join("runtime");
        fs::create_dir(&runtime)?;
        if harness == Harness::Zcode {
            self.zcode_download(&release, staging, &runtime, cancel)
                .await?;
        } else {
            let package = Artifact::new(harness, &release.version);
            self.npm(
                &[
                    "install",
                    "--prefix",
                    file_path(&runtime),
                    "--save-exact",
                    "--ignore-scripts",
                    "--no-audit",
                    "--no-fund",
                    &package.install,
                ],
                staging,
                INSTALL,
                cancel,
            )
            .await?;
            let lock: Value = native::read_json(&runtime.join("package-lock.json"))?;
            let installed = &lock["packages"][format!("node_modules/{}", package.name)];
            if installed["version"] != package.version
                || nonempty(&installed["integrity"]) != release.digest.as_deref()
            {
                bail!("官方 npm 安装包完整性校验失败");
            }
        }
        let node = self.settings.lock().unwrap().node();
        verify(harness, &node, &runtime, &staging.join("probe"), cancel).await?;
        ensure(cancel)?;
        let target = self.directory(harness).join(&release.version);
        fs::rename(runtime, &target)?;
        let committed = (|| {
            ensure(cancel)?;
            if !self.present(harness, &release.version) {
                bail!("Harness 更新缺少可执行入口");
            }
            let mut versions = self.state.lock().unwrap()[&harness].versions.clone();
            versions.pending = Some(release.version.clone());
            native::write_json(&self.manifest(harness), &versions)?;
            Ok::<_, anyhow::Error>(())
        })();
        if let Err(error) = committed {
            let _ = remove_slot(&self.directory(harness), &target);
            return Err(error);
        }
        Ok(Some(release.version))
    }

    async fn npm(
        &self,
        args: &[&str],
        scratch: &Path,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<String> {
        let (node, cli) = {
            let guard = self.settings.lock().unwrap();
            (
                guard.node(),
                guard.runtime.join("node/node_modules/npm/bin/npm-cli.js"),
            )
        };
        let config = scratch.join("empty.npmrc");
        let cache = scratch.join("npm-cache");
        let global = scratch.join("empty-global.npmrc");
        fs::write(&config, b"")?;
        let mut arguments = vec![file_path(&cli)];
        arguments.extend(args);
        arguments.extend([
            "--registry",
            REGISTRY,
            "--cache",
            file_path(&cache),
            "--userconfig",
            file_path(&config),
            "--globalconfig",
            file_path(&global),
            "--fetch-retries",
            "0",
            "--fetch-timeout",
            "30000",
            "--loglevel",
            "error",
        ]);
        process(&node, &arguments, scratch, timeout, cancel).await
    }

    async fn latest(
        &self,
        engine: Harness,
        scratch: &Path,
        cancel: &CancellationToken,
    ) -> Result<Release> {
        if engine == Harness::Zcode {
            let data: Value = bounded(cancel, METADATA, async {
                Ok(self
                    .network
                    .get(format!("{API}/releases/latest"))
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await?)
            })
            .await?;
            let version = text(&data["tag_name"])
                .strip_prefix('v')
                .filter(|v| version(v).is_some() && !v.contains('-'))
                .filter(|_| data["draft"] != true && data["prerelease"] != true)
                .context("ZCode 官方发布版本无效")?;
            let name = format!("ZCode-{version}-win-{ARCH}.exe");
            let asset = rows(&data["assets"])
                .iter()
                .find(|row| row["name"] == name)
                .context("ZCode 官方发布缺少对应的 Windows 安装包")?;
            let asset_id = asset["id"]
                .as_u64()
                .filter(|v| *v > 0)
                .context("ZCode 官方发布缺少对应的 Windows 安装包")?;
            let digest = nonempty(&asset["digest"])
                .and_then(|v| v.strip_prefix("sha256:"))
                .filter(|value| valid_sha(value))
                .map(str::to_owned);
            return Ok(Release {
                version: version.into(),
                digest,
                asset: Some(asset_id),
            });
        }
        let metadata = |spec| async move {
            let data = self
                .npm(
                    &[
                        "view",
                        spec,
                        "version",
                        "dist.integrity",
                        "--json",
                        "--prefer-online",
                    ],
                    scratch,
                    METADATA,
                    cancel,
                )
                .await?;
            Ok::<Value, anyhow::Error>(serde_json::from_str(&data)?)
        };
        let spec = format!("{}@latest", npm_name(engine));
        let published = metadata(spec.as_str()).await?;
        let next = nonempty(&published["version"])
            .filter(|value| version(value).is_some())
            .context("官方 npm 发布版本无效")?
            .to_owned();
        let artifact = Artifact::new(engine, &next);
        let published = if matches!(engine, Harness::Codex | Harness::Opencode) {
            metadata(artifact.spec.as_str()).await?
        } else {
            published
        };
        let integrity = nonempty(&published["dist.integrity"])
            .filter(|value| {
                value
                    .strip_prefix("sha512:")
                    .or_else(|| value.strip_prefix("sha512-"))
                    .and_then(|digest| STANDARD.decode(digest).ok())
                    .is_some_and(|digest| digest.len() == 64)
            })
            .filter(|_| published["version"] == artifact.version)
            .context("官方 npm 发布缺少对应的 Windows 安装包或完整性校验")?;
        Ok(Release {
            version: next,
            digest: Some(integrity.into()),
            asset: None,
        })
    }

    async fn zcode_download(
        &self,
        release: &Release,
        scratch: &Path,
        destination: &Path,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let version = &release.version;
        let file = format!("ZCode-{version}-win-{ARCH}.exe");
        let base = format!("{REPO}/releases/download/v{version}");
        let digest = if let Some(digest) = &release.digest {
            digest.clone()
        } else {
            let sums = bounded(cancel, METADATA, async {
                Ok(self
                    .network
                    .get(format!("{base}/SHA256SUMS"))
                    .send()
                    .await?
                    .error_for_status()?
                    .text()
                    .await?)
            })
            .await?;
            sums.lines()
                .filter_map(|line| line.split_once(char::is_whitespace))
                .find_map(|(digest, name)| {
                    (valid_sha(digest) && name.trim().trim_start_matches('*') == file)
                        .then(|| digest.to_owned())
                })
                .context("ZCode 官方校验清单中没有此 Windows 安装包")?
        };
        let archive = scratch.join("zcode-installer.exe");
        bounded(cancel, INSTALL, async {
            let address = format!("{base}/{file}");
            let asset = if let Some(id) = release.asset {
                self.network
                    .get(format!("{API}/releases/assets/{id}"))
                    .header("accept", "application/octet-stream")
                    .send()
                    .await
                    .ok()
                    .and_then(|res| res.error_for_status().ok())
                    .filter(|res| {
                        !res.headers()
                            .get("content-type")
                            .and_then(|v| v.to_str().ok())
                            .is_some_and(|content| content.contains("json"))
                    })
            } else {
                None
            };
            let response = match asset {
                Some(asset) => asset,
                None => self.network.get(address).send().await?.error_for_status()?,
            };
            if response.url().scheme() != "https" {
                bail!("ZCode 下载响应无效");
            }
            let mut body = response.bytes_stream();
            let mut hash = Sha256::new();
            let mut output = tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&archive)
                .await?;
            let mut size = 0;
            while let Some(bytes) = body.next().await {
                let bytes = bytes?;
                size += bytes.len();
                if size > 1024 * 1024 * 1024 {
                    bail!("ZCode 安装包超出大小限制");
                }
                hash.update(&bytes);
                output.write_all(&bytes).await?;
            }
            output.sync_all().await?;
            if format!("{:x}", hash.finalize()) != digest.to_ascii_lowercase() {
                bail!("ZCode 安装包 SHA256 校验失败");
            }
            Ok(())
        })
        .await?;
        let tar = from_env("SystemRoot", PathBuf::from(r"C:\Windows")).join("System32/tar.exe");
        process(
            &tar,
            &[
                "-xf",
                file_path(&archive),
                "-C",
                file_path(destination),
                "--",
                "resources/glm",
                "resources/tools",
                "resources/config",
                "resources/THIRD-PARTY-NOTICES.md",
            ],
            scratch,
            Duration::from_secs(120),
            cancel,
        )
        .await?;
        let provider = destination.join("resources/glm/provider");
        fs::create_dir_all(&provider)?;
        fs::copy(
            destination.join("resources/config/provider/zcode-builtin.json"),
            provider.join("zcode-builtin.json"),
        )?;
        let license: Value = bounded(cancel, METADATA, async {
            Ok(self
                .network
                .get(format!("{API}/contents/LICENSE?ref=v{version}"))
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?)
        })
        .await?;
        if license["encoding"] != "base64" {
            bail!("ZCode 官方许可文件无效");
        }
        let encoded = text(&license["content"])
            .split_whitespace()
            .collect::<String>();
        fs::write(destination.join("LICENSE"), STANDARD.decode(encoded)?)?;
        Ok(())
    }
}

fn valid_sha(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}
fn ensure(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        bail!("更新已取消");
    }
    Ok(())
}

fn owned(path: &Path) -> Result<()> {
    if let Err(error) = fs::create_dir(path) {
        if error.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(error.into());
        }
    }
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || !is_plain(&meta) {
        bail!("Harness 更新目录不是本应用的普通目录");
    }
    Ok(())
}
fn is_plain(meta: &fs::Metadata) -> bool {
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
}

fn remove_slot(parent: &Path, slot: &Path) -> Result<()> {
    if slot.parent() != Some(parent) {
        bail!("无效的 Harness 更新目录");
    }
    let meta = match fs::symlink_metadata(slot) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let root = parent.parent().context("无效的 Harness 更新目录")?;
    if !is_plain(&fs::symlink_metadata(root)?)
        || !is_plain(&fs::symlink_metadata(parent)?)
        || !is_plain(&meta)
        || !fs::canonicalize(slot)?.starts_with(fs::canonicalize(parent)?)
    {
        bail!("Harness 更新目录不是本应用的普通目录");
    }
    if meta.is_dir() {
        fs::remove_dir_all(slot)?;
    } else {
        fs::remove_file(slot)?;
    }
    Ok(())
}

fn npm_name(engine: Harness) -> &'static str {
    match engine {
        Harness::Deepseek => "@deepseek-ai/dsh",
        Harness::Zcode => "",
        Harness::Kimi => "@moonshot-ai/kimi-code",
        Harness::Opencode => "opencode-ai",
        Harness::Codex => "@openai/codex",
    }
}
struct Artifact {
    name: String,
    version: String,
    spec: String,
    install: String,
}
impl Artifact {
    fn new(harness: Harness, version: &str) -> Self {
        if harness == Harness::Codex {
            let name = format!("@openai/codex-win32-{ARCH}");
            let version = format!("{version}-win32-{ARCH}");
            let spec = format!("{}@{version}", npm_name(harness));
            return Self {
                install: format!("{name}@npm:{spec}"),
                name,
                version,
                spec,
            };
        }
        let name = if harness == Harness::Opencode {
            format!("opencode-windows-{ARCH}")
        } else {
            npm_name(harness).to_owned()
        };
        let spec = format!("{name}@{version}");
        Self {
            name,
            version: version.into(),
            install: spec.clone(),
            spec,
        }
    }
}
fn isolated(directory: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for name in [
        "SystemRoot",
        "SystemDrive",
        "windir",
        "ComSpec",
        "PATH",
        "PATHEXT",
        "ProgramFiles",
    ] {
        if let Ok(value) = env::var(name) {
            map.insert(name.into(), value);
        }
    }
    for name in [
        "HOME",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "TEMP",
        "TMP",
    ] {
        map.insert(name.into(), file_path(directory).into());
    }
    map.insert("NO_COLOR".into(), "1".into());
    map
}
async fn bounded<T>(
    cancel: &CancellationToken,
    timeout: Duration,
    future: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    tokio::select! {
        result=tokio::time::timeout(timeout,future)=>result.context("官方更新源响应超时")?,
        _=cancel.cancelled()=>bail!("更新已取消"),
    }
}
async fn process(
    file: &Path,
    args: &[&str],
    scratch: &Path,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<String> {
    bounded(cancel, timeout, async {
        let output = tokio::process::Command::new(file)
            .args(args)
            .current_dir(scratch)
            .env_clear()
            .envs(isolated(scratch))
            .creation_flags(0x08000000)
            .kill_on_drop(true)
            .output()
            .await?;
        if !output.status.success() {
            bail!("Harness 更新工具执行失败 ({})", output.status);
        }
        Ok(String::from_utf8(output.stdout)?)
    })
    .await
}

async fn verify(
    engine: Harness,
    node: &Path,
    location: &Path,
    scratch: &Path,
    cancel: &CancellationToken,
) -> Result<()> {
    fs::create_dir(scratch)?;
    let executable = entry(engine, location);
    if !executable.is_file() {
        bail!("Harness 更新缺少可执行入口");
    }
    let mut command = Command {
        executable: executable.clone(),
        cwd: scratch.to_owned(),
        args: vec![],
        env: isolated(scratch),
        jsonrpc: engine != Harness::Codex && engine != Harness::Zcode,
        deepseek_control: engine == Harness::Deepseek,
        raw_stdout: false,
    };
    match engine {
        Harness::Codex => {
            command.args = ["app-server", "--listen", "stdio://"]
                .map(str::to_owned)
                .to_vec();
            command.env("CODEX_HOME", file_path(scratch));
        }
        Harness::Opencode => {
            command.args.push("acp".into());
            command.env("OPENCODE_DB", file_path(&scratch.join("opencode.db")));
            command.env("OPENCODE_DISABLE_MODELS_FETCH", "true");
        }
        Harness::Kimi => {
            command.executable = node.to_owned();
            command
                .args
                .extend([file_path(&executable).into(), "acp".into()]);
            command.env("KIMI_CODE_HOME", file_path(scratch));
        }
        Harness::Deepseek => {
            let plugin = scratch.join("integration.mjs");
            native::write_text(&plugin, include_str!("dsh-plugin.mjs"))?;
            let url = reqwest::Url::from_file_path(plugin)
                .map_err(|_| anyhow::anyhow!("无效的插件路径"))?;
            let patch = scratch.join("profile.patch.json");
            native::write_json(
                &patch,
                &json!([{"id":"session-persistence-jsonl","config":{"root":scratch.join("sessions"),"compression":"none"}},
                {"insert":[{"id":"entrotect-desktop","name":url.as_str()}]}]),
            )?;
            command.executable = node.to_owned();
            command.args = [
                file_path(&executable),
                "--profile",
                "sdk",
                "--patch",
                file_path(&patch),
            ]
            .map(str::to_owned)
            .to_vec();
            command.env("DSH_HOME", file_path(scratch));
            command.env("DEEPSEEK_API_KEY", "entrotect-update-check");
            command.env("DEEPSEEK_BASE_URL", "http://127.0.0.1:9");
        }
        Harness::Zcode => {
            let help = process(
                node,
                &[file_path(&executable), "--help"],
                scratch,
                METADATA,
                cancel,
            )
            .await?;
            if !["--prompt", "--resume", "--mode"]
                .iter()
                .all(|flag| help.contains(flag))
            {
                bail!("ZCode 命令行与当前 EntroTect 不兼容");
            }
            command.executable = node.to_owned();
            command.args = [file_path(&executable), "agent-server", "--stdio"]
                .map(str::to_owned)
                .to_vec();
            command.env("ZCODE_DATA_BASE_DIR", file_path(scratch));
            command.env(
                "ZCODE_SESSION_DB_PATH",
                file_path(&scratch.join("db.sqlite")),
            );
            command.env("ZCODE_STORAGE_DIR", file_path(scratch));
            let config = executable
                .parent()
                .unwrap()
                .join("provider/zcode-builtin.json");
            command.env("ZCODE_BUILTIN_PROVIDER_CONFIG_FILE", file_path(&config));
        }
    }
    let host = RuntimeHost::default();
    let (rpc, _) = Rpc::start(host.clone(), command).await?;
    let result=bounded(cancel,Duration::from_secs(90),async{
        let sid=Uuid::new_v4().to_string();
        if engine.agent(){
            let agent=Agent::initialize(rpc.clone(),engine,false).await?;
            if engine==Harness::Codex{
                if agent.catalog().await?.is_empty(){bail!("Codex 模型目录不兼容");}
            }else if engine==Harness::Kimi{
                if !agent.can_probe(){bail!("Kimi Code 原生会话接口不兼容");}
            }else{
                let model=agent.open(file_path(scratch),None,None).await?;
                agent.remove_probe(&model).await?;
            }
        }else if engine==Harness::Deepseek{
            rpc.request("initialize",json!({"cwd":scratch,"provider":"deepseek-official","model":"deepseek-flash"}),METADATA).await?;
            rpc.request("session/working-directory/get",json!({"sessionId":sid}),METADATA).await?;
            if !rpc.control("list",Some(&sid),None,METADATA).await?.is_array(){bail!("DeepSeek SDK 命令目录不兼容");}
            rpc.control("pause",Some(&sid),None,METADATA).await?;
            rpc.control("flush",Some(&sid),None,METADATA).await?;
            if !walkdir::WalkDir::new(scratch.join("sessions")).into_iter().filter_map(std::result::Result::ok)
                .any(|entry|entry.file_name()=="session.v4.jsonl"){bail!("DeepSeek 会话文件格式不兼容");}
            rpc.request("session/resume",json!({"sessionId":sid}),METADATA).await?;
        }else{
            let workspace=json!({"workspacePath":scratch,"workspaceKey":format!("entrotect:{sid}")});
            rpc.request("session/list",json!({"workspace":workspace}),METADATA).await?;
            let commands=rpc.request("workspace/readPresentation",json!({"workspace":workspace}),METADATA).await?;
            if !commands["slashCommands"].is_array(){bail!("ZCode 命令目录不兼容");}
            let path=scratch.join("db.sqlite");
            let id=format!("sess_{sid}");
            zcode::dispatch(&json!({"action":"create","target":path,"sessionId":id,"workspace":scratch,"title":"EntroTect update probe"}))
                .map_err(|error|anyhow::anyhow!("{error}"))?;
            rpc.request("session/resume",json!({"sessionId":id,"workspace":workspace}),OPEN_TIMEOUT).await?;
            rpc.request("session/stop",json!({"sessionId":id}),METADATA).await?;
            zcode::dispatch(&json!({"action":"readContext","source":path,"sessionId":id}))
                .map_err(|error|anyhow::anyhow!("{error}"))?;
        }
        Ok(())
    }).await;
    let closed = rpc.close().await;
    host.stop_all();
    result.and(closed)
}
