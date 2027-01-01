use crate::island_widgets::SmoothScroll;
use crate::mpd_client::{self, BackendCommand, MpdEndpoint};
use crate::page_stack::PageStack;
use crate::search::SearchScope;
use gtk4::gdk::Texture;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Box, Button, ContentFit, DrawingArea, Entry, Label, ListBox, ListBoxRow, Orientation,
    Overlay, Picture, ScrolledWindow, SelectionMode, Stack,
};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;

const MAX_CONCURRENT_THUMBS: usize = 2;

const DEFAULT_ROW_HEIGHT: f64 = 42.0;

#[derive(Clone)]
pub struct TrackData {
    pub title: String,
    pub artist: String,
    pub duration: String,
    pub file_uri: String,
    pub is_playing: bool,
    pub queue_pos: Option<u32>,
    pub track_count: Option<usize>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
}

type SearchCallback = Rc<dyn Fn(SearchScope, String)>;

#[derive(Debug, Clone, PartialEq, Eq)]
struct RowKey {
    file_uri: String,
    queue_pos: Option<u32>,
    is_playing: bool,
    title: String,
}

impl RowKey {
    fn from_track(track: &TrackData) -> Self {
        Self {
            file_uri: track.file_uri.clone(),
            queue_pos: track.queue_pos,
            is_playing: track.is_playing,
            title: track.title.clone(),
        }
    }

    fn matches_structure(&self, other: &Self) -> bool {
        self.file_uri == other.file_uri
            && self.queue_pos == other.queue_pos
            && self.title == other.title
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpdatePlan {
    NoOp,
    UpdatePlayingOnly,
    Rebuild,
}

fn plan_queue_update(
    prev_is_search: Option<bool>,
    prev_keys: &[RowKey],
    next_is_search: bool,
    next_keys: &[RowKey],
) -> UpdatePlan {
    // Search results are ephemeral and carry extra display fields (artist, album_artist,
    // track_count) not captured in the queue RowKey, so always rebuild them.
    if next_is_search || prev_is_search != Some(false) {
        return UpdatePlan::Rebuild;
    }
    if prev_keys.len() != next_keys.len() {
        return UpdatePlan::Rebuild;
    }

    let mut playing_changed = false;
    for (prev, next) in prev_keys.iter().zip(next_keys.iter()) {
        if !prev.matches_structure(next) {
            return UpdatePlan::Rebuild;
        }
        if prev.is_playing != next.is_playing {
            playing_changed = true;
        }
    }

    if playing_changed {
        UpdatePlan::UpdatePlayingOnly
    } else {
        UpdatePlan::NoOp
    }
}

#[derive(Clone)]
enum RowAction {
    PlayQueue(u32),
    PlayNext(String),
    ClearAndPlayAlbum {
        album: String,
        album_artist: Option<String>,
    },
    CropAndLoadMaster,
    CropAndLoadPlaylist(String),
}

struct RowEntry {
    row: ListBoxRow,
    pill: Box,
    btn_next: Option<Button>,
    queue_pos: Option<u32>,
    action: RowAction,
}

pub fn parse_filter_command(text: &str) -> Option<SearchScope> {
    match text.trim().to_ascii_lowercase().as_str() {
        "/1" | "/playlist" => Some(SearchScope::Playlist),
        "/2" | "/artist" => Some(SearchScope::Artist),
        "/3" | "/album" => Some(SearchScope::Album),
        "/4" | "/title" => Some(SearchScope::Title),
        _ => None,
    }
}

pub fn queue_action_target(pos: u32, current_playing_idx: u32) -> Option<u32> {
    if pos == current_playing_idx {
        None
    } else if pos < current_playing_idx {
        Some(current_playing_idx)
    } else {
        Some(current_playing_idx.saturating_add(1))
    }
}

pub fn compute_scroll_offset(row_height: f64, first_visible_idx: u32, current_idx: u32) -> f64 {
    if !row_height.is_finite() || row_height <= 0.0 {
        return 0.0;
    }
    current_idx.saturating_sub(first_visible_idx) as f64 * row_height
}

pub fn spawn_detached_command(cmd: &str) {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return;
    }
    // Double-fork via a short-lived outer `sh` and reap it off-thread so the launched
    // client runs detached in its own process group without leaving zombies.
    match Command::new("sh")
        .args([
            "-c",
            "sh -c \"$1\" </dev/null >/dev/null 2>&1 &",
            "_",
            trimmed,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
    {
        Ok(mut child) => {
            let _ = std::thread::Builder::new()
                .name("dynamusic-reap-child".to_string())
                .spawn(move || {
                    let _ = child.wait();
                });
        }
        Err(err) => {
            eprintln!("dynamusic: failed to launch '{trimmed}': {err}");
        }
    }
}

fn send_cmd(tx: &async_channel::Sender<BackendCommand>, cmd: BackendCommand) {
    if let Err(async_channel::TrySendError::Full(_)) = tx.try_send(cmd) {
        eprintln!("dynamusic: command channel full, dropping queue command");
    }
}

fn clear_search_silently(entry: &Entry, suppress_change: &Cell<bool>) {
    suppress_change.set(true);
    entry.set_text("");
    suppress_change.set(false);
}

fn emit_search(
    on_search: &RefCell<Option<SearchCallback>>,
    notify: bool,
    scope: SearchScope,
    query: String,
) {
    if !notify {
        return;
    }
    let cb = on_search.borrow().clone();
    if let Some(cb) = cb {
        cb(scope, query);
    }
}

fn apply_filter_scope(
    scope: SearchScope,
    current_scope: &RefCell<String>,
    scope_pill: &Button,
    search_bar: &Entry,
    suppress_change: &Cell<bool>,
    body_stack: &Stack,
    on_search: &RefCell<Option<SearchCallback>>,
) {
    let tag = scope.as_tag();
    *current_scope.borrow_mut() = tag.to_string();
    scope_pill.set_label(tag);
    scope_pill.set_visible(true);
    clear_search_silently(search_bar, suppress_change);
    body_stack.set_visible_child_name("queue");
    search_bar.grab_focus();
    emit_search(on_search, true, scope, String::new());
}

fn reset_filter_scope(
    current_scope: &RefCell<String>,
    scope_pill: &Button,
    search_bar: &Entry,
    suppress_change: &Cell<bool>,
    body_stack: &Stack,
    on_search: &RefCell<Option<SearchCallback>>,
    notify: bool,
) {
    *current_scope.borrow_mut() = SearchScope::Any.as_tag().to_string();
    scope_pill.set_visible(false);
    clear_search_silently(search_bar, suppress_change);
    body_stack.set_visible_child_name("queue");
    emit_search(on_search, notify, SearchScope::Any, String::new());
}

fn submit_save_queue(
    save_entry: &Entry,
    cmd_tx: &async_channel::Sender<BackendCommand>,
    body_stack: &Stack,
    list_box: &ListBox,
) {
    let name = save_entry.text().trim().to_string();
    if !name.is_empty() {
        send_cmd(cmd_tx, BackendCommand::SaveQueue(name));
    }
    body_stack.set_visible_child_name("queue");
    list_box.grab_focus();
}

fn album_name_for_track(track: &TrackData) -> String {
    match &track.album {
        Some(a) if !a.is_empty() => a.clone(),
        _ => track.title.clone(),
    }
}

fn swatch_color_class(seed: &str) -> &'static str {
    let mut hash: u32 = 0;
    for b in seed.bytes() {
        hash = hash.wrapping_mul(31).wrapping_add(b as u32);
    }
    match hash % 4 {
        0 => "swatch-peach",
        1 => "swatch-sky",
        2 => "swatch-amber",
        _ => "swatch-lav",
    }
}

#[derive(Clone)]
struct ThumbSlot {
    file_uri: String,
    overlay: Overlay,
    pic: Picture,
    icon: Label,
    requested: Rc<Cell<bool>>,
}

#[derive(Clone)]
struct ThumbLoader {
    cfg: Rc<RefCell<Option<(MpdEndpoint, Option<PathBuf>)>>>,
    queue: Rc<RefCell<VecDeque<(u64, ThumbSlot)>>>,
    in_flight: Rc<Cell<usize>>,
    gen: Rc<Cell<u64>>,
}

impl ThumbLoader {
    fn new() -> Self {
        Self {
            cfg: Rc::new(RefCell::new(None)),
            queue: Rc::new(RefCell::new(VecDeque::new())),
            in_flight: Rc::new(Cell::new(0)),
            gen: Rc::new(Cell::new(0)),
        }
    }

    fn set_cfg(&self, ep: MpdEndpoint, music_dir: Option<PathBuf>) {
        *self.cfg.borrow_mut() = Some((ep, music_dir));
    }

    fn bump_gen(&self) -> u64 {
        let next = self.gen.get().wrapping_add(1);
        self.gen.set(next);
        self.queue.borrow_mut().clear();
        next
    }

    fn enqueue(&self, slot: ThumbSlot) {
        if slot.file_uri.is_empty() || slot.requested.replace(true) {
            return;
        }
        let g = self.gen.get();
        self.queue.borrow_mut().push_back((g, slot));
        self.pump();
    }

    fn enqueue_pinned(&self, slot: ThumbSlot, pin_gen: u64) {
        if slot.file_uri.is_empty() {
            return;
        }
        let Some((ep, music_dir)) = self.cfg.borrow().clone() else {
            return;
        };
        let uri = slot.file_uri.clone();
        let (tx, rx) = async_channel::bounded::<Option<PathBuf>>(1);
        std::thread::Builder::new()
            .name("dynamusic-qthumb-pin".to_string())
            .spawn(move || {
                let res = mpd_client::load_or_cache_thumb_40(&ep, music_dir.as_deref(), &uri);
                let _ = tx.send_blocking(res);
            })
            .ok();
        let loader_gen = self.gen.clone();
        let _ = loader_gen;
        let current_uri = slot.file_uri.clone();
        glib::spawn_future_local(async move {
            if let Ok(Some(path)) = rx.recv().await {
                let _ = pin_gen;
                if slot.file_uri != current_uri {
                    return;
                }
                if let Ok(tex) = Texture::from_filename(&path) {
                    slot.pic.set_paintable(Some(&tex));
                    slot.pic.set_visible(true);
                    slot.icon.set_visible(false);
                }
            }
        });
    }

    fn pump(&self) {
        while self.in_flight.get() < MAX_CONCURRENT_THUMBS {
            let next_item = {
                let mut q = self.queue.borrow_mut();
                q.pop_front()
            };
            let Some((job_gen, slot)) = next_item else {
                break;
            };
            if job_gen != self.gen.get() {
                continue;
            }
            let Some((ep, music_dir)) = self.cfg.borrow().clone() else {
                break;
            };
            self.in_flight.set(self.in_flight.get() + 1);
            let uri = slot.file_uri.clone();
            let (tx, rx) = async_channel::bounded::<Option<PathBuf>>(1);
            let spawn_ok = std::thread::Builder::new()
                .name("dynamusic-qthumb".to_string())
                .spawn(move || {
                    let res = mpd_client::load_or_cache_thumb_40(&ep, music_dir.as_deref(), &uri);
                    let _ = tx.send_blocking(res);
                })
                .is_ok();
            if !spawn_ok {
                self.in_flight.set(self.in_flight.get().saturating_sub(1));
                continue;
            }
            let this = self.clone();
            glib::spawn_future_local(async move {
                let res = rx.recv().await.ok().flatten();
                this.in_flight.set(this.in_flight.get().saturating_sub(1));
                if job_gen == this.gen.get() {
                    if let Some(path) = res {
                        if let Ok(tex) = Texture::from_filename(&path) {
                            slot.pic.set_paintable(Some(&tex));
                            slot.pic.set_visible(true);
                            slot.icon.set_visible(false);
                        }
                    }
                }
                this.pump();
            });
        }
    }
}

fn build_thumb_widget(seed: &str, fallback_icon: &str, file_uri: &str) -> (Overlay, ThumbSlot) {
    let overlay = Overlay::new();
    overlay.set_valign(Align::Center);
    overlay.set_halign(Align::Center);
    overlay.set_size_request(40, 40);

    let swatch = Box::new(Orientation::Vertical, 0);
    swatch.add_css_class("iv2-queue-swatch");
    swatch.add_css_class(swatch_color_class(seed));
    swatch.set_size_request(40, 40);
    swatch.set_valign(Align::Center);
    let sw_ico = Label::new(Some(fallback_icon));
    sw_ico.add_css_class("iv2-queue-swatch-ico");
    sw_ico.set_valign(Align::Center);
    sw_ico.set_halign(Align::Center);
    sw_ico.set_vexpand(true);
    swatch.append(&sw_ico);
    overlay.set_child(Some(&swatch));

    let pic_frame = Box::new(Orientation::Vertical, 0);
    pic_frame.add_css_class("iv2-queue-thumb-frame");
    pic_frame.set_overflow(gtk4::Overflow::Hidden);
    pic_frame.set_size_request(40, 40);
    pic_frame.set_halign(Align::Center);
    pic_frame.set_valign(Align::Center);
    let pic = Picture::new();
    pic.set_content_fit(ContentFit::Cover);
    pic.set_can_shrink(true);
    pic.set_size_request(40, 40);
    pic.set_visible(false);
    pic_frame.append(&pic);
    overlay.add_overlay(&pic_frame);

    let slot = ThumbSlot {
        file_uri: file_uri.to_string(),
        overlay: overlay.clone(),
        pic,
        icon: sw_ico,
        requested: Rc::new(Cell::new(false)),
    };
    (overlay, slot)
}

fn build_eq_bars_widget() -> DrawingArea {
    let da = DrawingArea::new();
    da.set_size_request(18, 16);
    da.set_valign(Align::Center);
    da.set_margin_start(6);
    da.set_draw_func(|_, cr, _w, h| {
        let pal = crate::theme::active_palette();
        cr.set_source_rgb(pal.accent.0, pal.accent.1, pal.accent.2);
        cr.set_line_width(3.0);
        cr.set_line_cap(gtk4::cairo::LineCap::Round);
        let hf = h as f64;
        for (i, frac) in [0.55_f64, 0.90, 0.65].iter().enumerate() {
            let x = 2.5 + (i as f64) * 5.8;
            let bar_h = (hf - 4.0) * frac;
            let y1 = hf - 2.0;
            let y0 = y1 - bar_h;
            cr.move_to(x, y0);
            cr.line_to(x, y1);
            let _ = cr.stroke();
        }
    });
    da
}

pub struct QueuePanel {
    pub container: Overlay,
    pub scrolled_window: ScrolledWindow,
    pub btn_back: Button,
    pub btn_rmpc: Button,
    pub search_bar: Entry,
    pub current_scope: Rc<RefCell<String>>,
    pub list_box: ListBox,
    pub current_playback_index: Rc<RefCell<u32>>,
    pub body_stack: Stack,
    pub total_queue_len: Rc<Cell<usize>>,
    pub save_count_lbl: Label,
    pub save_entry: Entry,
    pub suppress_change: Rc<Cell<bool>>,
    scope_pill: Button,
    now_playing_box: Box,
    now_title_lbl: Label,
    now_artist_lbl: Label,
    now_dur_lbl: Label,
    now_thumb_slot: ThumbSlot,
    now_swatch: Box,
    now_file_uri: RefCell<String>,
    now_pin_gen: Cell<u64>,
    clear_row: Box,
    filter_chips_row: Box,
    filter_chip_btns: Vec<(SearchScope, Button)>,
    empty_box: Box,
    empty_title: Label,
    empty_sub: Label,
    smooth_scroll: SmoothScroll,
    thumb_loader: ThumbLoader,
    thumb_slots: Rc<RefCell<Vec<ThumbSlot>>>,
    cmd_tx: async_channel::Sender<BackendCommand>,
    on_search: Rc<RefCell<Option<SearchCallback>>>,
    is_search_view: Rc<Cell<bool>>,
    drop_target: gtk4::DropTarget,
    drop_default_phase: gtk4::PropagationPhase,
    last_is_search: Cell<Option<bool>>,
    last_keys: RefCell<Vec<RowKey>>,
    row_entries: Rc<RefCell<Vec<RowEntry>>>,
}

impl QueuePanel {
    pub fn new(view_stack: PageStack, cmd_tx: async_channel::Sender<BackendCommand>) -> Self {
        let container = Overlay::new();

        let main_vbox = Box::new(Orientation::Vertical, 12);
        main_vbox.add_css_class("iv2-queue-panel");

        let current_scope = Rc::new(RefCell::new(SearchScope::Any.as_tag().to_string()));
        let current_playback_index = Rc::new(RefCell::new(0u32));
        let total_queue_len = Rc::new(Cell::new(0usize));
        let suppress_change = Rc::new(Cell::new(false));
        let on_search: Rc<RefCell<Option<SearchCallback>>> = Rc::new(RefCell::new(None));
        let is_search_view = Rc::new(Cell::new(false));
        let row_entries: Rc<RefCell<Vec<RowEntry>>> = Rc::new(RefCell::new(Vec::new()));
        let thumb_loader = ThumbLoader::new();
        let thumb_slots: Rc<RefCell<Vec<ThumbSlot>>> = Rc::new(RefCell::new(Vec::new()));

        // --- HEADER (13-music-queue-and-search.png) ---
        let header = Box::new(Orientation::Horizontal, 10);
        header.set_valign(Align::Center);

        let btn_back = Button::with_label("‹");
        btn_back.add_css_class("iv2-round-btn");
        btn_back.set_size_request(44, 44);
        btn_back.set_valign(Align::Center);
        btn_back.set_halign(Align::Start);
        btn_back.set_can_focus(false);
        btn_back.set_tooltip_text(Some("Back to Player"));

        let search_wrapper = Box::new(Orientation::Horizontal, 8);
        search_wrapper.add_css_class("queue-search-wrapper");
        search_wrapper.set_hexpand(true);
        search_wrapper.set_valign(Align::Center);

        let search_ico = Label::new(Some("󰍉"));
        search_ico.add_css_class("iv2-sub");
        search_ico.set_margin_start(6);

        let search_bar = Entry::builder()
            .placeholder_text("Search songs, albums, artists")
            .css_classes(["queue-search-input"])
            .hexpand(true)
            .valign(Align::Center)
            .build();

        let scope_pill = Button::with_label("");
        scope_pill.add_css_class("queue-scope-pill");
        scope_pill.set_visible(false);
        scope_pill.set_can_focus(false);
        scope_pill.set_valign(Align::Center);

        search_wrapper.append(&search_ico);
        search_wrapper.append(&search_bar);
        search_wrapper.append(&scope_pill);

        let search_overlay = Overlay::new();
        search_overlay.set_child(Some(&search_wrapper));
        search_overlay.set_hexpand(true);

        // Compact rmpc launcher icon tucked into the Up next header row
        let btn_rmpc = Button::with_label("󰎆");
        btn_rmpc.add_css_class("iv2-queue-rmpc-btn");
        btn_rmpc.set_can_focus(false);
        btn_rmpc.set_tooltip_text(Some("Open rmpc"));

        header.append(&btn_back);
        header.append(&search_overlay);

        // Pinned "Now playing" section (13-music-queue-and-search.png)
        let now_playing_box = Box::new(Orientation::Vertical, 6);
        now_playing_box.add_css_class("iv2-queue-now-wrap");
        now_playing_box.set_visible(false);

        let now_cap = Label::new(Some("Now playing"));
        now_cap.add_css_class("iv2-meta");
        now_cap.set_halign(Align::Start);

        let now_card_btn = Button::new();
        now_card_btn.add_css_class("iv2-queue-now-card");
        now_card_btn.set_can_focus(false);
        now_card_btn.set_tooltip_text(Some("Back to Player"));
        {
            let vs_now = view_stack.clone();
            now_card_btn.connect_clicked(move |_| {
                vs_now.set_visible_child_name("player_page");
            });
        }

        let now_hbox = Box::new(Orientation::Horizontal, 12);
        now_hbox.set_valign(Align::Center);
        let (now_thumb_overlay, now_thumb_slot) = build_thumb_widget("now", "󰝚", "");
        let now_swatch = now_thumb_overlay
            .child()
            .and_then(|c| c.downcast::<Box>().ok())
            .expect("swatch box");

        let now_meta = Box::new(Orientation::Vertical, 1);
        now_meta.set_hexpand(true);
        now_meta.set_valign(Align::Center);
        let now_title_lbl = Label::new(Some(""));
        now_title_lbl.add_css_class("queue-title");
        now_title_lbl.set_halign(Align::Start);
        now_title_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        let now_artist_lbl = Label::new(Some(""));
        now_artist_lbl.add_css_class("queue-artist");
        now_artist_lbl.set_halign(Align::Start);
        now_artist_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        now_meta.append(&now_title_lbl);
        now_meta.append(&now_artist_lbl);

        let now_dur_lbl = Label::new(Some(""));
        now_dur_lbl.add_css_class("queue-duration");
        now_dur_lbl.set_valign(Align::Center);

        let now_eq = build_eq_bars_widget();

        now_hbox.append(&now_thumb_overlay);
        now_hbox.append(&now_meta);
        now_hbox.append(&now_dur_lbl);
        now_hbox.append(&now_eq);
        now_card_btn.set_child(Some(&now_hbox));

        now_playing_box.append(&now_cap);
        now_playing_box.append(&now_card_btn);

        // Inline rounded filter chips (Songs, Albums, Artists, Playlists) while searching
        let filter_chips_row = Box::new(Orientation::Horizontal, 6);
        filter_chips_row.set_visible(false);
        let mut filter_chip_btns: Vec<(SearchScope, Button)> = Vec::new();
        for (label, scope) in [
            ("Songs", SearchScope::Title),
            ("Albums", SearchScope::Album),
            ("Artists", SearchScope::Artist),
            ("Playlists", SearchScope::Playlist),
        ] {
            let chip = Button::with_label(label);
            chip.add_css_class("iv2-chip");
            chip.add_css_class("iv2-cat-chip");
            chip.set_can_focus(false);
            filter_chips_row.append(&chip);
            filter_chip_btns.push((scope, chip));
        }

        // Section bar above Up next rows: "Up next" ... [rmpc] [Save] [Clear]
        let clear_row = Box::new(Orientation::Horizontal, 6);
        clear_row.set_valign(Align::Center);
        clear_row.set_margin_top(4);
        let up_next_lbl = Label::new(Some("Up next"));
        up_next_lbl.add_css_class("iv2-meta");
        up_next_lbl.set_halign(Align::Start);
        up_next_lbl.set_hexpand(true);
        let btn_save = Button::with_label("Save");
        btn_save.add_css_class("iv2-chip");
        btn_save.add_css_class("iv2-queue-save-btn");
        btn_save.set_can_focus(false);
        btn_save.set_tooltip_text(Some("Save queue as playlist"));
        let btn_clear = Button::with_label("Clear");
        btn_clear.add_css_class("iv2-chip");
        btn_clear.add_css_class("iv2-queue-clear-btn");
        btn_clear.set_can_focus(false);
        {
            let tx_clr = cmd_tx.clone();
            btn_clear.connect_clicked(move |_| {
                send_cmd(&tx_clr, BackendCommand::ClearQueue);
            });
        }
        clear_row.append(&up_next_lbl);
        clear_row.append(&btn_rmpc);
        clear_row.append(&btn_save);
        clear_row.append(&btn_clear);

        // Empty state (40-empty-queue.png & 41-empty-search.png)
        let empty_box = Box::new(Orientation::Vertical, 4);
        empty_box.set_halign(Align::Center);
        empty_box.set_valign(Align::Center);
        empty_box.set_vexpand(true);
        empty_box.set_visible(false);
        let empty_title = Label::new(Some("Queue is empty"));
        empty_title.add_css_class("iv2-tile-title");
        let empty_sub = Label::new(Some("Search above to add songs"));
        empty_sub.add_css_class("iv2-meta");
        empty_box.append(&empty_title);
        empty_box.append(&empty_sub);

        // --- MAIN BODY STACK (Crossfade Integration) ---
        let body_stack = Stack::new();
        body_stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
        body_stack.set_transition_duration(crate::state::STACK_CROSSFADE_MS);

        // --- INLINE FILTER GRID (COMMAND PALETTE) ---
        let filter_wrapper = Box::new(Orientation::Vertical, 0);
        filter_wrapper.set_valign(Align::Start);
        filter_wrapper.set_margin_top(12);
        filter_wrapper.set_halign(Align::Center);

        let filter_grid = gtk4::Grid::builder()
            .row_spacing(16)
            .column_spacing(16)
            .build();

        let filters = [
            ("1", "Playlist", SearchScope::Playlist),
            ("2", "Artist", SearchScope::Artist),
            ("3", "Album", SearchScope::Album),
            ("4", "Title", SearchScope::Title),
        ];

        for (i, (num, label, scope)) in filters.iter().enumerate() {
            let btn = Button::new();
            btn.add_css_class("inline-filter-btn");
            btn.set_can_focus(false);

            let hbox = Box::new(Orientation::Horizontal, 0);
            hbox.set_halign(Align::Center);

            let num_lbl = Label::new(Some(*num));
            num_lbl.add_css_class("filter-num");

            let text_lbl = Label::new(Some(*label));
            text_lbl.add_css_class("filter-text");

            hbox.append(&num_lbl);
            hbox.append(&text_lbl);
            btn.set_child(Some(&hbox));

            let scope_val = *scope;
            let scope_click = current_scope.clone();
            let pill_click = scope_pill.clone();
            let bar_click = search_bar.clone();
            let suppress_click = suppress_change.clone();
            let bs_click = body_stack.clone();
            let on_search_click = on_search.clone();

            btn.connect_clicked(move |_| {
                apply_filter_scope(
                    scope_val,
                    &scope_click,
                    &pill_click,
                    &bar_click,
                    &suppress_click,
                    &bs_click,
                    &on_search_click,
                );
            });

            let col = (i % 2) as i32;
            let row = (i / 2) as i32;
            filter_grid.attach(&btn, col, row, 1, 1);
        }
        filter_wrapper.append(&filter_grid);

        let scrolled_window = ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .hexpand(true)
            .vexpand(true)
            .build();

        // --- LIST BODY (Queue) ---
        let list_box = ListBox::new();
        list_box.set_selection_mode(SelectionMode::Single);
        list_box.set_activate_on_single_click(true);
        list_box.add_css_class("queue-list");
        scrolled_window.set_child(Some(&list_box));
        if let Some(vp) = scrolled_window
            .child()
            .and_then(|c| c.downcast::<gtk4::Viewport>().ok())
        {
            vp.set_scroll_to_focus(false);
        }
        let smooth_scroll = SmoothScroll::new(&scrolled_window, scrolled_window.vadjustment());

        // Wire lazy thumbnail loading when scrolling through the queue
        {
            let tl = thumb_loader.clone();
            let slots_ref = thumb_slots.clone();
            let lb_sc = list_box.clone();
            let sw_sc = scrolled_window.clone();
            scrolled_window.vadjustment().connect_value_changed(move |_| {
                schedule_visible_in(&sw_sc, &lb_sc, &slots_ref, &tl);
            });
        }

        let activate_row = {
            let entries_ref = row_entries.clone();
            let tx_ref = cmd_tx.clone();
            let vs_ref = view_stack.clone();
            Rc::new(move |idx: i32| {
                if idx < 0 {
                    return;
                }
                let action = entries_ref
                    .borrow()
                    .get(idx as usize)
                    .map(|e| e.action.clone());
                let Some(action) = action else {
                    return;
                };
                match action {
                    RowAction::PlayQueue(pos) => send_cmd(&tx_ref, BackendCommand::PlayQueue(pos)),
                    RowAction::PlayNext(uri) => send_cmd(&tx_ref, BackendCommand::PlayNext(uri)),
                    RowAction::ClearAndPlayAlbum {
                        album,
                        album_artist,
                    } => send_cmd(
                        &tx_ref,
                        BackendCommand::ClearAndPlayAlbum {
                            album,
                            album_artist,
                        },
                    ),
                    RowAction::CropAndLoadMaster => {
                        send_cmd(&tx_ref, BackendCommand::CropAndLoadMaster)
                    }
                    RowAction::CropAndLoadPlaylist(name) => {
                        send_cmd(&tx_ref, BackendCommand::CropAndLoadPlaylist(name))
                    }
                }
                vs_ref.set_visible_child_name("player_page");
            })
        };

        let activate_signal = activate_row.clone();
        list_box.connect_row_activated(move |_, row| {
            activate_signal(row.index());
        });

        // --- SAVE PLAYLIST UI ---
        let save_wrapper = Box::new(Orientation::Vertical, 8);
        save_wrapper.set_valign(Align::Start);
        save_wrapper.set_margin_top(12);
        save_wrapper.set_margin_start(12);
        save_wrapper.set_margin_end(12);

        let save_title = Label::new(Some("Save as Playlist"));
        save_title.add_css_class("save-title");
        save_title.set_halign(Align::Start);

        let save_count_lbl = Label::new(Some("Saving 0 tracks"));
        save_count_lbl.add_css_class("save-track-count");
        save_count_lbl.set_halign(Align::Start);

        let input_row = Box::new(Orientation::Horizontal, 8);
        input_row.set_valign(Align::Center);

        let save_entry = Entry::builder()
            .placeholder_text("Name your playlist...")
            .css_classes(["save-entry"])
            .hexpand(true)
            .build();

        let btn_cancel_save = Button::with_label("Cancel");
        btn_cancel_save.add_css_class("save-action-btn");
        btn_cancel_save.add_css_class("cancel");

        let btn_confirm_save = Button::with_label("Save");
        btn_confirm_save.add_css_class("save-action-btn");
        btn_confirm_save.add_css_class("confirm");

        input_row.append(&save_entry);
        input_row.append(&btn_cancel_save);
        input_row.append(&btn_confirm_save);

        save_wrapper.append(&save_title);
        save_wrapper.append(&save_count_lbl);
        save_wrapper.append(&input_row);

        // Actions for Save UI
        let bs_save_close = body_stack.clone();
        let lb_save_close = list_box.clone();
        btn_cancel_save.connect_clicked(move |_| {
            bs_save_close.set_visible_child_name("queue");
            lb_save_close.grab_focus();
        });

        let bs_save_confirm = body_stack.clone();
        let cmd_tx_save = cmd_tx.clone();
        let save_entry_btn = save_entry.clone();
        let lb_save_confirm = list_box.clone();
        btn_confirm_save.connect_clicked(move |_| {
            submit_save_queue(&save_entry_btn, &cmd_tx_save, &bs_save_confirm, &lb_save_confirm);
        });

        let bs_save_enter = body_stack.clone();
        let cmd_tx_enter = cmd_tx.clone();
        let lb_save_enter = list_box.clone();
        save_entry.connect_activate(move |entry| {
            submit_save_queue(entry, &cmd_tx_enter, &bs_save_enter, &lb_save_enter);
        });

        let save_key_ctrl = gtk4::EventControllerKey::new();
        let bs_save_esc = body_stack.clone();
        let lb_save_esc = list_box.clone();
        save_key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
            if keyval == gtk4::gdk::Key::Escape {
                bs_save_esc.set_visible_child_name("queue");
                lb_save_esc.grab_focus();
                return gtk4::glib::Propagation::Stop;
            }
            gtk4::glib::Propagation::Proceed
        });
        save_entry.add_controller(save_key_ctrl);

        body_stack.add_named(&scrolled_window, Some("queue"));
        body_stack.add_named(&filter_wrapper, Some("filters"));
        body_stack.add_named(&save_wrapper, Some("save"));

        // --- VIM NAVIGATION BINDINGS (j / k / Enter / Arrows) ---
        let list_key_ctrl = gtk4::EventControllerKey::new();
        let lb_vim_clone = list_box.clone();
        let activate_key = activate_row;
        list_key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
            let idx = lb_vim_clone.selected_row().map(|r| r.index()).unwrap_or(-1);
            if keyval == gtk4::gdk::Key::j || keyval == gtk4::gdk::Key::Down {
                if let Some(row) = lb_vim_clone.row_at_index(idx + 1) {
                    lb_vim_clone.select_row(Some(&row));
                    row.grab_focus();
                }
                return gtk4::glib::Propagation::Stop;
            } else if keyval == gtk4::gdk::Key::k || keyval == gtk4::gdk::Key::Up {
                if idx > 0 {
                    if let Some(row) = lb_vim_clone.row_at_index(idx - 1) {
                        lb_vim_clone.select_row(Some(&row));
                        row.grab_focus();
                    }
                }
                return gtk4::glib::Propagation::Stop;
            } else if keyval == gtk4::gdk::Key::Return || keyval == gtk4::gdk::Key::KP_Enter {
                if let Some(row) = lb_vim_clone.selected_row() {
                    activate_key(row.index());
                }
                return gtk4::glib::Propagation::Stop;
            }
            gtk4::glib::Propagation::Proceed
        });
        list_box.add_controller(list_key_ctrl);

        // --- LOGIC: TEXT CHANGES & COMMAND PARSING ---
        let bs_changed = body_stack.clone();
        let eb_changed = empty_box.clone();
        let lb_changed = list_box.clone();
        let np_changed = now_playing_box.clone();
        let fcr_changed = filter_chips_row.clone();
        let suppress_changed = suppress_change.clone();
        let scope_changed = current_scope.clone();
        let on_search_changed = on_search.clone();
        search_bar.connect_changed(move |entry| {
            if suppress_changed.get() {
                return;
            }
            let text = entry.text().to_string();
            bs_changed.set_visible_child_name("queue");
            if text.is_empty() {
                let has_rows = lb_changed.first_child().is_some();
                eb_changed.set_visible(!has_rows && !np_changed.is_visible());
                bs_changed.set_visible(has_rows);
                fcr_changed.set_visible(false);
            }
            let scope = SearchScope::from_tag(&scope_changed.borrow());
            emit_search(&on_search_changed, true, scope, text);
        });

        let scope_act = current_scope.clone();
        let pill_act = scope_pill.clone();
        let suppress_act = suppress_change.clone();
        let bs_act = body_stack.clone();
        let on_search_act = on_search.clone();
        search_bar.connect_activate(move |entry| {
            let text = entry.text().to_string();
            if let Some(scope) = parse_filter_command(&text) {
                apply_filter_scope(
                    scope,
                    &scope_act,
                    &pill_act,
                    entry,
                    &suppress_act,
                    &bs_act,
                    &on_search_act,
                );
            }
        });

        let scope_key = current_scope.clone();
        let pill_key = scope_pill.clone();
        let bar_key = search_bar.clone();
        let suppress_key = suppress_change.clone();
        let bs_key = body_stack.clone();
        let on_search_key = on_search.clone();
        let lb_for_esc = list_box.clone();
        let key_ctrl = gtk4::EventControllerKey::new();

        key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
            if keyval == gtk4::gdk::Key::Escape {
                reset_filter_scope(
                    &scope_key,
                    &pill_key,
                    &bar_key,
                    &suppress_key,
                    &bs_key,
                    &on_search_key,
                    true,
                );
                lb_for_esc.grab_focus();
                return gtk4::glib::Propagation::Stop;
            }

            if keyval == gtk4::gdk::Key::BackSpace
                && bar_key.text().is_empty()
                && pill_key.is_visible()
            {
                reset_filter_scope(
                    &scope_key,
                    &pill_key,
                    &bar_key,
                    &suppress_key,
                    &bs_key,
                    &on_search_key,
                    true,
                );
                return gtk4::glib::Propagation::Stop;
            }
            gtk4::glib::Propagation::Proceed
        });
        search_bar.add_controller(key_ctrl);

        let scope_pill_click = current_scope.clone();
        let bar_pill_click = search_bar.clone();
        let suppress_pill = suppress_change.clone();
        let bs_pill = body_stack.clone();
        let on_search_pill = on_search.clone();
        scope_pill.connect_clicked(move |btn| {
            reset_filter_scope(
                &scope_pill_click,
                btn,
                &bar_pill_click,
                &suppress_pill,
                &bs_pill,
                &on_search_pill,
                true,
            );
            bar_pill_click.grab_focus();
        });

        // --- DRAG AND DROP ---
        let drop_target =
            gtk4::DropTarget::new(gtk4::glib::Type::STRING, gtk4::gdk::DragAction::MOVE);
        let drop_default_phase = drop_target.propagation_phase();

        let lb_motion = list_box.clone();
        let search_motion = is_search_view.clone();
        drop_target.connect_motion(move |_, _, y| {
            if search_motion.get() {
                return gtk4::gdk::DragAction::empty();
            }
            let mut i = 0;
            while let Some(r) = lb_motion.row_at_index(i) {
                r.remove_css_class("drag-hover");
                i += 1;
            }
            if let Some(row) = lb_motion.row_at_y(y as i32) {
                row.add_css_class("drag-hover");
            }
            gtk4::gdk::DragAction::MOVE
        });

        let lb_leave = list_box.clone();
        drop_target.connect_leave(move |_| {
            let mut i = 0;
            while let Some(r) = lb_leave.row_at_index(i) {
                r.remove_css_class("drag-hover");
                i += 1;
            }
        });

        let lb_drop = list_box.clone();
        let cmd_tx_drop = cmd_tx.clone();
        let search_drop = is_search_view.clone();
        drop_target.connect_drop(move |_, value, _, y| {
            let mut i = 0;
            while let Some(r) = lb_drop.row_at_index(i) {
                r.remove_css_class("drag-hover");
                i += 1;
            }
            if search_drop.get() {
                return false;
            }
            if let Ok(from_pos_str) = value.get::<String>() {
                if let Ok(from_pos) = from_pos_str.parse::<u32>() {
                    if let Some(target_row) = lb_drop.row_at_y(y as i32) {
                        if let Ok(to_pos) = target_row.widget_name().to_string().parse::<u32>() {
                            if from_pos != to_pos {
                                send_cmd(&cmd_tx_drop, BackendCommand::MoveQueue(from_pos, to_pos));
                            }
                            return true;
                        }
                    }
                }
            }
            false
        });
        list_box.add_controller(drop_target.clone());

        // Wire filter chip buttons now that body_stack exists
        for &(scope_val, ref chip) in &filter_chip_btns {
            let scope_click = current_scope.clone();
            let pill_click = scope_pill.clone();
            let bar_click = search_bar.clone();
            let sup_click = suppress_change.clone();
            let bs_click = body_stack.clone();
            let on_search_click = on_search.clone();
            chip.connect_clicked(move |_| {
                let q = bar_click.text().to_string();
                let tag = scope_val.as_tag();
                *scope_click.borrow_mut() = tag.to_string();
                pill_click.set_label(tag);
                pill_click.set_visible(true);
                bs_click.set_visible_child_name("queue");
                let _ = &sup_click;
                emit_search(&on_search_click, true, scope_val, q);
            });
        }

        // Wire Save button to inline Save Playlist form
        {
            let bs_s = body_stack.clone();
            let eb_s = empty_box.clone();
            let se_s = save_entry.clone();
            let sc_s = save_count_lbl.clone();
            let tql = total_queue_len.clone();
            btn_save.connect_clicked(move |_| {
                se_s.set_text("");
                let count = tql.get();
                sc_s.set_label(&format!(
                    "Saving {} track{}",
                    count,
                    if count == 1 { "" } else { "s" }
                ));
                eb_s.set_visible(false);
                bs_s.set_visible(true);
                bs_s.set_visible_child_name("save");
                se_s.grab_focus();
            });
        }

        main_vbox.append(&header);
        main_vbox.append(&filter_chips_row);
        main_vbox.append(&now_playing_box);
        main_vbox.append(&clear_row);
        main_vbox.append(&empty_box);
        main_vbox.append(&body_stack);
        container.set_child(Some(&main_vbox));

        Self {
            container,
            scrolled_window,
            btn_back,
            btn_rmpc,
            search_bar,
            current_scope,
            list_box,
            current_playback_index,
            body_stack,
            total_queue_len,
            save_count_lbl,
            save_entry,
            suppress_change,
            scope_pill,
            now_playing_box,
            now_title_lbl,
            now_artist_lbl,
            now_dur_lbl,
            now_thumb_slot,
            now_swatch,
            now_file_uri: RefCell::new(String::new()),
            now_pin_gen: Cell::new(0),
            clear_row,
            filter_chips_row,
            filter_chip_btns,
            empty_box,
            empty_title,
            empty_sub,
            smooth_scroll,
            thumb_loader,
            thumb_slots,
            cmd_tx,
            on_search,
            is_search_view,
            drop_target,
            drop_default_phase,
            last_is_search: Cell::new(None),
            last_keys: RefCell::new(Vec::new()),
            row_entries,
        }
    }

    pub fn set_art_config(&self, ep: MpdEndpoint, music_dir: Option<PathBuf>) {
        self.thumb_loader.set_cfg(ep, music_dir);
    }

    pub fn schedule_visible_thumbs(&self) {
        let sw = self.scrolled_window.clone();
        let lb = self.list_box.clone();
        let slots = self.thumb_slots.clone();
        let tl = self.thumb_loader.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(60), move || {
            schedule_visible_in(&sw, &lb, &slots, &tl);
        });
    }

    pub fn set_on_search(&self, cb: impl Fn(SearchScope, String) + 'static) {
        *self.on_search.borrow_mut() = Some(Rc::new(cb));
    }

    pub fn bind_music_client(&self, cmd: String, on_collapse: impl Fn() + 'static) {
        if !cmd.trim().is_empty() {
            self.btn_rmpc.set_tooltip_text(Some(&format!("Launch {cmd}")));
        }
        self.btn_rmpc.connect_clicked(move |_| {
            spawn_detached_command(&cmd);
            on_collapse();
        });
    }

    pub fn clear_search(&self) {
        reset_filter_scope(
            &self.current_scope,
            &self.scope_pill,
            &self.search_bar,
            &self.suppress_change,
            &self.body_stack,
            &self.on_search,
            false,
        );
    }

    pub fn clear_ephemeral_rows(&self) {
        if !self.is_search_view.get() {
            return;
        }
        self.thumb_loader.bump_gen();
        self.thumb_slots.borrow_mut().clear();
        while let Some(child) = self.list_box.first_child() {
            self.list_box.remove(&child);
        }
        self.row_entries.borrow_mut().clear();
        self.last_keys.borrow_mut().clear();
        self.last_is_search.set(None);
        self.is_search_view.set(false);
        self.set_drop_enabled(true);
    }

    pub fn scroll_to_current(&self, _first_visible_idx: u32, _current_idx: u32) {
        self.smooth_scroll.snap(0.0);
        self.schedule_visible_thumbs();
    }

    pub fn show_save_ui(&self) {
        self.save_entry.set_text("");
        let count = self.total_queue_len.get();
        self.save_count_lbl.set_label(&format!(
            "Saving {} track{}",
            count,
            if count == 1 { "" } else { "s" }
        ));
        self.empty_box.set_visible(false);
        self.body_stack.set_visible(true);
        self.body_stack.set_visible_child_name("save");
        self.save_entry.grab_focus();
    }

    fn set_drop_enabled(&self, enabled: bool) {
        if enabled {
            self.drop_target.set_actions(gtk4::gdk::DragAction::MOVE);
            self.drop_target.set_propagation_phase(self.drop_default_phase);
        } else {
            self.drop_target.set_actions(gtk4::gdk::DragAction::empty());
            self.drop_target
                .set_propagation_phase(gtk4::PropagationPhase::None);
        }
    }

    pub fn update(&self, tracks: Vec<TrackData>, is_search: bool, total_len: usize) {
        if !is_search {
            self.total_queue_len.set(total_len);
        }

        self.is_search_view.set(is_search);
        self.set_drop_enabled(!is_search);

        let scope_str = self.current_scope.borrow().clone();
        let curr_idx = *self.current_playback_index.borrow();

        // Update pinned "Now playing" card and show only upcoming tracks in "Up next".
        let (now_track, display_tracks): (Option<TrackData>, Vec<TrackData>) = if !is_search {
            let mut np = None;
            let mut rest = Vec::with_capacity(tracks.len());
            let mut found_playing = false;
            for t in &tracks {
                if !found_playing && t.is_playing {
                    np = Some(t.clone());
                    found_playing = true;
                } else if found_playing {
                    rest.push(t.clone());
                }
            }
            if found_playing {
                (np, rest)
            } else {
                (None, tracks)
            }
        } else {
            (None, tracks)
        };

        if let Some(ref np) = now_track {
            self.now_playing_box.set_visible(true);
            self.now_title_lbl.set_label(&np.title);
            self.now_artist_lbl.set_label(&np.artist);
            self.now_dur_lbl.set_label(&np.duration);
            if *self.now_file_uri.borrow() != np.file_uri {
                *self.now_file_uri.borrow_mut() = np.file_uri.clone();
                let next_pg = self.now_pin_gen.get().wrapping_add(1);
                self.now_pin_gen.set(next_pg);
                for cls in ["swatch-peach", "swatch-sky", "swatch-amber", "swatch-lav"] {
                    self.now_swatch.remove_css_class(cls);
                }
                self.now_swatch.add_css_class(swatch_color_class(&np.artist));
                self.now_thumb_slot.pic.set_visible(false);
                self.now_thumb_slot.icon.set_visible(true);
                let mut slot = self.now_thumb_slot.clone();
                slot.file_uri = np.file_uri.clone();
                self.thumb_loader.enqueue_pinned(slot, next_pg);
            }
        } else {
            self.now_playing_box.set_visible(false);
        }

        let next_keys: Vec<RowKey> = display_tracks.iter().map(RowKey::from_track).collect();

        let plan = {
            let prev_keys = self.last_keys.borrow();
            plan_queue_update(self.last_is_search.get(), &prev_keys, is_search, &next_keys)
        };

        match plan {
            UpdatePlan::NoOp => return,
            UpdatePlan::UpdatePlayingOnly => {
                let entries = self.row_entries.borrow();
                for (entry, track) in entries.iter().zip(display_tracks.iter()) {
                    if track.is_playing {
                        entry.row.add_css_class("playing-row");
                        entry.pill.add_css_class("active");
                    } else {
                        entry.row.remove_css_class("playing-row");
                        entry.pill.remove_css_class("active");
                    }
                    if !is_search {
                        if let (Some(btn_next), Some(pos)) = (&entry.btn_next, entry.queue_pos) {
                            btn_next.set_sensitive(queue_action_target(pos, curr_idx).is_some());
                        }
                    }
                }
                *self.last_keys.borrow_mut() = next_keys;
                return;
            }
            UpdatePlan::Rebuild => {}
        }

        let adj = self.scrolled_window.vadjustment();
        let current_scroll = adj.value();
        let prev_was_search = self.last_is_search.get();

        self.thumb_loader.bump_gen();
        self.thumb_slots.borrow_mut().clear();
        while let Some(child) = self.list_box.first_child() {
            self.list_box.remove(&child);
        }
        self.row_entries.borrow_mut().clear();

        let is_empty_list = display_tracks.is_empty();
        let has_anything = !is_empty_list || now_track.is_some();
        self.filter_chips_row.set_visible(is_search);
        self.clear_row.set_visible(!is_search && !is_empty_list);
        self.empty_box.set_visible(!has_anything);
        self.body_stack.set_visible(!is_empty_list);
        if is_search {
            for (sc, btn) in &self.filter_chip_btns {
                if sc.as_tag() == scope_str {
                    btn.add_css_class("active");
                } else {
                    btn.remove_css_class("active");
                }
            }
        }
        if !has_anything {
            if is_search {
                self.empty_title.set_label("No results");
                self.empty_sub.set_label("Try a different word");
            } else {
                self.empty_title.set_label("Queue is empty");
                self.empty_sub.set_label("Search above to add songs");
            }
        }

        for track in display_tracks {
            self.add_row(track, is_search, curr_idx, &scope_str);
        }

        self.last_is_search.set(Some(is_search));
        *self.last_keys.borrow_mut() = next_keys;

        if current_scroll > 0.0 && !is_search && prev_was_search == Some(false) {
            let adj_clone = adj.clone();
            gtk4::glib::timeout_add_local_once(std::time::Duration::from_millis(10), move || {
                adj_clone.set_value(current_scroll);
            });
        }
        self.schedule_visible_thumbs();
    }

    fn add_row(&self, track: TrackData, is_search: bool, current_playing_idx: u32, scope: &str) {
        let is_album_scope = is_search && scope == SearchScope::Album.as_tag();
        let is_playlist_scope = is_search && scope == SearchScope::Playlist.as_tag();

        let row = ListBoxRow::new();
        row.add_css_class("queue-row");
        if track.is_playing {
            row.add_css_class("playing-row");
        }

        if !is_search {
            if let Some(pos) = track.queue_pos {
                row.set_widget_name(&pos.to_string());
                let drag_source = gtk4::DragSource::new();
                drag_source.set_actions(gtk4::gdk::DragAction::MOVE);
                drag_source.connect_prepare(move |_, _, _| {
                    Some(gtk4::gdk::ContentProvider::for_value(
                        &pos.to_string().to_value(),
                    ))
                });
                row.add_controller(drag_source);
            }
        }

        let hbox = Box::new(Orientation::Horizontal, 12);
        hbox.set_margin_start(8);
        hbox.set_margin_end(8);
        hbox.set_margin_top(6);
        hbox.set_margin_bottom(6);

        // Rounded 40x40 album-art thumbnail with pastel swatch fallback (13-music-queue-and-search.png)
        let fallback_ico = if is_album_scope {
            "󰀥"
        } else if is_playlist_scope {
            "󰲸"
        } else {
            "󰝚"
        };
        let uri_for_thumb = if is_playlist_scope {
            ""
        } else {
            track.file_uri.as_str()
        };
        let (swatch, thumb_slot) = build_thumb_widget(&track.artist, fallback_ico, uri_for_thumb);
        if !uri_for_thumb.is_empty() {
            self.thumb_slots.borrow_mut().push(thumb_slot);
        }

        let pill = Box::new(Orientation::Vertical, 0);
        pill.set_size_request(3, 18);
        pill.set_valign(Align::Center);
        pill.add_css_class("queue-pill");
        pill.set_visible(false);
        if track.is_playing {
            pill.add_css_class("active");
        }

        let text_vbox = Box::new(Orientation::Vertical, 0);
        text_vbox.set_valign(Align::Center);
        text_vbox.set_hexpand(true);

        let title_lbl = Label::new(Some(&track.title));
        title_lbl.add_css_class("queue-title");
        title_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        title_lbl.set_halign(Align::Start);

        let artist_lbl = Label::new(Some(&track.artist));
        artist_lbl.add_css_class("queue-artist");
        artist_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        artist_lbl.set_halign(Align::Start);

        text_vbox.append(&title_lbl);
        text_vbox.append(&artist_lbl);

        let action_box = Box::new(Orientation::Horizontal, 8);
        action_box.add_css_class("row-actions");

        let cmd_tx_clone = self.cmd_tx.clone();
        let curr_idx_ref = self.current_playback_index.clone();
        let mut queue_btn_next: Option<Button> = None;

        let action = if is_search {
            if is_album_scope {
                RowAction::ClearAndPlayAlbum {
                    album: album_name_for_track(&track),
                    album_artist: track.album_artist.clone(),
                }
            } else if is_playlist_scope {
                if track.file_uri == "master" {
                    RowAction::CropAndLoadMaster
                } else {
                    RowAction::CropAndLoadPlaylist(track.title.clone())
                }
            } else {
                RowAction::PlayNext(track.file_uri.clone())
            }
        } else if let Some(pos) = track.queue_pos {
            RowAction::PlayQueue(pos)
        } else {
            RowAction::PlayNext(track.file_uri.clone())
        };

        if is_search {
            if is_album_scope {
                let album_name = album_name_for_track(&track);
                let album_artist = track.album_artist.clone();

                let btn_next = Button::with_label("");
                btn_next.add_css_class("row-action-btn");
                btn_next.set_can_focus(false);
                let tx_next = cmd_tx_clone.clone();
                let a_name_next = album_name.clone();
                let a_artist_next = album_artist.clone();
                btn_next.connect_clicked(move |_| {
                    send_cmd(
                        &tx_next,
                        BackendCommand::InsertAlbumNext {
                            album: a_name_next.clone(),
                            album_artist: a_artist_next.clone(),
                        },
                    );
                });

                let btn_add = Button::with_label("󰐒");
                btn_add.add_css_class("row-action-btn");
                btn_add.add_css_class("add-btn");
                btn_add.set_can_focus(false);
                let tx_add = cmd_tx_clone;
                btn_add.connect_clicked(move |_| {
                    send_cmd(
                        &tx_add,
                        BackendCommand::AppendAlbumEnd {
                            album: album_name.clone(),
                            album_artist: album_artist.clone(),
                        },
                    );
                });

                action_box.append(&btn_next);
                action_box.append(&btn_add);
            } else if !is_playlist_scope {
                let btn_next = Button::with_label("");
                btn_next.add_css_class("row-action-btn");
                btn_next.set_can_focus(false);
                let u_next = track.file_uri.clone();
                let tx_next = cmd_tx_clone.clone();
                let idx_next = curr_idx_ref.clone();
                btn_next.connect_clicked(move |_| {
                    let target = idx_next.borrow().saturating_add(1);
                    send_cmd(&tx_next, BackendCommand::SmartInsert(u_next.clone(), target));
                });

                let btn_add = Button::with_label("󰐒");
                btn_add.add_css_class("row-action-btn");
                btn_add.add_css_class("add-btn");
                btn_add.set_can_focus(false);
                let u_add = track.file_uri.clone();
                let tx_add = cmd_tx_clone;
                let idx_add = curr_idx_ref;
                btn_add.connect_clicked(move |_| {
                    let target = idx_add.borrow().saturating_add(26);
                    send_cmd(&tx_add, BackendCommand::SmartInsert(u_add.clone(), target));
                });

                action_box.append(&btn_next);
                action_box.append(&btn_add);
            }
        } else {
            let btn_next = Button::with_label("");
            btn_next.add_css_class("row-action-btn");
            btn_next.set_can_focus(false);
            if let Some(pos) = track.queue_pos {
                btn_next.set_sensitive(queue_action_target(pos, current_playing_idx).is_some());
                let tx_n = cmd_tx_clone.clone();
                let idx_n = curr_idx_ref;
                btn_next.connect_clicked(move |_| {
                    let curr = *idx_n.borrow();
                    if let Some(target) = queue_action_target(pos, curr) {
                        send_cmd(&tx_n, BackendCommand::MoveQueue(pos, target));
                    }
                });
            }

            let btn_trash = Button::with_label("󰧧");
            btn_trash.add_css_class("row-action-btn");
            btn_trash.add_css_class("trash-btn");
            btn_trash.set_can_focus(false);
            if let Some(pos) = track.queue_pos {
                let tx_d = cmd_tx_clone;
                btn_trash.connect_clicked(move |_| {
                    send_cmd(&tx_d, BackendCommand::DeleteQueue(pos));
                });
            }

            queue_btn_next = Some(btn_next.clone());
            action_box.append(&btn_next);
            action_box.append(&btn_trash);
        }

        let duration_str = if is_album_scope {
            format!("{} Tracks", track.track_count.unwrap_or(0))
        } else {
            track.duration.clone()
        };
        let duration_lbl = Label::new(Some(&duration_str));
        duration_lbl.add_css_class("queue-duration");
        duration_lbl.set_valign(Align::Center);

        let tail_glyph = if track.is_playing {
            let eq = Label::new(Some("󰝚"));
            eq.add_css_class("iv2-queue-playing-ico");
            eq.set_valign(Align::Center);
            Some(eq)
        } else if !is_search {
            let grip = Label::new(Some("≡"));
            grip.add_css_class("iv2-queue-grip");
            grip.set_valign(Align::Center);
            Some(grip)
        } else {
            None
        };

        hbox.append(&pill);
        hbox.append(&swatch);
        hbox.append(&text_vbox);
        hbox.append(&action_box);
        hbox.append(&duration_lbl);
        if let Some(tg) = tail_glyph {
            hbox.append(&tg);
        }
        row.set_child(Some(&hbox));

        self.row_entries.borrow_mut().push(RowEntry {
            row: row.clone(),
            pill,
            btn_next: queue_btn_next,
            queue_pos: track.queue_pos,
            action,
        });
        self.list_box.append(&row);
    }
}

fn schedule_visible_in(
    sw: &ScrolledWindow,
    list_box: &ListBox,
    slots: &RefCell<Vec<ThumbSlot>>,
    loader: &ThumbLoader,
) {
    let adj = sw.vadjustment();
    let view_top = (adj.value() - 120.0).max(0.0);
    let page = adj.page_size().max(320.0);
    let view_bot = adj.value() + page + 160.0;
    let borrowed = slots.borrow();
    for (idx, slot) in borrowed.iter().enumerate() {
        if slot.requested.get() || slot.file_uri.is_empty() {
            continue;
        }
        let in_view = match slot.overlay.compute_bounds(list_box) {
            Some(b) if b.height() > 0.0 => {
                let top = b.y() as f64;
                let bot = top + b.height() as f64;
                bot >= view_top && top <= view_bot
            }
            _ => idx < 12,
        };
        if in_view {
            loader.enqueue(slot.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_filter_command_supports_numbers_and_names() {
        assert_eq!(parse_filter_command("/1"), Some(SearchScope::Playlist));
        assert_eq!(parse_filter_command("/playlist"), Some(SearchScope::Playlist));
        assert_eq!(parse_filter_command("/2"), Some(SearchScope::Artist));
        assert_eq!(parse_filter_command("/ARTIST"), Some(SearchScope::Artist));
        assert_eq!(parse_filter_command("/3"), Some(SearchScope::Album));
        assert_eq!(parse_filter_command("/album"), Some(SearchScope::Album));
        assert_eq!(parse_filter_command("/4"), Some(SearchScope::Title));
        assert_eq!(parse_filter_command("/title"), Some(SearchScope::Title));
        assert_eq!(parse_filter_command("/unknown"), None);
    }

    #[test]
    fn test_queue_action_target_never_moves_playing_track() {
        assert_eq!(queue_action_target(5, 5), None);
        assert_eq!(queue_action_target(2, 5), Some(5));
        assert_eq!(queue_action_target(8, 5), Some(6));
    }

    #[test]
    fn test_compute_scroll_offset_handles_start_of_queue() {
        assert_eq!(compute_scroll_offset(42.0, 0, 0), 0.0);
        assert_eq!(compute_scroll_offset(42.0, 0, 2), 84.0);
        assert_eq!(compute_scroll_offset(42.0, 10, 13), 126.0);
    }

    #[test]
    fn test_plan_queue_update_incremental_decisions() {
        let k = |uri: &str, pos: Option<u32>, playing: bool, title: &str| RowKey {
            file_uri: uri.to_string(),
            queue_pos: pos,
            is_playing: playing,
            title: title.to_string(),
        };

        let base = vec![k("a.flac", Some(0), true, "A"), k("b.flac", Some(1), false, "B")];
        let moved_active = vec![k("a.flac", Some(0), false, "A"), k("b.flac", Some(1), true, "B")];
        let renamed = vec![k("a.flac", Some(0), true, "A2"), k("b.flac", Some(1), false, "B")];

        assert_eq!(
            plan_queue_update(Some(false), &base, false, &base),
            UpdatePlan::NoOp
        );
        assert_eq!(
            plan_queue_update(Some(false), &base, false, &moved_active),
            UpdatePlan::UpdatePlayingOnly
        );
        assert_eq!(
            plan_queue_update(Some(false), &base, false, &renamed),
            UpdatePlan::Rebuild
        );
        assert_eq!(
            plan_queue_update(Some(false), &base, true, &base),
            UpdatePlan::Rebuild
        );
        assert_eq!(
            plan_queue_update(Some(true), &base, true, &base),
            UpdatePlan::Rebuild
        );
        assert_eq!(
            plan_queue_update(Some(true), &base, false, &base),
            UpdatePlan::Rebuild
        );
        assert_eq!(
            plan_queue_update(None, &[], false, &base),
            UpdatePlan::Rebuild
        );
    }

    #[test]
    fn test_compute_scroll_offset_rejects_invalid_row_height_and_underflow() {
        assert_eq!(compute_scroll_offset(0.0, 0, 5), 0.0);
        assert_eq!(compute_scroll_offset(-10.0, 0, 5), 0.0);
        assert_eq!(compute_scroll_offset(f64::NAN, 0, 5), 0.0);
        assert_eq!(compute_scroll_offset(42.0, 10, 3), 0.0);
    }

    #[test]
    fn test_emit_search_respects_notify_flag_and_fires_once() {
        let calls: Rc<RefCell<Vec<(SearchScope, String)>>> = Rc::new(RefCell::new(Vec::new()));
        let on_search: Rc<RefCell<Option<SearchCallback>>> = Rc::new(RefCell::new(None));
        let calls_cb = calls.clone();
        let on_search_cb = on_search.clone();
        *on_search.borrow_mut() = Some(Rc::new(move |scope, query| {
            // Confirm RefCell borrow on `on_search` is dropped before invoking callback.
            assert!(on_search_cb.try_borrow_mut().is_ok());
            calls_cb.borrow_mut().push((scope, query));
        }));

        emit_search(&on_search, false, SearchScope::Any, String::new());
        assert!(calls.borrow().is_empty());

        emit_search(&on_search, true, SearchScope::Any, String::new());
        assert_eq!(*calls.borrow(), vec![(SearchScope::Any, String::new())]);
    }
}
