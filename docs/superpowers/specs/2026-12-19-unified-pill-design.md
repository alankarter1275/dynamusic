# Dynamusic Unified Pill — Design Document

Date: 2026-12-19
Repository: `/home/kunalsingh/Projects/dynamusic`

---

## 1. Intent and Why

Today this laptop runs a patchwork of separate desktop tools that look different, have separate configs, and suffer slow cold starts on a 5400 RPM hard drive:

- `dynamusic` (`wayland-widget`) for music
- `ripdrag` (invoked from Yazi `Shift+R`) for dragging files to other apps — takes a few seconds to start from cold
- `foot` + `fzf` + `chafa` scripts (`clip-toggle`, `cliptext.sh`, `clipmenu.sh`) for text and image clipboards
- `fuzzel` (kept warm by `vmtouch`) for app launching, power menu, power mode, and notification history fallback
- `dunst` + `sway-notif-center` for notifications
- `screenrecord.sh` (`wl-screenrec`) with no persistent on-screen recording indicator
- Scattered scripts/TUIs for power profiles, volume, brightness, Wi-Fi (`impala`), and Bluetooth (`bluetui`)

**Goal:** Grow `dynamusic` from a music widget into **one fast, cohesive Dynamic Island pill** written in Rust + GTK4 that joins these frontends under one One Dark visual language, eliminates cold-start popups, and keeps real memory usage disciplined on low-end hardware — **without** rebuilding trusted background helpers or compromising instant screen locking.

---

## 2. Goals, Non-Goals, and Anti-Goals

### Goals
- **One always-on GTK4 pill** at the top center (coexisting with Waybar for now, structured so Waybar can optionally be absorbed later).
- **Zero cold-start UX** for music, file drag-and-drop, quick controls, clipboard browsing, app launching, notifications, and extras — because the pill is already running.
- **Keep reliable data backends and scripts**: keep `wl-paste` + `cliphist` watchers and their existing databases/pinned vaults; keep `wl-screenrec` workflow semantics; keep `impala`/`bluetui` one click away; keep `tlp`, `wpctl`, `brightnessctl`, and `swaylock`.
- **Unified One Dark theme** (`#282c34` base, `#21252b` border/surface, `#61afef` accent, `#98c379` ok, `#e06c75` danger, `Adwaita Sans` + `JetBrainsMono Nerd Font Propo`) shared across the pill, notification toasts, and `swaylock`.
- **Disciplined memory usage**, verified by measuring real memory (`Pss + SwapPss` and `VmHWM`) after every milestone.
- **Clean, modular Rust codebase** replacing the current 1,650-line monolithic `src/engine.rs`, fixing all known bugs from the initial review.

### Non-Goals (explicitly out of scope for this project)
- **Replacing `swaylock` with an in-pill or Caelestia-style lockscreen.** Keep `swaylock` for instant locking on lid close/wake; only restyle `~/.config/swaylock/config` to match One Dark.
- **Replacing `wl-paste` / `cliphist` background watchers.** Only the *frontend* moves into the pill.
- **Rewriting `fuzzel-secret-service` or `cmd-polkit-agent`.** Their security/password logic stays isolated in their own processes.
- **Replacing `bluetui` or `impala` completely.** The pill provides fast toggles and basic device/network connect; full TUI clients remain one-click fallbacks for advanced cases.
- **Replacing Waybar right now.** Waybar keeps workspaces, clock/date, and battery for the time being.
- **Replacing `swayidle` or `swaybg`.**

### Anti-Goals (would count as failure even if it works)
- **Slowing down lid close or wake from sleep** (e.g., by putting lockscreen duties inside a large app that gets swapped out to the 5400 RPM disk).
- **Retaining heavy view state after closing a panel** (thumbnails, decoded clipboard images, app icons, search lists) so memory climbs uncontrollably over a workday.
- **Breaking existing clipboard history or pinned vaults** (`~/.cache/cliphist/*.db`, `~/.local/share/cliphist_pinned/`, `~/.local/share/cliphist_text_pinned/`).
- **Adding GPU blur or always-on 60–144 Hz animation loops** that drain CPU/GPU on Intel UHD 605 when idle or hidden.
- **Losing existing functionality during migration** (e.g., `screenrecord.sh` copying the finished file URI and opening `waytator`, Waybar's notification count/clear controls, `Alt+X` hide/show synced with Waybar).

---

## 3. Hardware, System & Baseline Constraints

### Machine
- CPU: Intel Pentium Silver N5030 (4 cores @ 1.10–3.10 GHz)
- RAM: 3.6 GiB total + zram/swap (frequently ~1.1 GiB available under normal use)
- GPU: Intel GeminiLake UHD Graphics 605 (shared RAM; SwayFX has `blur disable` deliberately)
- Disk: 1 TB 5400 RPM HDD (cold starts and swapping out/in are noticeably slow)
- Display: 1366 × 768 @ 60 Hz
- Desktop: SwayFX (`XDG_CURRENT_DESKTOP=sway:wlroots:swayfx`)

### Existing Desktop Setup & Measured Memory Baseline (2026-12-19)

Measured from `/proc/<pid>/status` and `/proc/<pid>/smaps_rollup`:

| Process | Status | Peak (`VmHWM`) | Current RSS | Swap | True share (`Pss + SwapPss`) |
| :--- | :--- | :---: | :---: | :---: | :---: |
| `wayland-widget` (`dynamusic`) | Upgraded in place | ~83 MB | ~44 MB | ~21 MB | **~48 MB** |
| `dunst` | Replaced (M5) | ~29 MB | ~20 MB | ~4 MB | **~12 MB** |
| `sway-notif-center` | Replaced (M5) | ~22 MB | ~9 MB | ~3 MB | **~6 MB** |
| `vmtouch` (pins `fuzzel` + fonts) | Retired (M4) | ~17 MB | ~15 MB | ~0 MB | **~5 MB** |
| **Subtotal of replaced/upgraded** | | **~151 MB** | **~88 MB** | **~28 MB** | **~71 MB** |
| `waybar` | Kept for now | ~65 MB | ~29 MB | ~10 MB | ~20 MB |
| `fuzzel-secret-service` | Kept separate | ~32 MB | ~13 MB | ~12 MB | ~18 MB |
| `cmd-polkit-agent` | Kept separate | — | ~6 MB | — | — |
| `wl-paste` × 2 (`cliphist`) | Kept separate | — | ~4 MB | — | — |
| `mpdris2-rs` | Kept separate | — | ~2.4 MB | — | — |

### Existing Config & Integration Points to Respect
- Sway config: `~/dotfiles/sway/.config/sway/config`
  - `Mod+X`: toggle music expand/collapse (`pkill -USR1 wayland-widget`)
  - `Alt+X`: toggle Waybar + pill visibility (`killall -SIGUSR1 waybar, exec pkill -USR2 wayland-widget`)
  - `Mod+D`: `fuzzel --cache=/tmp/fuzzel-cache`
  - `Mod+V`: `~/.local/bin/clip-toggle clipmenu` (image clipboard)
  - `Mod+C`: `~/.local/bin/clip-toggle cliptext` (text clipboard)
  - `Mod+Print` / `Mod+Shift+Print`: `~/.local/bin/screenrecord.sh full|region`
  - `Print` / `Shift+Print`: `~/.local/bin/screenshot.sh full|region`
  - `Mod+Escape` / `swayidle` (timeout 300, `before-sleep`): `pgrep -x swaylock || swaylock -f`
  - `swayidle`: `timeout 150` dim via `brightnessctl`, `timeout 600` DPMS off
  - Media/HW keys: `wpctl` (volume/mic mute), `brightnessctl`, `playerctl`
- Waybar config: `~/dotfiles/waybar/.config/waybar/config.jsonc`
  - `custom/power`: reads `~/.local/bin/power-state`, runs `~/.local/bin/power-mode`, refreshed by `pkill -RTMIN+8 waybar`
  - `custom/notifications`: currently runs `dunstctl count history` (1s), left-click `pkill -USR1 -f sway-notif-center`, right-click `dunstctl history-clear`
- Yazi keymap: `~/dotfiles/yazi/.config/yazi/keymap.toml`
  - `R` (`Shift+R`): `shell "ripdrag -a -x %s" --confirm`
- Clipboard vaults & DBs:
  - `~/.cache/cliphist/text.db` (max 250 items), `~/.local/share/cliphist_text_pinned/` (`.txt` files, currently 28)
  - `~/.cache/cliphist/image.db` (max 100 items), `~/.local/share/cliphist_pinned/` (`.png` files, currently 26)
- Notes directory: `~/Notes` (already referenced by `cliptext.sh`)
- Swaylock config: `~/.config/swaylock/config` (currently Catppuccin Mocha `#1e1e2e` / `#89b4fa` — to be aligned to One Dark)
- Reusable sibling reference (read-only ideas, do not couple to or depend on them):
  - `~/Projects/sway-notif-center/src/main.rs`: markup stripping, app-icon mapping, timestamp formatting
  - *(Note: `~/Projects/unified-launcher` is intentionally NOT used, imported, or depended on.)*
- **Existing uncommitted changes in `dynamusic`:** `src/style.css` (lines 1–9: `window.background` transparency) and `src/ui.rs` (CSS provider priority raised to `USER + 100`). Preserve this fix during refactoring (setting album-art providers slightly higher than the base stylesheet so cascade order is explicit).

---

## 4. Approaches Considered

### UI Toolkit Choice
- **GPUI (rejected):** Lacks mature Linux/Wayland outbound drag-and-drop (cannot replace `ripdrag`), has heavy compile times/memory on an N5030 with 3.6 GiB RAM, and favors GPU buffers over CPU-light Cairo rendering.
- **Slint (rejected):** Lacks native Wayland layer-shell (existing `sway-notif-center` has to fake overlays by parking off-screen at `x=1366`) and lacks proven outbound Wayland drag-and-drop for replacing `ripdrag`.
- **GTK4 + Cairo + `gtk4-layer-shell` (chosen):** Already powers `dynamusic`, handles transparent layer-shell morphing on SwayFX, natively supports outbound Wayland file drag-and-drop (`DragSource` with file URI list), decodes images natively via `gdk-pixbuf` (no `magick` or `chafa` needed), and runs with `GSK_RENDERER=cairo` using shared system libraries.

### Lockscreen Choice
- **In-pill / Caelestia-style lockscreen (rejected):** On 3.6 GiB RAM with a 5400 RPM disk, idle apps swap out over hours (`dynamusic` already had ~21 MB in swap during review). Putting lock duties inside a large widget risks the exact multi-second wake delay and exposed desktop flash experienced with Caelestia, and a crash while locked traps Sway on a red screen.
- **Keep `swaylock`, themed to One Dark (chosen):** Tiny, instant on lid close and wake from swap, proven reliable.

### Process Architecture Options
1. **Option A — One modular GTK4 pill app, lazy-loaded rooms (chosen):**
   - *Pros:* Lowest combined memory (pays GTK4 base cost once), zero cold-start delays on HDD, seamless morphing between rooms, simplest codebase for one user, easy future path to absorbing Waybar.
   - *Cons:* A crash takes down the pill and notifications together (mitigated by clean code, removing panics/unwraps, keeping password/clipboard helpers separate, and optional Sway auto-restart).
2. **Option B — Smaller pill + separate popup processes for launcher/clipboard:**
   - *Pros:* Fault isolation per tool.
   - *Cons:* Keeps HDD cold-start delays, keeps `vmtouch` pinning ~15 MB, breaks visual cohesion.
3. **Option C — Split background daemon + separate pill UI window:**
   - *Pros:* UI crashes never lose queued notifications or dropped files.
   - *Cons:* Since the collapsed pill must stay visible at all times anyway, this runs two permanent processes with extra wiring and complexity for minimal gain on a single-user laptop.

---

## 5. Architecture & Design

### High-Level Shape
One Rust + GTK4 binary with a **single-instance always-on pill** plus a **tiny CLI client path** (same binary, fast exit when invoked with subcommands) that talks to the running pill over a Unix domain socket (`$XDG_RUNTIME_DIR/dynamusic.sock`).

```text
CLI / Sway / Yazi / Waybar ──(Unix socket)──► running pill process
   SIGUSR1 / SIGUSR2 (legacy compat) ───────►   ├─ Core: state machine, morph animator, config, theme, IPC
                                                ├─ Collapsed Pill: Arch idle | Music+vis | Recording dot | DND/Notif dot
                                                ├─ Room: Music (MPD + queue/search + CAVA visualizer)
                                                ├─ Room: Drop Tray (outbound file drag, replaces ripdrag)
                                                ├─ Room: Action Center (audio, brightness, power, TLP, coffee, DND, Wi-Fi, BT, rec)
                                                ├─ Room: Clipboard (fronting cliphist DBs + pinned vaults)
                                                ├─ Room: Launcher (app search + launch + calculator)
                                                ├─ Room: Notifications (history + D-Bus popup toasts)
                                                └─ Room: Extras (notes, clock/calendar, weather)

Kept external & untouched in logic:
  swaylock (themed One Dark) | wl-paste + cliphist watchers | screenrecord.sh/wl-screenrec
  fuzzel-secret-service | cmd-polkit-agent | waybar | bluetui / impala (fallback buttons)
```

### Lazy-Load / Unload-on-Close Memory Contract
To keep resting memory tight on 3.6 GiB RAM:
- **Always resident (minimal):** collapsed pill widgets, `AppState`, active config, notification metadata buffer (capped), dropped file path list (paths only, no thumbnails), MPD idle watcher.
- **Built/populated on open, dropped on close (or after a short idle grace period, e.g., 5–10s):**
  - Decoded clipboard image thumbnails and full-size previews
  - Launcher `.desktop` icon textures and filtered row widgets
  - Queue/search result row widgets (use virtualized/reused rows or clear on close)
  - Music album art textures when collapsed (optional small LRU cap of 1–2)
  - Weather view data (cached on disk, refreshed lazily only when opened and stale)
  - Notes editor buffer (written to disk on edit/close, unloaded on close)
- **Animation discipline:** The GTK frame tick callback runs **only while something actually needs animating** (playing visualizer when visible & unhidden, progress bar while expanded & playing, volume ring fading, seek gliding, morph transition). When stopped, paused after settling, or hidden via `SIGUSR2`, CPU wakes drop to zero.

### Navigation & User Experience
- **Direct hotkeys** open the expanded pill straight into the right room (and pressing the same hotkey or `Esc` / clicking outside collapses it):
  - Music (existing `Mod+X`)
  - Drop Tray (triggered automatically by `yazi` `Shift+R` → `dynamusic drop <paths...>`)
  - Action Center (new hotkey, e.g. `Mod+Shift+A` — configurable)
  - Clipboard Text / Image (takes over `Mod+C` / `Mod+V`)
  - Launcher (takes over `Mod+D`)
  - Notifications (triggered from Waybar bell click or hotkey, e.g. `Mod+N`)
  - Extras (tab inside pill, optional hotkey)
- **Compact room tab strip** inside the expanded pill lets you click or press `Ctrl+1..7` / `Tab` to switch between rooms smoothly without closing.
- **Collapsed pill priority states** (compact width matching Waybar height `27px` outer, `margin-top: 8px`):
  - Active recording indicator (red pulsing dot + elapsed timer, click opens recording stop/action)
  - Active drop tray badge (small count when files are staged, click opens Drop Tray)
  - Music playing/paused (title + 8-bar visualizer)
  - Idle Arch logo (plus subtle DND/unread dot when relevant)
- **Layer-shell sizing & expanded box behavior *(our call)*:** The collapsed pill stays tiny and anchored only `Top` (matching Waybar height `27px`, `margin-top: 8px`). Just like `dynamusic` today, opening a room **smoothly expands the pill into a full card/box** (comfortably sized per room, not crammed into the small pill). The state-machine helper in M0 supports **two expanded window modes** with cancellable timers (eliminating the 4 copy-pasted animation blocks in current `engine.rs`):
  - **Normal overlay mode** (Music, Action Center, Clipboard, Launcher, Notifications, Extras): anchored all edges with the full-screen transparent `#bg_catcher` and `KeyboardMode::Exclusive` so clicking outside or pressing `Esc` closes it.
  - **Floating non-blocking mode** (Drop Tray only): anchored `Top` only, sized strictly to the compact Drop Tray card, `KeyboardMode::OnDemand`, with **no** full-screen `#bg_catcher` — so browsers/chat apps underneath stay uncovered and accept dropped files directly without ever re-anchoring mid-drag. Closes via `Esc`, hotkey, close button, or optional auto-clear after drag.
- **Toast popups (Milestone 5):** Separate small layer-shell popup surface (anchored top-right below Waybar by default, configurable to under-pill) that does **not** steal focus (`KeyboardMode::None`).

### Configuration & Theming
- Single config file: `~/.config/dynamusic/config.toml` (auto-created with documented defaults on first run), covering:
  - MPD host/port/password/music dir
  - Terminal & optional TUI launch commands (`rmpc`, `impala`, `bluetui`, `wiremix`, `jolt` — removing hardcoded `swaymsg` + `footclient`)
  - Visualizer source (`auto` / `fifo` / `parec`), FIFO path, sample rate, bar count, FPS
  - Pill dimensions, anchor/margin, toast corner
  - Hotkey hints/room order, weather location & refresh interval
  - Feature toggles per room (so any room can be disabled cleanly if desired)
- Single stylesheet: `~/.config/dynamusic/style.css` (migrated smoothly from `~/.config/wayland-widget/style.css` on first run if present, otherwise generated from bundled One Dark defaults), **with live reload** via `gio::FileMonitor` and `dynamusic reload-css`.
- Use CSS `@define-color` variables so future theme changes stay in one place.

### IPC CLI Contract
Unix socket at `$XDG_RUNTIME_DIR/dynamusic.sock` (line-delimited JSON or simple commands; keep `SIGUSR1` = toggle expand, `SIGUSR2` = toggle visibility synced with Waybar). Supported commands grow with each milestone:
- M0: `toggle [room]`, `open <room>`, `close`, `visibility-toggle`, `play-pause`, `next`, `prev`, `reload-css`, `status --json`
- M1: `drop <path>...`, `drop-clear`
- M2: `record-toggle full|region [--audio]`, `record-status`, `dnd toggle|on|off`, `coffee toggle|on|off`
- M5: `notif count`, `notif clear`, `notif list`, `notif dismiss-all`

*(If the pill isn't running yet when a CLI command like `drop` runs, exit cleanly with a clear error message — never hang.)*

---

## 6. Milestones & Acceptance Criteria

Every milestone ends with:
1. Automated unit tests passing for its pure logic (`cargo test`)
2. Manual smoke check on SwayFX
3. **Memory check** recorded (`Pss + SwapPss` resting + `VmHWM` peak after opening and closing the new room twice)
4. Clean git commit

### Milestone 0 — Foundation Cleanup, Bug Fixes & Refactor
- Break `src/engine.rs` (1,650 lines) into focused modules (`state`, `mpd_client`, `search`, `player_view`, `visualizer`, `ipc`, `config`, `ui`).
- Add `config.toml` and Unix-socket CLI (preserving `SIGUSR1`/`SIGUSR2`).
- Rename/dual-name cleanly so `dynamusic` is the primary binary name (install symlink or update Sway binding during cutover; keep existing `~/.config/wayland-widget/style.css` migration path).
- Preserve the existing uncommitted CSS transparency fix; put art providers above base stylesheet explicitly.
- Fix all bugs identified in the code review:
  - Delete stray 0-byte `}` file; remove unused `glib-unix` and `libc` crates; commit `Cargo.lock` for reproducible builds.
  - Visualizer: track and cleanly kill/wait `parec` child; fix `fall_counters` `u32` overflow; check playing flag before draining/reading stale audio; configurable sample rate; remove `.unwrap()` panics on spawn/lock; refactor DSP helpers so unit tests test the real production functions.
  - MPD backend: single persistent connection with reconnect; proper escaping (fix `SmartInsert` unescaped URI and `load`/`save` double-escaping); `PlayNext` uses returned song ID and actually queues next instead of interrupting; range `delete start:end` for cropping; proper 3-state Repeat cycle (`Off → All → One`); album matching by `AlbumArtist` + `Album`; surface errors to an in-pill toast banner.
  - Search: use `list album` / `list artist` + MPD `window` paging; fix empty `artist` scope; fix duplicate flush block; fix double-search on filter click; disable drag-drop in search view; real fuzzy matching on cached results; fix `Play Next` on currently playing row.
  - Album art: replace CSS `background-image` + `magick` + `mpc` with native `gtk4::Picture` / `gdk-pixbuf` + direct MPD `readpicture`; check generation guard on fresh fetches too; remove `queue_allocate` hacks and fixed `_temp.jpg`.
  - UI & controls: non-blocking channel sends (`try_send` / latest-value cell for volume); stop tick callback when idle/hidden/settled; fix `dt` clamp for non-60Hz displays; cancel pending animation timers on rapid toggle; `btn_rmpc` releases keyboard mode and uses configured command instead of hardcoded `swaymsg`+`footclient`; wire `Space` play/pause; `Ctrl+S` switches to queue page; `save_entry` handles `Enter` and `Escape`; fix `cairo_dragging` stuck state on cancel; fix `btn_queue` hardcoded `114.0` scroll; remove duplicate `set_child`; keep keyboard focus cues visible.
  - Update `README.md` to match reality.
- **Done when:** All bugs above are fixed, `dynamusic` runs cleanly with zero warnings, and resting/peak memory is equal to or lower than today's ~48 MB true / ~83 MB peak.

### Milestone 1 — Instant File Drop Tray (Replaces `ripdrag`)
- `dynamusic drop <paths...>` stages file paths in the pill and opens the Drop Tray immediately (deduplicating paths, skipping missing files with a warning toast).
- **Expanded window mode:** Opens in the **floating non-blocking mode** (no full-screen overlay behind it) so target apps stay visible and reachable.
- Shows compact file rows inside the expanded Drop Tray box with name, size, file-type icon (and lazy thumbnail only for small images while open, cleared on close).
- Supports **native outbound Wayland drag-and-drop** (`text/uri-list`) for single files and a "Drag All" handle, plus per-file remove, "Clear All", and optional auto-clear-after-drag toggle (matching `ripdrag -a -x` semantics).
- Update Yazi `keymap.toml` `R` binding to call `dynamusic drop %s` (keeping old `ripdrag` line commented for easy rollback).
- **Done when:** Pressing `Shift+R` on single and multiple files in Yazi opens the Drop Tray instantaneously and files drag cleanly into a browser/chat app without hanging or leaking thumbnails on close.

### Milestone 2 — Unified Action Center, Screen Recording Indicator & Themed `swaylock`
- Action Center room with:
  - Speaker volume + mic mute sliders/toggles (`wpctl`)
  - Brightness slider (`brightnessctl`)
  - Wi-Fi toggle + quick saved/nearby list (`iwctl`), plus button to open `impala`
  - Bluetooth toggle + quick paired/connected list (`bluetoothctl`), plus button to open `bluetui`
  - Coffee mode toggle (keeps screen awake via `systemd-inhibit` child managed cleanly inside the app)
  - Do Not Disturb toggle (wired into M5 notifications; persists across restarts or resets per config)
  - Power mode selector *(our call)*: **3 simple buttons (`Performance`, `Balanced`, `Power Saver`)** matched to the installed **TLP 1.11** (which outputs `balanced/BAL`, not the older `AC`/`BAT` strings). Uses non-interactive `sudo -n tlp ...` when allowed, falling back to `pkexec tlp ...` if a password is needed, and sends `pkill -RTMIN+8 waybar`. Also update `~/.local/bin/power-state` to parse TLP 1.11's profile output so Waybar stays in sync.
  - Power actions with inline confirmation (Lock → `swaylock -f`, Logout → `swaymsg exit`, Reboot, Shutdown)
  - Screen recording controls (Full / Region / `+Audio` calling `~/.local/bin/screenrecord.sh` semantics — or invoking the script directly so `wl-copy` + `waytator` stay untouched — plus live red dot + elapsed timer on the collapsed pill while `wl-screenrec` is active; clicking stops it cleanly)
- Restyle `~/.config/swaylock/config` to One Dark (`#282c34` background, `#61afef` verify/accent ring, `#98c379` key highlight, `#e06c75` wrong, `#abb2bf` text, matching `JetBrainsMono Nerd Font`). Backup old config first.
- **Done when:** Every control works on SwayFX, Waybar's power mode stays in sync with TLP 1.11, `swaylock` matches One Dark and still locks/wakes instantly, and recording indicator tracks `wl-screenrec` accurately.

### Milestone 3 — Unified Clipboard Frontend (Keeps `wl-paste` + `cliphist`)
- Leaves `wl-paste` + `cliphist` watchers running in `sway/config` untouched.
- Opens the pill into a full, comfortable expanded box (same morphing pattern as Music) with two sub-tabs: **Text** and **Images** (each with **History** and **Pinned** toggles), opening directly to the right tab via `Mod+C` / `Mod+V`.
- Reads `~/.cache/cliphist/text.db` and `image.db` via `cliphist list` / `cliphist decode`, plus pinned folders `~/.local/share/cliphist_text_pinned/*.txt` and `~/.local/share/cliphist_pinned/*.png`.
- Core actions: fuzzy search (text), pin/unpin (preserving existing filename hash convention so existing 28 text + 26 image pins stay fully compatible!), delete (`gio trash` when unpinning, matching existing scripts), copy back via `wl-copy`, and multi-select actions.
- On-demand actions using installed tools *(zero resting RAM cost — launched only when clicked)*:
  - Edit image in **`waytator`** (`--save-path ... --close-on-copy -`, updating pinned files in place; note `satty` is not installed)
  - Fullscreen image viewer via **`swayimg`**
  - Text-from-image OCR via **`tesseract`** (copies extracted text to clipboard + toast)
  - Edit text item in **`l3afpad`** (preserving existing temp-file round-trip)
  - Save text to `~/Notes` (discrete or combined multi-select) / save image to `~/Pictures/Screenshots`
  - "Wipe unpinned history" action with inline confirmation
- **Memory rule:** Decode image thumbnails lazily only for visible rows while open (using `gdk-pixbuf` scaled thumbnails in a small bounded cache); **drop all decoded image textures and list rows immediately when the Clipboard room closes**.
- Update Sway `Mod+C` / `Mod+V` to call `dynamusic toggle clip-text` / `clip-image` (keeping `clip-toggle` installed as rollback).
- **Done when:** All existing history, pinned items, and script actions work inside the expanded box, copying text and images works in browsers/apps, and memory drops back near resting baseline after closing the view.

### Milestone 4 — App Launcher (Replaces `fuzzel` + `vmtouch`)
- Clean, fresh implementation inside `dynamusic` (no dependency on or import from `unified-launcher`, and no pinned-app slots or folder-pinning UI):
  - Crawls standard `.desktop` app entries (`/usr/share/applications`, `~/.local/share/applications`, Flatpak/Snap exports if present) asynchronously once on startup (tiny text structs; refreshes when folders change).
  - Fast fuzzy search, keyboard-first navigation (`Up`/`Down`/`Enter`/`Esc`), and inline quick calculator for math expressions.
  - Optional user-defined quick commands configured in `config.toml`.
- **Memory rule:** Load app icon textures lazily only while the Launcher room is open and release them on close.
- Launch apps cleanly detached (e.g., `swaymsg exec --` or `setsid`).
- Update Sway `Mod+D` to call `dynamusic toggle launcher`, then disable `vmtouch.service` (re-enabling is trivial if desired).
- **Done when:** `Mod+D` opens instantaneously with zero HDD stall, app launching and calculator work cleanly, and `vmtouch` (~15 MB RSS / ~5 MB Pss) is no longer needed.

### Milestone 5 — Notifications & Notification Center (Replaces `dunst` + `sway-notif-center`)
- Claims `org.freedesktop.Notifications` on the session D-Bus (and stops `dunst` + `sway-notif-center` during cutover).
- Renders clean One Dark toast popups on a lightweight non-focus-stealing layer-shell surface: app icon/glyph, summary, body (markup stripped safely), progress bar, urgency accent border, action buttons, click-to-act / right-click dismiss / stack duplicates, timeout rules per urgency, DND suppression wired to Action Center.
- Stores bounded in-memory history (configurable cap, e.g., 100 items, optionally saved cleanly to disk across restarts) displayed in the Notifications room with individual dismiss, action replay where valid, and Clear All.
- Updates Waybar `custom/notifications` to use `dynamusic notif count`, `dynamusic toggle notifications`, and `dynamusic notif clear` (replacing `dunstctl` and `sway-notif-center`).
- Reuses markup-cleaning/icon-mapping helpers from `~/Projects/sway-notif-center/src/main.rs`.
- **Done when:** `notify-send` (including actions and progress hints like `screenrecord.sh` uses), DND, history, and Waybar bell all work reliably with `dunst` and `sway-notif-center` disabled (~18 MB true / ~51 MB peak freed).

### Milestone 6 — Extras (Notes, Clock/Calendar, Weather)
- **Quick Notes:** Lightweight scratchpad + list synced directly with `~/Notes/*.txt` (compatible with existing notes created from `cliptext.sh`). Writes cleanly on save/close, unloads buffer when closed.
- **Clock & Calendar:** Clean large clock, date, and interactive month calendar (no background timers when closed).
- **Weather:** On-demand fetch (e.g., `wttr.in` or Open-Meteo, configurable city/coords, disk-cached with configurable TTL) — **never** fetches while idle or on boot unless the room is opened and cache is stale.

### Future / Deferred Ideas (separate projects later)
- Optional custom One Dark popup skin for `cmd-polkit-agent` and `fuzzel-secret-service` (keeping their backend processes separate).
- Optional full Waybar replacement (absorbing workspaces, clock/date, battery into the same app).
- Dynamic album-art accent tinting for music/visualizer.
- MPRIS2 multi-player support (Spotify, Firefox/YouTube, `mpv`) alongside MPD.
- Synced `.lrc` lyrics tab.

---

## 7. Memory Measurement Contract & Targets

Measure after every milestone with:
```bash
pid=$(pgrep -x dynamusic || pgrep -x wayland-widget)
grep -E '^(VmHWM|VmRSS|VmSwap):' /proc/$pid/status
grep -E '^(Pss|SwapPss):' /proc/$pid/smaps_rollup
```

- **Targets (not hard promises — measured honestly at every step):**
  - Resting (pill closed, after opening/closing active rooms twice): **~55–70 MB true memory (`Pss + SwapPss`)** — roughly matching or beating today's **~71 MB** combined true share across `dynamusic`, `dunst`, `sway-notif-center`, and `vmtouch`.
  - Active peak (`VmHWM`): **~95–125 MB** — below today's **~151 MB** combined peak.
- **Rule:** If any single milestone increases resting `Pss + SwapPss` by more than ~10 MB after closing its room, stop and investigate/trim caches before starting the next milestone.

---

## 8. Left to the Builder

The builder can freely decide:
- Exact crate versions/choices for TOML config, D-Bus (`zbus`), fuzzy matching (`fuzzy-matcher` or `nucleo-matcher`), calculator, HTTP client (if any — lightweight or shelling out to `curl` for rare weather fetches), and icon/thumbnail helpers.
- Exact internal module layout, trait boundaries, and socket wire format (plain line commands vs JSON lines).
- Exact visual spacing, animations, room order, and icon glyphs within the established One Dark style.
- Exact default hotkeys (so long as they don't collide with existing Sway bindings and are configurable in `config.toml`).
- Backup naming when updating `~/.config/swaylock/config`, `sway/config`, `waybar/config.jsonc`, and `yazi/keymap.toml`.
