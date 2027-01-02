//! Reusable App Launcher & `>` Command Mode backend for Island v2.
//!
//! Includes:
//! - XDG `.desktop` application crawler & safe argument parser (no shell)
//! - Fuzzy search via `fuzzy_matcher::skim::SkimMatcherV2`
//! - Safe inline calculator (supports `+ - * / ^ %`, parentheses, `15% of 480`,
//!   constants `pi`/`e`, and basic math functions)
//! - Instant offline unit converter (length, weight, temperature, data, volume,
//!   time, speed)
//! - `>` command mode catalog ready to wire directly to Island v2 views

use fuzzy_matcher::skim::SkimMatcherV2;
use fuzzy_matcher::FuzzyMatcher;
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

// ============================================================================
// Desktop apps (`.desktop` crawler & launcher)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopApp {
    pub id: String,
    pub name: String,
    pub generic_name: Option<String>,
    pub comment: Option<String>,
    pub icon: Option<String>,
    pub exec: String,
    pub keywords: Vec<String>,
    pub terminal: bool,
}

pub fn default_desktop_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(xdg_home) = env::var("XDG_DATA_HOME") {
        if !xdg_home.trim().is_empty() {
            dirs.push(PathBuf::from(xdg_home).join("applications"));
        }
    } else if let Ok(home) = env::var("HOME") {
        dirs.push(PathBuf::from(home).join(".local/share/applications"));
    }

    if let Ok(xdg_dirs) = env::var("XDG_DATA_DIRS") {
        for part in xdg_dirs.split(':').filter(|s| !s.trim().is_empty()) {
            dirs.push(PathBuf::from(part).join("applications"));
        }
    } else {
        dirs.push(PathBuf::from("/usr/local/share/applications"));
        dirs.push(PathBuf::from("/usr/share/applications"));
    }
    dirs
}

/// Scans XDG application directories (user dirs override system dirs with the
/// same desktop ID) and returns visible apps sorted alphabetically.
pub fn scan_desktop_apps(dirs: &[PathBuf]) -> Vec<DesktopApp> {
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut apps: Vec<DesktopApp> = Vec::new();

    for dir in dirs {
        let Ok(read_dir) = fs::read_dir(dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = read_dir
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("desktop"))
            .collect();
        files.sort();

        for path in files {
            let Some(id) = path.file_stem().and_then(|s| s.to_str()).map(str::to_string) else {
                continue;
            };
            if !seen_ids.insert(id.clone()) {
                continue;
            }
            let Ok(content) = fs::read_to_string(&path) else {
                continue;
            };
            if let Some(app) = parse_desktop_entry(&id, &content) {
                apps.push(app);
            }
        }
    }

    apps.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    apps
}

pub fn parse_desktop_entry(id: &str, content: &str) -> Option<DesktopApp> {
    let mut in_main = false;
    let mut fields: HashMap<String, String> = HashMap::new();

    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            // Skip localized overrides like Name[fr] so we keep the clean base key.
            if !key.contains('[') {
                fields.insert(key.to_string(), v.trim().to_string());
            }
        }
    }

    if fields.get("Type").map(String::as_str) != Some("Application") {
        return None;
    }
    if fields.get("Hidden").is_some_and(|v| v.eq_ignore_ascii_case("true")) {
        return None;
    }
    if fields
        .get("NoDisplay")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"))
    {
        return None;
    }
    if let Some(not_in) = fields.get("NotShowIn") {
        if not_in
            .split(';')
            .any(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "sway" | "wlroots"))
        {
            return None;
        }
    }

    let name = fields.get("Name").cloned().filter(|s| !s.is_empty())?;
    let exec = fields.get("Exec").cloned().filter(|s| !s.is_empty())?;
    let terminal = fields
        .get("Terminal")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let keywords = fields
        .get("Keywords")
        .map(|k| {
            k.split(';')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    Some(DesktopApp {
        id: id.to_string(),
        name,
        generic_name: fields.get("GenericName").cloned().filter(|s| !s.is_empty()),
        comment: fields.get("Comment").cloned().filter(|s| !s.is_empty()),
        icon: fields.get("Icon").cloned().filter(|s| !s.is_empty()),
        exec,
        keywords,
        terminal,
    })
}

/// Splits a `.desktop` `Exec=` line into argv, respecting single/double quotes
/// and removing freedesktop field codes (`%u`, `%U`, `%f`, `%F`, etc.).
pub fn parse_exec_args(exec: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = exec.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '\\' if !in_single => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            '\'' if !in_double => {
                in_single = !in_single;
            }
            '"' if !in_single => {
                in_double = !in_double;
            }
            '%' if !in_single && !in_double => {
                if let Some(&next) = chars.peek() {
                    chars.next();
                    if next == '%' {
                        current.push('%');
                    }
                    // Drop freedesktop field codes (%u, %U, %f, %F, %i, %c, %k, etc.).
                }
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            other => current.push(other),
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

pub fn launch_app(app: &DesktopApp, terminal_cmd: &str) -> Result<(), String> {
    let app_args = parse_exec_args(&app.exec);
    if app_args.is_empty() {
        return Err(format!("No executable found for {}", app.name));
    }

    let full_args = if app.terminal {
        let mut term = parse_exec_args(terminal_cmd);
        if term.is_empty() {
            term.push("footclient-themed".to_string());
        }
        term.push("-e".to_string());
        term.extend(app_args);
        term
    } else {
        app_args
    };

    Command::new(&full_args[0])
        .args(&full_args[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("Failed to launch {}: {err}", app.name))?;
    Ok(())
}

// ============================================================================
// `>` Command mode catalog
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandAction {
    ThemePicker,
    WallpaperPicker,
    ClipboardText,
    ClipboardImage,
    DropTray,
    Wifi,
    Bluetooth,
    Sound,
    Display,
    NightLightToggle,
    CoffeeToggle,
    DndToggle,
    RecordFull,
    RecordRegion,
    Calendar,
    Timer,
    Weather,
    PowerMenu,
    Battery,
    Lock,
    Calculator,
    Convert,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandEntry {
    pub action: CommandAction,
    pub slug: &'static str,
    pub title: &'static str,
    pub subtitle: &'static str,
    pub icon: &'static str,
    pub keywords: &'static [&'static str],
}

pub const COMMANDS: &[CommandEntry] = &[
    CommandEntry {
        action: CommandAction::ThemePicker,
        slug: "theme",
        title: "Theme Picker",
        subtitle: "Switch color palette",
        icon: "󰏘",
        keywords: &["color", "palette", "skin", "dark", "light", "ariadne", "catppuccin"],
    },
    CommandEntry {
        action: CommandAction::WallpaperPicker,
        slug: "wallpaper",
        title: "Wallpaper Picker",
        subtitle: "Browse ~/Pictures/Wallpaper",
        icon: "󰋩",
        keywords: &["wallpaper", "bg", "background", "image", "matugen"],
    },
    CommandEntry {
        action: CommandAction::ClipboardText,
        slug: "clip",
        title: "Clipboard (Text)",
        subtitle: "Search & edit text clips",
        icon: "󰅌",
        keywords: &["clipboard", "paste", "history", "text"],
    },
    CommandEntry {
        action: CommandAction::ClipboardImage,
        slug: "images",
        title: "Clipboard (Images)",
        subtitle: "Browse copied images",
        icon: "󰋩",
        keywords: &["clipboard", "image", "screenshot", "picture"],
    },
    CommandEntry {
        action: CommandAction::DropTray,
        slug: "drop",
        title: "Drop Tray",
        subtitle: "Drag staged files anywhere",
        icon: "󰆏",
        keywords: &["drag", "files", "ripdrag", "shelf"],
    },
    CommandEntry {
        action: CommandAction::Wifi,
        slug: "wifi",
        title: "Wi-Fi",
        subtitle: "Scan & connect to networks",
        icon: "󰤨",
        keywords: &["network", "internet", "wlan", "impala"],
    },
    CommandEntry {
        action: CommandAction::Bluetooth,
        slug: "bt",
        title: "Bluetooth",
        subtitle: "Manage paired & nearby devices",
        icon: "󰂯",
        keywords: &["bluetooth", "headphones", "audio", "bluetui"],
    },
    CommandEntry {
        action: CommandAction::Sound,
        slug: "sound",
        title: "Sound Mixer",
        subtitle: "Outputs, mics & app volume",
        icon: "󰕾",
        keywords: &["volume", "audio", "speaker", "mic", "wiremix"],
    },
    CommandEntry {
        action: CommandAction::Display,
        slug: "display",
        title: "Display & Night Light",
        subtitle: "Monitor scale & screen warmth",
        icon: "󰍹",
        keywords: &["monitor", "brightness", "scale", "nightlight"],
    },
    CommandEntry {
        action: CommandAction::NightLightToggle,
        slug: "night",
        title: "Toggle Night Light",
        subtitle: "Warm up or reset screen color",
        icon: "󰖔",
        keywords: &["wlsunset", "warm", "blue light", "sunset"],
    },
    CommandEntry {
        action: CommandAction::CoffeeToggle,
        slug: "coffee",
        title: "Toggle Coffee Mode",
        subtitle: "Keep screen awake",
        icon: "󰅶",
        keywords: &["awake", "caffeine", "idle", "sleep"],
    },
    CommandEntry {
        action: CommandAction::DndToggle,
        slug: "dnd",
        title: "Toggle Do Not Disturb",
        subtitle: "Mute or unmute notifications",
        icon: "󰂛",
        keywords: &["focus", "mute", "notifications", "quiet"],
    },
    CommandEntry {
        action: CommandAction::RecordFull,
        slug: "record",
        title: "Record Full Screen",
        subtitle: "Start or stop screen recording",
        icon: "󰑊",
        keywords: &["video", "screenrecord", "capture"],
    },
    CommandEntry {
        action: CommandAction::RecordRegion,
        slug: "region",
        title: "Record Region",
        subtitle: "Select an area to record",
        icon: "󰩭",
        keywords: &["video", "area", "crop", "capture"],
    },
    CommandEntry {
        action: CommandAction::Calendar,
        slug: "calendar",
        title: "Calendar",
        subtitle: "View monthly calendar",
        icon: "󰃭",
        keywords: &["date", "month", "schedule"],
    },
    CommandEntry {
        action: CommandAction::Timer,
        slug: "timer",
        title: "Timer",
        subtitle: "Start a countdown timer",
        icon: "󰔟",
        keywords: &["countdown", "alarm", "pomodoro", "clock"],
    },
    CommandEntry {
        action: CommandAction::Weather,
        slug: "weather",
        title: "Weather",
        subtitle: "View current conditions",
        icon: "󰖐",
        keywords: &["forecast", "temp", "rain", "sun", "climate"],
    },
    CommandEntry {
        action: CommandAction::PowerMenu,
        slug: "power",
        title: "Power Menu",
        subtitle: "Lock, suspend, reboot, power off",
        icon: "󰐥",
        keywords: &["shutdown", "restart", "logout", "suspend"],
    },
    CommandEntry {
        action: CommandAction::Battery,
        slug: "battery",
        title: "Battery & Power",
        subtitle: "Power saver, balanced, performance",
        icon: "󰁹",
        keywords: &["power", "profile", "tlp", "saver", "balanced", "performance", "charge"],
    },
    CommandEntry {
        action: CommandAction::Lock,
        slug: "lock",
        title: "Lock Screen",
        subtitle: "Lock immediately with swaylock",
        icon: "󰌾",
        keywords: &["swaylock", "sleep"],
    },
    CommandEntry {
        action: CommandAction::Calculator,
        slug: "calc",
        title: "Calculator",
        subtitle: "Type math directly (e.g. 15% of 480)",
        icon: "󰃬",
        keywords: &["math", "calculate", "sum"],
    },
    CommandEntry {
        action: CommandAction::Convert,
        slug: "convert",
        title: "Unit Converter",
        subtitle: "Type conversions (e.g. 12 km to mi)",
        icon: "󰑡",
        keywords: &["units", "temperature", "length", "weight", "data"],
    },
];

// ============================================================================
// Safe inline calculator
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct CalcResult {
    pub expression: String,
    pub value: f64,
    pub display: String,
}

pub fn eval_calculator(input: &str) -> Option<CalcResult> {
    let raw = input.trim();
    if raw.is_empty() {
        return None;
    }

    // Handle natural percentage phrases like "15% of 480" or "12.5 percent of 200".
    let lower = raw.to_ascii_lowercase();
    if let Some((lhs, rhs)) = lower.split_once(" of ") {
        let lhs_clean = lhs
            .trim()
            .strip_suffix('%')
            .or_else(|| lhs.trim().strip_suffix("percent"))?;
        let pct = lhs_clean.trim().parse::<f64>().ok()?;
        let base = eval_expr(rhs.trim())?;
        let value = (pct / 100.0) * base;
        if !value.is_finite() {
            return None;
        }
        return Some(CalcResult {
            expression: raw.to_string(),
            value,
            display: format_number(value),
        });
    }

    // Only activate for expressions containing an operator or function call so
    // plain numbers like "2024" or app names don't trigger false calculator rows.
    let normalized = raw
        .replace('×', "*")
        .replace('÷', "/")
        .replace('−', "-");
    let has_math_signal = normalized.chars().any(|c| matches!(c, '+' | '-' | '*' | '/' | '^' | '%' | '(' | ')'))
        || ["sqrt(", "abs(", "round(", "floor(", "ceil(", "sin(", "cos(", "tan(", "ln(", "log("]
            .iter()
            .any(|f| lower.contains(f));
    if !has_math_signal {
        return None;
    }

    let value = eval_expr(&normalized)?;
    if !value.is_finite() {
        return None;
    }
    Some(CalcResult {
        expression: raw.to_string(),
        value,
        display: format_number(value),
    })
}

fn eval_expr(input: &str) -> Option<f64> {
    let mut parser = MathParser::new(input);
    let val = parser.parse_add_sub()?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return None;
    }
    Some(val)
}

struct MathParser<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> MathParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            input,
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_add_sub(&mut self) -> Option<f64> {
        let mut left = self.parse_mul_div()?;
        loop {
            match self.peek() {
                Some(b'+') => {
                    self.pos += 1;
                    left += self.parse_mul_div()?;
                }
                Some(b'-') => {
                    self.pos += 1;
                    left -= self.parse_mul_div()?;
                }
                _ => break,
            }
        }
        Some(left)
    }

    fn parse_mul_div(&mut self) -> Option<f64> {
        let mut left = self.parse_power()?;
        loop {
            match self.peek() {
                Some(b'*') => {
                    self.pos += 1;
                    left *= self.parse_power()?;
                }
                Some(b'/') => {
                    self.pos += 1;
                    let right = self.parse_power()?;
                    if right == 0.0 {
                        return None;
                    }
                    left /= right;
                }
                Some(b'%') => {
                    self.pos += 1;
                    let right = self.parse_power()?;
                    if right == 0.0 {
                        return None;
                    }
                    left %= right;
                }
                _ => break,
            }
        }
        Some(left)
    }

    fn parse_power(&mut self) -> Option<f64> {
        let base = self.parse_unary()?;
        if self.peek() == Some(b'^') {
            self.pos += 1;
            let exp = self.parse_power()?;
            Some(base.powf(exp))
        } else {
            Some(base)
        }
    }

    fn parse_unary(&mut self) -> Option<f64> {
        match self.peek() {
            Some(b'-') => {
                self.pos += 1;
                Some(-self.parse_unary()?)
            }
            Some(b'+') => {
                self.pos += 1;
                self.parse_unary()
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Option<f64> {
        match self.peek()? {
            b'(' => {
                self.pos += 1;
                let val = self.parse_add_sub()?;
                if self.peek() != Some(b')') {
                    return None;
                }
                self.pos += 1;
                Some(val)
            }
            b'0'..=b'9' | b'.' => self.parse_number(),
            b'a'..=b'z' | b'A'..=b'Z' => self.parse_ident_or_call(),
            _ => None,
        }
    }

    fn parse_number(&mut self) -> Option<f64> {
        self.skip_ws();
        let start = self.pos;
        let mut saw_dot = false;
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'0'..=b'9' => self.pos += 1,
                b'.' if !saw_dot => {
                    saw_dot = true;
                    self.pos += 1;
                }
                _ => break,
            }
        }
        if self.pos == start {
            return None;
        }
        self.input[start..self.pos].parse::<f64>().ok()
    }

    fn parse_ident_or_call(&mut self) -> Option<f64> {
        self.skip_ws();
        let start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_alphabetic() {
            self.pos += 1;
        }
        let ident = self.input[start..self.pos].to_ascii_lowercase();
        if self.peek() == Some(b'(') {
            self.pos += 1;
            let arg = self.parse_add_sub()?;
            if self.peek() != Some(b')') {
                return None;
            }
            self.pos += 1;
            let val = match ident.as_str() {
                "sqrt" => {
                    if arg < 0.0 {
                        return None;
                    }
                    arg.sqrt()
                }
                "abs" => arg.abs(),
                "round" => arg.round(),
                "floor" => arg.floor(),
                "ceil" => arg.ceil(),
                "sin" => arg.sin(),
                "cos" => arg.cos(),
                "tan" => arg.tan(),
                "ln" => {
                    if arg <= 0.0 {
                        return None;
                    }
                    arg.ln()
                }
                "log" => {
                    if arg <= 0.0 {
                        return None;
                    }
                    arg.log10()
                }
                _ => return None,
            };
            Some(val)
        } else {
            match ident.as_str() {
                "pi" => Some(std::f64::consts::PI),
                "e" => Some(std::f64::consts::E),
                _ => None,
            }
        }
    }
}

pub fn format_number(val: f64) -> String {
    if !val.is_finite() {
        return String::new();
    }
    let normalized = if val.abs() < 1e-12 { 0.0 } else { val };
    if normalized.fract().abs() < 1e-9 && normalized.abs() < 1e15 {
        format!("{:.0}", normalized)
    } else {
        let s = format!("{:.6}", normalized);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

// ============================================================================
// Offline unit converter
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct ConversionResult {
    pub value: f64,
    pub unit: &'static str,
    pub display: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnitKind {
    Length,
    Area,
    Weight,
    Temp,
    Data,
    Bitrate,
    Volume,
    Time,
    Speed,
    Energy,
    Power,
    Pressure,
    Angle,
    Frequency,
}

#[derive(Debug, Clone, Copy)]
struct UnitDef {
    kind: UnitKind,
    canonical: &'static str,
    /// Factor to convert to the kind's base unit (unused for temperature).
    to_base: f64,
}

fn lookup_unit(raw: &str) -> Option<UnitDef> {
    let u = raw.trim().to_ascii_lowercase().replace('²', "2").replace('³', "3");
    let def = match u.as_str() {
        // Length (base: meter)
        "nm" | "nanometer" | "nanometers" => (UnitKind::Length, "nm", 1e-9),
        "um" | "µm" | "micrometer" | "micrometers" | "micron" => (UnitKind::Length, "µm", 1e-6),
        "mm" | "millimeter" | "millimeters" | "millimetre" => (UnitKind::Length, "mm", 0.001),
        "cm" | "centimeter" | "centimeters" | "centimetre" => (UnitKind::Length, "cm", 0.01),
        "m" | "meter" | "meters" | "metre" | "metres" => (UnitKind::Length, "m", 1.0),
        "km" | "kilometer" | "kilometers" | "kilometre" | "kilometres" => (UnitKind::Length, "km", 1000.0),
        "in" | "inch" | "inches" | "\"" => (UnitKind::Length, "in", 0.0254),
        "ft" | "foot" | "feet" | "'" => (UnitKind::Length, "ft", 0.3048),
        "yd" | "yard" | "yards" => (UnitKind::Length, "yd", 0.9144),
        "mi" | "mile" | "miles" => (UnitKind::Length, "mi", 1609.344),
        "nmi" | "nautical mile" | "nautical miles" => (UnitKind::Length, "nmi", 1852.0),

        // Area (base: square meter)
        "mm2" | "sqmm" | "sq mm" => (UnitKind::Area, "mm²", 1e-6),
        "cm2" | "sqcm" | "sq cm" => (UnitKind::Area, "cm²", 1e-4),
        "m2" | "sqm" | "sq m" => (UnitKind::Area, "m²", 1.0),
        "km2" | "sqkm" | "sq km" => (UnitKind::Area, "km²", 1_000_000.0),
        "ha" | "hectare" | "hectares" => (UnitKind::Area, "ha", 10_000.0),
        "acre" | "acres" => (UnitKind::Area, "acre", 4046.856_422_4),
        "in2" | "sqin" | "sq in" => (UnitKind::Area, "in²", 0.000_645_16),
        "ft2" | "sqft" | "sq ft" => (UnitKind::Area, "ft²", 0.092_903_04),
        "mi2" | "sqmi" | "sq mi" => (UnitKind::Area, "mi²", 2_589_988.110_336),

        // Weight / Mass (base: gram)
        "ug" | "µg" | "mcg" | "microgram" | "micrograms" => (UnitKind::Weight, "µg", 1e-6),
        "mg" | "milligram" | "milligrams" => (UnitKind::Weight, "mg", 0.001),
        "g" | "gram" | "grams" => (UnitKind::Weight, "g", 1.0),
        "kg" | "kilogram" | "kilograms" => (UnitKind::Weight, "kg", 1000.0),
        "t" | "tonne" | "tonnes" | "metric ton" => (UnitKind::Weight, "t", 1_000_000.0),
        "oz" | "ounce" | "ounces" => (UnitKind::Weight, "oz", 28.349_523_125),
        "lb" | "lbs" | "pound" | "pounds" => (UnitKind::Weight, "lb", 453.592_37),
        "st" | "stone" | "stones" => (UnitKind::Weight, "st", 6350.293_18),

        // Temperature
        "c" | "°c" | "celsius" => (UnitKind::Temp, "°C", 1.0),
        "f" | "°f" | "fahrenheit" => (UnitKind::Temp, "°F", 1.0),
        "k" | "kelvin" => (UnitKind::Temp, "K", 1.0),

        // Data (base: byte)
        "bit" | "bits" => (UnitKind::Data, "bit", 0.125),
        "b" | "byte" | "bytes" => (UnitKind::Data, "B", 1.0),
        "kb" => (UnitKind::Data, "KB", 1_000.0),
        "mb" => (UnitKind::Data, "MB", 1_000_000.0),
        "gb" => (UnitKind::Data, "GB", 1_000_000_000.0),
        "tb" => (UnitKind::Data, "TB", 1_000_000_000_000.0),
        "pb" => (UnitKind::Data, "PB", 1_000_000_000_000_000.0),
        "kib" => (UnitKind::Data, "KiB", 1024.0),
        "mib" => (UnitKind::Data, "MiB", 1_048_576.0),
        "gib" => (UnitKind::Data, "GiB", 1_073_741_824.0),
        "tib" => (UnitKind::Data, "TiB", 1_099_511_627_776.0),
        "pib" => (UnitKind::Data, "PiB", 1_125_899_906_842_624.0),

        // Bitrate / transfer speed (base: bytes per second)
        "bps" | "b/s" => (UnitKind::Bitrate, "bps", 0.125),
        "kbps" => (UnitKind::Bitrate, "Kbps", 125.0),
        "mbps" => (UnitKind::Bitrate, "Mbps", 125_000.0),
        "gbps" => (UnitKind::Bitrate, "Gbps", 125_000_000.0),
        "kb/s" | "kbps_byte" => (UnitKind::Bitrate, "KB/s", 1_000.0),
        "mb/s" => (UnitKind::Bitrate, "MB/s", 1_000_000.0),
        "gb/s" => (UnitKind::Bitrate, "GB/s", 1_000_000_000.0),

        // Volume (base: liter)
        "ml" | "milliliter" | "milliliters" | "millilitre" => (UnitKind::Volume, "mL", 0.001),
        "l" | "liter" | "liters" | "litre" | "litres" => (UnitKind::Volume, "L", 1.0),
        "m3" => (UnitKind::Volume, "m³", 1000.0),
        "tsp" | "teaspoon" | "teaspoons" => (UnitKind::Volume, "tsp", 0.004_928_921_593_75),
        "tbsp" | "tablespoon" | "tablespoons" => (UnitKind::Volume, "tbsp", 0.014_786_764_781_25),
        "floz" | "fl oz" => (UnitKind::Volume, "fl oz", 0.029_573_529_562_5),
        "cup" | "cups" => (UnitKind::Volume, "cup", 0.236_588_236_5),
        "pt" | "pint" | "pints" => (UnitKind::Volume, "pt", 0.473_176_473),
        "qt" | "quart" | "quarts" => (UnitKind::Volume, "qt", 0.946_352_946),
        "gal" | "gallon" | "gallons" => (UnitKind::Volume, "gal", 3.785_411_784),

        // Time (base: second)
        "ns" => (UnitKind::Time, "ns", 1e-9),
        "us" | "µs" => (UnitKind::Time, "µs", 1e-6),
        "ms" => (UnitKind::Time, "ms", 0.001),
        "s" | "sec" | "secs" | "second" | "seconds" => (UnitKind::Time, "s", 1.0),
        "min" | "mins" | "minute" | "minutes" => (UnitKind::Time, "min", 60.0),
        "h" | "hr" | "hrs" | "hour" | "hours" => (UnitKind::Time, "hr", 3600.0),
        "d" | "day" | "days" => (UnitKind::Time, "d", 86_400.0),
        "wk" | "wks" | "week" | "weeks" => (UnitKind::Time, "wk", 604_800.0),
        "mo" | "month" | "months" => (UnitKind::Time, "mo", 2_629_746.0),
        "yr" | "yrs" | "year" | "years" => (UnitKind::Time, "yr", 31_556_952.0),

        // Speed (base: m/s)
        "m/s" | "mps" => (UnitKind::Speed, "m/s", 1.0),
        "km/h" | "kmh" | "kph" => (UnitKind::Speed, "km/h", 1.0 / 3.6),
        "mph" => (UnitKind::Speed, "mph", 0.44704),
        "kn" | "kt" | "knot" | "knots" => (UnitKind::Speed, "kn", 1852.0 / 3600.0),
        "ft/s" | "fps" => (UnitKind::Speed, "ft/s", 0.3048),

        // Energy (base: joule)
        "j" | "joule" | "joules" => (UnitKind::Energy, "J", 1.0),
        "kj" | "kilojoule" | "kilojoules" => (UnitKind::Energy, "kJ", 1000.0),
        "mj" => (UnitKind::Energy, "MJ", 1_000_000.0),
        "cal" | "calorie" | "calories" => (UnitKind::Energy, "cal", 4.184),
        "kcal" | "kilocalorie" | "kilocalories" => (UnitKind::Energy, "kcal", 4184.0),
        "wh" => (UnitKind::Energy, "Wh", 3600.0),
        "kwh" => (UnitKind::Energy, "kWh", 3_600_000.0),
        "btu" => (UnitKind::Energy, "BTU", 1055.055_852_62),
        "ev" => (UnitKind::Energy, "eV", 1.602_176_634e-19),

        // Power (base: watt)
        "w" | "watt" | "watts" => (UnitKind::Power, "W", 1.0),
        "kw" | "kilowatt" | "kilowatts" => (UnitKind::Power, "kW", 1000.0),
        "mw" | "megawatt" | "megawatts" => (UnitKind::Power, "MW", 1_000_000.0),
        "hp" | "horsepower" => (UnitKind::Power, "hp", 745.699_871_582_270_2),

        // Pressure (base: pascal)
        "pa" | "pascal" | "pascals" => (UnitKind::Pressure, "Pa", 1.0),
        "kpa" => (UnitKind::Pressure, "kPa", 1000.0),
        "mpa" => (UnitKind::Pressure, "MPa", 1_000_000.0),
        "bar" => (UnitKind::Pressure, "bar", 100_000.0),
        "mbar" | "hpa" => (UnitKind::Pressure, "mbar", 100.0),
        "psi" => (UnitKind::Pressure, "psi", 6894.757_293_168),
        "atm" => (UnitKind::Pressure, "atm", 101_325.0),
        "mmhg" | "torr" => (UnitKind::Pressure, "mmHg", 133.322_387_415),

        // Angle (base: degree)
        "deg" | "degree" | "degrees" | "°" => (UnitKind::Angle, "°", 1.0),
        "rad" | "radian" | "radians" => (UnitKind::Angle, "rad", 180.0 / std::f64::consts::PI),
        "grad" | "gradian" => (UnitKind::Angle, "grad", 0.9),
        "turn" | "turns" | "rev" => (UnitKind::Angle, "turn", 360.0),

        // Frequency (base: hertz)
        "hz" => (UnitKind::Frequency, "Hz", 1.0),
        "khz" => (UnitKind::Frequency, "kHz", 1_000.0),
        "mhz" => (UnitKind::Frequency, "MHz", 1_000_000.0),
        "ghz" => (UnitKind::Frequency, "GHz", 1_000_000_000.0),
        _ => return None,
    };
    Some(UnitDef {
        kind: def.0,
        canonical: def.1,
        to_base: def.2,
    })
}

fn eval_base_conversion(lhs: &str, rhs: &str) -> Option<ConversionResult> {
    let target_base = match rhs.trim() {
        "hex" | "hexadecimal" => 16,
        "bin" | "binary" => 2,
        "oct" | "octal" => 8,
        "dec" | "decimal" => 10,
        _ => return None,
    };
    let clean = lhs.trim().replace('_', "");
    let value: i128 = if let Some(h) = clean.strip_prefix("0x") {
        i128::from_str_radix(h, 16).ok()?
    } else if let Some(b) = clean.strip_prefix("0b") {
        i128::from_str_radix(b, 2).ok()?
    } else if let Some(o) = clean.strip_prefix("0o") {
        i128::from_str_radix(o, 8).ok()?
    } else {
        clean.parse::<i128>().ok()?
    };

    let (unit, display) = match target_base {
        16 => ("hex", format!("0x{value:X}")),
        2 => ("bin", format!("0b{value:b}")),
        8 => ("oct", format!("0o{value:o}")),
        _ => ("dec", format!("{value}")),
    };
    Some(ConversionResult {
        value: value as f64,
        unit,
        display,
    })
}

/// Parses compound feet+inches like `5'10"`, `5' 10`, or `5ft 10in` into total meters.
fn parse_feet_inches_meters(lhs: &str) -> Option<f64> {
    let s = lhs.trim();
    if let Some((ft_part, rest)) = s.split_once('\'') {
        let ft: f64 = ft_part.trim().parse().ok()?;
        let in_part = rest.trim().trim_end_matches('"').trim_end_matches("in").trim();
        let inches: f64 = if in_part.is_empty() {
            0.0
        } else {
            in_part.parse().ok()?
        };
        return Some(ft * 0.3048 + inches * 0.0254);
    }
    if let Some((ft_part, rest)) = s.split_once("ft") {
        let ft: f64 = ft_part.trim().parse().ok()?;
        let in_part = rest.trim().trim_end_matches("inches").trim_end_matches("inch").trim_end_matches("in").trim();
        if !in_part.is_empty() {
            let inches: f64 = in_part.parse().ok()?;
            return Some(ft * 0.3048 + inches * 0.0254);
        }
    }
    None
}

pub fn eval_conversion(input: &str) -> Option<ConversionResult> {
    let raw = input.trim();
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();

    let (lhs, rhs) = lower
        .split_once(" to ")
        .or_else(|| lower.split_once(" in "))
        .or_else(|| lower.split_once(" as "))
        .or_else(|| lower.split_once("->"))?;
    let lhs = lhs.trim();
    let rhs = rhs.trim();

    if let Some(base_res) = eval_base_conversion(lhs, rhs) {
        return Some(base_res);
    }

    let to_unit = lookup_unit(rhs)?;

    // Support compound feet+inches like `5'10" to cm` or `5ft 10in to cm`.
    if to_unit.kind == UnitKind::Length {
        if let Some(meters) = parse_feet_inches_meters(lhs) {
            let value = meters / to_unit.to_base;
            if value.is_finite() {
                return Some(ConversionResult {
                    value,
                    unit: to_unit.canonical,
                    display: format!("{} {}", format_number_compact(value), to_unit.canonical),
                });
            }
        }
    }

    // Split numeric/math prefix from trailing unit suffix (handles "12 km", "12km",
    // "(10 + 5) km", "2*3.5 gb", etc.).
    let (num, from_unit) = if let Some(sp) = lhs.rfind(' ') {
        let maybe_unit = lookup_unit(&lhs[sp..]);
        if let Some(u) = maybe_unit {
            let prefix = lhs[..sp].trim();
            let val = prefix.parse::<f64>().ok().or_else(|| eval_expr(prefix))?;
            (val, u)
        } else {
            let split_at = lhs
                .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+'))
                .unwrap_or(lhs.len());
            let num: f64 = lhs[..split_at].trim().parse().ok()?;
            let u = lookup_unit(lhs[split_at..].trim())?;
            (num, u)
        }
    } else {
        let split_at = lhs
            .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+'))
            .unwrap_or(lhs.len());
        let num: f64 = lhs[..split_at].trim().parse().ok()?;
        let u = lookup_unit(lhs[split_at..].trim())?;
        (num, u)
    };

    if from_unit.kind != to_unit.kind {
        return None;
    }

    let value = if from_unit.kind == UnitKind::Temp {
        let celsius = match from_unit.canonical {
            "°C" => num,
            "°F" => (num - 32.0) * 5.0 / 9.0,
            "K" => num - 273.15,
            _ => return None,
        };
        match to_unit.canonical {
            "°C" => celsius,
            "°F" => celsius * 9.0 / 5.0 + 32.0,
            "K" => celsius + 273.15,
            _ => return None,
        }
    } else {
        (num * from_unit.to_base) / to_unit.to_base
    };

    if !value.is_finite() {
        return None;
    }
    let num_fmt = format_number_compact(value);
    let display = format!("{num_fmt} {}", to_unit.canonical);
    Some(ConversionResult {
        value,
        unit: to_unit.canonical,
        display,
    })
}

fn format_number_compact(val: f64) -> String {
    let normalized = if val.abs() < 1e-12 { 0.0 } else { val };
    if normalized == 0.0 {
        return "0".to_string();
    }
    if normalized.fract().abs() < 1e-6 && normalized.abs() < 1e15 {
        format!("{:.0}", normalized)
    } else if normalized.abs() < 0.01 {
        let s = format!("{:.6}", normalized);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        let s = format!("{:.3}", normalized);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

// Interactive converter category catalog (used by the Converter UI dropdowns).
#[derive(Debug, Clone, Copy)]
pub struct ConverterUnitOption {
    pub label: &'static str,
    pub code: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct ConverterCategory {
    pub name: &'static str,
    pub default_from: usize,
    pub default_to: usize,
    pub units: &'static [ConverterUnitOption],
}

pub const CONVERTER_CATEGORIES: &[ConverterCategory] = &[
    ConverterCategory {
        name: "Length",
        default_from: 4, // km
        default_to: 7,   // mi
        units: &[
            ConverterUnitOption { label: "Nanometers (nm)", code: "nm" },
            ConverterUnitOption { label: "Millimeters (mm)", code: "mm" },
            ConverterUnitOption { label: "Centimeters (cm)", code: "cm" },
            ConverterUnitOption { label: "Meters (m)", code: "m" },
            ConverterUnitOption { label: "Kilometers (km)", code: "km" },
            ConverterUnitOption { label: "Inches (in)", code: "in" },
            ConverterUnitOption { label: "Feet (ft)", code: "ft" },
            ConverterUnitOption { label: "Miles (mi)", code: "mi" },
            ConverterUnitOption { label: "Yards (yd)", code: "yd" },
            ConverterUnitOption { label: "Nautical miles (nmi)", code: "nmi" },
        ],
    },
    ConverterCategory {
        name: "Weight",
        default_from: 2, // kg
        default_to: 4,   // lb
        units: &[
            ConverterUnitOption { label: "Milligrams (mg)", code: "mg" },
            ConverterUnitOption { label: "Grams (g)", code: "g" },
            ConverterUnitOption { label: "Kilograms (kg)", code: "kg" },
            ConverterUnitOption { label: "Ounces (oz)", code: "oz" },
            ConverterUnitOption { label: "Pounds (lb)", code: "lb" },
            ConverterUnitOption { label: "Stones (st)", code: "st" },
            ConverterUnitOption { label: "Tonnes (t)", code: "t" },
        ],
    },
    ConverterCategory {
        name: "Temp",
        default_from: 0, // C
        default_to: 1,   // F
        units: &[
            ConverterUnitOption { label: "Celsius (°C)", code: "c" },
            ConverterUnitOption { label: "Fahrenheit (°F)", code: "f" },
            ConverterUnitOption { label: "Kelvin (K)", code: "k" },
        ],
    },
    ConverterCategory {
        name: "Data",
        default_from: 3, // GB
        default_to: 2,   // MB
        units: &[
            ConverterUnitOption { label: "Bits (bit)", code: "bit" },
            ConverterUnitOption { label: "Bytes (B)", code: "b" },
            ConverterUnitOption { label: "Megabytes (MB)", code: "mb" },
            ConverterUnitOption { label: "Gigabytes (GB)", code: "gb" },
            ConverterUnitOption { label: "Terabytes (TB)", code: "tb" },
            ConverterUnitOption { label: "Mebibytes (MiB)", code: "mib" },
            ConverterUnitOption { label: "Gibibytes (GiB)", code: "gib" },
            ConverterUnitOption { label: "Tebibytes (TiB)", code: "tib" },
        ],
    },
    ConverterCategory {
        name: "Bitrate",
        default_from: 2, // Mbps
        default_to: 4,   // MB/s
        units: &[
            ConverterUnitOption { label: "bps", code: "bps" },
            ConverterUnitOption { label: "Kbps", code: "kbps" },
            ConverterUnitOption { label: "Mbps", code: "mbps" },
            ConverterUnitOption { label: "Gbps", code: "gbps" },
            ConverterUnitOption { label: "MB/s", code: "mb/s" },
            ConverterUnitOption { label: "KB/s", code: "kb/s" },
            ConverterUnitOption { label: "GB/s", code: "gb/s" },
        ],
    },
    ConverterCategory {
        name: "Volume",
        default_from: 1, // L
        default_to: 6,   // gal
        units: &[
            ConverterUnitOption { label: "Milliliters (mL)", code: "ml" },
            ConverterUnitOption { label: "Liters (L)", code: "l" },
            ConverterUnitOption { label: "Teaspoons (tsp)", code: "tsp" },
            ConverterUnitOption { label: "Tablespoons (tbsp)", code: "tbsp" },
            ConverterUnitOption { label: "Fluid oz (fl oz)", code: "floz" },
            ConverterUnitOption { label: "Cups", code: "cup" },
            ConverterUnitOption { label: "Gallons (gal)", code: "gal" },
        ],
    },
    ConverterCategory {
        name: "Time",
        default_from: 3, // hr
        default_to: 2,   // min
        units: &[
            ConverterUnitOption { label: "Milliseconds (ms)", code: "ms" },
            ConverterUnitOption { label: "Seconds (s)", code: "s" },
            ConverterUnitOption { label: "Minutes (min)", code: "min" },
            ConverterUnitOption { label: "Hours (hr)", code: "h" },
            ConverterUnitOption { label: "Days (d)", code: "d" },
            ConverterUnitOption { label: "Weeks (wk)", code: "wk" },
            ConverterUnitOption { label: "Years (yr)", code: "yr" },
        ],
    },
    ConverterCategory {
        name: "Speed",
        default_from: 1, // km/h
        default_to: 2,   // mph
        units: &[
            ConverterUnitOption { label: "m/s", code: "m/s" },
            ConverterUnitOption { label: "km/h", code: "km/h" },
            ConverterUnitOption { label: "mph", code: "mph" },
            ConverterUnitOption { label: "Knots (kn)", code: "kn" },
            ConverterUnitOption { label: "ft/s", code: "ft/s" },
        ],
    },
    ConverterCategory {
        name: "Area",
        default_from: 2, // m2
        default_to: 5,   // ft2
        units: &[
            ConverterUnitOption { label: "cm²", code: "cm2" },
            ConverterUnitOption { label: "m²", code: "m2" },
            ConverterUnitOption { label: "km²", code: "km2" },
            ConverterUnitOption { label: "Hectares (ha)", code: "ha" },
            ConverterUnitOption { label: "Acres", code: "acre" },
            ConverterUnitOption { label: "ft²", code: "ft2" },
            ConverterUnitOption { label: "mi²", code: "mi2" },
        ],
    },
    ConverterCategory {
        name: "Energy",
        default_from: 3, // kWh
        default_to: 2,   // kcal
        units: &[
            ConverterUnitOption { label: "Joules (J)", code: "j" },
            ConverterUnitOption { label: "Kilojoules (kJ)", code: "kj" },
            ConverterUnitOption { label: "Kilocalories (kcal)", code: "kcal" },
            ConverterUnitOption { label: "Kilowatt-hr (kWh)", code: "kwh" },
            ConverterUnitOption { label: "Watt-hr (Wh)", code: "wh" },
            ConverterUnitOption { label: "BTU", code: "btu" },
        ],
    },
    ConverterCategory {
        name: "Power",
        default_from: 1, // kW
        default_to: 2,   // hp
        units: &[
            ConverterUnitOption { label: "Watts (W)", code: "w" },
            ConverterUnitOption { label: "Kilowatts (kW)", code: "kw" },
            ConverterUnitOption { label: "Horsepower (hp)", code: "hp" },
            ConverterUnitOption { label: "Megawatts (MW)", code: "mw" },
        ],
    },
    ConverterCategory {
        name: "Pressure",
        default_from: 3, // atm
        default_to: 2,   // psi
        units: &[
            ConverterUnitOption { label: "kPa", code: "kpa" },
            ConverterUnitOption { label: "bar", code: "bar" },
            ConverterUnitOption { label: "psi", code: "psi" },
            ConverterUnitOption { label: "atm", code: "atm" },
            ConverterUnitOption { label: "mmHg", code: "mmhg" },
        ],
    },
    ConverterCategory {
        name: "Angle",
        default_from: 0, // deg
        default_to: 1,   // rad
        units: &[
            ConverterUnitOption { label: "Degrees (°)", code: "deg" },
            ConverterUnitOption { label: "Radians (rad)", code: "rad" },
            ConverterUnitOption { label: "Gradians", code: "grad" },
            ConverterUnitOption { label: "Turns", code: "turn" },
        ],
    },
    ConverterCategory {
        name: "Freq",
        default_from: 2, // GHz
        default_to: 1,   // MHz
        units: &[
            ConverterUnitOption { label: "Hz", code: "hz" },
            ConverterUnitOption { label: "kHz", code: "khz" },
            ConverterUnitOption { label: "MHz", code: "mhz" },
            ConverterUnitOption { label: "GHz", code: "ghz" },
        ],
    },
    ConverterCategory {
        name: "Base",
        default_from: 0, // dec
        default_to: 1,   // hex
        units: &[
            ConverterUnitOption { label: "Decimal (10)", code: "dec" },
            ConverterUnitOption { label: "Hex (16)", code: "hex" },
            ConverterUnitOption { label: "Binary (2)", code: "bin" },
            ConverterUnitOption { label: "Octal (8)", code: "oct" },
        ],
    },
];

// ============================================================================
// Unified search entry point
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub enum LauncherResult {
    Command(CommandEntry),
    Calc(CalcResult),
    Conversion(ConversionResult),
    App(DesktopApp),
}

pub fn search_launcher(query: &str, apps: &[DesktopApp]) -> Vec<LauncherResult> {
    let matcher = SkimMatcherV2::default();
    let trimmed = query.trim();

    // `>` enters command mode exclusively.
    if let Some(cmd_query) = trimmed.strip_prefix('>') {
        let q = cmd_query.trim();
        if q.is_empty() {
            return COMMANDS
                .iter()
                .cloned()
                .map(LauncherResult::Command)
                .collect();
        }
        let mut scored: Vec<(i64, CommandEntry)> = COMMANDS
            .iter()
            .filter_map(|cmd| {
                let mut best = matcher.fuzzy_match(cmd.title, q);
                if let Some(s) = matcher.fuzzy_match(cmd.slug, q) {
                    best = Some(best.map_or(s + 20, |b| b.max(s + 20)));
                }
                if let Some(s) = matcher.fuzzy_match(cmd.subtitle, q) {
                    best = Some(best.map_or(s / 2, |b| b.max(s / 2)));
                }
                for kw in cmd.keywords {
                    if let Some(s) = matcher.fuzzy_match(kw, q) {
                        best = Some(best.map_or(s, |b| b.max(s)));
                    }
                }
                best.map(|score| (score, cmd.clone()))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.title.cmp(b.1.title)));
        return scored
            .into_iter()
            .map(|(_, c)| LauncherResult::Command(c))
            .collect();
    }

    let mut results = Vec::new();
    if trimmed.is_empty() {
        results.extend(apps.iter().cloned().map(LauncherResult::App));
        return results;
    }

    if let Some(conv) = eval_conversion(trimmed) {
        results.push(LauncherResult::Conversion(conv));
    } else if let Some(calc) = eval_calculator(trimmed) {
        results.push(LauncherResult::Calc(calc));
    }

    let mut scored_apps: Vec<(i64, DesktopApp)> = apps
        .iter()
        .filter_map(|app| {
            let mut best = matcher.fuzzy_match(&app.name, trimmed);
            if let Some(gen) = &app.generic_name {
                if let Some(s) = matcher.fuzzy_match(gen, trimmed) {
                    best = Some(best.map_or(s - 5, |b| b.max(s - 5)));
                }
            }
            for kw in &app.keywords {
                if let Some(s) = matcher.fuzzy_match(kw, trimmed) {
                    best = Some(best.map_or(s - 10, |b| b.max(s - 10)));
                }
            }
            if let Some(comment) = &app.comment {
                if let Some(s) = matcher.fuzzy_match(comment, trimmed) {
                    best = Some(best.map_or(s / 2, |b| b.max(s / 2)));
                }
            }
            best.map(|score| (score, app.clone()))
        })
        .collect();
    scored_apps.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.name.to_ascii_lowercase().cmp(&b.1.name.to_ascii_lowercase()))
    });
    results.extend(scored_apps.into_iter().map(|(_, a)| LauncherResult::App(a)));
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_desktop_entry_and_exec_args() {
        let desktop = "\
[Desktop Entry]
Type=Application
Name=Firefox
Name[fr]=Renard de feu
GenericName=Web Browser
Comment=Browse the Web
Exec=/usr/lib/firefox/firefox %u --name \"My Profile\"
Icon=firefox
Terminal=false
Keywords=internet;web;browser;

[Desktop Action new-window]
Name=New Window
Exec=firefox --new-window
";
        let app = parse_desktop_entry("firefox", desktop).unwrap();
        assert_eq!(app.name, "Firefox");
        assert_eq!(app.generic_name.as_deref(), Some("Web Browser"));
        assert_eq!(app.keywords, vec!["internet", "web", "browser"]);
        assert_eq!(
            parse_exec_args(&app.exec),
            vec!["/usr/lib/firefox/firefox", "--name", "My Profile"]
        );

        let hidden = "[Desktop Entry]\nType=Application\nName=Secret\nExec=secret\nNoDisplay=true\n";
        assert!(parse_desktop_entry("secret", hidden).is_none());

        let sway_excluded =
            "[Desktop Entry]\nType=Application\nName=GnomeOnly\nExec=go\nNotShowIn=GNOME;Sway;\n";
        assert!(parse_desktop_entry("gnome-only", sway_excluded).is_none());
    }

    #[test]
    fn test_calculator_expressions_and_safety() {
        assert_eq!(eval_calculator("2 + 2").unwrap().display, "4");
        assert_eq!(eval_calculator("24 * 17").unwrap().display, "408");
        assert_eq!(eval_calculator("(3 + 5) * 2^3").unwrap().display, "64");
        assert_eq!(eval_calculator("15% of 480").unwrap().display, "72");
        assert_eq!(eval_calculator("sqrt(81) + abs(-5)").unwrap().display, "14");
        assert_eq!(eval_calculator("10 × 4 ÷ 2").unwrap().display, "20");
        assert!(eval_calculator("10 / 0").is_none());
        assert!(eval_calculator("2024").is_none());
        assert!(eval_calculator("firefox").is_none());
    }

    #[test]
    fn test_unit_conversions() {
        assert_eq!(eval_conversion("12 km to mi").unwrap().display, "7.456 mi");
        assert_eq!(eval_conversion("100 f to c").unwrap().display, "37.778 °C");
        assert_eq!(eval_conversion("0 c in f").unwrap().display, "32 °F");
        assert_eq!(eval_conversion("500 mb to gb").unwrap().display, "0.5 GB");
        assert_eq!(eval_conversion("1024 mib to gib").unwrap().display, "1 GiB");
        assert_eq!(eval_conversion("2h to min").unwrap().display, "120 min");
        assert_eq!(eval_conversion("100 km/h -> mph").unwrap().display, "62.137 mph");
        assert_eq!(eval_conversion("5'10\" to cm").unwrap().display, "177.8 cm");
        assert_eq!(eval_conversion("5ft 10in to cm").unwrap().display, "177.8 cm");
        assert_eq!(eval_conversion("100 mbps to mb/s").unwrap().display, "12.5 MB/s");
        assert_eq!(eval_conversion("255 to hex").unwrap().display, "0xFF");
        assert_eq!(eval_conversion("0xff to dec").unwrap().display, "255");
        assert_eq!(eval_conversion("42 to bin").unwrap().display, "0b101010");
        assert_eq!(eval_conversion("64 to oct").unwrap().display, "0o100");
        assert_eq!(eval_conversion("(10 + 5) km as mi").unwrap().display, "9.321 mi");
        assert_eq!(eval_conversion("1 kwh to kcal").unwrap().display, "860.421 kcal");
        assert_eq!(eval_conversion("1 atm to psi").unwrap().display, "14.696 psi");
        assert_eq!(eval_conversion("180 deg to rad").unwrap().display, "3.142 rad");
        assert_eq!(eval_conversion("1 m to mi").unwrap().display, "0.000621 mi");
        assert!(eval_conversion("10 km to kg").is_none());
        assert!(eval_conversion("hello to world").is_none());
    }

    #[test]
    fn test_launcher_search_modes() {
        let apps = vec![
            DesktopApp {
                id: "foot".into(),
                name: "Foot".into(),
                generic_name: Some("Terminal".into()),
                comment: None,
                icon: Some("foot".into()),
                exec: "foot".into(),
                keywords: vec!["shell".into()],
                terminal: false,
            },
            DesktopApp {
                id: "firefox".into(),
                name: "Firefox".into(),
                generic_name: Some("Web Browser".into()),
                comment: None,
                icon: Some("firefox".into()),
                exec: "firefox".into(),
                keywords: vec!["web".into()],
                terminal: false,
            },
        ];

        // Command mode lists all when empty, filters when typing
        let all_cmds = search_launcher(">", &apps);
        assert_eq!(all_cmds.len(), COMMANDS.len());
        let theme_cmds = search_launcher(">theme", &apps);
        assert!(matches!(
            theme_cmds.first(),
            Some(LauncherResult::Command(c)) if c.action == CommandAction::ThemePicker
        ));

        // Calculator & conversion appear at top
        assert!(matches!(
            search_launcher("15% of 200", &apps).first(),
            Some(LauncherResult::Calc(c)) if c.display == "30"
        ));
        assert!(matches!(
            search_launcher("10 km to mi", &apps).first(),
            Some(LauncherResult::Conversion(c)) if c.display == "6.214 mi"
        ));

        // App search fuzzy matches name and keywords
        let term = search_launcher("shell", &apps);
        assert!(matches!(
            term.first(),
            Some(LauncherResult::App(a)) if a.id == "foot"
        ));
    }
}
