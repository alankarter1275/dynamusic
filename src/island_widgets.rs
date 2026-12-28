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

// Shared theme palette helper (synced whenever the user switches themes).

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
    muted: Rc<Cell<bool>>,
    on_change: Rc<RefCell<Option<Rc<dyn Fn(f64)>>>>,
    on_icon_click: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
}

impl SplitSlider {
    pub fn new(initial: f64, icon_glyph: &str) -> Self {
        let value = Rc::new(Cell::new(initial.clamp(0.0, 1.0)));
        let icon = Rc::new(RefCell::new(icon_glyph.to_string()));
        let muted = Rc::new(Cell::new(false));
        let on_change: Rc<RefCell<Option<Rc<dyn Fn(f64)>>>> = Rc::new(RefCell::new(None));
        let on_icon_click: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));

        let widget = DrawingArea::new();
        widget.set_content_height(44);
        widget.set_hexpand(true);
        widget.set_halign(Align::Fill);
        widget.set_valign(Align::Center);
        widget.add_css_class("iv2-split-slider");

        {
            let v_ref = value.clone();
            let ico_ref = icon.clone();
            let muted_ref = muted.clone();
            widget.set_draw_func(move |_area, cr, w, h| {
                let wf = w as f64;
                let hf = h as f64;
                let bar_h = 34.0_f64.min(hf);
                let bar_y = (hf - bar_h) / 2.0;
                let gap = 5.0;
                let handle_w = 5.0;
                let val = v_ref.get().clamp(0.0, 1.0);
                let is_muted = muted_ref.get();

                // Clamp handle center so filled side always leaves room for icon.
                let min_fill = 38.0_f64.min(wf * 0.45);
                let max_handle_x = (wf - handle_w).max(0.0);
                let raw_handle_x = (wf - handle_w) * val;
                let handle_x = raw_handle_x.clamp(min_fill * val.min(1.0), max_handle_x);

                let pal = crate::theme::active_palette();
                let bar_col = if is_muted {
                    (0.32, 0.34, 0.36)
                } else {
                    pal.accent
                };
                let icon_col = if is_muted {
                    pal.text_dim
                } else {
                    pal.on_accent
                };
                // Filled segment (left)
                let fill_w = (handle_x - gap).max(0.0);
                if fill_w > 2.0 {
                    cr.set_source_rgb(bar_col.0, bar_col.1, bar_col.2);
                    draw_rounded_rect_asym(cr, 0.0, bar_y, fill_w, bar_h, 12.0, 4.0, 4.0, 12.0);
                    let _ = cr.fill();
                }

                // Accent handle (5 x 44)
                cr.set_source_rgb(bar_col.0, bar_col.1, bar_col.2);
                draw_rounded_rect_asym(cr, handle_x, 0.0, handle_w, hf, 2.5, 2.5, 2.5, 2.5);
                let _ = cr.fill();

                // Empty track (right)
                let rest_x = handle_x + handle_w + gap;
                let rest_w = (wf - rest_x).max(0.0);
                if rest_w > 2.0 {
                    cr.set_source_rgb(pal.control.0, pal.control.1, pal.control.2);
                    draw_rounded_rect_asym(cr, rest_x, bar_y, rest_w, bar_h, 4.0, 12.0, 12.0, 4.0);
                    let _ = cr.fill();
                }

                // Icon centered using full glyph extents (x_bearing & y_bearing) inside
                // a 34px-wide slot on the left edge of the filled bar.
                if fill_w >= 26.0 {
                    let glyph = ico_ref.borrow();
                    cr.set_source_rgb(icon_col.0, icon_col.1, icon_col.2);
                    cr.select_font_face(
                        "JetBrainsMono Nerd Font Propo",
                        cairo::FontSlant::Normal,
                        cairo::FontWeight::Normal,
                    );
                    cr.set_font_size(16.0);
                    if let Ok(ext) = cr.text_extents(&glyph) {
                        let slot_w = fill_w.min(34.0);
                        let tx = slot_w * 0.5 - (ext.x_bearing() + ext.width() * 0.5);
                        let ty = bar_y + bar_h * 0.5 - (ext.y_bearing() + ext.height() * 0.5);
                        cr.move_to(tx, ty);
                        let _ = cr.show_text(&glyph);
                    }
                }
            });
        }

        let drag_origin = Rc::new(Cell::new(0.0_f64));
        let drag_suppressed = Rc::new(Cell::new(false));
        let click = GestureClick::new();
        {
            let w_ref = widget.clone();
            let v_ref = value.clone();
            let cb_ref = on_change.clone();
            let ico_cb = on_icon_click.clone();
            click.connect_pressed(move |_, _, x, _| {
                if x <= 40.0 {
                    if let Some(cb) = ico_cb.borrow().as_ref() {
                        cb();
                        return;
                    }
                }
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
            let sup_ref = drag_suppressed.clone();
            let cb_ref = on_change.clone();
            let ico_cb = on_icon_click.clone();
            drag.connect_drag_begin(move |_, start_x, _| {
                if start_x <= 40.0 && ico_cb.borrow().is_some() {
                    sup_ref.set(true);
                    return;
                }
                sup_ref.set(false);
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
            let sup_upd = drag_suppressed;
            let cb_upd = on_change.clone();
            drag.connect_drag_update(move |_, offset_x, _| {
                if sup_upd.get() {
                    return;
                }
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
            muted,
            on_change,
            on_icon_click,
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

    pub fn set_muted(&self, muted: bool) {
        if self.muted.replace(muted) != muted {
            self.widget.queue_draw();
        }
    }

    pub fn is_muted(&self) -> bool {
        self.muted.get()
    }

    pub fn set_on_change(&self, cb: impl Fn(f64) + 'static) {
        *self.on_change.borrow_mut() = Some(Rc::new(cb));
    }

    pub fn set_on_icon_click(&self, cb: impl Fn() + 'static) {
        *self.on_icon_click.borrow_mut() = Some(Rc::new(cb));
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

                let pal = crate::theme::active_palette();
                // Flat remainder line
                if split_x < wf - 2.0 {
                    cr.set_source_rgb(pal.control.0, pal.control.1, pal.control.2);
                    cr.move_to((split_x + 4.0).min(wf - 2.0), cy);
                    cr.line_to(wf - 2.0, cy);
                    let _ = cr.stroke();
                }

                // Played portion (accent wave when playing, flat accent when paused)
                if split_x > 2.0 {
                    cr.set_source_rgb(pal.accent.0, pal.accent.1, pal.accent.2);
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
    btn.set_halign(Align::Center);
    btn.set_valign(Align::Center);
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

/// Frame-synced exponential smooth scroller for GTK4 `ScrolledWindow`s.
/// Keeps keyboard focus in the search box and animates `adj` with a single
/// tick callback while picking up rapid target updates smoothly.
#[derive(Clone)]
pub struct SmoothScroll {
    view: gtk4::Widget,
    adj: gtk4::Adjustment,
    target: Rc<Cell<f64>>,
    running: Rc<Cell<bool>>,
    self_setting: Rc<Cell<bool>>,
    gen: Rc<Cell<u64>>,
}

impl SmoothScroll {
    pub fn new(scroll: &gtk4::ScrolledWindow, adj: gtk4::Adjustment) -> Self {
        // Prevent GTK from snapping focus changes straight to the Viewport.
        if let Some(child) = scroll.child() {
            if let Ok(vp) = child.downcast::<gtk4::Viewport>() {
                vp.set_scroll_to_focus(false);
            }
        }
        let target = Rc::new(Cell::new(adj.value()));
        let running = Rc::new(Cell::new(false));
        let self_setting = Rc::new(Cell::new(false));
        let gen = Rc::new(Cell::new(0u64));

        // Cancel an active glide if the user scrolls manually with wheel/touchpad.
        {
            let ss = self_setting.clone();
            let run = running.clone();
            let tgt = target.clone();
            let g = gen.clone();
            adj.connect_value_changed(move |a| {
                if ss.get() {
                    return;
                }
                if run.replace(false) {
                    g.set(g.get().wrapping_add(1));
                }
                tgt.set(a.value());
            });
        }

        Self {
            view: scroll.clone().upcast(),
            adj,
            target,
            running,
            self_setting,
            gen,
        }
    }

    /// Scroll smoothly just enough to reveal an item at `[start, start + size]`.
    pub fn reveal(&self, start: f64, size: f64, margin: f64) {
        let page = self.adj.page_size();
        if page <= 0.0 {
            return;
        }
        let at = if self.running.get() {
            self.target.get()
        } else {
            self.adj.value()
        };
        if start - margin < at {
            self.to(start - margin);
        } else if start + size + margin > at + page {
            self.to(start + size + margin - page);
        }
    }

    /// Glide smoothly to `value`.
    pub fn to(&self, value: f64) {
        let max = (self.adj.upper() - self.adj.page_size()).max(self.adj.lower());
        self.target.set(value.clamp(self.adj.lower(), max));
        if self.running.replace(true) {
            return; // already ticking; it will pick up the updated target
        }
        let token = self.gen.get().wrapping_add(1);
        self.gen.set(token);
        let this = self.clone();
        let last = Cell::new(None::<i64>);
        self.view.add_tick_callback(move |_, clock| {
            if !this.running.get() || this.gen.get() != token {
                return gtk4::glib::ControlFlow::Break;
            }
            let now = clock.frame_time();
            let raw_dt = last
                .replace(Some(now))
                .map_or(1.0 / 60.0, |p| (now - p) as f64 / 1e6);
            // Clamp dt so a slow frame never teleports the list.
            let dt = raw_dt.clamp(1.0 / 240.0, 0.05);
            let (cur, goal) = (this.adj.value(), this.target.get());
            let next = cur + (goal - cur) * (1.0 - (-dt / 0.06).exp());
            if (goal - next).abs() < 0.5 {
                this.self_setting.set(true);
                this.adj.set_value(goal);
                this.self_setting.set(false);
                this.running.set(false);
                return gtk4::glib::ControlFlow::Break;
            }
            this.self_setting.set(true);
            this.adj.set_value(next);
            this.self_setting.set(false);
            gtk4::glib::ControlFlow::Continue
        });
    }

    /// Stop any running glide and jump immediately (use on open/reset/filter).
    pub fn snap(&self, value: f64) {
        self.cancel();
        let max = (self.adj.upper() - self.adj.page_size()).max(self.adj.lower());
        let clamped = value.clamp(self.adj.lower(), max);
        self.self_setting.set(true);
        self.adj.set_value(clamped);
        self.self_setting.set(false);
        self.target.set(clamped);
    }

    /// Cancel any running glide without moving the scrollbar.
    pub fn cancel(&self) {
        if self.running.replace(false) {
            self.gen.set(self.gen.get().wrapping_add(1));
        }
    }
}
