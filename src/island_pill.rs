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
    Align, Box as GtkBox, Button, ContentFit, DrawingArea, EventControllerMotion, GestureClick,
    Label, Orientation, Overlay, Picture, Stack, StackTransitionType,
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

// Workspace dots pull colours dynamically from `crate::theme::active_palette()`.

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsdKind {
    Volume,
    Brightness,
}

#[derive(Clone)]
pub struct IslandPill {
    pub stack: Stack,
    pub ws_area: DrawingArea,
    ws_dots: Rc<RefCell<Vec<WsDotState>>>,
    ws_anim_start: Rc<Cell<Option<Instant>>>,
    ws_anim_gen: Rc<Cell<u64>>,
    ws_hover_idx: Rc<Cell<Option<usize>>>,
    pub clock_label: Label,
    pub music_chip: GtkBox,
    music_art_pic: Picture,
    music_art_fallback: Overlay,
    music_title: Label,
    music_eq: DrawingArea,
    wifi_icon: Label,
    battery_box: GtkBox,
    battery_bar: DrawingArea,
    battery_pct: Label,
    battery_bolt: Label,
    drop_dot_btn: Button,
    drop_count_label: Label,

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
    timer_active: Rc<Cell<bool>>,
    timer_text: Rc<RefCell<String>>,
    eq_levels: Rc<RefCell<[f64; 3]>>,

    on_switch_ws: Rc<RefCell<Option<Rc<dyn Fn(String)>>>>,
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

        let ws_dots: Rc<RefCell<Vec<WsDotState>>> = Rc::new(RefCell::new(Vec::new()));
        let ws_anim_start: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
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
                // Normalize animated weights so total strip width is constant during
                // switches (zero pill shake), while newly opened dots smoothly grow in.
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
                        draw_round_rect(cr, x, dot_y.max(cy - 1.0), dot_w, dot_h, (dot_h / 2.0).min(4.0));
                        let _ = cr.fill();
                        x += dot_w + WS_DOT_GAP * d.cur_scale.clamp(0.0, 1.0);
                    }
                }
            });
        }
        // Click any dot slot to switch workspace.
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
        // Subtle hover highlight on dots (no layout shift).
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

        // Music-in-pill chip (shown ONLY while MPD is playing)
        let music_chip = GtkBox::new(Orientation::Horizontal, 8);
        music_chip.add_css_class("island-music-chip");
        music_chip.set_valign(Align::Center);
        music_chip.set_visible(false);

        let music_art_fallback = Overlay::new();
        music_art_fallback.add_css_class("island-music-art");
        music_art_fallback.set_size_request(30, 30);
        music_art_fallback.set_valign(Align::Center);
        music_art_fallback.set_halign(Align::Center);
        music_art_fallback.set_overflow(gtk4::Overflow::Hidden);
        // Fixed 30x30 base child guarantees Overlay never inflates the 44px pill
        // regardless of the incoming album cover art's natural resolution.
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
                // Outline + right nub (dim, or danger below 20%)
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

                // Level fill (accent, or danger below 20%)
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

                // Charging bolt centered inside the battery icon with dark gap cutout
                // (no separate bolt beside the percentage).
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
                    // Dark island cutout ring around bolt
                    trace(cr);
                    cr.set_source_rgb(pal.island.0, pal.island.1, pal.island.2);
                    cr.set_line_width(3.0);
                    cr.set_line_join(cairo::LineJoin::Round);
                    let _ = cr.stroke_preserve();
                    // Bright crisp bolt fill
                    cr.set_source_rgb(pal.text.0, pal.text.1, pal.text.2);
                    let _ = cr.fill();
                }
            });
        }

        let battery_pct = Label::new(Some(""));
        battery_pct.add_css_class("island-battery-pct");
        battery_pct.set_valign(Align::Center);

        let battery_bolt = Label::new(Some(""));
        battery_bolt.set_visible(false);

        battery_box.append(&battery_bar);
        battery_box.append(&battery_pct);

        let drop_dot_btn = Button::new();
        drop_dot_btn.add_css_class("island-drop-badge");
        drop_dot_btn.set_can_focus(false);
        drop_dot_btn.set_valign(Align::Center);
        drop_dot_btn.set_visible(false);
        drop_dot_btn.set_tooltip_text(Some("Open Drop Tray"));

        let drop_inner = GtkBox::new(Orientation::Horizontal, 6);
        drop_inner.set_valign(Align::Center);
        let stack_ico = DrawingArea::new();
        stack_ico.set_content_width(28);
        stack_ico.set_content_height(18);
        stack_ico.set_valign(Align::Center);
        stack_ico.set_draw_func(|_, cr, _, _| {
            let sheets: [(f64, (f64, f64, f64)); 3] = [
                (1.0, (1.0, 0.835, 0.604)),   // #FFD59A amber
                (8.5, (0.659, 0.796, 0.886)), // #A8CBE2 sky
                (16.0, (1.0, 0.706, 0.671)),  // #FFB4AB pink
            ];
            for (x, (r, g, b)) in sheets {
                draw_round_rect(cr, x, 1.5, 11.0, 15.0, 2.5);
                cr.set_source_rgb(r, g, b);
                let _ = cr.fill_preserve();
                cr.set_source_rgb(0.043, 0.063, 0.055);
                cr.set_line_width(1.2);
                let _ = cr.stroke();
            }
        });
        let drop_count_label = Label::new(Some("0"));
        drop_count_label.add_css_class("island-drop-count");
        drop_count_label.set_valign(Align::Center);
        drop_inner.append(&stack_ico);
        drop_inner.append(&drop_count_label);
        drop_dot_btn.set_child(Some(&drop_inner));

        idle_row.append(&ws_area);
        idle_row.append(&clock_label);
        idle_row.append(&music_chip);
        idle_row.append(&drop_dot_btn);
        idle_row.append(&wifi_icon);
        idle_row.append(&battery_box);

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
                let pal = crate::theme::active_palette();
                // Track
                cr.set_source_rgb(pal.control.0, pal.control.1, pal.control.2);
                draw_round_rect(cr, 0.0, 0.0, wf, hf, 4.0);
                let _ = cr.fill();
                // Fill (accent) unless muted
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
        done_row.add_css_class("island-done-row");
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
            ws_area,
            ws_dots,
            ws_anim_start,
            ws_anim_gen,
            ws_hover_idx,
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
            drop_count_label,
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
            timer_active: Rc::new(Cell::new(false)),
            timer_text: Rc::new(RefCell::new("00:00".to_string())),
            eq_levels,
            on_switch_ws,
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
                let low = bat.capacity < 20 && !plugged;
                self.battery_state.set(bat.capacity);
                self.battery_charging.set(plugged);
                self.battery_pct.set_label(&format!("{}%", bat.capacity));
                self.battery_bolt.set_visible(false);
                if low {
                    self.battery_pct.add_css_class("low");
                } else {
                    self.battery_pct.remove_css_class("low");
                }
                self.battery_pct.remove_css_class("charging");
                self.battery_bar.queue_draw();
                self.battery_box.set_visible(true);
            }
            None => {
                self.battery_box.set_visible(false);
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
            return;
        }

        // Smooth 200ms ease-in-out morph + smooth width expansion when a new workspace opens.
        let token = self.ws_anim_gen.get().wrapping_add(1);
        self.ws_anim_gen.set(token);
        self.ws_anim_start.set(Some(Instant::now()));

        let gen_r = self.ws_anim_gen.clone();
        let start_r = self.ws_anim_start.clone();
        let dots_r = self.ws_dots.clone();
        let area_r = self.ws_area.clone();

        glib::timeout_add_local(Duration::from_millis(16), move || {
            if gen_r.get() != token {
                return glib::ControlFlow::Break;
            }
            let elapsed_ms = start_r
                .get()
                .map(|t| t.elapsed().as_secs_f64() * 1000.0)
                .unwrap_or(WS_ANIM_MS);
            let raw_t = (elapsed_ms / WS_ANIM_MS).clamp(0.0, 1.0);
            // Smooth ease-in-out (cubic)
            let eased = if raw_t < 0.5 {
                4.0 * raw_t * raw_t * raw_t
            } else {
                1.0 - (-2.0 * raw_t + 2.0).powi(3) / 2.0
            };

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
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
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
            self.drop_count_label.set_label(&format!("{count}"));
            self.drop_dot_btn.set_visible(true);
        } else {
            self.drop_dot_btn.set_visible(false);
        }
    }

    pub fn sync_mode(&self, recording: bool, rec_mm_ss: &str, timer_active: bool, timer_mm_ss: &str) {
        let active = if timer_active {
            self.timer_active.set(true);
            *self.timer_text.borrow_mut() = timer_mm_ss.to_string();
            true
        } else {
            self.timer_active.get()
        };
        let t_txt = if timer_active {
            timer_mm_ss.to_string()
        } else {
            self.timer_text.borrow().clone()
        };
        let cur = self.stack.visible_child_name();
        if matches!(cur.as_deref(), Some("osd" | "toast" | "timer_done")) {
            return;
        }
        self.sync_mode_inner(recording, rec_mm_ss, active, &t_txt);
    }

    pub fn set_timer_state(&self, active: bool, timer_mm_ss: &str) {
        self.timer_active.set(active);
        *self.timer_text.borrow_mut() = timer_mm_ss.to_string();
        if active {
            self.timer_time_label.set_label(timer_mm_ss);
        }
    }

    pub fn sync_mode_force(&self, recording: bool, rec_mm_ss: &str, timer_active: bool, timer_mm_ss: &str) {
        self.set_timer_state(timer_active, timer_mm_ss);
        self.sync_mode_inner(recording, rec_mm_ss, timer_active, timer_mm_ss);
    }

    fn sync_mode_inner(&self, recording: bool, rec_mm_ss: &str, timer_active: bool, timer_mm_ss: &str) {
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
            restore(&this);
        });
    }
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
