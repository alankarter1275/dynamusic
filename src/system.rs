use crate::ipc::RecordMode;
use std::path::Path;
use std::process::{Child, Command, Stdio};

const RECORDING_STATE_FILE: &str = "/tmp/recording.status";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeState {
    pub percent: u8,
    pub muted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PowerProfile {
    Performance,
    Balanced,
    PowerSaver,
    #[default]
    Unknown,
}

impl PowerProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Performance => "performance",
            Self::Balanced => "balanced",
            Self::PowerSaver => "power_saver",
            Self::Unknown => "unknown",
        }
    }

    pub fn tlp_arg(self) -> Option<&'static str> {
        match self {
            Self::Performance => Some("performance"),
            Self::Balanced => Some("balanced"),
            Self::PowerSaver => Some("power-saver"),
            Self::Unknown => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RadioState {
    pub powered: bool,
    pub connected_label: Option<String>,
    pub signal_bars: Option<u8>,
}

/// Convert live Wi-Fi RSSI in dBm to 1..=4 signal bars.
pub fn wifi_bars_from_rssi(dbm: i32) -> u8 {
    match dbm {
        d if d >= -55 => 4,
        d if d >= -65 => 3,
        d if d >= -75 => 2,
        _ => 1,
    }
}

/// Nerd Font Wi-Fi glyph for 0..=4 signal bars.
pub fn wifi_signal_glyph(bars: u8) -> &'static str {
    match bars {
        0 => "󰤮",
        1 => "󰤟",
        2 => "󰤢",
        3 => "󰤥",
        _ => "󰤨",
    }
}

/// Read live Wi-Fi RSSI in dBm directly from `/proc/net/wireless` (zero subprocess overhead).
pub fn read_wifi_signal_dbm() -> Option<i32> {
    let raw = std::fs::read_to_string("/proc/net/wireless").ok()?;
    for line in raw.lines().skip(2) {
        let mut cols = line.split_whitespace();
        let _iface = cols.next()?;
        let _status = cols.next()?;
        let _link = cols.next()?;
        let level_str = cols.next()?.trim_end_matches('.');
        if let Ok(dbm) = level_str.parse::<i32>() {
            return Some(dbm);
        }
    }
    None
}

/// Read live Wi-Fi RSSI directly from `/proc/net/wireless` (zero subprocess overhead).
pub fn read_wifi_signal_bars() -> Option<u8> {
    read_wifi_signal_dbm().map(wifi_bars_from_rssi)
}

/// Read the connected Wi-Fi SSID via `iw dev <iface> link` (used on connect/startup only).
pub fn read_wifi_ssid(iface: &str) -> Option<String> {
    let out = run_capture("iw", &["dev", iface, "link"])?;
    for line in out.lines() {
        let trimmed = line.trim();
        if let Some(ssid) = trimmed.strip_prefix("SSID:") {
            let s = ssid.trim();
            if !s.is_empty() {
                return Some(s.to_string());
            }
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SystemSnapshot {
    pub sink: Option<VolumeState>,
    pub source: Option<VolumeState>,
    pub brightness_pct: Option<u8>,
    pub power_profile: PowerProfile,
    pub wifi: RadioState,
    pub bt: RadioState,
    pub dnd_paused: Option<bool>,
    pub recording: bool,
    pub recording_secs: u64,
}

pub fn parse_wpctl_volume(output: &str) -> Option<VolumeState> {
    let line = output.lines().find(|l| l.trim_start().starts_with("Volume:"))?;
    let rest = line.split_once(':')?.1.trim();
    let muted = rest.contains("[MUTED]");
    let val_str = rest.split_whitespace().next()?;
    let val: f64 = val_str.parse().ok()?;
    if !val.is_finite() || val < 0.0 {
        return None;
    }
    let percent = (val * 100.0).round().clamp(0.0, 100.0) as u8;
    Some(VolumeState { percent, muted })
}

pub fn parse_brightnessctl(output: &str) -> Option<u8> {
    let line = output.lines().find(|l| l.contains(','))?;
    let pct_field = line.split(',').nth(3)?.trim();
    let num_str = pct_field.strip_suffix('%')?;
    let val: u8 = num_str.parse().ok()?;
    Some(val.min(100))
}

pub fn parse_tlp_profile(output: &str) -> PowerProfile {
    let Some(line) = output
        .lines()
        .find(|l| l.to_ascii_lowercase().contains("tlp profile"))
    else {
        return PowerProfile::Unknown;
    };
    let lower = line.to_ascii_lowercase();
    let rhs = lower.split_once('=').map(|(_, r)| r).unwrap_or(&lower);
    if rhs.contains("performance") || rhs.contains("/prf") || rhs.contains(" ac") || rhs.trim() == "ac" {
        PowerProfile::Performance
    } else if rhs.contains("balanced") || rhs.contains("/bal") {
        PowerProfile::Balanced
    } else if rhs.contains("power-saver") || rhs.contains("power_saver") || rhs.contains("/sav") || rhs.contains("bat") {
        PowerProfile::PowerSaver
    } else {
        PowerProfile::Unknown
    }
}

pub fn parse_iwctl_device_powered(output: &str) -> bool {
    for raw in output.lines() {
        let line = strip_ansi(raw);
        let lower = line.to_ascii_lowercase();
        if lower.contains("powered") {
            let rhs = line.split_once("Powered").or_else(|| line.split_once("powered"));
            if let Some((_, val)) = rhs {
                return val.trim().to_ascii_lowercase().starts_with("on");
            }
        }
    }
    false
}

pub fn parse_iwctl_wifi(device_output: &str, station_output: Option<&str>) -> RadioState {
    let powered = parse_iwctl_device_powered(device_output);
    let mut connected_label = None;
    let mut signal_bars = None;

    if powered {
        if let Some(st_out) = station_output {
            for raw in st_out.lines() {
                let line = strip_ansi(raw);
                let lower = line.to_ascii_lowercase();
                if lower.contains("connected network") {
                    if let Some((_, val)) = line.split_once("network") {
                        let ssid = val.trim();
                        if !ssid.is_empty() {
                            connected_label = Some(ssid.to_string());
                        }
                    }
                } else if lower.trim_start().starts_with("rssi") {
                    if let Some(num) = line
                        .split_whitespace()
                        .find_map(|tok| tok.parse::<i32>().ok())
                    {
                        signal_bars = Some(wifi_bars_from_rssi(num));
                    }
                }
            }
        }
    }

    RadioState {
        powered,
        connected_label,
        signal_bars,
    }
}

pub fn parse_bluetoothctl(output: &str) -> RadioState {
    let mut powered = false;
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Powered:") {
            powered = rest.trim().eq_ignore_ascii_case("yes");
            break;
        }
    }
    RadioState {
        powered,
        connected_label: None,
        signal_bars: None,
    }
}

pub(crate) fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            let _ = chars.next();
            for next in chars.by_ref() {
                if next.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn format_elapsed_mm_ss(secs: u64) -> String {
    let mins = secs / 60;
    let rem = secs % 60;
    format!("{mins:02}:{rem:02}")
}

fn proc_is_live(pid: u32) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some(idx) = stat.rfind(')') else {
        return false;
    };
    stat[idx + 1..].trim_start().chars().next() != Some('Z')
}

pub(crate) fn iter_proc_cmdlines() -> Vec<(u32, Vec<String>)> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if !proc_is_live(pid) {
            continue;
        }
        let Ok(bytes) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
            continue;
        };
        if bytes.is_empty() {
            continue;
        }
        let args: Vec<String> = bytes
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect();
        if !args.is_empty() {
            out.push((pid, args));
        }
    }
    out
}

fn find_direct_children(parent_pid: u32) -> Vec<u32> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let Some(idx) = stat.rfind(')') else {
            continue;
        };
        let mut fields = stat[idx + 1..].split_whitespace();
        let state = fields.next();
        let ppid = fields.next().and_then(|s| s.parse::<u32>().ok());
        if state != Some("Z") && ppid == Some(parent_pid) {
            out.push(pid);
        }
    }
    out
}

pub(crate) fn terminate_pids_graceful(pids: &[u32]) {
    if pids.is_empty() {
        return;
    }
    for &pid in pids {
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    for _ in 0..10 {
        if pids.iter().all(|&pid| !proc_is_live(pid)) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn is_coffee_cmdline(args: &[String]) -> bool {
    let Some(bin) = args.first() else {
        return false;
    };
    let base = bin.rsplit('/').next().unwrap_or(bin.as_str());
    base == "systemd-inhibit"
        && args.iter().any(|a| a == "--who=dynamusic")
        && args.iter().any(|a| a == "--why=Coffee mode")
}

fn find_coffee_pids() -> Vec<u32> {
    iter_proc_cmdlines()
        .into_iter()
        .filter_map(|(pid, args)| is_coffee_cmdline(&args).then_some(pid))
        .collect()
}

pub struct CoffeeInhibitor {
    child: Option<Child>,
}

impl Default for CoffeeInhibitor {
    fn default() -> Self {
        Self::new()
    }
}

impl CoffeeInhibitor {
    pub fn new() -> Self {
        Self { child: None }
    }

    /// Returns true if a Coffee mode `systemd-inhibit` process is already running
    /// (for example surviving a `dynamusic` reload).
    pub fn adopt_existing(&mut self) -> bool {
        self.is_enabled()
    }

    pub fn is_enabled(&mut self) -> bool {
        if let Some(child) = self.child.as_mut() {
            match child.try_wait() {
                Ok(None) => return true,
                Ok(Some(_)) | Err(_) => {
                    self.child = None;
                }
            }
        }
        !find_coffee_pids().is_empty()
    }

    pub fn set_enabled(&mut self, enable: bool) -> Result<bool, String> {
        if enable {
            if self.is_enabled() {
                return Ok(true);
            }
            let child = Command::new("systemd-inhibit")
                .args([
                    "--what=idle",
                    "--who=dynamusic",
                    "--why=Coffee mode",
                    "sleep",
                    "infinity",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|err| format!("Failed to start Coffee mode: {err}"))?;
            self.child = Some(child);
            Ok(true)
        } else {
            self.stop();
            Ok(false)
        }
    }

    pub fn stop(&mut self) {
        let mut pids = find_coffee_pids();
        if let Some(child) = self.child.as_ref() {
            let pid = child.id();
            if !pids.contains(&pid) {
                pids.push(pid);
            }
        }
        let mut children = Vec::new();
        for &pid in &pids {
            children.extend(find_direct_children(pid));
        }
        pids.extend(children);
        pids.sort_unstable();
        pids.dedup();
        terminate_pids_graceful(&pids);
        if let Some(mut child) = self.child.take() {
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
    }
}

fn run_capture(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

pub fn check_recording_detail() -> (bool, u64) {
    let active = Command::new("pgrep")
        .args(["-x", "wl-screenrec"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !active {
        return (false, 0);
    }
    // Report elapsed > 0 only after wl-screenrec has begun writing MP4 bytes,
    // avoiding counting hardware-encoder startup time on low-end GPUs.
    let has_data = std::fs::read_to_string(Path::new(RECORDING_STATE_FILE))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .and_then(|rec_file| std::fs::metadata(Path::new(&rec_file)).ok())
        .is_some_and(|m| m.len() > 0);
    (true, if has_data { 1 } else { 0 })
}

pub fn probe_snapshot() -> SystemSnapshot {
    let sink = run_capture("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .as_deref()
        .and_then(parse_wpctl_volume);
    let source = run_capture("wpctl", &["get-volume", "@DEFAULT_AUDIO_SOURCE@"])
        .as_deref()
        .and_then(parse_wpctl_volume);
    let brightness_pct = run_capture("brightnessctl", &["-m"])
        .as_deref()
        .and_then(parse_brightnessctl);
    let power_profile = run_capture("tlp-stat", &["-s"])
        .as_deref()
        .map(parse_tlp_profile)
        .unwrap_or(PowerProfile::Unknown);
    let wifi = match run_capture("iwctl", &["device", "wlan0", "show"]) {
        Some(dev_out) => {
            let powered = parse_iwctl_device_powered(&dev_out);
            let station_out = if powered {
                run_capture("iwctl", &["station", "wlan0", "show"])
            } else {
                None
            };
            parse_iwctl_wifi(&dev_out, station_out.as_deref())
        }
        None => RadioState::default(),
    };
    let bt = run_capture("bluetoothctl", &["show"])
        .as_deref()
        .map(parse_bluetoothctl)
        .unwrap_or_default();
    // DND is managed natively by Sway Island's built-in notification server (no dunst).
    let dnd_paused = None;
    let (recording, recording_secs) = check_recording_detail();

    SystemSnapshot {
        sink,
        source,
        brightness_pct,
        power_profile,
        wifi,
        bt,
        dnd_paused,
        recording,
        recording_secs,
    }
}

pub fn set_sink_volume(pct: u8) -> Result<(), String> {
    let clamped = pct.min(100);
    let status = Command::new("wpctl")
        .args(["set-volume", "@DEFAULT_AUDIO_SINK@", &format!("{clamped}%")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| format!("wpctl failed: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("Failed to set speaker volume".to_string())
    }
}

pub fn toggle_sink_mute() -> Result<(), String> {
    let status = Command::new("wpctl")
        .args(["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| format!("wpctl failed: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("Failed to toggle speaker mute".to_string())
    }
}

pub fn toggle_source_mute() -> Result<(), String> {
    let status = Command::new("wpctl")
        .args(["set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| format!("wpctl failed: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("No microphone available".to_string())
    }
}

pub fn set_brightness(pct: u8) -> Result<(), String> {
    let clamped = pct.clamp(1, 100);
    let status = Command::new("brightnessctl")
        .args(["set", &format!("{clamped}%")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| format!("brightnessctl failed: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("Failed to set brightness".to_string())
    }
}

pub fn toggle_wifi(enable: bool) -> Result<(), String> {
    let state = if enable { "on" } else { "off" };
    let status = Command::new("iwctl")
        .args(["device", "wlan0", "set-property", "Powered", state])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| format!("iwctl failed: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("Failed to turn Wi-Fi {state}"))
    }
}

pub fn toggle_bt(enable: bool) -> Result<(), String> {
    let state = if enable { "on" } else { "off" };
    let status = Command::new("bluetoothctl")
        .args(["power", state])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| format!("bluetoothctl failed: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("Failed to turn Bluetooth {state}"))
    }
}

pub fn set_power_profile(profile: PowerProfile) -> Result<PowerProfile, String> {
    let arg = profile
        .tlp_arg()
        .ok_or_else(|| "Unsupported power profile".to_string())?;

    let sudo_ok = Command::new("sudo")
        .args(["-n", "tlp", arg])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());

    let applied = if sudo_ok {
        true
    } else {
        Command::new("pkexec")
            .args(["tlp", arg])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };

    if !applied {
        return Err("Power mode switch cancelled or failed".to_string());
    }

    let _ = Command::new("pkill")
        .args(["-RTMIN+8", "waybar"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    Ok(profile)
}

pub fn set_dunst_paused(paused: bool) -> Result<(), String> {
    let val = if paused { "true" } else { "false" };
    let status = Command::new("dunstctl")
        .args(["set-paused", val])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| format!("dunstctl failed: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("Failed to update Do Not Disturb".to_string())
    }
}

pub fn run_recording_script(mode: RecordMode, audio: bool) -> Result<Child, String> {
    let home = std::env::var_os("HOME").ok_or_else(|| "HOME not set".to_string())?;
    let script = Path::new(&home).join(".local/bin/screenrecord.sh");
    let mut cmd = Command::new(script);
    cmd.arg(match mode {
        RecordMode::Full => "full",
        RecordMode::Region => "region",
    });
    if audio {
        cmd.arg("--audio");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("Failed to run screenrecord.sh: {err}"))
}

pub fn spawn_power_action(action: &str) -> Result<(), String> {
    let mut cmd = match action {
        "lock" => {
            let mut c = Command::new("swaylock");
            c.arg("-f");
            c
        }
        "logout" => {
            let mut c = Command::new("swaymsg");
            c.arg("exit");
            c
        }
        "reboot" => {
            let mut c = Command::new("systemctl");
            c.arg("reboot");
            c
        }
        "shutdown" => {
            let mut c = Command::new("systemctl");
            c.arg("poweroff");
            c
        }
        _ => return Err(format!("Unknown power action: {action}")),
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("Failed to run {action}: {err}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_wpctl_volume_variants() {
        assert_eq!(
            parse_wpctl_volume("Volume: 0.78\n"),
            Some(VolumeState {
                percent: 78,
                muted: false
            })
        );
        assert_eq!(
            parse_wpctl_volume("Volume: 0.45 [MUTED]\n"),
            Some(VolumeState {
                percent: 45,
                muted: true
            })
        );
        assert_eq!(
            parse_wpctl_volume("Volume: 1.25\n"),
            Some(VolumeState {
                percent: 100,
                muted: false
            })
        );
        assert_eq!(
            parse_wpctl_volume("Translate ID error: '-1' is not a valid ID\n"),
            None
        );
    }

    #[test]
    fn test_parse_brightnessctl_machine_output() {
        assert_eq!(
            parse_brightnessctl("intel_backlight,backlight,2688,14%,19200\n"),
            Some(14)
        );
        assert_eq!(parse_brightnessctl("bad output"), None);
    }

    #[test]
    fn test_parse_tlp_profile_v111_and_legacy() {
        assert_eq!(
            parse_tlp_profile("TLP profile    = balanced/BAL\nPower source   = battery\n"),
            PowerProfile::Balanced
        );
        assert_eq!(
            parse_tlp_profile("TLP profile    = performance/PRF\n"),
            PowerProfile::Performance
        );
        assert_eq!(
            parse_tlp_profile("TLP profile    = power-saver/SAV\n"),
            PowerProfile::PowerSaver
        );
        assert_eq!(parse_tlp_profile("TLP profile = AC\n"), PowerProfile::Performance);
        assert_eq!(parse_tlp_profile("TLP profile = BAT\n"), PowerProfile::PowerSaver);
        assert_eq!(parse_tlp_profile("something else\n"), PowerProfile::Unknown);
    }

    #[test]
    fn test_tlp_profile_args_match_tlp_111() {
        assert_eq!(PowerProfile::Performance.tlp_arg(), Some("performance"));
        assert_eq!(PowerProfile::Balanced.tlp_arg(), Some("balanced"));
        assert_eq!(PowerProfile::PowerSaver.tlp_arg(), Some("power-saver"));
        assert_eq!(PowerProfile::Unknown.tlp_arg(), None);
    }

    #[test]
    fn test_parse_iwctl_wifi_states() {
        let dev_on = "\x1b[90mDevice: wlan0\x1b[0m\n  Powered              on\n";
        let station_connected =
            "\x1b[90mStation: wlan0\x1b[0m\n  State                connected\n  Connected network    Redmi 10\n  RSSI                 -72 dBm\n";
        assert_eq!(
            parse_iwctl_wifi(dev_on, Some(station_connected)),
            RadioState {
                powered: true,
                connected_label: Some("Redmi 10".to_string()),
                signal_bars: Some(2),
            }
        );

        let dev_off = "  Powered              off\n";
        assert_eq!(
            parse_iwctl_wifi(dev_off, Some(station_connected)),
            RadioState {
                powered: false,
                connected_label: None,
                signal_bars: None,
            }
        );
    }

    #[test]
    fn test_parse_bluetoothctl_states() {
        assert!(parse_bluetoothctl("Controller AA:BB\n\tPowered: yes\n").powered);
        assert!(!parse_bluetoothctl("Controller AA:BB\n\tPowered: no\n").powered);
    }

    #[test]
    fn test_format_elapsed_mm_ss() {
        assert_eq!(format_elapsed_mm_ss(0), "00:00");
        assert_eq!(format_elapsed_mm_ss(75), "01:15");
        assert_eq!(format_elapsed_mm_ss(3661), "61:01");
    }

    #[test]
    fn test_is_coffee_cmdline() {
        let ok: Vec<String> = [
            "/usr/bin/systemd-inhibit",
            "--what=idle",
            "--who=dynamusic",
            "--why=Coffee mode",
            "sleep",
            "infinity",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert!(is_coffee_cmdline(&ok));

        let other: Vec<String> = ["systemd-inhibit", "--who=other", "--why=Coffee mode"]
            .into_iter()
            .map(String::from)
            .collect();
        assert!(!is_coffee_cmdline(&other));
        assert!(!is_coffee_cmdline(&[]));
    }
}
