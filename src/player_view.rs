use crate::config::Config;
use crate::mpd_client::{BackendCommand, MpdState, RepeatMode};
use crate::state::AppState;
use crate::ui::AppWidgets;
use gtk4::gdk::Texture;
use gtk4::prelude::*;
use gtk4::{
    Button, EventControllerScroll, EventControllerScrollFlags, GestureClick, GestureDrag, Label,
    Picture, Stack, Widget,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;

pub const THUMB_RADIUS: f64 = 7.0;
pub const PROGRESS_PADDING: f64 = THUMB_RADIUS + 2.0;

const VISIBLE_GAP: f64 = 9.0;
const WAVE_FREQUENCY: f64 = 0.22;
const WAVE_AMP_PLAYING: f64 = 3.5;
const RESTING_DOT_PX: f64 = 3.5;
const MAX_BAR_HEIGHT_PX: f64 = 15.0;
const VIS_CENTER_X: f64 = 22.5;
const VIS_CENTER_Y: f64 = 7.5;
const VIS_BAR_WIDTH: f64 = 3.5;
const VIS_BAR_SPACING: f64 = 5.2;
const VIS_ALPHA_PLAYING: f64 = 1.0;
const VIS_ALPHA_PAUSED: f64 = 0.50;
const SETTLED_EPS: f64 = 0.01;
const DEFAULT_DT: f64 = 1.0 / 60.0;
const MIN_DT: f64 = 0.001;
const MAX_DT: f64 = 0.1;
const VOLUME_RING_TIMEOUT_SECS: f64 = 1.5;
const DOUBLE_CLICK_THUMB_RADIUS: f64 = 20.0;
const ICON_PLAY: &str = "";
const ICON_PAUSE: &str = "";
const ICON_REPEAT_ONE: &str = "󰑘";

fn vis_bar_x(index: usize, count: usize) -> f64 {
    let center = count.saturating_sub(1) as f64 / 2.0;
    VIS_CENTER_X + (index as f64 - center) * VIS_BAR_SPACING
}

fn compute_dt(prev: Option<f64>, now: f64) -> f64 {
    match prev {
        Some(p) if p.is_finite() && now.is_finite() => (now - p).clamp(MIN_DT, MAX_DT),
        _ => DEFAULT_DT,
    }
}

pub fn draw_visualizer(cr: &gtk4::cairo::Context, bars: &[f64], alpha: f64) {
    if bars.is_empty() {
        return;
    }
    let alpha = if alpha.is_finite() {
        alpha.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let half_cap = VIS_BAR_WIDTH / 2.0;
    cr.set_line_width(VIS_BAR_WIDTH);
    cr.set_line_cap(gtk4::cairo::LineCap::Round);

    for (i, &bar) in bars.iter().enumerate() {
        let raw = if bar.is_finite() { bar } else { RESTING_DOT_PX };
        let h = raw.clamp(RESTING_DOT_PX, MAX_BAR_HEIGHT_PX);
        let x = vis_bar_x(i, bars.len());
        let y_top = VIS_CENTER_Y - (h / 2.0) + half_cap;
        let y_bottom = VIS_CENTER_Y + (h / 2.0) - half_cap;

        let pal = crate::theme::active_palette();
        let gradient = gtk4::cairo::LinearGradient::new(x, y_bottom, x, y_top);
        gradient.add_color_stop_rgba(0.0, pal.accent.0, pal.accent.1, pal.accent.2, alpha);
        gradient.add_color_stop_rgba(
            1.0,
            (pal.accent.0 + 0.2).min(1.0),
            (pal.accent.1 + 0.1).min(1.0),
            (pal.accent.2 + 0.2).min(1.0),
            alpha,
        );
        let _ = cr.set_source(&gradient);

        cr.move_to(x, y_top);
        cr.line_to(x, y_bottom);
        let _ = cr.stroke();
    }
}

pub fn seek_pct_from_x(x: f64, width: f64, padding: f64) -> f64 {
    if !x.is_finite() || !width.is_finite() || !padding.is_finite() {
        return 0.0;
    }
    let drawable = width - padding * 2.0;
    if drawable <= 0.0 {
        return 0.0;
    }
    ((x - padding) / drawable).clamp(0.0, 1.0)
}

pub fn format_time(secs: f64) -> String {
    let clamped = if secs.is_finite() { secs.max(0.0) } else { 0.0 };
    let total_secs = clamped.floor() as u64;
    format!("{}:{:02}", total_secs / 60, total_secs % 60)
}

pub fn should_keep_ticking(
    visible: bool,
    is_playing: bool,
    bars_settled: bool,
    volume_alpha: f64,
    wave_amp: f64,
    is_gliding: bool,
    stretch: f64,
) -> bool {
    if !visible {
        return false;
    }
    is_playing
        || !bars_settled
        || volume_alpha > SETTLED_EPS
        || wave_amp > SETTLED_EPS
        || is_gliding
        || stretch > SETTLED_EPS
}

pub fn cycle_repeat_mode(mode: RepeatMode) -> RepeatMode {
    match mode {
        RepeatMode::Off => RepeatMode::All,
        RepeatMode::All => RepeatMode::One,
        RepeatMode::One => RepeatMode::Off,
    }
}

pub fn update_repeat_ui(btn_repeat: &Button, repeat_stack: &Stack, mode: RepeatMode) {
    match mode {
        RepeatMode::Off => {
            btn_repeat.remove_css_class("active");
            repeat_stack.set_visible_child_name("off");
            btn_repeat.set_tooltip_text(Some("Repeat: Off"));
        }
        RepeatMode::All => {
            btn_repeat.add_css_class("active");
            repeat_stack.set_visible_child_name("on");
            btn_repeat.set_tooltip_text(Some("Repeat: All"));
        }
        RepeatMode::One => {
            if repeat_stack.child_by_name("one").is_none() {
                let lbl = Label::new(Some(ICON_REPEAT_ONE));
                repeat_stack.add_named(&lbl, Some("one"));
            }
            btn_repeat.add_css_class("active");
            repeat_stack.set_visible_child_name("one");
            btn_repeat.set_tooltip_text(Some("Repeat: One"));
        }
    }
}

pub fn start_volume_worker(
    latest_vol: Arc<AtomicI32>,
    notify_rx: async_channel::Receiver<()>,
    cmd_tx: async_channel::Sender<BackendCommand>,
) {
    let spawn_res = std::thread::Builder::new()
        .name("dynamusic-volume-worker".to_string())
        .spawn(move || {
            while notify_rx.recv_blocking().is_ok() {
                while notify_rx.try_recv().is_ok() {}
                let vol = latest_vol.load(Ordering::Relaxed).clamp(0, 100) as i8;
                if cmd_tx.send_blocking(BackendCommand::SetVolume(vol)).is_err() {
                    break;
                }
            }
        });
    if let Err(err) = spawn_res {
        eprintln!("dynamusic: failed to spawn volume worker thread: {err}");
    }
}

#[derive(Clone)]
pub struct TickScheduler {
    widget: Widget,
    running: Rc<Cell<bool>>,
    last_time: Rc<Cell<Option<f64>>>,
    callback: Rc<dyn Fn(&Widget, f64) -> bool>,
}

impl TickScheduler {
    pub fn new(widget: Widget, callback: impl Fn(&Widget, f64) -> bool + 'static) -> Self {
        Self {
            widget,
            running: Rc::new(Cell::new(false)),
            last_time: Rc::new(Cell::new(None)),
            callback: Rc::new(callback),
        }
    }

    pub fn ensure_running(&self) {
        if self.running.replace(true) {
            return;
        }
        self.last_time.set(None);
        let running = self.running.clone();
        let last_time = self.last_time.clone();
        let callback = self.callback.clone();
        self.widget.add_tick_callback(move |widget, frame_clock| {
            let now = frame_clock.frame_time() as f64 / 1_000_000.0;
            let dt = compute_dt(last_time.get(), now);
            last_time.set(Some(now));
            if callback(widget, dt) {
                gtk4::glib::ControlFlow::Continue
            } else {
                running.set(false);
                last_time.set(None);
                gtk4::glib::ControlFlow::Break
            }
        });
    }

    // Kept as part of TickScheduler's API for future room diagnostics.
    #[allow(dead_code)]
    pub fn is_running(&self) -> bool {
        self.running.get()
    }
}

#[derive(Clone)]
pub struct PlayerHandles {
    pub tick: TickScheduler,
    pub latest_vol: Arc<AtomicI32>,
    large_art_stack: Stack,
    art_pic_a: Picture,
    art_pic_b: Picture,
    art_next_is_b: Rc<Cell<bool>>,
    btn_repeat: Button,
    repeat_stack: Stack,
    repeat_mode: Rc<Cell<RepeatMode>>,
    on_elapsed: Rc<RefCell<Option<Rc<dyn Fn(f64)>>>>,
}

impl PlayerHandles {
    pub fn set_on_elapsed(&self, cb: impl Fn(f64) + 'static) {
        *self.on_elapsed.borrow_mut() = Some(Rc::new(cb));
    }
    pub fn set_album_art(&self, texture: Option<&Texture>) {
        match texture {
            Some(tex) => {
                if self.art_next_is_b.get() {
                    self.art_pic_b.set_paintable(Some(tex));
                    self.large_art_stack.set_visible_child_name("art_b");
                    self.art_next_is_b.set(false);
                } else {
                    self.art_pic_a.set_paintable(Some(tex));
                    self.large_art_stack.set_visible_child_name("art_a");
                    self.art_next_is_b.set(true);
                }
            }
            None => {
                self.large_art_stack.set_visible_child_name("fallback");
            }
        }
    }

    pub fn set_repeat_mode(&self, mode: RepeatMode) {
        self.repeat_mode.set(mode);
        update_repeat_ui(&self.btn_repeat, &self.repeat_stack, mode);
    }

    pub fn wake_tick(&self) {
        self.tick.ensure_running();
    }
}

fn trace_rounded_rect_border(
    cr: &gtk4::cairo::Context,
    w: f64,
    h: f64,
    inset: f64,
    r: f64,
    fraction: f64,
) {
    let f = fraction.clamp(0.0, 1.0);
    if f <= 0.0 {
        return;
    }
    let left = inset;
    let right = w - inset;
    let top = inset;
    let bottom = h - inset;
    let mid_x = w * 0.5;
    let sw = (right - left - 2.0 * r).max(0.0);
    let sh = (bottom - top - 2.0 * r).max(0.0);
    let arc_len = std::f64::consts::FRAC_PI_2 * r;
    let total = 2.0 * sw + 2.0 * sh + 4.0 * arc_len;
    let mut rem = total * f;

    cr.new_path();
    cr.move_to(mid_x, top);

    let seg = sw * 0.5;
    if rem <= seg {
        cr.line_to(mid_x + rem, top);
        return;
    }
    cr.line_to(right - r, top);
    rem -= seg;

    if rem <= arc_len {
        let a = -std::f64::consts::FRAC_PI_2 + (rem / r);
        cr.arc(right - r, top + r, r, -std::f64::consts::FRAC_PI_2, a);
        return;
    }
    cr.arc(right - r, top + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    rem -= arc_len;

    if rem <= sh {
        cr.line_to(right, top + r + rem);
        return;
    }
    cr.line_to(right, bottom - r);
    rem -= sh;

    if rem <= arc_len {
        let a = rem / r;
        cr.arc(right - r, bottom - r, r, 0.0, a);
        return;
    }
    cr.arc(right - r, bottom - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    rem -= arc_len;

    if rem <= sw {
        cr.line_to(right - r - rem, bottom);
        return;
    }
    cr.line_to(left + r, bottom);
    rem -= sw;

    if rem <= arc_len {
        let a = std::f64::consts::FRAC_PI_2 + (rem / r);
        cr.arc(left + r, bottom - r, r, std::f64::consts::FRAC_PI_2, a);
        return;
    }
    cr.arc(
        left + r,
        bottom - r,
        r,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
    );
    rem -= arc_len;

    if rem <= sh {
        cr.line_to(left, bottom - r - rem);
        return;
    }
    cr.line_to(left, top + r);
    rem -= sh;

    if rem <= arc_len {
        let a = std::f64::consts::PI + (rem / r);
        cr.arc(left + r, top + r, r, std::f64::consts::PI, a);
        return;
    }
    cr.arc(
        left + r,
        top + r,
        r,
        std::f64::consts::PI,
        1.5 * std::f64::consts::PI,
    );
    rem -= arc_len;

    if rem < seg {
        cr.line_to(left + r + rem, top);
    } else {
        cr.close_path();
    }
}

fn draw_volume_ring(cr: &gtk4::cairo::Context, width: i32, height: i32, state: &AppState) {
    let alpha = state.volume_alpha.get();
    if alpha <= SETTLED_EPS {
        return;
    }
    let w = width as f64;
    let h = height as f64;
    let center_x = w / 2.0;
    let center_y = h / 2.0;
    let inset = 2.5;
    let r = (18.0_f64 - inset).max(1.0);

    // Subtle dark wash over the cover so the border track and % pop cleanly on bright art.
    trace_rounded_rect_border(cr, w, h, 0.0, 18.0, 1.0);
    cr.set_source_rgba(0.03, 0.04, 0.06, alpha * 0.28);
    let _ = cr.fill();

    // Full rounded-square track hugging the cover art edge.
    cr.set_line_width(4.5);
    cr.set_line_cap(gtk4::cairo::LineCap::Round);
    cr.set_line_join(gtk4::cairo::LineJoin::Round);
    trace_rounded_rect_border(cr, w, h, inset, r, 1.0);
    cr.set_source_rgba(1.0, 1.0, 1.0, alpha * 0.24);
    let _ = cr.stroke();

    // Active accent border sweeping clockwise from top-center.
    let vol = state.visual_volume.get().clamp(0.0, 100.0);
    if vol > 0.0 {
        let pal = crate::theme::active_palette();
        trace_rounded_rect_border(cr, w, h, inset, r, vol / 100.0);
        cr.set_source_rgba(pal.accent.0, pal.accent.1, pal.accent.2, alpha);
        let _ = cr.stroke();
    }

    // Soft dark disc behind the centered percentage for legibility on bright covers.
    cr.set_source_rgba(0.05, 0.06, 0.08, alpha * 0.65);
    cr.arc(center_x, center_y, 26.0, 0.0, std::f64::consts::TAU);
    let _ = cr.fill();

    let pct_text = format!("{}%", vol.round() as i32);
    cr.select_font_face(
        "sans-serif",
        gtk4::cairo::FontSlant::Normal,
        gtk4::cairo::FontWeight::Bold,
    );
    cr.set_font_size(16.0);
    if let Ok(ext) = cr.text_extents(&pct_text) {
        let tx = center_x - (ext.width() / 2.0 + ext.x_bearing());
        let ty = center_y - (ext.height() / 2.0 + ext.y_bearing());
        cr.set_source_rgba(0.96, 0.97, 0.99, alpha);
        cr.move_to(tx, ty);
        let _ = cr.show_text(&pct_text);
    }
}

fn draw_progress(cr: &gtk4::cairo::Context, width: i32, height: i32, state: &AppState) {
    let width = width as f64;
    let height = height as f64;
    let drawable_width = width - PROGRESS_PADDING * 2.0;
    if drawable_width <= 0.0 {
        return;
    }

    let curr = state.cairo_visual_curr.get();
    let tot = state.cairo_total.get().max(0.1);
    let pct = (curr / tot).clamp(0.0, 1.0);
    let current_pos = PROGRESS_PADDING + drawable_width * pct;

    let right_gap_offset = THUMB_RADIUS + VISIBLE_GAP;
    let center_y = height / 2.0;
    let base_amplitude = state.cairo_anim_amp.get();
    let phase = state.cairo_anim_phase.get();

    let transition_pct = (base_amplitude / WAVE_AMP_PLAYING).clamp(0.0, 1.0);
    let right_width = 8.0;
    let left_playing_width = 4.0;
    let left_width = right_width + transition_pct * (left_playing_width - right_width);
    let stretch_val = state.cairo_pill_stretch.get();

    // Remainder flat line (02-media.png: thin clean flat track)
    let right_start = current_pos + 6.0;
    if right_start < width - PROGRESS_PADDING {
        cr.move_to(right_start, center_y);
        cr.line_to(width - PROGRESS_PADDING, center_y);
        let pal = crate::theme::active_palette();
        cr.set_source_rgb(pal.control.0, pal.control.1, pal.control.2);
        cr.set_line_width(3.5);
        cr.set_line_cap(gtk4::cairo::LineCap::Round);
        let _ = cr.stroke();
    }

    // Wavy played portion with rounded end cap (no chunky thumb dot)
    let left_track_end = current_pos.max(PROGRESS_PADDING);
    if left_track_end > PROGRESS_PADDING + 1.0 {
        cr.new_path();
        cr.move_to(PROGRESS_PADDING, center_y);
        let start_ramp_px = 10.0;
        let end_ramp_px = 14.0;
        for x in (PROGRESS_PADDING.floor() as i32)..=(left_track_end.floor() as i32) {
            let x_f = x as f64;
            let wave_x = x_f - PROGRESS_PADDING;
            let mut amplitude = base_amplitude;
            if wave_x < start_ramp_px {
                amplitude *= wave_x / start_ramp_px;
            }
            if x_f > left_track_end - end_ramp_px {
                let dist = left_track_end - x_f;
                amplitude *= (dist / end_ramp_px).clamp(0.0, 1.0);
            }
            let wave_y = center_y + amplitude * (wave_x * WAVE_FREQUENCY + phase).sin();
            cr.line_to(x_f, wave_y);
        }
        cr.line_to(left_track_end, center_y);
        let pal = crate::theme::active_palette();
        cr.set_source_rgb(pal.accent.0, pal.accent.1, pal.accent.2);
        cr.set_line_width(3.5);
        cr.set_line_cap(gtk4::cairo::LineCap::Round);
        let _ = cr.stroke();
    }
    let _ = (right_gap_offset, right_width, left_playing_width, left_width, stretch_val);
}

pub fn attach(
    widgets: &AppWidgets,
    state: &Rc<AppState>,
    cfg: &Config,
    cmd_tx: async_channel::Sender<BackendCommand>,
) -> PlayerHandles {
    let num_bars = cfg.visualizer.num_bars.max(1);
    if state.visualizer_current.borrow().len() != num_bars {
        state
            .visualizer_current
            .borrow_mut()
            .resize(num_bars, RESTING_DOT_PX);
    }

    let latest_vol = Arc::new(AtomicI32::new(state.current_volume.get().round() as i32));
    let (vol_notify_tx, vol_notify_rx) = async_channel::bounded::<()>(1);
    start_volume_worker(latest_vol.clone(), vol_notify_rx, cmd_tx.clone());

    let repeat_mode = Rc::new(Cell::new(RepeatMode::Off));
    let on_elapsed: Rc<RefCell<Option<Rc<dyn Fn(f64)>>>> = Rc::new(RefCell::new(None));
    update_repeat_ui(&widgets.btn_repeat, &widgets.repeat_stack, RepeatMode::Off);

    // --- DRAWING FUNCTIONS ---
    let s_vis_play = state.clone();
    widgets.playing_vis_area.set_draw_func(move |_, cr, _, _| {
        let bars = s_vis_play.visualizer_current.borrow();
        draw_visualizer(cr, &bars, s_vis_play.visualizer_alpha.get());
    });

    let s_vis_pause = state.clone();
    widgets.paused_vis_area.set_draw_func(move |_, cr, _, _| {
        let bars = s_vis_pause.visualizer_current.borrow();
        draw_visualizer(cr, &bars, s_vis_pause.visualizer_alpha.get());
    });

    let s_vol_draw = state.clone();
    widgets
        .volume_ring_area
        .set_draw_func(move |_, cr, width, height| {
            draw_volume_ring(cr, width, height, &s_vol_draw);
        });

    let s_prog_draw = state.clone();
    widgets
        .progress_area
        .set_draw_func(move |_, cr, width, height| {
            draw_progress(cr, width, height, &s_prog_draw);
        });

    // --- ON-DEMAND TICK LOOP ---
    // Attached to the top-level window so mini-pill visualizers keep animating
    // even when `view_stack` or `room_stack` hides `progress_area`.
    let s_clock = state.clone();
    let progress_area = widgets.progress_area.clone();
    let time_elapsed = widgets.time_elapsed.clone();
    let playing_vis_area = widgets.playing_vis_area.clone();
    let paused_vis_area = widgets.paused_vis_area.clone();
    let island_pill_eq = widgets.island_pill.clone();
    let volume_ring_area = widgets.volume_ring_area.clone();
    let last_sec = Rc::new(Cell::new(-1_i64));
    let on_elapsed_tick = on_elapsed.clone();

    let tick = TickScheduler::new(widgets.window.clone().upcast::<Widget>(), move |_, dt| {
        let (visible, expanded) = {
            let ts = s_clock.transition.borrow();
            (ts.visible, ts.is_expanded())
        };
        if !visible {
            return false;
        }

        let mpd_state = s_clock.current_mpd_state.get();
        let is_playing = mpd_state == MpdState::Playing;

        let target_vis_alpha = if is_playing {
            VIS_ALPHA_PLAYING
        } else {
            VIS_ALPHA_PAUSED
        };
        let mut cur_vis_alpha = s_clock.visualizer_alpha.get();
        cur_vis_alpha += (target_vis_alpha - cur_vis_alpha) * (dt * 5.0).clamp(0.0, 1.0);

        let mut bars_changed = false;
        let mut bars_settled = true;
        {
            let mut current_bars = s_clock.visualizer_current.borrow_mut();
            let ph = s_clock.cairo_anim_phase.get();
            let smooth_speed = (dt * 22.0).clamp(0.0, 1.0);
            for (i, cur) in current_bars.iter_mut().enumerate() {
                let target = if is_playing {
                    let freq = 1.45 + (i as f64) * 0.27;
                    let phase_off = (i as f64) * 0.85;
                    RESTING_DOT_PX + (MAX_BAR_HEIGHT_PX - RESTING_DOT_PX) * (ph * freq + phase_off).sin().abs() * 0.78
                } else {
                    RESTING_DOT_PX
                };
                let prev = *cur;
                let mut next = prev + (target - prev) * smooth_speed;
                if next < RESTING_DOT_PX {
                    next = RESTING_DOT_PX;
                }
                if !is_playing && (next - RESTING_DOT_PX).abs() <= SETTLED_EPS {
                    next = RESTING_DOT_PX;
                } else if !is_playing {
                    bars_settled = false;
                }
                if (next - prev).abs() > 1e-4 {
                    bars_changed = true;
                }
                *cur = next;
            }
        }

        if !is_playing {
            if (cur_vis_alpha - target_vis_alpha).abs() <= SETTLED_EPS {
                if (cur_vis_alpha - target_vis_alpha).abs() > 1e-4 {
                    bars_changed = true;
                }
                cur_vis_alpha = target_vis_alpha;
            } else {
                bars_settled = false;
                bars_changed = true;
            }
        } else {
            bars_settled = false;
        }
        s_clock.visualizer_alpha.set(cur_vis_alpha);

        if mpd_state == MpdState::Playing {
            playing_vis_area.queue_draw();
            // Lightweight 3-bar sine bounce (replaces live FFT subprocess / rustfft).
            let ph = s_clock.cairo_anim_phase.get();
            let b0 = 0.35 + 0.55 * (ph * 1.45).sin().abs();
            let b1 = 0.45 + 0.55 * (ph * 1.95 + 1.1).sin().abs();
            let b2 = 0.30 + 0.55 * (ph * 1.65 + 2.3).sin().abs();
            island_pill_eq.set_eq_bars(&[b0, b1, b2]);
        } else if mpd_state == MpdState::Paused && bars_changed {
            paused_vis_area.queue_draw();
        }

        let mut v_timer = s_clock.volume_timer.get();
        if v_timer > 0.0 {
            v_timer = (v_timer - dt).max(0.0);
            s_clock.volume_timer.set(v_timer);
        }
        let prev_vol_alpha = s_clock.volume_alpha.get();
        let mut v_alpha = prev_vol_alpha
            + ((if v_timer > 0.0 { 1.0 } else { 0.0 }) - prev_vol_alpha)
                * (dt * if v_timer > 0.0 { 15.0 } else { 5.0 }).clamp(0.0, 1.0);
        if v_timer <= 0.0 && v_alpha <= SETTLED_EPS {
            v_alpha = 0.0;
        }
        s_clock.volume_alpha.set(v_alpha);

        let cur_vol = s_clock.current_volume.get();
        let mut v_vis = s_clock.visual_volume.get();
        v_vis += (cur_vol - v_vis) * (dt * 20.0).clamp(0.0, 1.0);
        if v_alpha == 0.0 && v_timer <= 0.0 {
            v_vis = cur_vol;
        }
        s_clock.visual_volume.set(v_vis);

        if v_alpha > SETTLED_EPS || prev_vol_alpha > SETTLED_EPS {
            volume_ring_area.queue_draw();
        }

        let dragging = s_clock.cairo_dragging.get();
        let total = s_clock.cairo_total.get();
        let mut target_time = s_clock.cairo_current.get();
        if s_clock.anim_playing.get() && !dragging {
            target_time += dt;
            if total > 0.0 {
                target_time = target_time.min(total);
            }
            s_clock.cairo_current.set(target_time);
        }

        let mut visual_time = s_clock.cairo_visual_curr.get();
        let dist = target_time - visual_time;
        let mut is_gliding = false;
        let mut needs_seek_settle = false;
        if dist.abs() > 0.1 {
            needs_seek_settle = true;
            is_gliding = s_clock.cairo_manual_seek.get() || dist < -1.0;
            if s_clock.cairo_manual_seek.get() {
                let total_safe = total.max(0.1);
                let speed = (dist.abs() * 15.0).clamp(total_safe * 0.5, total_safe * 2.0);
                let step = dist.signum() * speed * dt;
                if step.abs() >= dist.abs() {
                    visual_time = target_time;
                } else {
                    visual_time += step;
                }
            } else if dist < -0.5 {
                let speed = s_clock.cairo_rewind_speed.get().max(dist.abs() / 0.30);
                visual_time = (visual_time - speed * dt).max(target_time);
            } else {
                visual_time += dist * (dt * 15.0).clamp(0.0, 1.0);
            }
            s_clock.cairo_visual_curr.set(visual_time);
        } else {
            s_clock.cairo_visual_curr.set(target_time);
            if !dragging {
                s_clock.cairo_manual_seek.set(false);
            }
        }

        let prev_stretch = s_clock.cairo_pill_stretch.get();
        let target_stretch = if is_gliding || dragging { 1.0 } else { 0.0 };
        let mut new_stretch =
            prev_stretch + (target_stretch - prev_stretch) * (dt * 20.0).clamp(0.0, 1.0);
        if target_stretch == 0.0 && new_stretch <= SETTLED_EPS {
            new_stretch = 0.0;
        }
        s_clock.cairo_pill_stretch.set(new_stretch);

        let target_amp = if s_clock.anim_playing.get() {
            WAVE_AMP_PLAYING
        } else {
            0.0
        };
        let prev_amp = s_clock.cairo_anim_amp.get();
        let mut current_amp = prev_amp;
        if current_amp != target_amp {
            if !expanded && target_amp == 0.0 {
                // Snap flat immediately while collapsed so pausing via media keys
                // never leaves the bar frozen mid-wave on the next open.
                current_amp = 0.0;
            } else {
                current_amp = if current_amp < target_amp {
                    (current_amp + dt * WAVE_AMP_PLAYING).min(target_amp)
                } else {
                    (current_amp - dt * WAVE_AMP_PLAYING).max(target_amp)
                };
                if target_amp == 0.0 && current_amp <= SETTLED_EPS {
                    current_amp = 0.0;
                }
            }
            s_clock.cairo_anim_amp.set(current_amp);
        }
        if current_amp > SETTLED_EPS {
            s_clock.cairo_anim_phase.set(
                s_clock.cairo_anim_phase.get()
                    - dt * 4.0 * (current_amp / WAVE_AMP_PLAYING).clamp(0.2, 1.0),
            );
        }

        let progress_changed = is_playing
            || needs_seek_settle
            || dragging
            || current_amp > SETTLED_EPS
            || prev_amp > SETTLED_EPS
            || new_stretch > SETTLED_EPS
            || prev_stretch > SETTLED_EPS;
        if expanded && progress_changed {
            progress_area.queue_draw();
        }

        let vis_curr = s_clock.cairo_visual_curr.get();
        if let Some(cb) = on_elapsed_tick.borrow().clone() {
            cb(vis_curr);
        }
        let current_sec = vis_curr.max(0.0).floor() as i64;
        if current_sec != last_sec.get() {
            last_sec.set(current_sec);
            time_elapsed.set_label(&format_time(vis_curr));
        }

        let keep_vol_alpha = if v_timer > 0.0 { 1.0 } else { v_alpha };
        should_keep_ticking(
            visible,
            is_playing,
            bars_settled,
            keep_vol_alpha,
            current_amp,
            is_gliding || needs_seek_settle || dragging,
            new_stretch,
        )
    });

    // --- VOLUME INTERACTION (NON-BLOCKING) ---
    let art_scroll = EventControllerScroll::new(EventControllerScrollFlags::VERTICAL);
    let s_vol_scroll = state.clone();
    let latest_vol_scroll = latest_vol.clone();
    let vol_notify_scroll = vol_notify_tx.clone();
    let tick_scroll = tick.clone();
    art_scroll.connect_scroll(move |_, _, dy| {
        let new_vol = (s_vol_scroll.current_volume.get() + (-dy * 1.5)).clamp(0.0, 100.0);
        s_vol_scroll.current_volume.set(new_vol);
        s_vol_scroll.volume_timer.set(VOLUME_RING_TIMEOUT_SECS);
        latest_vol_scroll.store(new_vol.round() as i32, Ordering::Relaxed);
        let _ = vol_notify_scroll.try_send(());
        tick_scroll.ensure_running();
        gtk4::glib::Propagation::Stop
    });
    widgets.art_volume_overlay.add_controller(art_scroll);

    let art_right_click = GestureClick::new();
    art_right_click.set_button(3);
    let s_mute = state.clone();
    let latest_vol_mute = latest_vol.clone();
    let vol_notify_mute = vol_notify_tx;
    let tick_mute = tick.clone();
    art_right_click.connect_released(move |_, _, _, _| {
        let current = s_mute.current_volume.get();
        let target = if current > 0.0 {
            s_mute.last_unmuted_volume.set(current);
            0.0
        } else {
            s_mute.last_unmuted_volume.get().clamp(10.0, 100.0)
        };
        s_mute.current_volume.set(target);
        s_mute.volume_timer.set(VOLUME_RING_TIMEOUT_SECS);
        latest_vol_mute.store(target.round() as i32, Ordering::Relaxed);
        let _ = vol_notify_mute.try_send(());
        tick_mute.ensure_running();
    });
    widgets.art_volume_overlay.add_controller(art_right_click);

    // --- PROGRESS SEEK INTERACTION ---
    let click_seek = GestureClick::new();
    let drag_seek = GestureDrag::new();

    let s_click_p = state.clone();
    let cmd_seek_pressed = cmd_tx.clone();
    let tick_seek_p = tick.clone();
    click_seek.connect_pressed(move |gesture, n_press, x, _| {
        if let Some(w) = gesture.widget() {
            let width = w.width() as f64;
            let drawable_width = (width - PROGRESS_PADDING * 2.0).max(0.0);
            let curr_pct = (s_click_p.cairo_visual_curr.get()
                / s_click_p.cairo_total.get().max(0.1))
            .clamp(0.0, 1.0);
            let current_pos = PROGRESS_PADDING + drawable_width * curr_pct;

            if n_press == 2 && (x - current_pos).abs() <= DOUBLE_CLICK_THUMB_RADIUS {
                s_click_p.cairo_manual_seek.set(false);
                s_click_p.cairo_dragging.set(false);
                s_click_p.cairo_current.set(0.0);
                s_click_p
                    .cairo_rewind_speed
                    .set(s_click_p.cairo_visual_curr.get() / 0.30);
                s_click_p
                    .last_seek_time
                    .set(gtk4::glib::monotonic_time() as f64 / 1_000_000.0);
                let _ = cmd_seek_pressed.try_send(BackendCommand::Seek(0.0));
                tick_seek_p.ensure_running();
                return;
            }

            s_click_p.cairo_dragging.set(true);
            s_click_p.cairo_manual_seek.set(true);
            let pct = seek_pct_from_x(x, width, PROGRESS_PADDING);
            s_click_p
                .cairo_current
                .set(pct * s_click_p.cairo_total.get());
            tick_seek_p.ensure_running();
        }
    });

    let s_click_r = state.clone();
    let cmd_seek_r = cmd_tx.clone();
    let tick_seek_r = tick.clone();
    click_seek.connect_released(move |gesture, n_press, x, _| {
        s_click_r.cairo_dragging.set(false);
        if n_press == 2 {
            tick_seek_r.ensure_running();
            return;
        }
        s_click_r
            .last_seek_time
            .set(gtk4::glib::monotonic_time() as f64 / 1_000_000.0);
        if let Some(w) = gesture.widget() {
            let pct = seek_pct_from_x(x, w.width() as f64, PROGRESS_PADDING);
            let target = pct * s_click_r.cairo_total.get();
            s_click_r.cairo_current.set(target);
            let _ = cmd_seek_r.try_send(BackendCommand::Seek(target));
        }
        tick_seek_r.ensure_running();
    });

    let s_click_cancel = state.clone();
    let tick_click_cancel = tick.clone();
    click_seek.connect_cancel(move |_, _| {
        s_click_cancel.cairo_dragging.set(false);
        tick_click_cancel.ensure_running();
    });

    let s_drag = state.clone();
    let area_mot = widgets.progress_area.clone();
    let time_mot = widgets.time_elapsed.clone();
    let tick_drag = tick.clone();
    drag_seek.connect_drag_update(move |gesture, offset_x, _| {
        if s_drag.cairo_dragging.get() {
            if let (Some(w), Some((start_x, _))) = (gesture.widget(), gesture.start_point()) {
                let pct = seek_pct_from_x(start_x + offset_x, w.width() as f64, PROGRESS_PADDING);
                let target = pct * s_drag.cairo_total.get();
                s_drag.cairo_current.set(target);
                s_drag.cairo_visual_curr.set(target);
                area_mot.queue_draw();
                time_mot.set_label(&format_time(target));
                tick_drag.ensure_running();
            }
        }
    });

    let s_drag_end = state.clone();
    let tick_drag_end = tick.clone();
    drag_seek.connect_drag_end(move |_, _, _| {
        s_drag_end.cairo_dragging.set(false);
        tick_drag_end.ensure_running();
    });

    let s_drag_cancel = state.clone();
    let tick_drag_cancel = tick.clone();
    drag_seek.connect_cancel(move |_, _| {
        s_drag_cancel.cairo_dragging.set(false);
        tick_drag_cancel.ensure_running();
    });

    widgets.progress_area.add_controller(click_seek);
    widgets.progress_area.add_controller(drag_seek);

    // --- PLAYBACK CONTROLS (NON-BLOCKING OPTIMISTIC UI) ---
    let s_play = state.clone();
    let btn_play_opt = widgets.btn_play.clone();
    let tx_play = cmd_tx.clone();
    let tick_play = tick.clone();
    widgets.btn_play.connect_clicked(move |_| {
        if s_play.current_mpd_state.get() == MpdState::Playing {
            s_play.current_mpd_state.set(MpdState::Paused);
            s_play.anim_playing.set(false);
            btn_play_opt.set_label(ICON_PLAY);
        } else {
            s_play.current_mpd_state.set(MpdState::Playing);
            s_play.anim_playing.set(true);
            btn_play_opt.set_label(ICON_PAUSE);
        }
        let _ = tx_play.try_send(BackendCommand::TogglePlay);
        tick_play.ensure_running();
    });

    let s_next = state.clone();
    let tx_next = cmd_tx.clone();
    let tick_next = tick.clone();
    widgets.btn_next.connect_clicked(move |_| {
        s_next.cairo_manual_seek.set(false);
        s_next.cairo_dragging.set(false);
        s_next.cairo_pill_stretch.set(0.0);
        let _ = tx_next.try_send(BackendCommand::Next);
        tick_next.ensure_running();
    });

    let s_prev = state.clone();
    let tx_prev = cmd_tx.clone();
    let tick_prev = tick.clone();
    widgets.btn_prev.connect_clicked(move |_| {
        s_prev.cairo_manual_seek.set(false);
        s_prev.cairo_dragging.set(false);
        s_prev.cairo_pill_stretch.set(0.0);
        let _ = tx_prev.try_send(BackendCommand::Prev);
        tick_prev.ensure_running();
    });

    let btn_shuff_opt = widgets.btn_shuffle.clone();
    let shuff_stack_opt = widgets.shuffle_stack.clone();
    let tx_shuff = cmd_tx.clone();
    widgets.btn_shuffle.connect_clicked(move |_| {
        if btn_shuff_opt.has_css_class("active") {
            btn_shuff_opt.remove_css_class("active");
            shuff_stack_opt.set_visible_child_name("off");
        } else {
            btn_shuff_opt.add_css_class("active");
            shuff_stack_opt.set_visible_child_name("on");
        }
        let _ = tx_shuff.try_send(BackendCommand::ToggleShuffle);
    });

    let btn_rep_opt = widgets.btn_repeat.clone();
    let rep_stack_opt = widgets.repeat_stack.clone();
    let repeat_mode_click = repeat_mode.clone();
    let tx_rep = cmd_tx;
    widgets.btn_repeat.connect_clicked(move |_| {
        let next = cycle_repeat_mode(repeat_mode_click.get());
        repeat_mode_click.set(next);
        update_repeat_ui(&btn_rep_opt, &rep_stack_opt, next);
        let _ = tx_rep.try_send(BackendCommand::CycleRepeat);
    });

    PlayerHandles {
        tick,
        latest_vol,
        large_art_stack: widgets.large_art_stack.clone(),
        art_pic_a: widgets.art_pic_a.clone(),
        art_pic_b: widgets.art_pic_b.clone(),
        art_next_is_b: Rc::new(Cell::new(false)),
        btn_repeat: widgets.btn_repeat.clone(),
        repeat_stack: widgets.repeat_stack.clone(),
        repeat_mode,
        on_elapsed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicI32;
    use std::sync::Arc;

    #[test]
    fn test_seek_pct_from_x_clamps_and_matches_padding() {
        assert!((seek_pct_from_x(9.0, 200.0, 9.0) - 0.0).abs() < 1e-6);
        assert!((seek_pct_from_x(191.0, 200.0, 9.0) - 1.0).abs() < 1e-6);
        assert!((seek_pct_from_x(100.0, 200.0, 9.0) - 0.5).abs() < 1e-6);
        assert_eq!(seek_pct_from_x(-50.0, 200.0, 9.0), 0.0);
        assert_eq!(seek_pct_from_x(999.0, 200.0, 9.0), 1.0);
        assert_eq!(seek_pct_from_x(10.0, 10.0, 9.0), 0.0); // tiny width never panics/divides by 0
    }

    #[test]
    fn test_format_time_handles_negative_and_minutes() {
        assert_eq!(format_time(-3.0), "0:00");
        assert_eq!(format_time(65.9), "1:05");
        assert_eq!(format_time(600.0), "10:00");
    }

    #[test]
    fn test_should_keep_ticking_stops_when_settled() {
        assert!(!should_keep_ticking(false, true, false, 1.0, 3.5, true, 1.0)); // hidden always stops
        assert!(should_keep_ticking(true, true, true, 0.0, 0.0, false, 0.0)); // playing keeps ticking
        assert!(should_keep_ticking(true, false, false, 0.0, 0.0, false, 0.0)); // bars still falling
        assert!(should_keep_ticking(true, false, true, 0.5, 0.0, false, 0.0)); // volume ring fading
        assert!(should_keep_ticking(true, false, true, 0.0, 0.2, false, 0.0)); // wave settling
        assert!(!should_keep_ticking(true, false, true, 0.0, 0.0, false, 0.0)); // fully settled stops
    }

    #[test]
    fn test_vis_bar_x_centers_arbitrary_bar_counts() {
        for i in 0..8 {
            let expected = 22.5 + (i as f64 - 3.5) * 5.2;
            assert!((vis_bar_x(i, 8) - expected).abs() < 1e-9);
        }
        assert!((vis_bar_x(0, 1) - 22.5).abs() < 1e-9);
        // Symmetric around 22.5 for odd and even counts.
        assert!((vis_bar_x(0, 5) + vis_bar_x(4, 5) - 45.0).abs() < 1e-9);
        assert!((vis_bar_x(0, 12) + vis_bar_x(11, 12) - 45.0).abs() < 1e-9);
    }

    #[test]
    fn test_compute_dt_clamps_and_resets_after_idle() {
        assert!((compute_dt(None, 10.0) - (1.0 / 60.0)).abs() < 1e-9);
        assert!((compute_dt(Some(10.0), 10.008) - 0.008).abs() < 1e-9); // 125 Hz exact
        assert_eq!(compute_dt(Some(10.0), 10.0), 0.001); // clamps lower bound
        assert_eq!(compute_dt(Some(10.0), 10.5), 0.1); // clamps frame drop
        assert_eq!(compute_dt(Some(10.0), 9.0), 0.001); // backwards clock never negative
    }

    #[test]
    fn test_cycle_repeat_mode_cycles_all_three_states() {
        assert_eq!(cycle_repeat_mode(RepeatMode::Off), RepeatMode::All);
        assert_eq!(cycle_repeat_mode(RepeatMode::All), RepeatMode::One);
        assert_eq!(cycle_repeat_mode(RepeatMode::One), RepeatMode::Off);
    }

    #[test]
    fn test_volume_worker_coalesces_to_latest_and_does_not_suppress_external_resync() {
        let latest_vol = Arc::new(AtomicI32::new(0));
        let (notify_tx, notify_rx) = async_channel::bounded::<()>(1);
        let (cmd_tx, cmd_rx) = async_channel::bounded::<BackendCommand>(8);

        // Pre-fill notify before spawning so the worker drains a single burst with the final value.
        latest_vol.store(15, std::sync::atomic::Ordering::Relaxed);
        let _ = notify_tx.try_send(());
        latest_vol.store(42, std::sync::atomic::Ordering::Relaxed);
        let _ = notify_tx.try_send(());
        latest_vol.store(120, std::sync::atomic::Ordering::Relaxed); // clamped to 100
        let _ = notify_tx.try_send(());

        start_volume_worker(latest_vol.clone(), notify_rx, cmd_tx);

        match cmd_rx.recv_blocking() {
            Ok(BackendCommand::SetVolume(v)) => assert_eq!(v, 100),
            other => panic!("expected SetVolume(100), got {other:?}"),
        }

        // Sending the same value again in a later burst still propagates (e.g. after external MPD change).
        // `notify_rx` is guaranteed drained before the worker sends the previous command.
        latest_vol.store(100, std::sync::atomic::Ordering::Relaxed);
        notify_tx.try_send(()).unwrap();
        match cmd_rx.recv_blocking() {
            Ok(BackendCommand::SetVolume(v)) => assert_eq!(v, 100),
            other => panic!("expected SetVolume(100) on second burst, got {other:?}"),
        }
    }
}
