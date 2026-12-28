use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::time::Duration;

const IO_TIMEOUT: Duration = Duration::from_secs(2);
const ACCEPT_BACKOFF_INITIAL: Duration = Duration::from_millis(50);
const ACCEPT_BACKOFF_MAX: Duration = Duration::from_secs(1);
const MAX_COMMAND_BYTES: u64 = 64 * 1024;
const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;

const USAGE: &str = "Usage: dynamusic [toggle [room] | open <room> | close | visibility-toggle | play-pause | next | prev | reload-css | status --json | drop <path>... | drop-clear | record-toggle full|region [--audio] | record-status | dnd toggle|on|off | coffee toggle|on|off | osd volume|brightness <0-100> [muted] | notify <summary> [body] [--critical] | polkit-prompt <message> [action_id] [--error <msg>]]";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordMode {
    Full,
    Region,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToggleAction {
    Toggle,
    On,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OsdTarget {
    Volume,
    Brightness,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OsdStepAction {
    VolUp,
    VolDown,
    VolMute,
    MicMute,
    BriUp,
    BriDown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum IpcCommand {
    Toggle { room: Option<String> },
    Open { room: String },
    Close,
    VisibilityToggle,
    PlayPause,
    Next,
    Prev,
    ReloadCss,
    StatusJson,
    Drop { paths: Vec<String> },
    DropClear,
    RecordToggle { mode: RecordMode, audio: bool },
    RecordStatus,
    Dnd { action: ToggleAction },
    Coffee { action: ToggleAction },
    Osd { kind: OsdTarget, pct: u8, muted: bool },
    OsdStep { action: OsdStepAction },
    Notify { summary: String, body: String, critical: bool },
    PolkitPrompt {
        message: String,
        action_id: Option<String>,
        error: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcResponse {
    pub ok: bool,
    pub message: Option<String>,
    pub data: Option<serde_json::Value>,
}

impl IpcResponse {
    fn error(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: Some(message.into()),
            data: None,
        }
    }
}

pub struct SocketGuard {
    path: PathBuf,
}

impl SocketGuard {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl Drop for SocketGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn current_uid() -> u32 {
    std::fs::metadata("/proc/self")
        .map(|meta| meta.uid())
        .unwrap_or(0)
}

fn socket_path_from(xdg_runtime_dir: Option<&OsStr>, uid: u32) -> PathBuf {
    match xdg_runtime_dir.filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir).join("dynamusic.sock"),
        None => PathBuf::from(format!("/tmp/dynamusic-{uid}.sock")),
    }
}

pub fn socket_path() -> PathBuf {
    socket_path_from(std::env::var_os("XDG_RUNTIME_DIR").as_deref(), current_uid())
}

fn usage_error(reason: &str) -> String {
    format!("{reason}\n{USAGE}")
}

pub fn parse_cli_args(args: &[String]) -> Option<Result<IpcCommand, String>> {
    let cwd = std::env::current_dir().ok();
    parse_cli_args_with_cwd(args, cwd.as_deref())
}

pub fn parse_cli_args_with_cwd(
    args: &[String],
    cwd: Option<&Path>,
) -> Option<Result<IpcCommand, String>> {
    let result = match args {
        [] => return None,
        [cmd] if cmd == "toggle" => Ok(IpcCommand::Toggle { room: None }),
        [cmd, room] if cmd == "toggle" => {
            if room.is_empty() {
                Err(usage_error("Room name cannot be empty"))
            } else {
                Ok(IpcCommand::Toggle {
                    room: Some(room.clone()),
                })
            }
        }
        [cmd, room] if cmd == "open" => {
            if room.is_empty() {
                Err(usage_error("Room name cannot be empty"))
            } else {
                Ok(IpcCommand::Open { room: room.clone() })
            }
        }
        [cmd] if cmd == "open" => Err(usage_error("Missing room name for 'open'")),
        [cmd] if cmd == "close" => Ok(IpcCommand::Close),
        [cmd] if cmd == "visibility-toggle" => Ok(IpcCommand::VisibilityToggle),
        [cmd] if cmd == "play-pause" => Ok(IpcCommand::PlayPause),
        [cmd] if cmd == "next" => Ok(IpcCommand::Next),
        [cmd] if cmd == "prev" => Ok(IpcCommand::Prev),
        [cmd] if cmd == "reload-css" => Ok(IpcCommand::ReloadCss),
        [cmd, flag] if cmd == "status" && flag == "--json" => Ok(IpcCommand::StatusJson),
        [cmd, ..] if cmd == "status" => Err(usage_error("Expected 'status --json'")),
        [cmd] if cmd == "drop" => Err(usage_error("Missing path(s) for 'drop'")),
        [cmd, rest @ ..] if cmd == "drop" => {
            if rest.iter().any(|p| p.is_empty()) {
                Err(usage_error("Drop path cannot be empty"))
            } else {
                let paths = rest
                    .iter()
                    .map(|raw| {
                        let p = Path::new(raw);
                        if p.is_absolute() {
                            raw.clone()
                        } else if let Some(base) = cwd {
                            base.join(p).to_string_lossy().into_owned()
                        } else {
                            raw.clone()
                        }
                    })
                    .collect();
                Ok(IpcCommand::Drop { paths })
            }
        }
        [cmd] if cmd == "drop-clear" => Ok(IpcCommand::DropClear),
        [cmd, ..] if cmd == "drop-clear" => {
            Err(usage_error("Unexpected extra arguments for 'drop-clear'"))
        }
        [cmd, mode] if cmd == "record-toggle" => parse_record_mode(mode)
            .map(|mode| IpcCommand::RecordToggle { mode, audio: false })
            .ok_or_else(|| usage_error("Expected 'record-toggle full|region [--audio]'")),
        [cmd, mode, flag] if cmd == "record-toggle" && flag == "--audio" => parse_record_mode(mode)
            .map(|mode| IpcCommand::RecordToggle { mode, audio: true })
            .ok_or_else(|| usage_error("Expected 'record-toggle full|region [--audio]'")),
        [cmd, ..] if cmd == "record-toggle" => {
            Err(usage_error("Expected 'record-toggle full|region [--audio]'"))
        }
        [cmd] if cmd == "record-status" => Ok(IpcCommand::RecordStatus),
        [cmd, ..] if cmd == "record-status" => {
            Err(usage_error("Unexpected extra arguments for 'record-status'"))
        }
        [cmd, act] if cmd == "dnd" => parse_toggle_action(act)
            .map(|action| IpcCommand::Dnd { action })
            .ok_or_else(|| usage_error("Expected 'dnd toggle|on|off'")),
        [cmd, ..] if cmd == "dnd" => Err(usage_error("Expected 'dnd toggle|on|off'")),
        [cmd, act] if cmd == "coffee" => parse_toggle_action(act)
            .map(|action| IpcCommand::Coffee { action })
            .ok_or_else(|| usage_error("Expected 'coffee toggle|on|off'")),
        [cmd, ..] if cmd == "coffee" => Err(usage_error("Expected 'coffee toggle|on|off'")),
        [cmd, kind, pct_raw, rest @ ..] if cmd == "osd" => {
            let kind = match kind.as_str() {
                "volume" | "vol" => OsdTarget::Volume,
                "brightness" | "bright" => OsdTarget::Brightness,
                _ => return Some(Err(usage_error("Expected 'osd volume|brightness <0-100> [muted]'"))),
            };
            let Ok(pct) = pct_raw.parse::<u8>() else {
                return Some(Err(usage_error("OSD percentage must be 0..100")));
            };
            let muted = match rest {
                [] => false,
                [flag] if flag == "muted" || flag == "--muted" => true,
                _ => return Some(Err(usage_error("Expected 'osd volume|brightness <0-100> [muted]'"))),
            };
            Ok(IpcCommand::Osd {
                kind,
                pct: pct.min(100),
                muted,
            })
        }
        [cmd, ..] if cmd == "osd" => {
            Err(usage_error("Expected 'osd volume|brightness <0-100> [muted]'"))
        }
        [cmd, step] if cmd == "osd-step" => {
            let action = match step.as_str() {
                "vol-up" => OsdStepAction::VolUp,
                "vol-down" => OsdStepAction::VolDown,
                "vol-mute" => OsdStepAction::VolMute,
                "mic-mute" => OsdStepAction::MicMute,
                "bri-up" => OsdStepAction::BriUp,
                "bri-down" => OsdStepAction::BriDown,
                _ => {
                    return Some(Err(usage_error(
                        "Expected 'osd-step vol-up|vol-down|vol-mute|mic-mute|bri-up|bri-down'",
                    )));
                }
            };
            Ok(IpcCommand::OsdStep { action })
        }
        [cmd, ..] if cmd == "osd-step" => Err(usage_error(
            "Expected 'osd-step vol-up|vol-down|vol-mute|mic-mute|bri-up|bri-down'",
        )),
        [cmd, rest @ ..] if cmd == "notify" => {
            let mut critical = false;
            let mut positional: Vec<String> = Vec::new();
            for arg in rest {
                if arg == "--critical" || arg == "-c" {
                    critical = true;
                } else {
                    positional.push(arg.clone());
                }
            }
            if positional.is_empty() {
                return Some(Err(usage_error("Expected 'notify <summary> [body] [--critical]'")));
            }
            let summary = positional[0].clone();
            let body = positional.get(1).cloned().unwrap_or_default();
            Ok(IpcCommand::Notify {
                summary,
                body,
                critical,
            })
        }
        [cmd, rest @ ..] if cmd == "polkit-prompt" => {
            let mut error: Option<String> = None;
            let mut positional: Vec<String> = Vec::new();
            let mut iter = rest.iter();
            while let Some(arg) = iter.next() {
                if arg == "--error" {
                    error = iter.next().cloned();
                } else {
                    positional.push(arg.clone());
                }
            }
            let message = positional
                .first()
                .cloned()
                .unwrap_or_else(|| "Authentication is needed to continue".to_string());
            let action_id = positional.get(1).cloned();
            Ok(IpcCommand::PolkitPrompt {
                message,
                action_id,
                error,
            })
        }
        [cmd, ..] => Err(usage_error(&format!("Invalid arguments for command '{cmd}'"))),
    };

    Some(result)
}

fn parse_record_mode(raw: &str) -> Option<RecordMode> {
    match raw {
        "full" => Some(RecordMode::Full),
        "region" => Some(RecordMode::Region),
        _ => None,
    }
}

fn parse_toggle_action(raw: &str) -> Option<ToggleAction> {
    match raw {
        "toggle" => Some(ToggleAction::Toggle),
        "on" => Some(ToggleAction::On),
        "off" => Some(ToggleAction::Off),
        _ => None,
    }
}

pub fn bind_listener(path: &Path) -> Result<UnixListener, String> {
    if std::fs::symlink_metadata(path).is_ok() {
        match UnixStream::connect(path) {
            Ok(_) => return Err("dynamusic is already running".to_string()),
            Err(err) if matches!(err.kind(), ErrorKind::ConnectionRefused | ErrorKind::NotFound) => {
                if let Err(rm_err) = std::fs::remove_file(path) {
                    if rm_err.kind() != ErrorKind::NotFound {
                        return Err(format!(
                            "failed to remove stale IPC socket {}: {rm_err}",
                            path.display()
                        ));
                    }
                }
            }
            Err(err) => {
                return Err(format!(
                    "failed to probe existing IPC socket {}: {err}",
                    path.display()
                ));
            }
        }
    }

    let listener = UnixListener::bind(path)
        .map_err(|err| format!("failed to bind IPC socket {}: {err}", path.display()))?;

    if let Err(err) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
        let _ = std::fs::remove_file(path);
        return Err(format!(
            "failed to set permissions on IPC socket {}: {err}",
            path.display()
        ));
    }

    Ok(listener)
}

fn configure_stream_timeouts(stream: &UnixStream) -> Result<(), String> {
    stream
        .set_read_timeout(Some(IO_TIMEOUT))
        .map_err(|err| format!("failed to set IPC read timeout: {err}"))?;
    stream
        .set_write_timeout(Some(IO_TIMEOUT))
        .map_err(|err| format!("failed to set IPC write timeout: {err}"))
}

fn write_json_line<T: Serialize>(stream: &mut UnixStream, value: &T) -> std::io::Result<()> {
    let mut payload = serde_json::to_string(value)
        .map_err(|err| std::io::Error::new(ErrorKind::InvalidData, err))?;
    payload.push('\n');
    stream.write_all(payload.as_bytes())?;
    stream.flush()
}

pub fn send_command(path: &Path, cmd: &IpcCommand) -> Result<IpcResponse, String> {
    let mut stream = UnixStream::connect(path).map_err(|err| match err.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => {
            format!("dynamusic is not running (socket {})", path.display())
        }
        _ => format!("failed to connect to dynamusic at {}: {err}", path.display()),
    })?;

    let is_polkit = matches!(cmd, IpcCommand::PolkitPrompt { .. });
    if is_polkit {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(125)));
    } else {
        configure_stream_timeouts(&stream)?;
    }

    write_json_line(&mut stream, cmd)
        .map_err(|err| format!("failed to send IPC command: {err}"))?;

    let mut line = String::new();
    let mut reader = BufReader::new(stream);
    let bytes_read = reader
        .by_ref()
        .take(MAX_RESPONSE_BYTES)
        .read_line(&mut line)
        .map_err(|err| format!("failed to read IPC response: {err}"))?;

    if bytes_read == 0 {
        return Err("dynamusic closed the IPC connection without responding".to_string());
    }
    if bytes_read as u64 == MAX_RESPONSE_BYTES && !line.ends_with('\n') {
        return Err("IPC response exceeded maximum allowed size".to_string());
    }

    serde_json::from_str::<IpcResponse>(line.trim())
        .map_err(|err| format!("invalid IPC response: {err}"))
}

fn send_error_response(stream: &mut UnixStream, message: impl Into<String>) {
    let resp = IpcResponse::error(message);
    if let Err(err) = write_json_line(stream, &resp) {
        if err.kind() != ErrorKind::BrokenPipe {
            eprintln!("dynamusic: failed to write IPC error response: {err}");
        }
    }
}

fn handle_client(
    stream: UnixStream,
    tx: &async_channel::Sender<(IpcCommand, SyncSender<IpcResponse>)>,
) -> bool {
    if let Err(err) = configure_stream_timeouts(&stream) {
        eprintln!("dynamusic: {err}");
        return true;
    }

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let bytes_read = match reader.by_ref().take(MAX_COMMAND_BYTES).read_line(&mut line) {
        Ok(n) => n,
        Err(err) => {
            eprintln!("dynamusic: failed to read IPC command: {err}");
            return true;
        }
    };

    // Immediate disconnect (e.g., bind_listener liveness probe).
    if bytes_read == 0 {
        return true;
    }

    if bytes_read as u64 == MAX_COMMAND_BYTES && !line.ends_with('\n') {
        send_error_response(reader.get_mut(), "IPC command exceeded maximum allowed size");
        return true;
    }

    let cmd = match serde_json::from_str::<IpcCommand>(line.trim()) {
        Ok(cmd) => cmd,
        Err(err) => {
            send_error_response(reader.get_mut(), format!("invalid IPC command: {err}"));
            return true;
        }
    };

    let wait_timeout = if matches!(cmd, IpcCommand::PolkitPrompt { .. }) {
        Duration::from_secs(120)
    } else {
        IO_TIMEOUT
    };
    let (reply_tx, reply_rx) = mpsc::sync_channel(1);
    if tx.send_blocking((cmd, reply_tx)).is_err() {
        send_error_response(reader.get_mut(), "dynamusic is shutting down");
        return false;
    }

    let resp = match reply_rx.recv_timeout(wait_timeout) {
        Ok(resp) => resp,
        Err(RecvTimeoutError::Timeout) => IpcResponse::error("timed out waiting for dynamusic"),
        Err(RecvTimeoutError::Disconnected) => IpcResponse::error("dynamusic dropped IPC request"),
    };

    if let Err(err) = write_json_line(reader.get_mut(), &resp) {
        if err.kind() != ErrorKind::BrokenPipe {
            eprintln!("dynamusic: failed to write IPC response: {err}");
        }
    }

    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AcceptAction {
    Retry(Duration),
    Stop,
}

fn accept_error_action(err: &std::io::Error, tx_closed: bool, prev_backoff: Duration) -> AcceptAction {
    if tx_closed {
        return AcceptAction::Stop;
    }
    // Fatal listener errors (EBADF = 9, ENOTSOCK = 88 on Linux) cannot recover by retrying.
    if matches!(err.kind(), ErrorKind::InvalidInput | ErrorKind::Unsupported)
        || matches!(err.raw_os_error(), Some(9 | 88))
    {
        return AcceptAction::Stop;
    }
    let next = if prev_backoff.is_zero() {
        ACCEPT_BACKOFF_INITIAL
    } else {
        prev_backoff.saturating_mul(2).min(ACCEPT_BACKOFF_MAX)
    };
    AcceptAction::Retry(next)
}

pub fn start_socket_server(
    listener: UnixListener,
    tx: async_channel::Sender<(IpcCommand, SyncSender<IpcResponse>)>,
) {
    let spawn_result = std::thread::Builder::new()
        .name("dynamusic-ipc".to_string())
        .spawn(move || {
            let mut backoff = Duration::ZERO;
            for incoming in listener.incoming() {
                match incoming {
                    Ok(stream) => {
                        backoff = Duration::ZERO;
                        if tx.is_closed() || !handle_client(stream, &tx) {
                            break;
                        }
                    }
                    Err(err) => match accept_error_action(&err, tx.is_closed(), backoff) {
                        AcceptAction::Stop => {
                            eprintln!("dynamusic: IPC accept loop stopping: {err}");
                            break;
                        }
                        AcceptAction::Retry(delay) => {
                            eprintln!(
                                "dynamusic: IPC accept error (retrying in {}ms): {err}",
                                delay.as_millis()
                            );
                            backoff = delay;
                            std::thread::sleep(delay);
                        }
                    },
                }
            }
        });

    if let Err(err) = spawn_result {
        eprintln!("dynamusic: failed to spawn IPC server thread: {err}");
    }
}

fn command_for_signal(signal: i32) -> Option<IpcCommand> {
    match signal {
        signal_hook::consts::SIGUSR1 => Some(IpcCommand::Toggle { room: None }),
        signal_hook::consts::SIGUSR2 => Some(IpcCommand::VisibilityToggle),
        _ => None,
    }
}

pub fn start_signal_watcher(tx: async_channel::Sender<IpcCommand>) {
    let mut signals = match signal_hook::iterator::Signals::new([
        signal_hook::consts::SIGUSR1,
        signal_hook::consts::SIGUSR2,
    ]) {
        Ok(signals) => signals,
        Err(err) => {
            eprintln!("dynamusic: failed to register signal handlers: {err}");
            return;
        }
    };

    let spawn_result = std::thread::Builder::new()
        .name("dynamusic-signals".to_string())
        .stack_size(128 * 1024)
        .spawn(move || {
            for signal in signals.forever() {
                let Some(cmd) = command_for_signal(signal) else {
                    continue;
                };
                if tx.send_blocking(cmd).is_err() {
                    break;
                }
            }
        });

    if let Err(err) = spawn_result {
        eprintln!("dynamusic: failed to spawn signal watcher thread: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_m2_action_center_commands() {
        let cwd = Path::new("/tmp");
        assert!(matches!(
            parse_cli_args_with_cwd(&["record-toggle".into(), "full".into()], Some(cwd)),
            Some(Ok(IpcCommand::RecordToggle {
                mode: RecordMode::Full,
                audio: false
            }))
        ));
        assert!(matches!(
            parse_cli_args_with_cwd(
                &["record-toggle".into(), "region".into(), "--audio".into()],
                Some(cwd)
            ),
            Some(Ok(IpcCommand::RecordToggle {
                mode: RecordMode::Region,
                audio: true
            }))
        ));
        assert!(matches!(
            parse_cli_args_with_cwd(&["record-toggle".into(), "window".into()], Some(cwd)),
            Some(Err(_))
        ));
        assert!(matches!(
            parse_cli_args_with_cwd(&["record-status".into()], Some(cwd)),
            Some(Ok(IpcCommand::RecordStatus))
        ));
        assert!(matches!(
            parse_cli_args_with_cwd(&["dnd".into(), "on".into()], Some(cwd)),
            Some(Ok(IpcCommand::Dnd {
                action: ToggleAction::On
            }))
        ));
        assert!(matches!(
            parse_cli_args_with_cwd(&["coffee".into(), "toggle".into()], Some(cwd)),
            Some(Ok(IpcCommand::Coffee {
                action: ToggleAction::Toggle
            }))
        ));
        assert!(matches!(
            parse_cli_args_with_cwd(&["coffee".into(), "off".into()], Some(cwd)),
            Some(Ok(IpcCommand::Coffee {
                action: ToggleAction::Off
            }))
        ));
        assert!(matches!(
            parse_cli_args_with_cwd(&["dnd".into()], Some(cwd)),
            Some(Err(_))
        ));
        assert!(matches!(
            parse_cli_args_with_cwd(&["coffee".into(), "maybe".into()], Some(cwd)),
            Some(Err(_))
        ));
    }

    #[test]
    fn test_parse_drop_resolves_relative_paths_and_rejects_empty() {
        let cwd = Path::new("/home/u/pics");
        assert!(matches!(
            parse_cli_args_with_cwd(&["drop".into()], Some(cwd)),
            Some(Err(_))
        ));
        assert!(matches!(
            parse_cli_args_with_cwd(&["drop".into(), "".into()], Some(cwd)),
            Some(Err(_))
        ));
        match parse_cli_args_with_cwd(&["drop".into(), "a.png".into(), "/tmp/b.txt".into()], Some(cwd))
        {
            Some(Ok(IpcCommand::Drop { paths })) => {
                assert_eq!(paths, vec!["/home/u/pics/a.png", "/tmp/b.txt"]);
            }
            other => panic!("unexpected result: {other:?}"),
        }
        assert!(matches!(
            parse_cli_args_with_cwd(&["drop-clear".into()], Some(cwd)),
            Some(Ok(IpcCommand::DropClear))
        ));
        assert!(matches!(
            parse_cli_args_with_cwd(&["drop-clear".into(), "extra".into()], Some(cwd)),
            Some(Err(_))
        ));
    }

    #[test]
    fn test_parse_cli_args_variants() {
        assert!(parse_cli_args(&[]).is_none());
        assert!(matches!(
            parse_cli_args(&["toggle".into()]),
            Some(Ok(IpcCommand::Toggle { room: None }))
        ));
        assert!(matches!(
            parse_cli_args(&["toggle".into(), "music".into()]),
            Some(Ok(IpcCommand::Toggle { room: Some(r) })) if r == "music"
        ));
        assert!(matches!(
            parse_cli_args(&["open".into(), "drop".into()]),
            Some(Ok(IpcCommand::Open { room })) if room == "drop"
        ));
        assert!(matches!(
            parse_cli_args(&["status".into(), "--json".into()]),
            Some(Ok(IpcCommand::StatusJson))
        ));
        assert!(matches!(parse_cli_args(&["bogus".into()]), Some(Err(_))));
    }

    #[test]
    fn test_parse_cli_args_remaining_commands_and_errors() {
        assert!(matches!(
            parse_cli_args(&["close".into()]),
            Some(Ok(IpcCommand::Close))
        ));
        assert!(matches!(
            parse_cli_args(&["visibility-toggle".into()]),
            Some(Ok(IpcCommand::VisibilityToggle))
        ));
        assert!(matches!(
            parse_cli_args(&["play-pause".into()]),
            Some(Ok(IpcCommand::PlayPause))
        ));
        assert!(matches!(
            parse_cli_args(&["next".into()]),
            Some(Ok(IpcCommand::Next))
        ));
        assert!(matches!(
            parse_cli_args(&["prev".into()]),
            Some(Ok(IpcCommand::Prev))
        ));
        assert!(matches!(
            parse_cli_args(&["reload-css".into()]),
            Some(Ok(IpcCommand::ReloadCss))
        ));
        assert!(matches!(parse_cli_args(&["open".into()]), Some(Err(_))));
        assert!(matches!(
            parse_cli_args(&["open".into(), "".into()]),
            Some(Err(_))
        ));
        assert!(matches!(
            parse_cli_args(&["toggle".into(), "".into()]),
            Some(Err(_))
        ));
        assert!(matches!(
            parse_cli_args(&["toggle".into(), "music".into(), "extra".into()]),
            Some(Err(_))
        ));
        assert!(matches!(parse_cli_args(&["status".into()]), Some(Err(_))));
        assert!(matches!(
            parse_cli_args(&["close".into(), "extra".into()]),
            Some(Err(_))
        ));
    }

    #[test]
    fn test_socket_path_prefers_xdg_runtime_dir_and_falls_back() {
        let with_xdg = socket_path_from(Some(OsStr::new("/run/user/1000")), 1000);
        assert_eq!(with_xdg, PathBuf::from("/run/user/1000/dynamusic.sock"));

        let empty_xdg = socket_path_from(Some(OsStr::new("")), 1000);
        assert_eq!(empty_xdg, PathBuf::from("/tmp/dynamusic-1000.sock"));

        let no_xdg = socket_path_from(None, 42);
        assert_eq!(no_xdg, PathBuf::from("/tmp/dynamusic-42.sock"));
    }

    #[test]
    fn test_send_command_when_not_running_returns_error() {
        let missing = std::env::temp_dir().join(format!("dyn_missing_{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&missing);
        let res = send_command(&missing, &IpcCommand::PlayPause);
        assert!(res.is_err());
        assert!(res.unwrap_err().to_lowercase().contains("not running"));
    }

    #[test]
    fn test_bind_listener_replaces_stale_socket() {
        let sock = std::env::temp_dir().join(format!("dyn_stale_{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock);
        drop(UnixListener::bind(&sock).unwrap()); // leaves stale socket file
        assert!(sock.exists());
        let listener = bind_listener(&sock).expect("should replace stale socket");
        drop(listener);
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn test_bind_listener_errors_when_instance_is_live() {
        let sock = std::env::temp_dir().join(format!("dyn_live_{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock);
        let listener = bind_listener(&sock).expect("initial bind should succeed");
        let err = bind_listener(&sock).expect_err("second bind should fail while live");
        assert!(err.to_lowercase().contains("already running"));
        drop(listener);
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn test_socket_guard_removes_socket_on_drop() {
        let sock = std::env::temp_dir().join(format!("dyn_guard_{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock);
        let listener = bind_listener(&sock).unwrap();
        let guard = SocketGuard::new(sock.clone());
        assert!(sock.exists());
        drop(listener);
        drop(guard);
        assert!(!sock.exists());
    }

    #[test]
    fn test_roundtrip_socket_command_and_response() {
        let sock = std::env::temp_dir().join(format!("dyn_rt_{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock);
        let listener = bind_listener(&sock).unwrap();
        let (tx, rx) = async_channel::bounded(4);
        start_socket_server(listener, tx);

        let handle = std::thread::spawn(move || {
            let (cmd, reply) = rx.recv_blocking().unwrap();
            assert!(matches!(cmd, IpcCommand::ReloadCss));
            let _ = reply.send(IpcResponse {
                ok: true,
                message: Some("reloaded".into()),
                data: None,
            });
        });

        let resp = send_command(&sock, &IpcCommand::ReloadCss).unwrap();
        assert!(resp.ok);
        assert_eq!(resp.message.as_deref(), Some("reloaded"));
        handle.join().unwrap();
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn test_socket_server_rejects_invalid_json_command() {
        let sock = std::env::temp_dir().join(format!("dyn_badjson_{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock);
        let listener = bind_listener(&sock).unwrap();
        let (tx, _rx) = async_channel::bounded(4);
        start_socket_server(listener, tx);

        let mut stream = UnixStream::connect(&sock).unwrap();
        stream.write_all(b"not json\n").unwrap();
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).unwrap();
        let resp: IpcResponse = serde_json::from_str(line.trim()).unwrap();
        assert!(!resp.ok);
        assert!(resp.message.is_some());
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn test_command_for_signal_maps_usr1_and_usr2() {
        assert_eq!(
            command_for_signal(signal_hook::consts::SIGUSR1),
            Some(IpcCommand::Toggle { room: None })
        );
        assert_eq!(
            command_for_signal(signal_hook::consts::SIGUSR2),
            Some(IpcCommand::VisibilityToggle)
        );
        assert_eq!(command_for_signal(signal_hook::consts::SIGTERM), None);
    }

    #[test]
    fn test_accept_error_action_backs_off_and_stops() {
        let transient = std::io::Error::from_raw_os_error(24); // EMFILE
        assert_eq!(
            accept_error_action(&transient, true, Duration::ZERO),
            AcceptAction::Stop
        );
        assert_eq!(
            accept_error_action(&std::io::Error::from(ErrorKind::InvalidInput), false, Duration::ZERO),
            AcceptAction::Stop
        );
        assert_eq!(
            accept_error_action(&std::io::Error::from(ErrorKind::Unsupported), false, Duration::ZERO),
            AcceptAction::Stop
        );
        assert_eq!(
            accept_error_action(&std::io::Error::from_raw_os_error(9), false, Duration::ZERO),
            AcceptAction::Stop
        );

        let d1 = accept_error_action(&transient, false, Duration::ZERO);
        assert_eq!(d1, AcceptAction::Retry(ACCEPT_BACKOFF_INITIAL));
        let d2 = accept_error_action(&transient, false, ACCEPT_BACKOFF_INITIAL);
        assert_eq!(d2, AcceptAction::Retry(Duration::from_millis(100)));
        let capped = accept_error_action(&transient, false, Duration::from_millis(800));
        assert_eq!(capped, AcceptAction::Retry(ACCEPT_BACKOFF_MAX));
    }

    #[test]
    fn test_socket_server_exits_when_channel_closed() {
        let sock = std::env::temp_dir().join(format!("dyn_closed_{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock);
        let listener = bind_listener(&sock).unwrap();
        let (tx, rx) = async_channel::bounded(4);
        drop(rx);
        start_socket_server(listener, tx);

        // First connection wakes the accept loop and observes tx.is_closed().
        let _ = UnixStream::connect(&sock).unwrap();

        let deadline = std::time::Instant::now() + Duration::from_millis(500);
        let mut closed = false;
        while std::time::Instant::now() < deadline {
            if UnixStream::connect(&sock).is_err() {
                closed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(closed, "IPC server should stop accepting after channel closes");
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn test_parse_stage6_commands() {
        assert!(matches!(
            parse_cli_args(&["osd".into(), "volume".into(), "65".into()]),
            Some(Ok(IpcCommand::Osd { kind: OsdTarget::Volume, pct: 65, muted: false }))
        ));
        assert!(matches!(
            parse_cli_args(&["osd".into(), "vol".into(), "0".into(), "muted".into()]),
            Some(Ok(IpcCommand::Osd { kind: OsdTarget::Volume, pct: 0, muted: true }))
        ));
        assert!(matches!(
            parse_cli_args(&["osd".into(), "brightness".into(), "140".into()]),
            Some(Ok(IpcCommand::Osd { kind: OsdTarget::Brightness, pct: 100, muted: false }))
        ));
        assert!(matches!(
            parse_cli_args(&["notify".into(), "Build".into(), "Done".into(), "--critical".into()]),
            Some(Ok(IpcCommand::Notify { summary, body, critical: true }))
                if summary == "Build" && body == "Done"
        ));
        assert!(matches!(
            parse_cli_args(&[
                "polkit-prompt".into(),
                "Auth needed".into(),
                "org.test.exec".into(),
                "--error".into(),
                "Wrong password".into(),
            ]),
            Some(Ok(IpcCommand::PolkitPrompt { message, action_id, error }))
                if message == "Auth needed"
                    && action_id.as_deref() == Some("org.test.exec")
                    && error.as_deref() == Some("Wrong password")
        ));
    }
}
