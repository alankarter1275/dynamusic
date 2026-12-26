//! Island v2 redesigned Lyrics card (`design/screens/29–34`).
//!
//! Features:
//! - Cover-tinted dark gradient background & translucent header capsule
//!   (round cover, title, artist, animated 3-bar equalizer)
//! - Big light-tinted current line (`27px`), others (`18px`) fading with distance
//! - Hover any synced line for soft backdrop + right-aligned timestamp; click to seek
//! - Manual scroll pauses auto-following and shows floating "Back to current line" pill
//! - Bottom transport: rounded Play/Pause, clickable wavy progress bar with times,
//!   `Synced | Plain` segmented toggle, and source label (`lrclib` / `embedded` / `local`)
//! - Skeleton loading bars (`33`) and empty state with Retry button (`34`).

use crate::island_widgets::SmoothScroll;
use crate::lyrics::{self, LyricLine, LyricsData};
use crate::mpd_client::BackendCommand;
use gtk4::gdk::Texture;
use gtk4::gdk_pixbuf::{InterpType, PixbufLoader};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, ContentFit, CssProvider, DrawingArea, EventControllerScroll,
    EventControllerScrollFlags, GestureClick, Label, Orientation, Overlay, Picture,
    ScrolledWindow, Stack, StackTransitionType,
};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

const DEFAULT_TINT: (u8, u8, u8) = (242, 184, 160); // DESIGN.md warm #F2B8A0

#[derive(Clone)]
pub struct LyricsPanel {
    pub container: GtkBox,
    title_lbl: Label,
    artist_lbl: Label,
    cover_pic: Picture,
    eq_area: DrawingArea,
    body_stack: Stack,
    lines_box: GtkBox,
    scroll: ScrolledWindow,
    back_to_line_btn: Button,
    play_btn: Button,
    prog_area: DrawingArea,
    elapsed_lbl: Label,
    total_lbl: Label,
    synced_btn: Button,
    plain_btn: Button,
    source_lbl: Label,
    tint_provider: CssProvider,

    smooth_scroll: SmoothScroll,
    lines: Rc<RefCell<Vec<LyricLine>>>,
    line_btns: Rc<RefCell<Vec<Button>>>,
    has_synced: Rc<Cell<bool>>,
    plain_mode: Rc<Cell<bool>>,
    auto_follow: Rc<Cell<bool>>,
    active_idx: Rc<Cell<Option<usize>>>,
    last_elapsed: Rc<Cell<f64>>,
    total_secs: Rc<Cell<f64>>,
    is_playing: Rc<Cell<bool>>,
    wave_phase: Rc<Cell<f64>>,
    tint_rgb: Rc<Cell<(u8, u8, u8)>>,
    load_gen: Rc<Cell<u64>>,
    loaded_key: Rc<RefCell<String>>,
    last_req: Rc<RefCell<(Option<PathBuf>, String, String, f64)>>,
    cmd_tx: async_channel::Sender<BackendCommand>,
}

impl LyricsPanel {
    pub fn new(view_stack: Stack, cmd_tx: async_channel::Sender<BackendCommand>) -> Self {
        let container = GtkBox::new(Orientation::Vertical, 12);
        container.add_css_class("iv2-lyrics-panel");
        container.set_hexpand(true);
        container.set_vexpand(true);

        let tint_provider = CssProvider::new();
        if let Some(display) = gtk4::gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &tint_provider,
                gtk4::STYLE_PROVIDER_PRIORITY_USER + 105,
            );
        }

        let is_playing = Rc::new(Cell::new(false));
        let wave_phase = Rc::new(Cell::new(0.0_f64));
        let last_elapsed = Rc::new(Cell::new(0.0_f64));
        let total_secs = Rc::new(Cell::new(0.0_f64));
        let tint_rgb = Rc::new(Cell::new(DEFAULT_TINT));

        // ------------------------------------------------------------------
        // Header: circular ‹ back + translucent capsule (round cover, meta, EQ)
        // ------------------------------------------------------------------
        let hdr = GtkBox::new(Orientation::Horizontal, 10);
        hdr.set_valign(Align::Center);

        let back_btn = crate::island_widgets::round_btn("‹", "Back to Player");
        {
            let vs = view_stack;
            back_btn.connect_clicked(move |_| {
                vs.set_visible_child_name("player_page");
            });
        }

        let capsule = GtkBox::new(Orientation::Horizontal, 10);
        capsule.add_css_class("iv2-lyrics-capsule");
        capsule.set_hexpand(true);
        capsule.set_valign(Align::Center);

        let cover_ov = Overlay::new();
        cover_ov.add_css_class("iv2-lyrics-cover");
        cover_ov.set_size_request(34, 34);
        cover_ov.set_valign(Align::Center);
        cover_ov.set_halign(Align::Center);
        cover_ov.set_overflow(gtk4::Overflow::Hidden);
        let spacer = GtkBox::new(Orientation::Horizontal, 0);
        spacer.set_size_request(34, 34);
        cover_ov.set_child(Some(&spacer));
        let cover_pic = Picture::new();
        cover_pic.set_content_fit(ContentFit::Cover);
        cover_pic.set_can_shrink(true);
        cover_pic.set_halign(Align::Fill);
        cover_pic.set_valign(Align::Fill);
        cover_pic.set_visible(false);
        cover_ov.add_overlay(&cover_pic);

        let meta = GtkBox::new(Orientation::Vertical, 1);
        meta.set_hexpand(true);
        meta.set_valign(Align::Center);
        let title_lbl = Label::new(Some("Lyrics"));
        title_lbl.add_css_class("iv2-lyrics-title");
        title_lbl.set_halign(Align::Start);
        title_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        let artist_lbl = Label::new(Some(""));
        artist_lbl.add_css_class("iv2-lyrics-artist");
        artist_lbl.set_halign(Align::Start);
        artist_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        meta.append(&title_lbl);
        meta.append(&artist_lbl);

        let eq_area = DrawingArea::new();
        eq_area.set_content_width(16);
        eq_area.set_content_height(18);
        eq_area.set_valign(Align::Center);
        {
            let playing_r = is_playing.clone();
            let phase_r = wave_phase.clone();
            let tint_r = tint_rgb.clone();
            eq_area.set_draw_func(move |_, cr, _, h| {
                let (r, g, b) = tint_r.get();
                cr.set_source_rgb(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
                let hf = h as f64;
                let ph = phase_r.get();
                let playing = playing_r.get();
                for i in 0..3 {
                    let frac = if playing {
                        0.32 + 0.62 * (ph * (1.4 + i as f64 * 0.4) + i as f64 * 1.1).sin().abs()
                    } else {
                        [0.42, 0.72, 0.50][i]
                    };
                    let bh = (hf * frac).max(4.0);
                    let x = (i as f64) * 5.8;
                    let y = (hf - bh) / 2.0;
                    draw_round_rect(cr, x, y, 3.0, bh, 1.5);
                    let _ = cr.fill();
                }
            });
        }

        capsule.append(&cover_ov);
        capsule.append(&meta);
        capsule.append(&eq_area);
        hdr.append(&back_btn);
        hdr.append(&capsule);

        // ------------------------------------------------------------------
        // Body stack: loading (33), empty (34), lines overlay (29/30/31)
        // ------------------------------------------------------------------
        let body_stack = Stack::new();
        body_stack.set_transition_type(StackTransitionType::Crossfade);
        body_stack.set_transition_duration(120);
        body_stack.set_vexpand(true);
        body_stack.set_hexpand(true);

        // Page: Skeleton loading bars (`33-lyrics-loading.png`)
        let loading_box = GtkBox::new(Orientation::Vertical, 14);
        loading_box.set_valign(Align::Center);
        loading_box.set_halign(Align::Fill);
        for pct_w in [260, 340, 200, 300] {
            let bar = GtkBox::new(Orientation::Horizontal, 0);
            bar.add_css_class("iv2-lyrics-skel");
            bar.set_size_request(pct_w, 22);
            bar.set_halign(Align::Start);
            loading_box.append(&bar);
        }

        // Page: Empty state (`34-lyrics-none.png`)
        let empty_box = GtkBox::new(Orientation::Vertical, 8);
        empty_box.set_valign(Align::Center);
        empty_box.set_halign(Align::Center);
        let empty_title = Label::new(Some("No lyrics found"));
        empty_title.add_css_class("iv2-lyrics-empty-title");
        let empty_sub = Label::new(Some("Nothing for this song yet"));
        empty_sub.add_css_class("iv2-lyrics-empty-sub");
        let retry_btn = Button::with_label("Try again");
        retry_btn.add_css_class("iv2-lyrics-retry");
        retry_btn.set_can_focus(false);
        retry_btn.set_halign(Align::Center);
        retry_btn.set_margin_top(6);
        empty_box.append(&empty_title);
        empty_box.append(&empty_sub);
        empty_box.append(&retry_btn);

        // Page: Scrollable lines + floating "Back to current line" pill
        let lines_ov = Overlay::new();
        lines_ov.set_vexpand(true);
        lines_ov.set_hexpand(true);

        let scroll = ScrolledWindow::new();
        scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        scroll.set_vexpand(true);
        scroll.set_hexpand(true);
        let lines_box = GtkBox::new(Orientation::Vertical, 6);
        lines_box.set_margin_top(16);
        lines_box.set_margin_bottom(120);
        scroll.set_child(Some(&lines_box));
        if let Some(vp) = scroll
            .child()
            .and_then(|c| c.downcast::<gtk4::Viewport>().ok())
        {
            vp.set_scroll_to_focus(false);
        }
        let smooth_scroll = SmoothScroll::new(&scroll, scroll.vadjustment());
        lines_ov.set_child(Some(&scroll));

        let back_to_line_btn = Button::with_label("Back to current line");
        back_to_line_btn.add_css_class("iv2-lyrics-back-pill");
        back_to_line_btn.set_halign(Align::Center);
        back_to_line_btn.set_valign(Align::End);
        back_to_line_btn.set_margin_bottom(10);
        back_to_line_btn.set_can_focus(false);
        back_to_line_btn.set_visible(false);
        lines_ov.add_overlay(&back_to_line_btn);

        body_stack.add_named(&loading_box, Some("loading"));
        body_stack.add_named(&empty_box, Some("empty"));
        body_stack.add_named(&lines_ov, Some("lines"));
        body_stack.set_visible_child_name("empty");

        // ------------------------------------------------------------------
        // Bottom transport: rounded Play/Pause + wavy progress + Synced|Plain
        // ------------------------------------------------------------------
        let bottom = GtkBox::new(Orientation::Vertical, 10);
        bottom.set_margin_top(2);

        let transport_row = GtkBox::new(Orientation::Horizontal, 12);
        transport_row.set_valign(Align::Center);

        let play_btn = Button::with_label("");
        play_btn.add_css_class("iv2-lyrics-play");
        play_btn.set_size_request(48, 44);
        play_btn.set_valign(Align::Center);
        play_btn.set_can_focus(false);
        {
            let tx = cmd_tx.clone();
            play_btn.connect_clicked(move |_| {
                let _ = tx.try_send(BackendCommand::TogglePlay);
            });
        }

        let prog_col = GtkBox::new(Orientation::Vertical, 2);
        prog_col.set_hexpand(true);
        prog_col.set_valign(Align::Center);

        let prog_area = DrawingArea::new();
        prog_area.set_content_height(18);
        prog_area.set_hexpand(true);
        {
            let el_r = last_elapsed.clone();
            let tot_r = total_secs.clone();
            let pl_r = is_playing.clone();
            let ph_r = wave_phase.clone();
            let tint_r = tint_rgb.clone();
            prog_area.set_draw_func(move |_, cr, w, h| {
                let wf = w as f64;
                let cy = h as f64 / 2.0;
                let pad = 3.0;
                let draw_w = (wf - pad * 2.0).max(1.0);
                let tot = tot_r.get().max(0.1);
                let frac = (el_r.get() / tot).clamp(0.0, 1.0);
                let end_x = pad + draw_w * frac;
                let (r, g, b) = tint_r.get();

                // Flat remainder track
                if end_x + 5.0 < wf - pad {
                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.16);
                    cr.set_line_width(3.2);
                    cr.set_line_cap(gtk4::cairo::LineCap::Round);
                    cr.move_to(end_x + 5.0, cy);
                    cr.line_to(wf - pad, cy);
                    let _ = cr.stroke();
                }
                // Wavy played portion in light cover tint
                if end_x > pad + 1.0 {
                    let amp = if pl_r.get() { 3.0 } else { 0.0 };
                    let ph = ph_r.get();
                    cr.new_path();
                    cr.move_to(pad, cy);
                    let mut x = pad;
                    while x <= end_x {
                        let wx = x - pad;
                        let fade = (wx / 8.0).min(1.0) * ((end_x - x) / 10.0).clamp(0.0, 1.0);
                        let y = cy + amp * fade * (wx * 0.24 - ph * 3.5).sin();
                        cr.line_to(x, y);
                        x += 2.0;
                    }
                    cr.line_to(end_x, cy);
                    cr.set_source_rgb(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
                    cr.set_line_width(3.2);
                    cr.set_line_cap(gtk4::cairo::LineCap::Round);
                    let _ = cr.stroke();
                }
            });
        }
        {
            let click = GestureClick::new();
            let tx = cmd_tx.clone();
            let tot_r = total_secs.clone();
            click.connect_pressed(move |g, _, x, _| {
                if let Some(w) = g.widget() {
                    let wf = w.width() as f64;
                    if wf > 6.0 && tot_r.get() > 0.0 {
                        let frac = ((x - 3.0) / (wf - 6.0)).clamp(0.0, 1.0);
                        let _ = tx.try_send(BackendCommand::Seek(frac * tot_r.get()));
                    }
                }
            });
            prog_area.add_controller(click);
        }

        let times_row = GtkBox::new(Orientation::Horizontal, 0);
        let elapsed_lbl = Label::new(Some("0:00"));
        elapsed_lbl.add_css_class("iv2-lyrics-time");
        elapsed_lbl.set_halign(Align::Start);
        elapsed_lbl.set_hexpand(true);
        let total_lbl = Label::new(Some("0:00"));
        total_lbl.add_css_class("iv2-lyrics-time");
        total_lbl.set_halign(Align::End);
        times_row.append(&elapsed_lbl);
        times_row.append(&total_lbl);

        prog_col.append(&prog_area);
        prog_col.append(&times_row);
        transport_row.append(&play_btn);
        transport_row.append(&prog_col);

        // Segmented Synced | Plain pill switch + source label
        let foot_row = GtkBox::new(Orientation::Horizontal, 8);
        foot_row.set_valign(Align::Center);
        let seg = GtkBox::new(Orientation::Horizontal, 2);
        seg.add_css_class("iv2-lyrics-seg");
        let synced_btn = Button::with_label("Synced");
        synced_btn.add_css_class("iv2-lyrics-seg-btn");
        synced_btn.add_css_class("active");
        synced_btn.set_can_focus(false);
        let plain_btn = Button::with_label("Plain");
        plain_btn.add_css_class("iv2-lyrics-seg-btn");
        plain_btn.set_can_focus(false);
        seg.append(&synced_btn);
        seg.append(&plain_btn);

        let foot_spacer = GtkBox::new(Orientation::Horizontal, 0);
        foot_spacer.set_hexpand(true);
        let source_lbl = Label::new(Some(""));
        source_lbl.add_css_class("iv2-lyrics-source");
        source_lbl.set_visible(false);

        foot_row.append(&seg);
        foot_row.append(&foot_spacer);
        foot_row.append(&source_lbl);

        bottom.append(&transport_row);
        bottom.append(&foot_row);

        container.append(&hdr);
        container.append(&body_stack);
        container.append(&bottom);

        let panel = Self {
            container,
            title_lbl,
            artist_lbl,
            cover_pic,
            eq_area,
            body_stack,
            lines_box,
            scroll,
            back_to_line_btn,
            play_btn,
            prog_area,
            elapsed_lbl,
            total_lbl,
            synced_btn,
            plain_btn,
            source_lbl,
            tint_provider,
            smooth_scroll,
            lines: Rc::new(RefCell::new(Vec::new())),
            line_btns: Rc::new(RefCell::new(Vec::new())),
            has_synced: Rc::new(Cell::new(false)),
            plain_mode: Rc::new(Cell::new(false)),
            auto_follow: Rc::new(Cell::new(true)),
            active_idx: Rc::new(Cell::new(None)),
            last_elapsed,
            total_secs,
            is_playing,
            wave_phase,
            tint_rgb,
            load_gen: Rc::new(Cell::new(0)),
            loaded_key: Rc::new(RefCell::new(String::new())),
            last_req: Rc::new(RefCell::new((None, String::new(), String::new(), 0.0))),
            cmd_tx,
        };
        panel.apply_tint(DEFAULT_TINT);

        // Detect manual scroll -> pause auto-follow & reveal floating pill (`30-lyrics-scrolled-away.png`)
        {
            let sc = EventControllerScroll::new(EventControllerScrollFlags::VERTICAL);
            let p = panel.clone();
            sc.connect_scroll(move |_, _, _| {
                if p.has_synced.get() && !p.plain_mode.get() && p.auto_follow.get() {
                    p.auto_follow.set(false);
                    p.back_to_line_btn.set_visible(true);
                }
                glib::Propagation::Proceed
            });
            panel.scroll.add_controller(sc);
        }
        {
            let p = panel.clone();
            panel.back_to_line_btn.connect_clicked(move |_| {
                p.auto_follow.set(true);
                p.back_to_line_btn.set_visible(false);
                if let Some(idx) = p.active_idx.get() {
                    p.scroll_to_idx(idx, false);
                }
            });
        }
        {
            let p = panel.clone();
            panel.synced_btn.connect_clicked(move |_| {
                if !p.has_synced.get() {
                    return;
                }
                p.plain_mode.set(false);
                p.auto_follow.set(true);
                p.back_to_line_btn.set_visible(false);
                p.update_seg_ui();
                p.rebuild_lines();
            });
        }
        {
            let p = panel.clone();
            panel.plain_btn.connect_clicked(move |_| {
                p.plain_mode.set(true);
                p.back_to_line_btn.set_visible(false);
                p.update_seg_ui();
                p.rebuild_lines();
            });
        }
        {
            let p = panel.clone();
            retry_btn.connect_clicked(move |_| {
                p.loaded_key.borrow_mut().clear();
                let (path, artist, title, dur) = p.last_req.borrow().clone();
                p.load_for_track(path, &artist, &title, dur);
            });
        }

        panel
    }

    pub fn set_cover_art(&self, texture: Option<&Texture>) {
        if let Some(tex) = texture {
            self.cover_pic.set_paintable(Some(tex));
            self.cover_pic.set_visible(true);
            let tint = extract_tint_from_texture(tex).unwrap_or(DEFAULT_TINT);
            self.apply_tint(tint);
        } else {
            self.cover_pic.set_paintable(None::<&Texture>);
            self.cover_pic.set_visible(false);
            self.apply_tint(DEFAULT_TINT);
        }
    }

    pub fn set_playback_state(&self, playing: bool, phase: f64) {
        self.is_playing.set(playing);
        self.wave_phase.set(phase);
        self.play_btn.set_label(if playing { "" } else { "" });
        self.eq_area.queue_draw();
        self.prog_area.queue_draw();
    }

    pub fn load_for_track(
        &self,
        audio_path: Option<PathBuf>,
        artist: &str,
        title: &str,
        duration_secs: f64,
    ) {
        self.total_secs.set(duration_secs);
        self.total_lbl.set_label(&fmt_mm_ss(duration_secs));
        *self.last_req.borrow_mut() = (
            audio_path.clone(),
            artist.to_string(),
            title.to_string(),
            duration_secs,
        );

        let key = format!(
            "{artist}|{title}|{}",
            audio_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        );
        if *self.loaded_key.borrow() == key && !self.lines.borrow().is_empty() {
            return;
        }
        *self.loaded_key.borrow_mut() = key;
        self.title_lbl
            .set_label(if title.is_empty() { "Lyrics" } else { title });
        self.artist_lbl.set_label(artist);
        self.source_lbl.set_visible(false);
        self.auto_follow.set(true);
        self.back_to_line_btn.set_visible(false);
        self.clear_lines();

        if title.trim().is_empty() {
            self.body_stack.set_visible_child_name("empty");
            return;
        }

        self.body_stack.set_visible_child_name("loading");
        let token = self.load_gen.get().wrapping_add(1);
        self.load_gen.set(token);
        let artist_s = artist.to_string();
        let title_s = title.to_string();
        let (tx, rx) = async_channel::bounded::<Option<LyricsData>>(1);
        std::thread::spawn(move || {
            let res =
                lyrics::load_lyrics(audio_path.as_deref(), &artist_s, &title_s, duration_secs);
            let _ = tx.send_blocking(res);
        });
        let this = self.clone();
        glib::spawn_future_local(async move {
            if let Ok(maybe_data) = rx.recv().await {
                if this.load_gen.get() != token {
                    return;
                }
                match maybe_data {
                    Some(data) => this.populate(data),
                    None => {
                        this.body_stack.set_visible_child_name("empty");
                    }
                }
            }
        });
    }

    pub fn update_elapsed(&self, elapsed_secs: f64) {
        self.last_elapsed.set(elapsed_secs);
        self.elapsed_lbl.set_label(&fmt_mm_ss(elapsed_secs));
        self.prog_area.queue_draw();

        if self.plain_mode.get() || !self.has_synced.get() {
            return;
        }
        let lines = self.lines.borrow();
        let Some(next) = lyrics::active_line_index(&lines, elapsed_secs) else {
            return;
        };
        drop(lines);
        if self.active_idx.get() == Some(next) {
            return;
        }
        self.active_idx.set(Some(next));
        self.apply_distance_classes(next);
        if self.auto_follow.get() {
            self.scroll_to_idx(next, false);
        }
    }

    fn apply_tint(&self, rgb: (u8, u8, u8)) {
        self.tint_rgb.set(rgb);
        let (r, g, b) = rgb;
        // Ensure strong, crisp contrast even on very dark album covers (like Uska Hi Banana).
        let lr = ((r as u16 * 45 + 255 * 55) / 100) as u8;
        let lg = ((g as u16 * 45 + 255 * 55) / 100) as u8;
        let lb = ((b as u16 * 45 + 255 * 55) / 100) as u8;
        let css = format!(
            ".iv2-lyrics-panel {{ \
                background: linear-gradient(180deg, rgba({r},{g},{b},0.26) 0%, rgba({r},{g},{b},0.07) 55%, #0B100E 100%); \
            }} \
            .iv2-lyrics-capsule {{ \
                background-color: rgba({r},{g},{b},0.20); \
            }} \
            button.iv2-lyric-line.active label.iv2-lyric-text {{ \
                color: rgb({lr},{lg},{lb}); \
            }} \
            button.iv2-lyrics-play {{ \
                background-color: rgb({lr},{lg},{lb}); \
                color: #141210; \
            }} \
            button.iv2-lyrics-seg-btn.active {{ \
                background-color: rgb({lr},{lg},{lb}); \
                color: #141210; \
            }} \
            button.iv2-lyrics-back-pill {{ \
                background-color: rgb({lr},{lg},{lb}); \
                color: #141210; \
            }}"
        );
        self.tint_provider.load_from_data(&css);
        self.eq_area.queue_draw();
        self.prog_area.queue_draw();
    }

    fn update_seg_ui(&self) {
        let plain = self.plain_mode.get();
        if plain {
            self.synced_btn.remove_css_class("active");
            self.plain_btn.add_css_class("active");
        } else {
            self.synced_btn.add_css_class("active");
            self.plain_btn.remove_css_class("active");
        }
        self.synced_btn.set_sensitive(self.has_synced.get());
    }

    fn clear_lines(&self) {
        self.smooth_scroll.snap(0.0);
        while let Some(c) = self.lines_box.first_child() {
            self.lines_box.remove(&c);
        }
        self.lines.borrow_mut().clear();
        self.line_btns.borrow_mut().clear();
        self.active_idx.set(None);
    }

    fn populate(&self, data: LyricsData) {
        self.has_synced.set(data.synced);
        self.plain_mode.set(!data.synced);
        self.source_lbl.set_label(data.source);
        self.source_lbl.set_visible(true);
        self.update_seg_ui();
        *self.lines.borrow_mut() = data.lines;
        self.rebuild_lines();
        self.body_stack.set_visible_child_name("lines");
    }

    fn rebuild_lines(&self) {
        self.smooth_scroll.snap(0.0);
        while let Some(c) = self.lines_box.first_child() {
            self.lines_box.remove(&c);
        }
        self.line_btns.borrow_mut().clear();
        self.active_idx.set(None);

        let plain = self.plain_mode.get();
        let lines = self.lines.borrow().clone();
        for line in &lines {
            let btn = Button::new();
            btn.add_css_class("iv2-lyric-line");
            if plain {
                btn.add_css_class("is-plain");
            }
            btn.set_halign(Align::Fill);
            btn.set_hexpand(true);
            btn.set_can_focus(false);

            let row = GtkBox::new(Orientation::Horizontal, 8);
            row.set_hexpand(true);
            let lbl = Label::new(Some(&line.text));
            lbl.add_css_class("iv2-lyric-text");
            lbl.set_halign(Align::Start);
            lbl.set_hexpand(true);
            lbl.set_xalign(0.0);
            lbl.set_wrap(true);
            lbl.set_wrap_mode(gtk4::pango::WrapMode::Word);
            row.append(&lbl);

            if !plain {
                if let Some(t) = line.time_secs {
                    let ts = Label::new(Some(&fmt_mm_ss(t)));
                    ts.add_css_class("iv2-lyric-ts");
                    ts.set_valign(Align::Center);
                    ts.set_halign(Align::End);
                    row.append(&ts);
                    let tx = self.cmd_tx.clone();
                    let p = self.clone();
                    btn.connect_clicked(move |_| {
                        p.auto_follow.set(true);
                        p.back_to_line_btn.set_visible(false);
                        let _ = tx.try_send(BackendCommand::Seek(t));
                    });
                }
            }

            btn.set_child(Some(&row));
            self.lines_box.append(&btn);
            self.line_btns.borrow_mut().push(btn);
        }

        if !plain && self.has_synced.get() {
            if let Some(idx) = lyrics::active_line_index(&lines, self.last_elapsed.get()) {
                self.active_idx.set(Some(idx));
                self.apply_distance_classes(idx);
                self.scroll_to_idx(idx, true);
            }
        }
    }

    fn apply_distance_classes(&self, active: usize) {
        let btns = self.line_btns.borrow();
        for (i, b) in btns.iter().enumerate() {
            for cls in ["active", "dist-1", "dist-2", "dist-3"] {
                b.remove_css_class(cls);
            }
            if i == active {
                b.add_css_class("active");
            } else {
                let d = i.abs_diff(active);
                if d == 1 {
                    b.add_css_class("dist-1");
                } else if d == 2 {
                    b.add_css_class("dist-2");
                } else {
                    b.add_css_class("dist-3");
                }
            }
        }
    }

    fn scroll_to_idx(&self, idx: usize, allow_snap: bool) {
        let Some(target_btn) = self.line_btns.borrow().get(idx).cloned() else {
            return;
        };
        let lb = self.lines_box.clone();
        let sc = self.scroll.clone();
        let ss = self.smooth_scroll.clone();
        let scroll_now = move |snap: bool| {
            let adj = sc.vadjustment();
            if adj.upper() <= adj.page_size() + 1.0 {
                return false;
            }
            if let Some(b) = target_btn.compute_bounds(&lb) {
                if b.height() > 0.0 {
                    let center = (adj.page_size() - b.height() as f64) * 0.36;
                    let target = (b.y() as f64 - center).max(0.0);
                    if snap {
                        ss.snap(target);
                    } else {
                        ss.to(target);
                    }
                    return true;
                }
            }
            false
        };
        if !scroll_now(allow_snap) {
            let attempts = Rc::new(Cell::new(0u8));
            glib::timeout_add_local(std::time::Duration::from_millis(50), move || {
                let tries = attempts.get().saturating_add(1);
                attempts.set(tries);
                if scroll_now(true) || tries >= 8 {
                    glib::ControlFlow::Break
                } else {
                    glib::ControlFlow::Continue
                }
            });
        }
    }
}

fn fmt_mm_ss(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

fn extract_tint_from_texture(tex: &Texture) -> Option<(u8, u8, u8)> {
    let bytes = tex.save_to_png_bytes();
    let loader = PixbufLoader::new();
    loader.write(&bytes).ok()?;
    loader.close().ok()?;
    let pb = loader.pixbuf()?;
    let tiny = pb.scale_simple(1, 1, InterpType::Bilinear)?;
    let pixels = tiny.read_pixel_bytes();
    let data = pixels.as_ref();
    if data.len() < 3 {
        return None;
    }
    // Keep tint pleasantly saturated & readable against dark surface; fall back to warm
    // peach if the cover is nearly pure black/grey.
    let (r, g, b) = (data[0] as u16, data[1] as u16, data[2] as u16);
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    if max_c < 70 || max_c.saturating_sub(min_c) < 12 {
        return Some(DEFAULT_TINT);
    }
    let scale = if max_c < 175 { 175.0 / max_c as f32 } else { 1.0 };
    Some((
        (r as f32 * scale).min(255.0) as u8,
        (g as f32 * scale).min(255.0) as u8,
        (b as f32 * scale).min(255.0) as u8,
    ))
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
