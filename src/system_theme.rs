//! System-wide theming and `matugen` integration.
//!
//! Keeps one single source of truth (`crate::theme::Theme`) for both Sway
//! Island and the desktop's apps:
//! - Built-in Dark/Light themes apply directly to every target below.
//! - The `wallpaper` (Auto) theme runs `matugen image <wallpaper> -m dark|light
//!   --json hex` when available (falling back to the built-in 64x64 hue
//!   extractor if `matugen` is not installed yet).
//! - Deliberately leaves `swaylock` untouched.

use crate::theme::{Theme, ThemeScheme};
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

fn strip_hash(hex: &str) -> &str {
    hex.trim().trim_start_matches('#')
}

/// Runs `matugen` on `wallpaper_path` in the requested Dark/Light mode and maps
/// Material You roles into a `Theme`.
pub fn extract_theme_with_matugen(
    wallpaper_path: &Path,
    scheme: ThemeScheme,
) -> Result<Theme, String> {
    let mode = match scheme {
        ThemeScheme::Dark => "dark",
        ThemeScheme::Light => "light",
    };
    let output = Command::new("matugen")
        .args([
            "image",
            &wallpaper_path.to_string_lossy(),
            "-m",
            mode,
            "--json",
            "hex",
            "--quiet",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|err| format!("matugen unavailable: {err}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("matugen failed: {}", stderr.trim()));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_matugen_json(&stdout, scheme)
}

pub fn parse_matugen_json(raw: &str, scheme: ThemeScheme) -> Result<Theme, String> {
    let root: Value =
        serde_json::from_str(raw).map_err(|err| format!("Invalid matugen JSON: {err}"))?;
    let colors = root
        .get("colors")
        .and_then(|v| v.as_object())
        .ok_or_else(|| "matugen JSON missing 'colors' object".to_string())?;
    let mode_key = match scheme {
        ThemeScheme::Dark => "dark",
        ThemeScheme::Light => "light",
    };
    let pick = |role: &str, fallback: &str| -> String {
        colors
            .get(role)
            .and_then(|entry| {
                entry
                    .get("default")
                    .or_else(|| entry.get(mode_key))
                    .and_then(|v| v.as_str())
                    .or_else(|| entry.as_str())
            })
            .filter(|s| s.starts_with('#') && s.len() >= 7)
            .map(|s| s[..7].to_string())
            .unwrap_or_else(|| fallback.to_string())
    };

    let (fb_base, fb_surf, fb_elev, fb_border, fb_fg, fb_muted, fb_faint) = match scheme {
        ThemeScheme::Dark => (
            "#0B100E", "#1A211E", "#252B29", "#303634", "#DDE4E0", "#BEC9C4", "#6F7975",
        ),
        ThemeScheme::Light => (
            "#F5F6F7", "#EBEDF0", "#E0E3E8", "#C8CDD5", "#1F2328", "#4B525C", "#7A828E",
        ),
    };

    let bg_base = pick("surface_container_lowest", &pick("background", fb_base));
    let bg_surface = pick("surface_container", fb_surf);
    let bg_elevated = pick("surface_container_high", fb_elev);
    let border = pick("outline_variant", fb_border);
    let fg_main = pick("on_surface", fb_fg);
    let fg_muted = pick("on_surface_variant", fb_muted);
    let fg_faint = pick("outline", fb_faint);
    let accent = pick("primary", "#5EDBB8");
    let accent_fg = pick("on_primary", "#00382B");
    let accent_text = pick(
        if scheme == ThemeScheme::Dark {
            "primary_fixed"
        } else {
            "primary"
        },
        &accent,
    );
    let selected = pick("primary_container", &bg_elevated);
    let warm = pick("tertiary", "#F2B8A0");
    let ok = pick("secondary", &accent);
    let danger = pick("error", "#FFB4AB");
    let danger_bg = pick("error_container", "#93000A");
    let danger_fg = pick("on_error_container", "#FFDAD6");
    let swatch5 = pick("secondary_fixed", &fg_muted);

    Ok(Theme {
        id: "wallpaper".into(),
        name: "From Wallpaper".into(),
        scheme,
        bg_base,
        bg_surface,
        bg_elevated,
        border,
        fg_main,
        fg_muted,
        fg_faint,
        accent: accent.clone(),
        accent_fg,
        accent_text,
        selected,
        warm: warm.clone(),
        pin: warm.clone(),
        ok: ok.clone(),
        warn: warm.clone(),
        danger: danger.clone(),
        danger_bg,
        danger_fg,
        swatches: [accent, ok, warm, danger, swatch5],
    })
}

/// Writes theme files for configured desktop apps and sends live reloads where
/// supported (open `foot` terminals via OSC, running `cava` via `SIGUSR1`,
/// GTK `color-scheme` via `gsettings`). Safe to run on a background thread.
pub fn apply_system_theme(theme: &Theme) -> Result<Vec<&'static str>, String> {
    let home = home_dir().ok_or_else(|| "HOME not set".to_string())?;
    let cfg = home.join(".config");
    let mut updated = Vec::new();

    if write_file(&cfg.join("foot/theme.ini"), &render_foot_theme(theme)).is_ok() {
        let _ = write_file(&cfg.join("foot/colors.osc"), &build_osc_sequence(theme));
        let _ = write_file(&cfg.join("foot/popup.ini"), &render_foot_popup_theme(theme));
        push_live_osc_to_pts(theme);
        updated.push("foot");
    }
    if write_file(
        &cfg.join("btop/themes/island.theme"),
        &render_btop_theme(theme),
    )
    .is_ok()
    {
        signal_btop_reload();
        updated.push("btop");
    }
    if write_file(&cfg.join("cava/themes/island"), &render_cava_theme(theme)).is_ok() {
        signal_cava_reload();
        updated.push("cava");
    }
    if write_file(&cfg.join("zathura/theme"), &render_zathura_theme(theme)).is_ok() {
        updated.push("zathura");
    }
    if write_file(&cfg.join("yazi/theme.toml"), &render_yazi_theme(theme)).is_ok() {
        updated.push("yazi");
    }
    if let Some(rmpc_ron) = render_rmpc_theme(&cfg, theme) {
        if write_file(&cfg.join("rmpc/themes/island.ron"), &rmpc_ron).is_ok() {
            updated.push("rmpc");
        }
    }
    let gtk_css = render_gtk_css(theme);
    let g3 = write_file(&cfg.join("gtk-3.0/gtk.css"), &gtk_css).is_ok();
    let g4 = write_file(&cfg.join("gtk-4.0/gtk.css"), &gtk_css).is_ok();
    if g3 || g4 {
        set_gtk_color_scheme(theme.scheme);
        updated.push("gtk");
    }
    if write_file(
        &cfg.join("nvim/lua/island_colors.lua"),
        &render_nvim_lua(theme),
    )
    .is_ok()
    {
        updated.push("nvim");
    }
    if write_file(&cfg.join("tmux/island.conf"), &render_tmux_theme(theme)).is_ok() {
        reload_tmux_theme(&cfg.join("tmux/island.conf"));
        updated.push("tmux");
    }

    Ok(updated)
}

fn write_file(path: &Path, contents: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, contents)
}

fn hex_to_rgb_u8(hex: &str) -> Option<(u8, u8, u8)> {
    let clean = strip_hash(hex);
    if clean.len() < 6 {
        return None;
    }
    let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
    let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
    let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
    Some((r, g, b))
}

fn srgb_channel_to_lin(c: u8) -> f64 {
    let s = c as f64 / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

fn relative_luminance(hex: &str) -> f64 {
    let Some((r, g, b)) = hex_to_rgb_u8(hex) else {
        return 0.0;
    };
    0.2126 * srgb_channel_to_lin(r)
        + 0.7152 * srgb_channel_to_lin(g)
        + 0.0722 * srgb_channel_to_lin(b)
}

fn contrast_ratio(fg_hex: &str, bg_hex: &str) -> f64 {
    let l1 = relative_luminance(fg_hex);
    let l2 = relative_luminance(bg_hex);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

/// Darkens a foreground color (preserving hue) on light backgrounds until it
/// meets `min_ratio` WCAG contrast against `bg_hex`. Leaves dark themes intact.
fn ensure_fg_contrast(fg_hex: &str, bg_hex: &str, scheme: ThemeScheme, min_ratio: f64) -> String {
    if scheme != ThemeScheme::Light {
        return fg_hex.to_string();
    }
    if contrast_ratio(fg_hex, bg_hex) >= min_ratio {
        return fg_hex.to_string();
    }
    let Some((r0, g0, b0)) = hex_to_rgb_u8(fg_hex) else {
        return fg_hex.to_string();
    };
    let mut factor = 0.94_f64;
    for _ in 0..24 {
        let r = (r0 as f64 * factor).round().clamp(0.0, 255.0) as u8;
        let g = (g0 as f64 * factor).round().clamp(0.0, 255.0) as u8;
        let b = (b0 as f64 * factor).round().clamp(0.0, 255.0) as u8;
        let cand = format!("#{r:02x}{g:02x}{b:02x}");
        if contrast_ratio(&cand, bg_hex) >= min_ratio {
            return cand;
        }
        factor *= 0.88;
    }
    "#282828".to_string()
}

fn render_foot_palette_lines(t: &Theme) -> String {
    let fg_s = ensure_fg_contrast(&t.fg_main, &t.bg_base, t.scheme, 7.0);
    let red_s = ensure_fg_contrast(&t.danger, &t.bg_base, t.scheme, 4.8);
    let grn_s = ensure_fg_contrast(&t.ok, &t.bg_base, t.scheme, 4.8);
    let ylw_s = ensure_fg_contrast(&t.warn, &t.bg_base, t.scheme, 4.8);
    let blu_s = ensure_fg_contrast(&t.accent, &t.bg_base, t.scheme, 4.8);
    let mag_s = ensure_fg_contrast(&t.warm, &t.bg_base, t.scheme, 4.8);
    let cyn_s = ensure_fg_contrast(&t.accent_text, &t.bg_base, t.scheme, 4.8);
    let wht_s = ensure_fg_contrast(&t.fg_muted, &t.bg_base, t.scheme, 4.8);
    let br_blk_s = ensure_fg_contrast(&t.fg_faint, &t.bg_base, t.scheme, 4.5);

    let bg = strip_hash(&t.bg_base);
    let fg = strip_hash(&fg_s);
    let blk = strip_hash(&t.bg_elevated);
    let red = strip_hash(&red_s);
    let grn = strip_hash(&grn_s);
    let ylw = strip_hash(&ylw_s);
    let blu = strip_hash(&blu_s);
    let mag = strip_hash(&mag_s);
    let cyn = strip_hash(&cyn_s);
    let wht = strip_hash(&wht_s);
    let br_blk = strip_hash(&br_blk_s);
    let sel_bg = strip_hash(&t.selected);
    format!(
        "background={bg}\nforeground={fg}\n\
selection-background={sel_bg}\nselection-foreground={fg}\n\
regular0={blk}\nregular1={red}\nregular2={grn}\nregular3={ylw}\n\
regular4={blu}\nregular5={mag}\nregular6={cyn}\nregular7={wht}\n\
bright0={br_blk}\nbright1={red}\nbright2={grn}\nbright3={ylw}\n\
bright4={blu}\nbright5={mag}\nbright6={cyn}\nbright7={fg}\n"
    )
}

fn render_foot_theme(t: &Theme) -> String {
    let mode = match t.scheme {
        ThemeScheme::Dark => "dark",
        ThemeScheme::Light => "light",
    };
    let pal = render_foot_palette_lines(t);
    format!("[main]\ninitial-color-theme={mode}\n\n[colors-dark]\n{pal}\n[colors-light]\n{pal}")
}

fn render_foot_popup_theme(t: &Theme) -> String {
    let mode = match t.scheme {
        ThemeScheme::Dark => "dark",
        ThemeScheme::Light => "light",
    };
    let pal = render_foot_palette_lines(t);
    format!(
        "[main]\nshell=/bin/bash\nfont=Hack Nerd Font:size=12\npad=0x0\ninitial-color-theme={mode}\n\n[colors-dark]\n{pal}\n[colors-light]\n{pal}"
    )
}

fn build_osc_sequence(t: &Theme) -> String {
    let fg = ensure_fg_contrast(&t.fg_main, &t.bg_base, t.scheme, 7.0);
    let red = ensure_fg_contrast(&t.danger, &t.bg_base, t.scheme, 4.8);
    let grn = ensure_fg_contrast(&t.ok, &t.bg_base, t.scheme, 4.8);
    let ylw = ensure_fg_contrast(&t.warn, &t.bg_base, t.scheme, 4.8);
    let blu = ensure_fg_contrast(&t.accent, &t.bg_base, t.scheme, 4.8);
    let mag = ensure_fg_contrast(&t.warm, &t.bg_base, t.scheme, 4.8);
    let cyn = ensure_fg_contrast(&t.accent_text, &t.bg_base, t.scheme, 4.8);
    let wht = ensure_fg_contrast(&t.fg_muted, &t.bg_base, t.scheme, 4.8);
    let br_blk = ensure_fg_contrast(&t.fg_faint, &t.bg_base, t.scheme, 4.5);
    format!(
        "\x1b]10;{}\x07\x1b]11;{}\x07\
\x1b]4;0;{}\x07\x1b]4;1;{}\x07\x1b]4;2;{}\x07\x1b]4;3;{}\x07\
\x1b]4;4;{}\x07\x1b]4;5;{}\x07\x1b]4;6;{}\x07\x1b]4;7;{}\x07\
\x1b]4;8;{}\x07\x1b]4;9;{}\x07\x1b]4;10;{}\x07\x1b]4;11;{}\x07\
\x1b]4;12;{}\x07\x1b]4;13;{}\x07\x1b]4;14;{}\x07\x1b]4;15;{}\x07",
        fg,
        t.bg_base,
        t.bg_elevated,
        red,
        grn,
        ylw,
        blu,
        mag,
        cyn,
        wht,
        br_blk,
        red,
        grn,
        ylw,
        blu,
        mag,
        cyn,
        fg
    )
}

/// Sends OSC 10/11/4 color updates to open outer pseudo-terminals owned by the
/// user (attached `tmux` client TTYs and non-tmux `footclient` windows) so
/// already-open `foot` windows recolor immediately without setting inner tmux
/// pane-level overrides.
fn push_live_osc_to_pts(t: &Theme) {
    let seq = build_osc_sequence(t);
    let mut skip = std::collections::HashSet::new();
    if let Ok(out) = Command::new("tmux")
        .args(["list-clients", "-F", "#{client_tty}"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        if out.status.success() {
            for tty in String::from_utf8_lossy(&out.stdout).lines() {
                let path = tty.trim();
                if path.starts_with("/dev/pts/") {
                    if let Ok(mut f) = fs::OpenOptions::new().write(true).open(path) {
                        let _ = f.write_all(seq.as_bytes());
                        skip.insert(path.to_string());
                    }
                }
            }
        }
    }
    // Skip tmux inner pane PTYs so we never set pane-level OSC overrides
    // that drift out of sync with the outer terminal and tmux status bar.
    if let Ok(out) = Command::new("tmux")
        .args(["list-panes", "-a", "-F", "#{pane_tty}"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        if out.status.success() {
            for tty in String::from_utf8_lossy(&out.stdout).lines() {
                let path = tty.trim();
                if path.starts_with("/dev/pts/") {
                    skip.insert(path.to_string());
                }
            }
        }
    }
    let Ok(entries) = fs::read_dir("/dev/pts") else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        if !s.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let path_s = entry.path().to_string_lossy().into_owned();
        if skip.contains(&path_s) {
            continue;
        }
        if let Ok(mut f) = fs::OpenOptions::new().write(true).open(entry.path()) {
            let _ = f.write_all(seq.as_bytes());
        }
    }
}

fn render_btop_theme(t: &Theme) -> String {
    format!(
        "# Generated by dynamusic ({})\n\
theme[main_bg]=\"{}\"\n\
theme[main_fg]=\"{}\"\n\
theme[title]=\"{}\"\n\
theme[hi_fg]=\"{}\"\n\
theme[selected_bg]=\"{}\"\n\
theme[selected_fg]=\"{}\"\n\
theme[inactive_fg]=\"{}\"\n\
theme[proc_misc]=\"{}\"\n\
theme[cpu_box]=\"{}\"\n\
theme[mem_box]=\"{}\"\n\
theme[net_box]=\"{}\"\n\
theme[proc_box]=\"{}\"\n\
theme[div_line]=\"{}\"\n\
theme[temp_start]=\"{}\"\n\
theme[temp_mid]=\"{}\"\n\
theme[temp_end]=\"{}\"\n\
theme[cpu_start]=\"{}\"\n\
theme[cpu_mid]=\"{}\"\n\
theme[cpu_end]=\"{}\"\n\
theme[free_start]=\"{}\"\n\
theme[free_mid]=\"{}\"\n\
theme[free_end]=\"{}\"\n\
theme[cached_start]=\"{}\"\n\
theme[cached_mid]=\"{}\"\n\
theme[cached_end]=\"{}\"\n\
theme[available_start]=\"{}\"\n\
theme[available_mid]=\"{}\"\n\
theme[available_end]=\"{}\"\n\
theme[used_start]=\"{}\"\n\
theme[used_mid]=\"{}\"\n\
theme[used_end]=\"{}\"\n\
theme[download_start]=\"{}\"\n\
theme[download_mid]=\"{}\"\n\
theme[download_end]=\"{}\"\n\
theme[upload_start]=\"{}\"\n\
theme[upload_mid]=\"{}\"\n\
theme[upload_end]=\"{}\"\n",
        t.name,
        t.bg_base,
        t.fg_main,
        t.fg_main,
        t.accent,
        t.selected,
        t.accent_text,
        t.fg_faint,
        t.warm,
        t.border,
        t.border,
        t.border,
        t.border,
        t.border,
        t.ok,
        t.warn,
        t.danger,
        t.ok,
        t.accent,
        t.danger,
        t.ok,
        t.accent,
        t.accent_text,
        t.accent,
        t.warm,
        t.danger,
        t.ok,
        t.accent,
        t.accent_text,
        t.accent,
        t.warn,
        t.danger,
        t.accent,
        t.ok,
        t.accent_text,
        t.warm,
        t.warn,
        t.danger,
    )
}

fn render_cava_theme(t: &Theme) -> String {
    format!(
        "[color]\n\
background = '{}'\n\
foreground = '{}'\n\
gradient = 1\n\
gradient_count = 4\n\
gradient_color_1 = '{}'\n\
gradient_color_2 = '{}'\n\
gradient_color_3 = '{}'\n\
gradient_color_4 = '{}'\n",
        t.bg_base, t.accent, t.ok, t.accent, t.warm, t.danger
    )
}

fn find_process_pids(name: &str) -> Vec<u32> {
    crate::system::iter_proc_cmdlines()
        .into_iter()
        .filter_map(|(pid, args)| {
            let bin = args.first()?;
            let base = bin.rsplit('/').next().unwrap_or(bin.as_str());
            (base == name).then_some(pid)
        })
        .collect()
}

fn send_signal_to_pids(pids: &[u32], sig: &str) {
    for pid in pids {
        let _ = Command::new("kill")
            .args([sig, &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn signal_cava_reload() {
    let pids = find_process_pids("cava");
    send_signal_to_pids(&pids, "-USR1");
}

fn signal_btop_reload() {
    let pids = find_process_pids("btop");
    if pids.is_empty() {
        return;
    }
    send_signal_to_pids(&pids, "-USR2");
    // Give btop a moment to reload island.theme, then trigger a full resize
    // redraw so cached graph/battery background cells are cleared too.
    std::thread::sleep(std::time::Duration::from_millis(150));
    send_signal_to_pids(&pids, "-WINCH");
}

fn render_zathura_theme(t: &Theme) -> String {
    format!(
        "set default-bg \"{}\"\n\
set default-fg \"{}\"\n\
set statusbar-bg \"{}\"\n\
set statusbar-fg \"{}\"\n\
set inputbar-bg \"{}\"\n\
set inputbar-fg \"{}\"\n\
set notification-bg \"{}\"\n\
set notification-fg \"{}\"\n\
set notification-error-bg \"{}\"\n\
set notification-error-fg \"{}\"\n\
set notification-warning-bg \"{}\"\n\
set notification-warning-fg \"{}\"\n\
set highlight-color \"{}\"\n\
set highlight-active-color \"{}\"\n\
set completion-bg \"{}\"\n\
set completion-fg \"{}\"\n\
set completion-highlight-bg \"{}\"\n\
set completion-highlight-fg \"{}\"\n\
set index-bg \"{}\"\n\
set index-fg \"{}\"\n\
set index-active-bg \"{}\"\n\
set index-active-fg \"{}\"\n\
set recolor-lightcolor \"{}\"\n\
set recolor-darkcolor \"{}\"\n",
        t.bg_base,
        t.fg_main,
        t.bg_surface,
        t.fg_muted,
        t.bg_surface,
        t.fg_main,
        t.bg_elevated,
        t.fg_main,
        t.danger_bg,
        t.danger_fg,
        t.bg_elevated,
        t.warn,
        t.selected,
        t.accent,
        t.bg_surface,
        t.fg_main,
        t.accent,
        t.accent_fg,
        t.bg_base,
        t.fg_main,
        t.selected,
        t.accent_text,
        t.bg_base,
        t.fg_main,
    )
}

fn render_yazi_theme(t: &Theme) -> String {
    format!(
        "# Generated by dynamusic ({})\n\
[mgr]\n\
cwd = {{ fg = \"{}\" }}\n\
hovered = {{ fg = \"{}\", bg = \"{}\", bold = true }}\n\
preview_hovered = {{ underline = true }}\n\
find_keyword = {{ fg = \"{}\", bold = true, italic = true }}\n\
find_position = {{ fg = \"{}\", bg = \"reset\" }}\n\
marker_copied = {{ fg = \"{}\", bg = \"{}\" }}\n\
marker_cut = {{ fg = \"{}\", bg = \"{}\" }}\n\
marker_marked = {{ fg = \"{}\", bg = \"{}\" }}\n\
marker_selected = {{ fg = \"{}\", bg = \"{}\" }}\n\
count_copied = {{ fg = \"{}\", bg = \"{}\" }}\n\
count_cut = {{ fg = \"{}\", bg = \"{}\" }}\n\
count_selected = {{ fg = \"{}\", bg = \"{}\" }}\n\
border_style = {{ fg = \"{}\" }}\n\
\n[tabs]\n\
active = {{ fg = \"{}\", bg = \"{}\", bold = true }}\n\
inactive = {{ fg = \"{}\", bg = \"{}\" }}\n\
\n[mode]\n\
normal_main = {{ fg = \"{}\", bg = \"{}\", bold = true }}\n\
normal_alt = {{ fg = \"{}\", bg = \"{}\" }}\n\
select_main = {{ fg = \"{}\", bg = \"{}\", bold = true }}\n\
select_alt = {{ fg = \"{}\", bg = \"{}\" }}\n\
unset_main = {{ fg = \"{}\", bg = \"{}\", bold = true }}\n\
unset_alt = {{ fg = \"{}\", bg = \"{}\" }}\n\
\n[status]\n\
overall = {{ fg = \"{}\", bg = \"{}\" }}\n\
progress_label = {{ fg = \"{}\", bold = true }}\n\
progress_normal = {{ fg = \"{}\", bg = \"{}\" }}\n\
progress_error = {{ fg = \"{}\", bg = \"{}\" }}\n\
\n[filetype]\n\
rules = [\n\
    {{ mime = \"image/*\", fg = \"{}\" }},\n\
    {{ mime = \"video/*\", fg = \"{}\" }},\n\
    {{ mime = \"audio/*\", fg = \"{}\" }},\n\
    {{ mime = \"application/zip\", fg = \"{}\" }},\n\
    {{ mime = \"application/x-tar\", fg = \"{}\" }},\n\
    {{ mime = \"application/x-bzip*\", fg = \"{}\" }},\n\
    {{ mime = \"application/x-7z-compressed\", fg = \"{}\" }},\n\
    {{ mime = \"application/x-rar\", fg = \"{}\" }},\n\
    {{ mime = \"application/x-xz\", fg = \"{}\" }},\n\
    {{ mime = \"application/pdf\", fg = \"{}\" }},\n\
    {{ mime = \"application/doc\", fg = \"{}\" }},\n\
    {{ mime = \"application/rtf\", fg = \"{}\" }},\n\
    {{ mime = \"application/vnd.*\", fg = \"{}\" }},\n\
    {{ url = \"*/\", fg = \"{}\" }},\n\
    {{ url = \"*\", fg = \"{}\" }},\n\
]\n\
\n[icon]\n\
prepend_dirs = [\n\
    {{ name = \"Desktop\", text = \"󰧨\", fg = \"{}\" }},\n\
    {{ name = \"Documents\", text = \"󰈙\", fg = \"{}\" }},\n\
    {{ name = \"Downloads\", text = \"󰉍\", fg = \"{}\" }},\n\
    {{ name = \"Music\", text = \"󱍙\", fg = \"{}\" }},\n\
    {{ name = \"Pictures\", text = \"󰉏\", fg = \"{}\" }},\n\
    {{ name = \"Public\", text = \"󰉌\", fg = \"{}\" }},\n\
    {{ name = \"Templates\", text = \"󰏘\", fg = \"{}\" }},\n\
    {{ name = \"Videos\", text = \"󰕧\", fg = \"{}\" }},\n\
]\n\
prepend_conds = [\n\
    {{ if = \"dir\", text = \"󰉋\", fg = \"{}\" }},\n\
    {{ if = \"link\", text = \"󰌷\", fg = \"{}\" }},\n\
    {{ if = \"orphan\", text = \"󰌸\", fg = \"{}\" }},\n\
    {{ if = \"exec\", text = \"󰆍\", fg = \"{}\" }},\n\
]\n",
        t.name,
        t.accent,
        t.fg_main,
        t.selected,
        t.warn,
        t.warm,
        t.ok,
        t.ok,
        t.danger,
        t.danger,
        t.warm,
        t.warm,
        t.accent,
        t.accent,
        t.accent_fg,
        t.ok,
        t.accent_fg,
        t.danger,
        t.accent_fg,
        t.accent,
        t.border,
        t.accent_fg,
        t.accent,
        t.fg_muted,
        t.bg_surface,
        t.accent_fg,
        t.accent,
        t.accent,
        t.bg_elevated,
        t.accent_fg,
        t.warm,
        t.warm,
        t.bg_elevated,
        t.accent_fg,
        t.danger,
        t.danger,
        t.bg_elevated,
        t.fg_muted,
        t.bg_surface,
        t.fg_main,
        t.accent,
        t.bg_elevated,
        t.danger,
        t.bg_elevated,
        t.warn,
        t.danger,
        t.danger,
        t.warm,
        t.warm,
        t.warm,
        t.warm,
        t.warm,
        t.warm,
        t.ok,
        t.ok,
        t.ok,
        t.ok,
        t.accent,
        t.fg_main,
        t.accent,
        t.accent,
        t.accent,
        t.accent,
        t.accent,
        t.accent,
        t.accent,
        t.accent,
        t.accent,
        t.accent_text,
        t.danger,
        t.ok,
    )
}

fn render_rmpc_theme(cfg_dir: &Path, t: &Theme) -> Option<String> {
    let base = fs::read_to_string(cfg_dir.join("rmpc/themes/onedark.ron")).ok()?;
    Some(
        base.replace("#282c34", &t.bg_base)
            .replace("#abb2bf", &t.fg_main)
            .replace("#61afef", &t.accent)
            .replace("#98c379", &t.ok)
            .replace("#e5c07b", &t.warn)
            .replace("#e06c75", &t.danger)
            .replace("#c678dd", &t.warm)
            .replace("#4f5666", &t.border)
            .replace("#3e4451", &t.bg_elevated)
            .replace("#5c6370", &t.fg_faint),
    )
}

fn render_gtk_css(t: &Theme) -> String {
    format!(
        "/* Generated by dynamusic ({}) */\n\
@define-color accent_color {};\n\
@define-color accent_bg_color {};\n\
@define-color accent_fg_color {};\n\
@define-color window_bg_color {};\n\
@define-color window_fg_color {};\n\
@define-color view_bg_color {};\n\
@define-color view_fg_color {};\n\
@define-color headerbar_bg_color {};\n\
@define-color headerbar_fg_color {};\n\
@define-color headerbar_border_color {};\n\
@define-color card_bg_color {};\n\
@define-color card_fg_color {};\n\
@define-color popover_bg_color {};\n\
@define-color popover_fg_color {};\n\
@define-color dialog_bg_color {};\n\
@define-color dialog_fg_color {};\n\
@define-color error_color {};\n\
@define-color warning_color {};\n\
@define-color success_color {};\n",
        t.name,
        t.accent,
        t.accent,
        t.accent_fg,
        t.bg_base,
        t.fg_main,
        t.bg_surface,
        t.fg_main,
        t.bg_surface,
        t.fg_main,
        t.border,
        t.bg_surface,
        t.fg_main,
        t.bg_elevated,
        t.fg_main,
        t.bg_surface,
        t.fg_main,
        t.danger,
        t.warn,
        t.ok,
    )
}

fn set_gtk_color_scheme(scheme: ThemeScheme) {
    let val = match scheme {
        ThemeScheme::Dark => "prefer-dark",
        ThemeScheme::Light => "prefer-light",
    };
    let _ = Command::new("gsettings")
        .args(["set", "org.gnome.desktop.interface", "color-scheme", val])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn render_tmux_theme(t: &Theme) -> String {
    let fg_muted = ensure_fg_contrast(&t.fg_muted, &t.bg_base, t.scheme, 4.8);
    let accent = ensure_fg_contrast(&t.accent, &t.bg_base, t.scheme, 4.8);
    let warn = ensure_fg_contrast(&t.warn, &t.bg_base, t.scheme, 4.8);
    let ok = ensure_fg_contrast(&t.ok, &t.bg_base, t.scheme, 4.8);
    let fg_faint = ensure_fg_contrast(&t.fg_faint, &t.bg_base, t.scheme, 4.5);
    format!(
        "# Generated by dynamusic ({})\n\
set -g status-style bg=default,fg='{}'\n\
set -g status-left \"#[fg={},bold] 󰕮 #{{?session_grouped,#{{session_group}},#S}} \"\n\
set -g status-right \"#[fg={}] %H:%M #[fg={}]| #[fg={}]󰃭 %d-%b \"\n\
set -g window-status-current-format \"#[fg={},bold] #I:#W* \"\n\
set -g window-status-format \"#[fg={}] #I:#W \"\n\
set -g window-status-separator \"#[fg={}]|\"\n\
set -g pane-border-style fg='{}'\n\
set -g pane-active-border-style fg='{}'\n\
set -g tree-mode-border-style \"bg=default,fg={}\"\n",
        t.name,
        fg_muted,
        accent,
        warn,
        t.border,
        accent,
        ok,
        fg_faint,
        t.border,
        t.border,
        accent,
        fg_faint,
    )
}

fn reload_tmux_theme(conf_path: &Path) {
    let _ = Command::new("tmux")
        .args(["source-file", &conf_path.to_string_lossy()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn render_nvim_lua(t: &Theme) -> String {
    let mode = match t.scheme {
        ThemeScheme::Dark => "dark",
        ThemeScheme::Light => "light",
    };
    format!(
        "-- Generated by dynamusic ({})\nreturn {{\n\
  name = {:?},\n\
  mode = {:?},\n\
  bg_base = {:?},\n\
  bg_surface = {:?},\n\
  bg_elevated = {:?},\n\
  border = {:?},\n\
  fg = {:?},\n\
  fg_muted = {:?},\n\
  fg_faint = {:?},\n\
  accent = {:?},\n\
  accent_fg = {:?},\n\
  selected = {:?},\n\
  ok = {:?},\n\
  warn = {:?},\n\
  warm = {:?},\n\
  danger = {:?},\n\
}}\n",
        t.name,
        t.id,
        mode,
        t.bg_base,
        t.bg_surface,
        t.bg_elevated,
        t.border,
        t.fg_main,
        t.fg_muted,
        t.fg_faint,
        t.accent,
        t.accent_fg,
        t.selected,
        t.ok,
        t.warn,
        t.warm,
        t.danger,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_matugen_json() {
        let sample = r##"{
            "colors": {
                "surface_container_lowest": { "default": "#0c0e13", "dark": "#0c0e13", "light": "#ffffff" },
                "surface_container": { "dark": "#1d2024", "light": "#eef0f4" },
                "on_surface": { "dark": "#e2e2e9", "light": "#1a1c20" },
                "primary": { "dark": "#aac7ff", "light": "#2b5ea7" },
                "on_primary": { "dark": "#0a305f", "light": "#ffffff" },
                "error": { "dark": "#ffb4ab", "light": "#ba1a1a" }
            }
        }"##;
        let dark = parse_matugen_json(sample, ThemeScheme::Dark).unwrap();
        assert_eq!(dark.id, "wallpaper");
        assert_eq!(dark.scheme, ThemeScheme::Dark);
        assert_eq!(dark.accent, "#aac7ff");
        assert_eq!(dark.bg_surface, "#1d2024");

        let light = parse_matugen_json(sample, ThemeScheme::Light).unwrap();
        assert_eq!(light.scheme, ThemeScheme::Light);
        assert_eq!(light.bg_surface, "#eef0f4");
    }

    #[test]
    fn test_render_foot_theme() {
        let t = &crate::theme::builtin_themes()[0];
        let ini = render_foot_theme(t);
        assert!(ini.contains("[colors-dark]"));
        assert!(ini.contains("[colors-light]"));
        assert!(ini.contains("initial-color-theme=dark"));
        assert!(ini.contains("background=0B100E"));
    }

    #[test]
    fn test_ensure_fg_contrast_light_theme() {
        let dark_gold = ensure_fg_contrast("#D79921", "#FBF1C7", ThemeScheme::Light, 4.8);
        assert!(
            contrast_ratio(&dark_gold, "#FBF1C7") >= 4.8,
            "got {dark_gold} contrast={}",
            contrast_ratio(&dark_gold, "#FBF1C7")
        );
        // Dark theme colors are untouched.
        assert_eq!(
            ensure_fg_contrast("#FABD2F", "#141617", ThemeScheme::Dark, 4.8),
            "#FABD2F"
        );
    }
}
