# Milestone 2: Unified Action Center & Screen Recording Indicator Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a cohesive, low-RAM Unified Action Center room (`action_center`) and a live `wl-screenrec` recording indicator (red dot + elapsed timer) in the collapsed pill, without touching `swaylock` or its config.

**Architecture:** Split M2 cleanly into: (1) `src/system.rs` for pure command-output parsers (`wpctl`, `brightnessctl`, `tlp-stat -s`, `iwctl`, `bluetoothctl`, recording elapsed time) plus bounded background runners and a managed `systemd-inhibit` Coffee Mode child handle; (2) `src/action_center.rs` for the GTK4 Action Center room (sliders, quick toggle tiles, TLP 1.11 power profile selector, recording buttons, inline-confirm power actions, and TUI fallback buttons calling existing `cfg.commands`); (3) IPC commands (`record-toggle`, `record-status`, `dnd`, `coffee`) + collapsed pill recording badge + `~/.local/bin/power-state` update for TLP 1.11. All external probes run **only when the Action Center opens** (never polling continuously when closed, except a lightweight 1 Hz check only while recording is active or when triggered).

**Tech Stack:** Rust, GTK4 (`Scale`, `ToggleButton`, `Button`, `Box`, `Grid`), `serde`/`serde_json`, existing Unix-socket IPC, existing CLI tools (`wpctl`, `brightnessctl`, `iwctl`, `bluetoothctl`, `tlp-stat`/`tlp`, `systemd-inhibit`, `~/.local/bin/screenrecord.sh`).

**Spec:** `/home/kunalsingh/Projects/dynamusic/docs/superpowers/specs/2026-12-19-unified-pill-design.md` (Section 5 & Milestone 2 — **`swaylock` restyling explicitly excluded by user**)

## Global Constraints

- **Do NOT touch `~/.config/swaylock/config` or anything related to `swaylock` styling.** The Lock button only spawns `swaylock -f` as-is.
- Zero `.unwrap()`, `.expect()`, or `unsafe` in production code.
- Stay on GTK4 + Cairo (`GSK_RENDERER=cairo`); no new crate dependencies required.
- All Action Center rooms open in `WindowMode::Overlay` (smooth morph + click-outside close).
- Lazy-load/no-idle-polling rule: do **not** run background polling timers for volume/brightness/Wi-Fi/BT/TLP while the Action Center is closed. Only run the 1 Hz recording timer when `wl-screenrec` is actually active.
- Always manage the `systemd-inhibit` Coffee Mode child process cleanly (kill + wait on disable and on app shutdown / `Drop`).
- Re-use existing `cfg.commands` (`wifi_tui`, `bt_tui`, `audio_tui`, `power_tui`) for TUI fallback buttons; close the pill before launching external TUIs.
- Preserve existing One Dark CSS tokens (`@bg_base`, `@bg_surface`, `@accent`, `@ok`, `@danger`, `@fg_main`, `@fg_muted`, `@fg_dim`).
- Scoped `:focus-visible` (only `button`/`entry`, never layout containers).
- End with `cargo test --all-targets`, live smoke test, and RAM check (`VmHWM` / `Pss + SwapPss`).

## Review Focus

1. **Missing default mic source (`wpctl get-volume @DEFAULT_AUDIO_SOURCE@` returns `Translate ID error: '-1'`):** Parse gracefully to `None` and disable the mic mute button cleanly with tooltip `"No microphone available"` instead of panicking or flashing an error toast.
2. **TLP 1.11 output format (`TLP profile = balanced/BAL`):** Support `performance`/`PRF`/`AC`, `balanced`/`BAL`, and `power-saver`/`SAV`/`BAT` cleanly in both Rust parser and `~/.local/bin/power-state` so Waybar stays in sync.
3. **Interactive password prompt on `tlp` switch:** Since `sudo -n tlp-stat -s` requires a password on this machine, try `sudo -n tlp <mode>` first and fall back to `pkexec tlp <mode>` on non-zero exit (running on a background thread so the GTK UI never freezes), then send `pkill -RTMIN+8 waybar`.
4. **Power actions safety (Logout / Reboot / Shutdown):** Require an inline second click confirmation (auto-cancelling after 4 seconds or on close/escape) so one stray click can never shut down the laptop.
5. **Recording indicator accuracy & cleanup:** Detect active `wl-screenrec` via `pgrep -x wl-screenrec` and compute elapsed seconds from `/tmp/recording.status` mtime; start/stop the 1 Hz UI timer cleanly and never leave a stale red dot after recording stops.

---

### Task 1: IPC Commands (`record-toggle`, `record-status`, `dnd`, `coffee`) & Power State Script

**Files:**
- Modify: `src/ipc.rs`
- Modify: `~/.local/bin/power-state` (backup to `~/.local/bin/power-state.pre-m2.bak` first)

**Interfaces:**
- Produces:
  - `IpcCommand::RecordToggle { mode: RecordMode, audio: bool }` (`RecordMode::Full | RecordMode::Region`)
  - `IpcCommand::RecordStatus`
  - `IpcCommand::Dnd { action: ToggleAction }` (`ToggleAction::Toggle | On | Off`)
  - `IpcCommand::Coffee { action: ToggleAction }`
- Consumes: existing `parse_cli_args_with_cwd`, `USAGE`, `usage_error`.

- [ ] **Step 1: Write failing IPC tests in `src/ipc.rs`**
  - `record-toggle full` → `RecordToggle { mode: Full, audio: false }`
  - `record-toggle region --audio` → `RecordToggle { mode: Region, audio: true }`
  - `record-toggle invalid` → `Err`
  - `record-status` → `RecordStatus`
  - `dnd toggle|on|off` → `Dnd { action }`
  - `coffee toggle|on|off` → `Coffee { action }`
  - `dnd` (missing arg) → `Err`
- [ ] **Step 2: Run tests to verify failure**
- [ ] **Step 3: Implement IPC variants & CLI parsing in `src/ipc.rs` (plus stub arm in `src/main.rs` so crate compiles)**
- [ ] **Step 4: Run IPC tests to verify pass and commit**

---

### Task 2: Pure System Parsers & Managed Helpers (`src/system.rs`)

**Files:**
- Create: `src/system.rs`
- Modify: `src/main.rs` (`mod system;`)

**Interfaces:**
- Produces:
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub struct VolumeState { pub percent: u8, pub muted: bool }`
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum PowerProfile { Performance, Balanced, PowerSaver, Unknown }`
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub struct RadioState { pub powered: bool, pub connected_label: Option<String> }`
  - `#[derive(Debug, Clone, PartialEq, Eq)] pub struct SystemSnapshot { pub sink: Option<VolumeState>, pub source: Option<VolumeState>, pub brightness_pct: Option<u8>, pub power_profile: PowerProfile, pub wifi: RadioState, pub bt: RadioState, pub recording: bool, pub recording_secs: u64 }`
  - `pub fn parse_wpctl_volume(output: &str) -> Option<VolumeState>`
  - `pub fn parse_brightnessctl(output: &str) -> Option<u8>`
  - `pub fn parse_tlp_profile(output: &str) -> PowerProfile`
  - `pub fn parse_iwctl_wifi(output: &str) -> RadioState`
  - `pub fn parse_bluetoothctl(output: &str) -> RadioState`
  - `pub fn format_elapsed_mm_ss(secs: u64) -> String`
  - `pub struct CoffeeInhibitor` (manages `systemd-inhibit --what=idle --who=dynamusic --why="Coffee mode" sleep infinity` with `set_enabled(&mut self, bool) -> Result<bool, String>`, `is_enabled(&self) -> bool`, `Drop` kill+wait)
  - `pub fn probe_snapshot() -> SystemSnapshot` (runs CLI probes quickly off the GTK main thread)
  - `pub fn run_recording_script(mode: RecordMode, audio: bool)` (detached `~/.local/bin/screenrecord.sh` invocation)
  - `pub fn set_power_profile(profile: PowerProfile) -> Result<PowerProfile, String>` (`sudo -n tlp ...`, fallback `pkexec tlp ...`, then `pkill -RTMIN+8 waybar`)
  - `pub fn toggle_wifi(enable: bool)`, `pub fn toggle_bt(enable: bool)`, `pub fn set_sink_volume(pct: u8)`, `pub fn toggle_sink_mute()`, `pub fn toggle_source_mute()`, `pub fn set_brightness(pct: u8)`

- [ ] **Step 1: Write unit tests in `src/system.rs`**
  - `parse_wpctl_volume`: normal (`Volume: 0.78`), muted (`Volume: 0.45 [MUTED]`), error (`Translate ID error: '-1'`), >100% clamp (`Volume: 1.25`)
  - `parse_brightnessctl`: `intel_backlight,backlight,2688,14%,19200` → `Some(14)`
  - `parse_tlp_profile`: TLP 1.11 (`balanced/BAL`, `performance/PRF`, `power-saver/SAV`) + legacy (`AC`, `BAT`) + unknown
  - `parse_iwctl_wifi`: powered on + connected SSID, powered on disconnected, powered off
  - `parse_bluetoothctl`: powered yes/no
  - `format_elapsed_mm_ss`: `0` → `"00:00"`, `75` → `"01:15"`, `3661` → `"61:01"`
- [ ] **Step 2: Run tests to verify failure**
- [ ] **Step 3: Implement `src/system.rs` and verify tests pass**
- [ ] **Step 4: Commit**

---

### Task 3: Action Center UI (`src/action_center.rs`), Room Tabs, Recording Indicator & IPC Wiring

**Files:**
- Create: `src/action_center.rs`
- Modify: `src/ui.rs`, `src/style.css`, `src/main.rs`

**Interfaces:**
- Consumes: `src/system.rs`, `src/ipc.rs`, `cfg.commands`, `ToastBanner`, `WindowController`.
- Produces:
  - `ActionCenterPanel` added to `room_stack` under `Room::ActionCenter.as_name()`.
  - Compact controls layout fitting inside `530×430`:
    - **Sliders:** Speaker volume + mute button + `wiremix` icon button; Brightness slider.
    - **Quick Toggles Grid (2×2):** Wi-Fi (toggle + `impala` button), Bluetooth (toggle + `bluetui` button), Coffee mode (keeps screen awake), Do Not Disturb (persisted in memory & ready for M5).
    - **Power Mode (TLP 1.11):** 3 buttons — `Performance`, `Balanced`, `Power Saver` (+ `jolt` icon button).
    - **Screen Recording:** `Full`, `Region`, `+Audio` toggle (when recording is active, shows `Stop Recording (MM:SS)` button in danger accent).
    - **Power Actions row:** `Lock` (`swaylock -f`), `Logout` (`swaymsg exit`), `Reboot` (`systemctl reboot`), `Shutdown` (`systemctl poweroff`) — Logout/Reboot/Shutdown use inline 2-click confirm with 4s auto-reset.
  - **Room tab button:** `Actions` tab visible in `room_tabs` alongside `Music` (and `Drop (N)` when staged). Clicking switches smoothly inside `Overlay` mode.
  - **Collapsed pill recording indicator:** Sleek red pulsing dot + `MM:SS` timer button (`button.rec-badge`) shown when `wl-screenrec` is active; clicking stops recording immediately via `screenrecord.sh`.
  - **IPC wired:** `record-toggle`, `record-status`, `dnd`, `coffee`, plus `status --json` includes `"dnd"`, `"coffee"`, `"recording"`, `"recording_secs"`.

- [ ] **Step 1: Add `action_center.rs` with clean One Dark GTK4 layout & async background probes**
- [ ] **Step 2: Add `Actions` room tab & `rec_badge_btn` to `src/ui.rs` + styles to `src/style.css`**
- [ ] **Step 3: Wire `ActionCenterPanel`, `CoffeeInhibitor`, `dnd` state, recording 1 Hz timer (only while active), and IPC handlers in `src/main.rs`**
- [ ] **Step 4: Run `cargo test --all-targets --quiet` and commit**

---

### Task 4: Whole-Branch Review, Build, Install, Update `power-state`, Smoke Test & RAM Check

- [ ] **Step 1: Dispatch 1 fresh whole-branch `research` reviewer on `master..HEAD`**
- [ ] **Step 2: Fix any Critical/Important findings with tests**
- [ ] **Step 3: Build release, install `~/.local/bin/dynamusic`, update `src/style.css` → `~/.config/dynamusic/style.css`, back up and update `~/.local/bin/power-state` for TLP 1.11**
- [ ] **Step 4: Live smoke test (`open action_center`, `coffee on/off`, `dnd on/off`, `record-status`, `status --json`, `power-state` output) + RAM check (`Pss + SwapPss` and `VmHWM`)**
- [ ] **Step 5: Ask user to verify live controls (volume, brightness, Wi-Fi/BT, TLP mode, screen recording, inline power confirm) before merging**
