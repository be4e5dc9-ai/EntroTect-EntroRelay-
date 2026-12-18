use super::{common::*, Engine};
use anyhow::{ensure, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use entrotect_core::native;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fs, io::Write, path::Path};

const LIMIT: usize = 12 * 1024 * 1024;
pub(super) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub(super) fn blob(root: &Path, bytes: &[u8]) -> Result<String> {
    let hash = digest(bytes);
    let path = root.join(&hash);
    if !path.is_file() {
        native::atomic_write(&path, |f| f.write_all(bytes))?;
    }
    Ok(hash)
}
pub(super) fn read(root: &Path, hash: &str) -> Result<Vec<u8>> {
    ensure!(
        hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid hash"
    );
    let file = root.join(hash);
    ensure!(file.metadata()?.len() <= LIMIT as u64, "Too large");
    let bytes = fs::read(file)?;
    ensure!(digest(&bytes) == hash, "Attachment checksum mismatch");
    Ok(bytes)
}
// Reject corrupt PNG chunks here so a CLI cannot silently drop an image
// while the workbench marks it as delivered.
fn valid_png(mut chunks: &[u8]) -> bool {
    let mut header = false;
    let mut data = false;
    while chunks.len() >= 12 {
        let len = u32::from_be_bytes(chunks[..4].try_into().unwrap()) as usize;
        if len > chunks.len() - 12 {
            return false;
        }
        let mut crc = flate2::Crc::new();
        crc.update(&chunks[4..8 + len]);
        if crc.sum().to_be_bytes() != chunks[8 + len..12 + len] {
            return false;
        }
        match &chunks[4..8] {
            b"IHDR" if !header && len == 13 => header = true,
            _ if !header => return false,
            b"IDAT" => data = true,
            b"IEND" => return data && len == 0,
            _ => {}
        }
        chunks = &chunks[12 + len..];
    }
    false
}
fn mime(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        if valid_png(&bytes[8..]) {
            "image/png"
        } else {
            "application/octet-stream"
        }
    } else if bytes.starts_with(b"\xff\xd8\xff") && bytes.ends_with(b"\xff\xd9") {
        "image/jpeg"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else if !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok() {
        "text/plain"
    } else {
        "application/octet-stream"
    }
}
pub(super) fn remove_embedded(entries: &mut [Value], files: &[Value]) -> bool {
    let mut changed = false;
    for row in entries.iter_mut().filter(|v| v["role"] == "user") {
        let mut body = text(&row["text"]);
        let original = body.len();
        while let Some((base, tail)) = body.rsplit_once("\n\n<entrotect-file name=") {
            let Some((header, content)) = tail.split_once(">\n") else {
                break;
            };
            let Some(content) = content.strip_suffix("\n</entrotect-file>") else {
                break;
            };
            let hash = digest(content.as_bytes());
            if !files
                .iter()
                .any(|v| v["hash"] == hash && header == format!("{} sha256=\"{hash}\"", v["name"]))
            {
                break;
            }
            body = base;
        }
        if body.len() != original {
            row["text"] = json!(body);
            changed = true;
        }
    }
    changed
}
fn vision(engine: Harness, selection: &str) -> bool {
    let m = native_model(selection)
        .unwrap_or(selection)
        .to_ascii_lowercase();
    matches!(engine, Harness::Codex | Harness::Opencode | Harness::Kimi)
        && [
            "vision",
            "gpt-4o",
            "gpt-4.1",
            "gpt-5",
            "gpt-6",
            "claude-",
            "gemini-",
            "kimi-k2.5",
            "-vl",
        ]
        .iter()
        .any(|name| m.contains(name))
}

#[derive(Default)]
pub(super) struct Delivery {
    pub text: String,
    pub images: Vec<Value>,
    image_files: Vec<Value>,
    pub notices: Vec<Value>,
    pub sent: Vec<Value>,
    pub reserve: usize,
}
impl Delivery {
    pub fn skip_images(&mut self) {
        for file in self.image_files.drain(..) {
            self.sent.retain(|hash| hash != &file["hash"]);
            self.notices
                .push(json!({"name":file["name"],"reason":"目标不支持该格式"}));
        }
        self.images.clear();
    }
    pub fn blocks(&self, codex: bool) -> Value {
        let mut list = vec![json!({"type":"text","text":self.text})];
        for item in &self.images {
            list.push(if codex {json!({"type":"image","url":format!("data:{};base64,{}",text(&item["mimeType"]),text(&item["data"]))})}else{item.clone()});
        }
        Value::Array(list)
    }
}
impl Engine {
    pub(super) fn filter_attachments(&self, chat: &mut Value) -> Result<()> {
        let v = self.context.call(chat, "views", &chat["canonicalPath"])?;
        let mut retained = rows(&v["retained"]).to_vec();
        remove_embedded(&mut retained, rows(&chat["activeAttachments"]));
        let prompts: HashSet<_> = retained
            .iter()
            .filter(|v| v["role"] == "user")
            .map(|v| digest(text(&v["text"]).as_bytes()))
            .collect();
        if let Some(files) = chat["activeAttachments"].as_array_mut() {
            files.retain(|v| prompts.contains(text(&v["promptHash"])));
        }
        Ok(())
    }
    pub(super) async fn add_files(&self, p: &Value, pick: bool) -> Result<Value> {
        let root = self.store().root.join("attachments");
        let mut out = Vec::new();
        let mut add = |name: &str, bytes: Vec<u8>| -> Result<()> {
            ensure!(bytes.len() <= LIMIT, "单个附件最大 12 MB");
            let hash = blob(&root, &bytes)?;
            let name: String = name
                .chars()
                .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | '<' | '>'))
                .take(160)
                .collect();
            out.push(json!({"hash":hash,"name":name,"mime":mime(&bytes),"size":bytes.len()}));
            Ok(())
        };
        if pick {
            for file in rfd::AsyncFileDialog::new()
                .pick_files()
                .await
                .unwrap_or_default()
            {
                ensure!(
                    file.path().metadata()?.len() <= LIMIT as u64,
                    "单个附件最大 12 MB"
                );
                add(&file.file_name(), tokio::fs::read(file.path()).await?)?;
            }
        } else {
            let value = field(p, "data")?;
            ensure!(value.len() <= LIMIT * 4 / 3, "单个附件最大 12 MB");
            add(field(p, "name")?, STANDARD.decode(value)?)?;
        }
        Ok(Value::Array(out))
    }

    pub(super) fn delivery(
        &self,
        chat: &Value,
        engine: Harness,
        input: &str,
        new: &Value,
        budget: usize,
        replay: bool,
    ) -> Delivery {
        let mut d = Delivery {
            text: input.into(),
            ..Default::default()
        };
        let settings = self.runtime().preferences();
        let default = settings.default_model(engine);
        let model = nonempty(&chat["modelId"]).unwrap_or(&default);
        let mut seen = HashSet::new();
        let mut bytes = 0;
        let mut left = budget.saturating_sub(if chat["revision"] == 0 {
            0
        } else {
            (budget / 4).min(4096)
        });
        let prior = &chat["bindings"][engine.id()]["delivered"];
        let mut files = rows(new).to_vec();
        if replay {
            files.extend_from_slice(rows(&chat["activeAttachments"]));
        }
        for file in files {
            let hash = text(&file["hash"]);
            if !seen.insert(hash.to_owned()) || rows(prior).iter().any(|v| v == hash) {
                continue;
            }
            let mut skip = |why: &str| d.notices.push(json!({"name":file["name"],"reason":why}));
            let Ok(data) = read(&self.store().root.join("attachments"), hash) else {
                skip("原件缺失或校验失败");
                continue;
            };
            let ty = mime(&data);
            let estimate = if ty == "text/plain" {
                data.len() + 96
            } else {
                4096
            };
            if ty == "application/octet-stream"
                || (ty.starts_with("image/") && !vision(engine, model))
            {
                skip("目标不支持该格式");
                continue;
            }
            if estimate >= left || bytes + data.len() > 20 * 1024 * 1024 {
                skip("附件超出可用窗口");
                continue;
            }
            left -= estimate;
            bytes += data.len();
            if ty == "text/plain" {
                d.text.push_str(&format!(
                    "\n\n<entrotect-file name={} sha256=\"{hash}\">\n{}\n</entrotect-file>",
                    file["name"],
                    String::from_utf8_lossy(&data)
                ));
            } else {
                d.image_files.push(file.clone());
                d.images
                    .push(json!({"type":"image","mimeType":ty,"data":STANDARD.encode(data)}));
            }
            d.reserve += estimate;
            d.sent.push(json!(hash));
        }
        d
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn immutable_and_checked() {
        let mut png=STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=").unwrap();
        assert_eq!(mime(&png), "image/png");
        png[43] ^= 1;
        assert_eq!(mime(&png), "application/octet-stream");
        let dir = tempfile::tempdir().unwrap();
        let id = blob(dir.path(), b"original").unwrap();
        assert_eq!(read(dir.path(), &id).unwrap(), b"original");
        fs::write(dir.path().join(&id), b"modified").unwrap();
        assert!(read(dir.path(), &id).is_err());
        assert!(read(dir.path(), "../bad").is_err());
        assert!(!vision(Harness::Codex, "api:deepseek:deepseek-flash"));
    }
}
