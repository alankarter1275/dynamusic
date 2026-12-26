use crate::queue::TrackData;
use gtk4::gdk::Texture;
use gtk4::gdk_pixbuf::{InterpType, Pixbuf, PixbufLoader};
use gtk4::prelude::PixbufLoaderExt;
use mpd::{Client, Idle};
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const DEFAULT_HOST: &str = "127.0.0.1";
const DEFAULT_PORT: u16 = 6600;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const VOLUME_ERROR_TOAST_COOLDOWN: Duration = Duration::from_secs(2);
const IDLE_RECONNECT_DELAY: Duration = Duration::from_secs(2);
const ART_DEBOUNCE: Duration = Duration::from_millis(150);
const ART_SIZE: i32 = 180;
const MAX_ART_BYTES: usize = 16 * 1024 * 1024;
const COVER_CACHE_DIR_NAME: &str = "dynamusic-covers";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MpdState {
    #[default]
    Stopped,
    Playing,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

#[derive(Debug, Clone)]
pub enum BackendCommand {
    TogglePlay,
    Next,
    Prev,
    Seek(f64),
    CycleRepeat,
    ToggleShuffle,
    PlayQueue(u32),
    MoveQueue(u32, u32),
    DeleteQueue(u32),
    ClearQueue,
    SmartInsert(String, u32),
    PlayNext(String),
    ClearAndPlayAlbum {
        album: String,
        album_artist: Option<String>,
    },
    CropAndLoadMaster,
    CropAndLoadPlaylist(String),
    InsertAlbumNext {
        album: String,
        album_artist: Option<String>,
    },
    AppendAlbumEnd {
        album: String,
        album_artist: Option<String>,
    },
    SaveQueue(String),
    SetVolume(i8),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MpdEndpoint {
    pub address: String,
    pub is_unix: bool,
    pub password: Option<String>,
}

#[derive(Clone)]
pub struct MpdSnapshot {
    pub state: MpdState,
    pub volume: f64,
    pub duration: f64,
    pub elapsed: f64,
    pub random: bool,
    pub repeat_mode: RepeatMode,
    pub has_song: bool,
    pub file: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub queue_window: Vec<TrackData>,
    pub curr_idx: u32,
    pub total_queue_len: usize,
}

pub enum BackendEvent {
    Toast {
        message: String,
        is_error: bool,
    },
    ArtLoaded {
        texture: Option<Texture>,
        generation: usize,
    },
}

pub enum MpdStream {
    Tcp(TcpStream),
    Unix(UnixStream),
}

impl MpdStream {
    fn set_timeouts(&self, timeout: Option<Duration>) {
        match self {
            MpdStream::Tcp(s) => {
                let _ = s.set_read_timeout(timeout);
                let _ = s.set_write_timeout(timeout);
            }
            MpdStream::Unix(s) => {
                let _ = s.set_read_timeout(timeout);
                let _ = s.set_write_timeout(timeout);
            }
        }
    }
}

impl Read for MpdStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            MpdStream::Tcp(s) => s.read(buf),
            MpdStream::Unix(s) => s.read(buf),
        }
    }
}

impl Write for MpdStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            MpdStream::Tcp(s) => s.write(buf),
            MpdStream::Unix(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            MpdStream::Tcp(s) => s.flush(),
            MpdStream::Unix(s) => s.flush(),
        }
    }
}

pub(crate) enum CmdError {
    Io(String),
    Ack(String),
}

impl std::fmt::Display for CmdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CmdError::Io(msg) | CmdError::Ack(msg) => f.write_str(msg),
        }
    }
}

#[derive(Debug, Default)]
struct RawStatus {
    state: MpdState,
    curr_pos: Option<u32>,
    queue_len: u32,
    repeat: bool,
    single: bool,
    random: bool,
}

pub(crate) struct RawMpdConn {
    reader: BufReader<MpdStream>,
}

impl RawMpdConn {
    pub(crate) fn connect(ep: &MpdEndpoint) -> Result<Self, String> {
        let stream = open_stream(ep, Some(IO_TIMEOUT))?;
        let mut reader = BufReader::new(stream);
        let mut banner = String::new();
        reader
            .read_line(&mut banner)
            .map_err(|e| format!("failed to read MPD banner: {e}"))?;
        if !banner.starts_with("OK MPD ") {
            return Err(format!("invalid MPD banner: {}", banner.trim()));
        }

        let mut conn = Self { reader };
        if let Some(ref password) = ep.password {
            let cmd = format!("password \"{}\"", escape_mpd_arg(password));
            conn.send_cmd_lines(&cmd)
                .map_err(|e| format!("MPD authentication failed: {e}"))?;
        }
        Ok(conn)
    }

    pub(crate) fn send_cmd_lines(&mut self, cmd: &str) -> Result<Vec<String>, CmdError> {
        let payload = format!("{cmd}\n");
        self.reader
            .get_mut()
            .write_all(payload.as_bytes())
            .and_then(|()| self.reader.get_mut().flush())
            .map_err(|e| CmdError::Io(format!("MPD write failed: {e}")))?;

        let mut lines = Vec::new();
        let mut line = String::new();
        loop {
            line.clear();
            let n = self
                .reader
                .read_line(&mut line)
                .map_err(|e| CmdError::Io(format!("MPD read failed: {e}")))?;
            if n == 0 {
                return Err(CmdError::Io("MPD connection closed unexpectedly".to_string()));
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed == "OK" {
                return Ok(lines);
            }
            if trimmed.starts_with("ACK ") {
                return Err(CmdError::Ack(trimmed.to_string()));
            }
            lines.push(trimmed.to_string());
        }
    }

    fn status(&mut self) -> Result<RawStatus, CmdError> {
        let lines = self.send_cmd_lines("status")?;
        let mut st = RawStatus::default();
        for line in lines {
            if let Some(val) = line.strip_prefix("state: ") {
                st.state = match val {
                    "play" => MpdState::Playing,
                    "pause" => MpdState::Paused,
                    _ => MpdState::Stopped,
                };
            } else if let Some(val) = line.strip_prefix("song: ") {
                st.curr_pos = val.parse::<u32>().ok();
            } else if let Some(val) = line.strip_prefix("playlistlength: ") {
                st.queue_len = val.parse::<u32>().unwrap_or(0);
            } else if let Some(val) = line.strip_prefix("repeat: ") {
                st.repeat = val == "1";
            } else if let Some(val) = line.strip_prefix("single: ") {
                st.single = val == "1";
            } else if let Some(val) = line.strip_prefix("random: ") {
                st.random = val == "1";
            }
        }
        Ok(st)
    }

    fn read_binary_command(
        &mut self,
        cmd_name: &str,
        escaped_path: &str,
    ) -> Result<Option<Vec<u8>>, CmdError> {
        let mut buf = Vec::new();
        let mut offset: usize = 0;
        let mut line = String::new();

        loop {
            let cmd = format!("{cmd_name} \"{escaped_path}\" {offset}\n");
            self.reader
                .get_mut()
                .write_all(cmd.as_bytes())
                .and_then(|()| self.reader.get_mut().flush())
                .map_err(|e| CmdError::Io(format!("MPD write failed: {e}")))?;

            let mut total_size: Option<usize> = None;
            let mut chunk_len: Option<usize> = None;

            loop {
                line.clear();
                let n = self
                    .reader
                    .read_line(&mut line)
                    .map_err(|e| CmdError::Io(format!("MPD read failed: {e}")))?;
                if n == 0 {
                    return Err(CmdError::Io(
                        "unexpected EOF reading MPD binary header".to_string(),
                    ));
                }
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if trimmed == "OK" {
                    break;
                }
                if trimmed.starts_with("ACK ") {
                    return Err(CmdError::Ack(trimmed.to_string()));
                }
                if let Some(val) = trimmed.strip_prefix("size: ") {
                    total_size = val.parse::<usize>().ok();
                } else if let Some(val) = trimmed.strip_prefix("binary: ") {
                    chunk_len = val.parse::<usize>().ok();
                    break;
                }
            }

            let Some(len) = chunk_len else {
                return Ok(if buf.is_empty() { None } else { Some(buf) });
            };

            if len > 0 {
                if buf.len().saturating_add(len) > MAX_ART_BYTES {
                    return Err(CmdError::Io(format!(
                        "album art exceeded maximum size of {MAX_ART_BYTES} bytes"
                    )));
                }
                let mut chunk = vec![0u8; len];
                self.reader
                    .read_exact(&mut chunk)
                    .map_err(|e| CmdError::Io(format!("MPD binary read failed: {e}")))?;
                buf.extend_from_slice(&chunk);
            }

            // Consume the blank newline immediately following the binary payload and the final OK.
            loop {
                line.clear();
                let n = self
                    .reader
                    .read_line(&mut line)
                    .map_err(|e| CmdError::Io(format!("MPD read failed: {e}")))?;
                if n == 0 {
                    return Err(CmdError::Io(
                        "unexpected EOF reading MPD binary terminator".to_string(),
                    ));
                }
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if trimmed.is_empty() {
                    continue;
                }
                if trimmed == "OK" {
                    break;
                }
                if trimmed.starts_with("ACK ") {
                    return Err(CmdError::Ack(trimmed.to_string()));
                }
                return Err(CmdError::Io(format!(
                    "expected OK after binary chunk, got: {trimmed}"
                )));
            }

            if len == 0 {
                break;
            }

            offset = buf.len();
            match total_size {
                Some(size) if offset < size => continue,
                _ => break,
            }
        }

        Ok(if buf.is_empty() { None } else { Some(buf) })
    }
}

pub fn parse_mpd_endpoint(
    host_env: Option<&str>,
    port_env: Option<&str>,
    cfg_host: Option<&str>,
    cfg_port: Option<u16>,
) -> MpdEndpoint {
    let raw_host = host_env
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| cfg_host.map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or(DEFAULT_HOST);

    let (password, host) = match raw_host.rsplit_once('@') {
        Some((pw, h)) if !h.trim().is_empty() => {
            let password = if pw.is_empty() {
                None
            } else {
                Some(pw.to_string())
            };
            (password, h.trim())
        }
        _ => (None, raw_host),
    };

    let is_unix = host.starts_with('/');
    let address = if is_unix {
        host.to_string()
    } else {
        let port = port_env
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| s.parse::<u16>().ok())
            .or(cfg_port)
            .unwrap_or(DEFAULT_PORT);
        if host.contains(':') && !host.starts_with('[') && host.matches(':').count() > 1 {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        }
    };

    MpdEndpoint {
        address,
        is_unix,
        password,
    }
}

pub fn escape_mpd_arg(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\r' | '\n' => {}
            '\\' => out.push_str(r"\\"),
            '"' => out.push_str(r#"\""#),
            other => out.push(other),
        }
    }
    out
}

pub fn parse_addid_response(resp: &str) -> Option<u32> {
    for line in resp.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("ACK ") {
            return None;
        }
        if let Some(id_str) = trimmed.strip_prefix("Id: ") {
            return id_str.trim().parse::<u32>().ok();
        }
    }
    None
}

pub fn crop_ranges(curr_pos: u32, queue_len: u32) -> Vec<(u32, u32)> {
    if queue_len <= 1 || curr_pos >= queue_len {
        return Vec::new();
    }
    let mut ranges = Vec::with_capacity(2);
    if curr_pos + 1 < queue_len {
        ranges.push((curr_pos + 1, queue_len));
    }
    if curr_pos > 0 {
        ranges.push((0, curr_pos));
    }
    ranges
}

pub fn next_repeat_mode(repeat: bool, single: bool) -> (bool, bool) {
    match (repeat, single) {
        (false, false) => (true, false),
        (true, false) => (true, true),
        _ => (false, false),
    }
}

pub fn album_key(album: &str, album_artist: Option<&str>) -> (String, String) {
    (album.to_string(), album_artist.unwrap_or("").to_string())
}

pub fn is_current_gen(current_gen: &AtomicUsize, gen: usize) -> bool {
    current_gen.load(Ordering::SeqCst) == gen
}

fn repeat_mode_from_flags(repeat: bool, single: bool) -> RepeatMode {
    match (repeat, single) {
        (true, true) => RepeatMode::One,
        (true, false) => RepeatMode::All,
        _ => RepeatMode::Off,
    }
}

fn is_no_such_playlist_ack(ack: &str) -> bool {
    ack.contains("[50@") || ack.to_ascii_lowercase().contains("no such playlist")
}

fn format_findadd_album_cmd(album: &str, album_artist: Option<&str>) -> String {
    let escaped_album = escape_mpd_arg(album);
    match album_artist {
        Some(artist) => format!(
            "findadd Album \"{}\" AlbumArtist \"{}\"",
            escaped_album,
            escape_mpd_arg(artist)
        ),
        None => format!("findadd Album \"{escaped_album}\""),
    }
}

fn parse_playlistfind_pos(lines: &[String]) -> Option<u32> {
    lines
        .iter()
        .find_map(|line| line.strip_prefix("Pos: ").and_then(|v| v.parse::<u32>().ok()))
}

pub(crate) fn fallback_title(file: &str) -> String {
    file.split('/')
        .next_back()
        .filter(|s| !s.is_empty())
        .unwrap_or("Unknown")
        .to_string()
}

fn open_stream(ep: &MpdEndpoint, timeout: Option<Duration>) -> Result<MpdStream, String> {
    let stream = if ep.is_unix {
        let unix = UnixStream::connect(&ep.address)
            .map_err(|e| format!("failed to connect to MPD socket {}: {e}", ep.address))?;
        MpdStream::Unix(unix)
    } else {
        let tcp = TcpStream::connect(&ep.address)
            .map_err(|e| format!("failed to connect to MPD {}: {e}", ep.address))?;
        MpdStream::Tcp(tcp)
    };
    stream.set_timeouts(timeout);
    Ok(stream)
}

fn connect_mpd_with_timeout(
    ep: &MpdEndpoint,
    timeout: Option<Duration>,
) -> Result<Client<MpdStream>, String> {
    let stream = open_stream(ep, timeout)?;
    let mut client =
        Client::new(stream).map_err(|e| format!("failed to initialize MPD client: {e}"))?;
    if let Some(ref password) = ep.password {
        client
            .login(password)
            .map_err(|e| format!("MPD authentication failed: {e}"))?;
    }
    Ok(client)
}

pub fn connect_mpd(ep: &MpdEndpoint) -> Result<Client<MpdStream>, String> {
    connect_mpd_with_timeout(ep, None)
}

fn send_toast(event_tx: &async_channel::Sender<BackendEvent>, message: String, is_error: bool) {
    let _ = event_tx.send_blocking(BackendEvent::Toast { message, is_error });
}

fn command_error_message(cmd: &BackendCommand, err: &str) -> String {
    match cmd {
        BackendCommand::TogglePlay => format!("Playback command failed: {err}"),
        BackendCommand::Next => format!("Failed to skip track: {err}"),
        BackendCommand::Prev => format!("Failed to go to previous track: {err}"),
        BackendCommand::Seek(_) => format!("Failed to seek: {err}"),
        BackendCommand::CycleRepeat => format!("Failed to change repeat mode: {err}"),
        BackendCommand::ToggleShuffle => format!("Failed to toggle shuffle: {err}"),
        BackendCommand::PlayQueue(_) => format!("Failed to play queue item: {err}"),
        BackendCommand::MoveQueue(_, _) => format!("Failed to move queue item: {err}"),
        BackendCommand::DeleteQueue(_) => format!("Failed to remove queue item: {err}"),
        BackendCommand::ClearQueue => format!("Failed to clear queue: {err}"),
        BackendCommand::SmartInsert(_, _) => format!("Failed to add track: {err}"),
        BackendCommand::PlayNext(_) => format!("Failed to queue next: {err}"),
        BackendCommand::ClearAndPlayAlbum { album, .. } => {
            format!("Failed to play album '{album}': {err}")
        }
        BackendCommand::CropAndLoadMaster => format!("Failed to load master library: {err}"),
        BackendCommand::CropAndLoadPlaylist(name) => {
            format!("Failed to load playlist '{name}': {err}")
        }
        BackendCommand::InsertAlbumNext { album, .. } => {
            format!("Failed to queue album '{album}': {err}")
        }
        BackendCommand::AppendAlbumEnd { album, .. } => {
            format!("Failed to append album '{album}': {err}")
        }
        BackendCommand::SaveQueue(name) => format!("Failed to save playlist '{name}': {err}"),
        BackendCommand::SetVolume(_) => format!("Failed to set volume: {err}"),
    }
}

fn emit_cmd_error(
    event_tx: &async_channel::Sender<BackendEvent>,
    cmd: &BackendCommand,
    err: &str,
    last_vol_err_toast: &mut Option<Instant>,
) {
    if matches!(cmd, BackendCommand::SetVolume(_)) {
        if last_vol_err_toast.is_some_and(|t| t.elapsed() < VOLUME_ERROR_TOAST_COOLDOWN) {
            return;
        }
        *last_vol_err_toast = Some(Instant::now());
    }
    send_toast(event_tx, command_error_message(cmd, err), true);
}

fn run_command_on_conn(
    conn: &mut RawMpdConn,
    cmd: &BackendCommand,
    event_tx: &async_channel::Sender<BackendEvent>,
) -> Result<(), CmdError> {
    match cmd {
        BackendCommand::TogglePlay => {
            let st = conn.status()?;
            if st.state == MpdState::Playing {
                conn.send_cmd_lines("pause 1")?;
            } else {
                conn.send_cmd_lines("play")?;
            }
        }
        BackendCommand::Next => {
            conn.send_cmd_lines("next")?;
        }
        BackendCommand::Prev => {
            conn.send_cmd_lines("previous")?;
        }
        BackendCommand::Seek(time) => {
            let st = conn.status()?;
            if let Some(pos) = st.curr_pos {
                let target = if time.is_finite() {
                    time.max(0.0)
                } else {
                    0.0
                };
                conn.send_cmd_lines(&format!("seek {pos} {target:.3}"))?;
            }
        }
        BackendCommand::CycleRepeat => {
            let st = conn.status()?;
            let (new_repeat, new_single) = next_repeat_mode(st.repeat, st.single);
            conn.send_cmd_lines(&format!("repeat {}", u8::from(new_repeat)))?;
            conn.send_cmd_lines(&format!("single {}", u8::from(new_single)))?;
        }
        BackendCommand::ToggleShuffle => {
            let st = conn.status()?;
            conn.send_cmd_lines(&format!("random {}", u8::from(!st.random)))?;
        }
        BackendCommand::PlayQueue(pos) => {
            conn.send_cmd_lines(&format!("play {pos}"))?;
        }
        BackendCommand::MoveQueue(from, to) => {
            let st = conn.status()?;
            if st.queue_len == 0 {
                return Ok(());
            }
            let max_idx = st.queue_len - 1;
            let clamped_from = (*from).min(max_idx);
            let clamped_to = (*to).min(max_idx);
            if clamped_from != clamped_to {
                conn.send_cmd_lines(&format!("move {clamped_from} {clamped_to}"))?;
            }
        }
        BackendCommand::DeleteQueue(pos) => {
            conn.send_cmd_lines(&format!("delete {pos}"))?;
        }
        BackendCommand::ClearQueue => {
            conn.send_cmd_lines("clear")?;
        }
        BackendCommand::SmartInsert(uri, target_pos) => {
            let st = conn.status()?;
            let escaped = escape_mpd_arg(uri);
            let found = conn.send_cmd_lines(&format!("playlistfind file \"{escaped}\""))?;
            if let Some(existing_pos) = parse_playlistfind_pos(&found) {
                if st.curr_pos == Some(existing_pos) || st.queue_len == 0 {
                    return Ok(());
                }
                let clamped = (*target_pos).min(st.queue_len - 1);
                if existing_pos != clamped {
                    conn.send_cmd_lines(&format!("move {existing_pos} {clamped}"))?;
                }
            } else {
                let lines = conn.send_cmd_lines(&format!("addid \"{escaped}\""))?;
                let Some(song_id) = parse_addid_response(&lines.join("\n")) else {
                    return Err(CmdError::Ack(format!(
                        "addid returned no song ID for '{uri}'"
                    )));
                };
                let clamped = (*target_pos).min(st.queue_len);
                conn.send_cmd_lines(&format!("moveid {song_id} {clamped}"))?;
            }
        }
        BackendCommand::PlayNext(uri) => {
            let st = conn.status()?;
            let target = if st.state == MpdState::Stopped {
                0
            } else {
                st.curr_pos.map(|p| p + 1).unwrap_or(0)
            }
            .min(st.queue_len);

            let escaped = escape_mpd_arg(uri);
            let lines = conn.send_cmd_lines(&format!("addid \"{escaped}\""))?;
            let Some(song_id) = parse_addid_response(&lines.join("\n")) else {
                return Err(CmdError::Ack(format!(
                    "addid returned no song ID for '{uri}'"
                )));
            };
            conn.send_cmd_lines(&format!("moveid {song_id} {target}"))?;
        }
        BackendCommand::ClearAndPlayAlbum {
            album,
            album_artist,
        } => {
            conn.send_cmd_lines("clear")?;
            let cmd = format_findadd_album_cmd(album, album_artist.as_deref());
            conn.send_cmd_lines(&cmd)?;
            conn.send_cmd_lines("play")?;
        }
        BackendCommand::CropAndLoadMaster => {
            let st = conn.status()?;
            if let Some(curr_pos) = st.curr_pos {
                for (start, end) in crop_ranges(curr_pos, st.queue_len) {
                    conn.send_cmd_lines(&format!("delete {start}:{end}"))?;
                }
            }
            conn.send_cmd_lines("findadd any \"\"")?;
        }
        BackendCommand::CropAndLoadPlaylist(name) => {
            let st = conn.status()?;
            if let Some(curr_pos) = st.curr_pos {
                for (start, end) in crop_ranges(curr_pos, st.queue_len) {
                    conn.send_cmd_lines(&format!("delete {start}:{end}"))?;
                }
            }
            let escaped = escape_mpd_arg(name);
            conn.send_cmd_lines(&format!("load \"{escaped}\""))?;
        }
        BackendCommand::InsertAlbumNext {
            album,
            album_artist,
        } => {
            let st_before = conn.status()?;
            let target = if st_before.state == MpdState::Stopped {
                0
            } else {
                st_before.curr_pos.map(|p| p + 1).unwrap_or(0)
            }
            .min(st_before.queue_len);

            let cmd = format_findadd_album_cmd(album, album_artist.as_deref());
            conn.send_cmd_lines(&cmd)?;
            let st_after = conn.status()?;
            if st_after.queue_len > st_before.queue_len {
                conn.send_cmd_lines(&format!(
                    "move {}:{} {target}",
                    st_before.queue_len, st_after.queue_len
                ))?;
            }
        }
        BackendCommand::AppendAlbumEnd {
            album,
            album_artist,
        } => {
            let cmd = format_findadd_album_cmd(album, album_artist.as_deref());
            conn.send_cmd_lines(&cmd)?;
        }
        BackendCommand::SaveQueue(name) => {
            let escaped = escape_mpd_arg(name);
            match conn.send_cmd_lines(&format!("rm \"{escaped}\"")) {
                Ok(_) => {}
                Err(CmdError::Ack(ack)) if is_no_such_playlist_ack(&ack) => {}
                Err(err) => return Err(err),
            }

            conn.send_cmd_lines(&format!("save \"{escaped}\""))?;
            send_toast(event_tx, format!("Saved playlist '{name}'"), false);
        }
        BackendCommand::SetVolume(vol) => {
            let clamped = (*vol).clamp(0, 100);
            conn.send_cmd_lines(&format!("setvol {clamped}"))?;
        }
    }
    Ok(())
}

pub fn start_worker(
    ep: MpdEndpoint,
    rx: async_channel::Receiver<BackendCommand>,
    event_tx: async_channel::Sender<BackendEvent>,
) {
    let spawn_result = std::thread::Builder::new()
        .name("dynamusic-mpd-worker".to_string())
        .spawn(move || {
            let mut conn_opt = RawMpdConn::connect(&ep).ok();
            let mut last_vol_err_toast: Option<Instant> = None;

            while let Ok(cmd) = rx.recv_blocking() {
                if let Some(conn) = conn_opt.as_mut() {
                    if let Err(CmdError::Io(err)) = conn.send_cmd_lines("ping") {
                        eprintln!("dynamusic: MPD connection stale ({err}), reconnecting");
                        conn_opt = None;
                    }
                }

                if conn_opt.is_none() {
                    match RawMpdConn::connect(&ep) {
                        Ok(conn) => conn_opt = Some(conn),
                        Err(err) => {
                            eprintln!("dynamusic: MPD worker connect failed: {err}");
                            emit_cmd_error(&event_tx, &cmd, &err, &mut last_vol_err_toast);
                            continue;
                        }
                    }
                }

                let res = match conn_opt.as_mut() {
                    Some(conn) => run_command_on_conn(conn, &cmd, &event_tx),
                    None => continue,
                };

                match res {
                    Ok(()) => {
                        if matches!(cmd, BackendCommand::SetVolume(_)) {
                            last_vol_err_toast = None;
                        }
                    }
                    Err(CmdError::Ack(ack)) => {
                        eprintln!("dynamusic: MPD command error: {ack}");
                        emit_cmd_error(&event_tx, &cmd, &ack, &mut last_vol_err_toast);
                    }
                    Err(CmdError::Io(err)) => {
                        eprintln!("dynamusic: MPD worker I/O error: {err}");
                        conn_opt = None;
                        emit_cmd_error(&event_tx, &cmd, &err, &mut last_vol_err_toast);
                    }
                }
            }
        });

    if let Err(err) = spawn_result {
        eprintln!("dynamusic: failed to spawn MPD worker thread: {err}");
    }
}

pub fn start_idle_watcher(ep: MpdEndpoint, wake_tx: async_channel::Sender<()>) {
    let spawn_result = std::thread::Builder::new()
        .name("dynamusic-mpd-idle".to_string())
        .stack_size(128 * 1024)
        .spawn(move || loop {
            if wake_tx.send_blocking(()).is_err() {
                break;
            }
            match connect_mpd(&ep) {
                Ok(mut client) => loop {
                    match client.idle(&[]) {
                        Ok(guard) => match guard.get() {
                            Ok(events) => {
                                if !events.is_empty() && wake_tx.send_blocking(()).is_err() {
                                    return;
                                }
                            }
                            Err(err) => {
                                eprintln!("dynamusic: MPD idle error: {err}");
                                break;
                            }
                        },
                        Err(err) => {
                            eprintln!("dynamusic: MPD idle start error: {err}");
                            break;
                        }
                    }
                },
                Err(err) => {
                    eprintln!("dynamusic: idle watcher failed to connect to MPD: {err}");
                }
            }
            std::thread::sleep(IDLE_RECONNECT_DELAY);
        });

    if let Err(err) = spawn_result {
        eprintln!("dynamusic: failed to spawn MPD idle watcher thread: {err}");
    }
}

fn find_tag(tags: &[(String, String)], name: &str) -> Option<String> {
    tags.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.clone())
}

pub fn fetch_snapshot(
    conn: &mut Option<Client<MpdStream>>,
    ep: &MpdEndpoint,
) -> Option<MpdSnapshot> {
    if conn.is_none() {
        *conn = connect_mpd_with_timeout(ep, Some(IO_TIMEOUT)).ok();
    }

    let status = match conn.as_mut()?.status() {
        Ok(st) => st,
        Err(_) => {
            *conn = connect_mpd_with_timeout(ep, Some(IO_TIMEOUT)).ok();
            match conn.as_mut()?.status() {
                Ok(st) => st,
                Err(_) => {
                    *conn = None;
                    return None;
                }
            }
        }
    };

    let client = conn.as_mut()?;
    let state = match status.state {
        mpd::State::Play => MpdState::Playing,
        mpd::State::Pause => MpdState::Paused,
        mpd::State::Stop => MpdState::Stopped,
    };

    let mut has_song = false;
    let mut file = String::new();
    let mut title = String::new();
    let mut artist = String::new();
    let mut album = String::new();
    let mut curr_idx = status.song.map(|p| p.pos).unwrap_or(0);

    if let Ok(Some(song)) = client.currentsong() {
        has_song = true;
        file = song.file.clone();
        title = song.title.clone().unwrap_or_else(|| fallback_title(&song.file));
        artist = song
            .artist
            .clone()
            .unwrap_or_else(|| "Unknown Artist".to_string());
        album = find_tag(&song.tags, "Album").unwrap_or_default();
        curr_idx = song.place.map(|p| p.pos).unwrap_or(curr_idx);
    }

    let total_queue_len = status.queue_len as usize;
    let mut queue_window = Vec::new();
    if status.queue_len > 0 {
        let start = 0u32;
        let end = status.queue_len.min(1000);
        if start < end {
            if let Ok(songs) = client.songs(start..end) {
                for (offset, s) in songs.into_iter().enumerate() {
                    let pos = s
                        .place
                        .map(|p| p.pos)
                        .unwrap_or_else(|| start.saturating_add(offset as u32));
                    let dur_secs = s.duration.map(|d| d.as_secs()).unwrap_or(0);
                    queue_window.push(TrackData {
                        title: s.title.clone().unwrap_or_else(|| fallback_title(&s.file)),
                        artist: s
                            .artist
                            .clone()
                            .unwrap_or_else(|| "Unknown Artist".to_string()),
                        duration: format!("{}:{:02}", dur_secs / 60, dur_secs % 60),
                        file_uri: s.file,
                        is_playing: has_song && pos == curr_idx,
                        queue_pos: Some(pos),
                        track_count: None,
                        album: find_tag(&s.tags, "Album"),
                        album_artist: find_tag(&s.tags, "AlbumArtist"),
                    });
                }
            }
        }
    }

    Some(MpdSnapshot {
        state,
        volume: status.volume as f64,
        duration: status.duration.map(|d| d.as_secs_f64()).unwrap_or(0.0),
        elapsed: status.elapsed.map(|e| e.as_secs_f64()).unwrap_or(0.0),
        random: status.random,
        repeat_mode: repeat_mode_from_flags(status.repeat, status.single),
        has_song,
        file,
        title,
        artist,
        album,
        queue_window,
        curr_idx,
        total_queue_len,
    })
}

pub fn fetch_album_art_bytes(ep: &MpdEndpoint, file_path: &str) -> Option<Vec<u8>> {
    if file_path.is_empty() {
        return None;
    }
    let mut conn = RawMpdConn::connect(ep).ok()?;
    let escaped = escape_mpd_arg(file_path);

    match conn.read_binary_command("albumart", &escaped) {
        Ok(Some(bytes)) => return Some(bytes),
        Ok(None) | Err(CmdError::Ack(_)) => {}
        Err(CmdError::Io(_)) => return None,
    }

    match conn.read_binary_command("readpicture", &escaped) {
        Ok(Some(bytes)) => Some(bytes),
        Ok(None) | Err(_) => None,
    }
}

fn cover_cache_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg).join(COVER_CACHE_DIR_NAME);
    }
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    home.join(".cache").join(COVER_CACHE_DIR_NAME)
}

pub fn cleanup_album_art_cache() {
    let Ok(entries) = fs::read_dir(cover_cache_dir()) else {
        return;
    };
    let now = std::time::SystemTime::now();
    let max_age = Duration::from_secs(7 * 24 * 60 * 60);
    for entry in entries.flatten() {
        if let Ok(meta) = entry.metadata() {
            if let Ok(modified) = meta.modified() {
                if let Ok(age) = now.duration_since(modified) {
                    if age > max_age {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
        }
    }
}

fn cover_cache_path(music_dir: Option<&Path>, file_path: &str) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    file_path.hash(&mut hasher);
    if let Some(dir) = music_dir {
        if let Ok(meta) = fs::metadata(dir.join(file_path)) {
            if let Ok(modified) = meta.modified() {
                modified.hash(&mut hasher);
            }
        }
    }
    cover_cache_dir().join(format!("{}.png", hasher.finish()))
}

fn decode_and_scale_art(bytes: &[u8]) -> Option<Pixbuf> {
    decode_and_scale_art_to(bytes, ART_SIZE)
}

fn decode_and_scale_art_to(bytes: &[u8], target: i32) -> Option<Pixbuf> {
    let loader = PixbufLoader::new();
    if loader.write(bytes).is_err() {
        let _ = loader.close();
        return None;
    }
    if loader.close().is_err() {
        return None;
    }
    let pixbuf = loader.pixbuf()?;
    let w = pixbuf.width();
    let h = pixbuf.height();
    if w <= 0 || h <= 0 {
        return None;
    }
    let side = w.min(h);
    let square = if w != h {
        let x = (w - side) / 2;
        let y = (h - side) / 2;
        pixbuf.new_subpixbuf(x, y, side, side)
    } else {
        pixbuf
    };
    if side == target {
        Some(square)
    } else {
        square.scale_simple(target, target, InterpType::Bilinear)
    }
}

fn write_cover_cache(cover_path: &Path, pixbuf: &Pixbuf, gen: usize) {
    let Some(parent) = cover_path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(encoded) = pixbuf.save_to_bufferv("png", &[]) else {
        return;
    };
    let name = cover_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("cover.png");
    let tmp_path = parent.join(format!("{name}.{}.{gen}.tmp", std::process::id()));
    if fs::write(&tmp_path, encoded).is_ok() {
        if fs::rename(&tmp_path, cover_path).is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
    } else {
        let _ = fs::remove_file(&tmp_path);
    }
}

fn thumb_cache_path(file_path: &str) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    file_path.hash(&mut hasher);
    let base = std::env::var("HOME")
        .map(|h| PathBuf::from(h).join(".cache/dynamusic/thumbs"))
        .unwrap_or_else(|_| PathBuf::from("/tmp/dynamusic-thumbs"));
    base.join(format!("{:016x}.png", hasher.finish()))
}

/// Fetches and caches a tiny 40x40 PNG thumbnail for Queue rows so scrolling
/// stays instant and light even on a 676-song library on HDD.
pub fn load_or_cache_thumb_40(
    ep: &MpdEndpoint,
    music_dir: Option<&Path>,
    file_path: &str,
) -> Option<PathBuf> {
    if file_path.is_empty() {
        return None;
    }
    let cache = thumb_cache_path(file_path);
    if cache.is_file() {
        return Some(cache);
    }
    // Reuse cached 180x180 cover if available, otherwise fetch via MPD albumart/readpicture.
    let cover_cached = cover_cache_path(music_dir, file_path);
    let tiny = if cover_cached.is_file() {
        fs::read(&cover_cached)
            .ok()
            .and_then(|bytes| decode_and_scale_art_to(&bytes, 40))
    } else {
        None
    }
    .or_else(|| {
        let raw = fetch_album_art_bytes(ep, file_path)?;
        decode_and_scale_art_to(&raw, 40)
    })?;
    if let Some(parent) = cache.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if tiny.savev(&cache, "png", &[]).is_ok() {
        Some(cache)
    } else {
        None
    }
}

pub fn spawn_art_loader(
    ep: MpdEndpoint,
    music_dir: Option<PathBuf>,
    file_path: String,
    gen: usize,
    current_gen: Arc<AtomicUsize>,
    event_tx: async_channel::Sender<BackendEvent>,
) {
    if !is_current_gen(&current_gen, gen) {
        return;
    }

    let spawn_result = std::thread::Builder::new()
        .name("dynamusic-art".to_string())
        .spawn(move || {
            if !is_current_gen(&current_gen, gen) {
                return;
            }
            if file_path.is_empty() {
                let _ = event_tx.send_blocking(BackendEvent::ArtLoaded {
                    texture: None,
                    generation: gen,
                });
                return;
            }

            let cover_path = cover_cache_path(music_dir.as_deref(), &file_path);
            if cover_path.exists() {
                if let Ok(cached_bytes) = fs::read(&cover_path) {
                    if let Some(pixbuf) = decode_and_scale_art(&cached_bytes) {
                        let texture = Texture::for_pixbuf(&pixbuf);
                        if is_current_gen(&current_gen, gen) {
                            let _ = event_tx.send_blocking(BackendEvent::ArtLoaded {
                                texture: Some(texture),
                                generation: gen,
                            });
                        }
                        return;
                    }
                }
                let _ = fs::remove_file(&cover_path);
            }

            std::thread::sleep(ART_DEBOUNCE);
            if !is_current_gen(&current_gen, gen) {
                return;
            }

            let texture = fetch_album_art_bytes(&ep, &file_path).and_then(|bytes| {
                if !is_current_gen(&current_gen, gen) {
                    return None;
                }
                let pixbuf = decode_and_scale_art(&bytes)?;
                if !is_current_gen(&current_gen, gen) {
                    return None;
                }
                write_cover_cache(&cover_path, &pixbuf, gen);
                Some(Texture::for_pixbuf(&pixbuf))
            });

            if is_current_gen(&current_gen, gen) {
                let _ = event_tx.send_blocking(BackendEvent::ArtLoaded {
                    texture,
                    generation: gen,
                });
            }
        });

    if let Err(err) = spawn_result {
        eprintln!("dynamusic: failed to spawn album art thread: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    fn start_mock_mpd<F>(handler: F) -> (MpdEndpoint, std::thread::JoinHandle<()>)
    where
        F: FnOnce(TcpStream) + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.write_all(b"OK MPD 0.23.5\n").unwrap();
            stream.flush().unwrap();
            handler(stream);
        });
        let ep = MpdEndpoint {
            address: addr.to_string(),
            is_unix: false,
            password: None,
        };
        (ep, handle)
    }

    #[test]
    fn test_parse_mpd_endpoint_handles_password_unix_and_defaults() {
        let def = parse_mpd_endpoint(None, None, None, None);
        assert_eq!(def.address, "127.0.0.1:6600");
        assert!(!def.is_unix);
        assert!(def.password.is_none());

        let pw = parse_mpd_endpoint(Some("s3cr3t@10.0.0.2"), Some("6601"), None, None);
        assert_eq!(pw.address, "10.0.0.2:6601");
        assert_eq!(pw.password.as_deref(), Some("s3cr3t"));

        let unix = parse_mpd_endpoint(Some("/run/mpd/socket"), None, None, None);
        assert_eq!(unix.address, "/run/mpd/socket");
        assert!(unix.is_unix);
    }

    #[test]
    fn test_parse_mpd_endpoint_config_fallback_and_env_override() {
        let from_cfg = parse_mpd_endpoint(Some("  "), Some(""), Some("music.lan"), Some(6605));
        assert_eq!(from_cfg.address, "music.lan:6605");
        assert!(!from_cfg.is_unix);
        assert!(from_cfg.password.is_none());

        let ipv6 = parse_mpd_endpoint(Some("pw@::1"), None, Some("ignored"), Some(6605));
        assert_eq!(ipv6.address, "[::1]:6605");
        assert_eq!(ipv6.password.as_deref(), Some("pw"));
    }

    #[test]
    fn test_escape_mpd_arg_blocks_quotes_backslashes_and_newlines() {
        assert_eq!(escape_mpd_arg(r#"a"b\c"#), r#"a\"b\\c"#);
        assert_eq!(escape_mpd_arg("bad\nplay 0\r"), "badplay 0");
    }

    #[test]
    fn test_parse_addid_response_extracts_id() {
        assert_eq!(parse_addid_response("Id: 42\nOK\n"), Some(42));
        assert_eq!(parse_addid_response("ACK [50@0] {addid} Not found\n"), None);
    }

    #[test]
    fn test_crop_ranges_deletes_after_first_in_two_ops() {
        assert_eq!(crop_ranges(3, 10), vec![(4, 10), (0, 3)]);
        assert_eq!(crop_ranges(0, 10), vec![(1, 10)]);
        assert_eq!(crop_ranges(9, 10), vec![(0, 9)]);
        assert_eq!(crop_ranges(0, 1), vec![]);
    }

    #[test]
    fn test_next_repeat_mode_cycles_all_three_states() {
        assert_eq!(next_repeat_mode(false, false), (true, false)); // Off -> All
        assert_eq!(next_repeat_mode(true, false), (true, true)); // All -> One
        assert_eq!(next_repeat_mode(true, true), (false, false)); // One -> Off
    }

    #[test]
    fn test_album_key_distinguishes_same_title_different_artist() {
        let a = album_key("Greatest Hits", Some("Artist A"));
        let b = album_key("Greatest Hits", Some("Artist B"));
        assert_ne!(a, b);
    }

    #[test]
    fn test_is_current_generation_rejects_stale_art() {
        let g = Arc::new(AtomicUsize::new(5));
        assert!(!is_current_gen(&g, 4));
        assert!(is_current_gen(&g, 5));
    }

    #[test]
    fn test_fetch_album_art_bytes_falls_back_to_chunked_readpicture() {
        let payload = b"ABCDEFGH12".to_vec();
        let expected = payload.clone();
        let (ep, handle) = start_mock_mpd(move |stream| {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();

            reader.read_line(&mut line).unwrap();
            assert_eq!(line, "albumart \"dir/a\\\"b.mp3\" 0\n");
            reader
                .get_mut()
                .write_all(b"ACK [50@0] {albumart} No file exists\n")
                .unwrap();

            line.clear();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, "readpicture \"dir/a\\\"b.mp3\" 0\n");
            let mut resp1 = b"size: 10\ntype: image/png\nbinary: 6\n".to_vec();
            resp1.extend_from_slice(&payload[..6]);
            resp1.extend_from_slice(b"\nOK\n");
            reader.get_mut().write_all(&resp1).unwrap();

            line.clear();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, "readpicture \"dir/a\\\"b.mp3\" 6\n");
            let mut resp2 = b"size: 10\ntype: image/png\nbinary: 4\n".to_vec();
            resp2.extend_from_slice(&payload[6..]);
            resp2.extend_from_slice(b"\nOK\n");
            reader.get_mut().write_all(&resp2).unwrap();
        });

        let got = fetch_album_art_bytes(&ep, "dir/a\"b.mp3");
        handle.join().unwrap();
        assert_eq!(got, Some(expected));
    }

    #[test]
    fn test_worker_play_next_save_queue_smart_insert_and_album_artist() {
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_srv = Arc::clone(&seen);

        let (ep, handle) = start_mock_mpd(move |stream| {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                let cmd = line.trim_end_matches(['\r', '\n']).to_string();
                seen_srv.lock().unwrap().push(cmd.clone());

                let reply = if cmd == "status" {
                    "state: play\nsong: 2\nplaylistlength: 5\nrepeat: 0\nsingle: 0\nrandom: 0\nOK\n"
                } else if cmd.starts_with("addid ") {
                    "Id: 77\nOK\n"
                } else if cmd == "playlistfind file \"curr.mp3\"" {
                    "file: curr.mp3\nPos: 2\nOK\n"
                } else if cmd == "rm \"My \\\"Mix\\\"\"" {
                    "ACK [50@0] {rm} No such playlist\n"
                } else {
                    "OK\n"
                };
                reader.get_mut().write_all(reply.as_bytes()).unwrap();
                reader.get_mut().flush().unwrap();
            }
        });

        let (cmd_tx, cmd_rx) = async_channel::bounded(8);
        let (event_tx, event_rx) = async_channel::bounded(8);
        start_worker(ep, cmd_rx, event_tx);

        cmd_tx
            .send_blocking(BackendCommand::PlayNext("next.mp3".to_string()))
            .unwrap();
        cmd_tx
            .send_blocking(BackendCommand::SmartInsert("curr.mp3".to_string(), 0))
            .unwrap();
        cmd_tx
            .send_blocking(BackendCommand::ClearAndPlayAlbum {
                album: "Greatest Hits".to_string(),
                album_artist: Some("Artist A".to_string()),
            })
            .unwrap();
        cmd_tx
            .send_blocking(BackendCommand::SaveQueue("My \"Mix\"".to_string()))
            .unwrap();
        drop(cmd_tx);

        let ev = event_rx.recv_blocking().unwrap();
        match ev {
            BackendEvent::Toast { message, is_error } => {
                assert!(!is_error);
                assert_eq!(message, "Saved playlist 'My \"Mix\"'");
            }
            BackendEvent::ArtLoaded { .. } => panic!("unexpected ArtLoaded event"),
        }

        handle.join().unwrap();
        let cmds = seen.lock().unwrap().clone();
        assert!(cmds.contains(&"addid \"next.mp3\"".to_string()));
        assert!(cmds.contains(&"moveid 77 3".to_string()));
        assert!(!cmds.iter().any(|c| c.starts_with("play ")));
        assert!(!cmds.iter().any(|c| c.starts_with("move 2 ")));
        assert!(cmds.contains(
            &"findadd Album \"Greatest Hits\" AlbumArtist \"Artist A\"".to_string()
        ));
        assert!(cmds.contains(&"rm \"My \\\"Mix\\\"\"".to_string()));
        assert!(cmds.contains(&"save \"My \\\"Mix\\\"\"".to_string()));
    }

    #[test]
    fn test_decode_and_scale_art_resizes_to_180_square() {
        let src = Pixbuf::new(gtk4::gdk_pixbuf::Colorspace::Rgb, false, 8, 40, 20).unwrap();
        let png = src.save_to_bufferv("png", &[]).unwrap();
        let scaled = decode_and_scale_art(&png).expect("should decode and scale PNG");
        assert_eq!(scaled.width(), ART_SIZE);
        assert_eq!(scaled.height(), ART_SIZE);
    }

    #[test]
    fn test_worker_emits_error_toast_for_non_save_command_ack_and_connect_error() {
        let (ep, handle) = start_mock_mpd(move |stream| {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                let cmd = line.trim_end_matches(['\r', '\n']);
                let reply = if cmd == "next" {
                    "ACK [4@0] {next} permission denied\n"
                } else {
                    "OK\n"
                };
                reader.get_mut().write_all(reply.as_bytes()).unwrap();
                reader.get_mut().flush().unwrap();
            }
        });

        let (cmd_tx, cmd_rx) = async_channel::bounded(4);
        let (event_tx, event_rx) = async_channel::bounded(4);
        start_worker(ep, cmd_rx, event_tx);
        cmd_tx.send_blocking(BackendCommand::Next).unwrap();
        drop(cmd_tx);

        let mut events = Vec::new();
        while let Ok(ev) = event_rx.recv_blocking() {
            events.push(ev);
        }
        handle.join().unwrap();
        assert_eq!(events.len(), 1);
        match &events[0] {
            BackendEvent::Toast { message, is_error } => {
                assert!(*is_error);
                assert!(message.contains("Failed to skip track"));
            }
            BackendEvent::ArtLoaded { .. } => panic!("unexpected ArtLoaded event"),
        }

        // Connect error on a closed port also surfaces an error toast.
        let closed_addr = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().to_string()
        };
        let closed_ep = MpdEndpoint {
            address: closed_addr,
            is_unix: false,
            password: None,
        };
        let (cmd_tx2, cmd_rx2) = async_channel::bounded(4);
        let (event_tx2, event_rx2) = async_channel::bounded(4);
        start_worker(closed_ep, cmd_rx2, event_tx2);
        cmd_tx2.send_blocking(BackendCommand::Next).unwrap();
        drop(cmd_tx2);

        let mut events2 = Vec::new();
        while let Ok(ev) = event_rx2.recv_blocking() {
            events2.push(ev);
        }
        assert_eq!(events2.len(), 1);
        match &events2[0] {
            BackendEvent::Toast { message, is_error } => {
                assert!(*is_error);
                assert!(message.contains("Failed to skip track"));
            }
            BackendEvent::ArtLoaded { .. } => panic!("unexpected ArtLoaded event"),
        }
    }

    #[test]
    fn test_worker_save_queue_failure_does_not_double_toast() {
        let (ep, handle) = start_mock_mpd(move |stream| {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                let cmd = line.trim_end_matches(['\r', '\n']);
                let reply = if cmd == "rm \"denied\"" {
                    "ACK [4@0] {rm} permission denied\n"
                } else if cmd == "rm \"diskfull\"" {
                    "ACK [50@0] {rm} No such playlist\n"
                } else if cmd == "save \"diskfull\"" {
                    "ACK [52@0] {save} disk full\n"
                } else {
                    "OK\n"
                };
                reader.get_mut().write_all(reply.as_bytes()).unwrap();
                reader.get_mut().flush().unwrap();
            }
        });

        let (cmd_tx, cmd_rx) = async_channel::bounded(4);
        let (event_tx, event_rx) = async_channel::bounded(4);
        start_worker(ep, cmd_rx, event_tx);
        cmd_tx
            .send_blocking(BackendCommand::SaveQueue("denied".to_string()))
            .unwrap();
        cmd_tx
            .send_blocking(BackendCommand::SaveQueue("diskfull".to_string()))
            .unwrap();
        drop(cmd_tx);

        let mut events = Vec::new();
        while let Ok(ev) = event_rx.recv_blocking() {
            events.push(ev);
        }
        handle.join().unwrap();
        assert_eq!(events.len(), 2);
        for (ev, name) in events.iter().zip(["denied", "diskfull"]) {
            match ev {
                BackendEvent::Toast { message, is_error } => {
                    assert!(*is_error);
                    assert!(message.contains(&format!("Failed to save playlist '{name}'")));
                }
                BackendEvent::ArtLoaded { .. } => panic!("unexpected ArtLoaded event"),
            }
        }
    }

    #[test]
    fn test_worker_reconnects_on_stale_dropped_connection_and_executes_command() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_srv = Arc::clone(&seen);

        let handle = std::thread::spawn(move || {
            // First connection sends banner, then drops on the first probe (simulating idle timeout).
            let (mut stale, _) = listener.accept().unwrap();
            stale.write_all(b"OK MPD 0.23.5\n").unwrap();
            stale.flush().unwrap();
            let mut stale_reader = BufReader::new(stale);
            let mut line = String::new();
            let _ = stale_reader.read_line(&mut line);
            drop(stale_reader);

            // Second connection succeeds and receives the real command.
            let (mut fresh, _) = listener.accept().unwrap();
            fresh.write_all(b"OK MPD 0.23.5\n").unwrap();
            fresh.flush().unwrap();
            let mut fresh_reader = BufReader::new(fresh);
            loop {
                line.clear();
                if fresh_reader.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                let cmd = line.trim_end_matches(['\r', '\n']).to_string();
                seen_srv.lock().unwrap().push(cmd);
                fresh_reader.get_mut().write_all(b"OK\n").unwrap();
                fresh_reader.get_mut().flush().unwrap();
            }
        });

        let ep = MpdEndpoint {
            address: addr.to_string(),
            is_unix: false,
            password: None,
        };
        let (cmd_tx, cmd_rx) = async_channel::bounded(4);
        let (event_tx, event_rx) = async_channel::bounded(4);
        start_worker(ep, cmd_rx, event_tx);
        cmd_tx.send_blocking(BackendCommand::Next).unwrap();
        drop(cmd_tx);

        let mut events = Vec::new();
        while let Ok(ev) = event_rx.recv_blocking() {
            events.push(ev);
        }
        handle.join().unwrap();
        assert!(events.is_empty(), "stale reconnect should not emit error toast");
        let cmds = seen.lock().unwrap().clone();
        assert_eq!(cmds, vec!["next".to_string()]);
    }
}
