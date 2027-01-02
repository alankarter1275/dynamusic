//! Island v2 Clipboard Manager (`22`–`27`):
//! - Separate Text & Images menus (`History | Pinned` segmented pill toggle)
//! - 3-column smart-card grid (`Command`, `Link`, `File`, `Colour`, `Text`, `Image`)
//! - Rock-solid `↑ / ↓ / ← / →` grid navigation + auto-scroll
//! - Numbered multi-select (`1`, `2`, `3`) via `Alt+Arrow` or `Ctrl+Space`
//! - Floating bottom action dock (Copy / Copy all, Edit, Quick Look, OCR, Pin, Save, Merge, Delete)
//! - Full-card Image Quick Look (`Space`) with `← / →` flip
//! - Full-focus inline Text Editor (`Alt+E`, `Ctrl+S` save & copy)
//! - Inline Wipe confirmation bar (`Keep` / red `Wipe`).

use crate::clipboard_backend::{
    self, classify_text_clip, parse_hex_color, split_file_path, split_link, ClipItem, ClipKind,
    ClipPaths, ClipSource, TextClipType,
};
use fuzzy_matcher::skim::SkimMatcherV2;
use fuzzy_matcher::FuzzyMatcher;
use gtk4::gdk::{Key, ModifierType, Texture};
use gtk4::gdk_pixbuf::{Colorspace, Pixbuf, PixbufLoader};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, ContentFit, DrawingArea, EventControllerKey, Grid, Label,
    Orientation, Overflow, Overlay, Picture, PolicyType, PropagationPhase, ScrolledWindow,
    SearchEntry, Stack, StackTransitionType, TextView, ToggleButton, WrapMode,
};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

const MAX_VISIBLE_CARDS: usize = 120;
const GRID_COLS: usize = 3;
const MAX_CONCURRENT_THUMBS: usize = 2;

#[derive(Clone)]
pub struct ClipboardPanel {
    pub container: GtkBox,
    paths: ClipPaths,
    kind: Rc<Cell<ClipKind>>,
    source: Rc<Cell<ClipSource>>,
    is_open: Rc<Cell<bool>>,
    loaded_for: Rc<Cell<Option<(ClipKind, ClipSource)>>>,
    is_editing: Rc<Cell<bool>>,
    is_quicklook: Rc<Cell<bool>>,
    wipe_armed: Rc<Cell<bool>>,
    suppress_toggles: Rc<Cell<bool>>,

    all_items: Rc<RefCell<Vec<ClipItem>>>,
    visible_items: Rc<RefCell<Vec<ClipItem>>>,
    card_buttons: Rc<RefCell<Vec<Button>>>,
    card_badges: Rc<RefCell<Vec<Label>>>,
    selected_order: Rc<RefCell<Vec<String>>>,
    focus_idx: Rc<Cell<usize>>,
    editing_item: Rc<RefCell<Option<ClipItem>>>,
    list_gen: Rc<Cell<u64>>,
    ql_gen: Rc<Cell<u64>>,
    img_slots: Rc<RefCell<Vec<(Picture, ClipItem, bool)>>>,
    thumb_queue: Rc<RefCell<VecDeque<(usize, u64)>>>,
    thumb_in_flight: Rc<Cell<usize>>,

    root_stack: Stack,
    title_label: Label,
    btn_history: ToggleButton,
    btn_pinned: ToggleButton,
    count_label: Label,
    wipe_bar: GtkBox,
    search_entry: SearchEntry,
    scroll: ScrolledWindow,
    smooth_scroll: crate::island_widgets::SmoothScroll,
    grid: Grid,
    empty_box: GtkBox,
    empty_title: Label,
    empty_sub: Label,

    // Floating dock
    dock_single: GtkBox,
    dock_multi: GtkBox,
    dock_copy_btn: Button,
    dock_edit_btn: Button,
    dock_ql_btn: Button,
    dock_ocr_btn: Button,
    dock_pin_btn: Button,
    dock_save_btn: Button,
    dock_del_btn: Button,

    // Quick look
    ql_area: DrawingArea,
    ql_pixbuf: Rc<RefCell<Option<Pixbuf>>>,
    ql_meta_lbl: Label,
    ql_count_lbl: Label,

    // Inline editor
    editor_view: TextView,
    editor_meta_lbl: Label,

    on_toast: Rc<dyn Fn(&str, bool)>,
    on_close: Rc<dyn Fn()>,
}

impl ClipboardPanel {
    pub fn new(on_toast: Rc<dyn Fn(&str, bool)>, on_close: Rc<dyn Fn()>) -> Self {
        let container = GtkBox::new(Orientation::Vertical, 0);
        container.add_css_class("iv2-clip-root");
        container.set_hexpand(true);
        container.set_vexpand(true);

        let root_stack = Stack::new();
        root_stack.set_transition_type(StackTransitionType::Crossfade);
        root_stack.set_transition_duration(crate::state::STACK_CROSSFADE_MS);
        root_stack.set_hexpand(true);
        root_stack.set_vexpand(true);
        container.append(&root_stack);

        // ====================================================================
        // Page 1: Main 3-column smart-card browser (22, 23, 24, 27)
        // ====================================================================
        let browse_page = GtkBox::new(Orientation::Vertical, 12);
        browse_page.add_css_class("iv2-clip-panel");

        // Header row: "Text" / "Images" | [History | Pinned] | Tab ... 3/216 | Wipe
        let header = GtkBox::new(Orientation::Horizontal, 10);
        header.set_valign(Align::Center);

        let title_label = Label::new(Some("Text"));
        title_label.add_css_class("iv2-card-title");
        title_label.set_width_chars(6);
        title_label.set_xalign(0.0);
        title_label.set_size_request(76, -1);

        let seg_box = GtkBox::new(Orientation::Horizontal, 2);
        seg_box.add_css_class("iv2-clip-seg");
        let btn_history = ToggleButton::with_label("History");
        btn_history.add_css_class("iv2-clip-seg-btn");
        btn_history.set_active(true);
        btn_history.set_can_focus(false);
        let btn_pinned = ToggleButton::with_label("Pinned");
        btn_pinned.add_css_class("iv2-clip-seg-btn");
        btn_pinned.set_can_focus(false);
        seg_box.append(&btn_history);
        seg_box.append(&btn_pinned);

        let tab_hint = Label::new(Some("Tab · ⇧Tab"));
        tab_hint.add_css_class("iv2-meta");

        let spacer = GtkBox::new(Orientation::Horizontal, 0);
        spacer.set_hexpand(true);

        let count_label = Label::new(Some("0 / 0"));
        count_label.add_css_class("iv2-meta");
        count_label.set_width_chars(9);
        count_label.set_xalign(1.0);

        let wipe_btn = Button::with_label("Wipe");
        wipe_btn.add_css_class("iv2-chip");
        wipe_btn.add_css_class("iv2-clip-wipe-trigger");
        wipe_btn.set_can_focus(false);

        header.append(&title_label);
        header.append(&seg_box);
        header.append(&tab_hint);
        header.append(&spacer);
        header.append(&count_label);
        header.append(&wipe_btn);

        // Inline Wipe confirmation bar (27-wipe-confirmation.png)
        let wipe_bar = GtkBox::new(Orientation::Horizontal, 10);
        wipe_bar.add_css_class("iv2-wipe-bar");
        wipe_bar.set_visible(false);
        let wipe_ico = Label::new(Some("󰩹"));
        wipe_ico.add_css_class("iv2-danger-text");
        let wipe_txt_col = GtkBox::new(Orientation::Vertical, 1);
        wipe_txt_col.set_hexpand(true);
        let wipe_t = Label::new(Some("Wipe history?"));
        wipe_t.add_css_class("iv2-tile-title");
        wipe_t.set_halign(Align::Start);
        let wipe_s = Label::new(Some("Pinned clips are kept."));
        wipe_s.add_css_class("iv2-meta");
        wipe_s.set_halign(Align::Start);
        wipe_txt_col.append(&wipe_t);
        wipe_txt_col.append(&wipe_s);
        let wipe_keep_btn = Button::with_label("Keep");
        wipe_keep_btn.add_css_class("iv2-drop-act");
        wipe_keep_btn.set_can_focus(false);
        let wipe_confirm_btn = Button::with_label("Wipe");
        wipe_confirm_btn.add_css_class("iv2-wipe-confirm-btn");
        wipe_confirm_btn.set_can_focus(false);
        wipe_bar.append(&wipe_ico);
        wipe_bar.append(&wipe_txt_col);
        wipe_bar.append(&wipe_keep_btn);
        wipe_bar.append(&wipe_confirm_btn);

        // Search pill
        let search_entry = SearchEntry::new();
        search_entry.add_css_class("iv2-search-field");
        search_entry.set_placeholder_text(Some("Search text"));
        search_entry.set_hexpand(true);

        // 3-column card grid inside ScrolledWindow
        let scroll = ScrolledWindow::new();
        scroll.set_policy(PolicyType::Never, PolicyType::Automatic);
        scroll.set_vexpand(true);
        scroll.set_hexpand(true);
        scroll.set_can_focus(false);

        let grid = Grid::new();
        grid.set_column_homogeneous(true);
        grid.set_valign(Align::Start);
        grid.set_column_spacing(10);
        grid.set_row_spacing(10);
        grid.set_margin_top(2);
        grid.set_margin_bottom(2);
        grid.set_margin_start(2);
        grid.set_margin_end(2);
        scroll.set_child(Some(&grid));
        let smooth_scroll = crate::island_widgets::SmoothScroll::new(&scroll, scroll.vadjustment());

        // Empty state (42-empty-clipboard.png)
        let empty_box = GtkBox::new(Orientation::Vertical, 4);
        empty_box.set_halign(Align::Center);
        empty_box.set_valign(Align::Center);
        empty_box.set_vexpand(true);
        empty_box.set_visible(false);
        let empty_title = Label::new(Some("Nothing copied yet"));
        empty_title.add_css_class("iv2-tile-title");
        let empty_sub = Label::new(Some("Copied items appear here"));
        empty_sub.add_css_class("iv2-sub");
        empty_box.append(&empty_title);
        empty_box.append(&empty_sub);

        // Floating bottom action dock (single vs multi-select)
        let dock_wrap = GtkBox::new(Orientation::Horizontal, 0);
        dock_wrap.set_halign(Align::Center);

        let dock_single = GtkBox::new(Orientation::Horizontal, 6);
        dock_single.add_css_class("iv2-clip-dock");
        let dock_copy_btn = Button::with_label("󰅌  Copy ↵");
        dock_copy_btn.add_css_class("iv2-drop-go");
        dock_copy_btn.set_can_focus(false);
        let dock_edit_btn = dock_icon_btn("󰏫", "Edit (Alt+E)");
        let dock_ql_btn = dock_icon_btn("󰊓", "Quick look (Space)");
        let dock_ocr_btn = dock_icon_btn("󰊄", "OCR text (Alt+O)");
        let dock_pin_btn = dock_icon_btn("󰐃", "Pin (Alt+P)");
        let dock_save_btn = dock_icon_btn("󰇚", "Save (Alt+S)");
        let dock_del_btn = dock_icon_btn("󰩹", "Delete (Del)");
        dock_del_btn.add_css_class("danger");
        dock_single.append(&dock_copy_btn);
        dock_single.append(&dock_edit_btn);
        dock_single.append(&dock_ocr_btn);
        dock_single.append(&dock_ql_btn);
        dock_single.append(&dock_pin_btn);
        dock_single.append(&dock_save_btn);
        dock_single.append(&dock_del_btn);

        let dock_multi = GtkBox::new(Orientation::Horizontal, 6);
        dock_multi.add_css_class("iv2-clip-dock");
        dock_multi.set_visible(false);
        let dock_copy_all = Button::with_label("Copy all");
        dock_copy_all.add_css_class("iv2-drop-go");
        dock_copy_all.set_can_focus(false);
        let dock_save_each = Button::with_label("Save each");
        dock_save_each.add_css_class("iv2-drop-act");
        dock_save_each.set_can_focus(false);
        let dock_merge_btn = Button::with_label("Merge");
        dock_merge_btn.add_css_class("iv2-drop-act");
        dock_merge_btn.set_can_focus(false);
        let dock_multi_pin = dock_icon_btn("󰐃", "Pin selected");
        let dock_multi_del = dock_icon_btn("󰩹", "Delete selected");
        dock_multi_del.add_css_class("danger");
        dock_multi.append(&dock_copy_all);
        dock_multi.append(&dock_save_each);
        dock_multi.append(&dock_merge_btn);
        dock_multi.append(&dock_multi_pin);
        dock_multi.append(&dock_multi_del);

        dock_wrap.append(&dock_single);
        dock_wrap.append(&dock_multi);

        browse_page.append(&header);
        browse_page.append(&wipe_bar);
        browse_page.append(&search_entry);
        browse_page.append(&empty_box);
        browse_page.append(&scroll);
        browse_page.append(&dock_wrap);
        root_stack.add_named(&browse_page, Some("browse"));

        // ====================================================================
        // Page 2: Image Quick Look (25-image-quick-look-space.png)
        // ====================================================================
        let ql_page = GtkBox::new(Orientation::Vertical, 10);
        ql_page.add_css_class("iv2-clip-panel");
        let ql_stage = Overlay::new();
        ql_stage.add_css_class("iv2-ql-stage");
        ql_stage.set_vexpand(true);
        ql_stage.set_hexpand(true);
        ql_stage.set_overflow(Overflow::Hidden);
        let ql_pixbuf: Rc<RefCell<Option<Pixbuf>>> = Rc::new(RefCell::new(None));
        let ql_area = DrawingArea::new();
        ql_area.set_content_width(640);
        ql_area.set_content_height(340);
        ql_area.set_hexpand(true);
        ql_area.set_vexpand(true);
        {
            let pb_ref = ql_pixbuf.clone();
            ql_area.set_draw_func(move |_, cr, w, h| {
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
                let r = 12.0_f64;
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
        let ql_count_lbl = Label::new(Some("1/1"));
        ql_count_lbl.add_css_class("iv2-ql-badge");
        ql_count_lbl.set_halign(Align::End);
        ql_count_lbl.set_valign(Align::Start);
        ql_stage.set_child(Some(&ql_area));
        ql_stage.add_overlay(&ql_count_lbl);

        let ql_footer = GtkBox::new(Orientation::Horizontal, 10);
        let ql_back_btn = Button::with_label("‹ Back");
        ql_back_btn.add_css_class("iv2-drop-act");
        ql_back_btn.set_can_focus(false);
        let ql_meta_lbl = Label::new(Some(""));
        ql_meta_lbl.add_css_class("iv2-sub");
        ql_meta_lbl.set_hexpand(true);
        ql_meta_lbl.set_halign(Align::Start);
        let ql_hint = Label::new(Some("← → flip · Space back"));
        ql_hint.add_css_class("iv2-meta");
        ql_footer.append(&ql_back_btn);
        ql_footer.append(&ql_meta_lbl);
        ql_footer.append(&ql_hint);

        ql_page.append(&ql_stage);
        ql_page.append(&ql_footer);
        root_stack.add_named(&ql_page, Some("quicklook"));

        // ====================================================================
        // Page 3: Built-in Text Editor (26-text-edit.png)
        // ====================================================================
        let edit_page = GtkBox::new(Orientation::Vertical, 10);
        edit_page.add_css_class("iv2-clip-panel");
        let ed_hdr = GtkBox::new(Orientation::Horizontal, 10);
        let ed_ico = Label::new(Some("󰏫"));
        ed_ico.add_css_class("iv2-accent-text");
        let ed_tcol = GtkBox::new(Orientation::Vertical, 1);
        ed_tcol.set_hexpand(true);
        let ed_title = Label::new(Some("Edit clip"));
        ed_title.add_css_class("iv2-card-title");
        ed_title.set_halign(Align::Start);
        let ed_sub = Label::new(Some("Saved as a new clip"));
        ed_sub.add_css_class("iv2-meta");
        ed_sub.set_halign(Align::Start);
        ed_tcol.append(&ed_title);
        ed_tcol.append(&ed_sub);
        let editor_meta_lbl = Label::new(Some(""));
        editor_meta_lbl.add_css_class("iv2-meta");
        ed_hdr.append(&ed_ico);
        ed_hdr.append(&ed_tcol);
        ed_hdr.append(&editor_meta_lbl);

        let ed_scroll = ScrolledWindow::new();
        ed_scroll.add_css_class("iv2-ed-box");
        ed_scroll.set_vexpand(true);
        ed_scroll.set_hexpand(true);
        let editor_view = TextView::new();
        editor_view.add_css_class("clip-editor-view");
        editor_view.set_wrap_mode(WrapMode::WordChar);
        editor_view.set_editable(true);
        editor_view.set_cursor_visible(true);
        editor_view.set_left_margin(12);
        editor_view.set_right_margin(12);
        editor_view.set_top_margin(12);
        editor_view.set_bottom_margin(12);
        ed_scroll.set_child(Some(&editor_view));

        let ed_foot = GtkBox::new(Orientation::Horizontal, 8);
        ed_foot.set_halign(Align::End);
        let ed_cancel_btn = Button::with_label("Cancel  Esc");
        ed_cancel_btn.add_css_class("iv2-drop-act");
        ed_cancel_btn.set_can_focus(false);
        let ed_save_btn = Button::with_label("Save and copy  Ctrl+S");
        ed_save_btn.add_css_class("iv2-drop-go");
        ed_save_btn.set_can_focus(false);
        ed_foot.append(&ed_cancel_btn);
        ed_foot.append(&ed_save_btn);

        edit_page.append(&ed_hdr);
        edit_page.append(&ed_scroll);
        edit_page.append(&ed_foot);
        root_stack.add_named(&edit_page, Some("edit"));

        root_stack.set_visible_child_name("browse");

        let panel = Self {
            container,
            paths: ClipPaths::from_home(),
            kind: Rc::new(Cell::new(ClipKind::Text)),
            source: Rc::new(Cell::new(ClipSource::History)),
            is_open: Rc::new(Cell::new(false)),
            loaded_for: Rc::new(Cell::new(None)),
            is_editing: Rc::new(Cell::new(false)),
            is_quicklook: Rc::new(Cell::new(false)),
            wipe_armed: Rc::new(Cell::new(false)),
            suppress_toggles: Rc::new(Cell::new(false)),
            all_items: Rc::new(RefCell::new(Vec::new())),
            visible_items: Rc::new(RefCell::new(Vec::new())),
            card_buttons: Rc::new(RefCell::new(Vec::new())),
            card_badges: Rc::new(RefCell::new(Vec::new())),
            selected_order: Rc::new(RefCell::new(Vec::new())),
            focus_idx: Rc::new(Cell::new(0)),
            editing_item: Rc::new(RefCell::new(None)),
            list_gen: Rc::new(Cell::new(0)),
            ql_gen: Rc::new(Cell::new(0)),
            img_slots: Rc::new(RefCell::new(Vec::new())),
            thumb_queue: Rc::new(RefCell::new(VecDeque::new())),
            thumb_in_flight: Rc::new(Cell::new(0)),
            root_stack,
            title_label,
            btn_history,
            btn_pinned,
            count_label,
            wipe_bar,
            search_entry,
            scroll,
            smooth_scroll,
            grid,
            empty_box,
            empty_title,
            empty_sub,
            dock_single,
            dock_multi,
            dock_copy_btn,
            dock_edit_btn,
            dock_ql_btn,
            dock_ocr_btn,
            dock_pin_btn,
            dock_save_btn,
            dock_del_btn,
            ql_area,
            ql_pixbuf,
            ql_meta_lbl,
            ql_count_lbl,
            editor_view,
            editor_meta_lbl,
            on_toast,
            on_close,
        };

        // Wire scroll-triggered lazy thumbnail loading
        {
            let p = panel.clone();
            panel.scroll.vadjustment().connect_value_changed(move |_| {
                p.queue_visible_thumbnails();
            });
        }

        // Wire segmented tabs (History | Pinned)
        {
            let p = panel.clone();
            panel.btn_history.connect_toggled(move |b| {
                if p.suppress_toggles.get() {
                    return;
                }
                if b.is_active() {
                    p.set_source(ClipSource::History);
                } else if p.source.get() == ClipSource::History {
                    p.suppress_toggles.set(true);
                    b.set_active(true);
                    p.suppress_toggles.set(false);
                }
            });
        }
        {
            let p = panel.clone();
            panel.btn_pinned.connect_toggled(move |b| {
                if p.suppress_toggles.get() {
                    return;
                }
                if b.is_active() {
                    p.set_source(ClipSource::Pinned);
                } else if p.source.get() == ClipSource::Pinned {
                    p.suppress_toggles.set(true);
                    b.set_active(true);
                    p.suppress_toggles.set(false);
                }
            });
        }

        // Wire Wipe bar
        {
            let p = panel.clone();
            wipe_btn.connect_clicked(move |_| p.arm_wipe(true));
        }
        {
            let p = panel.clone();
            wipe_keep_btn.connect_clicked(move |_| p.arm_wipe(false));
        }
        {
            let p = panel.clone();
            wipe_confirm_btn.connect_clicked(move |_| p.execute_wipe());
        }

        // Wire live search
        {
            let p = panel.clone();
            panel.search_entry.connect_search_changed(move |_| p.apply_filter());
        }

        // Capture arrow/nav keys directly on SearchEntry so grid navigation
        // works immediately without leaving the search box.
        {
            let key_ctrl = EventControllerKey::new();
            key_ctrl.set_propagation_phase(PropagationPhase::Capture);
            let p = panel.clone();
            key_ctrl.connect_key_pressed(move |_, keyval, _, mask| {
                let ctrl = mask.contains(ModifierType::CONTROL_MASK);
                let shift = mask.contains(ModifierType::SHIFT_MASK);
                match keyval {
                    Key::Escape => {
                        if p.handle_key(keyval, mask, true) {
                            return glib::Propagation::Stop;
                        }
                    }
                    Key::Left | Key::Right if !ctrl && !shift => {
                        if p.handle_key(keyval, mask, true) {
                            return glib::Propagation::Stop;
                        }
                    }
                    Key::Up | Key::Down | Key::Tab | Key::ISO_Left_Tab => {
                        if p.handle_key(keyval, mask, true) {
                            return glib::Propagation::Stop;
                        }
                    }
                    Key::Return | Key::KP_Enter => {
                        if p.handle_key(keyval, mask, true) {
                            return glib::Propagation::Stop;
                        }
                    }
                    _ => {}
                }
                glib::Propagation::Proceed
            });
            panel.search_entry.add_controller(key_ctrl);
        }

        // Wire dock buttons
        {
            let p = panel.clone();
            panel.dock_copy_btn.connect_clicked(move |_| p.action_copy(true));
        }
        {
            let p = panel.clone();
            dock_copy_all.connect_clicked(move |_| p.action_copy(true));
        }
        {
            let p = panel.clone();
            panel.dock_edit_btn.connect_clicked(move |_| p.action_edit());
        }
        {
            let p = panel.clone();
            panel.dock_ql_btn.connect_clicked(move |_| p.open_quicklook());
        }
        {
            let p = panel.clone();
            panel.dock_ocr_btn.connect_clicked(move |_| p.action_ocr());
        }
        {
            let p = panel.clone();
            panel.dock_pin_btn.connect_clicked(move |_| p.action_pin());
        }
        {
            let p = panel.clone();
            dock_multi_pin.connect_clicked(move |_| p.action_pin());
        }
        {
            let p = panel.clone();
            panel.dock_save_btn.connect_clicked(move |_| p.action_save(false));
        }
        {
            let p = panel.clone();
            dock_save_each.connect_clicked(move |_| p.action_save(false));
        }
        {
            let p = panel.clone();
            dock_merge_btn.connect_clicked(move |_| p.action_save(true));
        }
        {
            let p = panel.clone();
            panel.dock_del_btn.connect_clicked(move |_| p.action_delete());
        }
        {
            let p = panel.clone();
            dock_multi_del.connect_clicked(move |_| p.action_delete());
        }

        // Wire Quick Look back
        {
            let p = panel.clone();
            ql_back_btn.connect_clicked(move |_| p.close_quicklook());
        }

        // Wire Editor buttons
        {
            let p = panel.clone();
            ed_cancel_btn.connect_clicked(move |_| p.cancel_edit());
        }
        {
            let p = panel.clone();
            ed_save_btn.connect_clicked(move |_| p.save_edit());
        }

        panel
    }

    pub fn set_open(&self, open: bool, kind: Option<ClipKind>) {
        let kind_changed = kind.is_some_and(|k| self.kind.get() != k);
        if let Some(k) = kind {
            self.kind.set(k);
        }
        let was_open = self.is_open.replace(open);
        if open {
            self.arm_wipe(false);
            self.close_quicklook();
            self.cancel_edit();
            self.sync_chrome();
            if !was_open || kind_changed || self.all_items.borrow().is_empty() {
                if kind_changed {
                    self.search_entry.set_text("");
                    self.selected_order.borrow_mut().clear();
                    self.all_items.borrow_mut().clear();
                    self.visible_items.borrow_mut().clear();
                    self.loaded_for.set(None);
                    self.rebuild_grid();
                }
                // Keep the previous cards and thumbnails visible while refreshing in place.
                self.refresh_from_disk();
            }
            if self.kind.get() == ClipKind::Text {
                let ent = self.search_entry.clone();
                glib::idle_add_local_once(move || {
                    ent.grab_focus();
                });
            }
        } else {
            self.release_ephemeral_ui();
        }
    }

    pub fn toggle_source(&self) {
        let next = match self.source.get() {
            ClipSource::History => ClipSource::Pinned,
            ClipSource::Pinned => ClipSource::History,
        };
        self.set_source(next);
    }

    pub fn toggle_kind(&self) {
        let next = match self.kind.get() {
            ClipKind::Text => ClipKind::Image,
            ClipKind::Image => ClipKind::Text,
        };
        self.kind.set(next);
        self.arm_wipe(false);
        self.close_quicklook();
        self.cancel_edit();
        self.smooth_scroll.snap(0.0);
        self.search_entry.set_text("");
        self.selected_order.borrow_mut().clear();
        self.all_items.borrow_mut().clear();
        self.visible_items.borrow_mut().clear();
        self.loaded_for.set(None);
        self.sync_chrome();
        self.rebuild_grid();
        self.refresh_from_disk();
        if next == ClipKind::Text {
            let ent = self.search_entry.clone();
            glib::idle_add_local_once(move || {
                ent.grab_focus();
            });
        }
    }

    pub fn release_ephemeral_ui(&self) {
        self.smooth_scroll.cancel();
        self.ql_gen.set(self.ql_gen.get().wrapping_add(1));
        self.list_gen.set(self.list_gen.get().wrapping_add(1));
        *self.ql_pixbuf.borrow_mut() = None;
        self.ql_area.queue_draw();
        // Keep the previous cards and thumbnails so reopening is instant with no empty flash.
    }

    pub fn handle_key(&self, keyval: Key, mask: ModifierType, _entry_focused: bool) -> bool {
        let ctrl = mask.contains(ModifierType::CONTROL_MASK);
        let alt = mask.contains(ModifierType::ALT_MASK);

        if self.is_editing.get() {
            if keyval == Key::Escape {
                self.cancel_edit();
                return true;
            }
            if ctrl && matches!(keyval, Key::s | Key::S) {
                self.save_edit();
                return true;
            }
            return false;
        }

        if self.is_quicklook.get() {
            match keyval {
                Key::space | Key::Escape => {
                    self.close_quicklook();
                    return true;
                }
                Key::Left => {
                    self.move_focus(-1);
                    self.load_quicklook_current();
                    return true;
                }
                Key::Right => {
                    self.move_focus(1);
                    self.load_quicklook_current();
                    return true;
                }
                Key::Return | Key::KP_Enter => {
                    self.action_copy(true);
                    return true;
                }
                _ => return true,
            }
        }

        if self.wipe_armed.get() {
            if keyval == Key::Escape {
                self.arm_wipe(false);
                return true;
            }
            if matches!(keyval, Key::Return | Key::KP_Enter) {
                self.execute_wipe();
                return true;
            }
        }

        match keyval {
            Key::ISO_Left_Tab => {
                self.toggle_kind();
                true
            }
            Key::Tab => {
                if mask.contains(ModifierType::SHIFT_MASK) {
                    self.toggle_kind();
                } else {
                    self.toggle_source();
                }
                true
            }
            Key::Escape => {
                if !self.selected_order.borrow().is_empty() {
                    self.selected_order.borrow_mut().clear();
                    self.sync_badges_and_dock();
                } else {
                    (self.on_close)();
                }
                true
            }
            Key::Up => {
                if alt {
                    self.toggle_select_current();
                }
                self.move_focus(-(GRID_COLS as isize));
                true
            }
            Key::Down => {
                if alt {
                    self.toggle_select_current();
                }
                self.move_focus(GRID_COLS as isize);
                true
            }
            Key::Left => {
                if alt {
                    self.toggle_select_current();
                }
                self.move_focus(-1);
                true
            }
            Key::Right => {
                if alt {
                    self.toggle_select_current();
                }
                self.move_focus(1);
                true
            }
            Key::space if ctrl => {
                self.toggle_select_current();
                true
            }
            Key::space if self.kind.get() == ClipKind::Image && !self.search_entry.has_focus() => {
                self.open_quicklook();
                true
            }
            Key::Return | Key::KP_Enter => {
                self.action_copy(true);
                true
            }
            Key::Delete => {
                self.action_delete();
                true
            }
            Key::e | Key::E if alt => {
                self.action_edit();
                true
            }
            Key::p | Key::P if alt => {
                self.action_pin();
                true
            }
            Key::s | Key::S if alt || ctrl => {
                self.action_save(false);
                true
            }
            Key::o | Key::O if alt => {
                self.action_ocr();
                true
            }
            Key::m | Key::M if alt => {
                self.action_save(true);
                true
            }
            Key::w | Key::W if alt => {
                self.arm_wipe(!self.wipe_armed.get());
                true
            }
            _ => false,
        }
    }

    pub fn action_copy(&self, close_after: bool) {
        let targets = self.action_targets();
        if targets.is_empty() {
            return;
        }
        let paths = self.paths.clone();
        let toast = self.on_toast.clone();
        let close_cb = self.on_close.clone();
        spawn_io(
            move || clipboard_backend::copy_items(&paths, &targets),
            move |res| match res {
                Ok(()) => {
                    toast("Copied", false);
                    if close_after {
                        close_cb();
                    }
                }
                Err(err) => toast(&err, true),
            },
        );
    }

    pub fn action_save_current(&self) {
        self.action_save(false);
    }

    fn set_source(&self, src: ClipSource) {
        if self.source.replace(src) == src {
            return;
        }
        self.arm_wipe(false);
        self.selected_order.borrow_mut().clear();
        self.sync_chrome();
        self.refresh_from_disk();
    }

    fn sync_chrome(&self) {
        let is_img = self.kind.get() == ClipKind::Image;
        self.title_label
            .set_label(if is_img { "Images" } else { "Text" });
        // Hide the search box on Images (redundant); header & dock stay locked.
        self.search_entry.set_visible(!is_img);
        self.search_entry.set_placeholder_text(Some("Search text"));
        self.dock_ql_btn.set_visible(is_img);
        self.dock_ocr_btn.set_visible(is_img);
        self.suppress_toggles.set(true);
        self.btn_history
            .set_active(self.source.get() == ClipSource::History);
        self.btn_pinned
            .set_active(self.source.get() == ClipSource::Pinned);
        self.suppress_toggles.set(false);
    }

    fn refresh_from_disk(&self) {
        let token = self.list_gen.get().wrapping_add(1);
        self.list_gen.set(token);
        let paths = self.paths.clone();
        let kind = self.kind.get();
        let src = self.source.get();
        let p = self.clone();
        spawn_io(
            move || clipboard_backend::list_items(&paths, kind, src),
            move |items| {
                if p.list_gen.get() != token {
                    return;
                }
                let key = (kind, src);
                let unchanged = p.loaded_for.get() == Some(key)
                    && p.all_items.borrow().len() == items.len()
                    && p.all_items
                        .borrow()
                        .iter()
                        .zip(items.iter())
                        .all(|(a, b)| {
                            a.id == b.id
                                && a.source == b.source
                                && a.title == b.title
                                && a.meta == b.meta
                        });
                p.loaded_for.set(Some(key));
                *p.all_items.borrow_mut() = items;
                if !unchanged {
                    p.apply_filter();
                } else {
                    p.sync_badges_and_dock();
                }
            },
        );
    }

    fn apply_filter(&self) {
        let query = self.search_entry.text().to_string();
        let q = query.trim();
        let all = self.all_items.borrow();
        let filtered: Vec<ClipItem> = if q.is_empty() {
            all.iter().take(MAX_VISIBLE_CARDS).cloned().collect()
        } else {
            let matcher = SkimMatcherV2::default();
            let mut scored: Vec<(i64, ClipItem)> = all
                .iter()
                .filter_map(|item| {
                    let best = matcher
                        .fuzzy_match(&item.title, q)
                        .or_else(|| matcher.fuzzy_match(&item.meta, q));
                    best.map(|s| (s, item.clone()))
                })
                .collect();
            scored.sort_by(|a, b| b.0.cmp(&a.0));
            scored
                .into_iter()
                .take(MAX_VISIBLE_CARDS)
                .map(|(_, it)| it)
                .collect()
        };
        drop(all);

        *self.visible_items.borrow_mut() = filtered;
        self.focus_idx.set(0);
        self.rebuild_grid();
    }

    fn rebuild_grid(&self) {
        while let Some(c) = self.grid.first_child() {
            self.grid.remove(&c);
        }
        self.card_buttons.borrow_mut().clear();
        self.card_badges.borrow_mut().clear();
        self.img_slots.borrow_mut().clear();
        self.thumb_queue.borrow_mut().clear();

        let items = self.visible_items.borrow().clone();
        let is_empty = items.is_empty();
        if is_empty && self.loaded_for.get().is_none() {
            self.empty_box.set_visible(false);
            self.scroll.set_visible(true);
            return;
        }
        self.empty_box.set_visible(is_empty);
        self.scroll.set_visible(!is_empty);
        if is_empty {
            self.empty_title.set_label(if self.source.get() == ClipSource::Pinned {
                "No pinned clips"
            } else {
                "Nothing copied yet"
            });
            self.empty_sub
                .set_label(if self.source.get() == ClipSource::Pinned {
                    "Press Alt+P to pin a clip"
                } else {
                    "Copied items appear here"
                });
            self.sync_badges_and_dock();
            return;
        }

        let token = self.list_gen.get();
        for (i, item) in items.iter().enumerate() {
            let (card, badge) = self.build_card(i, item, token);
            if i == self.focus_idx.get() {
                card.add_css_class("focused");
            }
            let col = (i % GRID_COLS) as i32;
            let row = (i / GRID_COLS) as i32;
            self.grid.attach(&card, col, row, 1, 1);
            self.card_buttons.borrow_mut().push(card);
            self.card_badges.borrow_mut().push(badge);
        }
        self.smooth_scroll.snap(0.0);
        self.sync_badges_and_dock();
        self.queue_visible_thumbnails();
    }

    fn queue_visible_thumbnails(&self) {
        if !self.is_open.get() || self.kind.get() != ClipKind::Image {
            return;
        }
        let adj = self.scroll.vadjustment();
        let row_h = 174.0_f64; // 164px image card + 10px spacing
        let top = adj.value();
        let page = adj.page_size().max(350.0);
        let first_row = (top / row_h).floor().max(0.0) as usize;
        let last_row = ((top + page) / row_h).ceil().max(1.0) as usize;
        let start = first_row.saturating_mul(GRID_COLS);
        let end = (last_row + 1).saturating_mul(GRID_COLS);
        let token = self.list_gen.get();

        let mut slots = self.img_slots.borrow_mut();
        let mut queue = self.thumb_queue.borrow_mut();
        for idx in start..end.min(slots.len()) {
            if !slots[idx].2 {
                slots[idx].2 = true;
                queue.push_back((idx, token));
            }
        }
        drop(queue);
        drop(slots);
        self.pump_thumbnails();
    }

    fn pump_thumbnails(&self) {
        while self.thumb_in_flight.get() < MAX_CONCURRENT_THUMBS {
            let next = self.thumb_queue.borrow_mut().pop_front();
            let Some((slot_idx, token)) = next else {
                break;
            };
            if token != self.list_gen.get() || !self.is_open.get() {
                continue;
            }
            let (pic, item) = {
                let slots = self.img_slots.borrow();
                let Some((pic, item, _)) = slots.get(slot_idx) else {
                    continue;
                };
                (pic.clone(), item.clone())
            };
            self.thumb_in_flight.set(self.thumb_in_flight.get() + 1);
            let paths = self.paths.clone();
            let p_r = self.clone();
            spawn_io(
                move || {
                    let bytes = clipboard_backend::decode_bytes(&paths, &item).ok()?;
                    decode_pixbuf_send(&bytes, Some((240, 150)))
                },
                move |maybe_img| {
                    p_r.thumb_in_flight
                        .set(p_r.thumb_in_flight.get().saturating_sub(1));
                    if p_r.list_gen.get() == token && p_r.is_open.get() {
                        if let Some(img) = maybe_img {
                            let pb = img.into_pixbuf();
                            let tex = Texture::for_pixbuf(&pb);
                            pic.set_paintable(Some(&tex));
                        }
                    }
                    p_r.pump_thumbnails();
                },
            );
        }
    }

    fn build_card(&self, idx: usize, item: &ClipItem, _token: u64) -> (Button, Label) {
        let card = Button::new();
        card.add_css_class("iv2-clip-card");
        card.set_can_focus(false);
        card.set_size_request(-1, if item.kind == ClipKind::Image { 164 } else { 138 });

        let overlay = Overlay::new();
        let body = GtkBox::new(Orientation::Vertical, 6);
        body.set_hexpand(true);
        body.set_vexpand(true);

        let meta_left: String;
        let meta_right: String;

        if item.kind == ClipKind::Image {
            card.add_css_class("img");
            let pic_frame = GtkBox::new(Orientation::Vertical, 0);
            pic_frame.add_css_class("iv2-clip-thumb");
            pic_frame.set_overflow(Overflow::Hidden);
            pic_frame.set_size_request(-1, 124);
            pic_frame.set_valign(Align::Start);
            let pic = Picture::new();
            pic.set_content_fit(ContentFit::Contain);
            pic.set_can_shrink(true);
            pic.set_valign(Align::Center);
            pic.set_size_request(-1, 124);
            pic_frame.append(&pic);
            body.append(&pic_frame);

            // Register slot for bounded lazy viewport thumbnail loading.
            self.img_slots
                .borrow_mut()
                .push((pic, item.clone(), false));

            meta_left = item.title.replace("PNG  ", "").replace("JPG  ", "").replace("WEBP  ", "");
            meta_right = item.meta.clone();
        } else {
            let kind = classify_text_clip(&item.title);
            let chars = item.title.chars().count();
            meta_right = if chars == 1 {
                "1 char".to_string()
            } else {
                format!("{chars} chars")
            };
            match kind {
                TextClipType::Command => {
                    meta_left = "Command".to_string();
                    let row = GtkBox::new(Orientation::Horizontal, 6);
                    row.set_hexpand(true);
                    let prompt = Label::new(Some("$"));
                    prompt.add_css_class("iv2-clip-cmd-prompt");
                    prompt.set_valign(Align::Start);
                    let txt = Label::new(Some(item.title.trim_start_matches("$ ")));
                    txt.add_css_class("iv2-clip-cmd-text");
                    txt.set_halign(Align::Start);
                    txt.set_valign(Align::Start);
                    txt.set_hexpand(true);
                    txt.set_wrap(true);
                    txt.set_wrap_mode(gtk4::pango::WrapMode::Word);
                    txt.set_max_width_chars(24);
                    txt.set_lines(3);
                    txt.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                    row.append(&prompt);
                    row.append(&txt);
                    row.set_vexpand(true);
                    body.append(&row);
                }
                TextClipType::Link => {
                    meta_left = "Link".to_string();
                    let (host, path) = split_link(&item.title);
                    let hbox = GtkBox::new(Orientation::Horizontal, 10);
                    hbox.set_valign(Align::Center);
                    hbox.set_vexpand(true);
                    let ico = Label::new(Some("󰌷"));
                    ico.add_css_class("iv2-clip-fav");
                    ico.set_size_request(36, 36);
                    let col = GtkBox::new(Orientation::Vertical, 1);
                    col.set_hexpand(true);
                    let hl = Label::new(Some(&host));
                    hl.add_css_class("iv2-tile-title");
                    hl.set_halign(Align::Start);
                    hl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                    col.append(&hl);
                    if !path.is_empty() {
                        let pl = Label::new(Some(&path));
                        pl.add_css_class("iv2-meta");
                        pl.set_halign(Align::Start);
                        pl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                        col.append(&pl);
                    }
                    hbox.append(&ico);
                    hbox.append(&col);
                    body.append(&hbox);
                }
                TextClipType::File => {
                    meta_left = "File".to_string();
                    let (name, dir) = split_file_path(&item.title);
                    let hbox = GtkBox::new(Orientation::Horizontal, 10);
                    hbox.set_valign(Align::Center);
                    hbox.set_vexpand(true);
                    let ico = Label::new(Some("󰈔"));
                    ico.add_css_class("iv2-clip-fav-file");
                    ico.set_size_request(36, 36);
                    let col = GtkBox::new(Orientation::Vertical, 1);
                    col.set_hexpand(true);
                    let nl = Label::new(Some(&name));
                    nl.add_css_class("iv2-tile-title");
                    nl.set_halign(Align::Start);
                    nl.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
                    col.append(&nl);
                    if !dir.is_empty() {
                        let dl = Label::new(Some(&dir));
                        dl.add_css_class("iv2-meta");
                        dl.set_halign(Align::Start);
                        dl.set_ellipsize(gtk4::pango::EllipsizeMode::Start);
                        col.append(&dl);
                    }
                    hbox.append(&ico);
                    hbox.append(&col);
                    body.append(&hbox);
                }
                TextClipType::Colour => {
                    meta_left = "Colour".to_string();
                    let (r, g, b) = parse_hex_color(&item.title).unwrap_or((0.37, 0.86, 0.72));
                    let sw = DrawingArea::new();
                    sw.set_content_height(66);
                    sw.set_vexpand(true);
                    sw.set_hexpand(true);
                    let hex_lbl = item.title.trim().to_ascii_uppercase();
                    sw.set_draw_func(move |_, cr, w, h| {
                        draw_round_rect(cr, 0.0, 0.0, w as f64, h as f64, 14.0);
                        cr.set_source_rgb(r, g, b);
                        let _ = cr.fill();
                        let lum = 0.299 * r + 0.587 * g + 0.114 * b;
                        if lum > 0.52 {
                            cr.set_source_rgb(0.05, 0.12, 0.10);
                        } else {
                            cr.set_source_rgb(0.95, 0.97, 0.96);
                        }
                        cr.select_font_face(
                            "JetBrainsMono Nerd Font Propo",
                            gtk4::cairo::FontSlant::Normal,
                            gtk4::cairo::FontWeight::Bold,
                        );
                        cr.set_font_size(13.5);
                        cr.move_to(10.0, h as f64 - 10.0);
                        let _ = cr.show_text(&hex_lbl);
                    });
                    body.append(&sw);
                }
                TextClipType::Text => {
                    meta_left = "Text".to_string();
                    let lbl = Label::new(Some(&item.title));
                    lbl.add_css_class("iv2-clip-body");
                    lbl.set_halign(Align::Start);
                    lbl.set_valign(Align::Start);
                    lbl.set_vexpand(true);
                    lbl.set_wrap(true);
                    lbl.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
                    lbl.set_lines(3);
                    lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                    body.append(&lbl);
                }
            }
        }

        // Bottom meta strip (no timestamps!)
        let meta_row = GtkBox::new(Orientation::Horizontal, 6);
        let ml = Label::new(Some(&meta_left));
        ml.add_css_class("iv2-meta");
        ml.set_halign(Align::Start);
        ml.set_hexpand(true);
        let mr = Label::new(Some(&meta_right));
        mr.add_css_class("iv2-meta");
        mr.set_halign(Align::End);
        meta_row.append(&ml);
        meta_row.append(&mr);
        body.append(&meta_row);

        // Multi-select numbered badge (top-right corner)
        let badge = Label::new(Some(""));
        badge.add_css_class("iv2-clip-num");
        badge.set_halign(Align::End);
        badge.set_valign(Align::Start);
        badge.set_visible(false);

        overlay.set_child(Some(&body));
        overlay.add_overlay(&badge);
        card.set_child(Some(&overlay));

        // Click selects/focuses & copies on click (Shift+Click toggles multi-select)
        let p_click = self.clone();
        card.connect_clicked(move |_| {
            p_click.set_focus(idx);
            p_click.action_copy(true);
        });

        (card, badge)
    }

    fn move_focus(&self, delta: isize) {
        let len = self.visible_items.borrow().len();
        if len == 0 {
            return;
        }
        let cur = self.focus_idx.get() as isize;
        let next = (cur + delta).clamp(0, len as isize - 1) as usize;
        self.set_focus(next);
    }

    fn set_focus(&self, idx: usize) {
        let btns = self.card_buttons.borrow();
        let len = btns.len();
        if len == 0 {
            return;
        }
        let clamped = idx.min(len - 1);
        if let Some(old) = btns.get(self.focus_idx.get()) {
            old.remove_css_class("focused");
        }
        let Some(new_w) = btns.get(clamped) else {
            return;
        };
        new_w.add_css_class("focused");
        self.focus_idx.set(clamped);
        let target_w = new_w.clone();
        drop(btns);
        self.sync_badges_and_dock();

        if clamped < GRID_COLS {
            self.smooth_scroll.to(0.0);
            return;
        }
        if let Some(b) = target_w.compute_bounds(&self.grid) {
            self.smooth_scroll
                .reveal(b.y() as f64, b.height() as f64, 8.0);
        }
    }

    fn toggle_select_current(&self) {
        let Some(item) = self
            .visible_items
            .borrow()
            .get(self.focus_idx.get())
            .cloned()
        else {
            return;
        };
        let mut order = self.selected_order.borrow_mut();
        if let Some(pos) = order.iter().position(|id| id == &item.id) {
            order.remove(pos);
        } else {
            order.push(item.id);
        }
        drop(order);
        self.sync_badges_and_dock();
    }

    fn sync_badges_and_dock(&self) {
        let order = self.selected_order.borrow();
        let items = self.visible_items.borrow();
        let btns = self.card_buttons.borrow();
        let badges = self.card_badges.borrow();

        for (i, item) in items.iter().enumerate() {
            let pos = order.iter().position(|id| id == &item.id);
            if let (Some(btn), Some(badge)) = (btns.get(i), badges.get(i)) {
                if let Some(p) = pos {
                    btn.add_css_class("marked");
                    badge.set_label(&format!("{}", p + 1));
                    badge.set_visible(true);
                } else {
                    btn.remove_css_class("marked");
                    badge.set_visible(false);
                }
            }
        }

        let sel_count = order.len();
        let total = self.all_items.borrow().len();
        if sel_count > 0 {
            self.count_label.set_label(&format!("{sel_count} selected"));
            self.dock_single.set_visible(false);
            self.dock_multi.set_visible(true);
        } else {
            let pos = if items.is_empty() {
                0
            } else {
                self.focus_idx.get().min(items.len() - 1) + 1
            };
            self.count_label.set_label(&format!("{pos} / {total}"));
            self.dock_single.set_visible(true);
            self.dock_multi.set_visible(false);
        }
    }

    fn action_targets(&self) -> Vec<ClipItem> {
        let order = self.selected_order.borrow();
        let items = self.visible_items.borrow();
        if !order.is_empty() {
            return order
                .iter()
                .filter_map(|id| items.iter().find(|it| &it.id == id).cloned())
                .collect();
        }
        items
            .get(self.focus_idx.get())
            .cloned()
            .into_iter()
            .collect()
    }

    fn action_pin(&self) {
        let targets = self.action_targets();
        if targets.is_empty() {
            return;
        }
        let paths = self.paths.clone();
        let toast = self.on_toast.clone();
        let p = self.clone();
        spawn_io(
            move || clipboard_backend::pin_items(&paths, &targets),
            move |res| match res {
                Ok((added, _skipped)) => {
                    toast(&format!("Pinned {added} clip(s)"), false);
                    p.selected_order.borrow_mut().clear();
                    if p.source.get() == ClipSource::Pinned {
                        p.refresh_from_disk();
                    } else {
                        p.sync_badges_and_dock();
                    }
                }
                Err(err) => toast(&err, true),
            },
        );
    }

    fn action_delete(&self) {
        let targets = self.action_targets();
        if targets.is_empty() {
            return;
        }
        let paths = self.paths.clone();
        let toast = self.on_toast.clone();
        let p = self.clone();
        spawn_io(
            move || clipboard_backend::delete_items(&paths, &targets),
            move |res| match res {
                Ok(n) => {
                    toast(&format!("Deleted {n} clip(s)"), false);
                    p.selected_order.borrow_mut().clear();
                    p.refresh_from_disk();
                }
                Err(err) => toast(&err, true),
            },
        );
    }

    fn action_save(&self, combined: bool) {
        let targets = self.action_targets();
        if targets.is_empty() {
            return;
        }
        let paths = self.paths.clone();
        let toast = self.on_toast.clone();
        if self.kind.get() == ClipKind::Image {
            let Some(first) = targets.into_iter().next() else {
                return;
            };
            spawn_io(
                move || clipboard_backend::save_image_to_screenshots(&paths, &first),
                move |res| match res {
                    Ok(msg) => toast(&msg, false),
                    Err(err) => toast(&err, true),
                },
            );
        } else {
            spawn_io(
                move || clipboard_backend::save_notes(&paths, &targets, combined),
                move |res| match res {
                    Ok(msg) => toast(&msg, false),
                    Err(err) => toast(&err, true),
                },
            );
        }
    }

    fn action_ocr(&self) {
        if self.kind.get() != ClipKind::Image {
            return;
        }
        let Some(item) = self.action_targets().into_iter().next() else {
            return;
        };
        let paths = self.paths.clone();
        let toast = self.on_toast.clone();
        toast("Running OCR…", false);
        spawn_io(
            move || clipboard_backend::run_ocr_tesseract(&paths, &item),
            move |res| match res {
                Ok(txt) => {
                    let _ = clipboard_backend::copy_bytes_with_mime(txt.as_bytes(), "text/plain");
                    toast("OCR text copied", false);
                }
                Err(err) => toast(&err, true),
            },
        );
    }

    fn arm_wipe(&self, arm: bool) {
        self.wipe_armed.set(arm);
        self.wipe_bar.set_visible(arm);
    }

    fn execute_wipe(&self) {
        self.arm_wipe(false);
        let paths = self.paths.clone();
        let kind = self.kind.get();
        let toast = self.on_toast.clone();
        let p = self.clone();
        spawn_io(
            move || clipboard_backend::wipe_history(&paths, kind),
            move |res| match res {
                Ok(()) => {
                    toast("History wiped", false);
                    p.selected_order.borrow_mut().clear();
                    p.refresh_from_disk();
                }
                Err(err) => toast(&err, true),
            },
        );
    }

    fn open_quicklook(&self) {
        if self.kind.get() != ClipKind::Image || self.visible_items.borrow().is_empty() {
            return;
        }
        self.is_quicklook.set(true);
        self.root_stack.set_visible_child_name("quicklook");
        self.load_quicklook_current();
    }

    fn close_quicklook(&self) {
        if !self.is_quicklook.replace(false) {
            return;
        }
        self.ql_gen.set(self.ql_gen.get().wrapping_add(1));
        *self.ql_pixbuf.borrow_mut() = None;
        self.ql_area.queue_draw();
        self.root_stack.set_visible_child_name("browse");
    }

    fn load_quicklook_current(&self) {
        let items = self.visible_items.borrow();
        let Some(item) = items.get(self.focus_idx.get()).cloned() else {
            return;
        };
        let total = items.len();
        let pos = self.focus_idx.get() + 1;
        drop(items);

        self.ql_count_lbl.set_label(&format!("{pos}/{total}"));
        self.ql_meta_lbl
            .set_label(&format!("{} · {}", item.title, item.meta));

        let token = self.ql_gen.get().wrapping_add(1);
        self.ql_gen.set(token);
        let paths = self.paths.clone();
        let p = self.clone();
        spawn_io(
            move || {
                let bytes = clipboard_backend::decode_bytes(&paths, &item).ok()?;
                decode_pixbuf_send(&bytes, None)
            },
            move |maybe_img| {
                if p.ql_gen.get() != token || !p.is_quicklook.get() {
                    return;
                }
                if let Some(img) = maybe_img {
                    *p.ql_pixbuf.borrow_mut() = Some(img.into_pixbuf());
                    p.ql_area.queue_draw();
                }
            },
        );
    }

    fn action_edit(&self) {
        let Some(item) = self.action_targets().into_iter().next() else {
            return;
        };
        if item.kind == ClipKind::Image {
            let paths = self.paths.clone();
            let toast = self.on_toast.clone();
            spawn_io(
                move || clipboard_backend::edit_image_in_waytator(&paths, &item),
                move |res| match res {
                    Ok(msg) => toast(&msg, false),
                    Err(err) => toast(&err, true),
                },
            );
            return;
        }
        let paths = self.paths.clone();
        let p = self.clone();
        let item_r = item.clone();
        spawn_io(
            move || clipboard_backend::decode_text(&paths, &item_r),
            move |res| match res {
                Ok(text) => {
                    let chars = text.chars().count();
                    let lines = text.lines().count().max(1);
                    p.editor_meta_lbl
                        .set_label(&format!("{chars} chars · {lines} line(s)"));
                    p.editor_view.buffer().set_text(&text);
                    *p.editing_item.borrow_mut() = Some(item);
                    p.is_editing.set(true);
                    p.root_stack.set_visible_child_name("edit");
                    let ev = p.editor_view.clone();
                    glib::idle_add_local_once(move || {
                        ev.grab_focus();
                    });
                }
                Err(err) => (p.on_toast)(&err, true),
            },
        );
    }

    fn cancel_edit(&self) {
        if !self.is_editing.replace(false) {
            return;
        }
        *self.editing_item.borrow_mut() = None;
        self.root_stack.set_visible_child_name("browse");
        let ent = self.search_entry.clone();
        glib::idle_add_local_once(move || {
            ent.grab_focus();
        });
    }

    fn save_edit(&self) {
        let Some(item) = self.editing_item.borrow().clone() else {
            return;
        };
        let buf = self.editor_view.buffer();
        let (start, end) = buf.bounds();
        let new_text = buf.text(&start, &end, false).to_string();
        let paths = self.paths.clone();
        let p = self.clone();
        spawn_io(
            move || clipboard_backend::save_edited_text(&paths, &item, &new_text),
            move |res| match res {
                Ok(msg) => {
                    (p.on_toast)(&msg, false);
                    p.cancel_edit();
                    p.refresh_from_disk();
                }
                Err(err) => (p.on_toast)(&err, true),
            },
        );
    }
}

fn dock_icon_btn(glyph: &str, tooltip: &str) -> Button {
    let b = Button::with_label(glyph);
    b.add_css_class("iv2-clip-tl");
    b.set_can_focus(false);
    b.set_tooltip_text(Some(tooltip));
    b
}

fn draw_round_rect(cr: &gtk4::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let radius = r.min(w / 2.0).min(h / 2.0);
    let deg = std::f64::consts::PI / 180.0;
    cr.new_sub_path();
    cr.arc(x + w - radius, y + radius, radius, -90.0 * deg, 0.0);
    cr.arc(x + w - radius, y + h - radius, radius, 0.0, 90.0 * deg);
    cr.arc(x + radius, y + h - radius, radius, 90.0 * deg, 180.0 * deg);
    cr.arc(x + radius, y + radius, radius, 180.0 * deg, 270.0 * deg);
    cr.close_path();
}

struct DecodedImg {
    bytes: glib::Bytes,
    w: i32,
    h: i32,
    stride: i32,
    alpha: bool,
}

impl DecodedImg {
    fn into_pixbuf(self) -> Pixbuf {
        Pixbuf::from_bytes(
            &self.bytes,
            Colorspace::Rgb,
            self.alpha,
            8,
            self.w,
            self.h,
            self.stride,
        )
    }
}

fn decode_pixbuf_send(bytes: &[u8], max_size: Option<(i32, i32)>) -> Option<DecodedImg> {
    let loader = PixbufLoader::new();
    if let Some((max_w, max_h)) = max_size {
        loader.connect_size_prepared(move |l, orig_w, orig_h| {
            if orig_w <= 0 || orig_h <= 0 {
                return;
            }
            let scale = (max_w as f64 / orig_w as f64)
                .min(max_h as f64 / orig_h as f64)
                .min(1.0);
            let target_w = ((orig_w as f64 * scale).round() as i32).max(1);
            let target_h = ((orig_h as f64 * scale).round() as i32).max(1);
            l.set_size(target_w, target_h);
        });
    }
    loader.write(bytes).ok()?;
    loader.close().ok()?;
    let pb = loader.pixbuf()?;
    Some(DecodedImg {
        bytes: pb.read_pixel_bytes(),
        w: pb.width(),
        h: pb.height(),
        stride: pb.rowstride(),
        alpha: pb.has_alpha(),
    })
}

fn spawn_io<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    on_done: impl FnOnce(T) + 'static,
) {
    let (tx, rx) = async_channel::bounded::<T>(1);
    std::thread::spawn(move || {
        let _ = tx.send_blocking(work());
    });
    glib::spawn_future_local(async move {
        if let Ok(val) = rx.recv().await {
            on_done(val);
        }
    });
}
