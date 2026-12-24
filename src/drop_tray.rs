use gtk4::gdk::{ContentProvider, DragAction, Texture};
use gtk4::gdk_pixbuf::Pixbuf;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, ContentFit, DragSource, Label, ListBox, ListBoxRow, Orientation,
    Overflow, Picture, PolicyType, ScrolledWindow, SelectionMode, ToggleButton,
};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

const MAX_THUMBNAIL_BYTES: u64 = 10 * 1024 * 1024;
const THUMBNAIL_SIZE_PX: i32 = 36;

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

    pub fn set_auto_clear(&mut self, enabled: bool) {
        self.auto_clear = enabled;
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

#[derive(Clone)]
pub struct DropTrayPanel {
    pub container: GtkBox,
    state: Rc<RefCell<DropTrayState>>,
    count_label: Label,
    scroll: ScrolledWindow,
    list_box: ListBox,
    empty_label: Label,
    drag_all_btn: Button,
    clear_btn: Button,
    auto_clear_btn: ToggleButton,
    textures: Rc<RefCell<Vec<Texture>>>,
    is_open: Rc<Cell<bool>>,
    rows_dirty: Rc<Cell<bool>>,
    on_change: Rc<dyn Fn(usize)>,
    on_toast: Rc<dyn Fn(&str, bool)>,
}

impl DropTrayPanel {
    pub fn new(
        on_change: Rc<dyn Fn(usize)>,
        on_toast: Rc<dyn Fn(&str, bool)>,
        on_close: Rc<dyn Fn()>,
    ) -> Self {
        let state = Rc::new(RefCell::new(DropTrayState::new()));
        let textures = Rc::new(RefCell::new(Vec::new()));

        let container = GtkBox::new(Orientation::Vertical, 8);
        container.add_css_class("drop-tray-panel");
        container.set_hexpand(true);
        container.set_vexpand(true);

        // Header
        let header = GtkBox::new(Orientation::Horizontal, 6);
        header.add_css_class("drop-tray-header");

        let title = Label::new(Some("Drop Tray"));
        title.add_css_class("drop-tray-title");
        title.set_halign(Align::Start);

        let count_label = Label::new(Some("0"));
        count_label.add_css_class("drop-tray-count");

        let spacer = GtkBox::new(Orientation::Horizontal, 0);
        spacer.set_hexpand(true);

        let auto_clear_btn = ToggleButton::with_label("Auto-clear");
        auto_clear_btn.add_css_class("drop-chip-btn");
        auto_clear_btn.set_active(true);
        auto_clear_btn.set_can_focus(false);
        auto_clear_btn.set_tooltip_text(Some("Remove dragged items after drop"));

        let clear_btn = Button::with_label("Clear");
        clear_btn.add_css_class("drop-chip-btn");
        clear_btn.add_css_class("danger");
        clear_btn.set_can_focus(false);
        clear_btn.set_tooltip_text(Some("Clear all staged files"));

        let close_btn = Button::with_label("󰅖");
        close_btn.add_css_class("drop-close-btn");
        close_btn.set_can_focus(false);
        close_btn.set_tooltip_text(Some("Close Drop Tray"));
        let on_close_cb = on_close.clone();
        close_btn.connect_clicked(move |_| on_close_cb());

        header.append(&title);
        header.append(&count_label);
        header.append(&spacer);
        header.append(&auto_clear_btn);
        header.append(&clear_btn);
        header.append(&close_btn);

        // Prominent Drag All handle
        let drag_all_btn = Button::with_label("󰆏  Drag All Files");
        drag_all_btn.add_css_class("drop-drag-all-btn");
        drag_all_btn.set_hexpand(true);
        drag_all_btn.set_can_focus(false);
        drag_all_btn.set_tooltip_text(Some("Drag all staged files into another app"));

        // Scrollable staged file list
        let scroll = ScrolledWindow::new();
        scroll.set_policy(PolicyType::Never, PolicyType::Automatic);
        scroll.set_propagate_natural_height(true);
        scroll.set_max_content_height(220);
        scroll.set_vexpand(true);
        scroll.set_hexpand(true);
        scroll.set_can_focus(false);
        scroll.add_css_class("drop-scroll");

        let list_box = ListBox::new();
        list_box.set_selection_mode(SelectionMode::None);
        list_box.set_can_focus(false);
        list_box.add_css_class("drop-list");
        scroll.set_child(Some(&list_box));

        let empty_label = Label::new(Some("No files staged.\nPress Shift+R in Yazi to add files."));
        empty_label.add_css_class("drop-empty-label");
        empty_label.set_justify(gtk4::Justification::Center);
        empty_label.set_valign(Align::Center);
        empty_label.set_vexpand(true);
        empty_label.set_visible(true);

        container.append(&header);
        container.append(&drag_all_btn);
        container.append(&empty_label);
        container.append(&scroll);

        let panel = Self {
            container,
            state: state.clone(),
            count_label,
            scroll,
            list_box,
            empty_label,
            drag_all_btn,
            clear_btn,
            auto_clear_btn,
            textures,
            is_open: Rc::new(Cell::new(false)),
            rows_dirty: Rc::new(Cell::new(true)),
            on_change,
            on_toast,
        };

        // Wire Auto-clear toggle
        {
            let st = state.clone();
            panel.auto_clear_btn.connect_toggled(move |btn| {
                st.borrow_mut().set_auto_clear(btn.is_active());
            });
        }

        // Wire Clear button
        {
            let p = panel.clone();
            panel.clear_btn.connect_clicked(move |_| {
                p.clear();
            });
        }

        // Wire Drag All source (snapshot dragged paths so new drops mid-drag aren't cleared)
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
        } else if was_open || self.list_box.first_child().is_some() {
            self.release_ephemeral_ui();
        }
    }

    pub fn clear(&self) {
        self.state.borrow_mut().clear();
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

        for item in items {
            let row_widget = self.build_row(&item);
            self.list_box.append(&row_widget);
        }
        self.rows_dirty.set(false);
    }

    pub fn release_ephemeral_ui(&self) {
        while let Some(child) = self.list_box.first_child() {
            self.list_box.remove(&child);
        }
        self.textures.borrow_mut().clear();
        self.rows_dirty.set(true);
    }

    fn sync_header_and_empty(&self) {
        let count = self.state.borrow().len();
        self.count_label.set_label(&count.to_string());
        let has_items = count > 0;
        self.empty_label.set_visible(!has_items);
        self.scroll.set_visible(has_items);
        self.drag_all_btn.set_sensitive(has_items);
        self.clear_btn.set_sensitive(has_items);
        self.drag_all_btn.set_label(&if count == 1 {
            "󰆏  Drag 1 File".to_string()
        } else if count > 1 {
            format!("󰆏  Drag All ({count} Files)")
        } else {
            "󰆏  Drag All Files".to_string()
        });
    }

    fn build_row(&self, item: &DropItem) -> ListBoxRow {
        let row = ListBoxRow::new();
        row.add_css_class("drop-row");
        row.set_activatable(false);
        row.set_focusable(false);

        let hbox = GtkBox::new(Orientation::Horizontal, 10);
        hbox.set_margin_start(8);
        hbox.set_margin_end(6);
        hbox.set_margin_top(5);
        hbox.set_margin_bottom(5);
        hbox.set_valign(Align::Center);

        // Lazy thumbnail for small images only while the panel is open
        if is_small_image_candidate(item) {
            if let Some(tex) = load_thumbnail_texture(&item.path) {
                let pic = Picture::for_paintable(&tex);
                pic.set_content_fit(ContentFit::Cover);
                pic.set_can_shrink(true);
                pic.set_size_request(THUMBNAIL_SIZE_PX, THUMBNAIL_SIZE_PX);
                let frame = GtkBox::new(Orientation::Vertical, 0);
                frame.add_css_class("drop-thumb-frame");
                frame.set_size_request(THUMBNAIL_SIZE_PX, THUMBNAIL_SIZE_PX);
                frame.set_overflow(Overflow::Hidden);
                frame.append(&pic);
                self.textures.borrow_mut().push(tex);
                hbox.append(&frame);
            } else {
                let icon = Label::new(Some(icon_glyph_for_item(item)));
                icon.add_css_class("drop-file-icon");
                icon.set_size_request(THUMBNAIL_SIZE_PX, THUMBNAIL_SIZE_PX);
                hbox.append(&icon);
            }
        } else {
            let icon = Label::new(Some(icon_glyph_for_item(item)));
            icon.add_css_class("drop-file-icon");
            icon.set_size_request(THUMBNAIL_SIZE_PX, THUMBNAIL_SIZE_PX);
            hbox.append(&icon);
        }

        let text_box = GtkBox::new(Orientation::Vertical, 1);
        text_box.set_hexpand(true);
        text_box.set_valign(Align::Center);

        let name_label = Label::new(Some(&item.name));
        name_label.add_css_class("drop-file-name");
        name_label.set_halign(Align::Start);
        name_label.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
        name_label.set_max_width_chars(30);

        let subtitle = if item.is_dir {
            "Folder".to_string()
        } else {
            format_file_size(item.size_bytes)
        };
        let meta_label = Label::new(Some(&subtitle));
        meta_label.add_css_class("drop-file-meta");
        meta_label.set_halign(Align::Start);

        text_box.append(&name_label);
        text_box.append(&meta_label);
        hbox.append(&text_box);

        let remove_btn = Button::with_label("󰅖");
        remove_btn.add_css_class("drop-remove-btn");
        remove_btn.set_can_focus(false);
        remove_btn.set_tooltip_text(Some("Remove from tray"));
        let p_rm = self.clone();
        let path_rm = item.path.clone();
        remove_btn.connect_clicked(move |_| {
            if p_rm.state.borrow_mut().remove_by_path(&path_rm) {
                p_rm.rebuild_rows();
                (p_rm.on_change)(p_rm.count());
            }
        });
        hbox.append(&remove_btn);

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

        row.set_child(Some(&hbox));
        row.add_controller(drag);
        row
    }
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

        // Delete symlink before removing from tray; canonicalize() now fails.
        std::fs::remove_file(&link).unwrap();
        assert!(state.remove_by_path(&link));
        assert!(state.is_empty());

        // Re-staging the original target must NOT be falsely skipped as duplicate.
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
        // Simulate a new file staged while a drag is in flight.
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
