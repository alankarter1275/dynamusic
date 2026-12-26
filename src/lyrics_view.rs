//! Island v2 synced lyrics card inside the Music room.
//!
//! Shows embedded ID3v2 (`SYLT`/`USLT`), sidecar `.lrc`, or cached `lrclib.net`
//! lyrics with smooth frame-synced scrolling and click-to-seek.

use crate::island_widgets::SmoothScroll;
use crate::lyrics::{self, LyricLine, LyricsData};
use crate::mpd_client::BackendCommand;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Button, Label, Orientation, ScrolledWindow, Stack};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

#[derive(Clone)]
pub struct LyricsPanel {
    pub container: GtkBox,
    title_lbl: Label,
    artist_lbl: Label,
    source_lbl: Label,
    lines_box: GtkBox,
    scroll: ScrolledWindow,
    empty_lbl: Label,
    smooth_scroll: SmoothScroll,
    lines: Rc<RefCell<Vec<LyricLine>>>,
    line_btns: Rc<RefCell<Vec<Button>>>,
    active_idx: Rc<Cell<Option<usize>>>,
    last_elapsed: Rc<Cell<f64>>,
    load_gen: Rc<Cell<u64>>,
    loaded_key: Rc<RefCell<String>>,
    cmd_tx: async_channel::Sender<BackendCommand>,
}

impl LyricsPanel {
    pub fn new(view_stack: Stack, cmd_tx: async_channel::Sender<BackendCommand>) -> Self {
        let container = GtkBox::new(Orientation::Vertical, 12);
        container.add_css_class("iv2-lyrics-panel");
        container.set_hexpand(true);
        container.set_vexpand(true);

        // Header: circular back + title/artist + tiny source chip
        let hdr = GtkBox::new(Orientation::Horizontal, 10);
        hdr.set_valign(Align::Center);
        let back_btn = Button::with_label("‹");
        back_btn.add_css_class("iv2-round-btn");
        back_btn.set_size_request(40, 40);
        back_btn.set_valign(Align::Center);
        back_btn.set_can_focus(false);
        back_btn.set_tooltip_text(Some("Back to Player"));
        {
            let vs = view_stack;
            back_btn.connect_clicked(move |_| {
                vs.set_visible_child_name("player_page");
            });
        }

        let meta = GtkBox::new(Orientation::Vertical, 1);
        meta.set_hexpand(true);
        let title_lbl = Label::new(Some("Lyrics"));
        title_lbl.add_css_class("iv2-tile-title");
        title_lbl.set_halign(Align::Start);
        title_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        let artist_lbl = Label::new(Some(""));
        artist_lbl.add_css_class("iv2-meta");
        artist_lbl.set_halign(Align::Start);
        artist_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        meta.append(&title_lbl);
        meta.append(&artist_lbl);

        let source_lbl = Label::new(Some(""));
        source_lbl.add_css_class("iv2-lyrics-badge");
        source_lbl.set_valign(Align::Center);
        source_lbl.set_visible(false);

        hdr.append(&back_btn);
        hdr.append(&meta);
        hdr.append(&source_lbl);

        let scroll = ScrolledWindow::new();
        scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        scroll.set_vexpand(true);
        scroll.set_hexpand(true);
        let lines_box = GtkBox::new(Orientation::Vertical, 4);
        lines_box.set_margin_top(12);
        lines_box.set_margin_bottom(120);
        scroll.set_child(Some(&lines_box));
        let smooth_scroll = SmoothScroll::new(&scroll, scroll.vadjustment());

        let empty_lbl = Label::new(Some("No lyrics found"));
        empty_lbl.add_css_class("iv2-sub");
        empty_lbl.set_halign(Align::Center);
        empty_lbl.set_valign(Align::Center);
        empty_lbl.set_vexpand(true);
        empty_lbl.set_visible(false);

        container.append(&hdr);
        container.append(&empty_lbl);
        container.append(&scroll);

        Self {
            container,
            title_lbl,
            artist_lbl,
            source_lbl,
            lines_box,
            scroll,
            empty_lbl,
            smooth_scroll,
            lines: Rc::new(RefCell::new(Vec::new())),
            line_btns: Rc::new(RefCell::new(Vec::new())),
            active_idx: Rc::new(Cell::new(None)),
            last_elapsed: Rc::new(Cell::new(0.0)),
            load_gen: Rc::new(Cell::new(0)),
            loaded_key: Rc::new(RefCell::new(String::new())),
            cmd_tx,
        }
    }

    pub fn load_for_track(
        &self,
        audio_path: Option<PathBuf>,
        artist: &str,
        title: &str,
        duration_secs: f64,
    ) {
        let key = format!("{artist}|{title}|{}", audio_path.as_ref().map(|p| p.display().to_string()).unwrap_or_default());
        if *self.loaded_key.borrow() == key && !self.lines.borrow().is_empty() {
            return;
        }
        *self.loaded_key.borrow_mut() = key;
        self.title_lbl.set_label(if title.is_empty() { "Lyrics" } else { title });
        self.artist_lbl.set_label(artist);
        self.source_lbl.set_visible(false);
        self.clear_lines();

        if title.trim().is_empty() {
            self.empty_lbl.set_label("Nothing playing");
            self.empty_lbl.set_visible(true);
            return;
        }

        self.empty_lbl.set_label("Loading lyrics…");
        self.empty_lbl.set_visible(true);

        let token = self.load_gen.get().wrapping_add(1);
        self.load_gen.set(token);
        let artist_s = artist.to_string();
        let title_s = title.to_string();
        let (tx, rx) = async_channel::bounded::<Option<LyricsData>>(1);
        std::thread::spawn(move || {
            let res = lyrics::load_lyrics(audio_path.as_deref(), &artist_s, &title_s, duration_secs);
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
                        this.empty_lbl.set_label("No lyrics found");
                        this.empty_lbl.set_visible(true);
                    }
                }
            }
        });
    }

    pub fn update_elapsed(&self, elapsed_secs: f64) {
        self.last_elapsed.set(elapsed_secs);
        let lines = self.lines.borrow();
        let Some(next) = lyrics::active_line_index(&lines, elapsed_secs) else {
            return;
        };
        drop(lines);
        if self.active_idx.get() == Some(next) {
            return;
        }
        let btns = self.line_btns.borrow();
        if let Some(old) = self.active_idx.get().and_then(|i| btns.get(i)) {
            old.remove_css_class("active");
        }
        if let Some(new_w) = btns.get(next) {
            new_w.add_css_class("active");
            self.active_idx.set(Some(next));
            let w_clone = new_w.clone();
            let lb_clone = self.lines_box.clone();
            let sc_clone = self.scroll.clone();
            let ss_clone = self.smooth_scroll.clone();
            let scroll_now = move |snap: bool| {
                let adj = sc_clone.vadjustment();
                if adj.upper() <= adj.page_size() + 1.0 {
                    return false;
                }
                if let Some(b) = w_clone.compute_bounds(&lb_clone) {
                    if b.height() > 0.0 {
                        // Keep active big lyric line comfortably centered (Pixel Player style).
                        let center = (adj.page_size() - b.height() as f64) * 0.42;
                        let target = (b.y() as f64 - center).max(0.0);
                        if snap {
                            ss_clone.snap(target);
                        } else {
                            ss_clone.to(target);
                        }
                        return true;
                    }
                }
                false
            };
            if !scroll_now(false) {
                let attempts = Rc::new(Cell::new(0u8));
                let s_fn = scroll_now;
                glib::timeout_add_local(std::time::Duration::from_millis(50), move || {
                    let tries = attempts.get().saturating_add(1);
                    attempts.set(tries);
                    if s_fn(true) || tries >= 8 {
                        glib::ControlFlow::Break
                    } else {
                        glib::ControlFlow::Continue
                    }
                });
            }
        }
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
        self.clear_lines();
        self.empty_lbl.set_visible(false);
        self.source_lbl.set_label(data.source);
        self.source_lbl.set_visible(true);

        for line in &data.lines {
            let btn = Button::new();
            btn.add_css_class("iv2-lyric-line");
            btn.set_halign(Align::Fill);
            btn.set_hexpand(true);
            btn.set_can_focus(false);
            let lbl = Label::new(Some(&line.text));
            lbl.set_halign(Align::Start);
            lbl.set_hexpand(true);
            lbl.set_xalign(0.0);
            lbl.set_wrap(true);
            lbl.set_wrap_mode(gtk4::pango::WrapMode::Word);
            btn.set_child(Some(&lbl));
            if let Some(t) = line.time_secs {
                let tx = self.cmd_tx.clone();
                btn.connect_clicked(move |_| {
                    let _ = tx.try_send(BackendCommand::Seek(t));
                });
            }
            self.lines_box.append(&btn);
            self.line_btns.borrow_mut().push(btn);
        }
        *self.lines.borrow_mut() = data.lines;
        if data.synced {
            self.update_elapsed(self.last_elapsed.get());
        }
    }
}
