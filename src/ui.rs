use crate::config;
use crate::island_morph::IslandMorph;
use crate::island_pill::IslandPill;
use crate::notif_banner::NotifBanner;
use crate::page_stack::PageStack;
use crate::state::Room;
use crate::toast::ToastBanner;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Application, ApplicationWindow, Box, Button, ContentFit, CssProvider, DrawingArea,
    Label, Orientation, Overlay, Picture, Stack, StackTransitionType,
};
use gtk4_layer_shell::{Edge, Layer, LayerShell};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

const CSS_RELOAD_DEBOUNCE: Duration = Duration::from_millis(40);

#[derive(Clone)]
pub struct AppWidgets {
    pub window: ApplicationWindow,
    pub strut_window: ApplicationWindow,
    pub bg_catcher: Box,
    pub morph_box: IslandMorph,
    pub main_container: Box,
    #[allow(dead_code)]
    pub room_tabs: Box,
    pub music_tab_btn: Button,
    pub actions_tab_btn: Button,
    pub clip_tab_btn: Button,
    pub drop_tab_btn: Button,
    pub drop_badge_btn: Button,
    pub rec_pill_box: Box,
    pub rec_timer_label: Label,
    pub rec_pill_stop_btn: Button,
    pub island_pill: IslandPill,
    pub notif_banner: NotifBanner,
    pub room_stack: PageStack,
    pub content_stack: Stack,
    pub view_stack: PageStack,
    pub toast: ToastBanner,
    pub css_provider: CssProvider,
    // Held on AppWidgets solely to keep the FileMonitor alive for hot-reload.
    #[allow(dead_code)]
    pub css_monitor: Option<gio::FileMonitor>,
    pub style_path: PathBuf,

    pub idle_view: Label,
    pub playing_view: Box,
    pub paused_view: Box,
    pub mini_title: Label,
    pub paused_title: Label,
    pub playing_vis_area: DrawingArea,
    pub paused_vis_area: DrawingArea,

    pub art_volume_overlay: Overlay,
    pub large_art_stack: Stack,
    pub art_pic_a: Picture,
    pub art_pic_b: Picture,
    pub volume_ring_area: DrawingArea,

    pub title_label: Label,
    pub artist_label: Label,
    pub album_label: Label,
    pub time_elapsed: Label,
    pub time_total: Label,
    pub progress_area: DrawingArea,

    pub btn_play: Button,
    pub btn_shuffle: Button,
    pub btn_repeat: Button,
    pub btn_prev: Button,
    pub btn_next: Button,
    pub shuffle_stack: Stack,
    pub repeat_stack: Stack,

    pub queue_btn: Button,
    pub lyrics_btn: Button,
    pub med_card: Box,
}

pub fn load_css_with_watch(style_path: &Path) -> (CssProvider, Option<gio::FileMonitor>) {
    let css_provider = CssProvider::new();

    if style_path.exists() {
        css_provider.load_from_path(style_path);
    } else {
        css_provider.load_from_data(include_str!("style.css"));
    }

    if let Some(display) = gtk4::gdk::Display::default() {
        gtk4::style_context_add_provider_for_display(
            &display,
            &css_provider,
            gtk4::STYLE_PROVIDER_PRIORITY_USER + 100,
        );
    }

    let file = gio::File::for_path(style_path);
    let css_monitor = match file.monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) {
        Ok(monitor) => {
            let reload_token = Rc::new(Cell::new(0_u64));
            let provider_ref = css_provider.clone();
            let watched_path = style_path.to_path_buf();
            monitor.connect_changed(move |_, _, _, event| {
                if !matches!(
                    event,
                    gio::FileMonitorEvent::Changed
                        | gio::FileMonitorEvent::ChangesDoneHint
                        | gio::FileMonitorEvent::Created
                        | gio::FileMonitorEvent::Renamed
                        | gio::FileMonitorEvent::MovedIn
                ) {
                    return;
                }

                let token = reload_token.get().wrapping_add(1);
                reload_token.set(token);
                let token_ref = reload_token.clone();
                let provider = provider_ref.clone();
                let path = watched_path.clone();
                glib::timeout_add_local_once(CSS_RELOAD_DEBOUNCE, move || {
                    if token_ref.get() != token {
                        return;
                    }
                    if path.exists() {
                        provider.load_from_path(&path);
                    }
                });
            });

            Some(monitor)
        }
        Err(err) => {
            eprintln!(
                "dynamusic: failed to watch style file {}: {}",
                style_path.display(),
                err
            );
            None
        }
    };

    (css_provider, css_monitor)
}

fn build_art_picture_slot() -> (Box, Picture) {
    let frame = Box::new(Orientation::Vertical, 0);
    frame.add_css_class("album-art-frame");
    frame.set_size_request(136, 136);
    frame.set_halign(Align::Center);
    frame.set_valign(Align::Center);
    frame.set_overflow(gtk4::Overflow::Hidden);

    let spacer = Box::new(Orientation::Vertical, 0);
    spacer.set_size_request(136, 136);

    let pic = Picture::new();
    pic.set_content_fit(ContentFit::Cover);
    pic.set_can_shrink(true);
    pic.set_halign(Align::Fill);
    pic.set_valign(Align::Fill);
    pic.set_hexpand(true);
    pic.set_vexpand(true);

    let overlay = Overlay::new();
    overlay.set_halign(Align::Center);
    overlay.set_valign(Align::Center);
    overlay.set_child(Some(&spacer));
    overlay.add_overlay(&pic);
    overlay.set_measure_overlay(&pic, false);

    frame.append(&overlay);

    (frame, pic)
}

pub fn build(app: &Application) -> AppWidgets {
    let style_path = config::ensure_style_file(
        &config::style_path(),
        &config::legacy_style_path(),
        include_str!("style.css"),
    );
    let (css_provider, css_monitor) = load_css_with_watch(&style_path);

    let window = ApplicationWindow::builder()
        .application(app)
        .title("Dynamic Island")
        .build();

    window.init_layer_shell();
    window.set_namespace(Some("control_center"));
    window.set_layer(Layer::Top);
    window.set_exclusive_zone(-1);
    window.set_keyboard_mode(gtk4_layer_shell::KeyboardMode::OnDemand);
    // Keep layer-shell anchored to all 4 edges at all times so SwayFX never
    // flashes at x=0 or vanishes for a frame when opening/closing cards.
    // Click-through when collapsed is enforced via wl_surface input region.
    window.set_anchor(Edge::Top, true);
    window.set_anchor(Edge::Bottom, true);
    window.set_anchor(Edge::Left, true);
    window.set_anchor(Edge::Right, true);

    // Keep layer-shell top margin at 0 so CSS `margin-top` on #morph_box controls spacing.
    window.set_margin(Edge::Top, 0);

    // Invisible click-through strut window that reserves the top half of the
    // idle pill (`22px` + Sway's normal `8px` gap = `y=30`) on all workspaces
    // (including newly created ones) and automatically frees it on hide/exit.
    let strut_window = ApplicationWindow::builder()
        .application(app)
        .title("Dynamic Island Strut")
        .build();
    strut_window.init_layer_shell();
    strut_window.set_namespace(Some("control_center_strut"));
    strut_window.set_layer(Layer::Bottom);
    strut_window.set_keyboard_mode(gtk4_layer_shell::KeyboardMode::None);
    strut_window.set_anchor(Edge::Top, true);
    strut_window.set_anchor(Edge::Left, true);
    strut_window.set_anchor(Edge::Right, true);
    strut_window.set_exclusive_zone(22);
    strut_window.set_default_size(1, 22);
    strut_window.set_size_request(-1, 22);
    strut_window.set_resizable(false);
    strut_window.set_can_target(false);
    strut_window.set_can_focus(false);
    strut_window.connect_realize(|w| {
        if let Some(surface) = w.surface() {
            let empty = gtk4::cairo::Region::create();
            surface.set_input_region(Some(&empty));
        }
    });
    strut_window.connect_map(|w| {
        if let Some(surface) = w.surface() {
            let empty = gtk4::cairo::Region::create();
            surface.set_input_region(Some(&empty));
        }
    });
    // A 1×1 near-transparent pixel forces GSK Cairo to attach a real Wayland
    // buffer; without a committed buffer, Sway ignores `exclusive_zone`.
    let strut_area = DrawingArea::new();
    strut_area.set_content_width(1);
    strut_area.set_content_height(22);
    strut_area.set_hexpand(true);
    strut_area.set_can_target(false);
    strut_area.set_draw_func(|_, cr, _w, _h| {
        cr.set_source_rgba(0.0, 0.0, 0.0, 1.0 / 255.0);
        cr.rectangle(0.0, 0.0, 1.0, 1.0);
        let _ = cr.fill();
    });
    strut_window.set_child(Some(&strut_area));

    let bg_catcher = Box::new(Orientation::Vertical, 0);
    bg_catcher.set_widget_name("bg_catcher");

    let layout_box = Box::new(Orientation::Vertical, 0);
    layout_box.set_halign(Align::Center);
    layout_box.set_valign(Align::Start);

    let morph_box = IslandMorph::new();
    morph_box.set_halign(Align::Center);
    morph_box.set_valign(Align::Start);

    let content_stack = Stack::new();
    content_stack.set_transition_type(StackTransitionType::None);
    content_stack.set_hhomogeneous(false);
    content_stack.set_vhomogeneous(false);
    content_stack.set_valign(Align::Start);
    content_stack.set_halign(Align::Fill);
    content_stack.set_hexpand(true);
    content_stack.set_size_request(-1, 25);

    // --- IDLE STATE ---
    let idle_view = Label::new(Some("󰣇"));
    idle_view.add_css_class("arch-logo");
    idle_view.set_halign(Align::Center);
    idle_view.set_valign(Align::Center);
    idle_view.set_hexpand(true);
    idle_view.set_vexpand(true);

    // --- PLAYING STATE ---
    let playing_view = Box::new(Orientation::Horizontal, 0);
    playing_view.set_halign(Align::Fill);
    playing_view.set_valign(Align::Fill);
    playing_view.add_css_class("music-view");

    let mini_title = Label::new(Some("Not Playing"));
    mini_title.add_css_class("mini-song-title");
    mini_title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    mini_title.set_max_width_chars(16);
    mini_title.set_hexpand(true);
    mini_title.set_halign(Align::Start);
    mini_title.set_valign(Align::Center);

    let visualizer_box = Box::new(Orientation::Horizontal, 0);
    visualizer_box.set_halign(Align::End);
    visualizer_box.set_valign(Align::Center);
    visualizer_box.add_css_class("mini-visualizer");

    let playing_vis_area = DrawingArea::new();
    playing_vis_area.set_size_request(45, 15);
    visualizer_box.append(&playing_vis_area);

    playing_view.append(&mini_title);
    playing_view.append(&visualizer_box);

    // --- PAUSED STATE ---
    let paused_view = Box::new(Orientation::Horizontal, 0);
    paused_view.set_halign(Align::Fill);
    paused_view.set_valign(Align::Fill);
    paused_view.add_css_class("music-view");

    let paused_title = Label::new(Some("Not Playing"));
    paused_title.add_css_class("mini-song-title");
    paused_title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    paused_title.set_max_width_chars(16);
    paused_title.set_hexpand(true);
    paused_title.set_halign(Align::Start);
    paused_title.set_valign(Align::Center);

    let dots_box = Box::new(Orientation::Horizontal, 0);
    dots_box.set_halign(Align::End);
    dots_box.set_valign(Align::Center);
    dots_box.add_css_class("mini-visualizer");

    let paused_vis_area = DrawingArea::new();
    paused_vis_area.set_size_request(45, 15);
    dots_box.append(&paused_vis_area);

    paused_view.append(&paused_title);
    paused_view.append(&dots_box);

    content_stack.add_named(&idle_view, Some("idle"));
    content_stack.add_named(&playing_view, Some("playing"));
    content_stack.add_named(&paused_view, Some("paused"));
    content_stack.set_visible_child_name("idle");

    // --- CONTROL CENTER UI ---
    let main_container = Box::new(Orientation::Vertical, 0);
    main_container.set_widget_name("main_container");
    main_container.set_can_target(false);

    let room_tabs = Box::new(Orientation::Horizontal, 4);
    room_tabs.add_css_class("room-tabs");
    room_tabs.set_halign(Align::Center);
    room_tabs.set_valign(Align::Start);

    let room_stack = PageStack::new();

    let music_tab_btn = Button::with_label("Music");
    music_tab_btn.add_css_class("room-tab-btn");
    music_tab_btn.add_css_class("active");
    music_tab_btn.set_can_focus(false);
    music_tab_btn.set_tooltip_text(Some("Music"));
    room_tabs.append(&music_tab_btn);

    let actions_tab_btn = Button::with_label("Actions");
    actions_tab_btn.add_css_class("room-tab-btn");
    actions_tab_btn.set_can_focus(false);
    actions_tab_btn.set_tooltip_text(Some("Action Center"));
    room_tabs.append(&actions_tab_btn);

    let clip_tab_btn = Button::with_label("Clipboard");
    clip_tab_btn.add_css_class("room-tab-btn");
    clip_tab_btn.set_can_focus(false);
    clip_tab_btn.set_tooltip_text(Some("Clipboard History & Pinned"));
    room_tabs.append(&clip_tab_btn);

    let drop_tab_btn = Button::with_label("Drop Tray");
    drop_tab_btn.add_css_class("room-tab-btn");
    drop_tab_btn.set_can_focus(false);
    drop_tab_btn.set_tooltip_text(Some("File Drop Tray"));
    drop_tab_btn.set_visible(false);
    room_tabs.append(&drop_tab_btn);

    let view_stack = PageStack::new();

    let player_box = Box::new(Orientation::Vertical, 0);
    player_box.set_size_request(-1, -1);
    player_box.set_valign(Align::Center);
    player_box.set_halign(Align::Fill);

    let art_volume_overlay = Overlay::new();
    art_volume_overlay.set_margin_top(0);
    art_volume_overlay.set_margin_bottom(0);
    art_volume_overlay.set_hexpand(false);
    art_volume_overlay.set_halign(Align::Start);
    art_volume_overlay.set_valign(Align::Center);

    let large_art_stack = Stack::new();
    large_art_stack.set_transition_type(StackTransitionType::Crossfade);
    large_art_stack.set_transition_duration(220);
    large_art_stack.set_hexpand(false);
    large_art_stack.set_halign(Align::Start);

    let art_bg_large = Box::new(Orientation::Vertical, 0);
    art_bg_large.add_css_class("album-art-bg");
    art_bg_large.set_halign(Align::Center);
    art_bg_large.set_valign(Align::Center);
    art_bg_large.set_size_request(136, 136);

    let art_icon_large = Label::new(Some("󰽰"));
    art_icon_large.add_css_class("album-art-icon");
    art_icon_large.set_hexpand(false);
    art_icon_large.set_vexpand(true);
    art_icon_large.set_halign(Align::Center);
    art_icon_large.set_valign(Align::Center);
    art_bg_large.append(&art_icon_large);

    let (art_frame_a, art_pic_a) = build_art_picture_slot();
    let (art_frame_b, art_pic_b) = build_art_picture_slot();

    large_art_stack.add_named(&art_bg_large, Some("fallback"));
    large_art_stack.add_named(&art_frame_a, Some("art_a"));
    large_art_stack.add_named(&art_frame_b, Some("art_b"));
    large_art_stack.set_visible_child_name("fallback");

    art_volume_overlay.set_child(Some(&large_art_stack));

    let volume_ring_area = DrawingArea::new();
    volume_ring_area.set_size_request(136, 136);
    volume_ring_area.set_halign(Align::Center);
    volume_ring_area.set_valign(Align::Center);
    volume_ring_area.set_can_target(false);
    art_volume_overlay.add_overlay(&volume_ring_area);

    let title_label = Label::new(Some("Song Title"));
    title_label.add_css_class("song-title");
    title_label.set_halign(Align::Fill);
    title_label.set_hexpand(true);
    title_label.set_xalign(0.0);
    title_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    title_label.set_max_width_chars(1);

    let artist_label = Label::new(Some("Artist Name"));
    artist_label.add_css_class("song-artist");
    artist_label.set_halign(Align::Fill);
    artist_label.set_hexpand(true);
    artist_label.set_xalign(0.0);
    artist_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    artist_label.set_max_width_chars(1);

    let album_label = Label::new(Some("MPD"));
    album_label.add_css_class("song-album");
    album_label.set_halign(Align::Fill);
    album_label.set_hexpand(true);
    album_label.set_xalign(0.0);
    album_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    album_label.set_max_width_chars(1);

    let text_box = Box::new(Orientation::Vertical, 1);
    text_box.set_halign(Align::Fill);
    text_box.set_hexpand(true);
    text_box.append(&title_label);
    text_box.append(&artist_label);
    text_box.append(&album_label);

    let time_elapsed = Label::new(Some("0:00"));
    time_elapsed.add_css_class("time-label");
    time_elapsed.set_valign(Align::Center);
    time_elapsed.set_halign(Align::Start);

    let time_total = Label::new(Some("0:00"));
    time_total.add_css_class("time-label");
    time_total.set_valign(Align::Center);
    time_total.set_halign(Align::End);

    let progress_area = DrawingArea::new();
    progress_area.set_size_request(-1, 16);
    progress_area.set_hexpand(true);
    progress_area.set_valign(Align::Center);
    progress_area.set_tooltip_text(Some("Click to seek • Double-click indicator to restart"));

    let times_row = Box::new(Orientation::Horizontal, 8);
    let times_spacer = Box::new(Orientation::Horizontal, 0);
    times_spacer.set_hexpand(true);
    times_row.append(&time_elapsed);
    times_row.append(&times_spacer);
    times_row.append(&time_total);

    let progress_box = Box::new(Orientation::Vertical, 1);
    progress_box.set_halign(Align::Fill);
    progress_box.set_margin_top(2);
    progress_box.append(&progress_area);
    progress_box.append(&times_row);

    let controls_box = Box::new(Orientation::Horizontal, 4);
    controls_box.set_halign(Align::Center);
    controls_box.set_margin_top(0);

    let btn_shuffle = Button::new();
    btn_shuffle.add_css_class("btn-toggle");
    btn_shuffle.set_valign(Align::Center);
    btn_shuffle.set_can_focus(false);
    btn_shuffle.set_tooltip_text(Some("Toggle Shuffle"));

    let shuffle_stack = Stack::new();
    shuffle_stack.set_transition_type(StackTransitionType::Crossfade);
    let lbl_shuffle_off = Label::new(Some(""));
    lbl_shuffle_off.add_css_class("shuffle-off-icon");
    let lbl_shuffle_on = Label::new(Some(""));
    shuffle_stack.add_named(&lbl_shuffle_off, Some("off"));
    shuffle_stack.add_named(&lbl_shuffle_on, Some("on"));
    btn_shuffle.set_child(Some(&shuffle_stack));

    let btn_prev = Button::with_label("");
    btn_prev.add_css_class("btn-skip");
    btn_prev.set_valign(Align::Center);
    btn_prev.set_can_focus(false);
    btn_prev.set_tooltip_text(Some("Previous Track"));

    let btn_play = Button::with_label("");
    btn_play.add_css_class("btn-play");
    btn_play.set_valign(Align::Center);
    btn_play.set_can_focus(false);
    btn_play.set_tooltip_text(Some("Play / Pause"));

    let btn_next = Button::with_label("");
    btn_next.add_css_class("btn-skip");
    btn_next.set_valign(Align::Center);
    btn_next.set_can_focus(false);
    btn_next.set_tooltip_text(Some("Next Track"));

    let btn_repeat = Button::new();
    btn_repeat.add_css_class("btn-toggle");
    btn_repeat.set_valign(Align::Center);
    btn_repeat.set_can_focus(false);
    btn_repeat.set_tooltip_text(Some("Toggle Repeat"));

    let repeat_stack = Stack::new();
    repeat_stack.set_transition_type(StackTransitionType::Crossfade);
    let lbl_repeat_off = Label::new(Some("󰑖"));
    let lbl_repeat_on = Label::new(Some("󰑖"));
    repeat_stack.add_named(&lbl_repeat_off, Some("off"));
    repeat_stack.add_named(&lbl_repeat_on, Some("on"));
    btn_repeat.set_child(Some(&repeat_stack));

    controls_box.append(&btn_shuffle);
    controls_box.append(&btn_prev);
    controls_box.append(&btn_play);
    controls_box.append(&btn_next);
    controls_box.append(&btn_repeat);

    // Exact DESIGN.md horizontal Media card (02-media.png):
    // 136px cover left + info/queue-btn/wavy-progress/controls right
    let lyrics_btn = Button::with_label("󰎄");
    lyrics_btn.set_css_classes(&["queue-circle-btn"]);
    lyrics_btn.set_can_focus(false);
    lyrics_btn.set_valign(Align::Start);
    lyrics_btn.set_size_request(36, 36);
    lyrics_btn.set_tooltip_text(Some("Lyrics"));

    let queue_btn = Button::with_label("\u{f03a}");
    queue_btn.set_css_classes(&["queue-circle-btn"]);
    queue_btn.set_can_focus(false);
    queue_btn.set_valign(Align::Start);
    queue_btn.set_size_request(36, 36);
    queue_btn.set_tooltip_text(Some("Open Queue & Search"));

    let top_meta_row = Box::new(Orientation::Horizontal, 6);
    top_meta_row.set_hexpand(true);
    top_meta_row.append(&text_box);
    top_meta_row.append(&lyrics_btn);
    top_meta_row.append(&queue_btn);

    let right_col = Box::new(Orientation::Vertical, 2);
    right_col.set_hexpand(true);
    right_col.set_valign(Align::Center);
    right_col.append(&top_meta_row);
    right_col.append(&progress_box);
    right_col.append(&controls_box);

    let med_card = Box::new(Orientation::Horizontal, 14);
    med_card.add_css_class("iv2-med-card");
    med_card.set_hexpand(true);
    med_card.set_vexpand(true);
    med_card.set_valign(Align::Fill);
    med_card.append(&art_volume_overlay);
    med_card.append(&right_col);

    // Pin compact player at y=0 with its fixed 188px height so expanding/shrinking
    // to Lyrics (520px) or Queue (492px) never pushes album art off the top/bottom.
    player_box.set_size_request(-1, 188);
    player_box.set_valign(Align::Start);
    player_box.set_vexpand(false);
    player_box.add_css_class("iv2-med-wrap");
    player_box.append(&med_card);

    let player_overlay = Overlay::new();
    player_overlay.set_child(Some(&player_box));

    view_stack.add_named(&player_overlay, "player_page", 0);

    // Assembly
    let media_box = Box::new(Orientation::Horizontal, 0);
    media_box.set_hexpand(true);
    media_box.set_vexpand(true);
    media_box.set_halign(Align::Fill);
    media_box.set_valign(Align::Fill);
    media_box.append(&view_stack);

    room_stack.add_named(&media_box, Room::Music.as_name(), 0);
    room_stack.snap_to(Room::Music.as_name());

    let main_content = Box::new(Orientation::Vertical, 0);
    main_content.set_hexpand(true);
    main_content.set_vexpand(true);
    room_tabs.set_visible(false);
    main_content.append(&room_tabs);
    main_content.append(&room_stack);

    let toast = ToastBanner::new();
    let toast_overlay = Overlay::new();
    toast_overlay.set_hexpand(true);
    toast_overlay.set_vexpand(true);
    toast_overlay.set_child(Some(&main_content));
    toast_overlay.add_overlay(&toast.widget);
    toast_overlay.set_measure_overlay(&toast.widget, false);
    main_container.append(&toast_overlay);

    let drop_badge_btn = Button::with_label("󰆏 0");
    drop_badge_btn.add_css_class("drop-badge");
    drop_badge_btn.set_can_focus(false);
    drop_badge_btn.set_valign(Align::Center);
    drop_badge_btn.set_halign(Align::End);
    drop_badge_btn.set_visible(false);
    drop_badge_btn.set_tooltip_text(Some("Open staged files in Drop Tray"));

    let rec_pill_box = Box::new(Orientation::Horizontal, 6);
    rec_pill_box.add_css_class("rec-pill");
    rec_pill_box.set_valign(Align::Center);
    rec_pill_box.set_halign(Align::Center);
    rec_pill_box.set_visible(false);

    let rec_timer_label = Label::new(Some("󰑊 00:00"));
    rec_timer_label.add_css_class("rec-timer-label");
    rec_timer_label.set_valign(Align::Center);
    rec_timer_label.set_yalign(0.5);

    let rec_pill_stop_btn = Button::with_label("■");
    rec_pill_stop_btn.add_css_class("rec-pill-btn");
    rec_pill_stop_btn.add_css_class("stop");
    rec_pill_stop_btn.set_can_focus(false);
    rec_pill_stop_btn.set_halign(Align::Center);
    rec_pill_stop_btn.set_valign(Align::Center);
    rec_pill_stop_btn.set_tooltip_text(Some("Stop recording"));

    rec_pill_box.append(&rec_timer_label);
    rec_pill_box.append(&rec_pill_stop_btn);

    let island_pill = IslandPill::new();
    content_stack.set_visible(false);
    rec_pill_box.set_visible(false);
    drop_badge_btn.set_visible(false);

    let pill_row = Box::new(Orientation::Horizontal, 0);
    pill_row.set_halign(Align::Center);
    pill_row.set_valign(Align::Center);
    pill_row.set_size_request(-1, 44);
    pill_row.append(&island_pill.stack);
    pill_row.append(&content_stack);
    pill_row.append(&rec_pill_box);
    pill_row.append(&drop_badge_btn);

    let notif_banner = NotifBanner::new();
    morph_box.set_children(&pill_row, &main_container);
    morph_box.set_banner(&notif_banner.morph_widget);
    layout_box.append(&morph_box);
    layout_box.append(&notif_banner.strip_revealer);
    bg_catcher.append(&layout_box);
    window.set_child(Some(&bg_catcher));

    AppWidgets {
        window,
        strut_window,
        bg_catcher,
        morph_box,
        main_container,
        room_tabs,
        music_tab_btn,
        actions_tab_btn,
        clip_tab_btn,
        drop_tab_btn,
        drop_badge_btn,
        rec_pill_box,
        rec_timer_label,
        rec_pill_stop_btn,
        island_pill,
        notif_banner,
        room_stack,
        content_stack,
        view_stack,
        toast,
        css_provider,
        css_monitor,
        style_path,
        idle_view,
        playing_view,
        paused_view,
        mini_title,
        paused_title,
        playing_vis_area,
        paused_vis_area,
        art_volume_overlay,
        large_art_stack,
        art_pic_a,
        art_pic_b,
        volume_ring_area,
        title_label,
        artist_label,
        album_label,
        time_elapsed,
        time_total,
        progress_area,
        btn_play,
        btn_shuffle,
        btn_repeat,
        btn_prev,
        btn_next,
        shuffle_stack,
        repeat_stack,
        queue_btn,
        lyrics_btn,
        med_card,
    }
}
