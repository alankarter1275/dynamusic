use crate::clipboard_backend::{self, ClipItem, ClipKind, ClipPaths, ClipSource};
use fuzzy_matcher::skim::SkimMatcherV2;
use fuzzy_matcher::FuzzyMatcher;
use gtk4::gdk::Texture;
use gtk4::gdk_pixbuf::PixbufLoader;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, CheckButton, ContentFit, Label, ListBox, ListBoxRow,
    Orientation, Paned, PolicyType, ScrolledWindow, SearchEntry, SelectionMode, Stack,
    ToggleButton,
};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

const CONFIRM_TIMEOUT: Duration = Duration::from_secs(4);
const MAX_VISIBLE_ROWS: usize = 250;

#[derive(Clone)]
pub struct ClipboardPanel {
    pub container: GtkBox,
    paths: ClipPaths,
    kind: Rc<Cell<ClipKind>>,
    source: Rc<Cell<ClipSource>>,
    is_open: Rc<Cell<bool>>,
    all_items: Rc<RefCell<Vec<ClipItem>>>,
    visible_items: Rc<RefCell<Vec<ClipItem>>>,
    selected_ids: Rc<RefCell<HashSet<String>>>,
    focused_item: Rc<RefCell<Option<ClipItem>>>,
    preview_gen: Rc<Cell<u64>>,
    list_gen: Rc<Cell<u64>>,
    wipe_token: Rc<Cell<u64>>,
    suppress_toggles: Rc<Cell<bool>>,

    btn_text: ToggleButton,
    btn_image: ToggleButton,
    btn_history: ToggleButton,
    btn_pinned: ToggleButton,
    btn_wipe: Button,
    count_label: Label,
    search_entry: SearchEntry,
    list_box: ListBox,
    preview_stack: Stack,
    preview_text: Label,
    preview_pic: gtk4::Picture,
    preview_empty: Label,
    preview_texture: Rc<RefCell<Option<Texture>>>,

    btn_copy: Button,
    btn_pin: Button,
    btn_edit: Button,
    btn_view: Button,
    btn_ocr: Button,
    btn_save: Button,
    btn_save_combined: Button,
    btn_del: Button,

    on_toast: Rc<dyn Fn(&str, bool)>,
    on_close: Rc<dyn Fn()>,
}

impl ClipboardPanel {
    pub fn new(on_toast: Rc<dyn Fn(&str, bool)>, on_close: Rc<dyn Fn()>) -> Self {
        let paths = ClipPaths::from_home();
        let kind = Rc::new(Cell::new(ClipKind::Text));
        let source = Rc::new(Cell::new(ClipSource::History));
        let is_open = Rc::new(Cell::new(false));
        let all_items = Rc::new(RefCell::new(Vec::new()));
        let visible_items = Rc::new(RefCell::new(Vec::new()));
        let selected_ids = Rc::new(RefCell::new(HashSet::new()));
        let focused_item = Rc::new(RefCell::new(None));
        let preview_gen = Rc::new(Cell::new(0_u64));
        let list_gen = Rc::new(Cell::new(0_u64));
        let wipe_token = Rc::new(Cell::new(0_u64));
        let suppress_toggles = Rc::new(Cell::new(false));
        let preview_texture = Rc::new(RefCell::new(None));

        let container = GtkBox::new(Orientation::Vertical, 6);
        container.add_css_class("clipboard-panel");
        container.set_hexpand(true);
        container.set_vexpand(true);

        // Header bar
        let header = GtkBox::new(Orientation::Horizontal, 6);

        let kind_box = GtkBox::new(Orientation::Horizontal, 2);
        let btn_text = ToggleButton::with_label("󰈔 Text");
        btn_text.add_css_class("clip-chip-btn");
        btn_text.set_active(true);
        btn_text.set_can_focus(false);
        let btn_image = ToggleButton::with_label("󰋩 Images");
        btn_image.add_css_class("clip-chip-btn");
        btn_image.set_can_focus(false);
        kind_box.append(&btn_text);
        kind_box.append(&btn_image);

        let src_box = GtkBox::new(Orientation::Horizontal, 2);
        let btn_history = ToggleButton::with_label("History");
        btn_history.add_css_class("clip-chip-btn");
        btn_history.set_active(true);
        btn_history.set_can_focus(false);
        let btn_pinned = ToggleButton::with_label("󰐃 Pinned");
        btn_pinned.add_css_class("clip-chip-btn");
        btn_pinned.set_can_focus(false);
        src_box.append(&btn_history);
        src_box.append(&btn_pinned);

        let spacer = GtkBox::new(Orientation::Horizontal, 0);
        spacer.set_hexpand(true);

        let count_label = Label::new(Some("0"));
        count_label.add_css_class("drop-tray-count");

        let btn_wipe = Button::with_label("Wipe");
        btn_wipe.add_css_class("drop-chip-btn");
        btn_wipe.add_css_class("danger");
        btn_wipe.set_can_focus(false);
        btn_wipe.set_tooltip_text(Some("Wipe unpinned history (click twice to confirm)"));

        header.append(&kind_box);
        header.append(&src_box);
        header.append(&spacer);
        header.append(&count_label);
        header.append(&btn_wipe);

        // Search entry
        let search_entry = SearchEntry::new();
        search_entry.add_css_class("clip-search");
        search_entry.set_placeholder_text(Some("Search clipboard..."));
        search_entry.set_hexpand(true);

        // Split pane: list left, preview right
        let paned = Paned::new(Orientation::Horizontal);
        paned.set_hexpand(true);
        paned.set_vexpand(true);
        paned.set_position(330);
        paned.set_shrink_start_child(false);
        paned.set_shrink_end_child(false);

        let list_scroll = ScrolledWindow::new();
        list_scroll.set_policy(PolicyType::Never, PolicyType::Automatic);
        list_scroll.set_hexpand(true);
        list_scroll.set_vexpand(true);
        list_scroll.set_can_focus(false);

        let list_box = ListBox::new();
        list_box.add_css_class("clip-list");
        list_box.set_selection_mode(SelectionMode::Single);
        list_scroll.set_child(Some(&list_box));

        let preview_stack = Stack::new();
        preview_stack.add_css_class("clip-preview-box");
        preview_stack.set_hexpand(true);
        preview_stack.set_vexpand(true);

        let preview_empty = Label::new(Some("Select an item to preview"));
        preview_empty.add_css_class("drop-empty-label");
        preview_empty.set_valign(Align::Center);

        let text_scroll = ScrolledWindow::new();
        text_scroll.set_policy(PolicyType::Automatic, PolicyType::Automatic);
        text_scroll.set_can_focus(false);
        let preview_text = Label::new(None);
        preview_text.add_css_class("clip-preview-text");
        preview_text.set_wrap(true);
        preview_text.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        preview_text.set_xalign(0.0);
        preview_text.set_yalign(0.0);
        preview_text.set_selectable(true);
        preview_text.set_margin_start(8);
        preview_text.set_margin_end(8);
        preview_text.set_margin_top(6);
        preview_text.set_margin_bottom(6);
        text_scroll.set_child(Some(&preview_text));

        let pic_box = GtkBox::new(Orientation::Vertical, 0);
        pic_box.set_valign(Align::Fill);
        pic_box.set_halign(Align::Fill);
        pic_box.set_hexpand(true);
        pic_box.set_vexpand(true);
        let preview_pic = gtk4::Picture::new();
        preview_pic.set_content_fit(ContentFit::Contain);
        preview_pic.set_can_shrink(true);
        preview_pic.set_size_request(0, 0);
        preview_pic.set_hexpand(true);
        preview_pic.set_vexpand(true);
        pic_box.append(&preview_pic);

        preview_stack.add_named(&preview_empty, Some("empty"));
        preview_stack.add_named(&text_scroll, Some("text"));
        preview_stack.add_named(&pic_box, Some("image"));
        preview_stack.set_visible_child_name("empty");

        paned.set_start_child(Some(&list_scroll));
        paned.set_end_child(Some(&preview_stack));

        // Action bar
        let action_bar = GtkBox::new(Orientation::Horizontal, 6);
        action_bar.add_css_class("clip-action-bar");

        let btn_copy = Button::with_label("Copy");
        btn_copy.add_css_class("ac-seg-btn");
        btn_copy.add_css_class("active");
        btn_copy.set_can_focus(false);

        let btn_pin = Button::with_label("󰐃 Pin");
        btn_pin.add_css_class("ac-seg-btn");
        btn_pin.set_can_focus(false);

        let btn_edit = Button::with_label("󰏫 Edit");
        btn_edit.add_css_class("ac-seg-btn");
        btn_edit.set_can_focus(false);

        let btn_view = Button::with_label("󰋩 View");
        btn_view.add_css_class("ac-seg-btn");
        btn_view.set_can_focus(false);

        let btn_ocr = Button::with_label("󰗊 OCR");
        btn_ocr.add_css_class("ac-seg-btn");
        btn_ocr.set_can_focus(false);

        let btn_save = Button::with_label("󰆓 Save");
        btn_save.add_css_class("ac-seg-btn");
        btn_save.set_can_focus(false);

        let btn_save_combined = Button::with_label("Merge Notes");
        btn_save_combined.add_css_class("ac-seg-btn");
        btn_save_combined.set_can_focus(false);
        btn_save_combined.set_visible(false);

        let act_spacer = GtkBox::new(Orientation::Horizontal, 0);
        act_spacer.set_hexpand(true);

        let btn_del = Button::with_label("󰆴 Del");
        btn_del.add_css_class("drop-chip-btn");
        btn_del.add_css_class("danger");
        btn_del.set_can_focus(false);

        action_bar.append(&btn_copy);
        action_bar.append(&btn_pin);
        action_bar.append(&btn_edit);
        action_bar.append(&btn_view);
        action_bar.append(&btn_ocr);
        action_bar.append(&btn_save);
        action_bar.append(&btn_save_combined);
        action_bar.append(&act_spacer);
        action_bar.append(&btn_del);

        container.append(&header);
        container.append(&search_entry);
        container.append(&paned);
        container.append(&action_bar);

        let panel = Self {
            container,
            paths,
            kind,
            source,
            is_open,
            all_items,
            visible_items,
            selected_ids,
            focused_item,
            preview_gen,
            list_gen,
            wipe_token,
            suppress_toggles,
            btn_text,
            btn_image,
            btn_history,
            btn_pinned,
            btn_wipe,
            count_label,
            search_entry,
            list_box,
            preview_stack,
            preview_text,
            preview_pic,
            preview_empty,
            preview_texture,
            btn_copy,
            btn_pin,
            btn_edit,
            btn_view,
            btn_ocr,
            btn_save,
            btn_save_combined,
            btn_del,
            on_toast,
            on_close,
        };

        panel.wire_signals();
        panel.sync_chrome();
        panel
    }

    fn wire_signals(&self) {
        // Kind toggles
        {
            let p = self.clone();
            self.btn_text.connect_toggled(move |b| {
                if p.suppress_toggles.get() {
                    return;
                }
                if b.is_active() {
                    p.switch_view(ClipKind::Text, p.source.get());
                } else {
                    p.sync_chrome();
                }
            });
        }
        {
            let p = self.clone();
            self.btn_image.connect_toggled(move |b| {
                if p.suppress_toggles.get() {
                    return;
                }
                if b.is_active() {
                    p.switch_view(ClipKind::Image, p.source.get());
                } else {
                    p.sync_chrome();
                }
            });
        }

        // Source toggles
        {
            let p = self.clone();
            self.btn_history.connect_toggled(move |b| {
                if p.suppress_toggles.get() {
                    return;
                }
                if b.is_active() {
                    p.switch_view(p.kind.get(), ClipSource::History);
                } else {
                    p.sync_chrome();
                }
            });
        }
        {
            let p = self.clone();
            self.btn_pinned.connect_toggled(move |b| {
                if p.suppress_toggles.get() {
                    return;
                }
                if b.is_active() {
                    p.switch_view(p.kind.get(), ClipSource::Pinned);
                } else {
                    p.sync_chrome();
                }
            });
        }

        // Search filter, Enter copy, Escape close/clear, and Up/Down list nav
        {
            let p = self.clone();
            self.search_entry.connect_search_changed(move |_| {
                if p.is_open.get() {
                    p.apply_filter();
                }
            });
        }
        {
            let p = self.clone();
            self.search_entry.connect_activate(move |_| {
                p.action_copy(true);
            });
        }
        {
            let p = self.clone();
            self.search_entry.connect_stop_search(move |e| {
                if !e.text().is_empty() {
                    e.set_text("");
                } else {
                    (p.on_close)();
                }
            });
        }
        {
            let key = gtk4::EventControllerKey::new();
            let list = self.list_box.clone();
            key.connect_key_pressed(move |_, keyval, _, _| {
                let delta = match keyval {
                    gtk4::gdk::Key::Down => 1,
                    gtk4::gdk::Key::Up => -1,
                    _ => return glib::Propagation::Proceed,
                };
                let cur = list.selected_row().map(|r| r.index()).unwrap_or(0);
                let target = (cur + delta).max(0);
                if let Some(row) = list.row_at_index(target) {
                    list.select_row(Some(&row));
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            self.search_entry.add_controller(key);
        }

        // Row selection -> preview
        {
            let p = self.clone();
            self.list_box.connect_row_selected(move |_, row| {
                let idx = row.map(|r| r.index() as usize);
                let item = idx.and_then(|i| p.visible_items.borrow().get(i).cloned());
                *p.focused_item.borrow_mut() = item.clone();
                p.load_preview(item);
            });
        }

        // Double-click row -> copy & close
        {
            let p = self.clone();
            self.list_box.connect_row_activated(move |_, _| {
                p.action_copy(true);
            });
        }

        // Buttons
        {
            let p = self.clone();
            self.btn_copy.connect_clicked(move |_| p.action_copy(true));
        }
        {
            let p = self.clone();
            self.btn_pin.connect_clicked(move |_| p.action_pin());
        }
        {
            let p = self.clone();
            self.btn_del.connect_clicked(move |_| p.action_delete());
        }
        {
            let p = self.clone();
            self.btn_save.connect_clicked(move |_| p.action_save(false));
        }
        {
            let p = self.clone();
            self.btn_save_combined
                .connect_clicked(move |_| p.action_save(true));
        }
        {
            let p = self.clone();
            self.btn_ocr.connect_clicked(move |_| p.action_ocr());
        }
        {
            let p = self.clone();
            self.btn_edit.connect_clicked(move |_| p.action_edit());
        }
        {
            let p = self.clone();
            self.btn_view.connect_clicked(move |_| p.action_view());
        }
        {
            let p = self.clone();
            self.btn_wipe.connect_clicked(move |btn| {
                if p.source.get() != ClipSource::History {
                    return;
                }
                if p.wipe_token.get() != 0 {
                    p.wipe_token.set(0);
                    btn.remove_css_class("armed");
                    btn.set_label("Wipe");
                    let paths = p.paths.clone();
                    let kind = p.kind.get();
                    let p_done = p.clone();
                    spawn_bg(
                        move || clipboard_backend::wipe_history(&paths, kind).map(|_| "History wiped".to_string()),
                        move |res| {
                            match res {
                                Ok(msg) => {
                                    (p_done.on_toast)(&msg, false);
                                    p_done.reload();
                                }
                                Err(err) => (p_done.on_toast)(&err, true),
                            }
                        },
                    );
                } else {
                    let tok = p.wipe_token.get().wrapping_add(1).max(1);
                    p.wipe_token.set(tok);
                    btn.add_css_class("armed");
                    btn.set_label("Confirm?");
                    let tok_ref = p.wipe_token.clone();
                    let b = btn.clone();
                    glib::timeout_add_local_once(CONFIRM_TIMEOUT, move || {
                        if tok_ref.get() == tok {
                            tok_ref.set(0);
                            b.remove_css_class("armed");
                            b.set_label("Wipe");
                        }
                    });
                }
            });
        }
    }

    pub fn set_open(&self, open: bool, kind: Option<ClipKind>) {
        if open {
            let target_kind = kind.unwrap_or(self.kind.get());
            let changed_kind = self.kind.get() != target_kind;
            let was_open = self.is_open.replace(true);
            self.kind.set(target_kind);
            if !was_open || changed_kind {
                self.selected_ids.borrow_mut().clear();
                self.wipe_token.set(0);
                self.btn_wipe.remove_css_class("armed");
                self.btn_wipe.set_label("Wipe");
                self.preview_pic.set_paintable(Option::<&Texture>::None);
                *self.preview_texture.borrow_mut() = None;
                self.preview_empty.set_text("Select an item to preview");
                self.sync_chrome();
                self.reload();
                if target_kind == ClipKind::Text {
                    self.search_entry.grab_focus();
                } else {
                    self.list_box.grab_focus();
                }
            }
        } else {
            self.is_open.set(false);
            self.release_ephemeral_ui();
        }
    }

    pub fn toggle_source(&self) {
        let next = match self.source.get() {
            ClipSource::History => ClipSource::Pinned,
            ClipSource::Pinned => ClipSource::History,
        };
        self.switch_view(self.kind.get(), next);
    }

    pub fn release_ephemeral_ui(&self) {
        self.list_gen.set(self.list_gen.get().wrapping_add(1));
        self.preview_gen.set(self.preview_gen.get().wrapping_add(1));
        self.wipe_token.set(0);
        self.btn_wipe.remove_css_class("armed");
        self.btn_wipe.set_label("Wipe");
        self.all_items.borrow_mut().clear();
        self.visible_items.borrow_mut().clear();
        self.selected_ids.borrow_mut().clear();
        *self.focused_item.borrow_mut() = None;
        while let Some(child) = self.list_box.first_child() {
            self.list_box.remove(&child);
        }
        self.preview_pic.set_paintable(Option::<&Texture>::None);
        *self.preview_texture.borrow_mut() = None;
        self.preview_text.set_text("");
        self.preview_empty.set_text("Select an item to preview");
        self.preview_stack.set_visible_child_name("empty");
        if !self.search_entry.text().is_empty() {
            self.search_entry.set_text("");
        }
        self.count_label.set_label("0");
    }

    fn switch_view(&self, kind: ClipKind, source: ClipSource) {
        self.kind.set(kind);
        self.source.set(source);
        self.selected_ids.borrow_mut().clear();
        self.wipe_token.set(0);
        self.btn_wipe.remove_css_class("armed");
        self.btn_wipe.set_label("Wipe");
        self.preview_pic.set_paintable(Option::<&Texture>::None);
        *self.preview_texture.borrow_mut() = None;
        self.preview_empty.set_text("Select an item to preview");
        self.preview_stack.set_visible_child_name("empty");
        self.sync_chrome();
        self.reload();
    }

    fn sync_chrome(&self) {
        self.suppress_toggles.set(true);
        let kind = self.kind.get();
        let src = self.source.get();
        self.btn_text.set_active(kind == ClipKind::Text);
        self.btn_image.set_active(kind == ClipKind::Image);
        self.btn_history.set_active(src == ClipSource::History);
        self.btn_pinned.set_active(src == ClipSource::Pinned);
        self.suppress_toggles.set(false);

        let is_img = kind == ClipKind::Image;
        let is_hist = src == ClipSource::History;
        self.search_entry.set_visible(!is_img);
        self.btn_wipe.set_visible(is_hist);
        self.btn_pin.set_visible(is_hist);
        self.btn_view.set_visible(is_img);
        self.btn_ocr.set_visible(is_img);
        self.btn_del.set_label(if is_hist { "󰆴 Del" } else { "󰆴 Trash" });
        self.btn_save
            .set_label(if is_img { "󰆓 Save" } else { "󰠮 Note" });

        let multi = !is_img && self.selected_ids.borrow().len() > 1;
        self.btn_save_combined.set_visible(multi);
    }

    fn reload(&self) {
        let gen = self.list_gen.get().wrapping_add(1);
        self.list_gen.set(gen);
        let paths = self.paths.clone();
        let kind = self.kind.get();
        let src = self.source.get();
        let p = self.clone();
        let (tx, rx) = async_channel::bounded::<Vec<ClipItem>>(1);
        std::thread::spawn(move || {
            let _ = tx.send_blocking(clipboard_backend::list_items(&paths, kind, src));
        });
        glib::spawn_future_local(async move {
            if let Ok(items) = rx.recv().await {
                if p.list_gen.get() != gen || !p.is_open.get() {
                    return;
                }
                *p.all_items.borrow_mut() = items;
                p.apply_filter();
            }
        });
    }

    fn apply_filter(&self) {
        let query = if self.kind.get() == ClipKind::Text {
            self.search_entry.text().trim().to_string()
        } else {
            String::new()
        };

        let all = self.all_items.borrow();
        let filtered: Vec<ClipItem> = if query.is_empty() {
            all.iter().take(MAX_VISIBLE_ROWS).cloned().collect()
        } else {
            let matcher = SkimMatcherV2::default();
            let mut scored: Vec<(i64, ClipItem)> = all
                .iter()
                .filter_map(|item| {
                    matcher
                        .fuzzy_match(&item.title, &query)
                        .map(|score| (score, item.clone()))
                })
                .collect();
            scored.sort_by(|a, b| b.0.cmp(&a.0));
            scored
                .into_iter()
                .take(MAX_VISIBLE_ROWS)
                .map(|(_, item)| item)
                .collect()
        };
        drop(all);

        self.count_label.set_label(&filtered.len().to_string());
        *self.visible_items.borrow_mut() = filtered.clone();

        while let Some(child) = self.list_box.first_child() {
            self.list_box.remove(&child);
        }

        for item in &filtered {
            self.list_box.append(&self.build_row(item));
        }

        if let Some(first_row) = self.list_box.row_at_index(0) {
            self.list_box.select_row(Some(&first_row));
        } else {
            *self.focused_item.borrow_mut() = None;
            self.load_preview(None);
        }
        self.sync_chrome();
    }

    fn build_row(&self, item: &ClipItem) -> ListBoxRow {
        let row = ListBoxRow::new();
        row.add_css_class("clip-row");

        let hbox = GtkBox::new(Orientation::Horizontal, 6);
        hbox.set_margin_start(6);
        hbox.set_margin_end(6);
        hbox.set_margin_top(4);
        hbox.set_margin_bottom(4);

        let check = CheckButton::new();
        check.set_can_focus(false);
        check.set_active(self.selected_ids.borrow().contains(&item.id));
        let sel = self.selected_ids.clone();
        let id = item.id.clone();
        let p_chk = self.clone();
        check.connect_toggled(move |c| {
            if c.is_active() {
                sel.borrow_mut().insert(id.clone());
            } else {
                sel.borrow_mut().remove(&id);
            }
            p_chk.sync_chrome();
        });

        let text_col = GtkBox::new(Orientation::Vertical, 1);
        text_col.set_hexpand(true);
        let title = Label::new(Some(&item.title));
        title.add_css_class("clip-row-title");
        title.set_halign(Align::Start);
        title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        title.set_max_width_chars(34);
        text_col.append(&title);

        if !item.meta.is_empty() {
            let meta = Label::new(Some(&item.meta));
            meta.add_css_class("clip-row-meta");
            meta.set_halign(Align::Start);
            text_col.append(&meta);
        }

        hbox.append(&check);
        hbox.append(&text_col);
        row.set_child(Some(&hbox));
        row
    }

    fn load_preview(&self, item: Option<ClipItem>) {
        let gen = self.preview_gen.get().wrapping_add(1);
        self.preview_gen.set(gen);

        let Some(item) = item else {
            self.preview_pic.set_paintable(Option::<&Texture>::None);
            *self.preview_texture.borrow_mut() = None;
            self.preview_text.set_text("");
            self.preview_stack.set_visible_child_name("empty");
            return;
        };

        let paths = self.paths.clone();
        let p = self.clone();
        match item.kind {
            ClipKind::Text => {
                let (tx, rx) = async_channel::bounded::<Result<String, String>>(1);
                std::thread::spawn(move || {
                    let _ = tx.send_blocking(clipboard_backend::decode_text(&paths, &item));
                });
                glib::spawn_future_local(async move {
                    if let Ok(res) = rx.recv().await {
                        if p.preview_gen.get() != gen || !p.is_open.get() {
                            return;
                        }
                        match res {
                            Ok(text) => {
                                p.preview_text.set_text(&text);
                                p.preview_stack.set_visible_child_name("text");
                            }
                            Err(err) => {
                                p.preview_empty.set_text(&err);
                                p.preview_stack.set_visible_child_name("empty");
                            }
                        }
                    }
                });
            }
            ClipKind::Image => {
                let (tx, rx) = async_channel::bounded::<Result<Vec<u8>, String>>(1);
                std::thread::spawn(move || {
                    let _ = tx.send_blocking(clipboard_backend::decode_bytes(&paths, &item));
                });
                glib::spawn_future_local(async move {
                    if let Ok(res) = rx.recv().await {
                        if p.preview_gen.get() != gen || !p.is_open.get() {
                            return;
                        }
                        match res.and_then(|bytes| decode_texture_scaled(&bytes)) {
                            Ok(tex) => {
                                p.preview_pic.set_paintable(Some(&tex));
                                *p.preview_texture.borrow_mut() = Some(tex);
                                p.preview_stack.set_visible_child_name("image");
                            }
                            Err(err) => {
                                p.preview_pic.set_paintable(Option::<&Texture>::None);
                                *p.preview_texture.borrow_mut() = None;
                                p.preview_empty.set_text(&err);
                                p.preview_stack.set_visible_child_name("empty");
                            }
                        }
                    }
                });
            }
        }
    }

    fn target_items(&self) -> Vec<ClipItem> {
        let sel = self.selected_ids.borrow();
        if !sel.is_empty() {
            let list: Vec<ClipItem> = self
                .visible_items
                .borrow()
                .iter()
                .filter(|item| sel.contains(&item.id))
                .cloned()
                .collect();
            if !list.is_empty() {
                return list;
            }
        }
        self.focused_item.borrow().iter().cloned().collect()
    }

    pub fn action_copy(&self, close_after: bool) {
        let items = self.target_items();
        if items.is_empty() {
            return;
        }
        let paths = self.paths.clone();
        let p = self.clone();
        spawn_bg(
            move || clipboard_backend::copy_items(&paths, &items).map(|_| "Copied".to_string()),
            move |res| match res {
                Ok(msg) => {
                    (p.on_toast)(&msg, false);
                    if close_after {
                        (p.on_close)();
                    }
                }
                Err(err) => (p.on_toast)(&err, true),
            },
        );
    }

    fn action_pin(&self) {
        let items = self.target_items();
        if items.is_empty() {
            return;
        }
        let paths = self.paths.clone();
        let p = self.clone();
        spawn_bg(
            move || {
                let (saved, dupes) = clipboard_backend::pin_items(&paths, &items)?;
                Ok(if saved > 0 {
                    format!("Pinned {saved} item(s)")
                } else if dupes > 0 {
                    "Already pinned".to_string()
                } else {
                    "Nothing pinned".to_string()
                })
            },
            move |res| match res {
                Ok(msg) => {
                    p.selected_ids.borrow_mut().clear();
                    p.apply_filter();
                    (p.on_toast)(&msg, false);
                }
                Err(err) => (p.on_toast)(&err, true),
            },
        );
    }

    fn action_delete(&self) {
        let items = self.target_items();
        if items.is_empty() {
            return;
        }
        let is_pinned = self.source.get() == ClipSource::Pinned;
        let paths = self.paths.clone();
        let p = self.clone();
        spawn_bg(
            move || {
                let n = clipboard_backend::delete_items(&paths, &items)?;
                Ok(if is_pinned {
                    format!("Moved {n} item(s) to Trash")
                } else {
                    format!("Deleted {n} item(s)")
                })
            },
            move |res| match res {
                Ok(msg) => {
                    p.selected_ids.borrow_mut().clear();
                    (p.on_toast)(&msg, false);
                    p.reload();
                }
                Err(err) => (p.on_toast)(&err, true),
            },
        );
    }

    pub fn action_save_current(&self) {
        self.action_save(false);
    }

    fn action_save(&self, combined: bool) {
        let items = self.target_items();
        if items.is_empty() {
            return;
        }
        let paths = self.paths.clone();
        let p = self.clone();
        let kind = self.kind.get();
        spawn_bg(
            move || match kind {
                ClipKind::Text => clipboard_backend::save_notes(&paths, &items, combined),
                ClipKind::Image => clipboard_backend::save_image_to_screenshots(&paths, &items[0]),
            },
            move |res| match res {
                Ok(msg) => (p.on_toast)(&msg, false),
                Err(err) => (p.on_toast)(&err, true),
            },
        );
    }

    fn action_ocr(&self) {
        let Some(item) = self.focused_item.borrow().clone() else {
            return;
        };
        if item.kind != ClipKind::Image {
            return;
        }
        (self.on_toast)("Running OCR...", false);
        let paths = self.paths.clone();
        let p = self.clone();
        spawn_bg(
            move || clipboard_backend::run_ocr_tesseract(&paths, &item),
            move |res| match res {
                Ok(msg) => (p.on_toast)(&msg, false),
                Err(err) => (p.on_toast)(&err, true),
            },
        );
    }

    fn action_edit(&self) {
        let Some(item) = self.focused_item.borrow().clone() else {
            return;
        };
        let paths = self.paths.clone();
        let p = self.clone();
        (self.on_close)();
        spawn_bg(
            move || match item.kind {
                ClipKind::Text => clipboard_backend::edit_text_in_l3afpad(&paths, &item),
                ClipKind::Image => clipboard_backend::edit_image_in_waytator(&paths, &item),
            },
            move |res| match res {
                Ok(msg) => (p.on_toast)(&msg, false),
                Err(err) => (p.on_toast)(&err, true),
            },
        );
    }

    fn action_view(&self) {
        let Some(item) = self.focused_item.borrow().clone() else {
            return;
        };
        if item.kind != ClipKind::Image {
            return;
        }
        let paths = self.paths.clone();
        (self.on_close)();
        std::thread::spawn(move || {
            let _ = clipboard_backend::view_image_in_swayimg(&paths, &item);
        });
    }
}

fn decode_texture_scaled(bytes: &[u8]) -> Result<Texture, String> {
    let max_dim = 480_i32;
    let loader = PixbufLoader::new();
    loader.connect_size_prepared(move |l, w, h| {
        if w > max_dim || h > max_dim {
            let scale = (max_dim as f64 / w.max(h) as f64).min(1.0);
            let nw = (w as f64 * scale).round().max(1.0) as i32;
            let nh = (h as f64 * scale).round().max(1.0) as i32;
            l.set_size(nw, nh);
        }
    });
    loader
        .write(bytes)
        .map_err(|e| format!("Invalid image data: {e}"))?;
    loader
        .close()
        .map_err(|e| format!("Failed to decode image: {e}"))?;
    let pixbuf = loader
        .pixbuf()
        .ok_or_else(|| "Empty image buffer".to_string())?;
    Ok(Texture::for_pixbuf(&pixbuf))
}

fn spawn_bg(
    work: impl FnOnce() -> Result<String, String> + Send + 'static,
    done: impl FnOnce(Result<String, String>) + 'static,
) {
    let (tx, rx) = async_channel::bounded::<Result<String, String>>(1);
    std::thread::spawn(move || {
        let _ = tx.send_blocking(work());
    });
    glib::spawn_future_local(async move {
        if let Ok(res) = rx.recv().await {
            done(res);
        }
    });
}
