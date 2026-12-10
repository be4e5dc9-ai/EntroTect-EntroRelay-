use super::*;
use serde::de::DeserializeOwned;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::NamedTempFile;

pub fn read_json<T: DeserializeOwned + Default>(path: &Path) -> io::Result<T> {
    match fs::File::open(path) {
        Ok(file) => serde_json::from_reader(BufReader::new(file)).map_err(io::Error::other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e),
    }
}

pub fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    atomic_write(path, |file| Ok(serde_json::to_writer_pretty(file, value)?))
}

pub fn write_text(path: &Path, content: &str) -> io::Result<()> {
    atomic_write(path, |file| file.write_all(content.as_bytes()))
}

pub(crate) fn atomic_write(
    path: &Path,
    write: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("Missing parent directory"))?;
    fs::create_dir_all(dir)?;
    let mut temp = NamedTempFile::new_in(dir)?;
    write(temp.as_file_mut())?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    for attempt in 0..=6 {
        match temp.persist(path) {
            Ok(_) => return Ok(()),
            Err(e) if attempt < 6 && matches!(e.error.raw_os_error(), Some(5 | 32 | 33)) => {
                temp = e.file;
                std::thread::sleep(Duration::from_millis(20 << attempt));
            }
            Err(e) => return Err(e.error),
        }
    }
    unreachable!()
}

pub fn catalog(source: &Path, private: &Path) -> io::Result<Catalog> {
    let rows: Vec<Value> = read_json(&source.join("projects.json"))?;
    let mut projects: Vec<String> = read_json(&private.join("opened-projects.json"))?;
    projects.extend(
        rows.iter()
            .filter_map(|v| v.as_str().or_else(|| v["workspace"].as_str()))
            .map(str::to_owned),
    );
    let mut chats: Vec<Chat> = read_json(&source.join("conversations.json"))?;
    chats.sort_by_key(|c| std::cmp::Reverse(c.updated_at));
    projects.extend(chats.iter().map(|c| c.workspace.clone()));
    let mut seen = HashSet::new();
    projects.retain(|p| Path::new(p).is_absolute() && seen.insert(project_key(p)));
    let settings: Value = read_json(&source.join("settings.json"))?;
    let private_board = private.join("workbench.json");
    let board: Workbench = if private_board.try_exists()? {
        read_json(&private_board)?
    } else {
        read_json(&source.join("workbench.json"))?
    };
    Ok(Catalog {
        projects,
        chats,
        board,
        theme: settings["theme"].as_str().unwrap_or("light").into(),
        language: settings["language"].as_str().unwrap_or("system").into(),
    })
}

pub(crate) fn conversation_dir(root: &Path, id: &str) -> io::Result<PathBuf> {
    if id.len() != 36 || !id.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-') {
        return Err(io::Error::other("无效的对话 ID"));
    }
    Ok(root.join("conversations").join(id))
}

pub fn messages(root: &Path, id: &str) -> io::Result<Vec<Message>> {
    let path = conversation_dir(root, id)?.join("display.jsonl");
    let file = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e),
    };
    let mut items = Vec::new();
    let mut positions = HashMap::new();
    for line in BufReader::new(file).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let item: Message = serde_json::from_str(&line)?;
        let pos = *positions.entry(item.id.clone()).or_insert(items.len());
        if pos == items.len() {
            items.push(item)
        } else {
            items[pos] = item
        }
    }
    Ok(items)
}

/// The worker serializes requests by index or conversation channel before calling this host.
pub fn store(root: &Path, request: &Value) -> io::Result<Value> {
    let action = request["action"].as_str().unwrap_or("");
    if matches!(action, "loadIndex" | "saveIndex") {
        let file = match request["index"].as_str() {
            Some("projects") => root.join("projects.json"),
            Some("conversations") => root.join("conversations.json"),
            _ => return Err(io::Error::other("无效的索引")),
        };
        if action == "loadIndex" {
            return read_json::<Vec<Value>>(&file).map(Value::Array);
        }
        let rows = request["rows"]
            .as_array()
            .ok_or_else(|| io::Error::other("索引必须是数组"))?;
        write_json(&file, rows)?;
        return Ok(Value::Null);
    }
    let id = request["id"].as_str().unwrap_or("");
    let dir = conversation_dir(root, id)?;
    match action {
        "items" => Ok(serde_json::to_value(messages(root, id)?)?),
        "replaceItems" => {
            let rows = request["items"]
                .as_array()
                .ok_or_else(|| io::Error::other("无效的消息列表"))?;
            atomic_write(&dir.join("display.jsonl"), |f| {
                let mut writer = io::BufWriter::new(f);
                for row in rows {
                    serde_json::to_writer(&mut writer, row)?;
                    writer.write_all(b"\n")?;
                }
                writer.flush()
            })?;
            Ok(Value::Null)
        }
        "append" => {
            let file = match request["channel"].as_str() {
                Some("display") => "display.jsonl",
                Some("native") => "native.jsonl",
                _ => return Err(io::Error::other("无效的消息类型")),
            };
            let mut line = serde_json::to_vec(
                request
                    .get("value")
                    .ok_or_else(|| io::Error::other("缺少记录"))?,
            )?;
            line.push(b'\n');
            fs::create_dir_all(&dir)?;
            let mut out = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join(file))?;
            let original = out.metadata()?.len();
            if let Err(err) = out.write_all(&line) {
                out.set_len(original)?;
                return Err(err);
            }
            Ok(Value::Null)
        }
        _ => Err(io::Error::other("无效的存储操作")),
    }
}

fn locate(workspace: &Path, relative: &str) -> io::Result<PathBuf> {
    if !workspace.is_absolute()
        || relative.contains(['\0', ':'])
        || Path::new(relative).components().any(|c| {
            matches!(
                c,
                std::path::Component::RootDir | std::path::Component::Prefix(_)
            )
        })
    {
        return Err(io::Error::other("无效的项目路径"));
    }
    let root = workspace.canonicalize()?;
    let resolved = root.join(relative).canonicalize()?;
    if !resolved.starts_with(&root) {
        return Err(io::Error::other("该链接指向项目目录之外"));
    }
    Ok(resolved)
}

#[cfg(windows)]
fn name_order(a: &str, b: &str) -> std::cmp::Ordering {
    #[link(name = "kernel32")]
    extern "system" {
        fn CompareStringEx(
            locale: *const u16,
            flags: u32,
            a: *const u16,
            alen: i32,
            b: *const u16,
            blen: i32,
            version: *const (),
            reserved: *const (),
            param: isize,
        ) -> i32;
    }
    let a16: Vec<_> = a.encode_utf16().collect();
    let b16: Vec<_> = b.encode_utf16().collect();
    let locale = [122, 104, 45, 67, 78, 0];
    let result = unsafe {
        CompareStringEx(
            locale.as_ptr(),
            8,
            a16.as_ptr(),
            a16.len() as i32,
            b16.as_ptr(),
            b16.len() as i32,
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    };
    if result == 0 {
        a.cmp(b)
    } else {
        result.cmp(&2)
    }
}
#[cfg(not(windows))]
fn name_order(a: &str, b: &str) -> std::cmp::Ordering {
    a.cmp(b)
}

pub fn files(workspace: &Path, relative: &str) -> io::Result<Listing> {
    let mut entries = Vec::new();
    for item in fs::read_dir(locate(workspace, relative)?)? {
        let item = item?;
        let name = item.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        let ty = item.file_type()?;
        let kind = if ty.is_symlink() {
            "link"
        } else if ty.is_dir() {
            "directory"
        } else {
            "file"
        };
        let path = Path::new(relative)
            .join(&name)
            .to_string_lossy()
            .replace('\\', "/");
        entries.push(Entry {
            name,
            path,
            kind: kind.into(),
        });
    }
    entries.sort_by(|a, b| {
        (b.kind == "directory")
            .cmp(&(a.kind == "directory"))
            .then_with(|| name_order(&a.name, &b.name))
    });
    let truncated = entries.len() > 500;
    entries.truncate(500);
    Ok(Listing { entries, truncated })
}

fn mime(path: &Path, b: &[u8]) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" if b.starts_with(b"\x89PNG\r\n\x1a\n") => Some("image/png"),
        "jpg" | "jpeg" if b.starts_with(&[255, 216, 255]) => Some("image/jpeg"),
        "gif" if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") => Some("image/gif"),
        "webp" if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") => Some("image/webp"),
        "bmp" if b.len() >= 14 && b.starts_with(b"BM") => Some("image/bmp"),
        _ => None,
    }
}

pub fn preview_reference(workspace: &Path, name: &str) -> io::Result<Preview> {
    if !workspace.is_absolute() || name.is_empty() || name.contains(['\0', '\r', '\n']) {
        return Err(io::Error::other("无效的文件引用"));
    }
    #[cfg(windows)]
    {
        let plain = name.replace('/', "\\");
        let tail = if plain
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
            && plain.as_bytes().get(1..3) == Some(b":\\")
        {
            &plain[2..]
        } else {
            &plain
        };
        if plain.starts_with(r"\\?\") || plain.starts_with(r"\\.\") || tail.contains(':') {
            return Err(io::Error::other("无效的文件引用"));
        }
    }
    let supplied = Path::new(name);
    let relative = if supplied.is_absolute() {
        // A reference may use the canonical spelling of a project opened through a junction.
        if let Ok(path) = supplied.strip_prefix(workspace) {
            path.to_owned()
        } else {
            let real = supplied.canonicalize()?;
            real.strip_prefix(workspace.canonicalize()?)
                .map_err(|_| io::Error::other("只能预览当前项目内的文件"))?
                .to_owned()
        }
    } else {
        supplied.to_owned()
    };
    if relative
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        let root = workspace.canonicalize()?;
        let resolved = workspace.join(&relative).canonicalize()?;
        let cleaned = resolved
            .strip_prefix(root)
            .map_err(|_| io::Error::other("只能预览当前项目内的文件"))?;
        return preview(workspace, &cleaned.to_string_lossy());
    }
    preview(workspace, &relative.to_string_lossy()).map_err(|err| {
        if err.kind() == io::ErrorKind::NotFound {
            io::Error::other("项目中找不到这个文件")
        } else {
            err
        }
    })
}
fn decode(bytes: &[u8], truncated: bool) -> Option<String> {
    if bytes.starts_with(&[255, 254]) || bytes.starts_with(&[254, 255]) {
        let body = &bytes[2..];
        if !truncated && body.len() % 2 != 0 {
            return None;
        }
        let le = bytes[0] == 255;
        let mut units: Vec<_> = body
            .chunks_exact(2)
            .map(|b| {
                if le {
                    u16::from_le_bytes([b[0], b[1]])
                } else {
                    u16::from_be_bytes([b[0], b[1]])
                }
            })
            .collect();
        if truncated && units.last().is_some_and(|c| (0xd800..=0xdbff).contains(c)) {
            units.pop();
        }
        return String::from_utf16(&units).ok();
    }
    if bytes.contains(&0) {
        return None;
    }
    let body = bytes.strip_prefix(&[239, 187, 191]).unwrap_or(bytes);
    match std::str::from_utf8(body) {
        Ok(s) => Some(s.into()),
        Err(e) if truncated && e.error_len().is_none() => {
            std::str::from_utf8(&body[..e.valid_up_to()])
                .ok()
                .map(str::to_owned)
        }
        _ => None,
    }
}

pub fn preview(workspace: &Path, relative: &str) -> io::Result<Preview> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use sha2::{Digest, Sha256};
    const LIMIT: u64 = 512 * 1024;
    let path = locate(workspace, relative)?;
    let mut f = fs::File::open(path)?;
    let stat = f.metadata()?;
    if !stat.is_file() {
        return Err(io::Error::other("请选择普通文件"));
    }
    let mut bytes = Vec::new();
    (&mut f).take(14).read_to_end(&mut bytes)?;
    let size = stat.len();
    let name = Path::new(relative);
    let format = mime(name, &bytes);
    let limit = if format.is_some() && size <= 4 * 1024 * 1024 {
        4 * 1024 * 1024
    } else {
        LIMIT
    };
    f.take(limit - bytes.len() as u64).read_to_end(&mut bytes)?;
    let clipped = size > bytes.len() as u64;
    let mut result = Preview {
        path: relative.replace('\\', "/"),
        parent: workspace
            .join(name)
            .parent()
            .unwrap_or(workspace)
            .to_string_lossy()
            .into_owned(),
        size,
        text: String::new(),
        binary: true,
        truncated: clipped,
        image: None,
        version: None,
    };
    if let Some(mime) = format {
        if !clipped {
            result.image = Some(Image {
                mime: mime.into(),
                base64: STANDARD.encode(&bytes),
            });
        }
    } else {
        result.version = Some(format!("{:x}", Sha256::digest(&bytes)));
        if let Some(s) = decode(&bytes, clipped) {
            result.binary = false;
            let normalized = s.replace("\r\n", "\n");
            let mut lines = normalized.split('\n');
            result.text = lines.by_ref().take(5000).collect::<Vec<_>>().join("\n");
            result.truncated |= lines.next().is_some();
        }
    }
    Ok(result)
}
