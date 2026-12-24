use crate::ipc::RecordMode;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime};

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
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SystemSnapshot {
    pub sink: Option<VolumeState>,
    pub source: Option<VolumeState>,
    pub brightness_pct: Option<u8>,
    pub power_profile: PowerProfile,
    pub wifi: RadioState,
    pub bt: RadioState,
    pub recording: bool,
    pub recording_paused: bool,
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
                }
            }
        }
    }

    RadioState {
        powered,
        connected_label,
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
    }
}

fn strip_ansi(input: &str) -> String {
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

    pub fn is_enabled(&mut self) -> bool {
        if let Some(child) = self.child.as_mut() {
            match child.try_wait() {
                Ok(None) => return true,
                Ok(Some(_)) | Err(_) => {
                    self.child = None;
                }
            }
        }
        false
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
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for CoffeeInhibitor {
    fn drop(&mut self) {
        self.stop();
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

pub fn parse_proc_is_stopped(stat_contents: &str) -> bool {
    let Some((_, after_comm)) = stat_contents.rsplit_once(") ") else {
        return false;
    };
    matches!(after_comm.chars().next(), Some('T' | 't'))
}

fn find_recording_pid() -> Option<u32> {
    let out = run_capture("pgrep", &["-x", "wl-screenrec"])?;
    out.lines().next()?.trim().parse().ok()
}

pub fn check_recording_detail() -> (bool, bool, u64) {
    let Some(pid) = find_recording_pid() else {
        return (false, false, 0);
    };
    let paused = std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .map(|s| parse_proc_is_stopped(&s))
        .unwrap_or(false);
    let secs = std::fs::metadata(Path::new(RECORDING_STATE_FILE))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|mtime| SystemTime::now().duration_since(mtime).ok())
        .map(|d: Duration| d.as_secs())
        .unwrap_or(0);
    (true, paused, secs)
}

pub fn toggle_recording_pause() -> Result<bool, String> {
    let Some(pid) = find_recording_pid() else {
        return Err("No active recording".to_string());
    };
    let paused = std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .map(|s| parse_proc_is_stopped(&s))
        .unwrap_or(false);
    let sig = if paused { "-CONT" } else { "-STOP" };
    let status = Command::new("kill")
        .args([sig, &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| format!("Failed to signal wl-screenrec: {err}"))?;
    if status.success() {
        Ok(!paused)
    } else {
        Err("Failed to toggle recording pause".to_string())
    }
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
    let (recording, recording_paused, recording_secs) = check_recording_detail();

    SystemSnapshot {
        sink,
        source,
        brightness_pct,
        power_profile,
        wifi,
        bt,
        recording,
        recording_paused,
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
            "\x1b[90mStation: wlan0\x1b[0m\n  State                connected\n  Connected network    Redmi 10\n";
        assert_eq!(
            parse_iwctl_wifi(dev_on, Some(station_connected)),
            RadioState {
                powered: true,
                connected_label: Some("Redmi 10".to_string())
            }
        );

        let dev_off = "  Powered              off\n";
        assert_eq!(
            parse_iwctl_wifi(dev_off, Some(station_connected)),
            RadioState {
                powered: false,
                connected_label: None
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
    fn test_parse_proc_is_stopped() {
        assert!(!parse_proc_is_stopped("1234 (wl-screenrec) S 1 1234"));
        assert!(parse_proc_is_stopped("1234 (wl-screenrec) T 1 1234"));
        assert!(parse_proc_is_stopped("1234 (my (app)) t 1 1234"));
        assert!(!parse_proc_is_stopped("malformed"));
    }
}
