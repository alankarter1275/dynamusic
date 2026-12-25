//! Shared Island v2 UI widgets (`design/DESIGN.md` & `44-buttons-*.png`).
//!
//! Pure GTK4 + Cairo building blocks using exact DESIGN.md tokens so every
//! panel shares identical geometry, radii, and rest/hover/pressed/focus/disabled
//! behavior.

use gtk4::cairo;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, DrawingArea, GestureClick, GestureDrag, Label, Orientation,
    Switch,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

// Exact DESIGN.md default teal hex helpers (RGB 0..1) used by Cairo widgets.
// Keeping these in sync with CSS @define-color tokens lets Cairo draw crisp
// thumb-less sliders and wavy progress bars with zero GTK theme leakage.
const ACCENT_RGB: (f64, f64, f64) = (94.0 / 255.0, 219.0 / 255.0, 184.0 / 255.0); // #5EDBB8
const ON_ACCENT_RGB: (f64, f64, f64) = (0.0, 56.0 / 255.0, 43.0 / 255.0); // #00382B
const TRACK_RGB: (f64, f64, f64) = (48.0 / 255.0, 54.0 / 255.0, 52.0 / 255.0); // #303634
const REST_LINE_RGB: (f64, f64, f64) = (63.0 / 255.0, 73.0 / 255.0, 70.0 / 255.0); // #3F4946

pub fn draw_rounded_rect_asym(
    cr: &cairo::Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    tl: f64,
    tr: f64,
    br: f64,
    bl: f64,
) {
    let max_r = (w / 2.0).min(h / 2.0).max(0.0);
    let tl = tl.min(max_r);
    let tr = tr.min(max_r);
    let br = br.min(max_r);
    let bl = bl.min(max_r);
    let deg = std::f64::consts::PI / 180.0;
    cr.new_sub_path();
    cr.arc(x + w - tr, y + tr, tr, -90.0 * deg, 0.0);
    cr.arc(x + w - br, y + h - br, br, 0.0, 90.0 * deg);
    cr.arc(x + bl, y + h - bl, bl, 90.0 * deg, 180.0 * deg);
    cr.arc(x + tl, y + tl, tl, 180.0 * deg, 270.0 * deg);
    cr.close_path();
}

/// Exact DESIGN.md split slider:
/// - Total height: 44px
/// - Fill: 34px tall, radius 12 left / 4 right, icon drawn inside left edge
/// - Handle: 5 x 44px accent bar, radius 2.5
/// - Track: 34px tall, radius 4 left / 12 right
/// - Gaps: 5px on each side of handle
#[derive(Clone)]
pub struct SplitSlider {
    pub widget: DrawingArea,
    value: Rc<Cell<f64>>,
    icon: Rc<RefCell<String>>,
    on_change: Rc<RefCell<Option<Rc<dyn Fn(f64)>>>>,
}

impl SplitSlider {
    pub fn new(initial: f64, icon_glyph: &str) -> Self {
        let value = Rc::new(Cell::new(initial.clamp(0.0, 1.0)));
        let icon = Rc::new(RefCell::new(icon_glyph.to_string()));
        let on_change: Rc<RefCell<Option<Rc<dyn Fn(f64)>>>> = Rc::new(RefCell::new(None));

        let widget = DrawingArea::new();
        widget.set_content_height(44);
        widget.set_hexpand(true);
        widget.set_halign(Align::Fill);
        widget.set_valign(Align::Center);
        widget.add_css_class("iv2-split-slider");

        {
            let v_ref = value.clone();
            let ico_ref = icon.clone();
            widget.set_draw_func(move |_area, cr, w, h| {
                let wf = w as f64;
                let hf = h as f64;
                let bar_h = 34.0_f64.min(hf);
                let bar_y = (hf - bar_h) / 2.0;
                let gap = 5.0;
                let handle_w = 5.0;
                let val = v_ref.get().clamp(0.0, 1.0);

                // Clamp handle center so filled side always leaves room for icon.
                let min_fill = 38.0_f64.min(wf * 0.45);
                let max_handle_x = (wf - handle_w).max(0.0);
                let raw_handle_x = (wf - handle_w) * val;
                let handle_x = raw_handle_x.clamp(min_fill * val.min(1.0), max_handle_x);

                // Filled segment (left)
                let fill_w = (handle_x - gap).max(0.0);
                if fill_w > 2.0 {
                    cr.set_source_rgb(ACCENT_RGB.0, ACCENT_RGB.1, ACCENT_RGB.2);
                    draw_rounded_rect_asym(cr, 0.0, bar_y, fill_w, bar_h, 12.0, 4.0, 4.0, 12.0);
                    let _ = cr.fill();
                }

                // Accent handle (5 x 44)
                cr.set_source_rgb(ACCENT_RGB.0, ACCENT_RGB.1, ACCENT_RGB.2);
                draw_rounded_rect_asym(cr, handle_x, 0.0, handle_w, hf, 2.5, 2.5, 2.5, 2.5);
                let _ = cr.fill();

                // Empty track (right)
                let rest_x = handle_x + handle_w + gap;
                let rest_w = (wf - rest_x).max(0.0);
                if rest_w > 2.0 {
                    cr.set_source_rgb(TRACK_RGB.0, TRACK_RGB.1, TRACK_RGB.2);
                    draw_rounded_rect_asym(cr, rest_x, bar_y, rest_w, bar_h, 4.0, 12.0, 12.0, 4.0);
                    let _ = cr.fill();
                }

                // Icon inside left edge of filled part
                if fill_w >= 26.0 {
                    let glyph = ico_ref.borrow();
                    cr.set_source_rgb(ON_ACCENT_RGB.0, ON_ACCENT_RGB.1, ON_ACCENT_RGB.2);
                    cr.select_font_face(
                        "JetBrainsMono Nerd Font Propo",
                        cairo::FontSlant::Normal,
                        cairo::FontWeight::Normal,
                    );
                    cr.set_font_size(16.0);
                    if let Ok(ext) = cr.text_extents(&glyph) {
                        let tx = 12.0;
                        let ty = bar_y + (bar_h + ext.height()) / 2.0 - 1.0;
                        cr.move_to(tx, ty);
                        let _ = cr.show_text(&glyph);
                    }
                }
            });
        }

        let drag_origin = Rc::new(Cell::new(0.0_f64));
        let click = GestureClick::new();
        {
            let w_ref = widget.clone();
            let v_ref = value.clone();
            let cb_ref = on_change.clone();
            click.connect_pressed(move |_, _, x, _| {
                let width = (w_ref.width() as f64).max(1.0);
                let next = (x / width).clamp(0.0, 1.0);
                v_ref.set(next);
                w_ref.queue_draw();
                if let Some(cb) = cb_ref.borrow().as_ref() {
                    cb(next);
                }
            });
        }
        widget.add_controller(click);

        let drag = GestureDrag::new();
        {
            let w_ref = widget.clone();
            let v_ref = value.clone();
            let orig_ref = drag_origin.clone();
            let cb_ref = on_change.clone();
            drag.connect_drag_begin(move |_, start_x, _| {
                orig_ref.set(start_x);
                let width = (w_ref.width() as f64).max(1.0);
                let next = (start_x / width).clamp(0.0, 1.0);
                v_ref.set(next);
                w_ref.queue_draw();
                if let Some(cb) = cb_ref.borrow().as_ref() {
                    cb(next);
                }
            });
            let w_upd = widget.clone();
            let v_upd = value.clone();
            let orig_upd = drag_origin;
            let cb_upd = on_change.clone();
            drag.connect_drag_update(move |_, offset_x, _| {
                let width = (w_upd.width() as f64).max(1.0);
                let next = ((orig_upd.get() + offset_x) / width).clamp(0.0, 1.0);
                v_upd.set(next);
                w_upd.queue_draw();
                if let Some(cb) = cb_upd.borrow().as_ref() {
                    cb(next);
                }
            });
        }
        widget.add_controller(drag);

        Self {
            widget,
            value,
            icon,
            on_change,
        }
    }

    pub fn set_value(&self, val: f64) {
        self.value.set(val.clamp(0.0, 1.0));
        self.widget.queue_draw();
    }

    pub fn set_icon(&self, glyph: &str) {
        *self.icon.borrow_mut() = glyph.to_string();
        self.widget.queue_draw();
    }

    pub fn set_on_change(&self, cb: impl Fn(f64) + 'static) {
        *self.on_change.borrow_mut() = Some(Rc::new(cb));
    }
}

/// Wavy progress bar for `02-media.png` / `32-media-paused.png`.
/// Draws a smooth sine wave along the played portion and a flat line for the
/// remainder. Flattens cleanly when paused.
#[derive(Clone)]
pub struct WavyProgress {
    pub widget: DrawingArea,
    fraction: Rc<Cell<f64>>,
    playing: Rc<Cell<bool>>,
    phase: Rc<Cell<f64>>,
    on_seek: Rc<RefCell<Option<Rc<dyn Fn(f64)>>>>,
}

impl WavyProgress {
    pub fn new() -> Self {
        let fraction = Rc::new(Cell::new(0.0_f64));
        let playing = Rc::new(Cell::new(false));
        let phase = Rc::new(Cell::new(0.0_f64));
        let on_seek: Rc<RefCell<Option<Rc<dyn Fn(f64)>>>> = Rc::new(RefCell::new(None));

        let widget = DrawingArea::new();
        widget.set_content_height(16);
        widget.set_hexpand(true);
        widget.set_valign(Align::Center);

        {
            let f_ref = fraction.clone();
            let p_ref = playing.clone();
            let ph_ref = phase.clone();
            widget.set_draw_func(move |_area, cr, w, h| {
                let wf = w as f64;
                let cy = (h as f64) / 2.0;
                let frac = f_ref.get().clamp(0.0, 1.0);
                let split_x = (wf - 4.0) * frac + 2.0;
                cr.set_line_width(3.0);
                cr.set_line_cap(cairo::LineCap::Round);

                // Flat remainder line (#3F4946)
                if split_x < wf - 2.0 {
                    cr.set_source_rgb(REST_LINE_RGB.0, REST_LINE_RGB.1, REST_LINE_RGB.2);
                    cr.move_to((split_x + 4.0).min(wf - 2.0), cy);
                    cr.line_to(wf - 2.0, cy);
                    let _ = cr.stroke();
                }

                // Played portion (accent wave when playing, flat accent when paused)
                if split_x > 2.0 {
                    cr.set_source_rgb(ACCENT_RGB.0, ACCENT_RGB.1, ACCENT_RGB.2);
                    let amp = if p_ref.get() { 4.0 } else { 0.0 };
                    let ph = ph_ref.get();
                    cr.move_to(2.0, cy + amp * (0.0 + ph).sin());
                    let step = 2.0;
                    let mut x = 2.0 + step;
                    while x <= split_x {
                        let y = cy + amp * (x * 0.28 + ph).sin();
                        cr.line_to(x, y);
                        x += step;
                    }
                    let _ = cr.stroke();
                }
            });
        }

        let click = GestureClick::new();
        {
            let w_ref = widget.clone();
            let cb_ref = on_seek.clone();
            click.connect_pressed(move |_, _, x, _| {
                let width = (w_ref.width() as f64).max(1.0);
                let next = (x / width).clamp(0.0, 1.0);
                if let Some(cb) = cb_ref.borrow().as_ref() {
                    cb(next);
                }
            });
        }
        widget.add_controller(click);

        Self {
            widget,
            fraction,
            playing,
            phase,
            on_seek,
        }
    }

    pub fn update(&self, fraction: f64, playing: bool, phase: f64) {
        self.fraction.set(fraction.clamp(0.0, 1.0));
        self.playing.set(playing);
        self.phase.set(phase);
        self.widget.queue_draw();
    }

    pub fn set_on_seek(&self, cb: impl Fn(f64) + 'static) {
        *self.on_seek.borrow_mut() = Some(Rc::new(cb));
    }
}

pub fn round_btn(icon: &str, tooltip: &str) -> Button {
    let btn = Button::new();
    let lbl = Label::new(Some(icon));
    lbl.set_halign(Align::Center);
    lbl.set_valign(Align::Center);
    btn.set_child(Some(&lbl));
    btn.add_css_class("iv2-round-btn");
    btn.set_size_request(40, 40);
    btn.set_can_focus(false);
    if !tooltip.is_empty() {
        btn.set_tooltip_text(Some(tooltip));
    }
    btn
}

pub fn chip_btn(label: &str, active: bool) -> Button {
    let btn = Button::with_label(label);
    btn.add_css_class("iv2-chip");
    if active {
        btn.add_css_class("active");
    }
    btn.set_can_focus(false);
    btn
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionStyle {
    Primary,
    Control,
    Danger,
}

pub fn action_btn(label: &str, style: ActionStyle) -> Button {
    let btn = Button::with_label(label);
    btn.add_css_class("iv2-act-btn");
    match style {
        ActionStyle::Primary => btn.add_css_class("primary"),
        ActionStyle::Control => btn.add_css_class("control"),
        ActionStyle::Danger => btn.add_css_class("danger"),
    }
    btn.set_can_focus(false);
    btn
}

pub fn panel_header(title: &str, on_back: impl Fn() + 'static, with_toggle: bool) -> (GtkBox, Option<Switch>) {
    let row = GtkBox::new(Orientation::Horizontal, 12);
    row.set_valign(Align::Center);

    let back = round_btn("󰅁", "Back");
    back.connect_clicked(move |_| on_back());

    let title_lbl = Label::new(Some(title));
    title_lbl.add_css_class("iv2-card-title");
    title_lbl.set_halign(Align::Start);
    title_lbl.set_hexpand(true);

    row.append(&back);
    row.append(&title_lbl);

    let sw = if with_toggle {
        let s = Switch::new();
        s.add_css_class("iv2-switch");
        s.set_valign(Align::Center);
        s.set_can_focus(false);
        row.append(&s);
        Some(s)
    } else {
        None
    };

    (row, sw)
}

pub fn empty_state(icon: &str, title: &str, subtitle: &str) -> GtkBox {
    let box_v = GtkBox::new(Orientation::Vertical, 6);
    box_v.add_css_class("iv2-empty");
    box_v.set_halign(Align::Center);
    box_v.set_valign(Align::Center);

    let ico = Label::new(Some(icon));
    ico.add_css_class("iv2-empty-icon");

    let t = Label::new(Some(title));
    t.add_css_class("iv2-empty-title");

    let sub = Label::new(Some(subtitle));
    sub.add_css_class("iv2-sub");
    sub.set_justify(gtk4::Justification::Center);

    box_v.append(&ico);
    box_v.append(&t);
    box_v.append(&sub);
    box_v
}
