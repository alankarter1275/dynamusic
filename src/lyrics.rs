//! Lightweight lyrics engine for Island v2 (pure Rust, zero extra crates).
//!
//! Lookup priority:
//! 1. Embedded ID3v2 `SYLT` (synced) or `USLT` (plain or embedded LRC) inside MP3 files
//! 2. Sidecar `.lrc` file next to the audio file
//! 3. Cached `lrclib.net` lookup under `~/.cache/dynamusic/lyrics/` (fetched via `curl`)

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, PartialEq)]
pub struct LyricLine {
    /// Timestamp in seconds (`None` for plain unsynced lyrics).
    pub time_secs: Option<f64>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LyricsData {
    pub lines: Vec<LyricLine>,
    pub synced: bool,
    pub source: &'static str,
}

/// Finds the active lyric line index for `elapsed_secs`.
pub fn active_line_index(lines: &[LyricLine], elapsed_secs: f64) -> Option<usize> {
    if lines.is_empty() {
        return None;
    }
    let mut best: Option<usize> = None;
    for (i, line) in lines.iter().enumerate() {
        if let Some(t) = line.time_secs {
            if t <= elapsed_secs + 0.15 {
                best = Some(i);
            } else {
                break;
            }
        }
    }
    best
}

/// Parses LRC-formatted text (`[mm:ss.xx] line`) or plain text lines.
pub fn parse_lyrics_text(raw: &str, source: &'static str) -> Option<LyricsData> {
    let mut synced_lines: Vec<LyricLine> = Vec::new();
    let mut plain_lines: Vec<LyricLine> = Vec::new();

    for raw_line in raw.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Skip metadata tags like [ti:...], [ar:...], [al:...], [by:...]
        if let Some(parsed) = parse_lrc_line(trimmed) {
            for (t, text) in parsed {
                let clean = text.trim();
                if !clean.is_empty() {
                    synced_lines.push(LyricLine {
                        time_secs: Some(t),
                        text: clean.to_string(),
                    });
                }
            }
        } else if !is_lrc_meta_tag(trimmed) {
            plain_lines.push(LyricLine {
                time_secs: None,
                text: trimmed.to_string(),
            });
        }
    }

    if !synced_lines.is_empty() {
        synced_lines.sort_by(|a, b| {
            a.time_secs
                .unwrap_or(0.0)
                .partial_cmp(&b.time_secs.unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        return Some(LyricsData {
            lines: synced_lines,
            synced: true,
            source,
        });
    }
    if !plain_lines.is_empty() {
        return Some(LyricsData {
            lines: plain_lines,
            synced: false,
            source,
        });
    }
    None
}

fn is_lrc_meta_tag(line: &str) -> bool {
    if !line.starts_with('[') || !line.ends_with(']') {
        return false;
    }
    let inner = &line[1..line.len() - 1];
    matches!(
        inner.split_once(':').map(|(k, _)| k),
        Some("ti" | "ar" | "al" | "au" | "length" | "by" | "offset" | "re" | "ve")
    )
}

fn parse_lrc_line(line: &str) -> Option<Vec<(f64, String)>> {
    let mut rest = line;
    let mut stamps: Vec<f64> = Vec::new();
    while rest.starts_with('[') {
        let close = rest.find(']')?;
        let tag = &rest[1..close];
        let Some(secs) = parse_timestamp_secs(tag) else {
            break;
        };
        stamps.push(secs);
        rest = &rest[close + 1..];
    }
    if stamps.is_empty() {
        return None;
    }
    let text = rest.to_string();
    Some(stamps.into_iter().map(|t| (t, text.clone())).collect())
}

fn parse_timestamp_secs(tag: &str) -> Option<f64> {
    let (mm_s, sec_s) = tag.split_once(':')?;
    let mm: u64 = mm_s.parse().ok()?;
    let sec: f64 = sec_s.parse().ok()?;
    if sec < 0.0 || !sec.is_finite() {
        return None;
    }
    Some(mm as f64 * 60.0 + sec)
}

/// Loads lyrics using priority: embedded ID3v2 -> sidecar `.lrc` -> cached `lrclib.net`.
pub fn load_lyrics(
    audio_path: Option<&Path>,
    artist: &str,
    title: &str,
    duration_secs: f64,
) -> Option<LyricsData> {
    // 1. Embedded ID3v2 USLT / SYLT directly inside MP3
    if let Some(p) = audio_path {
        if let Some(data) = read_id3_lyrics(p) {
            return Some(data);
        }
        // 2. Sidecar .lrc next to audio file
        let lrc_path = p.with_extension("lrc");
        if let Ok(raw) = fs::read_to_string(&lrc_path) {
            if let Some(data) = parse_lyrics_text(&raw, "local") {
                return Some(data);
            }
        }
    }

    // 3. Cache / lrclib.net fallback
    let clean_title = title.trim();
    if clean_title.is_empty() {
        return None;
    }
    let cache_path = lyrics_cache_path(artist, clean_title);
    if let Some(ref cp) = cache_path {
        if let Ok(raw) = fs::read_to_string(cp) {
            if raw.trim().is_empty() {
                return None; // cached miss
            }
            if let Some(data) = parse_lyrics_text(&raw, "lrclib") {
                return Some(data);
            }
        }
    }

    let fetched = fetch_lrclib(artist, clean_title, duration_secs);
    if let Some(ref cp) = cache_path {
        if let Some(parent) = cp.parent() {
            let _ = fs::create_dir_all(parent);
        }
        match &fetched {
            Some(text) => {
                let _ = fs::write(cp, text);
            }
            None => {
                let _ = fs::write(cp, "");
            }
        }
    }
    fetched.and_then(|t| parse_lyrics_text(&t, "lrclib"))
}

fn lyrics_cache_path(artist: &str, title: &str) -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let key = format!("{artist} - {title}");
    let mut hash: u64 = 14695981039346656037;
    for b in key.to_ascii_lowercase().bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(1099511628211);
    }
    Some(PathBuf::from(home).join(format!(".cache/dynamusic/lyrics/{hash:016x}.lrc")))
}

fn fetch_lrclib(artist: &str, title: &str, duration_secs: f64) -> Option<String> {
    let enc_artist = url_encode(artist.trim());
    let enc_title = url_encode(title.trim());
    let dur = duration_secs.round().max(0.0) as u64;
    let url = if dur > 0 {
        format!(
            "https://lrclib.net/api/get?artist_name={enc_artist}&track_name={enc_title}&duration={dur}"
        )
    } else {
        format!("https://lrclib.net/api/get?artist_name={enc_artist}&track_name={enc_title}")
    };
    let output = Command::new("curl")
        .args(["-fsSL", "--max-time", "6", &url])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let val: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    if let Some(synced) = val.get("syncedLyrics").and_then(|v| v.as_str()) {
        if !synced.trim().is_empty() {
            return Some(synced.to_string());
        }
    }
    if let Some(plain) = val.get("plainLyrics").and_then(|v| v.as_str()) {
        if !plain.trim().is_empty() {
            return Some(plain.to_string());
        }
    }
    None
}

fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push('+');
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

/// Pure-Rust ID3v2.3 / v2.4 reader for `SYLT` (preferred) and `USLT` frames.
pub fn read_id3_lyrics(path: &Path) -> Option<LyricsData> {
    let bytes = fs::read(path).ok()?;
    parse_id3_lyrics_bytes(&bytes)
}

pub fn parse_id3_lyrics_bytes(bytes: &[u8]) -> Option<LyricsData> {
    if bytes.len() < 10 || &bytes[0..3] != b"ID3" {
        return None;
    }
    let version = bytes[3];
    if version != 3 && version != 4 {
        return None;
    }
    let tag_size = syncsafe_u32(&bytes[6..10]) as usize;
    let end = (10 + tag_size).min(bytes.len());
    let mut pos = 10usize;
    let mut uslt_fallback: Option<LyricsData> = None;

    while pos + 10 <= end {
        let frame_id = &bytes[pos..pos + 4];
        if frame_id[0] == 0 {
            break;
        }
        let frame_size = if version == 4 {
            syncsafe_u32(&bytes[pos + 4..pos + 8]) as usize
        } else {
            u32::from_be_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]])
                as usize
        };
        pos += 10;
        if frame_size == 0 || pos + frame_size > end {
            break;
        }
        let data = &bytes[pos..pos + frame_size];
        pos += frame_size;

        if frame_id == b"SYLT" {
            if let Some(lines) = parse_sylt_frame(data) {
                if !lines.is_empty() {
                    return Some(LyricsData {
                        lines,
                        synced: true,
                        source: "embedded",
                    });
                }
            }
        } else if frame_id == b"USLT" && uslt_fallback.is_none() {
            if let Some(text) = parse_uslt_frame(data) {
                uslt_fallback = parse_lyrics_text(&text, "embedded");
            }
        }
    }

    uslt_fallback
}

fn syncsafe_u32(b: &[u8]) -> u32 {
    ((b[0] as u32 & 0x7f) << 21)
        | ((b[1] as u32 & 0x7f) << 14)
        | ((b[2] as u32 & 0x7f) << 7)
        | (b[3] as u32 & 0x7f)
}

fn decode_id3_string(enc: u8, bytes: &[u8]) -> String {
    match enc {
        0 => bytes.iter().map(|&b| b as char).collect(), // ISO-8859-1
        1 | 2 => {
            // UTF-16 (with optional BOM for enc=1, BE for enc=2)
            let (is_le, start) = if enc == 2 {
                (false, 0)
            } else if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
                (true, 2)
            } else if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
                (false, 2)
            } else {
                (true, 0)
            };
            let mut units = Vec::with_capacity(bytes.len() / 2);
            let mut i = start;
            while i + 1 < bytes.len() {
                let u = if is_le {
                    u16::from_le_bytes([bytes[i], bytes[i + 1]])
                } else {
                    u16::from_be_bytes([bytes[i], bytes[i + 1]])
                };
                units.push(u);
                i += 2;
            }
            String::from_utf16_lossy(&units)
        }
        _ => String::from_utf8_lossy(bytes).into_owned(), // UTF-8
    }
}

fn find_id3_term(enc: u8, bytes: &[u8]) -> Option<(usize, usize)> {
    if enc == 1 || enc == 2 {
        let mut i = 0;
        while i + 1 < bytes.len() {
            if bytes[i] == 0 && bytes[i + 1] == 0 {
                return Some((i, i + 2));
            }
            i += 2;
        }
        None
    } else {
        bytes.iter().position(|&b| b == 0).map(|i| (i, i + 1))
    }
}

fn parse_uslt_frame(data: &[u8]) -> Option<String> {
    if data.len() < 4 {
        return None;
    }
    let enc = data[0];
    let rest = &data[4..]; // skip encoding (1) + language (3)
    let (_, after_desc) = find_id3_term(enc, rest)?;
    let text = decode_id3_string(enc, &rest[after_desc..]);
    let trimmed = text.trim_matches('\0').trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn parse_sylt_frame(data: &[u8]) -> Option<Vec<LyricLine>> {
    if data.len() < 6 {
        return None;
    }
    let enc = data[0];
    let ts_fmt = data[4]; // 2 = milliseconds
    let rest = &data[6..]; // skip enc(1)+lang(3)+ts_fmt(1)+content_type(1)
    let (_, mut pos) = find_id3_term(enc, rest)?;
    let mut lines = Vec::new();
    while pos < rest.len() {
        let Some((term_rel, after_rel)) = find_id3_term(enc, &rest[pos..]) else {
            break;
        };
        let txt = decode_id3_string(enc, &rest[pos..pos + term_rel]);
        pos += after_rel;
        if pos + 4 > rest.len() {
            break;
        }
        let stamp = u32::from_be_bytes([rest[pos], rest[pos + 1], rest[pos + 2], rest[pos + 3]]);
        pos += 4;
        let time_secs = if ts_fmt == 2 {
            Some(stamp as f64 / 1000.0)
        } else {
            None
        };
        let clean = txt.trim();
        if !clean.is_empty() {
            lines.push(LyricLine {
                time_secs,
                text: clean.to_string(),
            });
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_lrc_and_active_line() {
        let raw = "[ti:Test]\n[00:05.00] First line\n[00:12.50] Second line\n";
        let data = parse_lyrics_text(raw, "local").unwrap();
        assert!(data.synced);
        assert_eq!(data.lines.len(), 2);
        assert_eq!(active_line_index(&data.lines, 1.0), None);
        assert_eq!(active_line_index(&data.lines, 5.2), Some(0));
        assert_eq!(active_line_index(&data.lines, 13.0), Some(1));
    }

    #[test]
    fn test_parse_id3_uslt_frame() {
        // Minimal ID3v2.3 tag with UTF-8 USLT frame containing LRC text
        let payload = b"\x03eng\x00[00:01.00] Hello world\n[00:03.00] Second";
        let sz = (payload.len() as u32).to_be_bytes();
        let tag_len = 10 + payload.len();
        let mut buf = Vec::new();
        buf.extend_from_slice(b"ID3\x03\x00\x00");
        buf.extend_from_slice(&[
            ((tag_len >> 21) & 0x7f) as u8,
            ((tag_len >> 14) & 0x7f) as u8,
            ((tag_len >> 7) & 0x7f) as u8,
            (tag_len & 0x7f) as u8,
        ]);
        buf.extend_from_slice(b"USLT");
        buf.extend_from_slice(&sz);
        buf.extend_from_slice(b"\x00\x00");
        buf.extend_from_slice(payload);

        let parsed = parse_id3_lyrics_bytes(&buf).unwrap();
        assert!(parsed.synced);
        assert_eq!(parsed.source, "embedded");
        assert_eq!(parsed.lines.len(), 2);
        assert_eq!(parsed.lines[0].text, "Hello world");
    }
}
