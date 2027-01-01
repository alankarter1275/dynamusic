//! Reusable system controls backend for Island v2.
//!
//! Covers everything `impala` (Wi-Fi via `iwctl`), `bluetui` (Bluetooth via
//! `bluetoothctl`), `wiremix` (PipeWire/PulseAudio outputs, inputs, and per-app
//! sliders via `pactl -f json`), and Display / Night Light (`swaymsg` +
//! `wlsunset`) need. Kept UI-agnostic so it plugs straight into the upcoming
//! single-pill design with zero wasted work.

use crate::system::strip_ansi;
use serde_json::Value;
use std::collections::HashSet;
use std::process::{Child, Command, Stdio};

pub const DEFAULT_WIFI_IFACE: &str = "wlan0";
pub const NIGHT_LIGHT_MIN_K: u32 = 1500;
pub const NIGHT_LIGHT_MAX_K: u32 = 6500;
pub const NIGHT_LIGHT_DEFAULT_K: u32 = 3700;

fn run_capture(program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("{program} failed to run: {err}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("{program} exited with {}", out.status)
        } else {
            stderr
        });
    }
    String::from_utf8(out.stdout).map_err(|err| format!("{program} returned non-UTF-8: {err}"))
}

fn run_ok(program: &str, args: &[&str]) -> Result<(), String> {
    run_capture(program, args).map(|_| ())
}

// ============================================================================
// Wi-Fi (`iwctl` — replaces `impala`)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiNetwork {
    pub ssid: String,
    pub security: String,
    pub signal_bars: u8,
    pub connected: bool,
    pub saved: bool,
}

pub fn parse_iwctl_known_networks(output: &str) -> HashSet<String> {
    let mut known = HashSet::new();
    let mut saw_rule = false;
    for raw in output.lines() {
        let line = strip_ansi(raw);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.chars().all(|c| c == '-') {
            saw_rule = true;
            continue;
        }
        if !saw_rule {
            continue;
        }
        // Known-network rows have: "<SSID>   <security>   [hidden]   <Last connected>"
        // Split on runs of 2+ spaces so SSIDs with single spaces stay intact.
        let cols = split_columns(trimmed);
        if let Some(ssid) = cols.first() {
            if !ssid.is_empty() && *ssid != "Name" {
                known.insert((*ssid).to_string());
            }
        }
    }
    known
}

pub fn parse_iwctl_networks(output: &str, known_ssids: &HashSet<String>) -> Vec<WifiNetwork> {
    let mut networks = Vec::new();
    let mut saw_rule = false;

    for raw in output.lines() {
        let line = strip_ansi(raw);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.chars().all(|c| c == '-') {
            saw_rule = true;
            continue;
        }
        if !saw_rule {
            continue;
        }

        let (connected, body) = if let Some(rest) = trimmed.strip_prefix('>') {
            (true, rest.trim())
        } else {
            (false, trimmed)
        };

        let cols = split_columns(body);
        if cols.len() < 3 {
            continue;
        }
        let signal_col = cols[cols.len() - 1];
        let security = cols[cols.len() - 2];
        let ssid = cols[..cols.len() - 2].join("  ");
        if ssid.is_empty() || ssid == "Network name" {
            continue;
        }

        let signal_bars = signal_col.chars().filter(|&c| c == '*').count().min(4) as u8;
        let saved = connected || known_ssids.contains(&ssid);

        networks.push(WifiNetwork {
            ssid,
            security: security.to_string(),
            signal_bars,
            connected,
            saved,
        });
    }

    // Connected first, then saved, then strongest signal, then alphabetical.
    networks.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| b.saved.cmp(&a.saved))
            .then_with(|| b.signal_bars.cmp(&a.signal_bars))
            .then_with(|| a.ssid.to_ascii_lowercase().cmp(&b.ssid.to_ascii_lowercase()))
    });

    networks
}

fn split_columns(line: &str) -> Vec<&str> {
    let mut cols = Vec::new();
    let mut start: Option<usize> = None;
    let mut space_run = 0usize;
    let bytes = line.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b' ' {
            if start.is_some() {
                space_run += 1;
                if space_run >= 2 {
                    let end = i + 1 - space_run;
                    if let Some(s) = start.take() {
                        let piece = line[s..end].trim();
                        if !piece.is_empty() {
                            cols.push(piece);
                        }
                    }
                    while i < bytes.len() && bytes[i] == b' ' {
                        i += 1;
                    }
                    space_run = 0;
                    continue;
                }
            }
        } else {
            if start.is_none() {
                start = Some(i);
            }
            space_run = 0;
        }
        i += 1;
    }

    if let Some(s) = start {
        let piece = line[s..].trim();
        if !piece.is_empty() {
            cols.push(piece);
        }
    }
    cols
}

pub fn wifi_list_networks(iface: &str) -> Result<Vec<WifiNetwork>, String> {
    let known = run_capture("iwctl", &["known-networks", "list"])
        .map(|out| parse_iwctl_known_networks(&out))
        .unwrap_or_default();
    let out = run_capture("iwctl", &["station", iface, "get-networks"])?;
    Ok(parse_iwctl_networks(&out, &known))
}

pub fn wifi_scan(iface: &str) -> Result<(), String> {
    run_ok("iwctl", &["station", iface, "scan"])
}

pub fn wifi_connect(iface: &str, ssid: &str, passphrase: Option<&str>) -> Result<(), String> {
    if ssid.trim().is_empty() {
        return Err("Network name cannot be empty".to_string());
    }
    if let Some(pw) = passphrase {
        run_ok("iwctl", &["--passphrase", pw, "station", iface, "connect", ssid])
    } else {
        run_ok("iwctl", &["station", iface, "connect", ssid])
    }
}

pub fn wifi_disconnect(iface: &str) -> Result<(), String> {
    run_ok("iwctl", &["station", iface, "disconnect"])
}

pub fn wifi_forget(ssid: &str) -> Result<(), String> {
    if ssid.trim().is_empty() {
        return Err("Network name cannot be empty".to_string());
    }
    run_ok("iwctl", &["known-networks", ssid, "forget"])
}

// ============================================================================
// Bluetooth (`bluetoothctl` — replaces `bluetui`)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BtDevice {
    pub mac: String,
    pub name: String,
    pub icon: Option<String>,
    pub paired: bool,
    pub trusted: bool,
    pub connected: bool,
    pub battery_pct: Option<u8>,
}

pub fn parse_bt_device_list(output: &str) -> Vec<(String, String)> {
    let mut devices = Vec::new();
    for raw in output.lines() {
        let line = strip_ansi(raw);
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("Device ") else {
            continue;
        };
        let mut parts = rest.splitn(2, ' ');
        let Some(mac) = parts.next() else {
            continue;
        };
        let name = parts.next().unwrap_or(mac).trim();
        if !mac.is_empty() && mac.contains(':') {
            devices.push((mac.to_string(), name.to_string()));
        }
    }
    devices
}

pub fn parse_bt_device_info(mac: &str, output: &str) -> BtDevice {
    let mut name: Option<String> = None;
    let mut alias: Option<String> = None;
    let mut icon: Option<String> = None;
    let mut paired = false;
    let mut trusted = false;
    let mut connected = false;
    let mut battery_pct = None;

    for raw in output.lines() {
        let line = strip_ansi(raw);
        let trimmed = line.trim();
        if let Some(v) = trimmed.strip_prefix("Name:") {
            name = Some(v.trim().to_string());
        } else if let Some(v) = trimmed.strip_prefix("Alias:") {
            alias = Some(v.trim().to_string());
        } else if let Some(v) = trimmed.strip_prefix("Icon:") {
            icon = Some(v.trim().to_string());
        } else if let Some(v) = trimmed.strip_prefix("Paired:") {
            paired = v.trim().eq_ignore_ascii_case("yes");
        } else if let Some(v) = trimmed.strip_prefix("Trusted:") {
            trusted = v.trim().eq_ignore_ascii_case("yes");
        } else if let Some(v) = trimmed.strip_prefix("Connected:") {
            connected = v.trim().eq_ignore_ascii_case("yes");
        } else if let Some(v) = trimmed.strip_prefix("Battery Percentage:") {
            // Format: "0x5a (90)"
            if let Some(paren) = v.split('(').nth(1) {
                if let Some(num) = paren.split(')').next() {
                    if let Ok(pct) = num.trim().parse::<u8>() {
                        battery_pct = Some(pct.min(100));
                    }
                }
            }
        }
    }

    BtDevice {
        mac: mac.to_string(),
        name: alias.or(name).unwrap_or_else(|| mac.to_string()),
        icon,
        paired,
        trusted,
        connected,
        battery_pct,
    }
}

pub fn bt_list_devices() -> Result<Vec<BtDevice>, String> {
    let raw = run_capture("bluetoothctl", &["devices"])?;
    let mut devices = Vec::new();
    for (mac, fallback_name) in parse_bt_device_list(&raw) {
        let mut dev = match run_capture("bluetoothctl", &["info", &mac]) {
            Ok(info) => parse_bt_device_info(&mac, &info),
            Err(_) => BtDevice {
                mac: mac.clone(),
                name: fallback_name.clone(),
                icon: None,
                paired: false,
                trusted: false,
                connected: false,
                battery_pct: None,
            },
        };
        if dev.name.is_empty() {
            dev.name = fallback_name;
        }
        devices.push(dev);
    }

    devices.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| b.paired.cmp(&a.paired))
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    Ok(devices)
}

pub fn bt_scan(timeout_secs: u64) -> Result<(), String> {
    let secs = timeout_secs.clamp(2, 15).to_string();
    run_ok("bluetoothctl", &["--timeout", &secs, "scan", "on"])
}

pub fn bt_connect(mac: &str) -> Result<(), String> {
    validate_mac(mac)?;
    run_ok("bluetoothctl", &["connect", mac])
}

pub fn bt_disconnect(mac: &str) -> Result<(), String> {
    validate_mac(mac)?;
    run_ok("bluetoothctl", &["disconnect", mac])
}

pub fn bt_pair_and_trust(mac: &str) -> Result<(), String> {
    validate_mac(mac)?;
    run_ok("bluetoothctl", &["pair", mac])?;
    let _ = run_ok("bluetoothctl", &["trust", mac]);
    Ok(())
}

pub fn bt_remove(mac: &str) -> Result<(), String> {
    validate_mac(mac)?;
    run_ok("bluetoothctl", &["remove", mac])
}

fn validate_mac(mac: &str) -> Result<(), String> {
    let parts: Vec<&str> = mac.split(':').collect();
    if parts.len() != 6
        || !parts
            .iter()
            .all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()))
    {
        return Err(format!("Invalid Bluetooth address: {mac}"));
    }
    Ok(())
}

// ============================================================================
// Audio (`pactl -f json` — replaces `wiremix`)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDevice {
    pub index: u32,
    pub name: String,
    pub description: String,
    pub volume_pct: u8,
    pub muted: bool,
    pub is_default: bool,
    pub active_port: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioAppStream {
    pub index: u32,
    pub name: String,
    pub volume_pct: u8,
    pub muted: bool,
    pub sink_index: Option<u32>,
}

fn parse_pactl_volume_pct(obj: &Value) -> u8 {
    let Some(map) = obj.get("volume").and_then(|v| v.as_object()) else {
        return 0;
    };
    let mut sum = 0u64;
    let mut count = 0u64;
    for ch in map.values() {
        if let Some(pct_str) = ch.get("value_percent").and_then(|v| v.as_str()) {
            if let Ok(pct) = pct_str.trim_end_matches('%').trim().parse::<u64>() {
                sum += pct;
                count += 1;
            }
        }
    }
    if count == 0 {
        0
    } else {
        ((sum + count / 2) / count).min(150) as u8
    }
}

fn parse_pactl_devices(json: &str, default_name: &str, skip_monitors: bool) -> Result<Vec<AudioDevice>, String> {
    let arr: Vec<Value> =
        serde_json::from_str(json).map_err(|err| format!("Failed to parse pactl JSON: {err}"))?;
    let mut out = Vec::new();
    for item in arr {
        let name = item
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if name.is_empty() || (skip_monitors && name.ends_with(".monitor")) {
            continue;
        }
        let index = item.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let description = item
            .get("description")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&name)
            .to_string();
        let muted = item.get("mute").and_then(|v| v.as_bool()).unwrap_or(false);
        let volume_pct = parse_pactl_volume_pct(&item);
        let active_port = item
            .get("active_port")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let is_default = !default_name.is_empty() && name == default_name;

        out.push(AudioDevice {
            index,
            name,
            description,
            volume_pct,
            muted,
            is_default,
            active_port,
        });
    }
    Ok(out)
}

pub fn parse_pactl_sinks(json: &str, default_sink: &str) -> Result<Vec<AudioDevice>, String> {
    parse_pactl_devices(json, default_sink, false)
}

pub fn parse_pactl_sources(json: &str, default_source: &str) -> Result<Vec<AudioDevice>, String> {
    parse_pactl_devices(json, default_source, true)
}

pub fn parse_pactl_sink_inputs(json: &str) -> Result<Vec<AudioAppStream>, String> {
    let arr: Vec<Value> =
        serde_json::from_str(json).map_err(|err| format!("Failed to parse pactl JSON: {err}"))?;
    let mut out = Vec::new();
    for item in arr {
        let index = item.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let props = item.get("properties");
        let name = props
            .and_then(|p| p.get("application.name"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                props
                    .and_then(|p| p.get("media.name"))
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                props
                    .and_then(|p| p.get("node.name"))
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("App")
            .to_string();
        let volume_pct = parse_pactl_volume_pct(&item);
        let muted = item.get("mute").and_then(|v| v.as_bool()).unwrap_or(false);
        let sink_index = item.get("sink").and_then(|v| v.as_u64()).map(|n| n as u32);
        out.push(AudioAppStream {
            index,
            name,
            volume_pct,
            muted,
            sink_index,
        });
    }
    Ok(out)
}

pub fn audio_list_sinks() -> Result<Vec<AudioDevice>, String> {
    let default_sink = run_capture("pactl", &["get-default-sink"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let json = run_capture("pactl", &["-f", "json", "list", "sinks"])?;
    parse_pactl_sinks(&json, &default_sink)
}

pub fn audio_list_sources() -> Result<Vec<AudioDevice>, String> {
    let default_source = run_capture("pactl", &["get-default-source"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let json = run_capture("pactl", &["-f", "json", "list", "sources"])?;
    parse_pactl_sources(&json, &default_source)
}

pub fn audio_list_app_streams() -> Result<Vec<AudioAppStream>, String> {
    let json = run_capture("pactl", &["-f", "json", "list", "sink-inputs"])?;
    parse_pactl_sink_inputs(&json)
}

pub fn audio_set_default_sink(name: &str) -> Result<(), String> {
    run_ok("pactl", &["set-default-sink", name])
}

pub fn audio_set_default_source(name: &str) -> Result<(), String> {
    run_ok("pactl", &["set-default-source", name])
}

pub fn audio_set_sink_volume(name: &str, pct: u8) -> Result<(), String> {
    let vol = format!("{}%", pct.min(100));
    run_ok("pactl", &["set-sink-volume", name, &vol])
}

pub fn audio_set_sink_mute(name: &str, mute: bool) -> Result<(), String> {
    run_ok("pactl", &["set-sink-mute", name, if mute { "1" } else { "0" }])
}

pub fn audio_set_source_volume(name: &str, pct: u8) -> Result<(), String> {
    let vol = format!("{}%", pct.min(100));
    run_ok("pactl", &["set-source-volume", name, &vol])
}

pub fn audio_set_source_mute(name: &str, mute: bool) -> Result<(), String> {
    run_ok(
        "pactl",
        &["set-source-mute", name, if mute { "1" } else { "0" }],
    )
}

pub fn audio_set_app_volume(index: u32, pct: u8) -> Result<(), String> {
    let idx = index.to_string();
    let vol = format!("{}%", pct.min(100));
    run_ok("pactl", &["set-sink-input-volume", &idx, &vol])
}

pub fn audio_set_app_mute(index: u32, mute: bool) -> Result<(), String> {
    let idx = index.to_string();
    run_ok(
        "pactl",
        &["set-sink-input-mute", &idx, if mute { "1" } else { "0" }],
    )
}

// ============================================================================
// Display & Night Light (`swaymsg` + `wlsunset`)
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct DisplayOutput {
    pub name: String,
    pub active: bool,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
    pub scale: f64,
}

pub fn parse_sway_outputs(json: &str) -> Result<Vec<DisplayOutput>, String> {
    let arr: Vec<Value> =
        serde_json::from_str(json).map_err(|err| format!("Failed to parse sway outputs: {err}"))?;
    let mut out = Vec::new();
    for item in arr {
        let name = item
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if name.is_empty() {
            continue;
        }
        let active = item.get("active").and_then(|v| v.as_bool()).unwrap_or(false);
        let scale = item.get("scale").and_then(|v| v.as_f64()).unwrap_or(1.0);
        let mode = item.get("current_mode");
        let width = mode
            .and_then(|m| m.get("width"))
            .and_then(|v| v.as_u64())
            .or_else(|| {
                item.get("rect")
                    .and_then(|r| r.get("width"))
                    .and_then(|v| v.as_u64())
            })
            .unwrap_or(0) as u32;
        let height = mode
            .and_then(|m| m.get("height"))
            .and_then(|v| v.as_u64())
            .or_else(|| {
                item.get("rect")
                    .and_then(|r| r.get("height"))
                    .and_then(|v| v.as_u64())
            })
            .unwrap_or(0) as u32;
        let refresh_mhz = mode
            .and_then(|m| m.get("refresh"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let refresh_hz = ((refresh_mhz + 500) / 1000) as u32;

        out.push(DisplayOutput {
            name,
            active,
            width,
            height,
            refresh_hz,
            scale,
        });
    }
    Ok(out)
}

pub fn display_list_outputs() -> Result<Vec<DisplayOutput>, String> {
    let json = run_capture("swaymsg", &["-r", "-t", "get_outputs"])?;
    parse_sway_outputs(&json)
}

pub fn display_set_scale(output_name: &str, scale: f64) -> Result<(), String> {
    if output_name.trim().is_empty() {
        return Err("Display name cannot be empty".to_string());
    }
    if !scale.is_finite() || !(0.5..=3.0).contains(&scale) {
        return Err(format!("Unsupported scale factor: {scale}"));
    }
    let scale_str = format!("{scale:.2}");
    run_ok("swaymsg", &["output", output_name, "scale", &scale_str])
}

pub fn clamp_night_light_temp(temp_k: u32) -> u32 {
    temp_k.clamp(NIGHT_LIGHT_MIN_K, NIGHT_LIGHT_MAX_K.saturating_sub(1))
}

/// Builds `wlsunset` args that hold a constant warmth regardless of clock time
/// (`-t T -T T+1` locks both day and night endpoints within 1K of each other).
pub fn build_wlsunset_args(temp_k: u32, output: Option<&str>) -> Vec<String> {
    let low = clamp_night_light_temp(temp_k);
    let high = low.saturating_add(1);
    let mut args = vec!["-t".to_string(), low.to_string(), "-T".to_string(), high.to_string()];
    if let Some(out) = output.filter(|s| !s.trim().is_empty()) {
        args.push("-o".to_string());
        args.push(out.to_string());
    }
    args
}

fn parse_wlsunset_cmdline(args: &[String]) -> Option<Option<u32>> {
    let bin = args.first()?;
    let base = bin.rsplit('/').next().unwrap_or(bin.as_str());
    if base != "wlsunset" {
        return None;
    }
    let mut temp = None;
    let mut i = 1;
    while i < args.len() {
        if args[i] == "-t" {
            if let Some(val) = args.get(i + 1).and_then(|s| s.parse::<u32>().ok()) {
                temp = Some(clamp_night_light_temp(val));
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    Some(temp)
}

fn find_wlsunset_processes() -> Vec<(u32, Option<u32>)> {
    crate::system::iter_proc_cmdlines()
        .into_iter()
        .filter_map(|(pid, args)| parse_wlsunset_cmdline(&args).map(|t| (pid, t)))
        .collect()
}

pub struct NightLightController {
    child: Option<Child>,
    temp_k: u32,
}

impl Default for NightLightController {
    fn default() -> Self {
        Self::new()
    }
}

impl NightLightController {
    pub fn new() -> Self {
        Self {
            child: None,
            temp_k: NIGHT_LIGHT_DEFAULT_K,
        }
    }

    pub fn temp_k(&self) -> u32 {
        self.temp_k
    }

    /// Adopts an already-running `wlsunset` process (for example across a
    /// `dynamusic` reload) and pulls its `-t` temperature into `self.temp_k`.
    pub fn adopt_existing(&mut self) -> bool {
        let procs = find_wlsunset_processes();
        if let Some((_, temp)) = procs.first() {
            if let Some(t) = temp {
                self.temp_k = clamp_night_light_temp(*t);
            }
            return true;
        }
        false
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
        !find_wlsunset_processes().is_empty()
    }

    pub fn set_enabled(&mut self, enable: bool) -> Result<bool, String> {
        if enable {
            if self.is_enabled() {
                return Ok(true);
            }
            self.spawn_current()
        } else {
            self.stop();
            Ok(false)
        }
    }

    pub fn set_temp(&mut self, temp_k: u32) -> Result<(), String> {
        self.temp_k = clamp_night_light_temp(temp_k);
        if self.is_enabled() {
            self.stop();
            self.spawn_current()?;
        }
        Ok(())
    }

    fn spawn_current(&mut self) -> Result<bool, String> {
        let args = build_wlsunset_args(self.temp_k, None);
        let child = Command::new("wlsunset")
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| format!("Failed to start wlsunset: {err}"))?;
        self.child = Some(child);
        Ok(true)
    }

    pub fn stop(&mut self) {
        let mut pids: Vec<u32> = find_wlsunset_processes()
            .into_iter()
            .map(|(pid, _)| pid)
            .collect();
        if let Some(child) = self.child.as_ref() {
            let pid = child.id();
            if !pids.contains(&pid) {
                pids.push(pid);
            }
        }
        crate::system::terminate_pids_graceful(&pids);
        if let Some(mut child) = self.child.take() {
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_iwctl_known_and_available_networks() {
        let known_raw = "\
\x1b[90m                                 Known Networks                                \x1b[0m
--------------------------------------------------------------------------------
  Name                              Security     Hidden     Last connected     
--------------------------------------------------------------------------------
  Redmi 10                          psk                     Dec 24,  3:02 PM     
  moto g54 5G                       psk                     Dec 22, 12:35 AM     
";
        let known = parse_iwctl_known_networks(known_raw);
        assert!(known.contains("Redmi 10"));
        assert!(known.contains("moto g54 5G"));
        assert_eq!(known.len(), 2);

        let avail_raw = "\
                               Available networks                              
--------------------------------------------------------------------------------
      Network name                      Security            Signal
--------------------------------------------------------------------------------
  >   Redmi 10                          psk                 ****    
      Samsung Fridge_E50AJTRA111N       psk                 **      
      moto g54 5G                       psk                 ***     
      Open Cafe                         open                ****    
";
        let nets = parse_iwctl_networks(avail_raw, &known);
        assert_eq!(nets.len(), 4);
        assert_eq!(nets[0].ssid, "Redmi 10");
        assert!(nets[0].connected && nets[0].saved && nets[0].signal_bars == 4);
        assert_eq!(nets[1].ssid, "moto g54 5G");
        assert!(!nets[1].connected && nets[1].saved && nets[1].signal_bars == 3);
        assert_eq!(nets[2].ssid, "Open Cafe");
        assert!(!nets[2].saved && nets[2].security == "open" && nets[2].signal_bars == 4);
        assert_eq!(nets[3].ssid, "Samsung Fridge_E50AJTRA111N");
        assert_eq!(nets[3].signal_bars, 2);
    }

    #[test]
    fn test_parse_bt_device_list_and_info() {
        let list = "\
Device C7:39:6A:D7:41:D7 Ux-666 Pro
Device AA:BB:CC:DD:EE:FF AirPods Pro
noise line
";
        let parsed = parse_bt_device_list(list);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0], ("C7:39:6A:D7:41:D7".into(), "Ux-666 Pro".into()));

        let info = "\
Device C7:39:6A:D7:41:D7 (public)
\tName: Ux-666 Pro
\tAlias: Ux-666 Pro
\tIcon: audio-headset
\tPaired: yes
\tTrusted: yes
\tConnected: no
\tBattery Percentage: 0x50 (80)
";
        let dev = parse_bt_device_info("C7:39:6A:D7:41:D7", info);
        assert_eq!(dev.name, "Ux-666 Pro");
        assert_eq!(dev.icon.as_deref(), Some("audio-headset"));
        assert!(dev.paired && dev.trusted && !dev.connected);
        assert_eq!(dev.battery_pct, Some(80));
        assert!(validate_mac("C7:39:6A:D7:41:D7").is_ok());
        assert!(validate_mac("not-a-mac").is_err());
    }

    #[test]
    fn test_parse_pactl_sinks_sources_and_apps() {
        let sinks_json = r#"[
          {
            "index": 55,
            "name": "alsa_output.pci-0000_00_0e.0.analog-stereo",
            "description": "Built-in Audio Analog Stereo",
            "mute": false,
            "active_port": "analog-output-speaker",
            "volume": {
              "front-left": {"value_percent": "79%"},
              "front-right": {"value_percent": "79%"}
            }
          }
        ]"#;
        let sinks =
            parse_pactl_sinks(sinks_json, "alsa_output.pci-0000_00_0e.0.analog-stereo").unwrap();
        assert_eq!(sinks.len(), 1);
        assert!(sinks[0].is_default);
        assert_eq!(sinks[0].volume_pct, 79);
        assert_eq!(sinks[0].active_port.as_deref(), Some("analog-output-speaker"));

        let sources_json = r#"[
          {"index": 55, "name": "alsa_output.analog.monitor", "description": "Monitor", "mute": false, "volume": {"front-left": {"value_percent": "100%"}}},
          {"index": 56, "name": "alsa_input.analog", "description": "Internal Mic", "mute": true, "volume": {"front-left": {"value_percent": "65%"}}}
        ]"#;
        let sources = parse_pactl_sources(sources_json, "alsa_input.analog").unwrap();
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].description, "Internal Mic");
        assert!(sources[0].muted && sources[0].is_default && sources[0].volume_pct == 65);

        let inputs_json = r#"[
          {
            "index": 91,
            "sink": 55,
            "mute": false,
            "volume": {"front-left": {"value_percent": "42%"}},
            "properties": {"application.name": "Firefox", "media.name": "YouTube"}
          }
        ]"#;
        let apps = parse_pactl_sink_inputs(inputs_json).unwrap();
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].name, "Firefox");
        assert_eq!(apps[0].volume_pct, 42);
        assert_eq!(apps[0].sink_index, Some(55));
    }

    #[test]
    fn test_parse_sway_outputs_and_wlsunset_args() {
        let json = r#"[
          {
            "name": "eDP-1",
            "active": true,
            "scale": 1.0,
            "current_mode": {"width": 1366, "height": 768, "refresh": 59973}
          }
        ]"#;
        let outputs = parse_sway_outputs(json).unwrap();
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0].name, "eDP-1");
        assert_eq!(outputs[0].width, 1366);
        assert_eq!(outputs[0].height, 768);
        assert_eq!(outputs[0].refresh_hz, 60);
        assert!((outputs[0].scale - 1.0).abs() < f64::EPSILON);

        assert_eq!(
            build_wlsunset_args(3700, None),
            vec!["-t", "3700", "-T", "3701"]
        );
        assert_eq!(
            build_wlsunset_args(9000, Some("eDP-1")),
            vec!["-t", "6499", "-T", "6500", "-o", "eDP-1"]
        );
        assert_eq!(
            build_wlsunset_args(500, None),
            vec!["-t", "1500", "-T", "1501"]
        );
    }

    #[test]
    fn test_display_set_scale_validation() {
        assert!(display_set_scale("", 1.0).is_err());
        assert!(display_set_scale("eDP-1", 0.1).is_err());
        assert!(display_set_scale("eDP-1", 5.0).is_err());
        assert!(display_set_scale("eDP-1", f64::NAN).is_err());
    }

    #[test]
    fn test_parse_wlsunset_cmdline() {
        let args: Vec<String> = ["/usr/bin/wlsunset", "-t", "3833", "-T", "3834"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(parse_wlsunset_cmdline(&args), Some(Some(3833)));

        let bare: Vec<String> = ["wlsunset"].into_iter().map(String::from).collect();
        assert_eq!(parse_wlsunset_cmdline(&bare), Some(None));

        let other: Vec<String> = ["swayidle", "-t", "3833"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(parse_wlsunset_cmdline(&other), None);
    }
}
