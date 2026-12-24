# Dynamusic Milestone 0 (Foundation Cleanup, Bug Fixes & Refactor) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Refactor `dynamusic` out of its 1,650-line `src/engine.rs` monolith into clean, testable modules ready for Milestones 1–6, fix all known bugs from the repository review, add `config.toml`, Unix-socket CLI IPC, live CSS reload, and pure-GTK album art, and verify resting/peak RAM stays at or below the pre-M0 baseline (~48 MB true / ~83 MB peak).

**Architecture:** Single Rust + GTK4 binary (`dynamusic`) acting both as the always-on layer-shell pill and as a fast CLI client over `$XDG_RUNTIME_DIR/dynamusic.sock`. Pure logic (config migration, IPC framing, visualizer DSP, MPD protocol formatting/escaping, search parsing/fuzzy ranking, window state transitions) is isolated from GTK widgets so `cargo test` exercises the real production functions. Milestones 1–6 will each get their own follow-up plan after M0 ships and its RAM measurement is recorded.

**Tech Stack:** Rust (2021 edition), `gtk4` 0.11 (`v4_10`), `gtk4-layer-shell` 0.8, `mpd` 0.1, `async-channel` 2.5, `signal-hook` 0.4, `mimalloc` 0.1, `rustfft` 6.4, `num-complex` 0.4, plus `serde`, `serde_json`, `toml`, `fuzzy-matcher`.

**Spec:** `/home/kunalsingh/Projects/dynamusic/docs/superpowers/specs/2026-12-19-unified-pill-design.md`

## Global Constraints

- Stay on GTK4 + Cairo (`GSK_RENDERER=cairo` when unset) + `gtk4-layer-shell`; no GPUI, no Slint, no GPU blur.
- Preserve existing uncommitted changes in `src/style.css` (`window.background` transparency) and `src/ui.rs` (`STYLE_PROVIDER_PRIORITY_USER + 100` priority bump).
- Config path: `~/.config/dynamusic/config.toml` (auto-created with documented defaults on first run).
- CSS path: `~/.config/dynamusic/style.css` (migrated once from `~/.config/wayland-widget/style.css` if present, otherwise written from bundled defaults).
- IPC socket: `$XDG_RUNTIME_DIR/dynamusic.sock` (fallback `/tmp/dynamusic-$UID.sock` if `XDG_RUNTIME_DIR` unset); keep `SIGUSR1` (toggle expand) and `SIGUSR2` (toggle visibility synced with Waybar).
- One Dark palette variables: `#282c34` base, `#21252b` border/surface, `#61afef` accent, `#98c379` ok, `#e06c75` danger; fonts `Adwaita Sans` and `JetBrainsMono Nerd Font Propo`.
- No external `magick` or `mpc` shell-outs for album art; decode/resize natively via `gdk-pixbuf` and fetch embedded art via direct MPD `readpicture`.
- No `.unwrap()` panics in runtime thread spawn/mutex/IPC paths; surface MPD errors via the in-pill toast banner.
- Frame tick callback runs only while an animation is actively needed (zero idle wakes when stopped, settled while paused, or hidden via `SIGUSR2`).
- Two expanded window modes in `state.rs`: `Overlay` (all edges anchored, `#bg_catcher`, `KeyboardMode::Exclusive`) and `Floating` (`Top`-only anchor, compact card, `KeyboardMode::OnDemand`, no `#bg_catcher`) so M1 Drop Tray drops cleanly onto windows underneath.
- Do not depend on or import anything from `~/Projects/unified-launcher`.
- Measure real RAM (`VmHWM`, `VmRSS`, `VmSwap`, `Pss + SwapPss`) at the end of M0 against pre-M0 baseline (~48 MB true / ~83 MB peak).
- Create clean git commits after each task (do not commit unrelated user changes).

## Review Focus

1. Filenames, playlist names, or search queries containing `"`, `\`, `'`, or `\n` must never break MPD commands or inject raw commands (`SmartInsert`, `SaveQueue`, `CropAndLoadPlaylist`, `search`). -> Pinned by Task 4 & Task 5 tests.
2. Visualizer paused/silent past 65,536 frames (~17.5 min), running at 48 kHz, or missing `/tmp/mpd.fifo` / `parec` must not overflow, mis-bin frequencies, hang, or leak child processes. -> Pinned by Task 3 tests.
3. Rapid `SIGUSR1` / `SIGUSR2` / CLI toggles mid-animation and transitions between `Overlay`, `Floating`, and `Collapsed` must invalidate stale timers and never leave `is_animating` stuck or `KeyboardMode::Exclusive` trapped. -> Pinned by Task 6 tests.
4. Running `dynamusic <subcommand>` while the pill is stopped, or starting the pill when a stale socket file remains from a crash, must exit cleanly with a message or replace the stale socket instead of hanging. -> Pinned by Task 2 tests.
5. `MPD_HOST=password@host` / Unix socket paths, stale album art arriving after rapid track skips, and distinct albums sharing the same `Album` name with different `AlbumArtist` must all be handled accurately. -> Pinned by Task 4 tests.

---

## File Structure

- Delete: `}` (stray 0-byte file at repo root)
- Modify: `Cargo.toml`, `.gitignore` (commit `Cargo.lock`, rename package to `dynamusic`, remove `glib-unix` & `libc`, add `serde`, `serde_json`, `toml`, `fuzzy-matcher`)
- Create: `src/config.rs` — `Config` structs, defaults, TOML load/create, path helpers, CSS migration helper
- Create: `src/ipc.rs` — JSON-line `IpcRequest`/`IpcResponse`, stale-socket-safe server, CLI client, `SIGUSR1`/`SIGUSR2` watcher
- Modify: `src/visualizer.rs` — pure testable DSP helpers, `parec` `Child` cleanup, playing check before blocking drain, configurable source/rate/bars/FPS, no `.unwrap()` panics
- Create: `src/mpd_client.rs` — replaces `src/backend.rs`; persistent `MpdConn`, `MPD_HOST` parser (password/TCP/IPv6/Unix), protocol escaping, `addid` ID parsing, range delete crop, 3-state repeat, `AlbumArtist+Album` album key, windowed `playlistinfo`, direct `readpicture` + generation-guarded `gdk-pixbuf` album art loader, error callback channel
- Create: `src/search.rs` — single-flush MPD response parser (`strip_prefix`), `list album` / `list artist` + `window` paging, consistent empty-query rules, `fuzzy-matcher` ranking, latest-query cancellation via generation counter
- Create: `src/state.rs` — `Room`, `WindowMode`, `MpdState`, `AppState`, pure `TransitionState` timer-token state machine + GTK `WindowController` applying `Overlay`/`Floating`/`Collapsed`
- Create: `src/toast.rs` — lightweight in-pill auto-hiding toast banner for success/error feedback
- Modify: `src/ui.rs` — builds collapsed pill (single shared visualizer `DrawingArea` or clean playing/paused views), expanded frame with room tab strip, `gtk4::Picture` album art crossfade slots, `Toast` overlay, CSS loader with `gio::FileMonitor` live reload
- Modify: `src/style.css` — `@define-color` One Dark variables, preserved `window.background` transparency, visible `:focus-visible` ring, room tab & toast styles
- Create: `src/player_view.rs` — shared visualizer cairo draw fn, progress wave + fixed seek/drag/cancel/double-click, volume ring + atomic latest-value volume worker, `gtk4::Picture` art crossfade, on-demand frame tick scheduler with real `dt`
- Modify: `src/queue.rs` — incremental diff update, `/artist`/`/album`/`/title`/`/playlist` + `/1`–`/4` palette, single search trigger, drop disabled in search mode, fixed `Play Next` on playing row, `save_entry` `Enter`/`Escape`, computed scroll offset, drop duplicate `set_child`
- Modify: `src/main.rs` — CLI subcommand fast-exit vs GTK app bootstrap, wires modules, `Space` play/pause, `Ctrl+S` switches to `queue_page`, configured `rmpc`/client command
- Delete: `src/backend.rs`, `src/engine.rs` (after all callers move in Task 10)
- Modify: `README.md` — accurate docs matching actual binary, config, shortcuts, CLI, and MPD/FIFO setup

---

### Task 1: Repo Hygiene, Dependencies & `src/config.rs`

**Files:**
- Delete: `}`
- Modify: `Cargo.toml`
- Modify: `.gitignore`
- Create: `src/config.rs`

**Interfaces:**
- Produces:
  - `pub struct Config { pub mpd: MpdConfig, pub commands: CommandsConfig, pub visualizer: VisualizerConfig, pub ui: UiConfig, pub rooms: RoomsConfig }`
  - `pub struct MpdConfig { pub host: Option<String>, pub port: Option<u16>, pub music_dir: Option<String> }`
  - `pub struct CommandsConfig { pub music_client: String, pub terminal: String, pub wifi_tui: String, pub bt_tui: String, pub audio_tui: String, pub power_tui: String }`
  - `pub struct VisualizerConfig { pub source: VisSource, pub fifo_path: String, pub sample_rate: u32, pub num_bars: usize, pub fps: u32 }`
  - `pub enum VisSource { Auto, Fifo, Parec }`
  - `pub struct UiConfig { pub collapsed_width: i32, pub expanded_width: i32, pub expanded_height: i32, pub margin_top: i32, pub toast_corner: ToastCorner }`
  - `pub enum ToastCorner { TopRight, UnderPill }`
  - `pub struct RoomsConfig { pub drop_tray: bool, pub action_center: bool, pub clipboard: bool, pub launcher: bool, pub notifications: bool, pub extras: bool }`
  - `pub fn config_dir() -> PathBuf`
  - `pub fn config_path() -> PathBuf`
  - `pub fn style_path() -> PathBuf`
  - `pub fn legacy_style_path() -> PathBuf`
  - `pub fn cache_dir() -> PathBuf`
  - `pub fn load_or_create() -> Config`
  - `pub fn load_from_path(path: &Path) -> Config`
  - `pub fn ensure_style_file(target: &Path, legacy: &Path, default_css: &str) -> PathBuf`

- [ ] **Step 1: Delete stray `}` file, update `Cargo.toml` and `.gitignore`**

Remove `}`. Update `Cargo.toml`:
- `name = "dynamusic"`
- Remove `glib-unix` and `libc`
- Add `serde = { version = "1", features = ["derive"] }`, `serde_json = "1"`, `toml = "1"`, `fuzzy-matcher = "0.3.7"`.
Remove `Cargo.lock` from `.gitignore` so builds are reproducible.

- [ ] **Step 2: Write failing unit tests in `src/config.rs`**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn test_default_config_roundtrips_toml() {
        let cfg = Config::default();
        let text = toml::to_string_pretty(&cfg).unwrap();
        let parsed: Config = toml::from_str(&text).unwrap();
        assert_eq!(parsed.visualizer.sample_rate, 44100);
        assert_eq!(parsed.visualizer.num_bars, 8);
        assert_eq!(parsed.ui.expanded_width, 530);
        assert_eq!(parsed.ui.expanded_height, 430);
    }

    #[test]
    fn test_partial_toml_uses_defaults() {
        let parsed: Config = toml::from_str("[visualizer]\nsample_rate = 48000\n").unwrap();
        assert_eq!(parsed.visualizer.sample_rate, 48000);
        assert_eq!(parsed.visualizer.fifo_path, "/tmp/mpd.fifo");
        assert!(parsed.rooms.drop_tray);
    }

    #[test]
    fn test_ensure_style_file_migrates_legacy() {
        let tmp = std::env::temp_dir().join(format!("dyn_cfg_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let target = tmp.join("dynamusic/style.css");
        let legacy = tmp.join("wayland-widget/style.css");
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        fs::write(&legacy, "/* legacy */").unwrap();
        ensure_style_file(&target, &legacy, "/* default */");
        assert_eq!(fs::read_to_string(&target).unwrap(), "/* legacy */");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_ensure_style_file_writes_default_when_missing() {
        let tmp = std::env::temp_dir().join(format!("dyn_cfg_def_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let target = tmp.join("dynamusic/style.css");
        let legacy = tmp.join("wayland-widget/style.css");
        ensure_style_file(&target, &legacy, "/* default */");
        assert_eq!(fs::read_to_string(&target).unwrap(), "/* default */");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_corrupt_toml_falls_back_to_default() {
        let tmp = std::env::temp_dir().join(format!("dyn_cfg_bad_{}.toml", std::process::id()));
        fs::write(&tmp, "not = [valid toml").unwrap();
        let cfg = load_from_path(&tmp);
        assert_eq!(cfg.visualizer.num_bars, 8);
        let _ = fs::remove_file(&tmp);
    }
}
```

- [ ] **Step 3: Run tests to confirm they fail**

Run: `cargo test config::tests`
Expected: FAIL (`mod config` not wired / functions missing).

- [ ] **Step 4: Implement `src/config.rs` and declare `mod config;` in `src/main.rs`**

Use `#[serde(default)]` on every struct so partial user TOML files inherit defaults. Default `commands.music_client` to `"footclient -e rmpc"` (no hardcoded `swaymsg`), `commands.terminal` to `"footclient"`, `commands.wifi_tui` to `"footclient -e impala"`, `commands.bt_tui` to `"footclient -e bluetui"`, `commands.audio_tui` to `"footclient -e wiremix"`, `commands.power_tui` to `"footclient -e jolt"`. `config_dir()` honors `XDG_CONFIG_HOME` fallback `~/.config/dynamusic`; `cache_dir()` honors `XDG_CACHE_HOME` fallback `~/.cache/dynamusic`. `load_or_create()` writes a commented default TOML if the file doesn't exist, and logs to stderr + returns `Config::default()` on parse error (never panics).

- [ ] **Step 5: Run tests and verify warnings**

Run: `cargo test config::tests`
Expected: PASS (5 tests). Confirm `Cargo.toml` no longer lists `glib-unix` or `libc`.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml Cargo.lock .gitignore src/config.rs src/main.rs
git rm --cached '}' 2>/dev/null || true
git commit -m "chore(m0): clean up repo, rename package to dynamusic, and add config module"
```
*(Verify `}` is deleted from disk and git status is clean aside from the pre-existing `src/style.css` / `src/ui.rs` edits.)*

---

### Task 2: `src/ipc.rs` — Unix-Socket CLI & Legacy Signal Watcher

**Files:**
- Create: `src/ipc.rs`

**Interfaces:**
- Produces:
  - `pub enum IpcCommand { Toggle { room: Option<String> }, Open { room: String }, Close, VisibilityToggle, PlayPause, Next, Prev, ReloadCss, StatusJson }`
  - `pub struct IpcResponse { pub ok: bool, pub message: Option<String>, pub data: Option<serde_json::Value> }`
  - `pub fn socket_path() -> PathBuf`
  - `pub fn parse_cli_args(args: &[String]) -> Option<Result<IpcCommand, String>>` (`None` means start the pill daemon; `Some(Ok(cmd))` sends command; `Some(Err(usage))` prints error & exits non-zero)
  - `pub fn bind_listener(path: &Path) -> Result<UnixListener, String>` (removes stale socket if connecting fails with `ConnectionRefused`/`NotFound`; errors cleanly if another live instance owns it)
  - `pub fn send_command(path: &Path, cmd: &IpcCommand) -> Result<IpcResponse, String>` (short read/write timeout, clean message if pill isn't running)
  - `pub fn start_socket_server(listener: UnixListener, tx: async_channel::Sender<(IpcCommand, std::sync::mpsc::SyncSender<IpcResponse>)>)`
  - `pub fn start_signal_watcher(tx: async_channel::Sender<IpcCommand>)` (`SIGUSR1` -> `Toggle { room: None }`, `SIGUSR2` -> `VisibilityToggle`)

- [ ] **Step 1: Write failing unit tests in `src/ipc.rs`**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_cli_args_variants() {
        assert!(parse_cli_args(&[]).is_none());
        assert!(matches!(parse_cli_args(&["toggle".into()]), Some(Ok(IpcCommand::Toggle { room: None }))));
        assert!(matches!(parse_cli_args(&["toggle".into(), "music".into()]), Some(Ok(IpcCommand::Toggle { room: Some(r) })) if r == "music"));
        assert!(matches!(parse_cli_args(&["open".into(), "drop".into()]), Some(Ok(IpcCommand::Open { room })) if room == "drop"));
        assert!(matches!(parse_cli_args(&["status".into(), "--json".into()]), Some(Ok(IpcCommand::StatusJson))));
        assert!(matches!(parse_cli_args(&["bogus".into()]), Some(Err(_))));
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
    fn test_roundtrip_socket_command_and_response() {
        let sock = std::env::temp_dir().join(format!("dyn_rt_{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock);
        let listener = bind_listener(&sock).unwrap();
        let (tx, rx) = async_channel::bounded(4);
        start_socket_server(listener, tx);

        let handle = std::thread::spawn(move || {
            let (cmd, reply) = rx.recv_blocking().unwrap();
            assert!(matches!(cmd, IpcCommand::ReloadCss));
            let _ = reply.send(IpcResponse { ok: true, message: Some("reloaded".into()), data: None });
        });

        let resp = send_command(&sock, &IpcCommand::ReloadCss).unwrap();
        assert!(resp.ok);
        assert_eq!(resp.message.as_deref(), Some("reloaded"));
        handle.join().unwrap();
        let _ = std::fs::remove_file(&sock);
    }
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test ipc::tests`
Expected: FAIL.

- [ ] **Step 3: Implement `src/ipc.rs` and declare `mod ipc;` in `src/main.rs`**

Wire `UnixStream` read/write timeouts of `Duration::from_secs(2)` so CLI calls never hang. `bind_listener` tests if an existing socket accepts a connect; if it connects, return `Err("dynamusic is already running")`, otherwise remove and rebind. Also clean up the socket file on clean exit (via a small drop guard or helper). Protocol is single-line JSON request followed by single-line JSON response.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test ipc::tests`
Expected: PASS (4 tests).

- [ ] **Step 5: Commit**

```bash
git add src/ipc.rs src/main.rs
git commit -m "feat(m0): add Unix socket IPC and CLI parser"
```

---

### Task 3: `src/visualizer.rs` — Pure Testable DSP & Safe Audio Reader

**Files:**
- Modify: `src/visualizer.rs`

**Interfaces:**
- Produces:
  - `pub fn compute_cutoffs(num_bars: usize, fft_size: usize, sample_rate: u32) -> Vec<usize>`
  - `pub fn apply_monstercat(raw: &[f64], factor: f64) -> Vec<f64>`
  - `pub fn apply_integral(prev: &mut [f64], wave: &[f64], smoothing: f64)`
  - `pub fn apply_quadratic_gravity(target: &[f64], bars: &mut [f64], fall_counters: &mut [u32], gravity: f64)` (caps/stops incrementing `fall_counters[i]` once `bars[i] == 0.0` using saturating math — zero overflow even after hours paused!)
  - `pub fn update_autosens(sens: f64, bars: &[f64], total_rms: f64) -> f64`
  - `pub struct AudioSourceHandle { child: Option<std::process::Child>, reader: Box<dyn Read + Send> }` with `impl Drop` calling `child.kill()` and `child.wait()`.
  - `pub fn spawn_audio_thread(cfg: crate::config::VisualizerConfig, is_active: Arc<AtomicBool>, is_playing: Arc<AtomicBool>, bar_targets: Arc<Mutex<Vec<f64>>>)` (`is_active` pauses DSP loop sleep when widget is hidden or stopped+settled so CPU wakes drop to near-zero; returns cleanly without `.unwrap()` panics).

- [ ] **Step 1: Write failing tests calling real production DSP functions**

Replace the copy-pasted inline tests in `src/visualizer.rs` with tests calling `compute_cutoffs`, `apply_monstercat`, `apply_quadratic_gravity`, and `update_autosens`:
- `test_cutoffs_monotonic_44100_and_48000`: asserts strictly monotonic cutoffs within `1..=FFT_SIZE/2` for both `44100` and `48000` Hz, and verifies 48 kHz bins differ from 44.1 kHz bins.
- `test_monstercat_wave_symmetry`: asserts single center peak lifts neighbors by `1/1.6` and `1/2.56`.
- `test_quadratic_gravity_hang_time_and_no_overflow`: runs 5 ticks for hang-time acceleration, then runs `100_000` ticks while target is `0.0` (past `u32` square overflow at 65,536!) and asserts bars stay `0.0` with no panic and `fall_counters` stays bounded.
- `test_autosens_clamps_bounds`: asserts overshoot reduces `sens` (min `0.2`) and quiet audio gently recovers `sens` (max `5.0`).
- `test_missing_fifo_and_parec_command_fails_gracefully`: tests helper opening a nonexistent FIFO with a nonexistent capture binary returns `None` without panicking.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test visualizer::tests`
Expected: FAIL.

- [ ] **Step 3: Refactor `src/visualizer.rs`**

- Extract the 5 pure DSP helpers above and call them from the DSP thread loop (no duplicated math!).
- Wrap `parec` in `AudioSourceHandle` whose `Drop` kills and waits the child process; pass `--rate={sample_rate}` to `parec`.
- Check `is_playing.load(Ordering::Relaxed)` **before** reading; when paused/inactive, drop/close `parec` handle cleanly so stale audio never buffers during pause and no background process stays open needlessly, sleeping 100ms until playing again.
- Use `match thread::Builder::new()...spawn(...)` logging errors instead of `.unwrap()`; handle poisoned mutexes via `.unwrap_or_else(|e| e.into_inner())`.
- Respect `cfg.source` (`Auto`: try FIFO then `parec`; `Fifo`: FIFO only; `Parec`: `parec` only) and `cfg.fps` using deadline pacing (`next_tick += frame_dur`).
- When `!is_playing` and all `bars` reach `0.0`, sleep `100ms` instead of spinning every `16ms`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test visualizer::tests`
Expected: PASS (5 tests).

- [ ] **Step 5: Commit**

```bash
git add src/visualizer.rs
git commit -m "fix(visualizer): extract testable DSP, fix overflow, and clean up parec child lifecycle"
```

---

### Task 4: `src/mpd_client.rs` — Persistent MPD Backend, Escaping & Pure-GTK Album Art

**Files:**
- Create: `src/mpd_client.rs`

**Interfaces:**
- Produces:
  - `pub enum BackendCommand { TogglePlay, Next, Prev, Seek(f64), CycleRepeat, ToggleShuffle, PlayQueue(u32), MoveQueue(u32, u32), DeleteQueue(u32), SmartInsert(String, u32), PlayNext(String), ClearAndPlayAlbum { album: String, album_artist: Option<String> }, CropAndLoadMaster, CropAndLoadPlaylist(String), InsertAlbumNext { album: String, album_artist: Option<String> }, AppendAlbumEnd { album: String, album_artist: Option<String> }, SaveQueue(String), SetVolume(i8) }`
  - `pub enum RepeatMode { Off, All, One }`
  - `pub struct MpdEndpoint { pub address: String, pub is_unix: bool, pub password: Option<String> }`
  - `pub struct MpdSnapshot { pub state: MpdState, pub volume: f64, pub duration: f64, pub elapsed: f64, pub random: bool, pub repeat_mode: RepeatMode, pub has_song: bool, pub file: String, pub title: String, pub artist: String, pub queue_window: Vec<TrackData>, pub curr_idx: u32, pub total_queue_len: usize }`
  - `pub enum BackendEvent { Toast { message: String, is_error: bool }, ArtLoaded { texture: Option<gtk4::gdk::Texture>, generation: usize } }`
  - `pub fn parse_mpd_endpoint(host_env: Option<&str>, port_env: Option<&str>, cfg_host: Option<&str>, cfg_port: Option<u16>) -> MpdEndpoint`
  - `pub fn escape_mpd_arg(s: &str) -> String` (strips `\r`/`\n`, escapes `\` and `"`)
  - `pub fn parse_addid_response(resp: &str) -> Option<u32>`
  - `pub fn crop_ranges(curr_pos: u32, queue_len: u32) -> Vec<(u32, u32)>` (returns at most 2 `(start, end)` half-open ranges for `delete start:end`, deleting after `curr_pos` first so indices stay valid!)
  - `pub fn next_repeat_mode(repeat: bool, single: bool) -> (bool, bool)` (`Off -> All -> One -> Off`)
  - `pub fn album_key(album: &str, album_artist: Option<&str>) -> (String, String)`
  - `pub fn is_current_gen(current_gen: &AtomicUsize, gen: usize) -> bool`
  - `pub fn connect_mpd(ep: &MpdEndpoint) -> Result<Client<MpdStream>, String>` (logs in with `password` if set)
  - `pub fn start_worker(ep: MpdEndpoint, rx: async_channel::Receiver<BackendCommand>, event_tx: async_channel::Sender<BackendEvent>)`
  - `pub fn start_idle_watcher(ep: MpdEndpoint, wake_tx: async_channel::Sender<()>)`
  - `pub fn fetch_snapshot(conn: &mut Option<Client<MpdStream>>, ep: &MpdEndpoint) -> Option<MpdSnapshot>` (reuses single connection; fetches ONLY `playlistinfo start:end` window around `curr_idx`, never full queue!)
  - `pub fn fetch_album_art_bytes(ep: &MpdEndpoint, file_path: &str) -> Option<Vec<u8>>` (uses MPD `albumart`, then direct pure-Rust MPD `readpicture` protocol loop with `binary:` chunk reading — zero `mpc` shell-out!)
  - `pub fn spawn_art_loader(ep: MpdEndpoint, music_dir: Option<PathBuf>, file_path: String, gen: usize, current_gen: Arc<AtomicUsize>, event_tx: async_channel::Sender<BackendEvent>)` (checks `current_gen` **both** before and after decoding/resizing with `gdk-pixbuf::PixbufLoader` / `scale_simple(180, 180)`, caches using PID-unique temp file renamed atomically, never calls `magick` or `mpc`!)

- [ ] **Step 1: Write failing unit tests in `src/mpd_client.rs`**

```rust
#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(next_repeat_mode(true, false), (true, true));   // All -> One
        assert_eq!(next_repeat_mode(true, true), (false, false));  // One -> Off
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
}
```

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test mpd_client::tests`
Expected: FAIL.

- [ ] **Step 3: Implement `src/mpd_client.rs`**

Key details:
- Send raw commands directly on the existing `Client<MpdStream>` stream (re-exposing a small helper or holding our own `MpdStream` wrapper with `send_cmd_lines(&mut self, cmd: &str) -> Result<Vec<String>, String>`) instead of opening a fresh socket on every command.
- `PlayNext(uri)`: run `addid "<escaped>"`, parse song ID via `parse_addid_response`; if `None`, emit error toast and return. Otherwise compute `target_pos` (0 if stopped, else `current_pos + 1`), run `moveid <id> <target_pos>` — do **not** call `play`.
- `SmartInsert(uri, target_pos)`: escape `uri`, clamp `target_pos` to `queue_len` (or `queue_len - 1` when moving an existing item), avoid moving the currently playing song.
- `SaveQueue(name)`: send `rm "<escaped>"` ignoring "no such playlist" ACK, then `save "<escaped>"` (no double-escaping!), emit toast `"Saved playlist '<name>'"` on success or error toast on failure.
- `ClearAndPlayAlbum` / `InsertAlbumNext` / `AppendAlbumEnd`: when `album_artist` is `Some`, filter by both `Album` and `AlbumArtist`.
- `readpicture` loop: read `size:` and `binary: N` lines, read exact `N` raw bytes + trailing `\n`, advance offset until `offset >= size` or empty.
- Cache path uses `~/.cache/dynamusic-covers` (using PID-unique temp file `{path}.{pid}.tmp` + atomic rename); check `is_current_gen` **right before** emitting `BackendEvent::ArtLoaded`. Decode JPEG/PNG bytes directly to `gdk::Texture` or scaled `Pixbuf` (`180x180`) using `gdk_pixbuf::PixbufLoader` (Wait: verify `gtk4::gdk_pixbuf` re-export is available via `gtk4` — yes, `gdk-pixbuf` was compiled in `cargo check`!).

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test mpd_client::tests`
Expected: PASS (7 tests).

- [ ] **Step 5: Commit**

```bash
git add src/mpd_client.rs src/main.rs
git commit -m "feat(m0): add persistent MPD client with escaping, range crop, 3-state repeat, and native album art"
```

---

### Task 5: `src/search.rs` — Clean MPD Search Parser, Paging & Fuzzy Ranking

**Files:**
- Create: `src/search.rs`

**Interfaces:**
- Produces:
  - `pub enum SearchScope { Any, Playlist, Artist, Album, Title }`
  - `impl SearchScope { pub fn from_tag(tag: &str) -> Self; pub fn as_tag(&self) -> &'static str; }`
  - `pub fn build_mpd_search_cmd(scope: SearchScope, query: &str, limit: usize) -> String` (uses `list artist` / `list album` for empty browsing, `search ... window 0:<limit>` for tracks, and `escape_mpd_arg`)
  - `pub fn parse_track_response(lines: &[String], scope: SearchScope, query: &str) -> Vec<TrackData>` (single `flush_track` helper using `strip_prefix`, groups albums by `(Album, AlbumArtist)`)
  - `pub fn rank_fuzzy(items: Vec<TrackData>, query: &str) -> Vec<TrackData>` (uses `fuzzy_matcher::skim::SkimMatcherV2`, preserving order when `query.trim().is_empty()`)
  - `pub fn start_search_worker(ep: MpdEndpoint, rx: async_channel::Receiver<(SearchScope, String)>, gen: Arc<AtomicUsize>, res_tx: async_channel::Sender<(usize, Vec<TrackData>)>)` (drops stale results when `gen` advances!)

- [ ] **Step 1: Write failing unit tests in `src/search.rs`**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_mpd_search_cmd_pages_and_escapes() {
        assert_eq!(build_mpd_search_cmd(SearchScope::Artist, "", 30), "list artist");
        assert_eq!(build_mpd_search_cmd(SearchScope::Album, "", 30), "list album group albumartist");
        assert!(build_mpd_search_cmd(SearchScope::Title, r#"foo"bar\n"#, 40).contains(r#"foo\"bar\\n"#));
        assert!(build_mpd_search_cmd(SearchScope::Any, "rock", 40).contains("window 0:40"));
    }

    #[test]
    fn test_parse_track_response_groups_same_album_by_artist() {
        let lines: Vec<String> = [
            "file: a/1.flac", "Title: One", "Artist: A", "AlbumArtist: A", "Album: Hits", "Time: 180",
            "file: b/1.flac", "Title: Two", "Artist: B", "AlbumArtist: B", "Album: Hits", "Time: 200",
            "file: a/2.flac", "Title: Three", "Artist: A", "AlbumArtist: A", "Album: Hits", "Time: 150",
            "OK",
        ].iter().map(|s| s.to_string()).collect();
        let res = parse_track_response(&lines, SearchScope::Album, "");
        assert_eq!(res.len(), 2);
        let a = res.iter().find(|t| t.album_artist.as_deref() == Some("A")).unwrap();
        assert_eq!(a.track_count, Some(2));
    }

    #[test]
    fn test_rank_fuzzy_matches_non_contiguous_chars() {
        let mk = |title: &str| TrackData {
            title: title.into(), artist: "Art".into(), duration: "3:00".into(),
            file_uri: title.into(), is_playing: false, queue_pos: None,
            track_count: None, album: None, album_artist: None,
        };
        let ranked = rank_fuzzy(vec![mk("Completely Different"), mk("Bohemian Rhapsody")], "bhmsd");
        assert_eq!(ranked[0].title, "Bohemian Rhapsody");
    }

    #[test]
    fn test_empty_artist_list_parses_names() {
        let lines = vec!["Artist: Radiohead".to_string(), "Artist: Portishead".to_string(), "OK".to_string()];
        let res = parse_track_response(&lines, SearchScope::Artist, "");
        assert_eq!(res.len(), 2);
        assert_eq!(res[0].title, "Portishead"); // sorted
    }
}
```

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test search::tests`
Expected: FAIL.

- [ ] **Step 3: Implement `src/search.rs`**

*(Keep `pub struct TrackData` in `src/queue.rs`, adding `pub album_artist: Option<String>` in Task 4 so `mpd_client`, `search`, and `queue` share one type.)* When `SearchScope::Playlist`, list `"Master Library (All Songs)"` first, then filter `lsplaylists` with `rank_fuzzy`. When `SearchScope::Artist` with empty query, return artists cleanly (`list artist`) — consistent with `album`/`title`/`playlist`! Use a generation counter so typing fast never overwrites newer results with an older slow query.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test search::tests`
Expected: PASS (4 tests).

- [ ] **Step 5: Commit**

```bash
git add src/search.rs src/main.rs
git commit -m "feat(m0): add paged MPD search parser, AlbumArtist grouping, and fuzzy ranking"
```

---

### Task 6: `src/state.rs` — Unified State & Cancellable Window Transition Machine

**Files:**
- Create: `src/state.rs`

**Interfaces:**
- Produces:
  - `pub enum Room { Music, DropTray, ActionCenter, ClipboardText, ClipboardImage, Launcher, Notifications, Extras }` (with `from_name(&str) -> Option<Self>` and `as_name(&self) -> &'static str`)
  - `pub enum WindowMode { Collapsed, Overlay, Floating }`
  - `pub enum MpdState { Stopped, Playing, Paused }`
  - `pub struct TransitionState { pub mode: WindowMode, pub active_room: Room, pub visible: bool, pub opened_while_hidden: bool, pub anim_gen: u64, pub is_animating: bool }` (`Default`: `mode: Collapsed`, `active_room: Music`, `visible: true`, `opened_while_hidden: false`, `anim_gen: 0`, `is_animating: false`)
  - `impl TransitionState`:
    - `pub fn begin_open(&mut self, room: Room, target_mode: WindowMode) -> u64` (bumps `anim_gen`, sets `is_animating = true`, records `opened_while_hidden` if `!self.visible`, returns new token)
    - `pub fn begin_close(&mut self) -> Option<u64>` (returns `None` if already `Collapsed`)
    - `pub fn toggle_visibility(&mut self) -> (bool, u64)` (always bumps `anim_gen` to cancel stale timers, resets `is_animating = false`, forces `mode = Collapsed` when hiding, returns `(new_visible, new_gen)`)
    - `pub fn finish_anim(&mut self, token: u64) -> bool` (returns `true` only if `token == self.anim_gen`!)
    - `pub fn target_mode_for(room: Room) -> WindowMode` (`Room::DropTray => Floating`, all others `=> Overlay`)
    - `pub fn keyboard_mode_for(mode: WindowMode) -> gtk4_layer_shell::KeyboardMode` (`Overlay => Exclusive`, `Floating => OnDemand`, `Collapsed => None`)
  - `pub struct AppState` (visualizer bars/alpha, volume cells, playback/seek cells, `RefCell<TransitionState>`, `current_mpd_state`, `current_playing_file`)
  - `pub struct WindowController` — single place implementing `open_room(room)`, `close()`, `toggle(room)`, `toggle_visibility()`, replacing all 4 copy-pasted animation blocks in the old `engine.rs` (ensuring `KeyboardMode::None` is **always** set on every collapse path, including `btn_rmpc`).

- [ ] **Step 1: Write failing unit tests for `TransitionState`**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_room_target_modes() {
        assert_eq!(TransitionState::target_mode_for(Room::DropTray), WindowMode::Floating);
        assert_eq!(TransitionState::target_mode_for(Room::Music), WindowMode::Overlay);
        assert_eq!(TransitionState::target_mode_for(Room::ClipboardImage), WindowMode::Overlay);
    }

    #[test]
    fn test_stale_timer_token_ignored_after_rapid_toggle() {
        let mut ts = TransitionState::default();
        let t1 = ts.begin_open(Room::Music, WindowMode::Overlay);
        let t2 = ts.begin_close().unwrap();
        assert!(!ts.finish_anim(t1)); // stale open timer must not clear state
        assert!(ts.is_animating);
        assert!(ts.finish_anim(t2));
        assert!(!ts.is_animating);
    }

    #[test]
    fn test_toggle_visibility_cancels_animation_and_resets_mode() {
        let mut ts = TransitionState::default();
        let t_open = ts.begin_open(Room::Music, WindowMode::Overlay);
        let (vis, t_hide) = ts.toggle_visibility();
        assert!(!vis);
        assert_eq!(ts.mode, WindowMode::Collapsed);
        assert!(!ts.is_animating);
        assert!(!ts.finish_anim(t_open));
        assert_ne!(t_open, t_hide);
    }

    #[test]
    fn test_open_while_hidden_restores_hidden_flag() {
        let mut ts = TransitionState::default();
        ts.visible = false;
        let _ = ts.begin_open(Room::Music, WindowMode::Overlay);
        assert!(ts.opened_while_hidden);
        assert!(ts.visible);
    }
}
```

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test state::tests`
Expected: FAIL.

- [ ] **Step 3: Implement `src/state.rs`**

In `WindowController::open_room(room)`:
- Note `Overlay` anchors all 4 edges with `bg_catcher` visible and `KeyboardMode::Exclusive`.
- Note `Floating` anchors `Top` only, hides `bg_catcher` click-close interception, and sets `KeyboardMode::OnDemand`.
- Every `timeout_add_local_once` checks `ts.borrow().anim_gen == token` before mutating window visibility, anchors, CSS classes, or `is_animating`.
- When switching directly from `Overlay` to `Floating` (or vice versa), update anchors cleanly without stalling.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test state::tests`
Expected: PASS (4 tests).

- [ ] **Step 5: Commit**

```bash
git add src/state.rs src/main.rs
git commit -m "feat(m0): add unified cancellable window transition state machine with Overlay and Floating modes"
```

---

### Task 7: `src/toast.rs`, `src/style.css`, and `src/ui.rs` (Preserving Transparency Fix + CSS Hot Reload + `gtk4::Picture` Art)

**Files:**
- Create: `src/toast.rs`
- Modify: `src/style.css`
- Modify: `src/ui.rs`

**Interfaces:**
- Produces:
  - `pub struct ToastBanner { pub widget: gtk4::Revealer, pub fn show(&self, msg: &str, is_error: bool) }` (auto-hides after 2.5s via cancellable token)
  - `pub fn load_css_with_watch(style_path: &Path) -> CssProvider` (loads CSS at `STYLE_PROVIDER_PRIORITY_USER + 100`, watches file with `gio::FileMonitor` to reload on save without restart; returns provider for manual `dynamusic reload-css`)
  - Updated `AppWidgets`: replaces `art_box_a`/`art_box_b`/`art_provider_a`/`art_provider_b` with `art_pic_a: gtk4::Picture`, `art_pic_b: gtk4::Picture` (clipped circular via CSS `border-radius: 50%` + `Overflow::Hidden`), adds `room_tabs: Box`, `room_stack: Stack`, `toast: ToastBanner`, and removes unused duplicate CSS art rules.

- [ ] **Step 1: Add `src/toast.rs` implementing `ToastBanner`**

Revealer anchored at the bottom-center of `main_container` (`SlideUp`, 150ms), CSS classes `.toast-banner` / `.toast-error`. Clicking dismisses immediately.

- [ ] **Step 2: Update `src/style.css`**

- Keep lines 1–9 (`window, window.background { background: transparent; background-color: transparent; }`).
- Introduce `@define-color` variables (`bg_base #282c34`, `bg_surface #21252b`, `accent #61afef`, `ok #98c379`, `danger #e06c75`, `fg_main #ffffff`, `fg_muted #abb2bf`, `fg_dim #5c6370`) and reference them throughout.
- Replace blanket `* { outline: none; box-shadow: none; }` with `*:focus { outline: none; }` plus crisp `:focus-visible { outline: 2px solid alpha(@accent, 0.7); outline-offset: -2px; }` so keyboard navigation stays visible.
- Add styles for `.room-tabs`, `.room-tab-btn`, `.room-tab-btn.active`, `.toast-banner`, `.toast-error`, `.album-art-frame` (`border-radius: 50%; overflow: hidden;`).
- Remove `#dynamic-art-box-a, #dynamic-art-box-b`.

- [ ] **Step 3: Update `src/ui.rs`**

- Load CSS via `load_css_with_watch(&config::style_path())` keeping `STYLE_PROVIDER_PRIORITY_USER + 100`.
- Build compact top room tab strip (`room_tabs`) showing enabled rooms (only `Music` enabled visibly in M0, future room slots cleanly hidden until their milestone flips them on).
- Replace `art_box_a`/`art_box_b` + global `CssProvider`s with `gtk4::Picture` inside circular-clipped `Box` frames (`ContentFit::Cover`, `180x180`).
- Remove `art_provider_a` and `art_provider_b` completely.
- Attach `ToastBanner` via `Overlay` inside `main_container`.
- Keep `window.set_margin(Edge::Top, 0)` and CSS `margin-top: 8px` (or `cfg.ui.margin_top`).

- [ ] **Step 4: Run `cargo check` (or wait until Task 10 wires `main.rs`)**

Verify `cargo check --lib` or check syntax cleanly via `cargo check` on the new modules as wired. (If `src/engine.rs` still references old `AppWidgets` fields temporarily, complete Task 8–10 before running full build, or keep `src/ui.rs` checkable.)

- [ ] **Step 5: Commit**

```bash
git add src/toast.rs src/style.css src/ui.rs
git commit -m "feat(m0): add toast banner, One Dark CSS variables, focus cues, live CSS reload, and Picture art slots"
```

---

### Task 8: `src/player_view.rs` — Shared Visualizer Draw, Progress Seek, Volume & On-Demand Tick Loop

**Files:**
- Create: `src/player_view.rs`

**Interfaces:**
- Produces:
  - `pub fn draw_visualizer(cr: &gtk4::cairo::Context, bars: &[f64], alpha: f64)` (single function shared by both `playing_vis_area` and `paused_vis_area`)
  - `pub fn seek_pct_from_x(x: f64, width: f64, padding: f64) -> f64` (pure helper reused by draw, click, double-click, and drag!)
  - `pub fn format_time(secs: f64) -> String`
  - `pub fn start_volume_worker(latest_vol: Arc<AtomicI32>, notify_rx: async_channel::Receiver<()>, cmd_tx: async_channel::Sender<BackendCommand>)` (non-blocking latest-value coalescing — UI never calls `send_blocking` on scroll!)
  - `pub struct TickScheduler` — wraps `add_tick_callback` / `ensure_running()` so the tick callback **returns `ControlFlow::Break` when idle** (stopped, or paused with bars settled & alpha settled & volume ring faded & seek/wave settled, or window hidden), and wakes back up via `ensure_running()` whenever MPD state changes, user scrolls volume, seeks, expands, or un-hides. Uses real clamped `dt = (now - prev).clamp(0.001, 0.1)` so 120 Hz/144 Hz displays and frame drops stay exact!
  - `pub fn attach(widgets: &AppWidgets, state: &Rc<AppState>, cfg: &Config, cmd_tx: async_channel::Sender<BackendCommand>, bar_targets: Arc<Mutex<Vec<f64>>>) -> PlayerHandles`

- [ ] **Step 1: Write failing unit tests in `src/player_view.rs`**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_seek_pct_from_x_clamps_and_matches_padding() {
        assert!((seek_pct_from_x(9.0, 200.0, 9.0) - 0.0).abs() < 1e-6);
        assert!((seek_pct_from_x(191.0, 200.0, 9.0) - 1.0).abs() < 1e-6);
        assert!((seek_pct_from_x(100.0, 200.0, 9.0) - 0.5).abs() < 1e-6);
        assert_eq!(seek_pct_from_x(-50.0, 200.0, 9.0), 0.0);
        assert_eq!(seek_pct_from_x(999.0, 200.0, 9.0), 1.0);
        assert_eq!(seek_pct_from_x(10.0, 10.0, 9.0), 0.0); // tiny width never panics/divides by 0
    }

    #[test]
    fn test_format_time_handles_negative_and_minutes() {
        assert_eq!(format_time(-3.0), "0:00");
        assert_eq!(format_time(65.9), "1:05");
        assert_eq!(format_time(600.0), "10:00");
    }

    #[test]
    fn test_should_keep_ticking_stops_when_settled() {
        assert!(!should_keep_ticking(false, true, false, 1.0, 3.5, true, 1.0)); // hidden always stops
        assert!(should_keep_ticking(true, true, true, 0.0, 0.0, false, 0.0));    // playing keeps ticking
        assert!(should_keep_ticking(true, false, false, 0.0, 0.0, false, 0.0));  // bars still falling
        assert!(should_keep_ticking(true, false, true, 0.5, 0.0, false, 0.0));   // volume ring fading
        assert!(should_keep_ticking(true, false, true, 0.0, 0.2, false, 0.0));   // wave settling
        assert!(!should_keep_ticking(true, false, true, 0.0, 0.0, false, 0.0));  // fully settled stops
    }
}
```

*(Signature check: `should_keep_ticking(visible: bool, is_playing: bool, bars_settled: bool, volume_alpha: f64, wave_amp: f64, is_gliding: bool, stretch: f64) -> bool`; when `!visible`, always return `false`.)*

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test player_view::tests`
Expected: FAIL.

- [ ] **Step 3: Implement `src/player_view.rs`**

Key fixes included:
- Connect `drag_seek.connect_drag_end` and `drag_seek.connect_cancel` to always clear `cairo_dragging = false`.
- Use `PROGRESS_PADDING = THUMB_RADIUS + 2.0` everywhere via `seek_pct_from_x`.
- Volume scroll stores to `AtomicI32` (`latest_vol`) and calls `try_send(())` (zero UI blocking!).
- `btn_play` / `btn_next` / `btn_prev` / `btn_shuffle` / `btn_repeat` send via `try_send` (`BackendCommand::CycleRepeat` for 3-state Off/All/One icon/tooltip!).
- Crossfade album art via `art_pic_a.set_paintable(texture.as_ref())` / `art_pic_b` — zero `queue_allocate` hacks!

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test player_view::tests`
Expected: PASS (3 tests).

- [ ] **Step 5: Commit**

```bash
git add src/player_view.rs src/main.rs
git commit -m "feat(m0): add player_view with shared visualizer draw, non-blocking volume, and idle-pausing tick loop"
```

---

### Task 9: `src/queue.rs` — Incremental Queue Updates, Command Palette & UX Fixes

**Files:**
- Modify: `src/queue.rs`

**Interfaces:**
- Produces:
  - `pub fn parse_filter_command(text: &str) -> Option<SearchScope>` (recognizes `/1`, `/2`, `/3`, `/4` **and** `/playlist`, `/artist`, `/album`, `/title` case-insensitively!)
  - `pub fn queue_action_target(pos: u32, current_playing_idx: u32) -> Option<u32>` (returns `None` when `pos == current_playing_idx` so "Play Next" never moves the currently playing song!)
  - `pub fn compute_scroll_offset(row_height: f64, first_visible_idx: u32, current_idx: u32) -> f64` (replaces hardcoded `114.0`)
  - Updated `QueuePanel::update(&self, tracks: Vec<TrackData>, is_search: bool, total_len: usize)` — skips full DOM rebuild when the queue slice matches the previous snapshot's `(file_uri, queue_pos, is_playing, title)` keys (updates only `.playing-row` / `.active` classes when only the active track changes!).
  - Adds `suppress_change: Cell<bool>` so clearing the search entry emits **zero** duplicate searches (removes the `set_text(" "); set_text("")` hack!).
  - Removes duplicate `scrolled_window.set_child(Some(&list_box))`.
  - Disables `DropTarget` when `is_search` is active.
  - `save_entry`: `Enter` submits `SaveQueue`, `Escape` cancels back to `"queue"` (stopping propagation so the whole island stays open).
  - `btn_rmpc` emits configured command from `Config::commands.music_client` (via `sh -c` detached) and collapses through `WindowController::close()`.

- [ ] **Step 1: Write failing unit tests in `src/queue.rs`**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_filter_command_supports_numbers_and_names() {
        assert_eq!(parse_filter_command("/1"), Some(SearchScope::Playlist));
        assert_eq!(parse_filter_command("/playlist"), Some(SearchScope::Playlist));
        assert_eq!(parse_filter_command("/2"), Some(SearchScope::Artist));
        assert_eq!(parse_filter_command("/ARTIST"), Some(SearchScope::Artist));
        assert_eq!(parse_filter_command("/3"), Some(SearchScope::Album));
        assert_eq!(parse_filter_command("/album"), Some(SearchScope::Album));
        assert_eq!(parse_filter_command("/4"), Some(SearchScope::Title));
        assert_eq!(parse_filter_command("/title"), Some(SearchScope::Title));
        assert_eq!(parse_filter_command("/unknown"), None);
    }

    #[test]
    fn test_queue_action_target_never_moves_playing_track() {
        assert_eq!(queue_action_target(5, 5), None);
        assert_eq!(queue_action_target(2, 5), Some(5));
        assert_eq!(queue_action_target(8, 5), Some(6));
    }

    #[test]
    fn test_compute_scroll_offset_handles_start_of_queue() {
        assert_eq!(compute_scroll_offset(42.0, 0, 0), 0.0);
        assert_eq!(compute_scroll_offset(42.0, 0, 2), 84.0);
        assert_eq!(compute_scroll_offset(42.0, 10, 13), 126.0);
    }
}
```

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test queue::tests`
Expected: FAIL.

- [ ] **Step 3: Refactor `src/queue.rs`**

Implement the 3 pure helpers and apply all fixes listed in the Interfaces block. Clear search row widgets when the island collapses (`clear_ephemeral_rows()`) to keep resting memory low. Use `row.connect_row_activated` cleanly (or ensure button clicks don't trigger row activation) and keep `j`/`k`/`Up`/`Down`/`Return`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test queue::tests`
Expected: PASS (3 tests).

- [ ] **Step 5: Commit**

```bash
git add src/queue.rs
git commit -m "fix(queue): add incremental updates, named /filters, save Enter/Esc, and drag/action fixes"
```

---

### Task 10: Wire `src/main.rs`, Global Hotkeys & Delete Old `backend.rs` / `engine.rs`

**Files:**
- Modify: `src/main.rs`
- Delete: `src/backend.rs`
- Delete: `src/engine.rs`

**Interfaces:**
- Consumes all modules from Tasks 1–9.

- [ ] **Step 1: Implement `src/main.rs`**

- Parse CLI args via `ipc::parse_cli_args`: if `Some(Ok(cmd))`, call `ipc::send_command(&ipc::socket_path(), &cmd)`, print JSON (`StatusJson`) or message, exit `0` on `ok` else `1`. If `Some(Err(msg))`, print usage to stderr and exit `2`.
- Bind socket via `ipc::bind_listener(&ipc::socket_path())`; exit cleanly on live duplicate instance.
- Set `GSK_RENDERER=cairo` if unset.
- Load `Config` via `config::load_or_create()`.
- Build `AppWidgets`, `WindowController`, `QueuePanel`, `mpd_client` worker + idle watcher, `search` worker, `visualizer` thread, `player_view`, IPC socket listener, and `SIGUSR1`/`SIGUSR2` watcher.
- Attach global key handler on `widgets.window`:
  - `Space` (when expanded, on `Music`/`player_page`, and no `Entry` has focus): toggle play/pause (`BackendCommand::TogglePlay`).
  - `Ctrl+S` (when expanded): switch to `Room::Music`, `view_stack` -> `"queue_page"`, and open `save` UI.
  - `/` (when expanded and search bar not focused): switch to `queue_page`, focus search bar, set `"/"`.
  - `Escape` (when expanded): collapse via `WindowController::close()` (entries consume `Escape` first to clear search/cancel save!).
- Handle IPC commands: `Toggle`, `Open`, `Close`, `VisibilityToggle`, `PlayPause`, `Next`, `Prev`, `ReloadCss`, `StatusJson`.
- Handle `BackendEvent::Toast` -> `widgets.toast.show(...)` and `BackendEvent::ArtLoaded` -> `player_view` crossfade.
- Remove `src/backend.rs` and `src/engine.rs`.
- Register Sway input region workaround (`300ms` `present()` once).
- Ensure socket file is removed on application shutdown (`connect_shutdown`).

- [ ] **Step 2: Run full test suite & compiler checks**

Run:
```bash
cargo test --all-targets
cargo check --all-targets
cargo build --release
```
Expected: ALL unit tests PASS, **0 warnings**, release binary built at `target/release/dynamusic`.

- [ ] **Step 3: Commit**

```bash
git rm src/backend.rs src/engine.rs
git add src/main.rs
git commit -m "feat(m0): wire modular dynamusic runtime, hotkeys, and remove legacy backend/engine"
```

---

### Task 11: Update `README.md`, Install & Measure M0 Memory Baseline

**Files:**
- Modify: `README.md`

- [ ] **Step 1: Update `README.md`**

Document:
- Correct binary name `dynamusic`
- `~/.config/dynamusic/config.toml` and `~/.config/dynamusic/style.css` (with live reload)
- Actual keyboard shortcuts (`Space`, `Ctrl+S`, `/artist` `/album` `/title` `/playlist` & `/1`–`/4`, `Esc`, scroll/right-click album art, double-click progress thumb)
- CLI commands (`toggle`, `open`, `close`, `visibility-toggle`, `play-pause`, `next`, `prev`, `reload-css`, `status --json`) alongside `SIGUSR1` / `SIGUSR2`
- `MPD_HOST` / `MPD_PORT` and `/tmp/mpd.fifo` setup notes
- Accurate runtime dependencies (no `magick` or `mpc` needed anymore!)

- [ ] **Step 2: Install binary (with backup) and smoke-test live on SwayFX**

- Back up `~/.local/bin/wayland-widget` to `~/.local/bin/wayland-widget.pre-m0.bak`.
- Copy `target/release/dynamusic` to `~/.local/bin/dynamusic` and symlink `~/.local/bin/wayland-widget -> dynamusic` (note: `pkill -USR1 wayland-widget` matches the process name, so also update `Mod+X` / `Alt+X` in `sway/config` to `dynamusic toggle music` and `dynamusic visibility-toggle` once the user approves live cutover).
- Stop old `wayland-widget` process, start `dynamusic` detached.
- Smoke test:
  - `dynamusic status --json`
  - `dynamusic toggle music` / `dynamusic close` / `dynamusic visibility-toggle` × 2
  - `dynamusic reload-css`
  - Play/pause via `Space` and button; Repeat cycles Off → All → One
  - Track skip shows art with zero stale flashes
  - Search `/artist`, `/album`, `/title`, `/playlist`, fuzzy search, save playlist (`Ctrl+S` from player view, `Enter` saves, `Esc` cancels)
  - Kill `dynamusic` and check `pgrep -a parec` (zero orphaned `parec` processes!)
  - Restart `dynamusic` and test stale socket handling (`dynamusic play-pause` while stopped prints clean message).

- [ ] **Step 3: Measure and record M0 RAM**

Run:
```bash
pid=$(pgrep -x dynamusic)
grep -E '^(VmHWM|VmRSS|VmSwap):' /proc/$pid/status
grep -E '^(Pss|SwapPss):' /proc/$pid/smaps_rollup
```
Record numbers (both resting after opening/closing Music twice, and peak `VmHWM`). Compare against pre-M0 baseline (**~48 MB true / ~83 MB peak**). If resting true memory grew unexpectedly, investigate before starting M1.

- [ ] **Step 4: Commit `README.md`**

```bash
git add README.md
git commit -m "docs: update README for refactored dynamusic CLI, config, and shortcuts"
```

---

## Self-Review Check (Completed)

1. **Spec coverage:** Every M0 bullet in `docs/superpowers/specs/2026-12-19-unified-pill-design.md` maps directly to Tasks 1–11 (repo cleanup, unused crates, `Cargo.lock`, `config.toml`, CSS migration & live reload, Unix socket CLI + `SIGUSR1`/`SIGUSR2`, `Overlay`/`Floating` modes, visualizer fixes, MPD persistent conn/escaping/IDs/range-crop/3-state-repeat/`AlbumArtist`/windowing, pure-GTK `readpicture` art, search paging/fuzzy/cancel, non-blocking volume, idle-pausing tick loop, `Space`/`Ctrl+S`/`save_entry`, incremental queue, `README.md`, RAM gate). Uncommitted CSS transparency fix is preserved.
2. **Step clarity:** Every task has exact filenames, signatures, failing tests, commands, and commit steps.
3. **Type consistency:** `Room`, `WindowMode`, `SearchScope`, `BackendCommand`, `BackendEvent`, `MpdEndpoint`, `Config`, `IpcCommand`/`IpcResponse`, and `TrackData` (with `album_artist: Option<String>`) match across all tasks.
4. **Review Focus:** All 5 high-risk edge cases have dedicated failing tests in Tasks 2, 3, 4, 5, and 6.
5. **Follow-up plans:** After M0 is verified and its RAM numbers recorded, write focused milestone plans one at a time for M1 (Drop Tray), M2 (Action Center + recording + One Dark `swaylock`), M3 (Clipboard), M4 (Launcher), M5 (Notifications), and M6 (Extras).
