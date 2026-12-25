//! Single integrated 44px Dynamic Island v2 pill (`design/screens/00-pill-states.png`).
//!
//! States rendered on one unified pill surface (never split into separate pills):
//! - Idle: workspaces + clock + Wi-Fi (only when connected) + battery
//! - Idle, music playing: workspaces + clock + warm music chip + Wi-Fi + battery
//! - OSD (volume/brightness): icon + 150x8 thin bar + percentage (auto-hides)
//! - Recording: danger dot + "Recording" + MM:SS (click pill to stop)
//! - Timer: "Timer" + accent MM:SS

use crate::pill_data::{BatteryInfo, WorkspaceInfo};
use gtk4::cairo;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, ContentFit, DrawingArea, Label, Orientation, Picture, Stack,
    StackTransitionType,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsdKind {
    Volume,
    Brightness,
}

#[derive(Clone)]
pub struct IslandPill {
    pub stack: Stack,
    ws_box: GtkBox,
    clock_label: Label,
    music_chip: GtkBox,
    music_art_pic: Picture,
    music_art_fallback: GtkBox,
    music_title: Label,
    music_eq: DrawingArea,
    wifi_icon: Label,
    battery_box: GtkBox,
    battery_bar: DrawingArea,
    battery_pct: Label,
    battery_bolt: Label,
    drop_dot_btn: Button,

    rec_time_label: Label,
    timer_time_label: Label,
    pub timer_dismiss_btn: Button,

    osd_icon: Label,
    osd_bar: DrawingArea,
    osd_pct_label: Label,
    toast_icon: Label,
    toast_text: Label,
    toast_extra: Label,

    battery_state: Rc<Cell<u8>>,
    battery_charging: Rc<Cell<bool>>,
    osd_pct: Rc<Cell<u8>>,
    osd_muted: Rc<Cell<bool>>,
    osd_gen: Rc<Cell<u64>>,
    eq_levels: Rc<RefCell<[f64; 3]>>,

    on_switch_ws: Rc<RefCell<Option<Rc<dyn Fn(String)>>>>,
    ws_buttons: Rc<RefCell<Vec<(String, Button)>>>,
    pub on_drop_click: Button,
}

impl IslandPill {
    pub fn new() -> Self {
        let stack = Stack::new();
        stack.add_css_class("island-pill-stack");
        stack.set_transition_type(StackTransitionType::Crossfade);
        stack.set_transition_duration(140);
        stack.set_hhomogeneous(false);
        stack.set_vhomogeneous(false);
        stack.set_halign(Align::Center);
        stack.set_valign(Align::Center);
        stack.set_size_request(-1, 44);

        // ------------------------------------------------------------------
        // Page 1: IDLE (with optional middle Music chip when playing)
        // ------------------------------------------------------------------
        let idle_row = GtkBox::new(Orientation::Horizontal, 14);
        idle_row.add_css_class("island-pill-row");
        idle_row.set_halign(Align::Center);
        idle_row.set_valign(Align::Center);
        idle_row.set_size_request(-1, 44);

        let ws_box = GtkBox::new(Orientation::Horizontal, 6);
        ws_box.add_css_class("island-ws-box");
        ws_box.set_valign(Align::Center);

        let clock_label = Label::new(Some("00:00"));
        clock_label.add_css_class("island-clock");
        clock_label.set_valign(Align::Center);

        // Music-in-pill chip (shown ONLY while MPD is playing)
        let music_chip = GtkBox::new(Orientation::Horizontal, 8);
        music_chip.add_css_class("island-music-chip");
        music_chip.set_valign(Align::Center);
        music_chip.set_visible(false);

        let music_art_fallback = GtkBox::new(Orientation::Horizontal, 0);
        music_art_fallback.add_css_class("island-music-art");
        music_art_fallback.set_size_request(30, 30);
        music_art_fallback.set_valign(Align::Center);
        music_art_fallback.set_overflow(gtk4::Overflow::Hidden);

        let music_art_pic = Picture::new();
        music_art_pic.set_content_fit(ContentFit::Cover);
        music_art_pic.set_can_shrink(true);
        music_art_pic.set_size_request(30, 30);
        music_art_pic.set_visible(false);
        music_art_fallback.append(&music_art_pic);

        let music_title = Label::new(Some(""));
        music_title.add_css_class("island-music-title");
        music_title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        music_title.set_max_width_chars(16);
        music_title.set_valign(Align::Center);

        let eq_levels = Rc::new(RefCell::new([0.45_f64, 0.95_f64, 0.65_f64]));
        let music_eq = DrawingArea::new();
        music_eq.set_content_width(15);
        music_eq.set_content_height(18);
        music_eq.set_valign(Align::Center);
        {
            let lvls = eq_levels.clone();
            music_eq.set_draw_func(move |_area, cr, _w, h| {
                // DESIGN.md warm token (#F2B8A0)
                cr.set_source_rgb(0.949, 0.722, 0.627);
                let arr = *lvls.borrow();
                for (i, &lvl) in arr.iter().enumerate() {
                    let bar_h = (lvl.clamp(0.2, 1.0) * (h as f64)).max(4.0);
                    let x = (i as f64) * 6.0;
                    let y = (h as f64 - bar_h) / 2.0;
                    draw_round_rect(cr, x, y, 3.0, bar_h, 1.5);
                    let _ = cr.fill();
                }
            });
        }

        music_chip.append(&music_art_fallback);
        music_chip.append(&music_title);
        music_chip.append(&music_eq);

        let wifi_icon = Label::new(Some("󰤨"));
        wifi_icon.add_css_class("island-wifi-icon");
        wifi_icon.set_valign(Align::Center);
        wifi_icon.set_visible(false);

        let battery_state = Rc::new(Cell::new(0_u8));
        let battery_charging = Rc::new(Cell::new(false));
        let battery_box = GtkBox::new(Orientation::Horizontal, 6);
        battery_box.set_valign(Align::Center);
        battery_box.set_visible(false);

        let battery_bar = DrawingArea::new();
        battery_bar.set_content_width(24);
        battery_bar.set_content_height(12);
        battery_bar.set_valign(Align::Center);
        {
            let pct_r = battery_state.clone();
            let chg_r = battery_charging.clone();
            battery_bar.set_draw_func(move |_area, cr, w, h| {
                let wf = w as f64;
                let hf = h as f64;
                let pct = (pct_r.get().min(100) as f64) / 100.0;
                // Outline (#BEC9C4)
                cr.set_source_rgb(0.745, 0.788, 0.769);
                cr.set_line_width(1.5);
                draw_round_rect(cr, 0.75, 0.75, wf - 1.5, hf - 1.5, 3.5);
                let _ = cr.stroke();
                // Fill (#5EDBB8, or danger #FFB4AB when <= 15% and discharging)
                if pct_r.get() <= 15 && !chg_r.get() {
                    cr.set_source_rgb(1.0, 0.706, 0.671);
                } else {
                    cr.set_source_rgb(0.369, 0.859, 0.722);
                }
                let inner_max = (wf - 6.0).max(0.0);
                let fill_w = (inner_max * pct).max(if pct > 0.0 { 2.0 } else { 0.0 });
                if fill_w > 0.0 {
                    draw_round_rect(cr, 3.0, 3.0, fill_w, (hf - 6.0).max(2.0), 1.5);
                    let _ = cr.fill();
                }
            });
        }

        let battery_pct = Label::new(Some(""));
        battery_pct.add_css_class("island-battery-pct");
        battery_pct.set_valign(Align::Center);

        let battery_bolt = Label::new(Some(""));
        battery_bolt.add_css_class("island-battery-bolt");
        battery_bolt.set_valign(Align::Center);
        battery_bolt.set_visible(false);

        battery_box.append(&battery_bar);
        battery_box.append(&battery_pct);
        battery_box.append(&battery_bolt);

        let drop_dot_btn = Button::with_label("󰆏 0");
        drop_dot_btn.add_css_class("island-drop-badge");
        drop_dot_btn.set_can_focus(false);
        drop_dot_btn.set_valign(Align::Center);
        drop_dot_btn.set_visible(false);
        drop_dot_btn.set_tooltip_text(Some("Open Drop Tray"));

        idle_row.append(&ws_box);
        idle_row.append(&clock_label);
        idle_row.append(&music_chip);
        idle_row.append(&wifi_icon);
        idle_row.append(&battery_box);
        idle_row.append(&drop_dot_btn);

        // ------------------------------------------------------------------
        // Page 2: RECORDING (no stop button — clicking pill stops it)
        // ------------------------------------------------------------------
        let rec_row = GtkBox::new(Orientation::Horizontal, 10);
        rec_row.add_css_class("island-pill-row");
        rec_row.set_halign(Align::Center);
        rec_row.set_valign(Align::Center);
        rec_row.set_size_request(-1, 44);

        let rec_dot = GtkBox::new(Orientation::Horizontal, 0);
        rec_dot.add_css_class("island-rec-dot");
        rec_dot.set_size_request(10, 10);
        rec_dot.set_valign(Align::Center);

        let rec_lbl = Label::new(Some("Recording"));
        rec_lbl.add_css_class("island-rec-word");
        rec_lbl.set_valign(Align::Center);

        let rec_time_label = Label::new(Some("00:00"));
        rec_time_label.add_css_class("island-rec-time");
        rec_time_label.set_valign(Align::Center);

        rec_row.append(&rec_dot);
        rec_row.append(&rec_lbl);
        rec_row.append(&rec_time_label);

        // ------------------------------------------------------------------
        // Page 3: TIMER
        // ------------------------------------------------------------------
        let timer_row = GtkBox::new(Orientation::Horizontal, 10);
        timer_row.add_css_class("island-pill-row");
        timer_row.set_halign(Align::Center);
        timer_row.set_valign(Align::Center);
        timer_row.set_size_request(-1, 44);

        let timer_lbl = Label::new(Some("Timer"));
        timer_lbl.add_css_class("island-timer-word");
        timer_lbl.set_valign(Align::Center);

        let timer_time_label = Label::new(Some("00:00"));
        timer_time_label.add_css_class("island-timer-time");
        timer_time_label.set_valign(Align::Center);

        timer_row.append(&timer_lbl);
        timer_row.append(&timer_time_label);

        // ------------------------------------------------------------------
        // Page 4: OSD (plain thin 150x8 bar, radius 4, no handle)
        // ------------------------------------------------------------------
        let osd_row = GtkBox::new(Orientation::Horizontal, 12);
        osd_row.add_css_class("island-pill-row");
        osd_row.set_halign(Align::Center);
        osd_row.set_valign(Align::Center);
        osd_row.set_size_request(-1, 44);

        let osd_icon = Label::new(Some("󰕾"));
        osd_icon.add_css_class("island-osd-icon");
        osd_icon.set_valign(Align::Center);

        let osd_pct = Rc::new(Cell::new(0_u8));
        let osd_muted = Rc::new(Cell::new(false));
        let osd_bar = DrawingArea::new();
        osd_bar.set_content_width(150);
        osd_bar.set_content_height(8);
        osd_bar.set_valign(Align::Center);
        {
            let pct_r = osd_pct.clone();
            let muted_r = osd_muted.clone();
            osd_bar.set_draw_func(move |_area, cr, w, h| {
                let wf = w as f64;
                let hf = h as f64;
                // Track (#303634)
                cr.set_source_rgb(0.188, 0.212, 0.204);
                draw_round_rect(cr, 0.0, 0.0, wf, hf, 4.0);
                let _ = cr.fill();
                // Fill (#5EDBB8) unless muted
                if !muted_r.get() {
                    let fill_w = wf * (pct_r.get().min(100) as f64 / 100.0);
                    if fill_w > 0.0 {
                        cr.set_source_rgb(0.369, 0.859, 0.722);
                        draw_round_rect(cr, 0.0, 0.0, fill_w.max(8.0).min(wf), hf, 4.0);
                        let _ = cr.fill();
                    }
                }
            });
        }

        let osd_pct_label = Label::new(Some("0%"));
        osd_pct_label.add_css_class("island-osd-pct");
        osd_pct_label.set_valign(Align::Center);

        osd_row.append(&osd_icon);
        osd_row.append(&osd_bar);
        osd_row.append(&osd_pct_label);

        // ------------------------------------------------------------------
        // Page 5: TRANSIENT PILL TOAST (Mic muted, Copied, BT connected)
        // ------------------------------------------------------------------
        let toast_row = GtkBox::new(Orientation::Horizontal, 10);
        toast_row.add_css_class("island-pill-row");
        toast_row.set_halign(Align::Center);
        toast_row.set_valign(Align::Center);
        toast_row.set_size_request(-1, 44);

        let toast_icon = Label::new(Some("󰄬"));
        toast_icon.add_css_class("island-toast-icon");
        toast_icon.set_valign(Align::Center);

        let toast_text = Label::new(Some(""));
        toast_text.add_css_class("island-toast-text");
        toast_text.set_valign(Align::Center);

        let toast_extra = Label::new(Some(""));
        toast_extra.add_css_class("island-toast-extra");
        toast_extra.set_valign(Align::Center);
        toast_extra.set_visible(false);

        toast_row.append(&toast_icon);
        toast_row.append(&toast_text);
        toast_row.append(&toast_extra);

        // ------------------------------------------------------------------
        // Page 6: TIMER FINISHED ("Time is up" + Dismiss)
        // ------------------------------------------------------------------
        let done_row = GtkBox::new(Orientation::Horizontal, 12);
        done_row.add_css_class("island-pill-row");
        done_row.set_halign(Align::Center);
        done_row.set_valign(Align::Center);
        done_row.set_size_request(-1, 44);

        let done_lbl = Label::new(Some("Time is up"));
        done_lbl.add_css_class("island-timer-time");
        done_lbl.set_valign(Align::Center);

        let timer_dismiss_btn = Button::with_label("Dismiss");
        timer_dismiss_btn.add_css_class("iv2-pill-dismiss");
        timer_dismiss_btn.set_can_focus(false);
        timer_dismiss_btn.set_valign(Align::Center);

        done_row.append(&done_lbl);
        done_row.append(&timer_dismiss_btn);

        stack.add_named(&idle_row, Some("idle"));
        stack.add_named(&rec_row, Some("recording"));
        stack.add_named(&timer_row, Some("timer"));
        stack.add_named(&osd_row, Some("osd"));
        stack.add_named(&toast_row, Some("toast"));
        stack.add_named(&done_row, Some("timer_done"));
        stack.set_visible_child_name("idle");

        Self {
            stack,
            ws_box,
            clock_label,
            music_chip,
            music_art_pic,
            music_art_fallback,
            music_title,
            music_eq,
            wifi_icon,
            battery_box,
            battery_bar,
            battery_pct,
            battery_bolt,
            drop_dot_btn: drop_dot_btn.clone(),
            rec_time_label,
            timer_time_label,
            timer_dismiss_btn,
            osd_icon,
            osd_bar,
            osd_pct_label,
            toast_icon,
            toast_text,
            toast_extra,
            battery_state,
            battery_charging,
            osd_pct,
            osd_muted,
            osd_gen: Rc::new(Cell::new(0)),
            eq_levels,
            on_switch_ws: Rc::new(RefCell::new(None)),
            ws_buttons: Rc::new(RefCell::new(Vec::new())),
            on_drop_click: drop_dot_btn,
        }
    }

    pub fn set_on_switch_workspace(&self, cb: impl Fn(String) + 'static) {
        *self.on_switch_ws.borrow_mut() = Some(Rc::new(cb));
    }

    pub fn set_clock(&self, hh_mm: &str) {
        self.clock_label.set_label(hh_mm);
    }

    pub fn set_wifi_connected(&self, connected: bool) {
        self.wifi_icon.set_visible(connected);
    }

    pub fn set_battery(&self, info: Option<BatteryInfo>) {
        match info {
            Some(bat) => {
                let plugged = bat.is_plugged_in();
                let low = bat.capacity <= 15 && !plugged;
                self.battery_state.set(bat.capacity);
                self.battery_charging.set(plugged);
                self.battery_pct.set_label(&format!("{}", bat.capacity));
                self.battery_bolt.set_visible(plugged);
                if low {
                    self.battery_pct.add_css_class("low");
                } else {
                    self.battery_pct.remove_css_class("low");
                }
                if plugged {
                    self.battery_pct.add_css_class("charging");
                } else {
                    self.battery_pct.remove_css_class("charging");
                }
                self.battery_bar.queue_draw();
                self.battery_box.set_visible(true);
            }
            None => {
                self.battery_box.set_visible(false);
            }
        }
    }

    pub fn set_workspaces(&self, workspaces: &[WorkspaceInfo]) {
        // Reuse existing buttons whenever the list of workspace names matches
        // so GTK4 CSS transitions play smoothly (matching Waybar's 300ms fade/morph)
        // instead of snapping by destroying and recreating widgets.
        let mut cache = self.ws_buttons.borrow_mut();
        let same_names = cache.len() == workspaces.len()
            && cache
                .iter()
                .zip(workspaces.iter())
                .all(|((cached_name, _), ws)| cached_name == &ws.name);

        if !same_names {
            while let Some(child) = self.ws_box.first_child() {
                self.ws_box.remove(&child);
            }
            cache.clear();
            for ws in workspaces {
                let btn = Button::new();
                btn.add_css_class("island-ws-dot");
                btn.set_can_focus(false);
                btn.set_valign(Align::Center);
                btn.set_tooltip_text(Some(&format!("Workspace {}", ws.name)));
                let target = ws.name.clone();
                let cb_ref = self.on_switch_ws.clone();
                btn.connect_clicked(move |_| {
                    if let Some(cb) = cb_ref.borrow().as_ref() {
                        cb(target.clone());
                    }
                });
                self.ws_box.append(&btn);
                cache.push((ws.name.clone(), btn));
            }
        }

        for ((_, btn), ws) in cache.iter().zip(workspaces.iter()) {
            if ws.focused {
                btn.add_css_class("focused");
            } else {
                btn.remove_css_class("focused");
            }
            if ws.urgent {
                btn.add_css_class("urgent");
            } else {
                btn.remove_css_class("urgent");
            }
        }
    }

    pub fn set_music(&self, playing: bool, title: &str) {
        if playing && !title.trim().is_empty() {
            self.music_title.set_label(title.trim());
            self.music_chip.set_visible(true);
        } else {
            self.music_chip.set_visible(false);
        }
    }

    pub fn set_music_art(&self, paintable: Option<&gtk4::gdk::Paintable>) {
        if let Some(p) = paintable {
            self.music_art_pic.set_paintable(Some(p));
            self.music_art_pic.set_visible(true);
            let _ = &self.music_art_fallback;
        } else {
            self.music_art_pic.set_paintable(None::<&gtk4::gdk::Paintable>);
            self.music_art_pic.set_visible(false);
        }
    }

    pub fn set_eq_bars(&self, bars: &[f64]) {
        let mut out = [0.35_f64, 0.55_f64, 0.40_f64];
        if !bars.is_empty() {
            let step = (bars.len() / 3).max(1);
            out[0] = bars.first().copied().unwrap_or(0.35).clamp(0.2, 1.0);
            out[1] = bars.get(step).copied().unwrap_or(out[0]).clamp(0.2, 1.0);
            out[2] = bars.get(step * 2).copied().unwrap_or(out[1]).clamp(0.2, 1.0);
        }
        *self.eq_levels.borrow_mut() = out;
        if self.music_chip.is_visible() {
            self.music_eq.queue_draw();
        }
    }

    pub fn set_drop_count(&self, count: usize) {
        if count > 0 {
            self.drop_dot_btn.set_label(&format!("󰆏 {count}"));
            self.drop_dot_btn.set_visible(true);
        } else {
            self.drop_dot_btn.set_visible(false);
        }
    }

    pub fn sync_mode(&self, recording: bool, rec_mm_ss: &str, timer_active: bool, timer_mm_ss: &str) {
        let cur = self.stack.visible_child_name();
        if matches!(cur.as_deref(), Some("osd" | "toast" | "timer_done")) {
            return;
        }
        if recording {
            self.rec_time_label.set_label(rec_mm_ss);
            self.stack.set_visible_child_name("recording");
        } else if timer_active {
            self.timer_time_label.set_label(timer_mm_ss);
            self.stack.set_visible_child_name("timer");
        } else {
            self.stack.set_visible_child_name("idle");
        }
    }

    pub fn show_osd(&self, kind: OsdKind, pct: u8, muted: bool, restore: impl Fn(&IslandPill) + 'static) {
        let clamped = pct.min(100);
        let glyph = match kind {
            OsdKind::Volume => {
                if muted || clamped == 0 {
                    "󰝟"
                } else {
                    "󰕾"
                }
            }
            OsdKind::Brightness => "󰃠",
        };
        self.osd_icon.set_label(glyph);
        self.osd_pct.set(clamped);
        self.osd_muted.set(muted);
        self.osd_pct_label.set_label(&if muted {
            "Muted".to_string()
        } else {
            format!("{clamped}%")
        });
        self.osd_bar.queue_draw();
        self.stack.set_visible_child_name("osd");
        self.schedule_restore(1600, restore);
    }

    pub fn show_pill_toast(
        &self,
        icon: &str,
        text: &str,
        extra: Option<&str>,
        is_danger: bool,
        restore: impl Fn(&IslandPill) + 'static,
    ) {
        self.toast_icon.set_label(icon);
        if is_danger {
            self.toast_icon.add_css_class("danger");
            self.toast_icon.remove_css_class("accent");
        } else {
            self.toast_icon.add_css_class("accent");
            self.toast_icon.remove_css_class("danger");
        }
        self.toast_text.set_label(text);
        if let Some(ex) = extra.filter(|s| !s.is_empty()) {
            self.toast_extra.set_label(ex);
            self.toast_extra.set_visible(true);
        } else {
            self.toast_extra.set_visible(false);
        }
        self.stack.set_visible_child_name("toast");
        self.schedule_restore(1800, restore);
    }

    pub fn show_timer_finished(&self) {
        self.osd_gen.set(self.osd_gen.get().wrapping_add(1));
        self.stack.set_visible_child_name("timer_done");
    }

    fn schedule_restore(&self, ms: u64, restore: impl Fn(&IslandPill) + 'static) {
        let token = self.osd_gen.get().wrapping_add(1);
        self.osd_gen.set(token);
        let this = self.clone();
        glib::timeout_add_local_once(Duration::from_millis(ms), move || {
            if this.osd_gen.get() != token {
                return;
            }
            this.stack.set_visible_child_name("idle");
            restore(&this);
        });
    }
}

fn draw_round_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let radius = r.min(w / 2.0).min(h / 2.0);
    let deg = std::f64::consts::PI / 180.0;
    cr.new_sub_path();
    cr.arc(x + w - radius, y + radius, radius, -90.0 * deg, 0.0);
    cr.arc(x + w - radius, y + h - radius, radius, 0.0, 90.0 * deg);
    cr.arc(x + radius, y + h - radius, radius, 90.0 * deg, 180.0 * deg);
    cr.arc(x + radius, y + radius, radius, 180.0 * deg, 270.0 * deg);
    cr.close_path();
}
