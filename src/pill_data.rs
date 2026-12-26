//! Lightweight live data helpers for the single Island v2 pill:
//! - Countdown Timer (zero idle threads/CPU)
//! - Sway Workspaces (`swaymsg -r -t get_workspaces` + switcher)
//! - Battery status (`/sys/class/power_supply/BAT*`)

use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

// ============================================================================
// Countdown Timer
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerEvent {
    None,
    Tick,
    Finished,
}

#[derive(Debug, Clone)]
pub struct CountdownTimer {
    total: Duration,
    remaining_paused: Option<Duration>,
    end_at: Option<Instant>,
    last_reported_secs: Option<u64>,
    pub label: String,
}

impl Default for CountdownTimer {
    fn default() -> Self {
        Self::new()
    }
}

impl CountdownTimer {
    pub fn new() -> Self {
        Self {
            total: Duration::ZERO,
            remaining_paused: None,
            end_at: None,
            last_reported_secs: None,
            label: "Timer".to_string(),
        }
    }

    pub fn is_active(&self) -> bool {
        self.end_at.is_some() || self.remaining_paused.is_some()
    }

    pub fn is_running(&self) -> bool {
        self.end_at.is_some()
    }

    pub fn start(&mut self, secs: u64, label: impl Into<String>, now: Instant) {
        let dur = Duration::from_secs(secs.max(1));
        self.total = dur;
        self.remaining_paused = None;
        self.end_at = Some(now + dur);
        self.last_reported_secs = Some(dur.as_secs());
        let lbl = label.into();
        self.label = if lbl.trim().is_empty() {
            "Timer".to_string()
        } else {
            lbl
        };
    }

    pub fn pause(&mut self, now: Instant) {
        if let Some(end) = self.end_at.take() {
            let rem = end.saturating_duration_since(now);
            if rem.is_zero() {
                self.remaining_paused = None;
                self.total = Duration::ZERO;
            } else {
                self.remaining_paused = Some(rem);
            }
        }
    }

    pub fn resume(&mut self, now: Instant) {
        if let Some(rem) = self.remaining_paused.take() {
            self.end_at = Some(now + rem);
        }
    }

    pub fn add_secs(&mut self, secs: u64, now: Instant) {
        let extra = Duration::from_secs(secs);
        if let Some(end) = self.end_at {
            let base = if end > now { end } else { now };
            self.end_at = Some(base + extra);
            self.total += extra;
            self.last_reported_secs = None;
        } else if let Some(rem) = self.remaining_paused {
            self.remaining_paused = Some(rem + extra);
            self.total += extra;
            self.last_reported_secs = None;
        } else {
            self.start(secs, "Timer", now);
        }
    }

    pub fn reset(&mut self) {
        self.total = Duration::ZERO;
        self.remaining_paused = None;
        self.end_at = None;
        self.last_reported_secs = None;
        self.label = "Timer".to_string();
    }

    pub fn remaining_secs(&self, now: Instant) -> u64 {
        if let Some(end) = self.end_at {
            let rem = end.saturating_duration_since(now);
            if rem.is_zero() {
                0
            } else {
                // Ceil to whole second so "04:59" doesn't skip immediately to "04:58".
                rem.as_secs() + u64::from(rem.subsec_nanos() > 0)
            }
        } else if let Some(rem) = self.remaining_paused {
            rem.as_secs() + u64::from(rem.subsec_nanos() > 0)
        } else {
            0
        }
    }

    pub fn progress(&self, now: Instant) -> f64 {
        if self.total.is_zero() {
            return 0.0;
        }
        let rem = self
            .end_at
            .map(|e| e.saturating_duration_since(now))
            .or(self.remaining_paused)
            .unwrap_or(Duration::ZERO);
        let done = self.total.saturating_sub(rem);
        (done.as_secs_f64() / self.total.as_secs_f64()).clamp(0.0, 1.0)
    }

    pub fn tick(&mut self, now: Instant) -> TimerEvent {
        let Some(end) = self.end_at else {
            return TimerEvent::None;
        };
        if now >= end {
            self.reset();
            return TimerEvent::Finished;
        }
        let rem_secs = self.remaining_secs(now);
        if self.last_reported_secs != Some(rem_secs) {
            self.last_reported_secs = Some(rem_secs);
            TimerEvent::Tick
        } else {
            TimerEvent::None
        }
    }
}

pub fn format_timer(secs: u64) -> String {
    let hrs = secs / 3600;
    let mins = (secs % 3600) / 60;
    let rem = secs % 60;
    if hrs > 0 {
        format!("{hrs:02}:{mins:02}:{rem:02}")
    } else {
        format!("{mins:02}:{rem:02}")
    }
}

/// Parses friendly durations like `"5m"`, `"1h30m"`, `"90s"`, `"25"` (minutes).
pub fn parse_duration_secs(input: &str) -> Option<u64> {
    let raw = input.trim().to_ascii_lowercase();
    if raw.is_empty() {
        return None;
    }
    if let Ok(mins) = raw.parse::<u64>() {
        return (mins > 0).then_some(mins.saturating_mul(60));
    }

    let mut total: u64 = 0;
    let mut num_buf = String::new();
    let mut saw_unit = false;

    for ch in raw.chars() {
        if ch.is_ascii_digit() {
            num_buf.push(ch);
        } else if ch.is_ascii_whitespace() {
            continue;
        } else {
            let val: u64 = num_buf.parse().ok()?;
            num_buf.clear();
            let mult = match ch {
                'h' => 3600,
                'm' => 60,
                's' => 1,
                _ => return None,
            };
            total = total.checked_add(val.checked_mul(mult)?)?;
            saw_unit = true;
        }
    }
    if !num_buf.is_empty() {
        return None;
    }
    if saw_unit && total > 0 {
        Some(total)
    } else {
        None
    }
}

// ============================================================================
// Sway Workspaces
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceInfo {
    pub num: i64,
    pub name: String,
    pub focused: bool,
    pub visible: bool,
    pub urgent: bool,
    pub output: String,
}

pub fn parse_sway_workspaces(json: &str) -> Result<Vec<WorkspaceInfo>, String> {
    let arr: Vec<Value> = serde_json::from_str(json)
        .map_err(|err| format!("Failed to parse sway workspaces: {err}"))?;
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
        let num = item.get("num").and_then(|v| v.as_i64()).unwrap_or(0);
        let focused = item.get("focused").and_then(|v| v.as_bool()).unwrap_or(false);
        let visible = item.get("visible").and_then(|v| v.as_bool()).unwrap_or(false);
        let urgent = item.get("urgent").and_then(|v| v.as_bool()).unwrap_or(false);
        let output = item
            .get("output")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        out.push(WorkspaceInfo {
            num,
            name,
            focused,
            visible,
            urgent,
            output,
        });
    }
    out.sort_by(|a, b| a.num.cmp(&b.num).then_with(|| a.name.cmp(&b.name)));
    Ok(out)
}

pub fn ensure_min_workspaces(mut list: Vec<WorkspaceInfo>, min_count: i64) -> Vec<WorkspaceInfo> {
    for n in 1..=min_count {
        if !list.iter().any(|w| w.num == n || w.name == n.to_string()) {
            list.push(WorkspaceInfo {
                num: n,
                name: n.to_string(),
                focused: false,
                visible: false,
                urgent: false,
                output: String::new(),
            });
        }
    }
    list.sort_by(|a, b| a.num.cmp(&b.num).then_with(|| a.name.cmp(&b.name)));
    list
}

pub fn list_workspaces() -> Result<Vec<WorkspaceInfo>, String> {
    let out = Command::new("swaymsg")
        .args(["-r", "-t", "get_workspaces"])
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("swaymsg failed: {err}"))?;
    if !out.status.success() {
        return Err("Failed to query Sway workspaces".to_string());
    }
    let json = String::from_utf8(out.stdout)
        .map_err(|err| format!("swaymsg returned non-UTF-8: {err}"))?;
    Ok(ensure_min_workspaces(parse_sway_workspaces(&json)?, 3))
}

pub fn switch_workspace(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("Workspace name cannot be empty".to_string());
    }
    let status = Command::new("swaymsg")
        .args(["workspace", "--", name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| format!("swaymsg failed: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("Failed to switch to workspace {name}"))
    }
}

// ============================================================================
// Battery (`/sys/class/power_supply`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryStatus {
    Charging,
    Discharging,
    Full,
    NotCharging,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatteryInfo {
    pub capacity: u8,
    pub status: BatteryStatus,
    pub ac_online: bool,
}

impl BatteryInfo {
    pub fn is_plugged_in(self) -> bool {
        self.ac_online
            || matches!(
                self.status,
                BatteryStatus::Charging | BatteryStatus::Full | BatteryStatus::NotCharging
            )
    }
}

pub fn parse_battery_info(capacity_str: &str, status_str: &str, ac_online: bool) -> Option<BatteryInfo> {
    let capacity = capacity_str.trim().parse::<u8>().ok()?.min(100);
    let status = match status_str.trim().to_ascii_lowercase().as_str() {
        "charging" => BatteryStatus::Charging,
        "discharging" => BatteryStatus::Discharging,
        "full" => BatteryStatus::Full,
        "not charging" => BatteryStatus::NotCharging,
        _ => BatteryStatus::Unknown,
    };
    Some(BatteryInfo {
        capacity,
        status,
        ac_online,
    })
}

pub fn read_battery() -> Option<BatteryInfo> {
    let base = Path::new("/sys/class/power_supply");
    let entries = fs::read_dir(base).ok()?;

    let mut bat_dir = None;
    let mut ac_online = false;

    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let path = entry.path();
        if name_str.starts_with("BAT") && bat_dir.is_none() {
            bat_dir = Some(path);
        } else if name_str.starts_with("AC") || name_str.starts_with("ADP") {
            if let Ok(val) = fs::read_to_string(path.join("online")) {
                if val.trim() == "1" {
                    ac_online = true;
                }
            }
        }
    }

    let dir = bat_dir?;
    let cap = fs::read_to_string(dir.join("capacity")).ok()?;
    let status = fs::read_to_string(dir.join("status")).ok()?;
    parse_battery_info(&cap, &status, ac_online)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_countdown_timer_lifecycle() {
        let t0 = Instant::now();
        let mut timer = CountdownTimer::new();
        assert!(!timer.is_active());

        timer.start(300, "Tea", t0);
        assert!(timer.is_running());
        assert_eq!(timer.remaining_secs(t0), 300);
        assert_eq!(format_timer(299), "04:59");
        assert_eq!(format_timer(3661), "01:01:01");

        assert_eq!(timer.tick(t0 + Duration::from_secs(1)), TimerEvent::Tick);
        assert_eq!(timer.remaining_secs(t0 + Duration::from_secs(1)), 299);
        assert!(timer.progress(t0 + Duration::from_secs(150)) > 0.49);

        timer.pause(t0 + Duration::from_secs(10));
        assert!(!timer.is_running() && timer.is_active());
        assert_eq!(timer.remaining_secs(t0 + Duration::from_secs(60)), 290);

        timer.resume(t0 + Duration::from_secs(60));
        assert_eq!(timer.tick(t0 + Duration::from_secs(360)), TimerEvent::Finished);
        assert!(!timer.is_active());
    }

    #[test]
    fn test_parse_duration_secs() {
        assert_eq!(parse_duration_secs("5m"), Some(300));
        assert_eq!(parse_duration_secs("1h30m"), Some(5400));
        assert_eq!(parse_duration_secs("90s"), Some(90));
        assert_eq!(parse_duration_secs("25"), Some(1500));
        assert_eq!(parse_duration_secs("0m"), None);
        assert_eq!(parse_duration_secs("abc"), None);
    }

    #[test]
    fn test_parse_sway_workspaces() {
        let json = r#"[
          {"num": 2, "name": "2", "focused": false, "visible": false, "urgent": true, "output": "eDP-1"},
          {"num": 1, "name": "1", "focused": true, "visible": true, "urgent": false, "output": "eDP-1"}
        ]"#;
        let ws = parse_sway_workspaces(json).unwrap();
        assert_eq!(ws.len(), 2);
        assert_eq!(ws[0].num, 1);
        assert!(ws[0].focused && ws[0].visible && !ws[0].urgent);
        assert_eq!(ws[1].num, 2);
        assert!(ws[1].urgent);
    }

    #[test]
    fn test_parse_battery_info() {
        let plugged = parse_battery_info("100\n", "Not charging\n", true).unwrap();
        assert_eq!(plugged.capacity, 100);
        assert_eq!(plugged.status, BatteryStatus::NotCharging);
        assert!(plugged.is_plugged_in());

        let draining = parse_battery_info("82", "Discharging", false).unwrap();
        assert_eq!(draining.capacity, 82);
        assert!(!draining.is_plugged_in());
    }
}
