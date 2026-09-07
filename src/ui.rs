use gtk4::prelude::*;
use gtk4::{
    Align, Application, ApplicationWindow, Box, Button, CssProvider, DrawingArea, Label,
    Orientation, Overlay, Stack, StackTransitionType,
};
use gtk4_layer_shell::{Edge, Layer, LayerShell};
use std::path::Path;

#[derive(Clone)]
pub struct AppWidgets {
    pub window: ApplicationWindow,
    pub bg_catcher: Box,
    pub morph_box: Box,
    pub main_container: Box,
    pub content_stack: Stack,
    pub view_stack: Stack,

    pub idle_view: Label,
    pub playing_view: Box,
    pub paused_view: Box,
    pub mini_title: Label,
    pub paused_title: Label,
    pub playing_vis_area: DrawingArea,
    pub paused_vis_area: DrawingArea,

    pub art_volume_overlay: Overlay,
    pub large_art_stack: Stack,
    pub art_box_a: Box,
    pub art_box_b: Box,
    pub art_provider_a: CssProvider,
    pub art_provider_b: CssProvider,
    pub volume_ring_area: DrawingArea,

    pub title_label: Label,
    pub artist_label: Label,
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
}

pub fn build(app: &Application) -> AppWidgets {
    // --- DYNAMIC CSS LOADING ---
    let css_provider = CssProvider::new();

    let config_dir = std::env::var("XDG_CONFIG_HOME").unwrap_or_else(|_| {
        format!(
            "{}/.config",
            std::env::var("HOME").unwrap_or_else(|_| "".to_string())
        )
    });
    let custom_css_path = format!("{}/wayland-widget/style.css", config_dir);

    // Load from ~/.config/wayland-widget/style.css if it exists, otherwise use baked-in fallback
    if Path::new(&custom_css_path).exists() {
        css_provider.load_from_path(&custom_css_path);
    } else {
        css_provider.load_from_data(include_str!("style.css"));

        // Auto-create the directory and default file for the user to edit later
        if std::fs::create_dir_all(format!("{}/wayland-widget", config_dir)).is_ok() {
            let _ = std::fs::write(&custom_css_path, include_str!("style.css"));
        }
    }

    gtk4::style_context_add_provider_for_display(
        &gtk4::gdk::Display::default().unwrap(),
        &css_provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    let window = ApplicationWindow::builder()
        .application(app)
        .title("Dynamic Island")
        .build();

    window.init_layer_shell();
    window.set_namespace(Some("control_center"));
    window.set_layer(Layer::Top);
    window.set_exclusive_zone(-1);
    window.set_keyboard_mode(gtk4_layer_shell::KeyboardMode::OnDemand);
    window.set_anchor(Edge::Top, true);
    window.set_anchor(Edge::Bottom, false);
    window.set_anchor(Edge::Left, false);
    window.set_anchor(Edge::Right, false);

    // FIX: Set hardcoded margin to 0. You can now use CSS `margin-top` on #morph_box to position it!
    window.set_margin(Edge::Top, 0);

    let bg_catcher = Box::new(Orientation::Vertical, 0);
    bg_catcher.set_widget_name("bg_catcher");

    let layout_box = Box::new(Orientation::Vertical, 0);
    layout_box.set_halign(Align::Center);
    layout_box.set_valign(Align::Start);

    let morph_box = Box::new(Orientation::Vertical, 0);
    morph_box.set_widget_name("morph_box");
    morph_box.set_halign(Align::Center);
    morph_box.set_valign(Align::Start);
    morph_box.set_overflow(gtk4::Overflow::Hidden);
    morph_box.set_size_request(-1, 27);

    let content_stack = Stack::new();
    content_stack.set_transition_type(StackTransitionType::None);
    content_stack.set_hhomogeneous(false);
    content_stack.set_vhomogeneous(false);
    content_stack.set_valign(Align::Start);
    content_stack.set_halign(Align::Fill);
    content_stack.set_hexpand(true);
    content_stack.set_size_request(-1, 27);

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
    playing_vis_area.set_size_request(39, 15);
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
    paused_vis_area.set_size_request(39, 15);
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
    main_container.add_css_class("ui-hide");

    let view_stack = Stack::new();
    view_stack.set_transition_type(StackTransitionType::SlideLeftRight);
    view_stack.set_transition_duration(300);
    view_stack.set_hexpand(true);
    view_stack.set_vexpand(true);

    let player_box = Box::new(Orientation::Vertical, 0);
    player_box.set_size_request(530, -1);
    player_box.set_valign(Align::Start);
    player_box.set_halign(Align::Fill);

    let art_volume_overlay = Overlay::new();
    art_volume_overlay.set_margin_top(28);
    art_volume_overlay.set_margin_bottom(12);
    art_volume_overlay.set_halign(Align::Center);
    art_volume_overlay.set_valign(Align::Center);

    let large_art_stack = Stack::new();
    large_art_stack.set_transition_type(StackTransitionType::Crossfade);
    large_art_stack.set_transition_duration(350);
    large_art_stack.set_halign(Align::Center);

    let art_bg_large = Box::new(Orientation::Vertical, 0);
    art_bg_large.add_css_class("album-art-bg");
    art_bg_large.set_halign(Align::Center);
    art_bg_large.set_valign(Align::Center);
    art_bg_large.set_size_request(180, 180);

    let art_icon_large = Label::new(Some("󰽰"));
    art_icon_large.add_css_class("album-art-icon");
    art_icon_large.set_hexpand(true);
    art_icon_large.set_vexpand(true);
    art_icon_large.set_halign(Align::Center);
    art_icon_large.set_valign(Align::Center);
    art_bg_large.append(&art_icon_large);

    let art_box_a = Box::new(Orientation::Vertical, 0);
    art_box_a.set_size_request(180, 180);
    art_box_a.set_halign(Align::Center);
    art_box_a.set_valign(Align::Center);
    art_box_a.set_widget_name("dynamic-art-box-a");
    let art_provider_a = CssProvider::new();
    art_provider_a.load_from_data("#dynamic-art-box-a { background-color: #21252b; border-radius: 50%; min-width: 180px; min-height: 180px; background-size: cover; background-position: center; }");
    gtk4::style_context_add_provider_for_display(
        &gtk4::gdk::Display::default().unwrap(),
        &art_provider_a,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    let art_box_b = Box::new(Orientation::Vertical, 0);
    art_box_b.set_size_request(180, 180);
    art_box_b.set_halign(Align::Center);
    art_box_b.set_valign(Align::Center);
    art_box_b.set_widget_name("dynamic-art-box-b");
    let art_provider_b = CssProvider::new();
    art_provider_b.load_from_data("#dynamic-art-box-b { background-color: #21252b; border-radius: 50%; min-width: 180px; min-height: 180px; background-size: cover; background-position: center; }");
    gtk4::style_context_add_provider_for_display(
        &gtk4::gdk::Display::default().unwrap(),
        &art_provider_b,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    large_art_stack.add_named(&art_bg_large, Some("fallback"));
    large_art_stack.add_named(&art_box_a, Some("art_a"));
    large_art_stack.add_named(&art_box_b, Some("art_b"));
    large_art_stack.set_visible_child_name("fallback");

    art_volume_overlay.set_child(Some(&large_art_stack));

    let volume_ring_area = DrawingArea::new();
    volume_ring_area.set_size_request(200, 200);
    volume_ring_area.set_halign(Align::Center);
    volume_ring_area.set_valign(Align::Center);
    art_volume_overlay.add_overlay(&volume_ring_area);

    let title_label = Label::new(Some("Song Title"));
    title_label.add_css_class("song-title");
    title_label.set_halign(Align::Center);
    title_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    title_label.set_max_width_chars(30);

    let artist_label = Label::new(Some("Artist Name"));
    artist_label.add_css_class("song-artist");
    artist_label.set_halign(Align::Center);
    artist_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    artist_label.set_max_width_chars(30);

    let text_box = Box::new(Orientation::Vertical, 2);
    text_box.set_halign(Align::Center);
    text_box.set_margin_bottom(16);
    text_box.append(&title_label);
    text_box.append(&artist_label);

    let time_elapsed = Label::new(Some("0:00"));
    time_elapsed.add_css_class("time-label");
    time_elapsed.set_valign(Align::Center);
    time_elapsed.set_size_request(40, -1);
    time_elapsed.set_xalign(0.5);

    let time_total = Label::new(Some("0:00"));
    time_total.add_css_class("time-label");
    time_total.set_valign(Align::Center);
    time_total.set_size_request(40, -1);
    time_total.set_xalign(0.5);

    let progress_area = DrawingArea::new();
    progress_area.set_size_request(-1, 24);
    progress_area.set_hexpand(true);
    progress_area.set_valign(Align::Center);
    progress_area.set_tooltip_text(Some("Click to seek • Double-click indicator to restart"));

    let progress_box = Box::new(Orientation::Horizontal, 8);
    progress_box.set_halign(Align::Fill);
    progress_box.set_margin_start(35);
    progress_box.set_margin_end(35);
    progress_box.set_margin_bottom(12);
    progress_box.append(&time_elapsed);
    progress_box.append(&progress_area);
    progress_box.append(&time_total);

    let controls_box = Box::new(Orientation::Horizontal, 20);
    controls_box.set_halign(Align::Center);

    let btn_shuffle = Button::new();
    btn_shuffle.add_css_class("btn-toggle");
    btn_shuffle.set_valign(Align::Center);
    btn_shuffle.set_can_focus(false);
    btn_shuffle.set_tooltip_text(Some("Toggle Shuffle"));

    let shuffle_stack = Stack::new();
    shuffle_stack.set_transition_type(StackTransitionType::Crossfade);
    let lbl_shuffle_off = Label::new(Some("󰒞"));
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
    let lbl_repeat_off = Label::new(Some("󰑗"));
    let lbl_repeat_on = Label::new(Some("󰑖"));
    repeat_stack.add_named(&lbl_repeat_off, Some("off"));
    repeat_stack.add_named(&lbl_repeat_on, Some("on"));
    btn_repeat.set_child(Some(&repeat_stack));

    controls_box.append(&btn_shuffle);
    controls_box.append(&btn_prev);
    controls_box.append(&btn_play);
    controls_box.append(&btn_next);
    controls_box.append(&btn_repeat);
    controls_box.set_margin_bottom(28);

    player_box.append(&art_volume_overlay);
    player_box.append(&text_box);
    player_box.append(&progress_box);
    player_box.append(&controls_box);

    let player_overlay = Overlay::new();
    player_overlay.set_child(Some(&player_box));

    let queue_btn_container = Box::new(Orientation::Horizontal, 0);
    queue_btn_container.set_halign(Align::End);
    queue_btn_container.set_valign(Align::Start);
    queue_btn_container.set_margin_top(12);
    queue_btn_container.set_margin_end(12);

    let queue_btn = Button::with_label("");
    queue_btn.set_css_classes(&["queue-circle-btn"]);
    queue_btn.set_can_focus(false);
    queue_btn.set_tooltip_text(Some("Open Queue & Search"));
    queue_btn_container.append(&queue_btn);
    player_overlay.add_overlay(&queue_btn_container);

    view_stack.add_named(&player_overlay, Some("player_page"));

    // Assembly
    let media_box = Box::new(Orientation::Horizontal, 0);
    media_box.set_hexpand(true);
    media_box.set_vexpand(true);
    media_box.set_halign(Align::Fill);
    media_box.set_valign(Align::Fill);
    media_box.append(&view_stack);
    main_container.append(&media_box);

    let overlay = Overlay::new();
    overlay.set_child(Some(&content_stack));
    overlay.add_overlay(&main_container);
    overlay.set_measure_overlay(&main_container, false);

    morph_box.append(&overlay);
    layout_box.append(&morph_box);
    bg_catcher.append(&layout_box);
    window.set_child(Some(&bg_catcher));

    AppWidgets {
        window,
        bg_catcher,
        morph_box,
        main_container,
        content_stack,
        view_stack,
        idle_view,
        playing_view,
        paused_view,
        mini_title,
        paused_title,
        playing_vis_area,
        paused_vis_area,
        art_volume_overlay,
        large_art_stack,
        art_box_a,
        art_box_b,
        art_provider_a,
        art_provider_b,
        volume_ring_area,
        title_label,
        artist_label,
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
    }
}
