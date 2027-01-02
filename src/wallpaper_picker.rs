//! Full-width horizontal Wallpaper Picker modeled after `ThemePickerPanel`.
//!
//! - Strictly scoped to `~/Pictures/Wallpaper` (subfolders become category chips).
//! - Manual thumbnail cache in `~/.cache/dynamusic/wallpapers/` — never generates
//!   thumbnails on startup or open.
//!   - **Sync** (`󰑐`): incremental (creates missing/changed thumbs, prunes deleted).
//!   - **Rebuild** (`󰚰`): discards all cached thumbnails and recreates them fresh.
//! - `Left`/`Right` navigate and auto-scroll horizontally; `Space` toggles
//!   full-card Quick Look preview (with `←`/`→` flip); `Enter` (or double-click /
//!   clicking the active card) applies the wallpaper live via `swaymsg` and, if
//!   the `wallpaper` theme is active, re-runs `matugen` (or built-in fallback)
//!   to retheme the whole desktop.

use crate::page_stack::{CascadeBox, SlideItem};
use crate::theme::{self, Theme};
use gtk4::gdk::Key;
use gtk4::gdk_pixbuf::Pixbuf;
use gtk4::glib::{self, Propagation};
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, DrawingArea, EventControllerKey, Label, Orientation, Overlay,
    PolicyType, PropagationPhase, ScrolledWindow, Stack,
};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::UNIX_EPOCH;

const THUMB_W: i32 = 280;
const THUMB_H: i32 = 160;
const CARD_W: i32 = 168;
const CARD_H: i32 = 108;

#[derive(Debug, Clone)]
pub struct WallpaperEntry {
    pub path: PathBuf,
    pub rel_key: String,
    pub name: String,
    pub category: String, // "" for root, subfolder name otherwise
    pub size: u64,
    pub mtime_secs: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ThumbMeta {
    thumb_file: String,
    size: u64,
    mtime_secs: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ThumbIndex {
    entries: HashMap<String, ThumbMeta>,
}

#[derive(Debug, Clone, Default)]
pub struct SyncStats {
    pub created: usize,
    pub skipped: usize,
    pub pruned: usize,
    pub failed: usize,
}

pub fn wallpaper_root() -> PathBuf {
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join("Pictures/Wallpaper"))
        .unwrap_or_else(|| PathBuf::from("/tmp/Wallpaper"))
}

pub fn thumb_cache_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".cache/dynamusic/wallpapers"))
        .unwrap_or_else(|| PathBuf::from("/tmp/dynamusic-wallpapers"))
}

fn current_wallpaper_path() -> PathBuf {
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".config/sway/current_wallpaper"))
        .unwrap_or_else(|| PathBuf::from("/tmp/current_wallpaper"))
}

fn is_image_ext(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp"
    )
}

pub fn scan_wallpapers(root: &Path) -> Vec<WallpaperEntry> {
    let mut out = Vec::new();
    scan_dir_recursive(root, root, &mut out);
    out.sort_by(|a, b| {
        a.category
            .to_ascii_lowercase()
            .cmp(&b.category.to_ascii_lowercase())
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    out
}

fn scan_dir_recursive(root: &Path, dir: &Path, out: &mut Vec<WallpaperEntry>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let file_name = entry.file_name();
        let name_str = file_name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            scan_dir_recursive(root, &path, out);
            continue;
        }
        if !path.is_file() || !is_image_ext(&path) {
            continue;
        }
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let category = rel
            .components()
            .next()
            .filter(|_| rel.components().count() > 1)
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .unwrap_or_default();
        let meta = entry.metadata().ok();
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let mtime_secs = meta
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| name_str.into_owned());
        let rel_key = rel.to_string_lossy().into_owned();
        out.push(WallpaperEntry {
            path,
            rel_key,
            name,
            category,
            size,
            mtime_secs,
        });
    }
}

fn stable_hash_hex(s: &str) -> String {
    // FNV-1a 64-bit for deterministic cache filenames without extra crates.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

fn index_path(cache_dir: &Path) -> PathBuf {
    cache_dir.join("index.json")
}

fn load_index(cache_dir: &Path) -> ThumbIndex {
    fs::read_to_string(index_path(cache_dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_index(cache_dir: &Path, idx: &ThumbIndex) {
    let _ = fs::create_dir_all(cache_dir);
    if let Ok(json) = serde_json::to_string(idx) {
        let _ = fs::write(index_path(cache_dir), json);
    }
}

fn cached_thumb_path(cache_dir: &Path, idx: &ThumbIndex, entry: &WallpaperEntry) -> Option<PathBuf> {
    let meta = idx.entries.get(&entry.rel_key)?;
    if meta.size != entry.size || meta.mtime_secs != entry.mtime_secs {
        return None;
    }
    let p = cache_dir.join(&meta.thumb_file);
    p.exists().then_some(p)
}

pub fn sync_thumbnails(root: &Path, cache_dir: &Path, full_rebuild: bool) -> SyncStats {
    if full_rebuild {
        let _ = fs::remove_dir_all(cache_dir);
    }
    let _ = fs::create_dir_all(cache_dir);
    let entries = scan_wallpapers(root);
    let mut idx = if full_rebuild {
        ThumbIndex::default()
    } else {
        load_index(cache_dir)
    };
    let live_keys: HashSet<String> = entries.iter().map(|e| e.rel_key.clone()).collect();
    let mut stats = SyncStats::default();

    // Prune stale index entries and thumbnail files.
    let stale_keys: Vec<String> = idx
        .entries
        .keys()
        .filter(|k| !live_keys.contains(*k))
        .cloned()
        .collect();
    for k in stale_keys {
        if let Some(meta) = idx.entries.remove(&k) {
            let _ = fs::remove_file(cache_dir.join(&meta.thumb_file));
            stats.pruned += 1;
        }
    }

    for entry in &entries {
        if !full_rebuild && cached_thumb_path(cache_dir, &idx, entry).is_some() {
            stats.skipped += 1;
            continue;
        }
        let thumb_file = format!("{}.jpg", stable_hash_hex(&entry.rel_key));
        let dest = cache_dir.join(&thumb_file);
        match Pixbuf::from_file_at_scale(&entry.path, THUMB_W, THUMB_H, true) {
            Ok(pb) => {
                if pb.savev(&dest, "jpeg", &[("quality", "82")]).is_ok() {
                    idx.entries.insert(
                        entry.rel_key.clone(),
                        ThumbMeta {
                            thumb_file,
                            size: entry.size,
                            mtime_secs: entry.mtime_secs,
                        },
                    );
                    stats.created += 1;
                } else {
                    stats.failed += 1;
                }
            }
            Err(_) => {
                stats.failed += 1;
            }
        }
    }

    save_index(cache_dir, &idx);
    stats
}

#[derive(Clone)]
pub struct WallpaperPickerPanel {
    pub container: GtkBox,
    pub top_slot: SlideItem,
    pub cards_box: CascadeBox,
    view_stack: Stack,
    scroll: ScrolledWindow,
    cats_box: GtkBox,
    count_label: Label,
    sync_btn: Button,
    rebuild_btn: Button,
    preview_area: DrawingArea,
    preview_pixbuf: Rc<RefCell<Option<Pixbuf>>>,
    preview_title: Label,
    preview_open: Rc<Cell<bool>>,
    syncing: Rc<Cell<bool>>,
    all_entries: Rc<RefCell<Vec<WallpaperEntry>>>,
    visible_entries: Rc<RefCell<Vec<WallpaperEntry>>>,
    thumb_index: Rc<RefCell<ThumbIndex>>,
    active_category: Rc<RefCell<String>>,
    card_buttons: Rc<RefCell<Vec<Button>>>,
    selected_idx: Rc<Cell<usize>>,
    on_apply_theme: Rc<dyn Fn(Theme)>,
    on_toast: Rc<dyn Fn(&str, bool)>,
    on_close: Rc<dyn Fn()>,
    on_preview_toggle: Rc<RefCell<Option<Rc<dyn Fn(bool)>>>>,
}

impl WallpaperPickerPanel {
    pub fn new(
        on_apply_theme: Rc<dyn Fn(Theme)>,
        on_toast: Rc<dyn Fn(&str, bool)>,
        on_close: Rc<dyn Fn()>,
    ) -> Self {
        let container = GtkBox::new(Orientation::Vertical, 10);
        container.add_css_class("iv2-theme-panel");
        container.set_hexpand(true);
        container.set_valign(Align::Start);

        // Top row: category chips + action buttons + counter
        let top_row = GtkBox::new(Orientation::Horizontal, 8);
        top_row.set_valign(Align::Center);

        let cats_scroll = ScrolledWindow::new();
        cats_scroll.set_policy(PolicyType::Automatic, PolicyType::Never);
        cats_scroll.set_hexpand(true);
        let cats_box = GtkBox::new(Orientation::Horizontal, 6);
        cats_box.set_valign(Align::Center);
        cats_scroll.set_child(Some(&cats_box));

        let make_tool_btn = |glyph: &str, tip: &str| {
            let b = Button::with_label(glyph);
            b.add_css_class("iv2-wp-tool-btn");
            b.set_can_focus(false);
            b.set_tooltip_text(Some(tip));
            b
        };
        let sync_btn = make_tool_btn("󰑐", "Sync new/changed thumbnails");
        let rebuild_btn = make_tool_btn("󰚰", "Rebuild all thumbnails");
        let yazi_btn = make_tool_btn("󰉋", "Open folder in yazi");
        let swayimg_btn = make_tool_btn("󰋩", "Open image in swayimg");
        let apply_btn = Button::with_label("Apply");
        apply_btn.add_css_class("iv2-theme-filter-btn");
        apply_btn.add_css_class("active");
        apply_btn.set_can_focus(false);
        let count_label = Label::new(Some(""));
        count_label.add_css_class("iv2-meta");

        top_row.append(&cats_scroll);
        top_row.append(&sync_btn);
        top_row.append(&rebuild_btn);
        top_row.append(&yazi_btn);
        top_row.append(&swayimg_btn);
        top_row.append(&apply_btn);
        top_row.append(&count_label);

        let top_slot = SlideItem::new(&top_row);

        // Stack between horizontal strip and Space Quick Look preview
        let view_stack = Stack::new();
        view_stack.set_hexpand(true);
        view_stack.set_vhomogeneous(false);
        view_stack.set_transition_duration(120);

        let scroll = ScrolledWindow::new();
        scroll.set_policy(PolicyType::Automatic, PolicyType::Never);
        scroll.set_hexpand(true);
        let cards_box = CascadeBox::new_horizontal(10, false);
        cards_box.set_halign(Align::Start);
        cards_box.set_valign(Align::Center);
        scroll.set_child(Some(&cards_box));
        view_stack.add_named(&scroll, Some("strip"));

        // Quick Look preview page
        let ql_box = GtkBox::new(Orientation::Vertical, 8);
        ql_box.set_hexpand(true);
        ql_box.set_valign(Align::Center);
        let preview_pixbuf: Rc<RefCell<Option<Pixbuf>>> = Rc::new(RefCell::new(None));
        let preview_area = DrawingArea::new();
        preview_area.set_content_width(820);
        preview_area.set_content_height(300);
        preview_area.set_halign(Align::Center);
        preview_area.set_valign(Align::Center);
        {
            let pb_ref = preview_pixbuf.clone();
            preview_area.set_draw_func(move |_, cr, w, h| {
                let Some(pb) = pb_ref.borrow().clone() else {
                    return;
                };
                let wf = w as f64;
                let hf = h as f64;
                let pw = pb.width() as f64;
                let ph = pb.height() as f64;
                if pw <= 0.0 || ph <= 0.0 {
                    return;
                }
                let scale = (wf / pw).min(hf / ph);
                let dw = pw * scale;
                let dh = ph * scale;
                let ox = (wf - dw) / 2.0;
                let oy = (hf - dh) / 2.0;
                let r = 14.0_f64;
                cr.new_sub_path();
                cr.arc(ox + dw - r, oy + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
                cr.arc(ox + dw - r, oy + dh - r, r, 0.0, std::f64::consts::FRAC_PI_2);
                cr.arc(ox + r, oy + dh - r, r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
                cr.arc(ox + r, oy + r, r, std::f64::consts::PI, 3.0 * std::f64::consts::FRAC_PI_2);
                cr.close_path();
                cr.clip();
                cr.translate(ox, oy);
                cr.scale(scale, scale);
                let _ = cr.set_source_pixbuf(&pb, 0.0, 0.0);
                let _ = cr.paint();
            });
        }
        let preview_foot = GtkBox::new(Orientation::Horizontal, 8);
        preview_foot.set_halign(Align::Center);
        let preview_title = Label::new(Some(""));
        preview_title.add_css_class("iv2-theme-name");
        let preview_hint = Label::new(Some("· ← → flip · Space back · Enter apply"));
        preview_hint.add_css_class("iv2-meta");
        preview_foot.append(&preview_title);
        preview_foot.append(&preview_hint);
        ql_box.append(&preview_area);
        ql_box.append(&preview_foot);
        view_stack.add_named(&ql_box, Some("preview"));
        view_stack.set_visible_child_name("strip");

        container.append(&top_slot);
        container.append(&view_stack);

        let panel = Self {
            container,
            top_slot,
            cards_box,
            view_stack,
            scroll,
            cats_box,
            count_label,
            sync_btn: sync_btn.clone(),
            rebuild_btn: rebuild_btn.clone(),
            preview_area,
            preview_pixbuf,
            preview_title,
            preview_open: Rc::new(Cell::new(false)),
            syncing: Rc::new(Cell::new(false)),
            all_entries: Rc::new(RefCell::new(Vec::new())),
            visible_entries: Rc::new(RefCell::new(Vec::new())),
            thumb_index: Rc::new(RefCell::new(ThumbIndex::default())),
            active_category: Rc::new(RefCell::new(String::new())),
            card_buttons: Rc::new(RefCell::new(Vec::new())),
            selected_idx: Rc::new(Cell::new(0)),
            on_apply_theme,
            on_toast,
            on_close,
            on_preview_toggle: Rc::new(RefCell::new(None)),
        };

        {
            let p = panel.clone();
            sync_btn.connect_clicked(move |_| p.trigger_sync(false));
        }
        {
            let p = panel.clone();
            rebuild_btn.connect_clicked(move |_| p.trigger_sync(true));
        }
        {
            let p = panel.clone();
            yazi_btn.connect_clicked(move |_| p.open_in_yazi());
        }
        {
            let p = panel.clone();
            swayimg_btn.connect_clicked(move |_| p.open_in_swayimg());
        }
        {
            let p = panel.clone();
            apply_btn.connect_clicked(move |_| p.activate_selected());
        }

        let key_ctrl = EventControllerKey::new();
        key_ctrl.set_propagation_phase(PropagationPhase::Capture);
        {
            let p = panel.clone();
            key_ctrl.connect_key_pressed(move |_, keyval, _, _| match keyval {
                Key::Left => {
                    p.move_selection(-1);
                    Propagation::Stop
                }
                Key::Right => {
                    p.move_selection(1);
                    Propagation::Stop
                }
                Key::space => {
                    p.toggle_preview();
                    Propagation::Stop
                }
                Key::Return | Key::KP_Enter => {
                    p.activate_selected();
                    Propagation::Stop
                }
                _ => Propagation::Proceed,
            });
        }
        panel.container.add_controller(key_ctrl);

        panel
    }

    pub fn set_on_preview_toggle(&self, cb: impl Fn(bool) + 'static) {
        *self.on_preview_toggle.borrow_mut() = Some(Rc::new(cb));
    }

    pub fn is_preview_open(&self) -> bool {
        self.preview_open.get()
    }

    pub fn open(&self) {
        self.set_preview_open(false);
        self.reload_from_disk();
    }

    /// Reads the directory listing and existing thumbnail index only — never
    /// generates thumbnails automatically.
    fn reload_from_disk(&self) {
        let root = wallpaper_root();
        let cache = thumb_cache_dir();
        let entries = scan_wallpapers(&root);
        let idx = load_index(&cache);
        *self.all_entries.borrow_mut() = entries;
        *self.thumb_index.borrow_mut() = idx;
        self.rebuild_categories();
        self.rebuild_cards();
    }

    fn rebuild_categories(&self) {
        while let Some(c) = self.cats_box.first_child() {
            self.cats_box.remove(&c);
        }
        let mut cats = BTreeSet::new();
        for e in self.all_entries.borrow().iter() {
            if !e.category.is_empty() {
                cats.insert(e.category.clone());
            }
        }
        let active = self.active_category.borrow().clone();
        if !active.is_empty() && !cats.contains(&active) {
            *self.active_category.borrow_mut() = String::new();
        }
        let cur = self.active_category.borrow().clone();

        let add_chip = |label: &str, key: String, is_active: bool| {
            let b = Button::with_label(label);
            b.add_css_class("iv2-theme-filter-btn");
            if is_active {
                b.add_css_class("active");
            }
            b.set_can_focus(false);
            let p = self.clone();
            b.connect_clicked(move |_| {
                *p.active_category.borrow_mut() = key.clone();
                p.rebuild_categories();
                p.rebuild_cards();
                p.scroll.hadjustment().set_value(0.0);
            });
            self.cats_box.append(&b);
        };
        add_chip("All", String::new(), cur.is_empty());
        for c in cats {
            let active = cur == c;
            let key = c.clone();
            add_chip(&c, key, active);
        }
    }

    fn rebuild_cards(&self) {
        self.cards_box.remove_all();
        self.card_buttons.borrow_mut().clear();

        let cat = self.active_category.borrow().clone();
        let filtered: Vec<WallpaperEntry> = self
            .all_entries
            .borrow()
            .iter()
            .filter(|e| cat.is_empty() || e.category == cat)
            .cloned()
            .collect();
        *self.visible_entries.borrow_mut() = filtered.clone();
        self.selected_idx.set(0);

        if filtered.is_empty() {
            self.count_label.set_label("0/0");
            self.cards_box.set_halign(Align::Center);
            let empty = Label::new(Some("No wallpapers in ~/Pictures/Wallpaper"));
            empty.add_css_class("iv2-sub");
            self.cards_box.append(&empty);
            return;
        }

        self.cards_box.set_halign(if filtered.len() <= 4 {
            Align::Center
        } else {
            Align::Start
        });

        let cache = thumb_cache_dir();
        let idx = self.thumb_index.borrow();
        let mut missing_count = 0_usize;

        for (i, entry) in filtered.iter().enumerate() {
            let btn = Button::new();
            btn.add_css_class("iv2-wp-card");
            if i == 0 {
                btn.add_css_class("selected");
            }
            btn.set_can_focus(false);
            btn.set_size_request(CARD_W, CARD_H);

            let overlay = Overlay::new();
            overlay.set_halign(Align::Fill);
            overlay.set_valign(Align::Fill);
            overlay.set_hexpand(true);
            overlay.set_vexpand(true);

            if let Some(thumb_path) = cached_thumb_path(&cache, &idx, entry) {
                if let Ok(pb) = Pixbuf::from_file(&thumb_path) {
                    let area = DrawingArea::new();
                    area.set_content_width(CARD_W - 12);
                    area.set_content_height(CARD_H - 12);
                    area.set_halign(Align::Center);
                    area.set_valign(Align::Center);
                    area.set_draw_func(move |_, cr, w, h| {
                        let wf = w as f64;
                        let hf = h as f64;
                        let r = 14.0_f64;
                        cr.new_sub_path();
                        cr.arc(wf - r, r, r, -std::f64::consts::FRAC_PI_2, 0.0);
                        cr.arc(wf - r, hf - r, r, 0.0, std::f64::consts::FRAC_PI_2);
                        cr.arc(r, hf - r, r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
                        cr.arc(
                            r,
                            r,
                            r,
                            std::f64::consts::PI,
                            3.0 * std::f64::consts::FRAC_PI_2,
                        );
                        cr.close_path();
                        cr.clip();

                        let pw = pb.width() as f64;
                        let ph = pb.height() as f64;
                        if pw > 0.0 && ph > 0.0 {
                            let scale = (wf / pw).max(hf / ph);
                            let ox = (wf - pw * scale) / 2.0;
                            let oy = (hf - ph * scale) / 2.0;
                            cr.translate(ox, oy);
                            cr.scale(scale, scale);
                            let _ = cr.set_source_pixbuf(&pb, 0.0, 0.0);
                            let _ = cr.paint();
                        }
                    });
                    overlay.set_child(Some(&area));
                }
            } else {
                missing_count += 1;
                let ph = GtkBox::new(Orientation::Vertical, 4);
                ph.set_halign(Align::Center);
                ph.set_valign(Align::Center);
                let ico = Label::new(Some("󰋩"));
                ico.add_css_class("iv2-empty-icon");
                let lbl = Label::new(Some(&entry.name));
                lbl.add_css_class("iv2-meta");
                lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                lbl.set_max_width_chars(16);
                ph.append(&ico);
                ph.append(&lbl);
                overlay.set_child(Some(&ph));
            }

            let caption = Label::new(Some(&entry.name));
            caption.add_css_class("iv2-wp-caption");
            caption.set_halign(Align::Center);
            caption.set_valign(Align::End);
            caption.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            caption.set_max_width_chars(17);
            if cached_thumb_path(&cache, &idx, entry).is_some() {
                overlay.add_overlay(&caption);
            }

            btn.set_child(Some(&overlay));
            btn.set_tooltip_text(Some(&entry.rel_key));

            let p_r = self.clone();
            btn.connect_clicked(move |_| {
                if p_r.selected_idx.get() == i {
                    p_r.activate_selected();
                } else {
                    p_r.set_selected(i);
                }
            });
            self.cards_box.append(&btn);
            self.card_buttons.borrow_mut().push(btn);
        }
        drop(idx);

        self.set_selected(0);
        if missing_count > 0 {
            self.count_label
                .set_label(&format!("1/{} · click Sync", filtered.len()));
        }
    }

    pub fn move_selection(&self, delta: isize) {
        let len = self.visible_entries.borrow().len();
        if len == 0 {
            return;
        }
        let cur = self.selected_idx.get() as isize;
        let next = (cur + delta).rem_euclid(len as isize) as usize;
        self.set_selected(next);
        if self.preview_open.get() {
            self.update_preview_image();
        }
    }

    fn set_selected(&self, idx: usize) {
        let btns = self.card_buttons.borrow();
        let clamped = idx.min(btns.len().saturating_sub(1));
        for (i, b) in btns.iter().enumerate() {
            if i == clamped {
                b.add_css_class("selected");
            } else {
                b.remove_css_class("selected");
            }
        }
        self.selected_idx.set(clamped);
        let total = btns.len();
        let target_btn = btns.get(clamped).cloned();
        drop(btns);
        self.count_label
            .set_label(&format!("{}/{} · Space preview", clamped + 1, total));
        if let Some(btn) = target_btn {
            let scroll = self.scroll.clone();
            let cards = self.cards_box.clone();
            glib::idle_add_local_once(move || {
                let adj = scroll.hadjustment();
                let page = adj.page_size();
                if page <= 0.0 {
                    return;
                }
                if let Some(b) = btn.compute_bounds(&cards) {
                    let left = (b.x() as f64 - 6.0).max(0.0);
                    let right = b.x() as f64 + b.width() as f64 + 6.0;
                    let cur = adj.value();
                    let max_val = (adj.upper() - page).max(0.0);
                    if left < cur {
                        adj.set_value(left.clamp(0.0, max_val));
                    } else if right > cur + page {
                        adj.set_value((right - page).clamp(0.0, max_val));
                    }
                }
            });
        }
    }

    pub fn toggle_preview(&self) {
        if self.visible_entries.borrow().is_empty() {
            return;
        }
        self.set_preview_open(!self.preview_open.get());
    }

    fn set_preview_open(&self, open: bool) {
        let changed = self.preview_open.replace(open) != open;
        if open {
            self.update_preview_image();
            self.view_stack.set_visible_child_name("preview");
        } else {
            self.view_stack.set_visible_child_name("strip");
            *self.preview_pixbuf.borrow_mut() = None;
            self.preview_area.queue_draw();
        }
        if changed {
            if let Some(cb) = self.on_preview_toggle.borrow().as_ref() {
                cb(open);
            }
        }
    }

    fn update_preview_image(&self) {
        if let Some(entry) = self.visible_entries.borrow().get(self.selected_idx.get()) {
            let pb = Pixbuf::from_file_at_scale(&entry.path, 960, 540, true).ok();
            *self.preview_pixbuf.borrow_mut() = pb;
            self.preview_area.queue_draw();
            self.preview_title.set_label(&entry.name);
        }
    }

    pub fn activate_selected(&self) {
        let Some(entry) = self
            .visible_entries
            .borrow()
            .get(self.selected_idx.get())
            .cloned()
        else {
            return;
        };
        let dest = current_wallpaper_path();
        if let Some(parent) = dest.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let tmp = dest.with_extension("tmp");
        if let Err(err) = fs::copy(&entry.path, &tmp).and_then(|_| fs::rename(&tmp, &dest)) {
            (self.on_toast)(&format!("Failed to set wallpaper: {err}"), true);
            return;
        }
        let sway_cmd = format!("output * bg {} fill", dest.to_string_lossy());
        let _ = Command::new("swaymsg")
            .arg(&sway_cmd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();

        // If Wallpaper/Auto theme is active, run matugen (or built-in fallback)
        // in the background and re-apply the live desktop theme!
        if crate::theme_picker::is_wallpaper_theme_active() {
            let scheme = crate::theme_picker::read_wallpaper_scheme();
            let wp = dest.clone();
            let (tx, rx) = async_channel::bounded::<Result<Theme, String>>(1);
            let on_apply = self.on_apply_theme.clone();
            let on_toast = self.on_toast.clone();
            glib::spawn_future_local(async move {
                if let Ok(res) = rx.recv().await {
                    match res {
                        Ok(t) => on_apply(t),
                        Err(err) => on_toast(&err, true),
                    }
                }
            });
            std::thread::spawn(move || {
                let res = crate::system_theme::extract_theme_with_matugen(&wp, scheme)
                    .or_else(|_| theme::extract_theme_from_wallpaper(&wp));
                let _ = tx.send_blocking(res);
            });
        } else {
            (self.on_toast)(&format!("Wallpaper: {}", entry.name), false);
        }
        self.set_preview_open(false);
        (self.on_close)();
    }

    pub fn open_in_yazi(&self) {
        let mut dir = wallpaper_root();
        let cat = self.active_category.borrow().clone();
        if !cat.is_empty() {
            let sub = dir.join(&cat);
            if sub.is_dir() {
                dir = sub;
            }
        }
        let _ = Command::new("footclient")
            .args([
                "-e",
                "sh",
                "-c",
                "cat \"$HOME/.config/foot/colors.osc\" 2>/dev/null; exec yazi \"$1\"",
                "_",
                &dir.to_string_lossy(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        (self.on_close)();
    }

    pub fn open_in_swayimg(&self) {
        let Some(entry) = self
            .visible_entries
            .borrow()
            .get(self.selected_idx.get())
            .cloned()
        else {
            return;
        };
        let _ = Command::new("swayimg")
            .arg(&entry.path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        (self.on_close)();
    }

    fn trigger_sync(&self, full_rebuild: bool) {
        if self.syncing.replace(true) {
            return;
        }
        self.sync_btn.set_sensitive(false);
        self.rebuild_btn.set_sensitive(false);
        self.count_label.set_label(if full_rebuild {
            "Rebuilding thumbs…"
        } else {
            "Syncing thumbs…"
        });

        let root = wallpaper_root();
        let cache = thumb_cache_dir();
        let (tx, rx) = async_channel::bounded::<SyncStats>(1);
        let p = self.clone();
        glib::spawn_future_local(async move {
            if let Ok(stats) = rx.recv().await {
                p.syncing.set(false);
                p.sync_btn.set_sensitive(true);
                p.rebuild_btn.set_sensitive(true);
                p.reload_from_disk();
                let msg = format!(
                    "Thumbs: +{} new, {} kept, -{} pruned",
                    stats.created, stats.skipped, stats.pruned
                );
                (p.on_toast)(&msg, stats.failed > 0 && stats.created == 0);
            }
        });
        std::thread::spawn(move || {
            let stats = sync_thumbnails(&root, &cache, full_rebuild);
            let _ = tx.send_blocking(stats);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_stable_hash_hex_and_ext() {
        let a = stable_hash_hex("nature/forest.png");
        let b = stable_hash_hex("nature/forest.png");
        let c = stable_hash_hex("anime/sky.jpg");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.len(), 16);

        assert!(is_image_ext(Path::new("foo.PNG")));
        assert!(is_image_ext(Path::new("bar.webp")));
        assert!(!is_image_ext(Path::new("notes.txt")));
    }
}
