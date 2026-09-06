# Dynamusic 🎵

A lightweight, snappy **Dynamic Island style music player widget** built for Linux Wayland desktops (Sway, Hyprland, etc.).

Designed specifically to run fast and use minimal system resources (~60–80 MB RAM) on low-end machines.

---

## ✨ Features

- **Ultra Lightweight & Fast**: Optimized memory footprint using Cairo rendering and `mimalloc` memory allocator.
- **Dynamic Island Design**: Smoothly morphs between a compact top bar pill when idling and an expanded control center when opened.
- **Fluid Native Visualizer**: Real-time audio spectrum visualizer using PulseAudio/PipeWire and spring-based physics for smooth movement.
- **Circular Album Art**: Automatically fetches and displays album art with smooth crossfade transitions.
- **Interactive Queue & Search**: Integrated queue view with fuzzy search and filter scope options (`/artist`, `/album`, `/title`, `/playlist`).
- **Customizable Styling**: User-editable CSS located at `~/.config/wayland-widget/style.css`.
- **IPC Support**: Toggle widget visibility remotely via `SIGUSR1` signal (great for Waybar or Sway keybindings).

---

## 🛠️ Requirements

- **Linux** with a **Wayland** compositor (Sway, Hyprland, Wayfire, etc.)
- **MPD** (Music Player Daemon) running locally on port 6600
- **PulseAudio** or **PipeWire** (for the audio visualizer)
- **Nerd Fonts** (for icons)

---

## 🚀 Building & Running

### 1. Build the Release Binary
```bash
cargo build --release
```

### 2. Run the Widget
```bash
./target/release/wayland-widget
```

---

## 🎮 Controls & Gestures

| Action | Controls |
| :--- | :--- |
| **Open / Expand** | Click anywhere on the mini top bar |
| **Minimize / Close** | Click outside the expanded player or press `Esc` |
| **Play / Pause** | Click the Play/Pause button or press `Space` |
| **Volume Control** | Scroll up/down on the Circular Album Art |
| **Mute / Unmute** | Right-click on the Circular Album Art |
| **Seek** | Click or drag on the progress bar track |
| **Restart Track** | Double-click on the progress bar circular indicator |
| **Open Queue & Search** | Click the List button (`󰓄`) or press `/` key |
| **Command Palette Filters** | Type `/` in the queue search bar to filter by Artist, Album, Title, or Playlist |
| **Save Queue** | Press `Ctrl + S` while expanded to save the current queue as a playlist |

---

## ⌨️ Sway / Hyprland Keybinding Setup

You can control the widget remotely from your window manager using Unix signals:

- **`SIGUSR1`**: Toggle Expand / Collapse (opens or minimizes the island player)
- **`SIGUSR2`**: Toggle Show / Hide (makes the widget completely invisible or visible, perfect for syncing with Waybar's visibility toggle)

### Sway Configuration (`~/.config/sway/config`)
```sway
# Toggle expand/collapse
bindsym $mod+x exec pkill -USR1 wayland-widget

# Toggle visibility alongside Waybar
bindsym Mod1+x exec killall -SIGUSR1 waybar, exec pkill -USR2 wayland-widget
```

### Hyprland Configuration (`~/.config/hypr/hyprland.conf`)
```hypr
bind = $mainMod, X, exec, pkill -USR1 wayland-widget
bind = ALT, X, exec, killall -SIGUSR1 waybar; pkill -USR2 wayland-widget
```

---

## 🎨 Customizing Styles

Upon first launch, Dynamusic auto-creates a stylesheet at:
```
~/.config/wayland-widget/style.css
```
You can edit this CSS file to customize colors, fonts, margins, and sizes. Changes will take effect the next time you launch the widget.
