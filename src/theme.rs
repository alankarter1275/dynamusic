//! Theme engine for Island v2.
//!
//! Provides built-in dark palettes (including `ariadne`, `one-dark`,
//! `catppuccin`, `anime`, and `gruvbox`), on-demand color extraction from the
//! current wallpaper via `gdk-pixbuf` (scaled to 64x64 so it stays instant and
//! tiny on RAM), and CSS `@define-color` override generation for live switching
//! with zero app restart.

use gtk4::gdk_pixbuf::Pixbuf;
use std::cell::RefCell;
use std::path::Path;

#[derive(Debug, Clone, Copy)]
pub struct PaletteRgb {
    pub accent: (f64, f64, f64),
    pub on_accent: (f64, f64, f64),
    pub island: (f64, f64, f64),
    pub surface_high: (f64, f64, f64),
    pub control: (f64, f64, f64),
    pub text: (f64, f64, f64),
    pub text_dim: (f64, f64, f64),
    pub text_faint: (f64, f64, f64),
    pub danger: (f64, f64, f64),
}

impl Default for PaletteRgb {
    fn default() -> Self {
        Self {
            accent: (94.0 / 255.0, 219.0 / 255.0, 184.0 / 255.0),
            on_accent: (0.0, 56.0 / 255.0, 43.0 / 255.0),
            island: (11.0 / 255.0, 16.0 / 255.0, 14.0 / 255.0),
            surface_high: (37.0 / 255.0, 43.0 / 255.0, 41.0 / 255.0),
            control: (48.0 / 255.0, 54.0 / 255.0, 52.0 / 255.0),
            text: (221.0 / 255.0, 228.0 / 255.0, 224.0 / 255.0),
            text_dim: (190.0 / 255.0, 201.0 / 255.0, 196.0 / 255.0),
            text_faint: (111.0 / 255.0, 121.0 / 255.0, 117.0 / 255.0),
            danger: (1.0, 180.0 / 255.0, 171.0 / 255.0),
        }
    }
}

thread_local! {
    static ACTIVE_PALETTE: RefCell<PaletteRgb> = RefCell::new(PaletteRgb::default());
}

pub fn parse_hex_rgb(hex: &str, fallback: (f64, f64, f64)) -> (f64, f64, f64) {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() < 6 {
        return fallback;
    }
    let Ok(r) = u8::from_str_radix(&clean[0..2], 16) else {
        return fallback;
    };
    let Ok(g) = u8::from_str_radix(&clean[2..4], 16) else {
        return fallback;
    };
    let Ok(b) = u8::from_str_radix(&clean[4..6], 16) else {
        return fallback;
    };
    (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0)
}

pub fn set_active_palette(theme: &Theme) {
    let d = PaletteRgb::default();
    let pal = PaletteRgb {
        accent: parse_hex_rgb(&theme.accent, d.accent),
        on_accent: parse_hex_rgb(&theme.accent_fg, d.on_accent),
        island: parse_hex_rgb(&theme.bg_base, d.island),
        surface_high: parse_hex_rgb(&theme.bg_elevated, d.surface_high),
        control: parse_hex_rgb(&theme.border, d.control),
        text: parse_hex_rgb(&theme.fg_main, d.text),
        text_dim: parse_hex_rgb(&theme.fg_muted, d.text_dim),
        text_faint: parse_hex_rgb(&theme.fg_faint, d.text_faint),
        danger: parse_hex_rgb(&theme.danger, d.danger),
    };
    ACTIVE_PALETTE.with(|cell| *cell.borrow_mut() = pal);
}

pub fn active_palette() -> PaletteRgb {
    ACTIVE_PALETTE.with(|cell| *cell.borrow())
}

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
    pub fg_faint: String,
    pub accent: String,
    pub accent_fg: String,
    pub accent_text: String,
    pub selected: String,
    pub warm: String,
    pub pin: String,
    pub ok: String,
    pub warn: String,
    pub danger: String,
    pub danger_bg: String,
    pub danger_fg: String,
    /// Preview dots shown in the Theme Picker card.
    pub swatches: [String; 5],
}

impl Theme {
    pub fn to_css_overrides(&self) -> String {
        format!(
            "\
@define-color island {};\n\
@define-color surface {};\n\
@define-color surface_high {};\n\
@define-color control {};\n\
@define-color accent {};\n\
@define-color on_accent {};\n\
@define-color accent_text {};\n\
@define-color selected {};\n\
@define-color text {};\n\
@define-color text_dim {};\n\
@define-color text_faint {};\n\
@define-color warm {};\n\
@define-color pin {};\n\
@define-color danger {};\n\
@define-color danger_bg {};\n\
@define-color danger_fg {};\n\
@define-color bg_base {};\n\
@define-color bg_surface {};\n\
@define-color bg_elevated {};\n\
@define-color border_color {};\n\
@define-color fg_main {};\n\
@define-color fg_muted {};\n\
@define-color fg_dim {};\n\
@define-color ok {};\n\
@define-color warn {};\n",
            self.bg_base,
            self.bg_surface,
            self.bg_elevated,
            self.border,
            self.accent,
            self.accent_fg,
            self.accent_text,
            self.selected,
            self.fg_main,
            self.fg_muted,
            self.fg_faint,
            self.warm,
            self.pin,
            self.danger,
            self.danger_bg,
            self.danger_fg,
            // Legacy aliases for rooms migrating in Stages 3-5
            self.bg_base,
            self.bg_surface,
            self.bg_elevated,
            self.border,
            self.fg_main,
            self.fg_muted,
            self.fg_faint,
            self.ok,
            self.warn,
        )
    }
}

pub fn builtin_themes() -> Vec<Theme> {
    vec![
        // Exact default tokens from design/DESIGN.md
        Theme {
            id: "ariadne".into(),
            name: "Ariadne".into(),
            bg_base: "#0B100E".into(),
            bg_surface: "#1A211E".into(),
            bg_elevated: "#252B29".into(),
            border: "#303634".into(),
            fg_main: "#DDE4E0".into(),
            fg_muted: "#BEC9C4".into(),
            fg_faint: "#6F7975".into(),
            accent: "#5EDBB8".into(),
            accent_fg: "#00382B".into(),
            accent_text: "#A0F2DA".into(),
            selected: "#1F3A33".into(),
            warm: "#F2B8A0".into(),
            pin: "#FFD59A".into(),
            ok: "#5EDBB8".into(),
            warn: "#FFD59A".into(),
            danger: "#FFB4AB".into(),
            danger_bg: "#93000A".into(),
            danger_fg: "#FFDAD6".into(),
            swatches: [
                "#DDE4E0".into(),
                "#F2B8A0".into(),
                "#FFB4AB".into(),
                "#A8CBE2".into(),
                "#5EDBB8".into(),
            ],
        },
        Theme {
            id: "one-dark".into(),
            name: "One Dark".into(),
            bg_base: "#1B1F27".into(),
            bg_surface: "#232830".into(),
            bg_elevated: "#2C313C".into(),
            border: "#3B4048".into(),
            fg_main: "#E6EBF5".into(),
            fg_muted: "#ABB2BF".into(),
            fg_faint: "#5C6370".into(),
            accent: "#61AFEF".into(),
            accent_fg: "#0F1E2E".into(),
            accent_text: "#98CEF8".into(),
            selected: "#1E3042".into(),
            warm: "#E5C07B".into(),
            pin: "#E5C07B".into(),
            ok: "#98C379".into(),
            warn: "#E5C07B".into(),
            danger: "#E06C75".into(),
            danger_bg: "#5A1F25".into(),
            danger_fg: "#FFD6DA".into(),
            swatches: [
                "#E06C75".into(),
                "#E5C07B".into(),
                "#98C379".into(),
                "#61AFEF".into(),
                "#C678DD".into(),
            ],
        },
        Theme {
            id: "catppuccin".into(),
            name: "Catppuccin".into(),
            bg_base: "#11111B".into(),
            bg_surface: "#1E1E2E".into(),
            bg_elevated: "#2A2B3D".into(),
            border: "#313244".into(),
            fg_main: "#CDD6F4".into(),
            fg_muted: "#A6ADC8".into(),
            fg_faint: "#6C7086".into(),
            accent: "#CBA6F7".into(),
            accent_fg: "#181825".into(),
            accent_text: "#E0C9FB".into(),
            selected: "#2E2640".into(),
            warm: "#FAB387".into(),
            pin: "#F9E2AF".into(),
            ok: "#A6E3A1".into(),
            warn: "#F9E2AF".into(),
            danger: "#F38BA8".into(),
            danger_bg: "#5E1E32".into(),
            danger_fg: "#FFD8E3".into(),
            swatches: [
                "#A6E3A1".into(),
                "#F9E2AF".into(),
                "#F38BA8".into(),
                "#CBA6F7".into(),
                "#89B4FA".into(),
            ],
        },
        Theme {
            id: "anime".into(),
            name: "Anime".into(),
            bg_base: "#110E17".into(),
            bg_surface: "#1D1926".into(),
            bg_elevated: "#292335".into(),
            border: "#362E47".into(),
            fg_main: "#F4ECF7".into(),
            fg_muted: "#B8A8C7".into(),
            fg_faint: "#6F627D".into(),
            accent: "#F5A6C7".into(),
            accent_fg: "#2A0F1B".into(),
            accent_text: "#FAC8DC".into(),
            selected: "#382131".into(),
            warm: "#F9D09C".into(),
            pin: "#F9D09C".into(),
            ok: "#94E2D5".into(),
            warn: "#F9D09C".into(),
            danger: "#F28FAD".into(),
            danger_bg: "#5E1B30".into(),
            danger_fg: "#FFD8E4".into(),
            swatches: [
                "#F5A6C7".into(),
                "#F9D09C".into(),
                "#94E2D5".into(),
                "#B4BEFE".into(),
                "#DDB6F2".into(),
            ],
        },
        Theme {
            id: "gruvbox".into(),
            name: "Gruvbox".into(),
            bg_base: "#141617".into(),
            bg_surface: "#1D2021".into(),
            bg_elevated: "#282828".into(),
            border: "#3C3836".into(),
            fg_main: "#EBDBB2".into(),
            fg_muted: "#A89984".into(),
            fg_faint: "#665C54".into(),
            accent: "#FABD2F".into(),
            accent_fg: "#1D2021".into(),
            accent_text: "#FCE094".into(),
            selected: "#332C1C".into(),
            warm: "#FE8019".into(),
            pin: "#FABD2F".into(),
            ok: "#B8BB26".into(),
            warn: "#FE8019".into(),
            danger: "#FB4934".into(),
            danger_bg: "#5E1B16".into(),
            danger_fg: "#FFD6D2".into(),
            swatches: [
                "#FB4934".into(),
                "#FE8019".into(),
                "#FABD2F".into(),
                "#B8BB26".into(),
                "#83A598".into(),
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
    let bg_base = hsv_to_hex(h, 0.22, 0.06);
    let bg_surface = hsv_to_hex(h, 0.20, 0.13);
    let bg_elevated = hsv_to_hex(h, 0.16, 0.17);
    let border = hsv_to_hex(h, 0.12, 0.22);
    let fg_main = hsv_to_hex(h, 0.04, 0.90);
    let fg_muted = hsv_to_hex(h, 0.08, 0.78);
    let fg_faint = hsv_to_hex(h, 0.08, 0.47);
    let accent = hsv_to_hex(h, 0.56, 0.86);
    let accent_fg = hsv_to_hex(h, 0.95, 0.22);
    let accent_text = hsv_to_hex(h, 0.34, 0.95);
    let selected = hsv_to_hex(h, 0.46, 0.23);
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
        fg_faint,
        accent: accent.clone(),
        accent_fg,
        accent_text,
        selected,
        warm: "#F2B8A0".into(),
        pin: "#FFD59A".into(),
        ok: accent.clone(),
        warn: "#FFD59A".into(),
        danger: "#FFB4AB".into(),
        danger_bg: "#93000A".into(),
        danger_fg: "#FFDAD6".into(),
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
        assert_eq!(find_theme(&themes, "ariadne").unwrap().accent, "#5EDBB8");
        assert_eq!(find_theme(&themes, "ONE-DARK").unwrap().id, "one-dark");
        assert_eq!(search_themes("cat", &themes).len(), 1);
        assert_eq!(search_themes("", &themes).len(), themes.len());
    }

    #[test]
    fn test_css_overrides_contain_palette() {
        let themes = builtin_themes();
        let css = themes[0].to_css_overrides();
        assert!(css.contains("@define-color accent #5EDBB8;"));
        assert!(css.contains("@define-color island #0B100E;"));
        assert!(css.contains("@define-color bg_base #0B100E;"));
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
