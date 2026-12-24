use crate::clipboard_backend::{self, ClipItem, ClipKind, ClipPaths, ClipSource};
use fuzzy_matcher::skim::SkimMatcherV2;
use fuzzy_matcher::FuzzyMatcher;
use gtk4::gdk::{Key, ModifierType, Texture};
use gtk4::gdk_pixbuf::PixbufLoader;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, ContentFit, Label, ListBox, ListBoxRow, Orientation, Paned,
    PolicyType, ScrolledWindow, SearchEntry, SelectionMode, Stack, TextView, ToggleButton,
    WrapMode,
};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

const MAX_VISIBLE_ROWS: usize = 250;

#[derive(Clone)]
pub struct ClipboardPanel {
    pub container: GtkBox,
    paths: ClipPaths,
    kind: Rc<Cell<ClipKind>>,
    source: Rc<Cell<ClipSource>>,
    is_open: Rc<Cell<bool>>,
    is_editing: Rc<Cell<bool>>,
    wipe_armed: Rc<Cell<bool>>,
    help_visible: Rc<Cell<bool>>,
    all_items: Rc<RefCell<Vec<ClipItem>>>,
    visible_items: Rc<RefCell<Vec<ClipItem>>>,
    selected_ids: Rc<RefCell<HashSet<String>>>,
    focused_item: Rc<RefCell<Option<ClipItem>>>,
    editing_item: Rc<RefCell<Option<ClipItem>>>,
    preview_gen: Rc<Cell<u64>>,
    list_gen: Rc<Cell<u64>>,
    scroll_gen: Rc<Cell<u64>>,
    suppress_toggles: Rc<Cell<bool>>,

    main_stack: Stack,
    btn_text: ToggleButton,
    btn_image: ToggleButton,
    btn_history: ToggleButton,
    btn_pinned: ToggleButton,
    count_label: Label,
    search_entry: SearchEntry,
    list_scroll: ScrolledWindow,
    list_box: ListBox,
    preview_stack: Stack,
    preview_text: Label,
    preview_empty: Label,
    editor_view: TextView,
    editor_header_label: Label,
    preview_pic: gtk4::Picture,
    preview_texture: Rc<RefCell<Option<Texture>>>,
    status_bar: Label,
    confirm_bar: GtkBox,
    confirm_label: Label,

    on_toast: Rc<dyn Fn(&str, bool)>,
    on_close: Rc<dyn Fn()>,
}

impl ClipboardPanel {
    pub fn new(on_toast: Rc<dyn Fn(&str, bool)>, on_close: Rc<dyn Fn()>) -> Self {
        let paths = ClipPaths::from_home();
        let kind = Rc::new(Cell::new(ClipKind::Text));
        let source = Rc::new(Cell::new(ClipSource::History));
        let is_open = Rc::new(Cell::new(false));
        let is_editing = Rc::new(Cell::new(false));
        let wipe_armed = Rc::new(Cell::new(false));
        let help_visible = Rc::new(Cell::new(false));
        let all_items = Rc::new(RefCell::new(Vec::new()));
        let visible_items = Rc::new(RefCell::new(Vec::new()));
        let selected_ids = Rc::new(RefCell::new(HashSet::new()));
        let focused_item = Rc::new(RefCell::new(None));
        let editing_item = Rc::new(RefCell::new(None));
        let preview_gen = Rc::new(Cell::new(0_u64));
        let list_gen = Rc::new(Cell::new(0_u64));
        let scroll_gen = Rc::new(Cell::new(0_u64));
        let suppress_toggles = Rc::new(Cell::new(false));
        let preview_texture = Rc::new(RefCell::new(None));

        let container = GtkBox::new(Orientation::Vertical, 6);
        container.add_css_class("clipboard-panel");
        container.set_hexpand(true);
        container.set_vexpand(true);

        let browse_box = GtkBox::new(Orientation::Vertical, 6);
        browse_box.set_hexpand(true);
        browse_box.set_vexpand(true);

        // Minimal 1-line header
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
        count_label.add_css_class("clip-count-label");

        header.append(&kind_box);
        header.append(&src_box);
        header.append(&spacer);
        header.append(&count_label);

        // Search input (Text mode)
        let search_entry = SearchEntry::new();
        search_entry.add_css_class("clip-search");
        search_entry.set_placeholder_text(Some("Search clipboard…"));
        search_entry.set_hexpand(true);

        // Split pane: list left, preview/editor right
        let paned = Paned::new(Orientation::Horizontal);
        paned.set_hexpand(true);
        paned.set_vexpand(true);
        paned.set_position(220);
        paned.set_shrink_start_child(false);
        paned.set_shrink_end_child(false);

        let list_scroll = ScrolledWindow::new();
        list_scroll.set_policy(PolicyType::Never, PolicyType::Automatic);
        list_scroll.set_kinetic_scrolling(false);
        list_scroll.set_overlay_scrolling(false);
        list_scroll.set_hexpand(true);
        list_scroll.set_vexpand(true);
        list_scroll.set_can_focus(false);

        let list_box = ListBox::new();
        list_box.add_css_class("clip-list");
        list_box.set_selection_mode(SelectionMode::Single);
        list_box.set_can_focus(false);
        list_box.set_valign(Align::Start);
        list_scroll.set_child(Some(&list_box));

        let preview_stack = Stack::new();
        preview_stack.add_css_class("clip-preview-box");
        preview_stack.set_hexpand(true);
        preview_stack.set_vexpand(true);

        let preview_empty = Label::new(Some("Select an item"));
        preview_empty.add_css_class("drop-empty-label");
        preview_empty.set_valign(Align::Center);

        let text_scroll = ScrolledWindow::new();
        text_scroll.set_policy(PolicyType::Automatic, PolicyType::Automatic);
        let preview_text = Label::new(None);
        preview_text.add_css_class("clip-preview-text");
        preview_text.set_wrap(true);
        preview_text.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        preview_text.set_xalign(0.0);
        preview_text.set_yalign(0.0);
        preview_text.set_selectable(true);
        preview_text.set_margin_start(10);
        preview_text.set_margin_end(10);
        preview_text.set_margin_top(8);
        preview_text.set_margin_bottom(8);
        text_scroll.set_child(Some(&preview_text));

        // Built-in lightweight text editor (GTK4 TextView, zero extra RAM)
        let editor_box = GtkBox::new(Orientation::Vertical, 4);
        let editor_header = GtkBox::new(Orientation::Horizontal, 6);
        editor_header.add_css_class("clip-editor-header");
        let editor_header_label = Label::new(Some("Editing  ·  Ctrl+S save  ·  Esc cancel"));
        editor_header_label.add_css_class("clip-editor-hint");
        editor_header_label.set_halign(Align::Start);
        editor_header_label.set_hexpand(true);
        let btn_cancel_edit = Button::with_label("Cancel");
        btn_cancel_edit.add_css_class("clip-mini-btn");
        btn_cancel_edit.set_can_focus(false);
        let btn_save_edit = Button::with_label("Save");
        btn_save_edit.add_css_class("clip-mini-btn");
        btn_save_edit.add_css_class("accent");
        btn_save_edit.set_can_focus(false);
        editor_header.append(&editor_header_label);
        editor_header.append(&btn_cancel_edit);
        editor_header.append(&btn_save_edit);

        let editor_scroll = ScrolledWindow::new();
        editor_scroll.set_policy(PolicyType::Automatic, PolicyType::Automatic);
        editor_scroll.set_hexpand(true);
        editor_scroll.set_vexpand(true);
        editor_scroll.set_can_focus(true);
        let editor_view = TextView::new();
        editor_view.add_css_class("clip-editor-view");
        editor_view.set_editable(true);
        editor_view.set_cursor_visible(true);
        editor_view.set_focusable(true);
        editor_view.set_can_focus(true);
        editor_view.set_wrap_mode(WrapMode::WordChar);
        editor_view.set_left_margin(14);
        editor_view.set_right_margin(14);
        editor_view.set_top_margin(10);
        editor_view.set_bottom_margin(10);
        editor_view.set_monospace(true);
        editor_scroll.set_child(Some(&editor_view));

        editor_box.append(&editor_header);
        editor_box.append(&editor_scroll);

        // Native image preview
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

        // Inline wipe-confirm strip (hidden unless Alt+Shift+D / D is pressed)
        let confirm_bar = GtkBox::new(Orientation::Horizontal, 8);
        confirm_bar.add_css_class("clip-confirm-bar");
        confirm_bar.set_visible(false);
        let confirm_label = Label::new(Some("Wipe unpinned history?  [y] Yes   [n / Esc] Cancel"));
        confirm_label.add_css_class("clip-confirm-text");
        confirm_label.set_halign(Align::Start);
        confirm_label.set_hexpand(true);
        let btn_confirm_yes = Button::with_label("Wipe");
        btn_confirm_yes.add_css_class("clip-mini-btn");
        btn_confirm_yes.add_css_class("danger");
        btn_confirm_yes.set_can_focus(false);
        let btn_confirm_no = Button::with_label("Cancel");
        btn_confirm_no.add_css_class("clip-mini-btn");
        btn_confirm_no.set_can_focus(false);
        confirm_bar.append(&confirm_label);
        confirm_bar.append(&btn_confirm_no);
        confirm_bar.append(&btn_confirm_yes);

        // Hidden by default — only appears when `?` is pressed.
        let status_bar = Label::new(Some(""));
        status_bar.add_css_class("clip-status-bar");
        status_bar.set_halign(Align::Start);
        status_bar.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        status_bar.set_visible(false);

        browse_box.append(&header);
        browse_box.append(&search_entry);
        browse_box.append(&paned);
        browse_box.append(&confirm_bar);
        browse_box.append(&status_bar);

        // Top-level stack flips straight to full-focus editor (hides header, search, and list)
        let main_stack = Stack::new();
        main_stack.set_hexpand(true);
        main_stack.set_vexpand(true);
        main_stack.add_named(&browse_box, Some("browse"));
        main_stack.add_named(&editor_box, Some("editor"));
        main_stack.set_visible_child_name("browse");

        container.append(&main_stack);

        let panel = Self {
            container,
            paths,
            kind,
            source,
            is_open,
            is_editing,
            wipe_armed,
            help_visible,
            all_items,
            visible_items,
            selected_ids,
            focused_item,
            editing_item,
            preview_gen,
            list_gen,
            scroll_gen,
            suppress_toggles,
            main_stack,
            btn_text,
            btn_image,
            btn_history,
            btn_pinned,
            count_label,
            search_entry,
            list_scroll,
            list_box,
            preview_stack,
            preview_text,
            preview_empty,
            editor_view,
            editor_header_label,
            preview_pic,
            preview_texture,
            status_bar,
            confirm_bar,
            confirm_label,
            on_toast,
            on_close,
        };

        panel.wire_signals(btn_cancel_edit, btn_save_edit, btn_confirm_yes, btn_confirm_no);
        panel.sync_chrome();
        panel
    }

    fn wire_signals(
        &self,
        btn_cancel_edit: Button,
        btn_save_edit: Button,
        btn_confirm_yes: Button,
        btn_confirm_no: Button,
    ) {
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

        // Search filter & stop-search (Esc)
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
            self.search_entry.connect_stop_search(move |e| {
                if p.is_editing.get() {
                    p.cancel_edit();
                } else if p.wipe_armed.get() {
                    p.set_wipe_armed(false);
                } else if !e.text().is_empty() {
                    e.set_text("");
                } else {
                    (p.on_close)();
                }
            });
        }

        // Built-in editor buttons
        {
            let p = self.clone();
            btn_cancel_edit.connect_clicked(move |_| p.cancel_edit());
        }
        {
            let p = self.clone();
            btn_save_edit.connect_clicked(move |_| p.commit_edit());
        }

        // Confirm wipe buttons
        {
            let p = self.clone();
            btn_confirm_yes.connect_clicked(move |_| p.execute_wipe());
        }
        {
            let p = self.clone();
            btn_confirm_no.connect_clicked(move |_| p.set_wipe_armed(false));
        }

        // Row selection -> preview
        {
            let p = self.clone();
            self.list_box.connect_row_selected(move |_, row| {
                if p.is_editing.get() {
                    return;
                }
                let idx = row.map(|r| r.index() as usize);
                let item = idx.and_then(|i| p.visible_items.borrow().get(i).cloned());
                *p.focused_item.borrow_mut() = item.clone();
                p.sync_status_bar();
                p.load_preview(item);
            });
        }

        // Double-click -> copy & close
        {
            let p = self.clone();
            self.list_box.connect_row_activated(move |_, _| {
                if !p.is_editing.get() {
                    p.action_copy(true);
                }
            });
        }
    }

    /// Central keyboard dispatcher for the Clipboard room.
    /// Returns `true` if the key event was handled.
    pub fn handle_key(&self, keyval: Key, mask: ModifierType, entry_focused: bool) -> bool {
        let alt = mask.contains(ModifierType::ALT_MASK);
        let ctrl = mask.contains(ModifierType::CONTROL_MASK);
        let shift = mask.contains(ModifierType::SHIFT_MASK);

        // 1. Inside built-in text editor: behave like a real editor.
        if self.is_editing.get() {
            if keyval == Key::Escape {
                self.cancel_edit();
                return true;
            }
            if (ctrl && matches!(keyval, Key::s | Key::S))
                || (ctrl && matches!(keyval, Key::Return | Key::KP_Enter))
            {
                self.commit_edit();
                return true;
            }
            return false;
        }

        // 2. Inline wipe confirmation dialog
        if self.wipe_armed.get() {
            match keyval {
                Key::y | Key::Y | Key::Return | Key::KP_Enter => {
                    self.execute_wipe();
                    return true;
                }
                Key::n | Key::N | Key::Escape => {
                    self.set_wipe_armed(false);
                    return true;
                }
                _ => return true,
            }
        }

        // 3. Global Clipboard shortcuts (both Text & Images)
        if keyval == Key::Tab {
            self.toggle_source();
            return true;
        }
        if alt && keyval == Key::Down {
            self.toggle_current_multi_select();
            self.move_selection(1);
            return true;
        }
        if alt && keyval == Key::Up {
            self.toggle_current_multi_select();
            self.move_selection(-1);
            return true;
        }
        if keyval == Key::Down {
            self.move_selection(1);
            return true;
        }
        if keyval == Key::Up {
            self.move_selection(-1);
            return true;
        }
        if matches!(keyval, Key::Return | Key::KP_Enter) {
            self.action_copy(!alt);
            return true;
        }
        if alt && matches!(keyval, Key::a | Key::A) {
            self.select_all();
            return true;
        }
        if alt && matches!(keyval, Key::x | Key::X) {
            self.deselect_all();
            return true;
        }
        if alt && matches!(keyval, Key::p | Key::P) {
            self.action_pin();
            return true;
        }
        if alt && matches!(keyval, Key::e | Key::E) {
            self.action_edit();
            return true;
        }
        if (alt || ctrl) && matches!(keyval, Key::s | Key::S) {
            self.action_save(false);
            return true;
        }
        if alt && shift && matches!(keyval, Key::d | Key::D) {
            self.prompt_wipe();
            return true;
        }
        if alt && matches!(keyval, Key::d | Key::D) {
            self.action_delete();
            return true;
        }
        if (alt && keyval == Key::question) || (!entry_focused && keyval == Key::question) {
            self.help_visible.set(!self.help_visible.get());
            self.sync_status_bar();
            return true;
        }

        // 4. Single-key vim-style shortcuts when NOT typing in search (especially Image mode)
        if !entry_focused && !ctrl && !alt {
            match keyval {
                Key::j => {
                    self.move_selection(1);
                    return true;
                }
                Key::k => {
                    self.move_selection(-1);
                    return true;
                }
                Key::space => {
                    self.toggle_current_multi_select();
                    self.move_selection(1);
                    return true;
                }
                Key::e => {
                    self.action_edit();
                    return true;
                }
                Key::p => {
                    self.action_pin();
                    return true;
                }
                Key::s => {
                    self.action_save(false);
                    return true;
                }
                Key::d => {
                    self.action_delete();
                    return true;
                }
                Key::D => {
                    self.prompt_wipe();
                    return true;
                }
                Key::t => {
                    self.action_ocr();
                    return true;
                }
                Key::o => {
                    self.action_view();
                    return true;
                }
                Key::q => {
                    (self.on_close)();
                    return true;
                }
                _ => {}
            }
        }

        if keyval == Key::Escape {
            if !self.search_entry.text().is_empty() && self.kind.get() == ClipKind::Text {
                self.search_entry.set_text("");
            } else {
                (self.on_close)();
            }
            return true;
        }

        false
    }

    pub fn set_open(&self, open: bool, kind: Option<ClipKind>) {
        if open {
            let target_kind = kind.unwrap_or(self.kind.get());
            let changed_kind = self.kind.get() != target_kind;
            let was_open = self.is_open.replace(true);
            self.kind.set(target_kind);
            if !was_open || changed_kind {
                self.is_editing.set(false);
                *self.editing_item.borrow_mut() = None;
                self.set_wipe_armed(false);
                self.selected_ids.borrow_mut().clear();
                self.preview_pic.set_paintable(Option::<&Texture>::None);
                *self.preview_texture.borrow_mut() = None;
                self.preview_empty.set_text("Select an item");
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
        self.is_editing.set(false);
        *self.editing_item.borrow_mut() = None;
        self.set_wipe_armed(false);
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
        self.editor_view.buffer().set_text("");
        self.preview_empty.set_text("Select an item");
        self.preview_stack.set_visible_child_name("empty");
        self.main_stack.set_visible_child_name("browse");
        if !self.search_entry.text().is_empty() {
            self.search_entry.set_text("");
        }
        self.count_label.set_label("0");
    }

    fn switch_view(&self, kind: ClipKind, source: ClipSource) {
        self.kind.set(kind);
        self.source.set(source);
        self.is_editing.set(false);
        *self.editing_item.borrow_mut() = None;
        self.set_wipe_armed(false);
        self.selected_ids.borrow_mut().clear();
        self.preview_pic.set_paintable(Option::<&Texture>::None);
        *self.preview_texture.borrow_mut() = None;
        self.preview_empty.set_text("Select an item");
        self.preview_stack.set_visible_child_name("empty");
        self.sync_chrome();
        self.reload();
        if kind == ClipKind::Text {
            self.search_entry.grab_focus();
        } else {
            self.list_box.grab_focus();
        }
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

        self.search_entry.set_visible(kind == ClipKind::Text);
        self.sync_status_bar();
    }

    fn sync_status_bar(&self) {
        let sel_count = self.selected_ids.borrow().len();
        let total = self.visible_items.borrow().len();
        let pos = self
            .list_box
            .selected_row()
            .map(|r| (r.index() + 1).max(1) as usize)
            .unwrap_or(0);
        if total == 0 {
            self.count_label.set_label("0");
        } else if sel_count > 0 {
            self.count_label
                .set_label(&format!("{pos}/{total} ({sel_count})"));
        } else {
            self.count_label.set_label(&format!("{pos}/{total}"));
        }

        let is_img = self.kind.get() == ClipKind::Image;
        let is_hist = self.source.get() == ClipSource::History;

        let text = if self.help_visible.get() {
            if is_img {
                if is_hist {
                    "↵ copy · Alt+↵ silent · j/k move · Space mark · e edit · t ocr · o view · p pin · s save · d del · D wipe · Tab pinned · ? hide"
                } else {
                    "↵ copy · Alt+↵ silent · j/k move · Space mark · e edit · t ocr · o view · s save · d trash · Tab history · ? hide"
                }
            } else if is_hist {
                "↵ copy · Alt+↵ silent · Alt+E edit · Alt+P pin · Alt+S note · Alt+D del · Alt+Shift+D wipe · Alt+↑/↓ mark · Tab pinned · ? hide"
            } else {
                "↵ copy · Alt+↵ silent · Alt+E edit · Alt+S note · Alt+D trash · Alt+↑/↓ mark · Tab history · ? hide"
            }
        } else if is_img {
            "↵ copy  ·  j/k move  ·  e edit  ·  t ocr  ·  o view  ·  p pin  ·  ? keys"
        } else {
            "↵ copy  ·  Tab pinned  ·  Alt+E edit  ·  Alt+P pin  ·  Alt+D del  ·  ? keys"
        };
        self.status_bar.set_visible(self.help_visible.get());
        self.status_bar.set_label(text);
    }

    fn set_wipe_armed(&self, armed: bool) {
        self.wipe_armed.set(armed);
        self.confirm_bar.set_visible(armed);
        if armed {
            let what = match self.kind.get() {
                ClipKind::Text => "text",
                ClipKind::Image => "image",
            };
            self.confirm_label.set_label(&format!(
                "Wipe all unpinned {what} history?   [y] Wipe   [n / Esc] Cancel"
            ));
        }
    }

    fn prompt_wipe(&self) {
        if self.source.get() != ClipSource::History {
            (self.on_toast)("Switch to History to wipe", false);
            return;
        }
        self.set_wipe_armed(true);
    }

    fn execute_wipe(&self) {
        self.set_wipe_armed(false);
        let paths = self.paths.clone();
        let kind = self.kind.get();
        let p_done = self.clone();
        spawn_bg(
            move || clipboard_backend::wipe_history(&paths, kind).map(|_| "History wiped".to_string()),
            move |res| match res {
                Ok(msg) => {
                    (p_done.on_toast)(&msg, false);
                    p_done.reload();
                }
                Err(err) => (p_done.on_toast)(&err, true),
            },
        );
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

        *self.visible_items.borrow_mut() = filtered.clone();

        while let Some(child) = self.list_box.first_child() {
            self.list_box.remove(&child);
        }

        for item in &filtered {
            self.list_box.append(&self.build_row(item));
        }

        if let Some(first_row) = self.list_box.row_at_index(0) {
            self.list_box.select_row(Some(&first_row));
            self.scroll_to_row(0);
        } else {
            *self.focused_item.borrow_mut() = None;
            self.load_preview(None);
        }
        self.sync_status_bar();
    }

    fn build_row(&self, item: &ClipItem) -> ListBoxRow {
        let row = ListBoxRow::new();
        row.add_css_class("clip-row");
        row.set_focusable(false);
        row.set_can_focus(false);
        let fixed_h = if item.meta.is_empty() { 30 } else { 42 };
        row.set_size_request(-1, fixed_h);
        if self.selected_ids.borrow().contains(&item.id) {
            row.add_css_class("clip-marked");
        }

        let text_col = GtkBox::new(Orientation::Vertical, 1);
        text_col.set_margin_start(10);
        text_col.set_margin_end(8);
        text_col.set_valign(Align::Center);
        text_col.set_hexpand(true);

        let title = Label::new(Some(&item.title));
        title.add_css_class("clip-row-title");
        title.set_halign(Align::Start);
        title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        title.set_max_width_chars(24);
        text_col.append(&title);

        if !item.meta.is_empty() {
            let meta = Label::new(Some(&item.meta));
            meta.add_css_class("clip-row-meta");
            meta.set_halign(Align::Start);
            text_col.append(&meta);
        }

        row.set_child(Some(&text_col));
        row
    }

    fn move_selection(&self, delta: i32) {
        let count = self.visible_items.borrow().len() as i32;
        if count == 0 {
            return;
        }
        let cur = self.list_box.selected_row().map(|r| r.index()).unwrap_or(0);
        let next = (cur + delta).clamp(0, count - 1);
        if next == cur {
            return;
        }
        if let Some(row) = self.list_box.row_at_index(next) {
            self.list_box.select_row(Some(&row));
            self.sync_status_bar();
            self.scroll_to_row(next);
        }
    }

    fn scroll_to_row(&self, idx: i32) {
        let tok = self.scroll_gen.get().wrapping_add(1);
        self.scroll_gen.set(tok);
        let gen_ref = self.scroll_gen.clone();
        let list = self.list_box.clone();
        let scroll = self.list_scroll.clone();
        glib::idle_add_local_once(move || {
            if gen_ref.get() != tok {
                return;
            }
            let Some(row) = list.row_at_index(idx) else {
                return;
            };
            let vadj = scroll.vadjustment();
            let page = vadj.page_size();
            if page <= 1.0 {
                return;
            }
            let Some(bounds) = row.compute_bounds(&list) else {
                return;
            };
            let row_top = bounds.y() as f64;
            let row_h = (bounds.height() as f64).max(1.0);
            let row_bot = row_top + row_h;
            let margin = (row_h * 3.0).min((page - row_h).max(0.0) / 2.0);
            let view_top = vadj.value();
            let view_bot = view_top + page;
            let max_val = (vadj.upper() - page).max(0.0);

            if row_top - margin < view_top {
                vadj.set_value((row_top - margin).clamp(0.0, max_val).round());
            } else if row_bot + margin > view_bot {
                vadj.set_value((row_bot + margin - page).clamp(0.0, max_val).round());
            }
        });
    }

    fn toggle_current_multi_select(&self) {
        let Some(row) = self.list_box.selected_row() else {
            return;
        };
        let idx = row.index() as usize;
        let Some(item) = self.visible_items.borrow().get(idx).cloned() else {
            return;
        };
        let mut sel = self.selected_ids.borrow_mut();
        if sel.contains(&item.id) {
            sel.remove(&item.id);
            row.remove_css_class("clip-marked");
        } else {
            sel.insert(item.id);
            row.add_css_class("clip-marked");
        }
        drop(sel);
        self.sync_status_bar();
    }

    fn select_all(&self) {
        let mut sel = self.selected_ids.borrow_mut();
        let items = self.visible_items.borrow();
        for (i, item) in items.iter().enumerate() {
            sel.insert(item.id.clone());
            if let Some(row) = self.list_box.row_at_index(i as i32) {
                row.add_css_class("clip-marked");
            }
        }
        drop(sel);
        self.sync_status_bar();
    }

    fn deselect_all(&self) {
        self.selected_ids.borrow_mut().clear();
        let count = self.visible_items.borrow().len();
        for i in 0..count {
            if let Some(row) = self.list_box.row_at_index(i as i32) {
                row.remove_css_class("clip-marked");
            }
        }
        self.sync_status_bar();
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
                        if p.preview_gen.get() != gen || !p.is_open.get() || p.is_editing.get() {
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
        if self.source.get() != ClipSource::History {
            return;
        }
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
                    p.deselect_all();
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
        let use_combined = combined || (kind == ClipKind::Text && items.len() > 1);
        spawn_bg(
            move || match kind {
                ClipKind::Text => clipboard_backend::save_notes(&paths, &items, use_combined),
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
        (self.on_toast)("Running OCR…", false);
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
        match item.kind {
            ClipKind::Text => self.enter_builtin_editor(item),
            ClipKind::Image => {
                let paths = self.paths.clone();
                let p = self.clone();
                (self.on_close)();
                spawn_bg(
                    move || clipboard_backend::edit_image_in_waytator(&paths, &item),
                    move |res| match res {
                        Ok(msg) => (p.on_toast)(&msg, false),
                        Err(err) => (p.on_toast)(&err, true),
                    },
                );
            }
        }
    }

    fn enter_builtin_editor(&self, item: ClipItem) {
        let paths = self.paths.clone();
        let p = self.clone();
        let (tx, rx) = async_channel::bounded::<Result<String, String>>(1);
        let item_bg = item.clone();
        std::thread::spawn(move || {
            let _ = tx.send_blocking(clipboard_backend::decode_text(&paths, &item_bg));
        });
        glib::spawn_future_local(async move {
            if let Ok(Ok(text)) = rx.recv().await {
                if !p.is_open.get() {
                    return;
                }
                let hint = if item.source == ClipSource::Pinned {
                    "Editing Pinned Note  ·  Ctrl+S save  ·  Esc cancel"
                } else {
                    "Editing Text  ·  Ctrl+S copy  ·  Esc cancel"
                };
                p.editor_header_label.set_label(hint);
                let buf = p.editor_view.buffer();
                buf.set_text(&text);
                buf.place_cursor(&buf.start_iter());
                *p.editing_item.borrow_mut() = Some(item);
                p.is_editing.set(true);
                p.main_stack.set_visible_child_name("editor");
                let ev = p.editor_view.clone();
                glib::idle_add_local_once(move || {
                    ev.grab_focus();
                    ev.place_cursor_onscreen();
                });
            }
        });
    }

    fn cancel_edit(&self) {
        self.is_editing.set(false);
        *self.editing_item.borrow_mut() = None;
        self.editor_view.buffer().set_text("");
        self.main_stack.set_visible_child_name("browse");
        if self.kind.get() == ClipKind::Text {
            self.search_entry.grab_focus();
        } else {
            self.list_box.grab_focus();
        }
    }

    fn commit_edit(&self) {
        let Some(item) = self.editing_item.borrow_mut().take() else {
            return;
        };
        let buf = self.editor_view.buffer();
        let (start, end) = (buf.start_iter(), buf.end_iter());
        let new_text = buf.text(&start, &end, false).to_string();
        let paths = self.paths.clone();
        let p = self.clone();
        spawn_bg(
            move || clipboard_backend::save_edited_text(&paths, &item, &new_text),
            move |res| match res {
                Ok(msg) => {
                    p.is_editing.set(false);
                    p.editor_view.buffer().set_text("");
                    p.main_stack.set_visible_child_name("browse");
                    (p.on_toast)(&msg, false);
                    p.reload();
                    p.search_entry.grab_focus();
                }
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
