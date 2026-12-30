# Dynamusic

A lightweight **Dynamic Island-style music player widget** for Linux Wayland desktops (Sway, Hyprland, Wayfire, etc.).

Built with Rust, GTK4, and `gtk4-layer-shell` to stay fast and light on memory (optional `mimalloc-alloc` feature available).

---

## Features

- **Lightweight & Native**: Pure GTK4 + Cairo rendering (`GSK_RENDERER=cairo` by default) and the default `glibc` allocator (with optional `--features mimalloc-alloc`), idle-pausing UI ticks, lazy-loaded launcher apps, and pure-GTK album art decoding.
- **Dynamic Island Pill**: Morphs between a compact top-bar pill and an expanded player/queue overlay.
- **Audio Visualizer**: Real-time FFT spectrum visualizer reading from MPD's FIFO (`/tmp/mpd.fifo`) first, with automatic fallback to `parec` (PulseAudio/PipeWire).
- **Queue & Search**: Windowed MPD queue with fuzzy search, named/numbered filters (`/playlist`, `/artist`, `/album`, `/title`), and playlist saving.
- **Live-Reloadable Config & Styling**: TOML configuration at `~/.config/dynamusic/config.toml` and CSS at `~/.config/dynamusic/style.css` (auto-reloaded on save or via `dynamusic reload-css`).
- **Unix Socket CLI & Signals**: Scriptable IPC commands (`dynamusic toggle music`, `dynamusic status --json`, etc.) alongside `SIGUSR1` and `SIGUSR2`.

---

## Requirements

- **Linux** with a **Wayland** compositor supporting `wlr-layer-shell` (Sway, Hyprland, Wayfire, etc.)
- **GTK4** and **gtk4-layer-shell**
- **MPD** (Music Player Daemon)
- **Nerd Fonts** (for UI icons)
- **PulseAudio** or **PipeWire** (`parec`) — optional if you use MPD's FIFO output (`/tmp/mpd.fifo`)

No `magick` (ImageMagick) or `mpc` is required.

---

## Building & Running

### 1. Build the Release Binary
```bash
cargo build --release
```

### 2. Install & Run
```bash
install -m 755 target/release/dynamusic ~/.local/bin/dynamusic
install -m 755 target/release/dynamusic-ctl ~/.local/bin/dynamusic-ctl
dynamusic
```

---

## Configuration

### `config.toml`
On first launch, Dynamusic creates `~/.config/dynamusic/config.toml`. Any omitted key falls back to its built-in default:

```toml
[mpd]
# host = "127.0.0.1"
# port = 6600
# music_dir = "~/Music"

[commands]
music_client = "footclient -e rmpc"

[visualizer]
# source = "auto" | "fifo" | "parec"
source = "auto"
fifo_path = "/tmp/mpd.fifo"
sample_rate = 44100
num_bars = 8
fps = 60

[ui]
collapsed_width = 180
expanded_width = 530
expanded_height = 430
margin_top = 8
```

### `MPD_HOST` & `MPD_PORT`
Environment variables override `[mpd]` in `config.toml`:
- `MPD_HOST` accepts a hostname/IP (including IPv6), `password@host`, or a Unix socket path starting with `/`.
- `MPD_PORT` sets the TCP port (default: `6600`).

### Visualizer FIFO (`/tmp/mpd.fifo`)
With `source = "auto"` (the default), Dynamusic reads PCM samples from `fifo_path` if it exists and falls back to `parec` otherwise. To enable the FIFO output in `mpd.conf`:

```conf
audio_output {
    type    "fifo"
    name    "Visualizer FIFO"
    path    "/tmp/mpd.fifo"
    format  "44100:16:1"
}
```

If you change the FIFO sample rate, match `[visualizer].sample_rate` in `config.toml`.

### Styling (`style.css`)
On first launch, Dynamusic creates `~/.config/dynamusic/style.css` (migrating `~/.config/wayland-widget/style.css` automatically if it exists and the new file does not).

Edits to `style.css` reload automatically while Dynamusic is running. You can also trigger a reload manually with `dynamusic reload-css`.

---

## Controls & Shortcuts

| Action | Control |
| :--- | :--- |
| **Open / Expand** | Click the collapsed top-bar pill |
| **Minimize / Close** | Click outside the expanded player or press `Esc` |
| **Play / Pause** | Click Play/Pause or press `Space` (on the player view) |
| **Repeat Mode** | Click the Repeat button to cycle **Off → All → One** |
| **Volume Control** | Scroll up/down on the album art |
| **Mute / Unmute** | Right-click the album art |
| **Seek** | Click or drag the progress bar |
| **Restart Track** | Double-click the progress bar thumb |
| **Open Queue & Search** | Click the List button (`󰓄`) or press `/` |
| **Filter Search** | Type `/playlist` (`/1`), `/artist` (`/2`), `/album` (`/3`), or `/title` (`/4`) in the search bar |
| **Navigate Queue** | `j` / `k` or arrow keys, `Enter` to play/select |
| **Save Queue as Playlist** | Press `Ctrl+S` while expanded (`Enter` saves, `Esc` cancels) |

---

## CLI & Remote Control

When a Dynamusic instance is already running, prefer **`dynamusic-ctl`** (a lightweight zero-GTK `std`-only binary, `~2ms` vs `~59ms` for spawning the GTK4 binary) to send requests over `$XDG_RUNTIME_DIR/dynamusic.sock` (falling back to `/tmp/dynamusic-<uid>.sock`). `dynamusic` accepts the exact same subcommands for backwards compatibility.

| Command | Description |
| :--- | :--- |
| `dynamusic-ctl toggle [room]` | Toggle expand/collapse (`music`, `launcher`, `clip-text`, `clip-image`, `action_center`, `drop_tray`, `extras`) |
| `dynamusic-ctl open <room>` | Open a specific room or Launcher subpage (`timer`, `calc`, `convert`, `power`, `battery`, `weather`, `theme`) |
| `dynamusic-ctl close` | Collapse the expanded view |
| `dynamusic-ctl visibility-toggle` | Show or hide the widget completely |
| `dynamusic-ctl play-pause` | Toggle MPD playback |
| `dynamusic-ctl next` / `prev` | Skip to the next / previous track |
| `dynamusic-ctl osd-step <action>` | Adjust & show OSD (`vol-up`, `vol-down`, `vol-mute`, `mic-mute`, `bri-up`, `bri-down`) |
| `dynamusic-ctl osd <kind> <0-100> [muted]` | Show OSD directly (`volume` or `brightness`) |
| `dynamusic-ctl reload-css` | Reload `~/.config/dynamusic/style.css` |
| `dynamusic-ctl status --json` | Print current state and track metadata as JSON |

Unix signals are also supported:
- **`SIGUSR1`**: Toggle expand / collapse
- **`SIGUSR2`**: Toggle show / hide

### Sway Configuration (`~/.config/sway/config`)
```sway
# Toggle cards
bindsym $mod+x exec ~/.local/bin/dynamusic-ctl toggle music
bindsym $mod+Mod1+d exec ~/.local/bin/dynamusic-ctl toggle launcher
bindsym $mod+Mod1+c exec ~/.local/bin/dynamusic-ctl toggle clip-text
bindsym $mod+Mod1+v exec ~/.local/bin/dynamusic-ctl toggle clip-image

# Fast hardware volume & brightness OSD keys
bindsym --locked XF86AudioRaiseVolume exec ~/.local/bin/dynamusic-ctl osd-step vol-up
bindsym --locked XF86AudioLowerVolume exec ~/.local/bin/dynamusic-ctl osd-step vol-down
bindsym --locked XF86AudioMute exec ~/.local/bin/dynamusic-ctl osd-step vol-mute
bindsym --locked XF86AudioMicMute exec ~/.local/bin/dynamusic-ctl osd-step mic-mute
bindsym --locked XF86MonBrightnessUp exec ~/.local/bin/dynamusic-ctl osd-step bri-up
bindsym --locked XF86MonBrightnessDown exec ~/.local/bin/dynamusic-ctl osd-step bri-down

# Toggle visibility alongside Waybar
bindsym Mod1+x exec killall -SIGUSR1 waybar, exec ~/.local/bin/dynamusic-ctl visibility-toggle
```

### Hyprland Configuration (`~/.config/hypr/hyprland.conf`)
```hypr
bind = $mainMod, X, exec, dynamusic-ctl toggle music
bind = ALT, X, exec, killall -SIGUSR1 waybar; dynamusic-ctl visibility-toggle
```
