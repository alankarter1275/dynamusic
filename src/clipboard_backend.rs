use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipKind {
    Text,
    Image,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipSource {
    History,
    Pinned,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipItem {
    /// `cliphist` numeric ID for History items, or filename for Pinned items.
    pub id: String,
    /// Single-line display summary.
    pub title: String,
    /// Subtitle (e.g. dimensions + size for images, or empty for text).
    pub meta: String,
    pub kind: ClipKind,
    pub source: ClipSource,
}

#[derive(Debug, Clone)]
pub struct ClipPaths {
    pub text_db: PathBuf,
    pub image_db: PathBuf,
    pub text_pin_dir: PathBuf,
    pub image_pin_dir: PathBuf,
    pub notes_dir: PathBuf,
    pub screenshots_dir: PathBuf,
}

impl ClipPaths {
    pub fn from_home() -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        Self {
            text_db: home.join(".cache/cliphist/text.db"),
            image_db: home.join(".cache/cliphist/image.db"),
            text_pin_dir: home.join(".local/share/cliphist_text_pinned"),
            image_pin_dir: home.join(".local/share/cliphist_pinned"),
            notes_dir: home.join("Notes"),
            screenshots_dir: home.join("Pictures/Screenshots"),
        }
    }

    pub fn db_for(&self, kind: ClipKind) -> &Path {
        match kind {
            ClipKind::Text => &self.text_db,
            ClipKind::Image => &self.image_db,
        }
    }

    pub fn pin_dir_for(&self, kind: ClipKind) -> &Path {
        match kind {
            ClipKind::Text => &self.text_pin_dir,
            ClipKind::Image => &self.image_pin_dir,
        }
    }
}

pub fn parse_cliphist_text_list(output: &str) -> Vec<ClipItem> {
    let mut items = Vec::new();
    for line in output.lines() {
        let Some((id, preview)) = line.split_once('\t') else {
            continue;
        };
        let id = id.trim();
        if id.is_empty() {
            continue;
        }
        items.push(ClipItem {
            id: id.to_string(),
            title: preview.to_string(),
            meta: String::new(),
            kind: ClipKind::Text,
            source: ClipSource::History,
        });
    }
    items
}

pub fn parse_cliphist_image_list(output: &str) -> Vec<ClipItem> {
    let mut items = Vec::new();
    for line in output.lines() {
        let Some((id, rest)) = line.split_once('\t') else {
            continue;
        };
        let id = id.trim();
        if id.is_empty() || !rest.contains("[[ binary data") {
            continue;
        }
        let cleaned = rest
            .trim()
            .trim_start_matches("[[ binary data")
            .trim_end_matches("]]")
            .trim();
        let parts: Vec<&str> = cleaned.split_whitespace().collect();
        // Format from cliphist: "<num> <unit> <fmt> <WxH>"
        let (title, meta) = if parts.len() >= 4 {
            let fmt = parts[2].to_ascii_uppercase();
            let dims = parts[3].replace('x', "×");
            let size = format!("{} {}", parts[0], parts[1]);
            (format!("{fmt}  {dims}"), size)
        } else {
            ("Image".to_string(), cleaned.to_string())
        };
        items.push(ClipItem {
            id: id.to_string(),
            title,
            meta,
            kind: ClipKind::Image,
            source: ClipSource::History,
        });
    }
    items
}

pub fn first_non_empty_line(content: &str) -> String {
    content
        .lines()
        .map(|l| l.trim())
        .find(|l| !l.is_empty())
        .map(|l| l.chars().take(120).collect())
        .unwrap_or_else(|| "[Empty Note]".to_string())
}

pub fn make_note_slug(text: &str) -> String {
    let first_line = text.lines().next().unwrap_or("").trim();
    let mut out = String::new();
    let mut prev_underscore = false;
    for ch in first_line.chars() {
        if ch.is_whitespace() || ch == '_' {
            if !prev_underscore && !out.is_empty() {
                out.push('_');
                prev_underscore = true;
            }
        } else if ch.is_ascii_alphanumeric() || ch == '-' {
            out.push(ch);
            prev_underscore = false;
        }
        if out.len() >= 22 {
            break;
        }
    }
    out.trim_matches('_').to_string()
}

pub fn format_bytes_short(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KiB", bytes / 1024)
    }
}

pub fn list_items(paths: &ClipPaths, kind: ClipKind, source: ClipSource) -> Vec<ClipItem> {
    match source {
        ClipSource::History => {
            let db = paths.db_for(kind);
            let Ok(out) = Command::new("cliphist")
                .args(["-db-path"])
                .arg(db)
                .arg("list")
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
            else {
                return Vec::new();
            };
            if !out.status.success() {
                return Vec::new();
            }
            let text = String::from_utf8_lossy(&out.stdout);
            match kind {
                ClipKind::Text => parse_cliphist_text_list(&text),
                ClipKind::Image => parse_cliphist_image_list(&text),
            }
        }
        ClipSource::Pinned => {
            let dir = paths.pin_dir_for(kind);
            let Ok(read_dir) = fs::read_dir(dir) else {
                return Vec::new();
            };
            let ext = match kind {
                ClipKind::Text => "txt",
                ClipKind::Image => "png",
            };
            let mut entries: Vec<(SystemTime, PathBuf, u64)> = read_dir
                .flatten()
                .filter_map(|e| {
                    let p = e.path();
                    if p.extension().and_then(|s| s.to_str()) != Some(ext) || !p.is_file() {
                        return None;
                    }
                    let meta = fs::metadata(&p).ok()?;
                    let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
                    Some((mtime, p, meta.len()))
                })
                .collect();
            entries.sort_by(|a, b| b.0.cmp(&a.0));

            let times: Vec<SystemTime> = entries.iter().map(|(t, _, _)| *t).collect();
            let formatted_times = if kind == ClipKind::Image {
                format_timestamps_batch(&times)
            } else {
                Vec::new()
            };

            entries
                .into_iter()
                .enumerate()
                .filter_map(|(idx, (_, path, size))| {
                    let fname = path.file_name()?.to_str()?.to_string();
                    let (title, meta) = match kind {
                        ClipKind::Text => (first_non_empty_line(&fs::read_to_string(&path).unwrap_or_default()), String::new()),
                        ClipKind::Image => {
                            let sz = format_bytes_short(size);
                            let ts = formatted_times.get(idx).map(|s| s.as_str()).unwrap_or("");
                            let meta = if ts.is_empty() {
                                sz
                            } else {
                                format!("{sz}  ·  {ts}")
                            };
                            ("PNG".to_string(), meta)
                        }
                    };
                    Some(ClipItem {
                        id: fname,
                        title,
                        meta,
                        kind,
                        source: ClipSource::Pinned,
                    })
                })
                .collect()
        }
    }
}

pub fn decode_bytes(paths: &ClipPaths, item: &ClipItem) -> Result<Vec<u8>, String> {
    match item.source {
        ClipSource::History => {
            let out = Command::new("cliphist")
                .args(["-db-path"])
                .arg(paths.db_for(item.kind))
                .args(["decode", &item.id])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .map_err(|e| format!("cliphist decode failed: {e}"))?;
            if !out.status.success() {
                return Err("Failed to decode clipboard item".to_string());
            }
            Ok(out.stdout)
        }
        ClipSource::Pinned => {
            let path = paths.pin_dir_for(item.kind).join(&item.id);
            fs::read(&path).map_err(|e| format!("Failed to read pinned file: {e}"))
        }
    }
}

pub fn decode_text(paths: &ClipPaths, item: &ClipItem) -> Result<String, String> {
    let bytes = decode_bytes(paths, item)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn copy_bytes_with_mime(bytes: &[u8], mime: &str) -> Result<(), String> {
    let mut child = Command::new("wl-copy")
        .args(["--type", mime])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("wl-copy failed: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(bytes)
            .map_err(|e| format!("Failed to write to wl-copy: {e}"))?;
    }
    let status = child
        .wait()
        .map_err(|e| format!("wl-copy wait failed: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("wl-copy exited with error".to_string())
    }
}

fn secure_temp_path(prefix: &str, ext: &str) -> PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    base.join(format!("{prefix}_{}_{nanos}.{ext}", std::process::id()))
}

fn write_private_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(bytes)?;
    f.flush()
}

pub fn detect_image_mime_and_ext(bytes: &[u8]) -> (&'static str, &'static str) {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        ("image/png", "png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        ("image/jpeg", "jpg")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        ("image/webp", "webp")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        ("image/gif", "gif")
    } else {
        ("image/png", "png")
    }
}

pub fn copy_items(paths: &ClipPaths, items: &[ClipItem]) -> Result<(), String> {
    let Some(first) = items.first() else {
        return Err("Nothing selected".to_string());
    };
    match first.kind {
        ClipKind::Text => {
            let mut combined = Vec::new();
            for (idx, item) in items.iter().enumerate() {
                let b = decode_bytes(paths, item)?;
                if idx > 0 && !combined.ends_with(b"\n") {
                    combined.push(b'\n');
                }
                combined.extend_from_slice(&b);
            }
            copy_bytes_with_mime(&combined, "text/plain")
        }
        ClipKind::Image => {
            let bytes = decode_bytes(paths, first)?;
            let (mime, _) = detect_image_mime_and_ext(&bytes);
            copy_bytes_with_mime(&bytes, mime)
        }
    }
}

fn sha1_12(bytes: &[u8]) -> Result<String, String> {
    let mut child = Command::new("sha1sum")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("sha1sum failed: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(bytes)
            .map_err(|e| format!("sha1sum write failed: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("sha1sum wait failed: {e}"))?;
    if !out.status.success() {
        return Err("sha1sum failed".to_string());
    }
    let s = String::from_utf8_lossy(&out.stdout);
    let hex = s.split_whitespace().next().unwrap_or("");
    if hex.len() < 12 {
        return Err("Invalid sha1sum output".to_string());
    }
    Ok(hex[..12].to_string())
}

pub fn pin_items(paths: &ClipPaths, items: &[ClipItem]) -> Result<(usize, usize), String> {
    let mut saved = 0usize;
    let mut dupes = 0usize;
    for item in items {
        if item.source != ClipSource::History {
            continue;
        }
        let bytes = decode_bytes(paths, item)?;
        if bytes.is_empty() {
            continue;
        }
        let dir = paths.pin_dir_for(item.kind);
        fs::create_dir_all(dir).map_err(|e| format!("Failed to create pin dir: {e}"))?;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        let hash = sha1_12(&bytes)?;
        let fname = match item.kind {
            ClipKind::Text => format!("txt_{hash}.txt"),
            ClipKind::Image => format!("img_{hash}.png"),
        };
        let dest = dir.join(fname);
        if dest.exists() {
            dupes += 1;
        } else {
            let tmp = dir.join(format!(".tmp.{}.{hash}", std::process::id()));
            if let Err(e) = write_private_file(&tmp, &bytes) {
                let _ = fs::remove_file(&tmp);
                return Err(format!("Failed to write pin file: {e}"));
            }
            if let Err(e) = fs::rename(&tmp, &dest) {
                let _ = fs::remove_file(&tmp);
                return Err(format!("Failed to finalize pin file: {e}"));
            }
            saved += 1;
        }
    }
    Ok((saved, dupes))
}

pub fn delete_items(paths: &ClipPaths, items: &[ClipItem]) -> Result<usize, String> {
    let Some(first) = items.first() else {
        return Ok(0);
    };
    match first.source {
        ClipSource::History => {
            let db = paths.db_for(first.kind);
            let mut child = Command::new("cliphist")
                .args(["-db-path"])
                .arg(db)
                .arg("delete")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("cliphist delete failed: {e}"))?;
            if let Some(mut stdin) = child.stdin.take() {
                for item in items {
                    let _ = writeln!(stdin, "{}\t", item.id);
                }
            }
            let status = child
                .wait()
                .map_err(|e| format!("cliphist delete wait failed: {e}"))?;
            if status.success() {
                Ok(items.len())
            } else {
                Err("Failed to delete history item(s)".to_string())
            }
        }
        ClipSource::Pinned => {
            let dir = paths.pin_dir_for(first.kind);
            let mut count = 0usize;
            for item in items {
                let target = dir.join(&item.id);
                if !target.exists() {
                    continue;
                }
                let trashed = Command::new("gio")
                    .arg("trash")
                    .arg(&target)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
                if trashed || fs::remove_file(&target).is_ok() {
                    count += 1;
                }
            }
            Ok(count)
        }
    }
}

pub fn wipe_history(paths: &ClipPaths, kind: ClipKind) -> Result<(), String> {
    let status = Command::new("cliphist")
        .args(["-db-path"])
        .arg(paths.db_for(kind))
        .arg("wipe")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("cliphist wipe failed: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("Failed to wipe history".to_string())
    }
}

fn format_timestamps_batch(times: &[SystemTime]) -> Vec<String> {
    if times.is_empty() {
        return Vec::new();
    }
    let mut input = String::new();
    for t in times {
        let secs = t
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        input.push('@');
        input.push_str(&secs.to_string());
        input.push('\n');
    }
    let Ok(mut child) = Command::new("date")
        .args(["-f", "-", "+%d %b %H:%M"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return vec![String::new(); times.len()];
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input.as_bytes());
    }
    let Ok(out) = child.wait_with_output() else {
        return vec![String::new(); times.len()];
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines: Vec<String> = text.lines().map(|l| l.trim().to_string()).collect();
    lines.resize(times.len(), String::new());
    lines
}

fn timestamp_now() -> String {
    Command::new("date")
        .arg("+%Y%m%d_%H%M%S")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs().to_string())
                .unwrap_or_else(|_| "0".to_string())
        })
}

pub fn save_notes(paths: &ClipPaths, items: &[ClipItem], combined: bool) -> Result<String, String> {
    if items.is_empty() {
        return Err("Nothing selected".to_string());
    }
    fs::create_dir_all(&paths.notes_dir)
        .map_err(|e| format!("Failed to create ~/Notes: {e}"))?;
    let ts = timestamp_now();

    if items.len() == 1 {
        let text = decode_text(paths, &items[0])?;
        let slug = make_note_slug(&text);
        let fname = if slug.is_empty() {
            format!("Note_{ts}.txt")
        } else {
            format!("Note_{ts}_{slug}.txt")
        };
        let dest = paths.notes_dir.join(&fname);
        fs::write(&dest, format!("{text}\n"))
            .map_err(|e| format!("Failed to save note: {e}"))?;
        return Ok(format!("Saved ~/Notes/{fname}"));
    }

    if combined {
        let fname = format!("Notes_Combined_{ts}.txt");
        let mut merged = String::new();
        for (i, item) in items.iter().enumerate() {
            let text = decode_text(paths, item)?;
            if i > 0 {
                merged.push_str("\n\n---\n\n");
            }
            merged.push_str(&text);
        }
        merged.push('\n');
        let dest = paths.notes_dir.join(&fname);
        fs::write(&dest, merged).map_err(|e| format!("Failed to save notes: {e}"))?;
        Ok(format!("Merged {} notes → ~/Notes/{fname}", items.len()))
    } else {
        let mut saved = 0usize;
        for (i, item) in items.iter().enumerate() {
            let text = decode_text(paths, item)?;
            if text.is_empty() {
                continue;
            }
            let slug = make_note_slug(&text);
            let idx = i + 1;
            let fname = if slug.is_empty() {
                format!("Note_{ts}_{idx}.txt")
            } else {
                format!("Note_{ts}_{idx}_{slug}.txt")
            };
            fs::write(paths.notes_dir.join(&fname), format!("{text}\n"))
                .map_err(|e| format!("Failed to save note: {e}"))?;
            saved += 1;
        }
        Ok(format!("Saved {saved} notes to ~/Notes"))
    }
}

pub fn save_image_to_screenshots(paths: &ClipPaths, item: &ClipItem) -> Result<String, String> {
    let bytes = decode_bytes(paths, item)?;
    let (_, ext) = detect_image_mime_and_ext(&bytes);
    fs::create_dir_all(&paths.screenshots_dir)
        .map_err(|e| format!("Failed to create Screenshots dir: {e}"))?;
    let fname = format!("Screenshot_{}.{ext}", timestamp_now());
    let dest = paths.screenshots_dir.join(&fname);
    fs::write(&dest, &bytes).map_err(|e| format!("Failed to save image: {e}"))?;
    Ok(format!("Saved Screenshots/{fname}"))
}

pub fn run_ocr_tesseract(paths: &ClipPaths, item: &ClipItem) -> Result<String, String> {
    let bytes = decode_bytes(paths, item)?;
    let mut child = Command::new("tesseract")
        .args(["-", "stdout", "-l", "eng"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("tesseract failed: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(&bytes)
            .map_err(|e| format!("tesseract write failed: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("tesseract wait failed: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        return Err("No text detected in image".to_string());
    }
    copy_bytes_with_mime(format!("{text}\n").as_bytes(), "text/plain")?;
    Ok(format!("OCR copied ({} chars)", text.len()))
}

pub fn save_edited_text(paths: &ClipPaths, item: &ClipItem, new_text: &str) -> Result<String, String> {
    let bytes = new_text.as_bytes();
    if bytes.is_empty() {
        return Err("Nothing to save (empty text)".to_string());
    }
    match item.source {
        ClipSource::Pinned => {
            let dir = paths.pin_dir_for(ClipKind::Text);
            fs::create_dir_all(dir).map_err(|e| format!("Failed to access pin dir: {e}"))?;
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
            let dest = dir.join(&item.id);
            let tmp = dir.join(format!(".tmp.edit.{}.txt", std::process::id()));
            if let Err(e) = write_private_file(&tmp, bytes) {
                let _ = fs::remove_file(&tmp);
                return Err(format!("Failed to save pinned note: {e}"));
            }
            if let Err(e) = fs::rename(&tmp, &dest) {
                let _ = fs::remove_file(&tmp);
                return Err(format!("Failed to finalize pinned note: {e}"));
            }
            copy_bytes_with_mime(bytes, "text/plain")?;
            Ok("Pinned note saved & copied".to_string())
        }
        ClipSource::History => {
            copy_bytes_with_mime(bytes, "text/plain")?;
            Ok("Edited text copied".to_string())
        }
    }
}

pub fn edit_text_in_l3afpad(paths: &ClipPaths, item: &ClipItem) -> Result<String, String> {
    let (target_path, is_temp) = match item.source {
        ClipSource::Pinned => (paths.pin_dir_for(ClipKind::Text).join(&item.id), false),
        ClipSource::History => {
            let bytes = decode_bytes(paths, item)?;
            let tmp = secure_temp_path("dynamusic_clip_edit", "txt");
            write_private_file(&tmp, &bytes).map_err(|e| format!("Temp write failed: {e}"))?;
            (tmp, true)
        }
    };
    let before = fs::read(&target_path).unwrap_or_default();
    let mut cmd = Command::new("l3afpad");
    if let Some(home) = std::env::var_os("HOME") {
        let shim = PathBuf::from(home).join(".local/lib/l3afpad_esc.so");
        if shim.exists() {
            cmd.env("LD_PRELOAD", shim);
        }
    }
    let _ = cmd
        .arg(&target_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let after = fs::read(&target_path).unwrap_or_default();
    if is_temp {
        let _ = fs::remove_file(&target_path);
    }
    if before != after && !after.is_empty() {
        copy_bytes_with_mime(&after, "text/plain")?;
        Ok(if is_temp {
            "Edited text copied"
        } else {
            "Pinned note updated"
        }
        .to_string())
    } else {
        Ok("No changes made".to_string())
    }
}

pub fn edit_image_in_waytator(paths: &ClipPaths, item: &ClipItem) -> Result<String, String> {
    let bytes = decode_bytes(paths, item)?;
    let tmp_out = secure_temp_path("dynamusic_waytator_out", "png");
    let mut child = Command::new("waytator")
        .env("GSK_RENDERER", "cairo")
        .args(["--save-path"])
        .arg(&tmp_out)
        .args(["--close-on-copy", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("waytator failed: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&bytes);
    }
    let _ = child.wait();

    if let Ok(edited) = fs::read(&tmp_out) {
        let _ = fs::remove_file(&tmp_out);
        if !edited.is_empty() {
            let (mime, _) = detect_image_mime_and_ext(&edited);
            if item.source == ClipSource::Pinned {
                let dir = paths.pin_dir_for(ClipKind::Image);
                let dest = dir.join(&item.id);
                let tmp_pin = dir.join(format!(".tmp.edit.{}.png", std::process::id()));
                write_private_file(&tmp_pin, &edited)
                    .map_err(|e| format!("Failed to update pinned image: {e}"))?;
                if let Err(e) = fs::rename(&tmp_pin, &dest) {
                    let _ = fs::remove_file(&tmp_pin);
                    return Err(format!("Failed to finalize pinned image: {e}"));
                }
            }
            copy_bytes_with_mime(&edited, mime)?;
            return Ok(if item.source == ClipSource::Pinned {
                "Pinned image updated"
            } else {
                "Edited image copied"
            }
            .to_string());
        }
    }
    let _ = fs::remove_file(&tmp_out);
    Ok("No edits saved".to_string())
}

pub fn view_image_in_swayimg(paths: &ClipPaths, item: &ClipItem) -> Result<(), String> {
    let (path, is_temp) = match item.source {
        ClipSource::Pinned => (paths.pin_dir_for(ClipKind::Image).join(&item.id), false),
        ClipSource::History => {
            let bytes = decode_bytes(paths, item)?;
            let (_, ext) = detect_image_mime_and_ext(&bytes);
            let tmp = secure_temp_path("dynamusic_swayimg", ext);
            write_private_file(&tmp, &bytes).map_err(|e| format!("Temp write failed: {e}"))?;
            (tmp, true)
        }
    };
    let _ = Command::new("swayimg")
        .arg("--fullscreen")
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if is_temp {
        let _ = fs::remove_file(&path);
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextClipType {
    Command,
    Link,
    File,
    Colour,
    Text,
}

/// Classifies a text clip preview for Island v2 smart-card styling.
pub fn classify_text_clip(raw: &str) -> TextClipType {
    let s = raw.trim();
    if s.is_empty() {
        return TextClipType::Text;
    }
    if parse_hex_color(s).is_some() {
        return TextClipType::Colour;
    }
    if !s.contains('\n') && !s.contains(' ') {
        let low = s.to_ascii_lowercase();
        if low.starts_with("http://") || low.starts_with("https://") || low.starts_with("www.") {
            return TextClipType::Link;
        }
    }
    if !s.contains('\n')
        && (s.starts_with("~/")
            || s.starts_with("file://")
            || (s.starts_with('/') && s.len() > 1 && !s.starts_with("//")))
    {
        return TextClipType::File;
    }
    let first = s.split_whitespace().next().unwrap_or("");
    let cmd_prefixes = [
        "sudo", "git", "cargo", "pacman", "yay", "paru", "systemctl", "swaymsg", "sway",
        "ls", "cd", "cp", "mv", "rm", "mkdir", "chmod", "chown", "cat", "grep", "rg", "fd",
        "curl", "wget", "ssh", "scp", "rsync", "tar", "docker", "podman", "npm", "pnpm",
        "node", "python", "python3", "pip", "echo", "export", "find", "magick", "ffmpeg",
        "journalctl", "pkill", "kill", "wtype", "grim", "slurp", "iwctl", "bluetoothctl",
        "pactl", "wpctl",
    ];
    if !s.contains('\n') && (s.starts_with("$ ") || cmd_prefixes.contains(&first)) {
        return TextClipType::Command;
    }
    TextClipType::Text
}

pub fn parse_hex_color(s: &str) -> Option<(f64, f64, f64)> {
    let h = s.trim().strip_prefix('#')?;
    if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match h.len() {
        3 => {
            let r = u8::from_str_radix(&h[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&h[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&h[2..3], 16).ok()? * 17;
            Some((r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0))
        }
        6 | 8 => {
            let r = u8::from_str_radix(&h[0..2], 16).ok()?;
            let g = u8::from_str_radix(&h[2..4], 16).ok()?;
            let b = u8::from_str_radix(&h[4..6], 16).ok()?;
            Some((r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0))
        }
        _ => None,
    }
}

pub fn split_link(url: &str) -> (String, String) {
    let trimmed = url.trim();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    if let Some((host, rest)) = without_scheme.split_once('/') {
        (host.to_string(), format!("/{rest}"))
    } else {
        (without_scheme.to_string(), String::new())
    }
}

pub fn split_file_path(path: &str) -> (String, String) {
    let p = path.trim().strip_prefix("file://").unwrap_or(path.trim());
    let home = std::env::var("HOME").unwrap_or_default();
    let display = if !home.is_empty() && p.starts_with(&home) {
        format!("~{}", &p[home.len()..])
    } else {
        p.to_string()
    };
    if let Some((dir, name)) = display.rsplit_once('/') {
        if !name.is_empty() {
            return (
                name.to_string(),
                if dir.is_empty() {
                    "/".to_string()
                } else {
                    dir.to_string()
                },
            );
        }
    }
    (display, String::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_cliphist_text_list() {
        let raw = "42\thello world\n41\tline with\ttab\nbadline\n";
        let items = parse_cliphist_text_list(raw);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "42");
        assert_eq!(items[0].title, "hello world");
        assert_eq!(items[1].id, "41");
        assert_eq!(items[1].title, "line with\ttab");
    }

    #[test]
    fn test_parse_cliphist_image_list() {
        let raw = "99\t[[ binary data 120 KiB png 1366x768 ]]\n98\tsome text\n";
        let items = parse_cliphist_image_list(raw);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "99");
        assert_eq!(items[0].title, "PNG  1366×768");
        assert_eq!(items[0].meta, "120 KiB");
    }

    #[test]
    fn test_first_non_empty_line_and_slug() {
        assert_eq!(first_non_empty_line("\n  \n  Hello World  \nSecond"), "Hello World");
        assert_eq!(first_non_empty_line("   \n\t\n"), "[Empty Note]");
        assert_eq!(make_note_slug("Hello, World! #1"), "Hello_World_1");
        assert_eq!(make_note_slug("!!!"), "");
    }

    #[test]
    fn test_format_bytes_short() {
        assert_eq!(format_bytes_short(4096), "4 KiB");
        assert_eq!(format_bytes_short(2 * 1024 * 1024), "2.0 MiB");
    }

    #[test]
    fn test_detect_image_mime_and_ext() {
        assert_eq!(
            detect_image_mime_and_ext(b"\x89PNG\r\n\x1a\nrest"),
            ("image/png", "png")
        );
        assert_eq!(
            detect_image_mime_and_ext(&[0xFF, 0xD8, 0xFF, 0xE0]),
            ("image/jpeg", "jpg")
        );
        assert_eq!(
            detect_image_mime_and_ext(b"RIFF\x00\x00\x00\x00WEBP"),
            ("image/webp", "webp")
        );
        assert_eq!(
            detect_image_mime_and_ext(b"GIF89arest"),
            ("image/gif", "gif")
        );
        assert_eq!(detect_image_mime_and_ext(b"unknown"), ("image/png", "png"));
    }

    #[test]
    fn test_classify_text_clip() {
        assert_eq!(classify_text_clip("sudo swaymsg reload"), TextClipType::Command);
        assert_eq!(classify_text_clip("$ cargo test"), TextClipType::Command);
        assert_eq!(classify_text_clip("https://github.com/pythops/impala"), TextClipType::Link);
        assert_eq!(classify_text_clip("~/Videos/Recording.mp4"), TextClipType::File);
        assert_eq!(classify_text_clip("#5EDBB8"), TextClipType::Colour);
        assert_eq!(classify_text_clip("#abc"), TextClipType::Colour);
        assert_eq!(classify_text_clip("Meeting moved to Monday."), TextClipType::Text);
        assert_eq!(
            split_link("https://github.com/pythops/impala"),
            ("github.com".into(), "/pythops/impala".into())
        );
        assert_eq!(
            split_file_path("~/Videos/Recording.mp4"),
            ("Recording.mp4".into(), "~/Videos".into())
        );
    }
}
