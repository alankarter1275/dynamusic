//! Island v2 Drop Tray (`15-drop-tray-dragging-in.png` & `16-drop-tray-holding-files.png`).
//!
//! - Empty / drag-over state: dashed teal drop zone with 3 fanned colored file sheets
//! - Holding state: 3-column tile grid (real image thumbnails or colored file sheets),
//!   click to select (accent border + check badge), single-tile outbound drag,
//!   and floating bottom action dock (`Drag all | Copy path | Open | Remove`).

use gtk4::cairo;
use gtk4::gdk::{ContentProvider, DragAction, Texture};
use gtk4::gdk_pixbuf::Pixbuf;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, ContentFit, DragSource, DrawingArea, Grid, Label, Orientation,
    Overflow, Overlay, Picture, PolicyType, ScrolledWindow,
};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

const MAX_THUMBNAIL_BYTES: u64 = 10 * 1024 * 1024;
const THUMBNAIL_SIZE_PX: i32 = 112;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropItem {
    pub path: PathBuf,
    pub name: String,
    pub size_bytes: u64,
    pub is_dir: bool,
    pub is_image: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StageReport {
    pub added: usize,
    pub skipped_duplicates: usize,
    pub missing: Vec<String>,
}

pub struct DropTrayState {
    items: Vec<DropItem>,
    item_keys: Vec<PathBuf>,
    seen_keys: HashSet<PathBuf>,
    auto_clear: bool,
}

impl Default for DropTrayState {
    fn default() -> Self {
        Self::new()
    }
}

impl DropTrayState {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            item_keys: Vec::new(),
            seen_keys: HashSet::new(),
            auto_clear: true,
        }
    }

    pub fn items(&self) -> &[DropItem] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn auto_clear(&self) -> bool {
        self.auto_clear
    }

    #[allow(dead_code)]
    pub fn set_auto_clear(&mut self, enabled: bool) {
        self.auto_clear = enabled;
    }

    pub fn total_bytes(&self) -> u64 {
        self.items.iter().map(|i| i.size_bytes).sum()
    }

    pub fn stage_paths(&mut self, raw_paths: &[String]) -> StageReport {
        let mut report = StageReport::default();

        for raw in raw_paths {
            if raw.is_empty() {
                continue;
            }

            let path = PathBuf::from(raw);
            let meta = match std::fs::metadata(&path) {
                Ok(meta) => meta,
                Err(_) => {
                    report.missing.push(raw.clone());
                    continue;
                }
            };

            let key = dedup_key(&path);
            if !self.seen_keys.insert(key.clone()) {
                report.skipped_duplicates += 1;
                continue;
            }

            let is_dir = meta.is_dir();
            let size_bytes = if is_dir { 0 } else { meta.len() };
            let name = display_name(&path);
            let is_image = !is_dir && has_image_extension(&path);

            self.items.push(DropItem {
                path: normalize_path(&path),
                name,
                size_bytes,
                is_dir,
                is_image,
            });
            self.item_keys.push(key);
            report.added += 1;
        }

        report
    }

    pub fn remove_by_path(&mut self, path: &Path) -> bool {
        let normalized = normalize_path(path);
        let target_key = dedup_key(path);
        let Some(pos) = self
            .items
            .iter()
            .zip(self.item_keys.iter())
            .position(|(item, key)| item.path == normalized || item.path == path || key == &target_key)
        else {
            return false;
        };
        let _removed_item = self.items.remove(pos);
        let removed_key = self.item_keys.remove(pos);
        self.seen_keys.remove(&removed_key);
        true
    }

    pub fn remove_paths(&mut self, paths: &[PathBuf]) -> usize {
        let mut removed = 0;
        for path in paths {
            if self.remove_by_path(path) {
                removed += 1;
            }
        }
        removed
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.item_keys.clear();
        self.seen_keys.clear();
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        path.to_path_buf()
    } else {
        out
    }
}

fn dedup_key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| normalize_path(path))
}

fn display_name(path: &Path) -> String {
    let normalized = normalize_path(path);
    normalized
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| normalized.to_string_lossy().into_owned())
}

fn lowercase_extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
}

fn has_image_extension(path: &Path) -> bool {
    matches!(
        lowercase_extension(path).as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg" | "tif" | "tiff" | "avif")
    )
}

pub fn is_small_image_candidate(item: &DropItem) -> bool {
    item.is_image && !item.is_dir && item.size_bytes <= MAX_THUMBNAIL_BYTES
}

pub fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;

    if bytes < 1024 {
        format!("{bytes} B")
    } else if (bytes as f64) < MB {
        format!("{:.1} KB", bytes as f64 / KB)
    } else if (bytes as f64) < GB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else {
        format!("{:.1} GB", bytes as f64 / GB)
    }
}

#[allow(dead_code)]
pub fn icon_glyph_for_item(item: &DropItem) -> &'static str {
    if item.is_dir {
        return "󰉋";
    }
    if item.is_image {
        return "󰋩";
    }
    match lowercase_extension(&item.path).as_deref() {
        Some("mp4" | "mkv" | "webm" | "mov" | "avi") => "󰕧",
        Some("mp3" | "flac" | "ogg" | "opus" | "wav" | "m4a") => "󰝚",
        Some("zip" | "tar" | "gz" | "xz" | "zst" | "7z" | "rar") => "󰗄",
        Some("pdf") => "󰈦",
        Some("txt" | "md" | "rs" | "toml" | "json" | "yaml" | "yml" | "sh" | "py" | "conf") => {
            "󰈙"
        }
        _ => "󰈔",
    }
}

fn sheet_badge_and_color(item: &DropItem) -> (String, (f64, f64, f64)) {
    if item.is_dir {
        return ("DIR".to_string(), crate::theme::active_palette().accent);
    }
    let ext = lowercase_extension(&item.path).unwrap_or_default();
    let label = if ext.is_empty() {
        "FILE".to_string()
    } else {
        ext.chars().take(4).collect::<String>().to_ascii_uppercase()
    };
    let rgb = match ext.as_str() {
        "pdf" => (1.0, 0.706, 0.671),                                  // #FFB4AB soft pink
        "zip" | "tar" | "gz" | "xz" | "zst" | "7z" | "rar" => (1.0, 0.835, 0.604), // #FFD59A amber
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" => (0.659, 0.796, 0.886), // #A8CBE2 sky
        "mp4" | "mkv" | "webm" | "mov" | "mp3" | "flac" | "opus" => (0.949, 0.722, 0.627), // #F2B8A0 peach
        "txt" | "md" | "rs" | "toml" | "json" | "py" | "sh" => (0.78, 0.72, 0.91), // #C7B8E8 lavender
        _ => (0.745, 0.788, 0.769),                                    // #BEC9C4 neutral
    };
    (label, rgb)
}

fn encode_uri_bytes(raw: &[u8]) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for &b in raw {
        let keep = matches!(
            b,
            b'A'..=b'Z'
                | b'a'..=b'z'
                | b'0'..=b'9'
                | b'-'
                | b'_'
                | b'.'
                | b'~'
                | b'/'
        );
        if keep {
            out.push(b as char);
        } else {
            out.push('%');
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

pub fn build_uri_list(paths: &[PathBuf]) -> String {
    if paths.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for path in paths {
        let normalized = normalize_path(path);
        let raw = normalized.as_os_str().as_encoded_bytes();
        out.push_str("file://");
        out.push_str(&encode_uri_bytes(raw));
        out.push_str("\r\n");
    }
    out
}

fn set_overlay_pass_through(widget: &impl IsA<gtk4::Widget>, pass_through: bool) {
    let Some(native) = widget.native() else {
        return;
    };
    let Some(surface) = native.surface() else {
        return;
    };
    if pass_through {
        let empty = gtk4::cairo::Region::create();
        surface.set_input_region(Some(&empty));
    } else {
        surface.set_input_region(None);
    }
}

fn uri_list_provider(paths: &[PathBuf]) -> ContentProvider {
    let payload = build_uri_list(paths);
    let bytes = glib::Bytes::from_owned(payload.into_bytes());
    ContentProvider::for_bytes("text/uri-list", &bytes)
}

fn load_thumbnail_texture(path: &Path) -> Option<Texture> {
    let pixbuf =
        Pixbuf::from_file_at_scale(path, THUMBNAIL_SIZE_PX, THUMBNAIL_SIZE_PX, true).ok()?;
    Some(Texture::for_pixbuf(&pixbuf))
}

fn draw_sheet(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    color: (f64, f64, f64),
    label: &str,
) {
    draw_sheet_offset(cr, w, h, color, label, 0.0);
}

fn draw_sheet_offset(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    color: (f64, f64, f64),
    label: &str,
    label_dx: f64,
) {
    let fold = 14.0_f64;
    let r = 9.0_f64;
    cr.new_path();
    cr.move_to(r, 0.0);
    cr.line_to(w - fold, 0.0);
    cr.curve_to(w - 2.0, 0.0, w, 2.0, w, fold);
    cr.line_to(w, h - r);
    cr.arc(w - r, h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.line_to(r, h);
    cr.arc(r, h - r, r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.line_to(0.0, r);
    cr.arc(r, r, r, std::f64::consts::PI, 3.0 * std::f64::consts::FRAC_PI_2);
    cr.close_path();
    cr.set_source_rgb(color.0, color.1, color.2);
    let _ = cr.fill();

    // Crisp uppercase extension tag inside sheet
    cr.set_source_rgb(0.078, 0.125, 0.110); // #14201C
    cr.select_font_face("Roboto Flex", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
    cr.set_font_size(12.5);
    if let Ok(ext) = cr.text_extents(label) {
        let tx = (w - ext.width()) / 2.0 - ext.x_bearing() + label_dx;
        let ty = (h - ext.height()) / 2.0 - ext.y_bearing() + 6.0;
        cr.move_to(tx, ty);
        let _ = cr.show_text(label);
    }
}

fn build_drop_emblem() -> DrawingArea {
    let area = DrawingArea::new();
    area.set_content_width(60);
    area.set_content_height(60);
    area.set_halign(Align::Center);
    area.set_draw_func(|_, cr, w, h| {
        let pal = crate::theme::active_palette();
        let cx = w as f64 / 2.0;
        let cy = h as f64 / 2.0;

        // Soft tonal circle container
        cr.set_source_rgba(pal.surface_high.0, pal.surface_high.1, pal.surface_high.2, 0.95);
        cr.arc(cx, cy, 27.0, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();

        // Subtle accent ring
        cr.set_source_rgba(pal.accent.0, pal.accent.1, pal.accent.2, 0.22);
        cr.set_line_width(1.25);
        cr.arc(cx, cy, 27.0, 0.0, std::f64::consts::TAU);
        let _ = cr.stroke();

        // Minimal crisp arrow-into-tray icon
        cr.set_source_rgb(pal.accent.0, pal.accent.1, pal.accent.2);
        cr.set_line_width(2.0);
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_line_join(cairo::LineJoin::Round);

        // Downward shaft + chevron
        cr.move_to(cx, cy - 11.0);
        cr.line_to(cx, cy + 3.0);
        let _ = cr.stroke();
        cr.move_to(cx - 5.5, cy - 2.0);
        cr.line_to(cx, cy + 3.5);
        cr.line_to(cx + 5.5, cy - 2.0);
        let _ = cr.stroke();

        // Tray base bracket
        cr.move_to(cx - 10.5, cy + 5.5);
        cr.line_to(cx - 10.5, cy + 9.0);
        cr.arc_negative(cx - 8.5, cy + 9.0, 2.0, std::f64::consts::PI, std::f64::consts::FRAC_PI_2);
        cr.line_to(cx + 8.5, cy + 11.0);
        cr.arc_negative(cx + 8.5, cy + 9.0, 2.0, std::f64::consts::FRAC_PI_2, 0.0);
        cr.line_to(cx + 10.5, cy + 5.5);
        let _ = cr.stroke();
    });
    area
}

#[derive(Clone)]
pub struct DropTrayPanel {
    pub container: GtkBox,
    state: Rc<RefCell<DropTrayState>>,
    selected: Rc<RefCell<HashSet<PathBuf>>>,
    header_box: GtkBox,
    meta_label: Label,
    clear_btn: Button,
    drop_zone: GtkBox,
    scroll: ScrolledWindow,
    grid: Grid,
    dock_box: GtkBox,
    drag_all_btn: Button,
    copy_btn: Button,
    open_btn: Button,
    remove_btn: Button,
    textures: Rc<RefCell<Vec<Texture>>>,
    is_open: Rc<Cell<bool>>,
    rows_dirty: Rc<Cell<bool>>,
    on_change: Rc<dyn Fn(usize)>,
    on_toast: Rc<dyn Fn(&str, bool)>,
    on_close: Rc<dyn Fn()>,
}

impl DropTrayPanel {
    pub fn new(
        on_change: Rc<dyn Fn(usize)>,
        on_toast: Rc<dyn Fn(&str, bool)>,
        on_close: Rc<dyn Fn()>,
    ) -> Self {
        let state = Rc::new(RefCell::new(DropTrayState::new()));
        let selected: Rc<RefCell<HashSet<PathBuf>>> = Rc::new(RefCell::new(HashSet::new()));
        let textures = Rc::new(RefCell::new(Vec::new()));

        let container = GtkBox::new(Orientation::Vertical, 12);
        container.add_css_class("iv2-drop-panel");
        container.set_hexpand(true);
        container.set_vexpand(true);

        // Header: "Drop tray" + "3 files · 4.2 MB" left, "Clear" chip right
        let header_box = GtkBox::new(Orientation::Horizontal, 8);
        let title_col = GtkBox::new(Orientation::Vertical, 1);
        title_col.set_hexpand(true);
        let title = Label::new(Some("Drop tray"));
        title.add_css_class("iv2-card-title");
        title.set_halign(Align::Start);
        let meta_label = Label::new(Some("0 files"));
        meta_label.add_css_class("iv2-sub");
        meta_label.set_halign(Align::Start);
        title_col.append(&title);
        title_col.append(&meta_label);

        let clear_btn = Button::with_label("Clear");
        clear_btn.add_css_class("iv2-chip");
        clear_btn.set_can_focus(false);
        clear_btn.set_valign(Align::Center);

        header_box.append(&title_col);
        header_box.append(&clear_btn);

        // Empty / Idle drop zone — calm minimal surface with dashed hairline
        let drop_zone = GtkBox::new(Orientation::Vertical, 10);
        drop_zone.add_css_class("iv2-drop-zone");
        drop_zone.set_valign(Align::Center);
        drop_zone.set_halign(Align::Fill);
        let emblem = build_drop_emblem();
        let dz_title = Label::new(Some("Drop files or images"));
        dz_title.add_css_class("iv2-drop-zone-title");
        let dz_sub = Label::new(Some("Drag from files or browser  ·  Shift+R in Yazi"));
        dz_sub.add_css_class("iv2-meta");
        drop_zone.append(&emblem);
        drop_zone.append(&dz_title);
        drop_zone.append(&dz_sub);

        // 3-column file card grid (16-drop-tray-holding-files.png)
        let scroll = ScrolledWindow::new();
        scroll.set_policy(PolicyType::Never, PolicyType::Automatic);
        scroll.set_propagate_natural_height(true);
        scroll.set_max_content_height(290);
        scroll.set_hexpand(true);
        scroll.set_can_focus(false);

        let grid = Grid::new();
        grid.set_column_homogeneous(true);
        grid.set_column_spacing(8);
        grid.set_row_spacing(8);
        scroll.set_child(Some(&grid));

        // Floating bottom action dock (Drag all | Copy path | Open | Remove)
        let dock_box = GtkBox::new(Orientation::Horizontal, 6);
        dock_box.add_css_class("iv2-drop-dock");
        dock_box.set_halign(Align::Center);

        let drag_all_btn = Button::with_label("Drag all");
        drag_all_btn.add_css_class("iv2-drop-go");
        drag_all_btn.set_can_focus(false);

        let copy_btn = Button::with_label("Copy path");
        copy_btn.add_css_class("iv2-drop-act");
        copy_btn.set_can_focus(false);

        let open_btn = Button::with_label("Open");
        open_btn.add_css_class("iv2-drop-act");
        open_btn.set_can_focus(false);

        let remove_btn = Button::with_label("Remove");
        remove_btn.add_css_class("iv2-drop-act");
        remove_btn.add_css_class("danger");
        remove_btn.set_can_focus(false);

        dock_box.append(&drag_all_btn);
        dock_box.append(&copy_btn);
        dock_box.append(&open_btn);
        dock_box.append(&remove_btn);

        container.append(&header_box);
        container.append(&drop_zone);
        container.append(&scroll);
        container.append(&dock_box);

        let panel = Self {
            container,
            state: state.clone(),
            selected,
            header_box,
            meta_label,
            clear_btn,
            drop_zone,
            scroll,
            grid,
            dock_box,
            drag_all_btn,
            copy_btn,
            open_btn,
            remove_btn,
            textures,
            is_open: Rc::new(Cell::new(false)),
            rows_dirty: Rc::new(Cell::new(true)),
            on_change,
            on_toast,
            on_close,
        };

        // Clear all
        {
            let p = panel.clone();
            panel.clear_btn.connect_clicked(move |_| p.clear());
        }

        // Copy path(s)
        {
            let p = panel.clone();
            panel.copy_btn.connect_clicked(move |_| {
                let paths = p.active_or_all_paths();
                if paths.is_empty() {
                    return;
                }
                let joined = paths
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("\n");
                copy_text(&joined);
                (p.on_toast)(
                    if paths.len() == 1 {
                        "Copied file path"
                    } else {
                        "Copied file paths"
                    },
                    false,
                );
            });
        }

        // Open selected (or first) file
        {
            let p = panel.clone();
            panel.open_btn.connect_clicked(move |_| {
                let paths = p.active_or_all_paths();
                if let Some(first) = paths.first() {
                    let _ = std::process::Command::new("xdg-open").arg(first).spawn();
                    (p.on_close)();
                }
            });
        }

        // Remove selected (or clear none message)
        {
            let p = panel.clone();
            panel.remove_btn.connect_clicked(move |_| {
                let targets: Vec<PathBuf> = p.selected.borrow().iter().cloned().collect();
                if targets.is_empty() {
                    (p.on_toast)("Select a file tile first", false);
                    return;
                }
                let removed = p.state.borrow_mut().remove_paths(&targets);
                p.selected.borrow_mut().clear();
                if removed > 0 {
                    p.rebuild_rows();
                    (p.on_change)(p.count());
                }
            });
        }

        // Wire Drag All outbound source
        {
            let drag_all = DragSource::new();
            drag_all.set_actions(DragAction::COPY);
            let cancelled = Rc::new(Cell::new(false));
            let dragged_snapshot: Rc<RefCell<Vec<PathBuf>>> = Rc::new(RefCell::new(Vec::new()));

            let st_prep = state.clone();
            let cancel_prep = cancelled.clone();
            let snap_prep = dragged_snapshot.clone();
            drag_all.connect_prepare(move |_, _, _| {
                cancel_prep.set(false);
                let paths: Vec<PathBuf> = st_prep
                    .borrow()
                    .items()
                    .iter()
                    .map(|i| i.path.clone())
                    .collect();
                *snap_prep.borrow_mut() = paths.clone();
                if paths.is_empty() {
                    None
                } else {
                    Some(uri_list_provider(&paths))
                }
            });

            let p_begin = panel.clone();
            drag_all.connect_drag_begin(move |_, _| {
                set_overlay_pass_through(&p_begin.container, true);
            });

            let cancel_ev = cancelled.clone();
            drag_all.connect_drag_cancel(move |_, _, _| {
                cancel_ev.set(true);
                false
            });

            let p_end = panel.clone();
            let cancel_end = cancelled;
            let snap_end = dragged_snapshot;
            drag_all.connect_drag_end(move |_, _, _| {
                set_overlay_pass_through(&p_end.container, false);
                let paths = std::mem::take(&mut *snap_end.borrow_mut());
                if !cancel_end.get() && !paths.is_empty() && p_end.state.borrow().auto_clear() {
                    let removed = p_end.state.borrow_mut().remove_paths(&paths);
                    if removed > 0 {
                        p_end.selected.borrow_mut().clear();
                        p_end.rows_dirty.set(true);
                        p_end.sync_header_and_empty();
                        (p_end.on_change)(p_end.count());
                        (p_end.on_toast)("Cleared dragged files", false);
                        if p_end.is_open.get() {
                            let p_idle = p_end.clone();
                            glib::idle_add_local_once(move || {
                                if p_idle.is_open.get() && p_idle.rows_dirty.get() {
                                    p_idle.rebuild_rows();
                                }
                            });
                        }
                    }
                }
            });

            panel.drag_all_btn.add_controller(drag_all);
        }

        panel.sync_header_and_empty();
        panel
    }

    fn active_or_all_paths(&self) -> Vec<PathBuf> {
        let sel = self.selected.borrow();
        if !sel.is_empty() {
            return self
                .state
                .borrow()
                .items()
                .iter()
                .filter(|i| sel.contains(&i.path))
                .map(|i| i.path.clone())
                .collect();
        }
        self.state
            .borrow()
            .items()
            .iter()
            .map(|i| i.path.clone())
            .collect()
    }

    pub fn stage_paths(&self, raw_paths: &[String]) -> StageReport {
        let report = self.state.borrow_mut().stage_paths(raw_paths);
        if report.added > 0 {
            self.rows_dirty.set(true);
        }
        self.sync_header_and_empty();
        (self.on_change)(self.count());
        report
    }

    pub fn set_open(&self, open: bool) {
        let was_open = self.is_open.replace(open);
        if open {
            if !was_open || self.rows_dirty.get() {
                self.rebuild_rows();
            }
        } else if was_open || self.grid.first_child().is_some() {
            self.release_ephemeral_ui();
        }
    }

    pub fn clear(&self) {
        self.state.borrow_mut().clear();
        self.selected.borrow_mut().clear();
        self.rows_dirty.set(true);
        self.release_ephemeral_ui();
        self.sync_header_and_empty();
        (self.on_change)(0);
    }

    pub fn count(&self) -> usize {
        self.state.borrow().len()
    }

    pub fn rebuild_rows(&self) {
        self.release_ephemeral_ui();
        let items: Vec<DropItem> = self.state.borrow().items().to_vec();
        self.sync_header_and_empty();

        for (i, item) in items.iter().enumerate() {
            let tile = self.build_tile(item);
            let col = (i % 3) as i32;
            let row = (i / 3) as i32;
            self.grid.attach(&tile, col, row, 1, 1);
        }
        self.rows_dirty.set(false);
    }

    pub fn release_ephemeral_ui(&self) {
        while let Some(child) = self.grid.first_child() {
            self.grid.remove(&child);
        }
        self.textures.borrow_mut().clear();
        self.rows_dirty.set(true);
    }

    fn sync_header_and_empty(&self) {
        let (count, total) = {
            let st = self.state.borrow();
            (st.len(), st.total_bytes())
        };
        let has_items = count > 0;
        self.header_box.set_visible(has_items);
        self.drop_zone.set_visible(!has_items);
        self.scroll.set_visible(has_items);
        self.dock_box.set_visible(has_items);
        self.clear_btn.set_sensitive(has_items);
        self.meta_label.set_label(&format!(
            "{} {} · {}",
            count,
            if count == 1 { "file" } else { "files" },
            format_file_size(total)
        ));
    }

    fn build_tile(&self, item: &DropItem) -> Button {
        let tile = Button::new();
        tile.add_css_class("iv2-drop-tile");
        if self.selected.borrow().contains(&item.path) {
            tile.add_css_class("selected");
        }
        tile.set_can_focus(false);

        let col = GtkBox::new(Orientation::Vertical, 6);
        col.set_hexpand(true);

        // Preview frame (real thumbnail or colored folded file sheet)
        let preview_overlay = Overlay::new();
        let preview_box = GtkBox::new(Orientation::Vertical, 0);
        preview_box.add_css_class("iv2-drop-preview");
        preview_box.set_size_request(-1, 78);
        preview_box.set_overflow(Overflow::Hidden);
        preview_box.set_halign(Align::Fill);
        preview_box.set_valign(Align::Center);

        if is_small_image_candidate(item) {
            if let Some(tex) = load_thumbnail_texture(&item.path) {
                let pic = Picture::for_paintable(&tex);
                pic.set_content_fit(ContentFit::Cover);
                pic.set_can_shrink(true);
                pic.set_size_request(-1, 78);
                preview_box.append(&pic);
                self.textures.borrow_mut().push(tex);
            } else {
                let (tag, rgb) = sheet_badge_and_color(item);
                preview_box.append(&make_sheet_area(tag, rgb));
            }
        } else {
            let (tag, rgb) = sheet_badge_and_color(item);
            preview_box.append(&make_sheet_area(tag, rgb));
        }

        let check = Label::new(Some("✓"));
        check.add_css_class("iv2-drop-check");
        check.set_halign(Align::End);
        check.set_valign(Align::Start);
        check.set_visible(self.selected.borrow().contains(&item.path));

        preview_overlay.set_child(Some(&preview_box));
        preview_overlay.add_overlay(&check);

        let name_lbl = Label::new(Some(&item.name));
        name_lbl.add_css_class("iv2-drop-name");
        name_lbl.set_halign(Align::Start);
        name_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);

        let size_txt = if item.is_dir {
            "Folder".to_string()
        } else {
            format_file_size(item.size_bytes)
        };
        let meta_lbl = Label::new(Some(&size_txt));
        meta_lbl.add_css_class("iv2-meta");
        meta_lbl.set_halign(Align::Start);

        col.append(&preview_overlay);
        col.append(&name_lbl);
        col.append(&meta_lbl);
        tile.set_child(Some(&col));

        // Click toggles selection
        {
            let sel = self.selected.clone();
            let path = item.path.clone();
            let t_ref = tile.clone();
            let chk = check;
            tile.connect_clicked(move |_| {
                let mut s = sel.borrow_mut();
                if s.contains(&path) {
                    s.remove(&path);
                    t_ref.remove_css_class("selected");
                    chk.set_visible(false);
                } else {
                    s.insert(path.clone());
                    t_ref.add_css_class("selected");
                    chk.set_visible(true);
                }
            });
        }

        // Single-file outbound Wayland drag source
        let drag = DragSource::new();
        drag.set_actions(DragAction::COPY);
        let cancelled = Rc::new(Cell::new(false));
        let path_drag = item.path.clone();
        let cancel_prep = cancelled.clone();
        drag.connect_prepare(move |_, _, _| {
            cancel_prep.set(false);
            Some(uri_list_provider(std::slice::from_ref(&path_drag)))
        });

        let p_begin = self.clone();
        drag.connect_drag_begin(move |_, _| {
            set_overlay_pass_through(&p_begin.container, true);
        });

        let cancel_ev = cancelled.clone();
        drag.connect_drag_cancel(move |_, _, _| {
            cancel_ev.set(true);
            false
        });

        let p_end = self.clone();
        let path_end = item.path.clone();
        let cancel_end = cancelled;
        drag.connect_drag_end(move |_, _, _| {
            set_overlay_pass_through(&p_end.container, false);
            if !cancel_end.get() && p_end.state.borrow().auto_clear() {
                if p_end.state.borrow_mut().remove_by_path(&path_end) {
                    p_end.selected.borrow_mut().remove(&path_end);
                    p_end.rows_dirty.set(true);
                    p_end.sync_header_and_empty();
                    (p_end.on_change)(p_end.count());
                    if p_end.is_open.get() {
                        let p_idle = p_end.clone();
                        glib::idle_add_local_once(move || {
                            if p_idle.is_open.get() && p_idle.rows_dirty.get() {
                                p_idle.rebuild_rows();
                            }
                        });
                    }
                }
            }
        });

        tile.add_controller(drag);
        tile
    }
}

fn make_sheet_area(tag: String, rgb: (f64, f64, f64)) -> DrawingArea {
    let area = DrawingArea::new();
    area.set_content_width(48);
    area.set_content_height(58);
    area.set_halign(Align::Center);
    area.set_valign(Align::Center);
    area.set_vexpand(true);
    area.set_draw_func(move |_, cr, w, h| {
        let x = (w as f64 - 46.0) / 2.0;
        let y = (h as f64 - 56.0) / 2.0;
        let _ = cr.save();
        cr.translate(x, y);
        draw_sheet(cr, 46.0, 56.0, rgb, &tag);
        let _ = cr.restore();
    });
    area
}

fn copy_text(text: &str) {
    let mut child = match std::process::Command::new("wl-copy")
        .stdin(std::process::Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return,
    };
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        let _ = stdin.write_all(text.as_bytes());
    }
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "dynamusic_drop_test_{label}_{}_{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_stage_paths_deduplicates_and_reports_missing() {
        let dir = make_temp_dir("dedup");
        let file = dir.join("note.txt");
        std::fs::write(&file, b"hello").unwrap();
        let sub = dir.join("folder");
        std::fs::create_dir(&sub).unwrap();
        let missing = dir.join("does-not-exist.png");

        let mut state = DropTrayState::new();
        let report = state.stage_paths(&[
            file.to_string_lossy().into_owned(),
            file.to_string_lossy().into_owned(),
            format!("{}/", sub.to_string_lossy()),
            sub.to_string_lossy().into_owned(),
            missing.to_string_lossy().into_owned(),
        ]);

        assert_eq!(report.added, 2);
        assert_eq!(report.skipped_duplicates, 2);
        assert_eq!(report.missing.len(), 1);
        assert_eq!(state.len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_stage_paths_preserves_order_and_classifies_images_and_dirs() {
        let dir = make_temp_dir("classify");
        let img = dir.join("photo.JPG");
        let doc = dir.join("report.pdf");
        let sub = dir.join("pics");
        std::fs::write(&img, b"1234").unwrap();
        std::fs::write(&doc, b"123456").unwrap();
        std::fs::create_dir(&sub).unwrap();

        let mut state = DropTrayState::new();
        let report = state.stage_paths(&[
            img.to_string_lossy().into_owned(),
            sub.to_string_lossy().into_owned(),
            doc.to_string_lossy().into_owned(),
        ]);

        assert_eq!(report.added, 3);
        let items = state.items();
        assert_eq!(items[0].name, "photo.JPG");
        assert!(items[0].is_image && !items[0].is_dir);
        assert_eq!(items[0].size_bytes, 4);

        assert_eq!(items[1].name, "pics");
        assert!(items[1].is_dir && !items[1].is_image);
        assert_eq!(items[1].size_bytes, 0);

        assert_eq!(items[2].name, "report.pdf");
        assert!(!items[2].is_image && !items[2].is_dir);
        assert_eq!(items[2].size_bytes, 6);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_remove_by_path_symlink_target_deleted_clears_seen_key() {
        let dir = make_temp_dir("symlink");
        let target = dir.join("real.txt");
        let link = dir.join("link.txt");
        std::fs::write(&target, b"data").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let mut state = DropTrayState::new();
        let report = state.stage_paths(&[link.to_string_lossy().into_owned()]);
        assert_eq!(report.added, 1);

        std::fs::remove_file(&link).unwrap();
        assert!(state.remove_by_path(&link));
        assert!(state.is_empty());

        let report2 = state.stage_paths(&[target.to_string_lossy().into_owned()]);
        assert_eq!(report2.added, 1);
        assert_eq!(report2.skipped_duplicates, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_stage_paths_preserves_trailing_space_filenames() {
        let dir = make_temp_dir("spaces");
        let spaced = dir.join("file ");
        std::fs::write(&spaced, b"spaced").unwrap();

        let mut state = DropTrayState::new();
        let report = state.stage_paths(&[spaced.to_string_lossy().into_owned()]);
        assert_eq!(report.added, 1);
        assert!(report.missing.is_empty());
        assert_eq!(state.items()[0].name, "file ");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_remove_paths_subset_only_removes_matching_items() {
        let dir = make_temp_dir("subset");
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();

        let mut state = DropTrayState::new();
        state.stage_paths(&[a.to_string_lossy().into_owned()]);
        state.stage_paths(&[b.to_string_lossy().into_owned()]);

        let removed = state.remove_paths(&[a.clone()]);
        assert_eq!(removed, 1);
        assert_eq!(state.len(), 1);
        assert_eq!(state.items()[0].name, "b.txt");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_remove_by_path_and_clear() {
        let dir = make_temp_dir("remove");
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();

        let mut state = DropTrayState::new();
        state.stage_paths(&[
            a.to_string_lossy().into_owned(),
            b.to_string_lossy().into_owned(),
        ]);
        assert!(state.remove_by_path(&a));
        assert!(!state.remove_by_path(&a));
        assert_eq!(state.len(), 1);
        assert_eq!(state.items()[0].name, "b.txt");

        state.clear();
        assert!(state.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_format_file_size_units() {
        assert_eq!(format_file_size(0), "0 B");
        assert_eq!(format_file_size(512), "512 B");
        assert_eq!(format_file_size(1536), "1.5 KB");
        assert_eq!(format_file_size(2 * 1024 * 1024 + 307 * 1024), "2.3 MB");
        assert_eq!(format_file_size(1024 * 1024 * 1024), "1.0 GB");
    }

    #[test]
    fn test_build_uri_list_percent_encodes_special_chars_and_uses_crlf() {
        let paths = vec![
            PathBuf::from("/tmp/my photo #1?.png"),
            PathBuf::from("/tmp/100%&done.txt"),
        ];
        assert_eq!(
            build_uri_list(&paths),
            "file:///tmp/my%20photo%20%231%3F.png\r\nfile:///tmp/100%25%26done.txt\r\n"
        );
        assert_eq!(build_uri_list(&[]), "");
    }

    #[test]
    fn test_small_image_candidate_respects_10mb_cap() {
        let small = DropItem {
            path: PathBuf::from("/tmp/a.png"),
            name: "a.png".into(),
            size_bytes: MAX_THUMBNAIL_BYTES,
            is_dir: false,
            is_image: true,
        };
        let huge = DropItem {
            size_bytes: MAX_THUMBNAIL_BYTES + 1,
            ..small.clone()
        };
        let doc = DropItem {
            is_image: false,
            ..small.clone()
        };
        assert!(is_small_image_candidate(&small));
        assert!(!is_small_image_candidate(&huge));
        assert!(!is_small_image_candidate(&doc));
    }

    #[test]
    fn test_icon_glyph_for_item_categories() {
        let make = |name: &str, is_dir: bool, is_image: bool| DropItem {
            path: PathBuf::from(name),
            name: name.into(),
            size_bytes: 10,
            is_dir,
            is_image,
        };
        assert_eq!(icon_glyph_for_item(&make("dir", true, false)), "󰉋");
        assert_eq!(icon_glyph_for_item(&make("a.png", false, true)), "󰋩");
        assert_eq!(icon_glyph_for_item(&make("a.mp4", false, false)), "󰕧");
        assert_eq!(icon_glyph_for_item(&make("a.flac", false, false)), "󰝚");
        assert_eq!(icon_glyph_for_item(&make("a.zip", false, false)), "󰗄");
        assert_eq!(icon_glyph_for_item(&make("a.pdf", false, false)), "󰈦");
        assert_eq!(icon_glyph_for_item(&make("a.rs", false, false)), "󰈙");
        assert_eq!(icon_glyph_for_item(&make("a.bin", false, false)), "󰈔");
    }
}
