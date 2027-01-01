//! Single integrated 44px Dynamic Island v2 pill (`design/screens/00-live-activities.png`).
//!
//! Layout inside one unified pill surface (never split into separate pills):
//! - Left (always visible): workspace dots + clock
//! - Middle (live activities carousel): Music, Recording, Timer, TimerDone, Drop Tray
//!   - 0 active: hidden
//!   - 1 active: front capsule (`176x36`)
//!   - 2 active: newest in front, 1st tucked on the left as a `34px` circle (`8px` behind)
//!   - 3+ active: newest in front, 1st tucked left, 2nd tucked right; cycles in a loop
//!   - Two-finger horizontal swipe, scroll wheel, or clicking a side circle cycles activities
//! - Right (always visible): Coffee mode (when on), DND (when on), Wi-Fi (when connected), battery
//! - Transient OSD (volume/brightness) and quick pill toasts take over temporarily, then return.

use crate::activity_strip::{ActivityStrip, StripItemSpec};
use crate::pill_data::{BatteryInfo, WorkspaceInfo};
use gtk4::cairo;
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, ContentFit, DrawingArea, EventControllerMotion,
    EventControllerScroll, EventControllerScrollFlags, GestureClick, Label, Orientation, Overlay,
    Picture, Stack, StackTransitionType,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

const WS_ANIM_MS: f64 = 200.0;
const WS_DOT_SMALL: f64 = 8.0;
const WS_DOT_ACTIVE: f64 = 18.0;
const WS_DOT_GAP: f64 = 6.0;
const WS_DOT_H: f64 = 8.0;
const WS_DOT_EXTRA: f64 = WS_DOT_ACTIVE - WS_DOT_SMALL; // 10.0

const SWIPE_COOLDOWN_MS: u128 = 260;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsdKind {
    Volume,
    Brightness,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LiveActivity {
    Music,
    Recording,
    Timer,
    TimerDone,
    Tray,
}

/// Physical strip with alternating middle insertion:
/// - 1st: `[A]` (active = A)
/// - 2nd: `[A, B]` (A on left, B active)
/// - 3rd: `[A, C, B]` (A on left, C active, B on right)
/// - 4th: `[A, C, D, B]` (A, C on left, D active, B on right)
/// - 5th: `[A, C, E, D, B]` (A, C on left, E active, D, B on right)
/// Swiping/clicking expands any item right in its own physical slot (no wrapping).
#[derive(Debug, Clone, Default)]
pub struct ActivityOrder {
    order: Vec<LiveActivity>,
    active_idx: usize,
    focus_history: Vec<LiveActivity>,
}

impl ActivityOrder {
    fn touch_history(&mut self, act: LiveActivity) {
        self.focus_history.retain(|&a| a != act);
        self.focus_history.push(act);
    }

    pub fn set_active(&mut self, act: LiveActivity, active: bool) -> bool {
        let pos = self.order.iter().position(|&a| a == act);
        if active {
            if pos.is_some() {
                return false;
            }
            if self.order.is_empty() {
                self.order.push(act);
                self.active_idx = 0;
            } else {
                // Put the old middle on the side with fewer circles, or left if equal.
                let left_count = self.active_idx;
                let right_count = self.order.len().saturating_sub(self.active_idx + 1);
                if left_count <= right_count {
                    let insert_at = (self.active_idx + 1).min(self.order.len());
                    self.order.insert(insert_at, act);
                    self.active_idx = insert_at;
                } else {
                    let insert_at = self.active_idx.min(self.order.len());
                    self.order.insert(insert_at, act);
                    self.active_idx = insert_at;
                }
            }
            self.touch_history(act);
            true
        } else {
            let Some(i) = pos else {
                return false;
            };
            let was_focused = i == self.active_idx;
            self.order.remove(i);
            self.focus_history.retain(|&a| a != act);
            if self.order.is_empty() {
                self.active_idx = 0;
            } else if was_focused {
                // Restore the previously focused activity still in the strip.
                if let Some(prev_idx) = self
                    .focus_history
                    .iter()
                    .rev()
                    .find_map(|&a| self.order.iter().position(|&x| x == a))
                {
                    self.active_idx = prev_idx;
                } else if self.active_idx >= self.order.len() {
                    self.active_idx = self.order.len() - 1;
                }
            } else if i < self.active_idx {
                self.active_idx -= 1;
            }
            true
        }
    }

    pub fn replace_and_focus(&mut self, old: LiveActivity, new: LiveActivity) {
        if let Some(i) = self.order.iter().position(|&a| a == old) {
            self.order[i] = new;
            self.active_idx = i;
            self.focus_history.retain(|&a| a != old && a != new);
            self.focus_history.push(new);
        } else {
            self.set_active(new, true);
        }
    }

    pub fn step(&mut self, delta: i32) -> bool {
        let n = self.order.len();
        if n <= 1 || delta == 0 {
            return false;
        }
        let next = (self.active_idx as isize + delta as isize).clamp(0, (n - 1) as isize) as usize;
        if next == self.active_idx {
            return false;
        }
        self.active_idx = next;
        let act = self.order[next];
        self.touch_history(act);
        true
    }

    pub fn select(&mut self, act: LiveActivity) -> bool {
        if let Some(p) = self.order.iter().position(|&a| a == act) {
            if p != self.active_idx {
                self.active_idx = p;
                self.touch_history(act);
                return true;
            }
        }
        false
    }

    pub fn items(&self) -> &[LiveActivity] {
        &self.order
    }

    pub fn front(&self) -> Option<LiveActivity> {
        self.order.get(self.active_idx).copied()
    }
}

#[derive(Clone)]
struct WsDotState {
    name: String,
    focused: bool,
    urgent: bool,
    start_w: f64,
    cur_w: f64,
    target_w: f64,
    start_scale: f64,
    cur_scale: f64,
    target_scale: f64,
}

#[derive(Clone)]
pub struct IslandPill {
    pub stack: Stack,
    pub ws_area: DrawingArea,
    ws_dots: Rc<RefCell<Vec<WsDotState>>>,
    ws_anim_gen: Rc<Cell<u64>>,
    ws_hover_idx: Rc<Cell<Option<usize>>>,
    pub clock_label: Label,

    // Single continuous-focus live activity strip (zero nested Revealers)
    activity_strip: ActivityStrip,
    strip_specs: Vec<StripItemSpec>,
    host_expanded: Rc<Cell<bool>>,
    music_art_pic: Picture,
    music_art_fallback: Overlay,
    music_title: Label,
    music_eq: DrawingArea,
    rec_word_lbl: Label,
    rec_time_label: Label,
    rec_dot: GtkBox,
    rec_hovered: Rc<Cell<bool>>,
    timer_time_label: Label,
    pub timer_dismiss_btn: Button,
    tray_label: Label,
    pub on_drop_click: Button,

    // Live activity data + carousel state
    activities: Rc<RefCell<ActivityOrder>>,
    music_playing: Rc<Cell<bool>>,
    music_title_txt: Rc<RefCell<String>>,
    rec_active: Rc<Cell<bool>>,
    rec_text: Rc<RefCell<String>>,
    timer_active: Rc<Cell<bool>>,
    timer_done: Rc<Cell<bool>>,
    timer_text: Rc<RefCell<String>>,
    tray_count: Rc<Cell<usize>>,
    eq_levels: Rc<RefCell<[f64; 3]>>,

    // Right status icons (visible only when active/connected)
    coffee_icon: Label,
    dnd_icon: Label,
    wifi_icon: Label,
    battery_box: GtkBox,
    battery_bar: DrawingArea,
    battery_pct: Label,

    // Transient OSD / pill toast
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

    on_switch_ws: Rc<RefCell<Option<Rc<dyn Fn(String)>>>>,
    on_bounds_change: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
}

impl IslandPill {
    pub fn new() -> Self {
        let stack = Stack::new();
        stack.add_css_class("island-pill-stack");
        stack.set_transition_type(StackTransitionType::Crossfade);
        stack.set_transition_duration(120);
        stack.set_hhomogeneous(false);
        stack.set_vhomogeneous(false);
        stack.set_halign(Align::Center);
        stack.set_valign(Align::Center);
        stack.set_size_request(-1, 44);

        // ------------------------------------------------------------------
        // Page 1: ALWAYS-VISIBLE OUTER PILL (left • live carousel • right)
        // Use spacing=0 so the live strip Revealer opens/closes from exact 0px
        // with no frame-0 jump when transitioning 0 <-> 1 active items.
        // ------------------------------------------------------------------
        let idle_row = GtkBox::new(Orientation::Horizontal, 0);
        idle_row.add_css_class("island-pill-row");
        idle_row.set_halign(Align::Center);
        idle_row.set_valign(Align::Center);
        idle_row.set_size_request(-1, 44);

        let ws_dots: Rc<RefCell<Vec<WsDotState>>> = Rc::new(RefCell::new(Vec::new()));
        let ws_anim_gen: Rc<Cell<u64>> = Rc::new(Cell::new(0));
        let ws_hover_idx: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
        let on_switch_ws: Rc<RefCell<Option<Rc<dyn Fn(String)>>>> = Rc::new(RefCell::new(None));

        let ws_area = DrawingArea::new();
        ws_area.add_css_class("island-ws-area");
        ws_area.set_content_height(24);
        ws_area.set_content_width(0);
        ws_area.set_valign(Align::Center);
        {
            let dots_r = ws_dots.clone();
            let hover_r = ws_hover_idx.clone();
            ws_area.set_draw_func(move |_area, cr, _w, h| {
                let dots = dots_r.borrow();
                if dots.is_empty() {
                    return;
                }
                let cy = (h as f64 - WS_DOT_H) / 2.0;
                let weight_sum: f64 = dots.iter().map(|d| d.cur_w.max(0.0)).sum();
                let hovered = hover_r.get();
                let mut x = 0.0_f64;
                for (i, d) in dots.iter().enumerate() {
                    let frac = if weight_sum > 1e-6 {
                        (d.cur_w.max(0.0) / weight_sum).clamp(0.0, 1.0)
                    } else if d.focused {
                        1.0
                    } else {
                        0.0
                    };
                    let dot_w = (WS_DOT_SMALL + WS_DOT_EXTRA * frac) * d.cur_scale.clamp(0.0, 1.0);
                    let dot_h = WS_DOT_H * (0.35 + 0.65 * d.cur_scale.clamp(0.0, 1.0));
                    let dot_y = (h as f64 - dot_h) / 2.0;
                    let pal = crate::theme::active_palette();
                    let base_rgb = if d.urgent {
                        pal.danger
                    } else if hovered == Some(i) {
                        pal.text_dim
                    } else {
                        pal.text_faint
                    };
                    let r = lerp(base_rgb.0, pal.accent.0, frac);
                    let g = lerp(base_rgb.1, pal.accent.1, frac);
                    let b = lerp(base_rgb.2, pal.accent.2, frac);
                    if dot_w > 0.5 {
                        cr.set_source_rgba(r, g, b, d.cur_scale.clamp(0.0, 1.0));
                        draw_round_rect(
                            cr,
                            x,
                            dot_y.max(cy - 1.0),
                            dot_w,
                            dot_h,
                            (dot_h / 2.0).min(4.0),
                        );
                        let _ = cr.fill();
                        x += dot_w + WS_DOT_GAP * d.cur_scale.clamp(0.0, 1.0);
                    }
                }
            });
        }
        {
            let click = GestureClick::new();
            click.set_button(1);
            let dots_r = ws_dots.clone();
            let cb_r = on_switch_ws.clone();
            click.connect_pressed(move |_, _, px, _| {
                let dots = dots_r.borrow();
                if dots.is_empty() {
                    return;
                }
                let weight_sum: f64 = dots.iter().map(|d| d.cur_w.max(0.0)).sum();
                let mut x = 0.0_f64;
                let mut target: Option<String> = None;
                for d in dots.iter() {
                    let frac = if weight_sum > 1e-6 {
                        (d.cur_w.max(0.0) / weight_sum).clamp(0.0, 1.0)
                    } else if d.focused {
                        1.0
                    } else {
                        0.0
                    };
                    let dot_w = WS_DOT_SMALL + WS_DOT_EXTRA * frac;
                    if px >= x - WS_DOT_GAP * 0.5 && px <= x + dot_w + WS_DOT_GAP * 0.5 {
                        target = Some(d.name.clone());
                        break;
                    }
                    x += dot_w + WS_DOT_GAP;
                }
                drop(dots);
                if let Some(name) = target {
                    if let Some(cb) = cb_r.borrow().as_ref() {
                        cb(name);
                    }
                }
            });
            ws_area.add_controller(click);
        }
        {
            let motion = EventControllerMotion::new();
            let dots_r = ws_dots.clone();
            let hover_r = ws_hover_idx.clone();
            let area_r = ws_area.clone();
            motion.connect_motion(move |_, px, _| {
                let dots = dots_r.borrow();
                let weight_sum: f64 = dots.iter().map(|d| d.cur_w.max(0.0)).sum();
                let mut x = 0.0_f64;
                let mut found = None;
                for (i, d) in dots.iter().enumerate() {
                    let frac = if weight_sum > 1e-6 {
                        (d.cur_w.max(0.0) / weight_sum).clamp(0.0, 1.0)
                    } else if d.focused {
                        1.0
                    } else {
                        0.0
                    };
                    let dot_w = WS_DOT_SMALL + WS_DOT_EXTRA * frac;
                    if px >= x - WS_DOT_GAP * 0.5 && px <= x + dot_w + WS_DOT_GAP * 0.5 {
                        found = Some(i);
                        break;
                    }
                    x += dot_w + WS_DOT_GAP;
                }
                if hover_r.get() != found {
                    hover_r.set(found);
                    area_r.queue_draw();
                }
            });
            let hover_leave = ws_hover_idx.clone();
            let area_leave = ws_area.clone();
            motion.connect_leave(move |_| {
                if hover_leave.get().is_some() {
                    hover_leave.set(None);
                    area_leave.queue_draw();
                }
            });
            ws_area.add_controller(motion);
        }

        let clock_label = Label::new(Some("00:00"));
        clock_label.add_css_class("island-clock");
        clock_label.set_valign(Align::Center);

        // ------------------------------------------------------------------
        // Live Activities custom strip: single continuous focus/presence float
        // per activity, 30px circles overlapping by 9px with 2px @island ring,
        // middle capsule capped at 200px (zero nested GtkRevealers!).
        // ------------------------------------------------------------------
        let activity_strip = ActivityStrip::new();
        let host_expanded = Rc::new(Cell::new(false));
        let rec_hovered = Rc::new(Cell::new(false));

        let rgba_of = |rgb: (f64, f64, f64)| -> gdk::RGBA {
            gdk::RGBA::new(rgb.0 as f32, rgb.1 as f32, rgb.2 as f32, 1.0)
        };

        // Music: 30x30 round art + title + EQ bars
        let music_art_fallback = Overlay::new();
        music_art_fallback.add_css_class("island-music-art");
        music_art_fallback.set_size_request(30, 30);
        music_art_fallback.set_valign(Align::Center);
        music_art_fallback.set_halign(Align::Center);
        music_art_fallback.set_overflow(gtk4::Overflow::Hidden);
        let art_spacer = GtkBox::new(Orientation::Horizontal, 0);
        art_spacer.set_size_request(30, 30);
        music_art_fallback.set_child(Some(&art_spacer));
        let music_art_pic = Picture::new();
        music_art_pic.set_content_fit(ContentFit::Cover);
        music_art_pic.set_can_shrink(true);
        music_art_pic.set_halign(Align::Fill);
        music_art_pic.set_valign(Align::Fill);
        music_art_pic.set_visible(false);
        music_art_fallback.add_overlay(&music_art_pic);

        let music_detail = GtkBox::new(Orientation::Horizontal, 6);
        music_detail.set_valign(Align::Center);
        let music_title = Label::new(Some(""));
        music_title.add_css_class("island-music-title");
        music_title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        music_title.set_max_width_chars(18);
        music_title.set_halign(Align::Start);
        music_title.set_hexpand(true);
        music_title.set_xalign(0.0);
        music_title.set_valign(Align::Center);
        let eq_levels = Rc::new(RefCell::new([0.45_f64, 0.95_f64, 0.65_f64]));
        let music_eq = DrawingArea::new();
        music_eq.set_content_width(15);
        music_eq.set_content_height(16);
        music_eq.set_valign(Align::Center);
        {
            let lvls = eq_levels.clone();
            music_eq.set_draw_func(move |_area, cr, _w, h| {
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
        music_detail.append(&music_title);
        music_detail.append(&music_eq);

        // Recording: red dot + "Recording 00:42" (crimson "Stop recording" on hover)
        let rec_dot_wrap = GtkBox::new(Orientation::Horizontal, 0);
        rec_dot_wrap.set_size_request(30, 30);
        rec_dot_wrap.set_halign(Align::Center);
        rec_dot_wrap.set_valign(Align::Center);
        let rec_dot = GtkBox::new(Orientation::Horizontal, 0);
        rec_dot.add_css_class("island-rec-dot");
        rec_dot.set_size_request(10, 10);
        rec_dot.set_halign(Align::Center);
        rec_dot.set_valign(Align::Center);
        rec_dot.set_hexpand(true);
        rec_dot_wrap.append(&rec_dot);
        let rec_detail = GtkBox::new(Orientation::Horizontal, 6);
        rec_detail.set_valign(Align::Center);
        let rec_word_lbl = Label::new(Some("Recording"));
        rec_word_lbl.add_css_class("island-rec-word");
        rec_word_lbl.set_valign(Align::Center);
        let rec_time_label = Label::new(Some("00:00"));
        rec_time_label.add_css_class("island-rec-time");
        rec_time_label.set_valign(Align::Center);
        rec_detail.append(&rec_word_lbl);
        rec_detail.append(&rec_time_label);

        // Timer: Cairo stopwatch + "Timer 04:59"
        let timer_ico = DrawingArea::new();
        timer_ico.set_content_width(30);
        timer_ico.set_content_height(30);
        timer_ico.set_halign(Align::Center);
        timer_ico.set_valign(Align::Center);
        timer_ico.set_draw_func(|_, cr, w, h| {
            let pal = crate::theme::active_palette();
            draw_stopwatch_icon(cr, w as f64 / 2.0, h as f64 / 2.0, pal.accent);
        });
        let timer_detail = GtkBox::new(Orientation::Horizontal, 6);
        timer_detail.set_valign(Align::Center);
        let timer_lbl = Label::new(Some("Timer"));
        timer_lbl.add_css_class("island-timer-word");
        timer_lbl.set_valign(Align::Center);
        let timer_time_label = Label::new(Some("00:00"));
        timer_time_label.add_css_class("island-timer-time");
        timer_time_label.set_valign(Align::Center);
        timer_detail.append(&timer_lbl);
        timer_detail.append(&timer_time_label);

        // Timer finished: compact "Done" + "Dismiss" pill (well under 200px)
        let done_ico = DrawingArea::new();
        done_ico.set_content_width(30);
        done_ico.set_content_height(30);
        done_ico.set_halign(Align::Center);
        done_ico.set_valign(Align::Center);
        done_ico.set_draw_func(|_, cr, w, h| {
            let pal = crate::theme::active_palette();
            draw_stopwatch_icon(cr, w as f64 / 2.0, h as f64 / 2.0, pal.on_accent);
        });
        let done_detail = GtkBox::new(Orientation::Horizontal, 6);
        done_detail.set_valign(Align::Center);
        let done_lbl = Label::new(Some("Done"));
        done_lbl.add_css_class("island-done-text");
        done_lbl.set_valign(Align::Center);
        let timer_dismiss_btn = Button::with_label("Dismiss");
        timer_dismiss_btn.add_css_class("island-done-dismiss-pill");
        timer_dismiss_btn.set_can_focus(false);
        timer_dismiss_btn.set_valign(Align::Center);
        done_detail.append(&done_lbl);
        done_detail.append(&timer_dismiss_btn);

        // Drop Tray: fanned mini-sheets + count
        let stack_ico = DrawingArea::new();
        stack_ico.set_content_width(22);
        stack_ico.set_content_height(15);
        stack_ico.set_valign(Align::Center);
        stack_ico.set_halign(Align::Center);
        stack_ico.set_draw_func(|_, cr, _, _| {
            let sheets: [(f64, (f64, f64, f64)); 3] = [
                (0.5, (1.0, 0.835, 0.604)),
                (6.5, (0.659, 0.796, 0.886)),
                (12.5, (1.0, 0.706, 0.671)),
            ];
            for (x, (r, g, b)) in sheets {
                draw_round_rect(cr, x, 1.0, 9.0, 13.0, 2.0);
                cr.set_source_rgb(r, g, b);
                let _ = cr.fill_preserve();
                cr.set_source_rgb(0.043, 0.063, 0.055);
                cr.set_line_width(1.1);
                let _ = cr.stroke();
            }
        });
        let tray_detail = GtkBox::new(Orientation::Horizontal, 0);
        tray_detail.set_valign(Align::Center);
        let tray_label = Label::new(Some("0"));
        tray_label.add_css_class("island-drop-count");
        tray_label.set_valign(Align::Center);
        tray_detail.append(&tray_label);

        let rec_hov_bg = rec_hovered.clone();
        let strip_specs = vec![
            StripItemSpec {
                act: LiveActivity::Music,
                icon: music_art_fallback.clone().upcast(),
                detail: music_detail.upcast(),
                right_pad: 10.0,
                detail_gap: 6.0,
                icon_size: 30.0,
                bg_color: Rc::new(move || rgba_of(crate::theme::active_palette().surface_high)),
            },
            StripItemSpec {
                act: LiveActivity::Recording,
                icon: rec_dot_wrap.upcast(),
                detail: rec_detail.upcast(),
                right_pad: 11.0,
                detail_gap: 0.0,
                icon_size: 30.0,
                bg_color: Rc::new(move || {
                    let pal = crate::theme::active_palette();
                    if rec_hov_bg.get() {
                        gdk::RGBA::new(
                            (pal.danger.0 * 0.42) as f32,
                            (pal.danger.1 * 0.30) as f32,
                            (pal.danger.2 * 0.30) as f32,
                            1.0,
                        )
                    } else {
                        gdk::RGBA::new(0.212, 0.125, 0.114, 1.0)
                    }
                }),
            },
            StripItemSpec {
                act: LiveActivity::Timer,
                icon: timer_ico.upcast(),
                detail: timer_detail.upcast(),
                right_pad: 11.0,
                detail_gap: 0.0,
                icon_size: 30.0,
                bg_color: Rc::new(move || rgba_of(crate::theme::active_palette().surface_high)),
            },
            StripItemSpec {
                act: LiveActivity::TimerDone,
                icon: done_ico.upcast(),
                detail: done_detail.upcast(),
                right_pad: 4.0,
                detail_gap: 0.0,
                icon_size: 30.0,
                bg_color: Rc::new(move || rgba_of(crate::theme::active_palette().accent)),
            },
            StripItemSpec {
                act: LiveActivity::Tray,
                icon: stack_ico.upcast(),
                detail: tray_detail.upcast(),
                right_pad: 10.0,
                detail_gap: 0.0,
                icon_size: 22.0,
                bg_color: Rc::new(move || {
                    let pal = crate::theme::active_palette();
                    rgba_of((
                        pal.island.0 * 0.78 + pal.accent.0 * 0.22,
                        pal.island.1 * 0.78 + pal.accent.1 * 0.22,
                        pal.island.2 * 0.78 + pal.accent.2 * 0.22,
                    ))
                }),
            },
        ];

        // Hidden dummy button preserved for legacy `on_drop_click` bindings if any.
        let on_drop_click = Button::new();
        on_drop_click.set_visible(false);

        // Right-side status icons (visible only when active/connected)
        let coffee_icon = Label::new(Some("󰅶"));
        coffee_icon.add_css_class("island-status-icon");
        coffee_icon.add_css_class("coffee");
        coffee_icon.set_valign(Align::Center);
        coffee_icon.set_tooltip_text(Some("Coffee mode · On"));
        coffee_icon.set_visible(false);

        let dnd_icon = Label::new(Some("󰂛"));
        dnd_icon.add_css_class("island-status-icon");
        dnd_icon.add_css_class("dnd");
        dnd_icon.set_valign(Align::Center);
        dnd_icon.set_tooltip_text(Some("Do not disturb · On"));
        dnd_icon.set_visible(false);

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
        battery_bar.set_content_width(31);
        battery_bar.set_content_height(18);
        battery_bar.set_valign(Align::Center);
        {
            let pct_r = battery_state.clone();
            let chg_r = battery_charging.clone();
            battery_bar.set_draw_func(move |_area, cr, _w, _h| {
                let pct_u = pct_r.get().min(100);
                let pct = pct_u as f64 / 100.0;
                let chg = chg_r.get();
                let low = pct_u < 20 && !chg;

                let pal = crate::theme::active_palette();
                if low {
                    cr.set_source_rgb(pal.danger.0, pal.danger.1, pal.danger.2);
                } else {
                    cr.set_source_rgb(pal.text_dim.0, pal.text_dim.1, pal.text_dim.2);
                }
                cr.set_line_width(1.5);
                draw_round_rect(cr, 0.75, 2.75, 26.5, 12.5, 4.0);
                let _ = cr.stroke();
                draw_round_rect(cr, 29.0, 6.5, 2.0, 5.0, 1.0);
                let _ = cr.fill();

                if low {
                    cr.set_source_rgb(pal.danger.0, pal.danger.1, pal.danger.2);
                } else {
                    cr.set_source_rgb(pal.accent.0, pal.accent.1, pal.accent.2);
                }
                let fill_w = (22.0 * pct).max(if pct > 0.0 { 2.5 } else { 0.0 });
                if fill_w > 0.0 {
                    draw_round_rect(cr, 3.0, 5.0, fill_w, 8.0, 1.5);
                    let _ = cr.fill();
                }

                if chg {
                    let cx = 14.0_f64;
                    let bolt = [
                        (cx + 1.5, 0.8),
                        (cx - 4.2, 9.8),
                        (cx - 0.1, 9.8),
                        (cx - 1.5, 17.2),
                        (cx + 4.2, 8.2),
                        (cx + 0.1, 8.2),
                    ];
                    let trace = |cr: &cairo::Context| {
                        cr.new_path();
                        cr.move_to(bolt[0].0, bolt[0].1);
                        for &(px, py) in &bolt[1..] {
                            cr.line_to(px, py);
                        }
                        cr.close_path();
                    };
                    trace(cr);
                    cr.set_source_rgb(pal.island.0, pal.island.1, pal.island.2);
                    cr.set_line_width(3.0);
                    cr.set_line_join(cairo::LineJoin::Round);
                    let _ = cr.stroke_preserve();
                    cr.set_source_rgb(pal.text.0, pal.text.1, pal.text.2);
                    let _ = cr.fill();
                }
            });
        }

        let battery_pct = Label::new(Some(""));
        battery_pct.add_css_class("island-battery-pct");
        battery_pct.set_valign(Align::Center);
        battery_box.append(&battery_bar);
        battery_box.append(&battery_pct);

        let left_cluster = GtkBox::new(Orientation::Horizontal, 14);
        left_cluster.add_css_class("island-left-cluster");
        left_cluster.set_valign(Align::Center);
        left_cluster.append(&ws_area);
        left_cluster.append(&clock_label);

        let right_cluster = GtkBox::new(Orientation::Horizontal, 14);
        right_cluster.set_valign(Align::Center);
        right_cluster.append(&coffee_icon);
        right_cluster.append(&dnd_icon);
        right_cluster.append(&wifi_icon);
        right_cluster.append(&battery_box);

        idle_row.append(&left_cluster);
        idle_row.append(&activity_strip);
        idle_row.append(&right_cluster);

        // ------------------------------------------------------------------
        // Page 2: OSD (plain thin 150x8 bar, radius 4, no handle)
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
                let pal = crate::theme::active_palette();
                cr.set_source_rgb(pal.control.0, pal.control.1, pal.control.2);
                draw_round_rect(cr, 0.0, 0.0, wf, hf, 4.0);
                let _ = cr.fill();
                if !muted_r.get() {
                    let fill_w = wf * (pct_r.get().min(100) as f64 / 100.0);
                    if fill_w > 0.0 {
                        cr.set_source_rgb(pal.accent.0, pal.accent.1, pal.accent.2);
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
        // Page 3: TRANSIENT PILL TOAST (Mic muted, Copied, BT connected)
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

        stack.add_named(&idle_row, Some("idle"));
        stack.add_named(&osd_row, Some("osd"));
        stack.add_named(&toast_row, Some("toast"));
        stack.set_visible_child_name("idle");

        let pill = Self {
            stack,
            ws_area,
            ws_dots,
            ws_anim_gen,
            ws_hover_idx,
            clock_label,
            activity_strip,
            strip_specs,
            host_expanded,
            music_art_pic,
            music_art_fallback,
            music_title,
            music_eq,
            rec_word_lbl,
            rec_time_label,
            rec_dot,
            rec_hovered,
            timer_time_label,
            timer_dismiss_btn,
            tray_label,
            on_drop_click,
            activities: Rc::new(RefCell::new(ActivityOrder::default())),
            music_playing: Rc::new(Cell::new(false)),
            music_title_txt: Rc::new(RefCell::new(String::new())),
            rec_active: Rc::new(Cell::new(false)),
            rec_text: Rc::new(RefCell::new("00:00".to_string())),
            timer_active: Rc::new(Cell::new(false)),
            timer_done: Rc::new(Cell::new(false)),
            timer_text: Rc::new(RefCell::new("00:00".to_string())),
            tray_count: Rc::new(Cell::new(0)),
            eq_levels,
            coffee_icon,
            dnd_icon,
            wifi_icon,
            battery_box,
            battery_bar,
            battery_pct,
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
            on_switch_ws,
            on_bounds_change: Rc::new(RefCell::new(None)),
        };

        // Clicking an inactive circle focuses it (widening smoothly into the middle).
        {
            let click = GestureClick::new();
            click.set_button(1);
            let p = pill.clone();
            click.connect_pressed(move |gesture, _, x, y| {
                if let Some(act) = p.activity_strip.hit_activity(x, y) {
                    if p.activities.borrow().front() != Some(act) {
                        gesture.set_state(gtk4::EventSequenceState::Claimed);
                        p.select_activity(act);
                    }
                }
            });
            pill.activity_strip.add_controller(click);
        }

        // Hovering the focused Recording capsule turns it crimson "■ Stop recording".
        {
            let motion = EventControllerMotion::new();
            let p_move = pill.clone();
            motion.connect_motion(move |_, x, y| {
                let over_rec = p_move.activity_strip.hit_activity(x, y) == Some(LiveActivity::Recording)
                    && p_move.activities.borrow().front() == Some(LiveActivity::Recording);
                if p_move.rec_hovered.replace(over_rec) != over_rec {
                    p_move.refresh_live_ui();
                }
            });
            let p_leave = pill.clone();
            motion.connect_leave(move |_| {
                if p_leave.rec_hovered.replace(false) {
                    p_leave.refresh_live_ui();
                }
            });
            pill.activity_strip.add_controller(motion);
        }

        // Continuous finger-following two-finger horizontal swipe (respects natural scrolling:
        // swiping right gives dx < 0, which pulls in the left neighbor), with soft elastic give
        // at either end and smooth 350ms settle on release. Discrete wheel notches step cleanly.
        {
            let scroll = EventControllerScroll::new(
                EventControllerScrollFlags::HORIZONTAL | EventControllerScrollFlags::VERTICAL,
            );
            let in_gesture = Rc::new(Cell::new(false));
            let has_real_begin = Rc::new(Cell::new(false));
            let settle_gen = Rc::new(Cell::new(0_u64));
            let last_wheel = Rc::new(Cell::new(None::<Instant>));

            let p_begin = pill.clone();
            let ig_begin = in_gesture.clone();
            let hrb_begin = has_real_begin.clone();
            let sg_begin = settle_gen.clone();
            scroll.connect_scroll_begin(move |_| {
                if p_begin.activity_strip.logical_count() <= 1 {
                    return;
                }
                ig_begin.set(true);
                hrb_begin.set(true);
                sg_begin.set(sg_begin.get().wrapping_add(1));
                p_begin.activity_strip.begin_drag();
            });

            let p_sc = pill.clone();
            let ig_sc = in_gesture.clone();
            let hrb_sc = has_real_begin.clone();
            let sg_sc = settle_gen.clone();
            let lw_sc = last_wheel.clone();
            scroll.connect_scroll(move |ctrl, dx, dy| {
                if p_sc.activity_strip.logical_count() <= 1 {
                    return glib::Propagation::Proceed;
                }
                let primary = if dx.abs() >= dy.abs() * 0.6 { dx } else { 0.0 };
                if primary.abs() < 0.001 {
                    return glib::Propagation::Proceed;
                }
                // Physical mouse wheel notch -> single discrete step.
                if ctrl.unit() == gtk4::gdk::ScrollUnit::Wheel {
                    if let Some(prev) = lw_sc.get() {
                        if prev.elapsed().as_millis() < SWIPE_COOLDOWN_MS {
                            return glib::Propagation::Stop;
                        }
                    }
                    lw_sc.set(Some(Instant::now()));
                    p_sc.cycle(if primary > 0.0 { 1 } else { -1 });
                    return glib::Propagation::Stop;
                }

                // Touchpad smooth scroll (surface pixels) -> continuous finger tracking.
                if !ig_sc.get() {
                    ig_sc.set(true);
                    p_sc.activity_strip.begin_drag();
                }
                p_sc.activity_strip.update_drag(primary);

                // Only use the fallback settle timer when the compositor didn't emit `scroll_begin`,
                // so pausing fingers briefly mid-swipe never cuts the gesture off early.
                if !hrb_sc.get() {
                    let tok = sg_sc.get().wrapping_add(1);
                    sg_sc.set(tok);
                    let p_fb = p_sc.clone();
                    let ig_fb = ig_sc.clone();
                    let sg_fb = sg_sc.clone();
                    glib::timeout_add_local_once(Duration::from_millis(140), move || {
                        if sg_fb.get() == tok && ig_fb.replace(false) {
                            if let Some(act) = p_fb.activity_strip.end_drag() {
                                let mut ao = p_fb.activities.borrow_mut();
                                if ao.items().contains(&act) {
                                    ao.select(act);
                                }
                            }
                            if p_fb.activity_strip.take_pending_sync() {
                                p_fb.refresh_live_ui();
                            }
                        }
                    });
                }
                glib::Propagation::Stop
            });

            let p_end = pill.clone();
            let ig_end = in_gesture.clone();
            let hrb_end = has_real_begin.clone();
            let sg_end = settle_gen.clone();
            scroll.connect_scroll_end(move |_| {
                hrb_end.set(false);
                sg_end.set(sg_end.get().wrapping_add(1));
                if ig_end.replace(false) {
                    if let Some(act) = p_end.activity_strip.end_drag() {
                        let mut ao = p_end.activities.borrow_mut();
                        if ao.items().contains(&act) {
                            ao.select(act);
                        }
                    }
                    if p_end.activity_strip.take_pending_sync() {
                        p_end.refresh_live_ui();
                    }
                }
            });
            pill.activity_strip.add_controller(scroll);
        }

        pill
    }

    pub fn active_front_activity(&self) -> Option<LiveActivity> {
        self.activities.borrow().front()
    }

    pub fn set_host_expanded(&self, expanded: bool) {
        self.host_expanded.set(expanded);
    }

    pub fn hit_activity_in(&self, rel: &gtk4::Widget, x: f64, y: f64) -> Option<LiveActivity> {
        let b = self.activity_strip.compute_bounds(rel)?;
        let lx = x - b.x() as f64;
        let ly = y - b.y() as f64;
        if lx < 0.0 || ly < 0.0 || lx > b.width() as f64 || ly > b.height() as f64 {
            return None;
        }
        self.activity_strip.hit_activity(lx, ly)
    }

    pub fn is_front_chip(&self, w: &gtk4::Widget) -> bool {
        let Some(front) = self.activities.borrow().front() else {
            return false;
        };
        self.activity_strip.is_child_of_activity(w, front)
    }

    pub fn is_side_chip(&self, w: &gtk4::Widget) -> bool {
        self.activity_strip.is_child_of_any_side(w)
    }

    pub fn select_activity(&self, act: LiveActivity) {
        if self.activities.borrow_mut().select(act) {
            self.refresh_live_ui();
        }
    }

    pub fn cycle(&self, delta: i32) {
        if self.activities.borrow_mut().step(delta) {
            self.refresh_live_ui();
        }
    }

    pub fn set_on_switch_workspace(&self, cb: impl Fn(String) + 'static) {
        *self.on_switch_ws.borrow_mut() = Some(Rc::new(cb));
    }

    pub fn set_on_bounds_change(&self, cb: impl Fn() + 'static) {
        let rc: Rc<dyn Fn()> = Rc::new(cb);
        let rc_strip = rc.clone();
        self.activity_strip.set_on_bounds_change(move || rc_strip());
        *self.on_bounds_change.borrow_mut() = Some(rc);
    }

    fn notify_bounds_change(&self) {
        if let Some(cb) = self.on_bounds_change.borrow().clone() {
            cb();
        }
    }

    pub fn set_clock(&self, hh_mm: &str) {
        self.clock_label.set_label(hh_mm);
    }

    pub fn set_coffee_active(&self, active: bool) {
        if self.coffee_icon.is_visible() != active {
            self.coffee_icon.set_visible(active);
            self.notify_bounds_change();
        }
    }

    pub fn set_dnd_active(&self, active: bool) {
        if self.dnd_icon.is_visible() != active {
            self.dnd_icon.set_visible(active);
            self.notify_bounds_change();
        }
    }

    pub fn set_wifi_state(
        &self,
        connected: bool,
        bars: Option<u8>,
        dbm: Option<i32>,
        ssid: Option<&str>,
    ) {
        let glyph = crate::system::wifi_signal_glyph(bars.unwrap_or(4));
        if self.wifi_icon.label().as_str() != glyph {
            self.wifi_icon.set_label(glyph);
        }
        let tip = if connected {
            let name = ssid.unwrap_or("Wi-Fi");
            match (dbm, bars) {
                (Some(d), Some(b)) => Some(format!("{name} · {d} dBm ({b}/4)")),
                (Some(d), None) => Some(format!("{name} · {d} dBm")),
                (None, Some(b)) => Some(format!("{name} · {b}/4 bars")),
                (None, None) => Some(format!("{name} · Connected")),
            }
        } else {
            None
        };
        if self.wifi_icon.tooltip_text().as_deref() != tip.as_deref() {
            self.wifi_icon.set_tooltip_text(tip.as_deref());
        }
        if self.wifi_icon.is_visible() != connected {
            self.wifi_icon.set_visible(connected);
            self.notify_bounds_change();
        }
    }

    pub fn set_battery(&self, info: Option<BatteryInfo>) {
        match info {
            Some(bat) => {
                let plugged = bat.is_plugged_in();
                let low = bat.capacity < 20 && !plugged;
                self.battery_state.set(bat.capacity);
                self.battery_charging.set(plugged);
                self.battery_pct.set_label(&format!("{}%", bat.capacity));
                let state = match bat.status {
                    crate::pill_data::BatteryStatus::Charging => "Charging",
                    crate::pill_data::BatteryStatus::Full => "Full",
                    crate::pill_data::BatteryStatus::NotCharging if plugged => "Plugged in",
                    crate::pill_data::BatteryStatus::Discharging if low => "Low battery",
                    crate::pill_data::BatteryStatus::Discharging => "Discharging",
                    _ if plugged => "Plugged in",
                    _ => "Battery",
                };
                let tip = format!("{state} · {}%", bat.capacity);
                if self.battery_box.tooltip_text().as_deref() != Some(tip.as_str()) {
                    self.battery_box.set_tooltip_text(Some(&tip));
                }
                if low {
                    self.battery_pct.add_css_class("low");
                } else {
                    self.battery_pct.remove_css_class("low");
                }
                self.battery_bar.queue_draw();
                if !self.battery_box.is_visible() {
                    self.battery_box.set_visible(true);
                    self.notify_bounds_change();
                }
            }
            None => {
                self.battery_box.set_tooltip_text(None);
                if self.battery_box.is_visible() {
                    self.battery_box.set_visible(false);
                    self.notify_bounds_change();
                }
            }
        }
    }

    pub fn set_workspaces(&self, workspaces: &[WorkspaceInfo]) {
        let mut dots = self.ws_dots.borrow_mut();
        let was_empty = dots.is_empty();
        let same_names = dots.len() == workspaces.len()
            && dots
                .iter()
                .zip(workspaces.iter())
                .all(|(d, ws)| d.name == ws.name);

        let mut needs_anim = false;
        if !same_names {
            let prev: Vec<WsDotState> = std::mem::take(&mut *dots);
            for ws in workspaces {
                let target_w = if ws.focused { 1.0 } else { 0.0 };
                if let Some(old) = prev.iter().find(|p| p.name == ws.name) {
                    if (old.cur_w - target_w).abs() > 1e-4 || (old.cur_scale - 1.0).abs() > 1e-4 {
                        needs_anim = true;
                    }
                    dots.push(WsDotState {
                        name: ws.name.clone(),
                        focused: ws.focused,
                        urgent: ws.urgent,
                        start_w: old.cur_w,
                        cur_w: old.cur_w,
                        target_w,
                        start_scale: old.cur_scale,
                        cur_scale: old.cur_scale,
                        target_scale: 1.0,
                    });
                } else {
                    let init_scale = if was_empty { 1.0 } else { 0.0 };
                    let init_w = if was_empty { target_w } else { 0.0 };
                    if !was_empty {
                        needs_anim = true;
                    }
                    dots.push(WsDotState {
                        name: ws.name.clone(),
                        focused: ws.focused,
                        urgent: ws.urgent,
                        start_w: init_w,
                        cur_w: init_w,
                        target_w,
                        start_scale: init_scale,
                        cur_scale: init_scale,
                        target_scale: 1.0,
                    });
                }
            }
            if was_empty {
                let n = dots.len();
                let fixed_w = if n == 0 {
                    0
                } else {
                    ((n as f64) * WS_DOT_SMALL + ((n - 1) as f64) * WS_DOT_GAP + WS_DOT_EXTRA)
                        .round() as i32
                };
                self.ws_area.set_content_width(fixed_w);
                self.notify_bounds_change();
            }
        } else {
            for (d, ws) in dots.iter_mut().zip(workspaces.iter()) {
                let next_target = if ws.focused { 1.0 } else { 0.0 };
                if (d.target_w - next_target).abs() > 1e-4 {
                    d.start_w = d.cur_w;
                    d.target_w = next_target;
                    d.start_scale = d.cur_scale;
                    d.target_scale = 1.0;
                    needs_anim = true;
                }
                d.focused = ws.focused;
                d.urgent = ws.urgent;
            }
        }
        drop(dots);

        if !needs_anim {
            self.ws_area.queue_draw();
            if !same_names {
                self.notify_bounds_change();
            }
            return;
        }

        let token = self.ws_anim_gen.get().wrapping_add(1);
        self.ws_anim_gen.set(token);
        let start_us_cell = Rc::new(Cell::new(None::<i64>));
        let gen_r = self.ws_anim_gen.clone();
        let dots_r = self.ws_dots.clone();
        let on_bounds_r = self.on_bounds_change.clone();

        self.ws_area.add_tick_callback(move |area_r, clock| {
            if gen_r.get() != token {
                return glib::ControlFlow::Break;
            }
            let now_us = clock.frame_time();
            let start_us = match start_us_cell.get() {
                Some(s) => s,
                None => {
                    start_us_cell.set(Some(now_us));
                    now_us
                }
            };
            let elapsed_ms = ((now_us - start_us) as f64 / 1000.0).max(0.0);
            let raw_t = (elapsed_ms / WS_ANIM_MS).clamp(0.0, 1.0);
            let eased = 1.0 - (1.0 - raw_t).powi(3);

            let mut dots = dots_r.borrow_mut();
            let mut total_w = 0.0_f64;
            let weight_sum: f64 = dots
                .iter()
                .map(|d| lerp(d.start_w, d.target_w, eased).max(0.0))
                .sum();
            let mut visible_count = 0_usize;
            for d in dots.iter_mut() {
                d.cur_w = lerp(d.start_w, d.target_w, eased);
                d.cur_scale = lerp(d.start_scale, d.target_scale, eased);
                let frac = if weight_sum > 1e-6 {
                    (d.cur_w.max(0.0) / weight_sum).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                total_w += (WS_DOT_SMALL + WS_DOT_EXTRA * frac) * d.cur_scale.clamp(0.0, 1.0);
                if d.cur_scale > 0.02 {
                    visible_count += 1;
                }
            }
            if visible_count > 1 {
                total_w += dots
                    .iter()
                    .skip(1)
                    .map(|d| WS_DOT_GAP * d.cur_scale.clamp(0.0, 1.0))
                    .sum::<f64>();
            }
            let done = raw_t >= 1.0;
            if done {
                for d in dots.iter_mut() {
                    d.cur_w = d.target_w;
                    d.start_w = d.target_w;
                    d.cur_scale = d.target_scale;
                    d.start_scale = d.target_scale;
                }
            }
            let n = dots.len();
            let target_fixed = if done {
                if n == 0 {
                    0
                } else {
                    ((n as f64) * WS_DOT_SMALL + ((n - 1) as f64) * WS_DOT_GAP + WS_DOT_EXTRA)
                        .round() as i32
                }
            } else {
                total_w.round() as i32
            };
            drop(dots);
            if !same_names || done {
                area_r.set_content_width(target_fixed);
            }
            area_r.queue_draw();
            if done {
                if !same_names {
                    if let Some(cb) = on_bounds_r.borrow().clone() {
                        cb();
                    }
                }
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    pub fn set_music(&self, playing: bool, title: &str) {
        let active = playing && !title.trim().is_empty();
        self.music_playing.set(active);
        let mut title_changed = false;
        if active {
            let trimmed = title.trim();
            if *self.music_title_txt.borrow() != trimmed {
                *self.music_title_txt.borrow_mut() = trimmed.to_string();
                self.music_title.set_label(trimmed);
                title_changed = true;
            }
        }
        let changed = self.activities.borrow_mut().set_active(LiveActivity::Music, active);
        if changed {
            self.refresh_live_ui();
        } else if title_changed {
            self.activity_strip.refresh_widths(LiveActivity::Music);
        }
    }

    pub fn music_art_widget(&self) -> &Overlay {
        &self.music_art_fallback
    }

    pub fn has_music_art(&self) -> bool {
        self.music_art_pic.is_visible() && self.music_art_pic.paintable().is_some()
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
        if self.activities.borrow().front() == Some(LiveActivity::Music) {
            self.music_eq.queue_draw();
        }
    }

    pub fn set_drop_count(&self, count: usize) {
        self.tray_count.set(count);
        if count > 0 {
            self.tray_label.set_label(&format!("{count}"));
        }
        self.activities.borrow_mut().set_active(LiveActivity::Tray, count > 0);
        self.refresh_live_ui();
    }

    pub fn sync_mode(&self, recording: bool, rec_mm_ss: &str, timer_active: bool, timer_mm_ss: &str) {
        self.rec_active.set(recording);
        *self.rec_text.borrow_mut() = rec_mm_ss.to_string();
        if timer_active {
            self.timer_active.set(true);
            self.timer_done.set(false);
            *self.timer_text.borrow_mut() = timer_mm_ss.to_string();
        }
        self.activities.borrow_mut().set_active(LiveActivity::Recording, recording);
        self.activities.borrow_mut().set_active(LiveActivity::Timer, self.timer_active.get() && !self.timer_done.get());
        self.activities.borrow_mut().set_active(LiveActivity::TimerDone, self.timer_done.get());
        self.refresh_live_ui();
    }

    pub fn set_timer_state(&self, active: bool, timer_mm_ss: &str) {
        self.timer_active.set(active);
        if active {
            self.timer_done.set(false);
        }
        *self.timer_text.borrow_mut() = timer_mm_ss.to_string();
        if active {
            self.timer_time_label.set_label(timer_mm_ss);
        }
        self.activities.borrow_mut().set_active(LiveActivity::Timer, active);
        if active {
            self.activities.borrow_mut().set_active(LiveActivity::TimerDone, false);
        }
        self.refresh_live_ui();
    }

    pub fn dismiss_timer_done(&self) {
        self.timer_done.set(false);
        self.timer_active.set(false);
        self.activities.borrow_mut().set_active(LiveActivity::TimerDone, false);
        self.activities.borrow_mut().set_active(LiveActivity::Timer, false);
        self.refresh_live_ui();
    }

    pub fn sync_mode_force(&self, recording: bool, rec_mm_ss: &str, timer_active: bool, timer_mm_ss: &str) {
        self.timer_done.set(false);
        self.set_timer_state(timer_active, timer_mm_ss);
        self.sync_mode(recording, rec_mm_ss, timer_active, timer_mm_ss);
        self.stack.set_visible_child_name("idle");
    }

    pub fn show_timer_finished(&self) {
        self.timer_active.set(false);
        self.timer_done.set(true);
        self.activities.borrow_mut().replace_and_focus(LiveActivity::Timer, LiveActivity::TimerDone);
        self.refresh_live_ui();
        self.stack.set_visible_child_name("idle");
    }

    fn refresh_live_ui(&self) {
        let (items, front_opt) = {
            let ao = self.activities.borrow();
            (ao.items().to_vec(), ao.front())
        };

        // Update live text & recording crimson hover state before measuring capsule widths.
        let rec_hov = self.rec_hovered.get() && front_opt == Some(LiveActivity::Recording);
        if rec_hov {
            self.rec_dot.add_css_class("stop-square");
            self.rec_word_lbl.set_label("Stop recording");
            self.rec_time_label.set_visible(false);
        } else {
            self.rec_dot.remove_css_class("stop-square");
            self.rec_word_lbl.set_label("Recording");
            self.rec_time_label.set_label(&self.rec_text.borrow());
            self.rec_time_label.set_visible(true);
        }
        self.timer_time_label.set_label(&self.timer_text.borrow());

        // Never reset an active two-finger swipe on timer/recording ticks: refresh
        // labels and widths only, and defer structural open/close sync until end_drag().
        if self.activity_strip.is_dragging() {
            if self.activity_strip.logical_order() != items {
                self.activity_strip.mark_pending_sync();
            }
            self.activity_strip.refresh_all_widths();
            return;
        }

        let ordered_specs: Vec<StripItemSpec> = items
            .iter()
            .filter_map(|&act| self.strip_specs.iter().find(|s| s.act == act).cloned())
            .collect();
        // When a card is open (pill hidden behind it), snap immediately so closing
        // right after hitting Play lands on the exact settled pill layout & art spot.
        let animate = !self.host_expanded.get();
        self.activity_strip.sync_items(&ordered_specs, front_opt, animate);
        self.activity_strip.queue_draw();
        self.notify_bounds_change();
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
        self.notify_bounds_change();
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
        self.notify_bounds_change();
        self.schedule_restore(1800, restore);
    }

    fn schedule_restore(&self, ms: u64, restore: impl Fn(&IslandPill) + 'static) {
        let token = self.osd_gen.get().wrapping_add(1);
        self.osd_gen.set(token);
        let this = self.clone();
        glib::timeout_add_local_once(Duration::from_millis(ms), move || {
            if this.osd_gen.get() != token {
                return;
            }
            restore(&this);
        });
    }
}

fn draw_stopwatch_icon(cr: &cairo::Context, cx: f64, cy: f64, rgb: (f64, f64, f64)) {
    let r = 6.2;
    let body_y = cy + 1.0;
    cr.set_source_rgb(rgb.0, rgb.1, rgb.2);
    cr.set_line_width(1.7);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    // Main dial circle
    cr.new_sub_path();
    cr.arc(cx, body_y, r, 0.0, std::f64::consts::TAU);
    let _ = cr.stroke();
    // Top crown stem & bar
    cr.move_to(cx, body_y - r - 0.5);
    cr.line_to(cx, body_y - r - 2.6);
    cr.move_to(cx - 2.4, body_y - r - 2.6);
    cr.line_to(cx + 2.4, body_y - r - 2.6);
    let _ = cr.stroke();
    // Minute hand pointing gently up-right
    cr.move_to(cx, body_y);
    cr.line_to(cx + 2.6, body_y - 2.6);
    cr.move_to(cx, body_y);
    cr.line_to(cx, body_y - 3.6);
    let _ = cr.stroke();
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_activity_strip_alternates_left_and_right_around_middle() {
        let mut ao = ActivityOrder::default();
        assert_eq!(ao.front(), None);

        // 1st -> [M]
        ao.set_active(LiveActivity::Music, true);
        assert_eq!(ao.items(), &[LiveActivity::Music]);
        assert_eq!(ao.front(), Some(LiveActivity::Music));

        // 2nd -> [M, T] (1st on left, 2nd in middle)
        ao.set_active(LiveActivity::Timer, true);
        assert_eq!(ao.items(), &[LiveActivity::Music, LiveActivity::Timer]);
        assert_eq!(ao.front(), Some(LiveActivity::Timer));

        // 3rd -> [M, D, T] (1st left, 3rd middle, 2nd right)
        ao.set_active(LiveActivity::Tray, true);
        assert_eq!(
            ao.items(),
            &[LiveActivity::Music, LiveActivity::Tray, LiveActivity::Timer]
        );
        assert_eq!(ao.front(), Some(LiveActivity::Tray));

        // 4th -> [M, D, R, T] (3rd joins 1st on left, 4th middle, 2nd right)
        ao.set_active(LiveActivity::Recording, true);
        assert_eq!(
            ao.items(),
            &[
                LiveActivity::Music,
                LiveActivity::Tray,
                LiveActivity::Recording,
                LiveActivity::Timer
            ]
        );
        assert_eq!(ao.front(), Some(LiveActivity::Recording));

        // 5th -> [M, D, F, R, T] (4th joins 2nd on right, 5th middle)
        ao.set_active(LiveActivity::TimerDone, true);
        assert_eq!(
            ao.items(),
            &[
                LiveActivity::Music,
                LiveActivity::Tray,
                LiveActivity::TimerDone,
                LiveActivity::Recording,
                LiveActivity::Timer
            ]
        );
        assert_eq!(ao.front(), Some(LiveActivity::TimerDone));

        // Swipe left/right moves across physical slots without wrapping
        assert!(ao.step(-1));
        assert_eq!(ao.front(), Some(LiveActivity::Tray));
        assert!(ao.step(-1));
        assert_eq!(ao.front(), Some(LiveActivity::Music));
        assert!(!ao.step(-1));
        assert!(ao.select(LiveActivity::Timer));
        assert!(!ao.step(1));
    }

    #[test]
    fn test_pause_resume_keeps_same_side() {
        let mut ao = ActivityOrder::default();
        ao.set_active(LiveActivity::Recording, true);
        ao.set_active(LiveActivity::Music, true);
        assert_eq!(ao.items(), &[LiveActivity::Recording, LiveActivity::Music]);

        // Pause music, then resume -> must return to the RIGHT of Recording every time!
        ao.set_active(LiveActivity::Music, false);
        assert_eq!(ao.items(), &[LiveActivity::Recording]);
        ao.set_active(LiveActivity::Music, true);
        assert_eq!(ao.items(), &[LiveActivity::Recording, LiveActivity::Music]);

        ao.set_active(LiveActivity::Music, false);
        ao.set_active(LiveActivity::Music, true);
        assert_eq!(ao.items(), &[LiveActivity::Recording, LiveActivity::Music]);
    }

    #[test]
    fn test_closing_middle_restores_previously_focused_activity() {
        let mut ao = ActivityOrder::default();
        ao.set_active(LiveActivity::Music, true);
        ao.set_active(LiveActivity::Timer, true);
        ao.set_active(LiveActivity::Tray, true);
        // Order: [M, Tray, T], focused: Tray, history: [M, T, Tray]
        assert_eq!(ao.front(), Some(LiveActivity::Tray));

        // Explicitly focus Music -> order unchanged, history: [T, Tray, M]
        assert!(ao.select(LiveActivity::Music));
        assert_eq!(
            ao.items(),
            &[LiveActivity::Music, LiveActivity::Tray, LiveActivity::Timer]
        );
        // Focus Tray again -> history: [T, M, Tray]
        assert!(ao.select(LiveActivity::Tray));
        // Close Tray -> must restore Music (previously focused), NOT Timer!
        ao.set_active(LiveActivity::Tray, false);
        assert_eq!(ao.front(), Some(LiveActivity::Music));
        assert_eq!(ao.items(), &[LiveActivity::Music, LiveActivity::Timer]);
    }
}
