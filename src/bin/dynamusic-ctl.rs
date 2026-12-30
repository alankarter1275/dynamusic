//! Lightweight zero-GTK IPC client for `dynamusic`.
//!
//! Links only `std` / `libc` (~1-2ms end-to-end instead of ~59ms loading GTK4,
//! ICU, Cairo, and 114 shared libraries on every Sway keybind or OSD step).

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

const IO_TIMEOUT: Duration = Duration::from_secs(2);
const POLKIT_TIMEOUT: Duration = Duration::from_secs(125);
const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;
const USAGE: &str = "Usage: dynamusic-ctl [toggle [room] | open <room> | close | visibility-toggle | play-pause | next | prev | reload-css | status --json | drop <path>... | drop-clear | record-toggle full|region [--audio] | record-status | dnd toggle|on|off | coffee toggle|on|off | osd volume|brightness <0-100> [muted] | notify <summary> [body] [--critical] | polkit-prompt <message> [action_id] [--error <msg>]]";

fn socket_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("dynamusic.sock");
    }
    let uid = std::fs::metadata("/proc/self")
        .map(|m| m.uid())
        .unwrap_or(0);
    PathBuf::from(format!("/tmp/dynamusic-{uid}.sock"))
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_opt_str(s: Option<&str>) -> String {
    match s {
        Some(v) => json_str(v),
        None => "null".to_string(),
    }
}

fn usage_err(reason: &str) -> String {
    format!("{reason}\n{USAGE}")
}

fn build_json(args: &[String]) -> Result<(String, bool, bool), String> {
    let cwd = std::env::current_dir().ok();
    let strs: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut is_status = false;
    let mut is_polkit = false;

    let json = match strs.as_slice() {
        ["toggle"] => r#"{"cmd":"toggle","room":null}"#.to_string(),
        ["toggle", room] if !room.is_empty() => {
            format!(r#"{{"cmd":"toggle","room":{}}}"#, json_str(room))
        }
        ["open", room] if !room.is_empty() => {
            format!(r#"{{"cmd":"open","room":{}}}"#, json_str(room))
        }
        ["close"] => r#"{"cmd":"close"}"#.to_string(),
        ["visibility-toggle"] => r#"{"cmd":"visibility_toggle"}"#.to_string(),
        ["play-pause"] => r#"{"cmd":"play_pause"}"#.to_string(),
        ["next"] => r#"{"cmd":"next"}"#.to_string(),
        ["prev"] => r#"{"cmd":"prev"}"#.to_string(),
        ["reload-css"] => r#"{"cmd":"reload_css"}"#.to_string(),
        ["status", "--json"] => {
            is_status = true;
            r#"{"cmd":"status_json"}"#.to_string()
        }
        ["drop", rest @ ..] if !rest.is_empty() && rest.iter().all(|p| !p.is_empty()) => {
            let paths: Vec<String> = rest
                .iter()
                .map(|raw| {
                    let p = Path::new(raw);
                    let full = if p.is_absolute() {
                        raw.to_string()
                    } else if let Some(base) = cwd.as_deref() {
                        base.join(p).to_string_lossy().into_owned()
                    } else {
                        raw.to_string()
                    };
                    json_str(&full)
                })
                .collect();
            format!(r#"{{"cmd":"drop","paths":[{}]}}"#, paths.join(","))
        }
        ["drop-clear"] => r#"{"cmd":"drop_clear"}"#.to_string(),
        ["record-toggle", mode] => {
            let m = match *mode {
                "full" | "region" => *mode,
                _ => return Err(usage_err("Expected 'record-toggle full|region [--audio]'")),
            };
            format!(r#"{{"cmd":"record_toggle","mode":"{m}","audio":false}}"#)
        }
        ["record-toggle", mode, "--audio"] => {
            let m = match *mode {
                "full" | "region" => *mode,
                _ => return Err(usage_err("Expected 'record-toggle full|region [--audio]'")),
            };
            format!(r#"{{"cmd":"record_toggle","mode":"{m}","audio":true}}"#)
        }
        ["record-status"] => r#"{"cmd":"record_status"}"#.to_string(),
        ["dnd", act @ ("toggle" | "on" | "off")] => {
            format!(r#"{{"cmd":"dnd","action":"{act}"}}"#)
        }
        ["coffee", act @ ("toggle" | "on" | "off")] => {
            format!(r#"{{"cmd":"coffee","action":"{act}"}}"#)
        }
        ["osd", kind, pct_raw, rest @ ..] => {
            let k = match *kind {
                "volume" | "vol" => "volume",
                "brightness" | "bright" => "brightness",
                _ => return Err(usage_err("Expected 'osd volume|brightness <0-100> [muted]'")),
            };
            let pct = pct_raw
                .parse::<u8>()
                .map_err(|_| usage_err("OSD percentage must be 0..100"))?
                .min(100);
            let muted = match rest {
                [] => false,
                ["muted" | "--muted"] => true,
                _ => return Err(usage_err("Expected 'osd volume|brightness <0-100> [muted]'")),
            };
            format!(r#"{{"cmd":"osd","kind":"{k}","pct":{pct},"muted":{muted}}}"#)
        }
        ["osd-step", step] => {
            let act = match *step {
                "vol-up" => "vol_up",
                "vol-down" => "vol_down",
                "vol-mute" => "vol_mute",
                "mic-mute" => "mic_mute",
                "bri-up" => "bri_up",
                "bri-down" => "bri_down",
                _ => {
                    return Err(usage_err(
                        "Expected 'osd-step vol-up|vol-down|vol-mute|mic-mute|bri-up|bri-down'",
                    ));
                }
            };
            format!(r#"{{"cmd":"osd_step","action":"{act}"}}"#)
        }
        ["notify", rest @ ..] => {
            let mut critical = false;
            let mut pos = Vec::new();
            for &a in rest {
                if a == "--critical" || a == "-c" {
                    critical = true;
                } else {
                    pos.push(a);
                }
            }
            if pos.is_empty() {
                return Err(usage_err("Expected 'notify <summary> [body] [--critical]'"));
            }
            let body = pos.get(1).copied().unwrap_or("");
            format!(
                r#"{{"cmd":"notify","summary":{},"body":{},"critical":{critical}}}"#,
                json_str(pos[0]),
                json_str(body)
            )
        }
        ["polkit-prompt", rest @ ..] => {
            is_polkit = true;
            let mut error: Option<&str> = None;
            let mut pos = Vec::new();
            let mut it = rest.iter();
            while let Some(&a) = it.next() {
                if a == "--error" {
                    error = it.next().copied();
                } else {
                    pos.push(a);
                }
            }
            let message = pos
                .first()
                .copied()
                .unwrap_or("Authentication is needed to continue");
            let action_id = pos.get(1).copied();
            format!(
                r#"{{"cmd":"polkit_prompt","message":{},"action_id":{},"error":{}}}"#,
                json_str(message),
                json_opt_str(action_id),
                json_opt_str(error)
            )
        }
        _ => return Err(usage_err("Invalid arguments")),
    };

    Ok((json, is_status, is_polkit))
}

/// Extract the unescaped string value for `"message":"..."` from `IpcResponse`.
fn extract_json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":");
    let start = json.find(&needle)? + needle.len();
    let rest = json[start..].trim_start();
    if !rest.starts_with('"') {
        return None;
    }
    let mut chars = rest[1..].chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'b' => out.push('\u{08}'),
                'f' => out.push('\u{0c}'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    let code = u32::from_str_radix(&hex, 16).ok()?;
                    out.push(char::from_u32(code)?);
                }
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

/// Extract the raw JSON value slice for `"data":...` (handles nested objects/strings).
fn extract_json_raw_value<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\":");
    let start = json.find(&needle)? + needle.len();
    let rest = json[start..].trim_start();
    if rest.starts_with("null") {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&rest[..=i]);
                }
                if depth < 0 {
                    return Some(rest[..i].trim());
                }
            }
            b',' if depth == 0 => return Some(rest[..i].trim()),
            _ => {}
        }
    }
    Some(rest.trim())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help") {
        println!("{USAGE}");
        std::process::exit(if args.is_empty() { 1 } else { 0 });
    }

    let (payload, is_status, is_polkit) = match build_json(&args) {
        Ok(v) => v,
        Err(msg) => {
            eprintln!("{msg}");
            std::process::exit(2);
        }
    };

    let path = socket_path();
    let mut stream = match UnixStream::connect(&path) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("dynamusic is not running ({}: {err})", path.display());
            std::process::exit(1);
        }
    };
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_read_timeout(Some(if is_polkit { POLKIT_TIMEOUT } else { IO_TIMEOUT }));

    if let Err(err) = stream
        .write_all(payload.as_bytes())
        .and_then(|_| stream.write_all(b"\n"))
        .and_then(|_| stream.flush())
    {
        eprintln!("failed to send IPC command: {err}");
        std::process::exit(1);
    }

    let mut line = String::new();
    let mut reader = BufReader::new(stream).take(MAX_RESPONSE_BYTES + 1);
    if let Err(err) = reader.read_line(&mut line) {
        eprintln!("failed to read IPC response: {err}");
        std::process::exit(1);
    }
    let resp = line.trim();
    let ok = resp.contains("\"ok\":true") || resp.contains("\"ok\": true");

    if is_status && ok {
        if let Some(data) = extract_json_raw_value(resp, "data") {
            println!("{data}");
        } else {
            println!("{{}}");
        }
    } else if let Some(msg) = extract_json_string(resp, "message") {
        if ok {
            println!("{msg}");
        } else {
            eprintln!("{msg}");
        }
    }
    std::process::exit(if ok { 0 } else { 1 });
}
