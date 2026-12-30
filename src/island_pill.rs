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

use crate::pill_data::{BatteryInfo, WorkspaceInfo};
use gtk4::cairo;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, ContentFit, DrawingArea, EventControllerMotion,
    EventControllerScroll, EventControllerScrollFlags, GestureClick, Label, Orientation, Overlay,
    Picture, Revealer, RevealerTransitionType, Stack, StackTransitionType,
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

const SWIPE_THRESHOLD: f64 = 18.0;
const SWIPE_COOLDOWN_MS: u128 = 260;
const STRIP_ANIM_MS: u32 = 240;
const INNER_ANIM_MS: u32 = 210;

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
}

impl ActivityOrder {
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
                // Balance left vs right around the currently active slot so
                // pausing/resuming an item always puts it back on the same side:
                // [A] -> [A,B] -> [A,C,B] -> [A,C,D,B] -> [A,C,E,D,B].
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
            true
        } else {
            let Some(i) = pos else {
                return false;
            };
            self.order.remove(i);
            if self.order.is_empty() {
                self.active_idx = 0;
            } else if i < self.active_idx {
                self.active_idx -= 1;
            } else if self.active_idx >= self.order.len() {
                self.active_idx = self.order.len() - 1;
            }
            true
        }
    }

    pub fn replace_and_focus(&mut self, old: LiveActivity, new: LiveActivity) {
        if let Some(i) = self.order.iter().position(|&a| a == old) {
            self.order[i] = new;
            self.active_idx = i;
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
        true
    }

    pub fn select(&mut self, act: LiveActivity) -> bool {
        if let Some(p) = self.order.iter().position(|&a| a == act) {
            if p != self.active_idx {
                self.active_idx = p;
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
struct ActivitySlot {
    outer_rev: Revealer,
    root: GtkBox,
    revealer: Revealer,
    want_active: Rc<Cell<bool>>,
    want_front: Rc<Cell<bool>>,
    anim_gen: Rc<Cell<u64>>,
}

#[derive(Clone)]
pub struct IslandPill {
    pub stack: Stack,
    pub ws_area: DrawingArea,
    ws_dots: Rc<RefCell<Vec<WsDotState>>>,
    ws_anim_gen: Rc<Cell<u64>>,
    ws_hover_idx: Rc<Cell<Option<usize>>>,
    pub clock_label: Label,

    // Persistent smooth-expanding live activity slots (zero destroy/recreate jitter!)
    strip_rev: Revealer,
    strip_want_visible: Rc<Cell<bool>>,
    strip_anim_gen: Rc<Cell<u64>>,
    live_strip: GtkBox,
    slot_music: ActivitySlot,
    slot_rec: ActivitySlot,
    slot_timer: ActivitySlot,
    slot_done: ActivitySlot,
    slot_tray: ActivitySlot,
    pub music_chip: GtkBox,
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
        // Live Activities persistent strip with smooth 240ms outer + 210ms inner
        // Revealer expand/shrink (0 <-> 1 <-> 2+ with zero instant pops or jumps).
        // ------------------------------------------------------------------
        let strip_rev = Revealer::new();
        strip_rev.set_transition_type(RevealerTransitionType::SlideLeft);
        strip_rev.set_transition_duration(STRIP_ANIM_MS);
        strip_rev.set_valign(Align::Center);
        strip_rev.set_reveal_child(false);
        strip_rev.set_visible(false);
        let strip_want_visible = Rc::new(Cell::new(false));
        let strip_anim_gen = Rc::new(Cell::new(0_u64));

        let live_strip = GtkBox::new(Orientation::Horizontal, 0);
        live_strip.add_css_class("island-live-strip");
        live_strip.set_valign(Align::Center);
        live_strip.set_halign(Align::Start);
        strip_rev.set_child(Some(&live_strip));

        strip_rev.connect_child_revealed_notify(move |rev| {
            if !rev.reveals_child() && !rev.is_child_revealed() {
                rev.set_visible(false);
            }
        });

        let make_slot = |cls: &str| -> (Revealer, GtkBox, Revealer) {
            let outer_rev = Revealer::new();
            outer_rev.add_css_class("island-act-outer");
            outer_rev.set_overflow(gtk4::Overflow::Hidden);
            outer_rev.set_transition_type(RevealerTransitionType::SlideLeft);
            outer_rev.set_transition_duration(STRIP_ANIM_MS);
            outer_rev.set_valign(Align::Center);
            outer_rev.set_reveal_child(false);
            outer_rev.set_visible(false);

            let root = GtkBox::new(Orientation::Horizontal, 0);
            root.add_css_class("island-act-slot");
            root.add_css_class(cls);
            root.set_valign(Align::Center);
            root.set_halign(Align::Start);
            root.set_opacity(0.0);

            let rev = Revealer::new();
            rev.set_transition_type(RevealerTransitionType::SlideLeft);
            rev.set_transition_duration(INNER_ANIM_MS);
            rev.set_valign(Align::Center);
            rev.set_reveal_child(false);

            outer_rev.set_child(Some(&root));
            outer_rev.connect_child_revealed_notify(move |r| {
                if !r.reveals_child() && !r.is_child_revealed() {
                    r.set_visible(false);
                }
            });
            (outer_rev, root, rev)
        };

        let finish_slot = |outer_rev: Revealer, root: GtkBox, revealer: Revealer| ActivitySlot {
            outer_rev,
            root,
            revealer,
            want_active: Rc::new(Cell::new(false)),
            want_front: Rc::new(Cell::new(false)),
            anim_gen: Rc::new(Cell::new(0)),
        };

        // Slot: Music (30x30 round art flush with 3px border + smoothly revealed title & EQ)
        let (music_outer, music_root, music_rev) = make_slot("is-music");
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

        let music_rev_inner = GtkBox::new(Orientation::Horizontal, 8);
        music_rev_inner.add_css_class("island-act-inner-music");
        music_rev_inner.set_valign(Align::Center);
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
        music_rev_inner.append(&music_title);
        music_rev_inner.append(&music_eq);
        music_rev.set_child(Some(&music_rev_inner));
        music_root.append(&music_art_fallback);
        music_root.append(&music_rev);
        let music_chip = music_root.clone();
        let slot_music = finish_slot(music_outer, music_root, music_rev);

        // Slot: Recording (red dot + smoothly revealed "Recording 00:42" / crimson hover)
        let (rec_outer, rec_root, rec_rev) = make_slot("is-rec");
        let rec_dot_wrap = GtkBox::new(Orientation::Horizontal, 0);
        rec_dot_wrap.set_size_request(34, 34);
        rec_dot_wrap.set_halign(Align::Center);
        rec_dot_wrap.set_valign(Align::Center);
        let rec_dot = GtkBox::new(Orientation::Horizontal, 0);
        rec_dot.add_css_class("island-rec-dot");
        rec_dot.set_size_request(10, 10);
        rec_dot.set_halign(Align::Center);
        rec_dot.set_valign(Align::Center);
        rec_dot.set_hexpand(true);
        rec_dot_wrap.append(&rec_dot);
        let rec_rev_inner = GtkBox::new(Orientation::Horizontal, 6);
        rec_rev_inner.add_css_class("island-act-inner");
        rec_rev_inner.set_valign(Align::Center);
        let rec_word_lbl = Label::new(Some("Recording"));
        rec_word_lbl.add_css_class("island-rec-word");
        rec_word_lbl.set_valign(Align::Center);
        let rec_time_label = Label::new(Some("00:00"));
        rec_time_label.add_css_class("island-rec-time");
        rec_time_label.set_valign(Align::Center);
        rec_rev_inner.append(&rec_word_lbl);
        rec_rev_inner.append(&rec_time_label);
        rec_rev.set_child(Some(&rec_rev_inner));
        rec_root.append(&rec_dot_wrap);
        rec_root.append(&rec_rev);
        let slot_rec = finish_slot(rec_outer, rec_root, rec_rev);

        // Slot: Timer (exact 34x34 Cairo stopwatch icon + smoothly revealed "Timer 04:59")
        let (timer_outer, timer_root, timer_rev) = make_slot("is-timer");
        let timer_ico = DrawingArea::new();
        timer_ico.set_content_width(34);
        timer_ico.set_content_height(34);
        timer_ico.set_halign(Align::Center);
        timer_ico.set_valign(Align::Center);
        timer_ico.set_draw_func(|_, cr, w, h| {
            let pal = crate::theme::active_palette();
            draw_stopwatch_icon(cr, w as f64 / 2.0, h as f64 / 2.0, pal.accent);
        });
        let timer_rev_inner = GtkBox::new(Orientation::Horizontal, 6);
        timer_rev_inner.add_css_class("island-act-inner");
        timer_rev_inner.set_valign(Align::Center);
        let timer_lbl = Label::new(Some("Timer"));
        timer_lbl.add_css_class("island-timer-word");
        timer_lbl.set_valign(Align::Center);
        let timer_time_label = Label::new(Some("00:00"));
        timer_time_label.add_css_class("island-timer-time");
        timer_time_label.set_valign(Align::Center);
        timer_rev_inner.append(&timer_lbl);
        timer_rev_inner.append(&timer_time_label);
        timer_rev.set_child(Some(&timer_rev_inner));
        timer_root.append(&timer_ico);
        timer_root.append(&timer_rev);
        let slot_timer = finish_slot(timer_outer, timer_root, timer_rev);

        // Slot: Timer finished (exact 34x34 circle with Cairo stopwatch + "Time is up" + Dismiss)
        let (done_outer, done_root, done_rev) = make_slot("is-done");
        let done_ico = DrawingArea::new();
        done_ico.set_content_width(34);
        done_ico.set_content_height(34);
        done_ico.set_halign(Align::Center);
        done_ico.set_valign(Align::Center);
        done_ico.set_draw_func(|_, cr, w, h| {
            let pal = crate::theme::active_palette();
            draw_stopwatch_icon(cr, w as f64 / 2.0, h as f64 / 2.0, pal.on_accent);
        });
        let done_rev_inner = GtkBox::new(Orientation::Horizontal, 8);
        done_rev_inner.add_css_class("island-act-inner-done");
        done_rev_inner.set_valign(Align::Center);
        let done_lbl = Label::new(Some("Time is up"));
        done_lbl.add_css_class("island-done-text");
        done_lbl.set_valign(Align::Center);
        let timer_dismiss_btn = Button::with_label("Dismiss");
        timer_dismiss_btn.add_css_class("island-done-dismiss-pill");
        timer_dismiss_btn.set_can_focus(false);
        timer_dismiss_btn.set_valign(Align::Center);
        done_rev_inner.append(&done_lbl);
        done_rev_inner.append(&timer_dismiss_btn);
        done_rev.set_child(Some(&done_rev_inner));
        done_root.append(&done_ico);
        done_root.append(&done_rev);
        let slot_done = finish_slot(done_outer, done_root, done_rev);

        // Slot: Drop Tray (compact fanned mini-sheets + smoothly revealed count inside a sleek pill)
        let (tray_outer, tray_root, tray_rev) = make_slot("is-tray");
        let stack_ico = DrawingArea::new();
        stack_ico.set_content_width(24);
        stack_ico.set_content_height(16);
        stack_ico.set_valign(Align::Center);
        stack_ico.set_halign(Align::Center);
        stack_ico.set_draw_func(|_, cr, _, _| {
            let sheets: [(f64, (f64, f64, f64)); 3] = [
                (0.5, (1.0, 0.835, 0.604)),   // #FFD59A amber
                (7.0, (0.659, 0.796, 0.886)), // #A8CBE2 sky
                (13.5, (1.0, 0.706, 0.671)),  // #FFB4AB pink
            ];
            for (x, (r, g, b)) in sheets {
                draw_round_rect(cr, x, 1.0, 10.0, 14.0, 2.2);
                cr.set_source_rgb(r, g, b);
                let _ = cr.fill_preserve();
                cr.set_source_rgb(0.043, 0.063, 0.055);
                cr.set_line_width(1.1);
                let _ = cr.stroke();
            }
        });
        let tray_rev_inner = GtkBox::new(Orientation::Horizontal, 0);
        tray_rev_inner.add_css_class("island-act-inner-tray");
        tray_rev_inner.set_valign(Align::Center);
        let tray_label = Label::new(Some("0"));
        tray_label.add_css_class("island-drop-count");
        tray_label.set_valign(Align::Center);
        tray_rev_inner.append(&tray_label);
        tray_rev.set_child(Some(&tray_rev_inner));
        tray_root.append(&stack_ico);
        tray_root.append(&tray_rev);
        let slot_tray = finish_slot(tray_outer, tray_root, tray_rev);

        // Hidden dummy button preserved for legacy `on_drop_click` bindings if any.
        let on_drop_click = Button::new();
        on_drop_click.set_visible(false);

        // Right-side status icons (visible only when active/connected)
        let coffee_icon = Label::new(Some("󰅶"));
        coffee_icon.add_css_class("island-status-icon");
        coffee_icon.add_css_class("coffee");
        coffee_icon.set_valign(Align::Center);
        coffee_icon.set_visible(false);

        let dnd_icon = Label::new(Some("󰂛"));
        dnd_icon.add_css_class("island-status-icon");
        dnd_icon.add_css_class("dnd");
        dnd_icon.set_valign(Align::Center);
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
        idle_row.append(&strip_rev);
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
            strip_rev,
            strip_want_visible,
            strip_anim_gen,
            live_strip,
            slot_music,
            slot_rec,
            slot_timer,
            slot_done,
            slot_tray,
            music_chip,
            music_art_pic,
            music_art_fallback,
            music_title,
            music_eq,
            rec_word_lbl,
            rec_time_label,
            rec_dot,
            rec_hovered: Rc::new(Cell::new(false)),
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

        // Clicking an inactive slot smoothly shrinks the old one and expands it in place.
        for (act, root) in [
            (LiveActivity::Music, pill.slot_music.root.clone()),
            (LiveActivity::Recording, pill.slot_rec.root.clone()),
            (LiveActivity::Timer, pill.slot_timer.root.clone()),
            (LiveActivity::TimerDone, pill.slot_done.root.clone()),
            (LiveActivity::Tray, pill.slot_tray.root.clone()),
        ] {
            let click = GestureClick::new();
            click.set_button(1);
            let p = pill.clone();
            click.connect_pressed(move |gesture, _, _, _| {
                if p.activities.borrow().front() != Some(act) {
                    gesture.set_state(gtk4::EventSequenceState::Claimed);
                    p.select_activity(act);
                }
            });
            root.add_controller(click);
        }

        // Hovering Recording turns it crimson "■ Stop recording".
        {
            let motion = EventControllerMotion::new();
            let p_enter = pill.clone();
            motion.connect_enter(move |_, _, _| {
                p_enter.rec_hovered.set(true);
                p_enter.refresh_live_ui();
            });
            let p_leave = pill.clone();
            motion.connect_leave(move |_| {
                p_leave.rec_hovered.set(false);
                p_leave.refresh_live_ui();
            });
            pill.slot_rec.root.add_controller(motion);
        }

        // Two-finger horizontal swipe / scroll wheel shifts the expanded pill left/right
        // across the strip (1 step per gesture, stops cleanly at ends).
        {
            let scroll = EventControllerScroll::new(
                EventControllerScrollFlags::HORIZONTAL | EventControllerScrollFlags::VERTICAL,
            );
            let accum = Rc::new(Cell::new(0.0_f64));
            let last_step = Rc::new(Cell::new(None::<Instant>));
            let p = pill.clone();
            scroll.connect_scroll(move |_, dx, dy| {
                if p.activities.borrow().order.len() <= 1 {
                    return glib::Propagation::Proceed;
                }
                let primary = if dx.abs() >= dy.abs() * 0.7 { dx } else { 0.0 };
                if primary.abs() < 0.01 {
                    return glib::Propagation::Proceed;
                }
                if let Some(prev) = last_step.get() {
                    if prev.elapsed().as_millis() < SWIPE_COOLDOWN_MS {
                        return glib::Propagation::Stop;
                    }
                }
                let next = accum.get() + primary;
                if next >= SWIPE_THRESHOLD || primary >= 0.8 {
                    accum.set(0.0);
                    last_step.set(Some(Instant::now()));
                    p.cycle(1);
                    return glib::Propagation::Stop;
                } else if next <= -SWIPE_THRESHOLD || primary <= -0.8 {
                    accum.set(0.0);
                    last_step.set(Some(Instant::now()));
                    p.cycle(-1);
                    return glib::Propagation::Stop;
                }
                accum.set(next);
                glib::Propagation::Stop
            });
            pill.live_strip.add_controller(scroll);
        }

        pill
    }

    pub fn active_front_activity(&self) -> Option<LiveActivity> {
        self.activities.borrow().front()
    }

    fn slot_for(&self, act: LiveActivity) -> &ActivitySlot {
        match act {
            LiveActivity::Music => &self.slot_music,
            LiveActivity::Recording => &self.slot_rec,
            LiveActivity::Timer => &self.slot_timer,
            LiveActivity::TimerDone => &self.slot_done,
            LiveActivity::Tray => &self.slot_tray,
        }
    }

    pub fn is_front_chip(&self, w: &gtk4::Widget) -> bool {
        let Some(front) = self.activities.borrow().front() else {
            return false;
        };
        let root = &self.slot_for(front).root;
        *w == *root.upcast_ref::<gtk4::Widget>() || w.is_ancestor(root)
    }

    pub fn is_side_chip(&self, w: &gtk4::Widget) -> bool {
        let front = self.activities.borrow().front();
        for act in [
            LiveActivity::Music,
            LiveActivity::Recording,
            LiveActivity::Timer,
            LiveActivity::TimerDone,
            LiveActivity::Tray,
        ] {
            if Some(act) == front {
                continue;
            }
            let root = &self.slot_for(act).root;
            if root.is_visible() && (*w == *root.upcast_ref::<gtk4::Widget>() || w.is_ancestor(root)) {
                return true;
            }
        }
        false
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
        *self.on_bounds_change.borrow_mut() = Some(Rc::new(cb));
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

    pub fn set_wifi_connected(&self, connected: bool) {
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
        if active {
            let trimmed = title.trim();
            *self.music_title_txt.borrow_mut() = trimmed.to_string();
            // Keep titles up to 16 chars un-ellipsized so GTK never squeezes
            // them down when Recording or Timer opens alongside Music.
            if trimmed.chars().count() <= 16 {
                self.music_title.set_ellipsize(gtk4::pango::EllipsizeMode::None);
            } else {
                self.music_title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            }
            self.music_title.set_label(trimmed);
        }
        self.activities.borrow_mut().set_active(LiveActivity::Music, active);
        self.refresh_live_ui();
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

        // Ensure every active slot sits in the exact physical order inside `live_strip`
        // WITHOUT tearing down existing slots (so active Revealer animations keep running!).
        let mut prev_widget: Option<gtk4::Widget> = None;
        for &act in &items {
            let outer = &self.slot_for(act).outer_rev;
            let parent_ok = outer
                .parent()
                .map(|p| p == *self.live_strip.upcast_ref::<gtk4::Widget>())
                .unwrap_or(false);
            if !parent_ok {
                self.live_strip.insert_child_after(outer, prev_widget.as_ref());
            } else {
                // Only reorder if this slot isn't already immediately after `prev_widget`.
                let current_prev = outer.prev_sibling();
                if current_prev.as_ref() != prev_widget.as_ref() {
                    // Skip reordering when only hidden/exiting siblings sit in between.
                    let mut scan = current_prev;
                    let mut found_active_mismatch = false;
                    while let Some(s) = scan {
                        if prev_widget.as_ref() == Some(&s) {
                            break;
                        }
                        let is_exiting = !items.iter().any(|&a| {
                            *self.slot_for(a).outer_rev.upcast_ref::<gtk4::Widget>() == s
                        });
                        if !is_exiting {
                            found_active_mismatch = true;
                            break;
                        }
                        scan = s.prev_sibling();
                    }
                    if found_active_mismatch {
                        self.live_strip.reorder_child_after(outer, prev_widget.as_ref());
                    }
                }
            }
            prev_widget = Some(outer.clone().upcast());
        }

        // Smoothly open/close the outer strip Revealer (0 <-> 1+ active activities).
        let want_strip = front_opt.is_some();
        if want_strip != self.strip_want_visible.get() {
            self.strip_want_visible.set(want_strip);
            let tok = self.strip_anim_gen.get().wrapping_add(1);
            self.strip_anim_gen.set(tok);
            if want_strip {
                if !self.strip_rev.is_visible() {
                    self.strip_rev.set_reveal_child(false);
                    self.strip_rev.set_visible(true);
                    let rev = self.strip_rev.clone();
                    let gen = self.strip_anim_gen.clone();
                    let want = self.strip_want_visible.clone();
                    glib::idle_add_local_once(move || {
                        if gen.get() == tok && want.get() {
                            rev.set_reveal_child(true);
                        }
                    });
                } else {
                    self.strip_rev.set_reveal_child(true);
                }
            } else {
                self.strip_rev.set_reveal_child(false);
            }
        }

        // Animate each slot independently (outer width + inner text reveal/collapse).
        for act in [
            LiveActivity::Music,
            LiveActivity::Recording,
            LiveActivity::Timer,
            LiveActivity::TimerDone,
            LiveActivity::Tray,
        ] {
            let slot = self.slot_for(act);
            let is_active = items.contains(&act);
            let is_front = front_opt == Some(act);
            let prev_active = slot.want_active.get();
            let prev_front = slot.want_front.get();

            if is_active != prev_active || is_front != prev_front {
                slot.want_active.set(is_active);
                slot.want_front.set(is_front);
                let tok = slot.anim_gen.get().wrapping_add(1);
                slot.anim_gen.set(tok);

                if is_active {
                    if is_front {
                        slot.root.add_css_class("expanded");
                    } else {
                        slot.root.remove_css_class("expanded");
                    }
                    if !slot.outer_rev.is_visible() {
                        // Map at 0px first, then trigger reveal on the next frame so GTK4
                        // always plays the smooth expand animation instead of snapping!
                        slot.outer_rev.set_reveal_child(false);
                        slot.revealer.set_reveal_child(false);
                        slot.root.set_opacity(0.0);
                        slot.outer_rev.set_visible(true);
                        let outer = slot.outer_rev.clone();
                        let root_w = slot.root.clone();
                        let inner = slot.revealer.clone();
                        let gen = slot.anim_gen.clone();
                        let wa = slot.want_active.clone();
                        let wf = slot.want_front.clone();
                        glib::idle_add_local_once(move || {
                            if gen.get() == tok && wa.get() {
                                outer.set_reveal_child(true);
                                inner.set_reveal_child(wf.get());
                                animate_opacity(&root_w, 1.0, 220.0, gen, tok);
                            }
                        });
                    } else {
                        slot.outer_rev.set_reveal_child(true);
                        slot.revealer.set_reveal_child(is_front);
                        animate_opacity(&slot.root, 1.0, 180.0, slot.anim_gen.clone(), tok);
                    }
                } else {
                    slot.root.remove_css_class("expanded");
                    slot.revealer.set_reveal_child(false);
                    slot.outer_rev.set_reveal_child(false);
                    animate_opacity(&slot.root, 0.0, 160.0, slot.anim_gen.clone(), tok);
                }
            }
        }

        // Update live text & recording crimson hover state
        let rec_hov = self.rec_hovered.get() && front_opt == Some(LiveActivity::Recording);
        if rec_hov {
            self.slot_rec.root.add_css_class("is-rec-hover");
            self.rec_dot.add_css_class("stop-square");
            self.rec_word_lbl.set_label("Stop recording");
            self.rec_time_label.set_visible(false);
        } else {
            self.slot_rec.root.remove_css_class("is-rec-hover");
            self.rec_dot.remove_css_class("stop-square");
            self.rec_word_lbl.set_label("Recording");
            self.rec_time_label.set_label(&self.rec_text.borrow());
            self.rec_time_label.set_visible(true);
        }
        self.timer_time_label.set_label(&self.timer_text.borrow());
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

fn animate_opacity(
    widget: &GtkBox,
    target: f64,
    duration_ms: f64,
    gen: Rc<Cell<u64>>,
    token: u64,
) {
    let start = widget.opacity();
    if (target - start).abs() < 0.01 {
        widget.set_opacity(target);
        return;
    }
    let start_us = Rc::new(Cell::new(None::<i64>));
    widget.add_tick_callback(move |w, clock| {
        if gen.get() != token {
            return glib::ControlFlow::Break;
        }
        let now = clock.frame_time();
        let s = match start_us.get() {
            Some(v) => v,
            None => {
                start_us.set(Some(now));
                now
            }
        };
        let t = (((now - s) as f64 / 1000.0).max(0.0) / duration_ms).clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        w.set_opacity(lerp(start, target, eased));
        if t >= 1.0 {
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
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
}
