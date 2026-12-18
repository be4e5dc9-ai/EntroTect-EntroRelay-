use super::*;
use std::io::{Cursor, Read};
use walkdir::WalkDir;
const MAX: u64 = 48 * 1024 * 1024;
const LIMIT: usize = 4096;

pub(super) fn safe(path: &Path) -> bool {
    static RESERVED: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)^(com|lpt)\d(\.|$)").unwrap());
    path.components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
        && path.iter().all(|p| {
            p.to_str().is_some_and(|v| {
                !v.contains([':', '\\', '/'])
                    && !v.ends_with([' ', '.'])
                    && !matches!(
                        v.split('.')
                            .next()
                            .unwrap_or("")
                            .to_ascii_uppercase()
                            .as_str(),
                        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                    )
                    && !RESERVED.is_match(v)
            })
        })
}
fn extract(data: Vec<u8>, target: &Path) -> Result<()> {
    let mut zip = zip::ZipArchive::new(Cursor::new(data)).context("Invalid ZIP")?;
    ensure!(zip.len() <= LIMIT, "Too many files");
    let mut total = 0;
    for i in 0..zip.len() {
        let entry = zip.by_index(i)?;
        let path = entry.enclosed_name().context("Invalid archive path")?;
        ensure!(safe(&path) && !entry.is_symlink(), "Unsafe ZIP entry");
        let out = target.join(path);
        if entry.is_dir() {
            fs::create_dir_all(out)?;
            continue;
        }
        fs::create_dir_all(out.parent().unwrap())?;
        let mut file = fs::File::create_new(out)?;
        total += std::io::copy(&mut entry.take(MAX - total + 1), &mut file)?;
        ensure!(total <= MAX, "Archive too large");
    }
    Ok(())
}

pub fn package(
    root: &Path,
    source: Option<&Path>,
    body: Option<&str>,
) -> Result<(String, PathBuf, Vec<String>, String)> {
    let dir = root.join("objects");
    fs::create_dir_all(&dir)?;
    let stage = tempfile::tempdir_in(&dir)?;
    let mut bytes = 0;
    let mut files = 0;
    if let Some(src) = source {
        for entry in WalkDir::new(src)
            .follow_root_links(false)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|v| v.file_name() != ".git")
        {
            let entry = entry?;
            let rel = entry.path().strip_prefix(src)?;
            use std::os::windows::fs::MetadataExt;
            ensure!(
                fs::symlink_metadata(entry.path())?.file_attributes() & 0x400 == 0,
                "Links are not allowed"
            );
            if entry.file_type().is_dir() {
                continue;
            }
            files += 1;
            ensure!(files <= LIMIT, "Too many files");
            ensure!(
                entry.file_type().is_file() && safe(rel),
                "Invalid skill path"
            );
            if body.is_some() && rel == Path::new("SKILL.md") {
                continue;
            }
            let dest = stage.path().join(rel);
            fs::create_dir_all(dest.parent().unwrap())?;
            bytes += std::io::copy(
                &mut fs::File::open(entry.path())?.take(MAX - bytes + 1),
                &mut fs::File::create_new(dest)?,
            )?;
            ensure!(bytes <= MAX, "Skill too large");
        }
    }
    if let Some(doc) = body {
        ensure!(doc.len() <= 1024 * 1024, "SKILL.md too large");
        fs::write(stage.path().join("SKILL.md"), doc)?;
    }
    let (name, hash, files, desc) = inspect(stage.path())?;
    let dest = dir.join(&hash);
    if !dest.exists() {
        if let Err(err) = fs::rename(stage.path(), &dest) {
            if !dest.is_dir() {
                return Err(err.into());
            }
        }
    }
    ensure!(inspect(&dest)?.1 == hash, "Skill object has been modified");
    Ok((name, dest, files, desc))
}
pub fn inspect(dir: &Path) -> Result<(String, String, Vec<String>, String)> {
    let doc = dir.join("SKILL.md");
    ensure!(
        fs::metadata(&doc)?.len() < 1024 * 1024,
        "SKILL.md too large"
    );
    let body = fs::read_to_string(doc)?.replace("\r\n", "\n");
    let header = body
        .trim_start_matches('\u{feff}')
        .strip_prefix("---\n")
        .and_then(|v| v.split_once("\n---"))
        .context("Missing SKILL.md front matter")?
        .0;
    let meta: Value =
        serde_yaml_ng::from_str(header).map_err(|_| anyhow!("Invalid SKILL.md front matter"))?;
    let name = valid_name(text(&meta["name"]))?;
    let desc = nonempty(&meta["description"]).context("Missing description")?;
    let mut files = vec![];
    let mut hash = Sha256::new();
    let mut size = 0;
    for item in WalkDir::new(dir)
        .follow_root_links(false)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|v| v.file_name() != ".git")
    {
        let entry = item?;
        use std::os::windows::fs::MetadataExt;
        let md = fs::symlink_metadata(entry.path())?;
        ensure!(md.file_attributes() & 0x400 == 0, "Unsupported link");
        if entry.file_type().is_dir() {
            continue;
        }
        size += md.len();
        ensure!(size <= MAX && files.len() < LIMIT, "Skill too large");
        let rel = file_path(entry.path().strip_prefix(dir)?).replace('\\', "/");
        hash.update(rel.as_bytes());
        hash.update([0]);
        hash.update(md.len().to_le_bytes());
        std::io::copy(&mut fs::File::open(entry.path())?, &mut hash)?;
        files.push(rel);
    }
    Ok((
        name,
        format!("{:x}", hash.finalize()),
        files,
        desc.chars().take(240).collect(),
    ))
}
pub fn changes(old: &Path, new: &Path) -> Result<Vec<String>> {
    let mut files = inspect(old)?.2;
    files.extend(inspect(new)?.2);
    files.sort();
    files.dedup();
    let mut out = vec![];
    for name in files {
        let (a, b) = (old.join(&name), new.join(&name));
        let status = if !a.is_file() {
            "+"
        } else if !b.is_file() {
            "−"
        } else if fs::read(a)? != fs::read(b)? {
            "Δ"
        } else {
            continue;
        };
        out.push(format!("{status} {name}"));
    }
    Ok(out)
}
pub fn folders(root: &Path, depth: usize) -> Vec<PathBuf> {
    WalkDir::new(root)
        .follow_root_links(false)
        .max_depth(depth)
        .into_iter()
        .filter_entry(|e| {
            !matches!(
                e.file_name().to_str(),
                Some(".git" | "node_modules" | "target")
            )
        })
        .take(20000)
        .filter_map(Result::ok)
        .filter(|v| v.file_type().is_file() && v.file_name() == "SKILL.md")
        .filter_map(|v| v.path().parent().map(Path::to_owned))
        .take(500)
        .collect()
}
pub fn archive(root: &Path, data: Vec<u8>, origin: &str) -> Result<Vec<Candidate>> {
    let tmp = tempfile::tempdir()?;
    extract(data, tmp.path())?;
    let mut out = vec![];
    for path in folders(tmp.path(), 12) {
        let rel = path
            .strip_prefix(tmp.path())?
            .to_string_lossy()
            .replace('\\', "/");
        let sub = if origin.starts_with("github:") {
            rel.split_once('/').map_or("", |v| v.1)
        } else {
            &rel
        };
        let c = Candidate::skill(root, Some(&path), None, format!("{origin}#{sub}"));
        out.push(c.unwrap_or_else(|_| Candidate::invalid(sub, "Invalid SKILL.md")));
    }
    ensure!(!out.is_empty(), "No SKILL.md found");
    Ok(out)
}
async fn download(url: reqwest::Url, limit: usize) -> Result<Vec<u8>> {
    let client = reqwest::Client::builder()
        .user_agent("EntroTect")
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(35))
        .build()?;
    // Only retry idempotent discovery requests. Never retry an MCP tool call.
    for attempt in 0..=1 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let mut response = match client.get(url.clone()).send().await {
            Ok(r) if attempt == 0 && matches!(r.status().as_u16(), 502..=504) => continue,
            Err(e) if attempt == 0 && (e.is_connect() || e.is_timeout() || e.is_request()) => {
                continue
            }
            result => result?.error_for_status()?,
        };
        let mut data = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    ensure!(data.len() + chunk.len() <= limit, "Download too large");
                    data.extend_from_slice(&chunk);
                }
                Ok(None) => return Ok(data),
                Err(_) if attempt == 0 => break,
                Err(e) => return Err(e.into()),
            }
        }
    }
    bail!("Download incomplete")
}
pub fn repo_name(input: &str) -> Result<String> {
    let repo = input
        .trim()
        .trim_start_matches("https://github.com/")
        .trim_end_matches('/')
        .trim_end_matches(".git");
    ensure!(
        regex::Regex::new(r"^[\w-]+/[\w.-]+$")?.is_match(repo)
            && !repo.ends_with("/..")
            && !repo.ends_with("/."),
        "Expected owner/repo"
    );
    Ok(repo.into())
}
pub async fn repository(root: PathBuf, input: &str) -> Result<Vec<Candidate>> {
    let repo = repo_name(input)?;
    let url = reqwest::Url::parse(&format!("https://codeload.github.com/{repo}/zip/HEAD"))?;
    let data = download(url, MAX as usize).await?;
    tokio::task::spawn_blocking(move || archive(&root, data, &format!("github:{repo}"))).await?
}
pub async fn search(query: &str) -> Result<Value> {
    ensure!(
        query.trim().chars().count() >= 2,
        "Enter at least two characters"
    );
    let url = reqwest::Url::parse_with_params(
        "https://skills.sh/api/search",
        &[("q", query), ("limit", "30")],
    )?;
    let res = download(url, 2 * 1024 * 1024).await?;
    let value: Value = serde_json::from_slice(&res)?;
    Ok(json!(rows(&value["skills"]).iter().filter_map(|s|Some(json!({"name":s["name"],"repo":repo_name(text(&s["source"])).ok()?,"installs":s["installs"]}))).collect::<Vec<_>>()))
}

#[cfg(test)]
#[tokio::test]
async fn discovery_retries_transient_errors_only_and_enforces_size_limit() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let _ = rustls::crypto::ring::default_provider().install_default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = reqwest::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let server = tokio::spawn(async move {
        for status in ["503 Busy", "200 OK", "404 Missing", "200 OK"] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(&mut stream).lines();
            while let Some(line) = reader.next_line().await.unwrap() {
                if line.is_empty() {
                    break;
                }
            }
            let reply =
                format!("HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
            stream.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    assert_eq!(download(url.clone(), 2).await.unwrap(), b"ok");
    assert!(download(url.clone(), 2)
        .await
        .unwrap_err()
        .to_string()
        .contains("404"));
    assert!(download(url, 1)
        .await
        .unwrap_err()
        .to_string()
        .contains("too large"));
    server.await.unwrap();
}
