//! Theme engine for Island v2.
//!
//! Provides built-in dark palettes (including `ariadne`, `one-dark`,
//! `catppuccin`, `anime`, and `gruvbox`), on-demand color extraction from the
//! current wallpaper via `gdk-pixbuf` (scaled to 64x64 so it stays instant and
//! tiny on RAM), and CSS `@define-color` override generation for live switching
//! with zero app restart.

use gtk4::gdk_pixbuf::Pixbuf;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub id: String,
    pub name: String,
    pub bg_base: String,
    pub bg_surface: String,
    pub bg_elevated: String,
    pub border: String,
    pub fg_main: String,
    pub fg_muted: String,
    pub accent: String,
    pub accent_fg: String,
    pub ok: String,
    pub warn: String,
    pub danger: String,
    /// Preview dots shown in the Theme Picker card.
    pub swatches: [String; 5],
}

impl Theme {
    pub fn to_css_overrides(&self) -> String {
        format!(
            "\
@define-color bg_base {};\n\
@define-color bg_surface {};\n\
@define-color bg_elevated {};\n\
@define-color border_color {};\n\
@define-color fg_main {};\n\
@define-color fg_muted {};\n\
@define-color accent {};\n\
@define-color accent_fg {};\n\
@define-color ok {};\n\
@define-color warn {};\n\
@define-color danger {};\n",
            self.bg_base,
            self.bg_surface,
            self.bg_elevated,
            self.border,
            self.fg_main,
            self.fg_muted,
            self.accent,
            self.accent_fg,
            self.ok,
            self.warn,
            self.danger,
        )
    }
}

pub fn builtin_themes() -> Vec<Theme> {
    vec![
        Theme {
            id: "ariadne".into(),
            name: "Ariadne".into(),
            bg_base: "#101412".into(),
            bg_surface: "#181f1b".into(),
            bg_elevated: "#202924".into(),
            border: "#26332c".into(),
            fg_main: "#e8f1ec".into(),
            fg_muted: "#8ea197".into(),
            accent: "#5edbb8".into(),
            accent_fg: "#0c1814".into(),
            ok: "#5edbb8".into(),
            warn: "#e5c07b".into(),
            danger: "#e06c75".into(),
            swatches: [
                "#e8f1ec".into(),
                "#f2a65a".into(),
                "#e06c75".into(),
                "#7aa2f7".into(),
                "#5edbb8".into(),
            ],
        },
        Theme {
            id: "one-dark".into(),
            name: "One Dark".into(),
            bg_base: "#21252b".into(),
            bg_surface: "#282c34".into(),
            bg_elevated: "#313640".into(),
            border: "#3b4048".into(),
            fg_main: "#e6ebf5".into(),
            fg_muted: "#abb2bf".into(),
            accent: "#61afef".into(),
            accent_fg: "#18202c".into(),
            ok: "#98c379".into(),
            warn: "#e5c07b".into(),
            danger: "#e06c75".into(),
            swatches: [
                "#e06c75".into(),
                "#e5c07b".into(),
                "#98c379".into(),
                "#61afef".into(),
                "#c678dd".into(),
            ],
        },
        Theme {
            id: "catppuccin".into(),
            name: "Catppuccin".into(),
            bg_base: "#181825".into(),
            bg_surface: "#1e1e2e".into(),
            bg_elevated: "#313244".into(),
            border: "#45475a".into(),
            fg_main: "#cdd6f4".into(),
            fg_muted: "#a6adc8".into(),
            accent: "#cba6f7".into(),
            accent_fg: "#181825".into(),
            ok: "#a6e3a1".into(),
            warn: "#f9e2af".into(),
            danger: "#f38ba8".into(),
            swatches: [
                "#a6e3a1".into(),
                "#f9e2af".into(),
                "#f38ba8".into(),
                "#cba6f7".into(),
                "#89b4fa".into(),
            ],
        },
        Theme {
            id: "anime".into(),
            name: "Anime".into(),
            bg_base: "#17141f".into(),
            bg_surface: "#211d2c".into(),
            bg_elevated: "#2c263a".into(),
            border: "#3b324d".into(),
            fg_main: "#f4ecf7".into(),
            fg_muted: "#afa0bd".into(),
            accent: "#f5a6c7".into(),
            accent_fg: "#23121c".into(),
            ok: "#94e2d5".into(),
            warn: "#f9d09c".into(),
            danger: "#f28fad".into(),
            swatches: [
                "#f5a6c7".into(),
                "#f9d09c".into(),
                "#94e2d5".into(),
                "#b4befe".into(),
                "#ddb6f2".into(),
            ],
        },
        Theme {
            id: "gruvbox".into(),
            name: "Gruvbox".into(),
            bg_base: "#1d2021".into(),
            bg_surface: "#282828".into(),
            bg_elevated: "#32302f".into(),
            border: "#3c3836".into(),
            fg_main: "#ebdbb2".into(),
            fg_muted: "#a89984".into(),
            accent: "#fabd2f".into(),
            accent_fg: "#1d2021".into(),
            ok: "#b8bb26".into(),
            warn: "#fe8019".into(),
            danger: "#fb4934".into(),
            swatches: [
                "#fb4934".into(),
                "#fe8019".into(),
                "#fabd2f".into(),
                "#b8bb26".into(),
                "#83a598".into(),
            ],
        },
    ]
}

pub fn find_theme(themes: &[Theme], id: &str) -> Option<Theme> {
    let target = id.trim().to_ascii_lowercase();
    themes.iter().find(|t| t.id == target).cloned()
}

pub fn search_themes(query: &str, themes: &[Theme]) -> Vec<Theme> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return themes.to_vec();
    }
    themes
        .iter()
        .filter(|t| t.id.contains(&q) || t.name.to_ascii_lowercase().contains(&q))
        .cloned()
        .collect()
}

/// Extracts a readable dark theme from a wallpaper image on demand.
/// Downscales to 64x64 during decode so it stays instant even on large files.
pub fn extract_theme_from_wallpaper(path: &Path) -> Result<Theme, String> {
    let pixbuf = Pixbuf::from_file_at_scale(path, 64, 64, true)
        .map_err(|err| format!("Failed to read wallpaper: {err}"))?;
    let n_channels = pixbuf.n_channels() as usize;
    let rowstride = pixbuf.rowstride() as usize;
    let width = pixbuf.width() as usize;
    let height = pixbuf.height() as usize;
    let pixels = unsafe { pixbuf.pixels() };

    let accent_hue = dominant_hue_from_rgb(pixels, width, height, rowstride, n_channels)
        .unwrap_or(163.0);
    Ok(theme_from_hue("wallpaper", "From Wallpaper", accent_hue))
}

/// Picks the most prominent saturated hue bucket (24 buckets x 15°).
pub fn dominant_hue_from_rgb(
    pixels: &[u8],
    width: usize,
    height: usize,
    rowstride: usize,
    channels: usize,
) -> Option<f64> {
    if channels < 3 || width == 0 || height == 0 {
        return None;
    }
    let mut weights = [0.0_f64; 24];
    let mut hue_sums = [0.0_f64; 24];

    for y in 0..height {
        let row = y * rowstride;
        for x in 0..width {
            let idx = row + x * channels;
            if idx + 2 >= pixels.len() {
                continue;
            }
            let r = pixels[idx] as f64 / 255.0;
            let g = pixels[idx + 1] as f64 / 255.0;
            let b = pixels[idx + 2] as f64 / 255.0;
            let (h, s, v) = rgb_to_hsv(r, g, b);
            // Ignore near-black, near-white, and desaturated grays.
            if s < 0.22 || !(0.18..=0.95).contains(&v) {
                continue;
            }
            let weight = s * v;
            let bucket = ((h / 15.0).floor() as usize) % 24;
            weights[bucket] += weight;
            hue_sums[bucket] += h * weight;
        }
    }

    let (best_idx, &best_weight) = weights
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))?;
    if best_weight <= 0.0 {
        return None;
    }
    Some((hue_sums[best_idx] / best_weight) % 360.0)
}

pub fn theme_from_hue(id: &str, name: &str, hue: f64) -> Theme {
    let h = hue.rem_euclid(360.0);
    let bg_base = hsv_to_hex(h, 0.22, 0.08);
    let bg_surface = hsv_to_hex(h, 0.20, 0.12);
    let bg_elevated = hsv_to_hex(h, 0.18, 0.17);
    let border = hsv_to_hex(h, 0.18, 0.23);
    let fg_main = hsv_to_hex(h, 0.05, 0.94);
    let fg_muted = hsv_to_hex(h, 0.12, 0.64);
    let accent = hsv_to_hex(h, 0.52, 0.88);
    let accent_fg = hsv_to_hex(h, 0.35, 0.10);
    let swatch2 = hsv_to_hex((h + 40.0) % 360.0, 0.48, 0.86);
    let swatch3 = hsv_to_hex((h + 150.0) % 360.0, 0.45, 0.85);
    let swatch4 = hsv_to_hex((h + 210.0) % 360.0, 0.45, 0.88);
    let swatch5 = hsv_to_hex((h + 290.0) % 360.0, 0.42, 0.88);

    Theme {
        id: id.to_string(),
        name: name.to_string(),
        bg_base,
        bg_surface,
        bg_elevated,
        border,
        fg_main,
        fg_muted,
        accent: accent.clone(),
        accent_fg,
        ok: "#98c379".into(),
        warn: "#e5c07b".into(),
        danger: "#e06c75".into(),
        swatches: [accent, swatch2, swatch3, swatch4, swatch5],
    }
}

fn rgb_to_hsv(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let h = if delta < 1e-6 {
        0.0
    } else if (max - r).abs() < 1e-6 {
        60.0 * (((g - b) / delta).rem_euclid(6.0))
    } else if (max - g).abs() < 1e-6 {
        60.0 * (((b - r) / delta) + 2.0)
    } else {
        60.0 * (((r - g) / delta) + 4.0)
    };
    let s = if max < 1e-6 { 0.0 } else { delta / max };
    (h, s, max)
}

fn hsv_to_hex(h: f64, s: f64, v: f64) -> String {
    let c = v * s;
    let x = c * (1.0 - (((h / 60.0).rem_euclid(2.0)) - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let r = ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    let g = ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    let b = ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    format!("#{r:02x}{g:02x}{b:02x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_builtin_themes_and_search() {
        let themes = builtin_themes();
        assert!(themes.len() >= 5);
        assert_eq!(find_theme(&themes, "ariadne").unwrap().accent, "#5edbb8");
        assert_eq!(find_theme(&themes, "ONE-DARK").unwrap().id, "one-dark");
        assert_eq!(search_themes("cat", &themes).len(), 1);
        assert_eq!(search_themes("", &themes).len(), themes.len());
    }

    #[test]
    fn test_css_overrides_contain_palette() {
        let themes = builtin_themes();
        let css = themes[0].to_css_overrides();
        assert!(css.contains("@define-color accent #5edbb8;"));
        assert!(css.contains("@define-color bg_base #101412;"));
    }

    #[test]
    fn test_dominant_hue_and_wallpaper_theme() {
        // 4 blue pixels + 1 gray pixel -> blue (~240°)
        let pixels = [
            20, 60, 240, 20, 60, 240, 20, 60, 240, 20, 60, 240, 128, 128, 128,
        ];
        let hue = dominant_hue_from_rgb(&pixels, 5, 1, 15, 3).unwrap();
        assert!(hue > 210.0 && hue < 250.0, "got hue={hue}");
        let generated = theme_from_hue("wallpaper", "From Wallpaper", hue);
        assert!(generated.accent.starts_with('#') && generated.accent.len() == 7);
        assert!(generated.bg_base.starts_with('#'));

        // All gray returns None
        let grays = [120, 120, 120, 40, 40, 40];
        assert!(dominant_hue_from_rgb(&grays, 2, 1, 6, 3).is_none());
    }
}
