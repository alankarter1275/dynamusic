use crate::backend::{self, BackendCommand};
use crate::queue::{QueuePanel, TrackData};
use crate::ui::AppWidgets;
use gtk4::prelude::*;
use gtk4::{EventControllerScroll, GestureClick, GestureDrag};
use gtk4_layer_shell::{Edge, LayerShell};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq)]
pub enum MpdState {
    Stopped,
    Playing,
    Paused,
}

#[derive(Clone)]
struct MpdSyncState {
    state: MpdState,
    volume: f64,
    duration: f64,
    elapsed: f64,
    random: bool,
    single: bool,
    has_song: bool,
    file: String,
    title: String,
    artist: String,
    queue_data: Vec<TrackData>,
    curr_idx: u32,
    total_queue_len: usize,
}

struct AppState {
    visualizer_current: RefCell<[f64; 8]>,
    visualizer_alpha: Cell<f64>,
    current_volume: Cell<f64>,
    visual_volume: Cell<f64>,
    last_unmuted_volume: Cell<f64>,
    volume_alpha: Cell<f64>,
    volume_timer: Cell<f64>,
    is_expanded: Cell<bool>,
    is_animating: Cell<bool>,
    opened_while_hidden: Cell<bool>,
    current_mpd_state: Cell<MpdState>,
    current_playing_file: RefCell<String>,
    last_seek_time: Cell<f64>,
    cairo_current: Cell<f64>,
    cairo_total: Cell<f64>,
    cairo_dragging: Cell<bool>,
    cairo_visual_curr: Cell<f64>,
    cairo_pill_stretch: Cell<f64>,
    cairo_manual_seek: Cell<bool>,
    cairo_rewind_speed: Cell<f64>,
    cairo_anim_phase: Cell<f64>,
    cairo_anim_amp: Cell<f64>,
    anim_playing: Cell<bool>,
}

pub fn start(
    widgets: AppWidgets,
    q_panel_rc: Rc<QueuePanel>,
    cmd_tx: async_channel::Sender<BackendCommand>,
) {
    let state = Rc::new(AppState {
        visualizer_current: RefCell::new([3.5; 8]),
        visualizer_alpha: Cell::new(0.50),
        current_volume: Cell::new(50.0),
        visual_volume: Cell::new(50.0),
        last_unmuted_volume: Cell::new(50.0),
        volume_alpha: Cell::new(0.0),
        volume_timer: Cell::new(0.0),
        is_expanded: Cell::new(false),
        is_animating: Cell::new(false),
        opened_while_hidden: Cell::new(false),
        current_mpd_state: Cell::new(MpdState::Stopped),
        current_playing_file: RefCell::new(String::new()),
        last_seek_time: Cell::new(0.0),
        cairo_current: Cell::new(0.0),
        cairo_total: Cell::new(100.0),
        cairo_dragging: Cell::new(false),
        cairo_visual_curr: Cell::new(0.0),
        cairo_pill_stretch: Cell::new(0.0),
        cairo_manual_seek: Cell::new(false),
        cairo_rewind_speed: Cell::new(0.0),
        cairo_anim_phase: Cell::new(0.0),
        cairo_anim_amp: Cell::new(0.0),
        anim_playing: Cell::new(false),
    });

    let bar_targets = Arc::new(Mutex::new(vec![3.5f64; 8]));
    let is_mpd_playing = Arc::new(std::sync::atomic::AtomicBool::new(false));

    // --- CHANNELS ---
    let (mpd_sender, mpd_receiver) = async_channel::bounded::<()>(20);
    let (search_tx, search_rx) = async_channel::unbounded::<(String, String)>();
    let (search_res_tx, search_res_rx) = async_channel::unbounded::<Vec<TrackData>>();
    let (vol_tx, vol_rx) = async_channel::bounded::<f64>(2);
    let (art_sender, art_receiver) = async_channel::unbounded::<(bool, String, bool)>();
    let (ui_sync_tx, ui_sync_rx) = async_channel::unbounded::<MpdSyncState>();

    // --- DRAWING FUNCTIONS ---
    let s_vis = state.clone();
    widgets.playing_vis_area.set_draw_func(move |_, cr, _, _| {
        let bars = *s_vis.visualizer_current.borrow();
        let alpha = s_vis.visualizer_alpha.get();
        cr.set_line_width(3.5);
        cr.set_line_cap(gtk4::cairo::LineCap::Round);
        for (i, &bar) in bars.iter().enumerate() {
            let h = bar.clamp(3.5, 15.0);
            let x = 22.5 + (i as f64 - 3.5) * 5.2;
            let y_top = 7.5 - (h / 2.0) + 1.75;
            let y_bottom = 7.5 + (h / 2.0) - 1.75;

            // Subtle vertical gradient: crisp base blue to glowing light tip with smooth alpha transition
            let gradient = gtk4::cairo::LinearGradient::new(x, y_bottom, x, y_top);
            gradient.add_color_stop_rgba(0.0, 0.380, 0.686, 0.937, alpha);
            gradient.add_color_stop_rgba(1.0, 0.604, 0.824, 1.000, alpha);
            let _ = cr.set_source(&gradient);

            cr.move_to(x, y_top);
            cr.line_to(x, y_bottom);
            let _ = cr.stroke();
        }
    });

    let s_vis_p = state.clone();
    widgets.paused_vis_area.set_draw_func(move |_, cr, _, _| {
        let bars = *s_vis_p.visualizer_current.borrow();
        let alpha = s_vis_p.visualizer_alpha.get();
        cr.set_line_width(3.5);
        cr.set_line_cap(gtk4::cairo::LineCap::Round);
        for (i, &bar) in bars.iter().enumerate() {
            let h = bar.clamp(3.5, 15.0);
            let x = 22.5 + (i as f64 - 3.5) * 5.2;
            let y_top = 7.5 - (h / 2.0) + 1.75;
            let y_bottom = 7.5 + (h / 2.0) - 1.75;

            let gradient = gtk4::cairo::LinearGradient::new(x, y_bottom, x, y_top);
            gradient.add_color_stop_rgba(0.0, 0.380, 0.686, 0.937, alpha);
            gradient.add_color_stop_rgba(1.0, 0.604, 0.824, 1.000, alpha);
            let _ = cr.set_source(&gradient);

            cr.move_to(x, y_top);
            cr.line_to(x, y_bottom);
            let _ = cr.stroke();
        }
    });

    let s_vol_draw = state.clone();
    widgets
        .volume_ring_area
        .set_draw_func(move |_, cr, width, height| {
            let alpha = s_vol_draw.volume_alpha.get();
            if alpha <= 0.01 {
                return;
            }
            let center_x = width as f64 / 2.0;
            let center_y = height as f64 / 2.0;
            cr.set_source_rgba(0.24, 0.26, 0.31, alpha * 0.4);
            cr.set_line_width(4.0);
            cr.set_line_cap(gtk4::cairo::LineCap::Round);
            cr.arc(center_x, center_y, 92.0, 0.0, 2.0 * std::f64::consts::PI);
            let _ = cr.stroke();

            let vol = s_vol_draw.visual_volume.get().clamp(0.0, 100.0);
            if vol > 0.0 {
                let start = -std::f64::consts::FRAC_PI_2;
                cr.set_source_rgba(0.380, 0.686, 0.937, alpha);
                cr.arc(
                    center_x,
                    center_y,
                    92.0,
                    start,
                    start + (vol / 100.0) * 2.0 * std::f64::consts::PI,
                );
                let _ = cr.stroke();
            }
        });

    let art_scroll = EventControllerScroll::new(gtk4::EventControllerScrollFlags::VERTICAL);
    let s_vol_scroll = state.clone();
    let vol_tx_scroll = vol_tx.clone();
    art_scroll.connect_scroll(move |_, _, dy| {
        let new_vol = (s_vol_scroll.current_volume.get() + (-dy * 1.5)).clamp(0.0, 100.0);
        s_vol_scroll.current_volume.set(new_vol);
        s_vol_scroll.volume_timer.set(1.5);
        let _ = vol_tx_scroll.send_blocking(new_vol);
        gtk4::glib::Propagation::Stop
    });
    widgets.art_volume_overlay.add_controller(art_scroll);

    let art_right_click = GestureClick::new();
    art_right_click.set_button(3);
    let s_mute = state.clone();
    let vol_tx_mute = vol_tx.clone();
    art_right_click.connect_released(move |_, _, _, _| {
        let current = s_mute.current_volume.get();
        if current > 0.0 {
            s_mute.last_unmuted_volume.set(current);
            s_mute.current_volume.set(0.0);
            s_mute.volume_timer.set(1.5);
            let _ = vol_tx_mute.send_blocking(0.0);
        } else {
            let restore = s_mute.last_unmuted_volume.get().max(10.0);
            s_mute.current_volume.set(restore);
            s_mute.volume_timer.set(1.5);
            let _ = vol_tx_mute.send_blocking(restore);
        }
    });
    widgets.art_volume_overlay.add_controller(art_right_click);

    let s_prog = state.clone();
    widgets
        .progress_area
        .set_draw_func(move |_, cr, width, height| {
            let width = width as f64;
            let height = height as f64;
            let curr = s_prog.cairo_visual_curr.get();
            let tot = s_prog.cairo_total.get().max(0.1);
            let pct = (curr / tot).clamp(0.0, 1.0);

            const THUMB_RADIUS: f64 = 7.0;
            const VISIBLE_GAP: f64 = 9.0;
            let right_gap_offset = THUMB_RADIUS + VISIBLE_GAP;
            let padding = THUMB_RADIUS + 2.0;

            let drawable_width = width - padding * 2.0;
            let current_pos = padding + drawable_width * pct;

            let center_y = height / 2.0;
            let base_amplitude = s_prog.cairo_anim_amp.get();
            const WAVE_FREQUENCY: f64 = 0.22;
            let phase = s_prog.cairo_anim_phase.get();

            let transition_pct = (base_amplitude / 3.5).clamp(0.0, 1.0);
            let right_width = 8.0;
            let left_playing_width = 4.0;
            let left_width = right_width + transition_pct * (left_playing_width - right_width);
            let stretch_val = s_prog.cairo_pill_stretch.get();

            let right_start = current_pos + right_gap_offset;
            if right_start < width - padding {
                cr.move_to(right_start, center_y);
                cr.line_to(width - padding, center_y);
                cr.set_source_rgb(0.24, 0.26, 0.31);
                cr.set_line_width(right_width);
                cr.set_line_cap(gtk4::cairo::LineCap::Round);
                let _ = cr.stroke();
            }

            let bleed_compensation = stretch_val * 4.0;
            let left_track_end = (current_pos - bleed_compensation).max(padding);

            if left_track_end > padding + 1.0 {
                cr.new_path();
                cr.move_to(padding, center_y);
                let start_ramp_px = 12.0;
                let thumb_ramp_px = 25.0;
                for x in (padding.floor() as i32)..=left_track_end.floor() as i32 {
                    let x_f = x as f64;
                    let wave_x = x_f - padding;
                    let mut amplitude = base_amplitude;
                    if wave_x < start_ramp_px {
                        amplitude *= wave_x / start_ramp_px;
                    }
                    if x_f > current_pos - thumb_ramp_px {
                        let dist_from_thumb = current_pos - x_f;
                        amplitude *= (dist_from_thumb / thumb_ramp_px).clamp(0.0, 1.0);
                    }
                    let wave_y = center_y + amplitude * (wave_x * WAVE_FREQUENCY + phase).sin();
                    cr.line_to(x_f, wave_y);
                }
                cr.line_to(left_track_end, center_y);
                cr.set_source_rgb(0.38, 0.68, 0.93);
                cr.set_line_width(left_width);
                cr.set_line_cap(gtk4::cairo::LineCap::Round);
                let _ = cr.stroke();
            }

            let max_vertical_stretch = 10.5;
            let current_stretch = stretch_val * max_vertical_stretch;
            let base_width = THUMB_RADIUS * 2.0;
            let thin_width = 4.0;
            let current_width = base_width - (stretch_val * (base_width - thin_width));

            cr.new_path();
            cr.move_to(current_pos, center_y - current_stretch);
            cr.line_to(current_pos, center_y + current_stretch);
            cr.set_source_rgb(0.38, 0.68, 0.93);
            cr.set_line_width(current_width);
            cr.set_line_cap(gtk4::cairo::LineCap::Round);
            let _ = cr.stroke();
        });

    let click_seek = GestureClick::new();
    let drag_seek = GestureDrag::new();

    let s_click_p = state.clone();
    let cmd_seek_pressed = cmd_tx.clone();
    click_seek.connect_pressed(move |gesture, n_press, x, _| {
        if let Some(w) = gesture.widget() {
            let width = w.allocated_width() as f64;
            const THUMB_RADIUS: f64 = 7.0;
            let padding = THUMB_RADIUS + 2.0;
            let drawable_width = (width - padding * 2.0).max(1.0);
            let pct = (s_click_p.cairo_visual_curr.get() / s_click_p.cairo_total.get().max(0.1))
                .clamp(0.0, 1.0);
            let current_pos = padding + drawable_width * pct;

            // Double-click on the circular indicator (thumb) to restart track
            if n_press == 2 && (x - current_pos).abs() <= 20.0 {
                s_click_p.cairo_manual_seek.set(false);
                s_click_p.cairo_current.set(0.0);
                s_click_p
                    .cairo_rewind_speed
                    .set(s_click_p.cairo_visual_curr.get() / 0.30);
                let _ = cmd_seek_pressed.send_blocking(BackendCommand::Seek(0.0));
                return;
            }

            s_click_p.cairo_dragging.set(true);
            s_click_p.cairo_manual_seek.set(true);
            let pct = ((x - 9.0) / (width - 18.0).max(1.0)).clamp(0.0, 1.0);
            s_click_p
                .cairo_current
                .set(pct * s_click_p.cairo_total.get());
        }
    });

    let s_click_r = state.clone();
    let cmd_seek = cmd_tx.clone();
    click_seek.connect_released(move |gesture, n_press, x, _| {
        s_click_r.cairo_dragging.set(false);
        if n_press == 2 {
            return;
        }
        s_click_r
            .last_seek_time
            .set(gtk4::glib::monotonic_time() as f64 / 1_000_000.0);
        if let Some(w) = gesture.widget() {
            let pct = ((x - 9.0) / (w.allocated_width() as f64 - 18.0).max(1.0)).clamp(0.0, 1.0);
            let target = pct * s_click_r.cairo_total.get();
            s_click_r.cairo_current.set(target);
            let _ = cmd_seek.send_blocking(BackendCommand::Seek(target));
        }
    });

    let s_drag = state.clone();
    let area_mot = widgets.progress_area.clone();
    let time_mot = widgets.time_elapsed.clone();
    drag_seek.connect_drag_update(move |gesture, offset_x, _| {
        if s_drag.cairo_dragging.get() {
            if let (Some(w), Some((start_x, _))) = (gesture.widget(), gesture.start_point()) {
                let pct = (((start_x + offset_x) - 9.0)
                    / (w.allocated_width() as f64 - 18.0).max(1.0))
                .clamp(0.0, 1.0);
                let target = pct * s_drag.cairo_total.get();
                s_drag.cairo_current.set(target);
                s_drag.cairo_visual_curr.set(target);
                area_mot.queue_draw();
                time_mot.set_label(&format!(
                    "{}:{:02}",
                    (target / 60.0) as i32,
                    (target % 60.0).floor() as i32
                ));
            }
        }
    });

    widgets.progress_area.add_controller(click_seek);
    widgets.progress_area.add_controller(drag_seek);

    // --- OPTIMISTIC UI UPDATES ---
    let s_play = state.clone();
    let btn_play_opt = widgets.btn_play.clone();
    let tx_play = cmd_tx.clone();
    let is_mpd_playing_play = is_mpd_playing.clone();
    widgets.btn_play.connect_clicked(move |_| {
        if s_play.current_mpd_state.get() == MpdState::Playing {
            s_play.current_mpd_state.set(MpdState::Paused);
            s_play.anim_playing.set(false);
            is_mpd_playing_play.store(false, std::sync::atomic::Ordering::Relaxed);
            btn_play_opt.set_label("");
        } else {
            s_play.current_mpd_state.set(MpdState::Playing);
            s_play.anim_playing.set(true);
            is_mpd_playing_play.store(true, std::sync::atomic::Ordering::Relaxed);
            btn_play_opt.set_label("");
        }
        let _ = tx_play.send_blocking(BackendCommand::TogglePlay);
    });

    let s_next = state.clone();
    let tx_next = cmd_tx.clone();
    widgets.btn_next.connect_clicked(move |_| {
        s_next.cairo_manual_seek.set(false);
        s_next.cairo_dragging.set(false);
        s_next.cairo_pill_stretch.set(0.0);
        let _ = tx_next.send_blocking(BackendCommand::Next);
    });

    let s_prev = state.clone();
    let tx_prev = cmd_tx.clone();
    widgets.btn_prev.connect_clicked(move |_| {
        s_prev.cairo_manual_seek.set(false);
        s_prev.cairo_dragging.set(false);
        s_prev.cairo_pill_stretch.set(0.0);
        let _ = tx_prev.send_blocking(BackendCommand::Prev);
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
        let _ = tx_shuff.send_blocking(BackendCommand::ToggleShuffle);
    });

    let btn_rep_opt = widgets.btn_repeat.clone();
    let rep_stack_opt = widgets.repeat_stack.clone();
    let tx_rep = cmd_tx.clone();
    widgets.btn_repeat.connect_clicked(move |_| {
        if btn_rep_opt.has_css_class("active") {
            btn_rep_opt.remove_css_class("active");
            rep_stack_opt.set_visible_child_name("off");
        } else {
            btn_rep_opt.add_css_class("active");
            rep_stack_opt.set_visible_child_name("on");
        }
        let _ = tx_rep.send_blocking(BackendCommand::ToggleRepeat);
    });

    let vs_queue = widgets.view_stack.clone();
    let queue_adj = q_panel_rc.scrolled_window.vadjustment();
    widgets.queue_btn.connect_clicked(move |_| {
        vs_queue.set_visible_child_name("queue_page");
        let adj = queue_adj.clone();
        gtk4::glib::timeout_add_local_once(std::time::Duration::from_millis(50), move || {
            adj.set_value(114.0)
        });
    });

    let vs_back = widgets.view_stack.clone();
    q_panel_rc.btn_back.connect_clicked(move |_| {
        vs_back.set_visible_child_name("player_page");
    });

    let search_tx_clone = search_tx.clone();
    let current_scope_clone = q_panel_rc.current_scope.clone();
    q_panel_rc.search_bar.connect_changed(move |entry| {
        let text = entry.text().to_string();
        if !text.starts_with('/') {
            let scope = current_scope_clone.borrow().clone();
            let _ = search_tx_clone.send_blocking((scope, text));
        }
    });

    // --- THE MAIN FRAME CLOCK ---
    let s_clock = state.clone();
    let anim_area = widgets.progress_area.clone();
    let anim_clock = widgets.time_elapsed.clone();
    let main_playing_vis = widgets.playing_vis_area.clone();
    let main_paused_vis = widgets.paused_vis_area.clone();
    let main_volume_ring = widgets.volume_ring_area.clone();
    let main_bar_targets = bar_targets.clone();

    let last_sec = Rc::new(Cell::new(-1));
    let last_time = Rc::new(Cell::new(0.0f64));

    anim_area.add_tick_callback(move |widget, frame_clock| {
        let current_time = frame_clock.frame_time() as f64 / 1_000_000.0;
        let dt = (current_time - last_time.get()).clamp(0.016, 0.024);
        last_time.set(current_time);

        let mpd_state = s_clock.current_mpd_state.get();
        let is_playing = mpd_state == MpdState::Playing;
        let mut current_bars = s_clock.visualizer_current.borrow_mut();
        let mut targets = [3.5f64; 8];
        {
            let guard = main_bar_targets.lock().unwrap_or_else(|e| e.into_inner());
            for (dst, src) in targets.iter_mut().zip(guard.iter()) {
                *dst = *src;
            }
        }

        // Smooth visualizer alpha transition: 1.0 when playing, 0.50 when paused
        let target_vis_alpha = if is_playing { 1.0 } else { 0.50 };
        let mut cur_vis_alpha = s_clock.visualizer_alpha.get();
        cur_vis_alpha += (target_vis_alpha - cur_vis_alpha) * (dt * 5.0).clamp(0.0, 1.0);
        s_clock.visualizer_alpha.set(cur_vis_alpha);

        let smooth_speed = (dt * 22.0).clamp(0.0, 1.0);
        for i in 0..8 {
            let target = if is_playing {
                targets[i]
            } else {
                3.5
            };
            // Fluid frame-rate-independent sub-pixel smoothing for rock-solid stability
            current_bars[i] += (target - current_bars[i]) * smooth_speed;
            if current_bars[i] < 3.5 {
                current_bars[i] = 3.5;
            }
        }

        if mpd_state == MpdState::Playing {
            main_playing_vis.queue_draw();
        } else if mpd_state == MpdState::Paused {
            main_paused_vis.queue_draw();
        }

        let mut v_timer = s_clock.volume_timer.get();
        if v_timer > 0.0 {
            v_timer -= dt;
            s_clock.volume_timer.set(v_timer);
        }
        let mut v_alpha = s_clock.volume_alpha.get();
        v_alpha += ((if v_timer > 0.0 { 1.0 } else { 0.0 }) - v_alpha)
            * (dt * if v_timer > 0.0 { 15.0 } else { 5.0 }).clamp(0.0, 1.0);
        s_clock.volume_alpha.set(v_alpha);

        let mut v_vis = s_clock.visual_volume.get();
        v_vis += (s_clock.current_volume.get() - v_vis) * (dt * 20.0).clamp(0.0, 1.0);
        s_clock.visual_volume.set(v_vis);

        if v_alpha > 0.01 {
            main_volume_ring.queue_draw();
        }

        let target_time = s_clock.cairo_current.get();
        let mut visual_time = s_clock.cairo_visual_curr.get();
        let mut is_gliding = false;

        if s_clock.anim_playing.get() && !s_clock.cairo_dragging.get() {
            s_clock.cairo_current.set(target_time + dt);
        }

        let dist = target_time - visual_time;
        if dist.abs() > 0.1 {
            is_gliding = s_clock.cairo_manual_seek.get() || dist < -1.0;
            if s_clock.cairo_manual_seek.get() {
                let speed = (dist.abs() * 15.0).clamp(
                    s_clock.cairo_total.get() * 0.5,
                    s_clock.cairo_total.get() * 2.0,
                );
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
            if !s_clock.cairo_dragging.get() {
                s_clock.cairo_manual_seek.set(false);
            }
        }

        let current_stretch = s_clock.cairo_pill_stretch.get();
        let target_stretch = if is_gliding || s_clock.cairo_dragging.get() {
            1.0
        } else {
            0.0
        };

        s_clock.cairo_pill_stretch.set(
            current_stretch + (target_stretch - current_stretch) * (dt * 20.0).clamp(0.0, 1.0),
        );

        let target_amp = if s_clock.anim_playing.get() { 3.5 } else { 0.0 };
        let mut current_amp = s_clock.cairo_anim_amp.get();
        if current_amp != target_amp {
            current_amp = if current_amp < target_amp {
                (current_amp + dt * 3.5).min(target_amp)
            } else {
                (current_amp - dt * 3.5).max(target_amp)
            };
            s_clock.cairo_anim_amp.set(current_amp);
        }
        if current_amp > 0.01 {
            s_clock.cairo_anim_phase.set(
                s_clock.cairo_anim_phase.get() - dt * 4.0 * (current_amp / 3.5).clamp(0.2, 1.0),
            );
        }

        if s_clock.is_expanded.get() {
            widget.queue_draw();
        }

        let current_sec = s_clock.cairo_visual_curr.get().floor() as i32;
        if current_sec != last_sec.get() {
            last_sec.set(current_sec);
            anim_clock.set_label(&format!("{}:{:02}", current_sec / 60, current_sec % 60));
        }
        gtk4::glib::ControlFlow::Continue
    });

    // --- MPD UI SYNC ---
    let large_art_stack_receiver = widgets.large_art_stack.clone();
    let art_box_a_receiver = widgets.art_box_a.clone();
    let art_box_b_receiver = widgets.art_box_b.clone();
    let art_provider_a_mpd = widgets.art_provider_a.clone();
    let art_provider_b_mpd = widgets.art_provider_b.clone();
    let window_for_art = widgets.window.clone();
    let is_first_art_load = Rc::new(Cell::new(true));

    gtk4::glib::spawn_future_local(async move {
        while let Ok((success, path, target_is_b)) = art_receiver.recv().await {
            if success {
                if is_first_art_load.get() {
                    is_first_art_load.set(false);
                    let css_a = format!("#dynamic-art-box-a {{ background-image: url('file://{}'); background-size: cover; background-position: center; border-radius: 50%; }}", path);
                    let css_b = format!("#dynamic-art-box-b {{ background-image: url('file://{}'); background-size: cover; background-position: center; border-radius: 50%; }}", path);
                    art_provider_a_mpd.load_from_data(&css_a);
                    art_provider_b_mpd.load_from_data(&css_b);
                    art_box_a_receiver.queue_draw();
                    art_box_b_receiver.queue_draw();
                    large_art_stack_receiver.set_visible_child_name("art_a");
                } else {
                    let css = format!("#dynamic-art-box-{} {{ background-image: url('file://{}'); background-size: cover; background-position: center; border-radius: 50%; }}", if target_is_b {"b"} else {"a"}, path);
                    if target_is_b {
                        art_provider_b_mpd.load_from_data(css.as_str());
                        art_box_b_receiver.queue_draw();
                        large_art_stack_receiver.set_visible_child_name("art_b");
                    } else {
                        art_provider_a_mpd.load_from_data(css.as_str());
                        art_box_a_receiver.queue_draw();
                        large_art_stack_receiver.set_visible_child_name("art_a");
                    }
                }
                art_box_a_receiver.queue_draw();
                art_box_b_receiver.queue_draw();
                large_art_stack_receiver.queue_draw();
                window_for_art.queue_allocate();

                let w1 = window_for_art.clone();
                let w2 = window_for_art.clone();
                gtk4::glib::timeout_add_local_once(
                    std::time::Duration::from_millis(50),
                    move || w1.queue_allocate(),
                );
                gtk4::glib::timeout_add_local_once(
                    std::time::Duration::from_millis(200),
                    move || w2.queue_allocate(),
                );
            } else {
                large_art_stack_receiver.set_visible_child_name("fallback");
                large_art_stack_receiver.queue_draw();
            }
        }
    });

    let use_box_b_sync = Rc::new(Cell::new(false));
    let track_generation = Arc::new(std::sync::atomic::AtomicUsize::new(0));

    let _ = std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            while mpd_receiver.recv_blocking().is_ok() {
                if let Ok(mut client) = backend::connect_mpd() {
                    if let Ok(status) = client.status() {
                        let mut sync_state = MpdSyncState {
                            state: match status.state {
                                mpd::State::Stop => MpdState::Stopped,
                                mpd::State::Play => MpdState::Playing,
                                mpd::State::Pause => MpdState::Paused,
                            },
                            volume: status.volume as f64,
                            duration: status.duration.map(|d| d.as_secs_f64()).unwrap_or(0.0),
                            elapsed: status.elapsed.map(|e| e.as_secs_f64()).unwrap_or(0.0),
                            random: status.random,
                            single: status.single,
                            has_song: false,
                            file: String::new(),
                            title: String::new(),
                            artist: String::new(),
                            queue_data: Vec::new(),
                            curr_idx: 0,
                            total_queue_len: 0,
                        };

                        if let Ok(Some(song)) = client.currentsong() {
                            sync_state.has_song = true;
                            sync_state.file = song.file.clone();
                            sync_state.title = song.title.clone().unwrap_or_else(|| {
                                song.file
                                    .split('/')
                                    .next_back()
                                    .unwrap_or("Unknown")
                                    .to_string()
                            });
                            sync_state.artist = song
                                .artist
                                .clone()
                                .unwrap_or_else(|| "Unknown Artist".to_string());
                            sync_state.curr_idx = song.place.map(|p| p.pos).unwrap_or(0);
                        }

                        if let Ok(queue) = client.queue() {
                            sync_state.total_queue_len = queue.len();

                            let start = sync_state.curr_idx.saturating_sub(3) as usize;
                            let end = (sync_state.curr_idx + 27).min(queue.len() as u32) as usize;
                            for i in start..end {
                                let s = &queue[i];
                                let dur_secs = s.duration.map(|d| d.as_secs()).unwrap_or(0);
                                sync_state.queue_data.push(TrackData {
                                    title: s.title.clone().unwrap_or_else(|| {
                                        s.file
                                            .split('/')
                                            .next_back()
                                            .unwrap_or("Unknown")
                                            .to_string()
                                    }),
                                    artist: s
                                        .artist
                                        .clone()
                                        .unwrap_or_else(|| "Unknown Artist".to_string()),
                                    duration: format!("{}:{:02}", dur_secs / 60, dur_secs % 60),
                                    file_uri: s.file.clone(),
                                    is_playing: (i as u32) == sync_state.curr_idx,
                                    queue_pos: Some(i as u32),
                                    track_count: None,
                                    album: None,
                                    album_artist: None,
                                });
                            }
                        }

                        let _ = ui_sync_tx.send_blocking(sync_state);
                    }
                }
            }
        });

    let mpd_w = widgets.clone();
    let s_sync = state.clone();
    let time_total_sync = widgets.time_total.clone();
    let progress_area_sync = widgets.progress_area.clone();
    let q_panel_sync = q_panel_rc.clone();
    let is_mpd_playing_sync = is_mpd_playing.clone();
    let is_first_sync = Cell::new(true);

    gtk4::glib::spawn_future_local(async move {
        while let Ok(data) = ui_sync_rx.recv().await {
            s_sync.anim_playing.set(data.state == MpdState::Playing);
            is_mpd_playing_sync.store(
                data.state == MpdState::Playing,
                std::sync::atomic::Ordering::Relaxed,
            );

            if data.volume >= 0.0
                && s_sync.volume_timer.get() <= 0.0
                && (s_sync.current_volume.get() - data.volume).abs() > 1.0
            {
                s_sync.current_volume.set(data.volume);
            }

            if data.state == MpdState::Stopped {
                s_sync.cairo_manual_seek.set(false);
                s_sync.cairo_current.set(0.0);
            }

            s_sync.cairo_total.set(data.duration);
            let now = gtk4::glib::monotonic_time() as f64 / 1_000_000.0;

            if now - s_sync.last_seek_time.get() > 1.5
                && !s_sync.cairo_dragging.get()
                && (s_sync.cairo_current.get() - data.elapsed).abs() > 1.5
            {
                s_sync.cairo_current.set(data.elapsed);
                let diff = s_sync.cairo_visual_curr.get() - data.elapsed;
                if diff < -3.0 {
                    s_sync.cairo_visual_curr.set(data.elapsed);
                } else if diff > 1.5 {
                    s_sync.cairo_rewind_speed.set(diff / 0.30);
                }
                progress_area_sync.queue_draw();
            }
            time_total_sync.set_label(&format!(
                "{}:{:02}",
                (data.duration / 60.0) as u64,
                (data.duration % 60.0) as u64
            ));

            let prev_state = s_sync.current_mpd_state.get();
            let new_state = data.state;
            s_sync.current_mpd_state.set(new_state);

            let first = is_first_sync.get();
            if first {
                is_first_sync.set(false);
            }

            match new_state {
                MpdState::Stopped => {
                    if !first && prev_state != MpdState::Stopped && !s_sync.is_expanded.get() {
                        s_sync.is_animating.set(true);

                        // Start shrinking pill immediately (260ms)
                        mpd_w.morph_box.remove_css_class("music-playing");

                        // Elements suck into center (140ms)
                        mpd_w.playing_view.add_css_class("collapse-prep");
                        mpd_w.paused_view.add_css_class("collapse-prep");
                        mpd_w.idle_view.add_css_class("show-mini-prep");

                        let mw = mpd_w.clone();
                        let s_anim = s_sync.clone();
                        // Mid-flight switch at 70ms: don't wait for full shrink!
                        gtk4::glib::timeout_add_local_once(
                            std::time::Duration::from_millis(70),
                            move || {
                                mw.content_stack.set_visible_child_name("idle");
                                mw.playing_view.remove_css_class("collapse-prep");
                                mw.paused_view.remove_css_class("collapse-prep");

                                // Arch logo blooms concurrently as the pill finishes shrinking
                                mw.idle_view.remove_css_class("show-mini-prep");
                                mw.idle_view.remove_css_class("hide-mini");

                                let s_anim2 = s_anim.clone();
                                gtk4::glib::timeout_add_local_once(
                                    std::time::Duration::from_millis(260),
                                    move || {
                                        s_anim2.is_animating.set(false);
                                    },
                                );
                            },
                        );
                    } else {
                        mpd_w.content_stack.set_visible_child_name("idle");
                        mpd_w.morph_box.remove_css_class("music-playing");
                    }
                }
                MpdState::Playing | MpdState::Paused => {
                    mpd_w.btn_play.set_label(if new_state == MpdState::Playing {
                        ""
                    } else {
                        ""
                    });
                    if data.random {
                        mpd_w.btn_shuffle.add_css_class("active");
                        mpd_w.shuffle_stack.set_visible_child_name("on");
                    } else {
                        mpd_w.btn_shuffle.remove_css_class("active");
                        mpd_w.shuffle_stack.set_visible_child_name("off");
                    }
                    if data.single {
                        mpd_w.btn_repeat.add_css_class("active");
                        mpd_w.repeat_stack.set_visible_child_name("on");
                    } else {
                        mpd_w.btn_repeat.remove_css_class("active");
                        mpd_w.repeat_stack.set_visible_child_name("off");
                    }

                    if data.has_song {
                        if *s_sync.current_playing_file.borrow() != data.file {
                            let is_first_song = s_sync.current_playing_file.borrow().is_empty();
                            *s_sync.current_playing_file.borrow_mut() = data.file.clone();
                            if is_first_song {
                                use_box_b_sync.set(false);
                            } else {
                                use_box_b_sync.set(!use_box_b_sync.get());
                            }
                            s_sync.cairo_current.set(0.0);

                            s_sync.cairo_manual_seek.set(false);
                            s_sync
                                .cairo_rewind_speed
                                .set(s_sync.cairo_visual_curr.get() / 0.25);

                            mpd_w.mini_title.set_label(&data.title);
                            mpd_w.paused_title.set_label(&data.title);
                            mpd_w.title_label.set_label(&data.title);
                            mpd_w.artist_label.set_label(&data.artist);
                            backend::fetch_album_art(
                                data.file,
                                track_generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                                    + 1,
                                track_generation.clone(),
                                art_sender.clone(),
                                use_box_b_sync.get(),
                            );
                        }
                    } else {
                        *s_sync.current_playing_file.borrow_mut() = String::new();
                        mpd_w.mini_title.set_label("Not Playing");
                        mpd_w.paused_title.set_label("Not Playing");
                        mpd_w.title_label.set_label("No Music Playing");
                        mpd_w.artist_label.set_label("Queue Empty");
                        mpd_w.large_art_stack.set_visible_child_name("fallback");
                        mpd_w.large_art_stack.queue_draw();
                    }

                    let target_child = if new_state == MpdState::Playing {
                        "playing"
                    } else {
                        "paused"
                    };

                    if !first && prev_state == MpdState::Stopped && !s_sync.is_expanded.get() {
                        s_sync.is_animating.set(true);

                        // Start stretching pill immediately (260ms)
                        mpd_w.morph_box.add_css_class("music-playing");

                        // Arch logo sucks into center (140ms)
                        mpd_w.idle_view.add_css_class("hide-mini");
                        mpd_w.playing_view.add_css_class("show-mini-prep");
                        mpd_w.paused_view.add_css_class("show-mini-prep");

                        let mw = mpd_w.clone();
                        let s_anim = s_sync.clone();
                        // Mid-flight switch at 70ms: don't wait for full expansion!
                        gtk4::glib::timeout_add_local_once(
                            std::time::Duration::from_millis(70),
                            move || {
                                mw.content_stack.set_visible_child_name(target_child);
                                mw.playing_view.remove_css_class("show-mini-prep");
                                mw.paused_view.remove_css_class("show-mini-prep");

                                let s_anim2 = s_anim.clone();
                                gtk4::glib::timeout_add_local_once(
                                    std::time::Duration::from_millis(260),
                                    move || {
                                        s_anim2.is_animating.set(false);
                                    },
                                );
                            },
                        );
                    } else {
                        mpd_w.content_stack.set_visible_child_name(target_child);
                        mpd_w.morph_box.add_css_class("music-playing");
                    }
                }
            }

            let search_empty = q_panel_sync.search_bar.text().trim().is_empty();
            let scope = q_panel_sync.current_scope.borrow().as_str().to_string();

            if search_empty && scope == "any" {
                *q_panel_sync.current_playback_index.borrow_mut() = data.curr_idx;
                q_panel_sync.update(data.queue_data, false, data.total_queue_len);
            }

            if !s_sync.is_animating.get() {
                if s_sync.is_expanded.get() {
                    mpd_w.idle_view.add_css_class("hide-mini");
                    mpd_w.playing_view.add_css_class("hide-mini");
                    mpd_w.paused_view.add_css_class("hide-mini");
                } else {
                    mpd_w.idle_view.remove_css_class("hide-mini");
                    mpd_w.idle_view.remove_css_class("show-mini-prep");
                    mpd_w.playing_view.remove_css_class("hide-mini");
                    mpd_w.playing_view.remove_css_class("show-mini-prep");
                    mpd_w.paused_view.remove_css_class("hide-mini");
                    mpd_w.paused_view.remove_css_class("show-mini-prep");
                }
            }
        }
    });

    let q_panel_search = q_panel_rc.clone();
    gtk4::glib::spawn_future_local(async move {
        while let Ok(search_results) = search_res_rx.recv().await {
            q_panel_search.update(search_results, true, 0);
        }
    });

    // --- GESTURES ---
    let open_gesture = GestureClick::new();
    open_gesture.set_button(1);
    open_gesture.set_propagation_phase(gtk4::PropagationPhase::Capture);

    let g_w = widgets.clone();
    let s_open = state.clone();
    open_gesture.connect_pressed(move |gesture, _, _, _| {
        if s_open.is_expanded.get() || s_open.is_animating.get() {
            return;
        }
        gesture.set_state(gtk4::EventSequenceState::Claimed);
        s_open.is_expanded.set(true);
        s_open.is_animating.set(true);
        g_w.window
            .set_keyboard_mode(gtk4_layer_shell::KeyboardMode::Exclusive);
        g_w.window.present();
        g_w.morph_box.remove_css_class("music-playing");
        g_w.view_stack.set_visible_child_name(
            if s_open.current_mpd_state.get() == MpdState::Stopped {
                "queue_page"
            } else {
                "player_page"
            },
        );
        g_w.idle_view.add_css_class("hide-mini");
        g_w.playing_view.add_css_class("hide-mini");
        g_w.paused_view.add_css_class("hide-mini");

        let win_c = g_w.window.clone();
        let box_c = g_w.morph_box.clone();
        let main_c = g_w.main_container.clone();
        let s_open_c = s_open.clone();
        gtk4::glib::timeout_add_local_once(std::time::Duration::from_millis(16), move || {
            win_c.set_visible(false);
            win_c.set_anchor(Edge::Bottom, true);
            win_c.set_anchor(Edge::Left, true);
            win_c.set_anchor(Edge::Right, true);
            gtk4::glib::idle_add_local_once(move || {
                win_c.queue_allocate();
                win_c.set_visible(true);
                box_c.add_css_class("expanded");
                win_c.present();
                gtk4::glib::timeout_add_local_once(
                    std::time::Duration::from_millis(50),
                    move || main_c.remove_css_class("ui-hide"),
                );
                gtk4::glib::timeout_add_local_once(
                    std::time::Duration::from_millis(300),
                    move || s_open_c.is_animating.set(false),
                );
            });
        });
    });
    widgets.morph_box.add_controller(open_gesture);

    let close_gesture = GestureClick::new();
    close_gesture.set_button(1);
    let g_w_close = widgets.clone();
    let ignore_box = widgets.morph_box.clone();
    let s_close = state.clone();
    close_gesture.connect_released(move |gesture, _, x, y| {
        if !s_close.is_expanded.get() || s_close.is_animating.get() {
            return;
        }
        if let Some(widget) = gesture.widget() {
            if let Some(picked) = widget.pick(x, y, gtk4::PickFlags::DEFAULT) {
                if picked == ignore_box || picked.is_ancestor(&ignore_box) {
                    return;
                }
            }
        }
        gesture.set_state(gtk4::EventSequenceState::Claimed);
        s_close.is_expanded.set(false);
        s_close.is_animating.set(true);
        g_w_close
            .window
            .set_keyboard_mode(gtk4_layer_shell::KeyboardMode::None);

        g_w_close.idle_view.remove_css_class("hide-mini");
        g_w_close.idle_view.add_css_class("show-mini-prep");
        g_w_close.playing_view.remove_css_class("hide-mini");
        g_w_close.playing_view.add_css_class("show-mini-prep");
        g_w_close.paused_view.remove_css_class("hide-mini");
        g_w_close.paused_view.add_css_class("show-mini-prep");
        g_w_close.morph_box.remove_css_class("expanded");
        g_w_close.main_container.add_css_class("ui-hide");
        if s_close.current_mpd_state.get() != MpdState::Stopped {
            g_w_close.morph_box.add_css_class("music-playing");
        }

        let win_c = g_w_close.window.clone();
        let i_c = g_w_close.idle_view.clone();
        let pl_c = g_w_close.playing_view.clone();
        let pa_c = g_w_close.paused_view.clone();
        let s_close_c = s_close.clone();
        let reveal_delay = 70;

        gtk4::glib::timeout_add_local_once(std::time::Duration::from_millis(reveal_delay), move || {
            i_c.remove_css_class("show-mini-prep");
            pl_c.remove_css_class("show-mini-prep");
            pa_c.remove_css_class("show-mini-prep");
        });

        gtk4::glib::timeout_add_local_once(std::time::Duration::from_millis(260), move || {
            win_c.set_anchor(Edge::Bottom, false);
            win_c.set_anchor(Edge::Left, false);
            win_c.set_anchor(Edge::Right, false);
            s_close_c.is_animating.set(false);
            if s_close_c.opened_while_hidden.get() {
                s_close_c.opened_while_hidden.set(false);
                win_c.set_visible(false);
            }
        });
    });
    widgets.bg_catcher.add_controller(close_gesture);

    // --- GLOBAL HOTKEYS ---
    let global_key_ctrl = gtk4::EventControllerKey::new();
    let w_key = widgets.clone();
    let s_key = state.clone();
    let search_bar_ref = q_panel_rc.search_bar.clone();
    let qp_clone = q_panel_rc.clone();

    global_key_ctrl.connect_key_pressed(move |_, keyval, _, state_mask| {
        if keyval == gtk4::gdk::Key::s
            && state_mask.contains(gtk4::gdk::ModifierType::CONTROL_MASK)
            && s_key.is_expanded.get()
        {
            qp_clone.show_save_ui();
            return gtk4::glib::Propagation::Stop;
        }

        if keyval == gtk4::gdk::Key::Escape {
            if s_key.is_expanded.get() && !s_key.is_animating.get() {
                s_key.is_expanded.set(false);
                s_key.is_animating.set(true);
                w_key
                    .window
                    .set_keyboard_mode(gtk4_layer_shell::KeyboardMode::None);
                w_key.idle_view.remove_css_class("hide-mini");
                w_key.idle_view.add_css_class("show-mini-prep");
                w_key.playing_view.remove_css_class("hide-mini");
                w_key.playing_view.add_css_class("show-mini-prep");
                w_key.paused_view.remove_css_class("hide-mini");
                w_key.paused_view.add_css_class("show-mini-prep");
                w_key.morph_box.remove_css_class("expanded");
                w_key.main_container.add_css_class("ui-hide");
                if s_key.current_mpd_state.get() != MpdState::Stopped {
                    w_key.morph_box.add_css_class("music-playing");
                }

                let win_c = w_key.window.clone();
                let i_c = w_key.idle_view.clone();
                let pl_c = w_key.playing_view.clone();
                let pa_c = w_key.paused_view.clone();
                let s_close_c = s_key.clone();
                let reveal_delay = 70;

                gtk4::glib::timeout_add_local_once(std::time::Duration::from_millis(reveal_delay), move || {
                    i_c.remove_css_class("show-mini-prep");
                    pl_c.remove_css_class("show-mini-prep");
                    pa_c.remove_css_class("show-mini-prep");
                });

                gtk4::glib::timeout_add_local_once(std::time::Duration::from_millis(260), move || {
                    win_c.set_anchor(Edge::Bottom, false);
                    win_c.set_anchor(Edge::Left, false);
                    win_c.set_anchor(Edge::Right, false);
                    s_close_c.is_animating.set(false);
                    if s_close_c.opened_while_hidden.get() {
                        s_close_c.opened_while_hidden.set(false);
                        win_c.set_visible(false);
                    }
                });
                return gtk4::glib::Propagation::Stop;
            }
        } else if keyval == gtk4::gdk::Key::slash
            && s_key.is_expanded.get()
            && !search_bar_ref.has_focus()
        {
            w_key.view_stack.set_visible_child_name("queue_page");
            search_bar_ref.grab_focus();
            search_bar_ref.set_text("/");
            search_bar_ref.set_position(-1);
            return gtk4::glib::Propagation::Stop;
        }
        gtk4::glib::Propagation::Proceed
    });
    widgets.window.add_controller(global_key_ctrl);

    // --- IPC SIGNAL HANDLING (For Sway/Waybar Toggle) ---
    #[derive(Clone, Copy, Debug)]
    enum IpcSignal {
        ToggleExpand,
        ToggleVisibility,
    }

    let w_sig = widgets.clone();
    let s_sig = state.clone();
    let (sig_tx, sig_rx) = async_channel::bounded::<IpcSignal>(4);

    let _ = std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            if let Ok(mut signals) = signal_hook::iterator::Signals::new([
                signal_hook::consts::SIGUSR1,
                signal_hook::consts::SIGUSR2,
            ]) {
                for signal in signals.forever() {
                    let cmd = match signal {
                        signal_hook::consts::SIGUSR1 => IpcSignal::ToggleExpand,
                        signal_hook::consts::SIGUSR2 => IpcSignal::ToggleVisibility,
                        _ => continue,
                    };
                    let _ = sig_tx.send_blocking(cmd);
                }
            }
        });

    gtk4::glib::spawn_future_local(async move {
        while let Ok(sig) = sig_rx.recv().await {
            match sig {
                IpcSignal::ToggleVisibility => {
                    s_sig.opened_while_hidden.set(false);
                    let is_vis = w_sig.window.is_visible();
                    if is_vis {
                        if s_sig.is_expanded.get() {
                            s_sig.is_expanded.set(false);
                            w_sig
                                .window
                                .set_keyboard_mode(gtk4_layer_shell::KeyboardMode::None);
                            w_sig.morph_box.remove_css_class("expanded");
                            w_sig.main_container.add_css_class("ui-hide");
                            w_sig.window.set_anchor(Edge::Bottom, false);
                            w_sig.window.set_anchor(Edge::Left, false);
                            w_sig.window.set_anchor(Edge::Right, false);
                            if s_sig.current_mpd_state.get() != MpdState::Stopped {
                                w_sig.morph_box.add_css_class("music-playing");
                            }
                            w_sig.idle_view.remove_css_class("hide-mini");
                            w_sig.playing_view.remove_css_class("hide-mini");
                            w_sig.paused_view.remove_css_class("hide-mini");
                        }
                        w_sig.window.set_visible(false);
                    } else {
                        w_sig.window.set_visible(true);
                        w_sig.window.present();
                    }
                }
                IpcSignal::ToggleExpand => {
                    if !w_sig.window.is_visible() {
                        s_sig.opened_while_hidden.set(true);
                        w_sig.window.set_visible(true);
                        w_sig.window.present();
                    }

                    if s_sig.is_animating.get() {
                        continue;
                    }

                    if s_sig.is_expanded.get() {
                        s_sig.is_expanded.set(false);
                        s_sig.is_animating.set(true);
                        w_sig
                            .window
                            .set_keyboard_mode(gtk4_layer_shell::KeyboardMode::None);
                        w_sig.idle_view.remove_css_class("hide-mini");
                        w_sig.idle_view.add_css_class("show-mini-prep");
                        w_sig.playing_view.remove_css_class("hide-mini");
                        w_sig.playing_view.add_css_class("show-mini-prep");
                        w_sig.paused_view.remove_css_class("hide-mini");
                        w_sig.paused_view.add_css_class("show-mini-prep");
                        w_sig.morph_box.remove_css_class("expanded");
                        w_sig.main_container.add_css_class("ui-hide");
                        if s_sig.current_mpd_state.get() != MpdState::Stopped {
                            w_sig.morph_box.add_css_class("music-playing");
                        }

                        let win_c = w_sig.window.clone();
                        let i_c = w_sig.idle_view.clone();
                        let pl_c = w_sig.playing_view.clone();
                        let pa_c = w_sig.paused_view.clone();
                        let s_close_c = s_sig.clone();
                        let reveal_delay = 70;

                        gtk4::glib::timeout_add_local_once(std::time::Duration::from_millis(reveal_delay), move || {
                            i_c.remove_css_class("show-mini-prep");
                            pl_c.remove_css_class("show-mini-prep");
                            pa_c.remove_css_class("show-mini-prep");
                        });

                        gtk4::glib::timeout_add_local_once(std::time::Duration::from_millis(260), move || {
                            win_c.set_anchor(Edge::Bottom, false);
                            win_c.set_anchor(Edge::Left, false);
                            win_c.set_anchor(Edge::Right, false);
                            s_close_c.is_animating.set(false);
                            if s_close_c.opened_while_hidden.get() {
                                s_close_c.opened_while_hidden.set(false);
                                win_c.set_visible(false);
                            }
                        });
                    } else {
                        s_sig.is_expanded.set(true);
                        s_sig.is_animating.set(true);
                        w_sig
                            .window
                            .set_keyboard_mode(gtk4_layer_shell::KeyboardMode::Exclusive);
                        w_sig.window.present();
                        w_sig.morph_box.remove_css_class("music-playing");
                        w_sig.view_stack.set_visible_child_name(
                            if s_sig.current_mpd_state.get() == MpdState::Stopped {
                                "queue_page"
                            } else {
                                "player_page"
                            },
                        );
                        w_sig.idle_view.add_css_class("hide-mini");
                        w_sig.playing_view.add_css_class("hide-mini");
                        w_sig.paused_view.add_css_class("hide-mini");

                        let win_c = w_sig.window.clone();
                        let box_c = w_sig.morph_box.clone();
                        let main_c = w_sig.main_container.clone();
                        let s_open_c = s_sig.clone();
                        gtk4::glib::timeout_add_local_once(
                            std::time::Duration::from_millis(16),
                            move || {
                                win_c.set_visible(false);
                                win_c.set_anchor(Edge::Bottom, true);
                                win_c.set_anchor(Edge::Left, true);
                                win_c.set_anchor(Edge::Right, true);
                                gtk4::glib::idle_add_local_once(move || {
                                    win_c.queue_allocate();
                                    win_c.set_visible(true);
                                    box_c.add_css_class("expanded");
                                    win_c.present();
                                    gtk4::glib::timeout_add_local_once(
                                        std::time::Duration::from_millis(50),
                                        move || main_c.remove_css_class("ui-hide"),
                                    );
                                    gtk4::glib::timeout_add_local_once(
                                        std::time::Duration::from_millis(300),
                                        move || s_open_c.is_animating.set(false),
                                    );
                                });
                            },
                        );
                    }
                }
            }
        }
    });

    let g_w_rmpc = widgets.clone();
    let s_rmpc = state.clone();
    q_panel_rc.btn_rmpc.connect_clicked(move |_| {
        let _ = std::process::Command::new("sh").arg("-c").arg("for i in $(seq 1 10); do if ! swaymsg -t get_workspaces | grep -q \"\\\"num\\\": $i\"; then swaymsg workspace $i; break; fi; done; exec footclient --app-id=rmpc -e rmpc").spawn();
        if !s_rmpc.is_expanded.get() || s_rmpc.is_animating.get() { return; }
        s_rmpc.is_expanded.set(false); s_rmpc.is_animating.set(true);
        g_w_rmpc.idle_view.remove_css_class("hide-mini"); g_w_rmpc.idle_view.add_css_class("show-mini-prep");
        g_w_rmpc.playing_view.remove_css_class("hide-mini"); g_w_rmpc.playing_view.add_css_class("show-mini-prep");
        g_w_rmpc.paused_view.remove_css_class("hide-mini"); g_w_rmpc.paused_view.add_css_class("show-mini-prep");
        g_w_rmpc.morph_box.remove_css_class("expanded"); g_w_rmpc.main_container.add_css_class("ui-hide");
        if s_rmpc.current_mpd_state.get() != MpdState::Stopped { g_w_rmpc.morph_box.add_css_class("music-playing"); }

        let win_c = g_w_rmpc.window.clone(); let i_c = g_w_rmpc.idle_view.clone(); let pl_c = g_w_rmpc.playing_view.clone(); let pa_c = g_w_rmpc.paused_view.clone(); let s_rmpc_c = s_rmpc.clone();
        let reveal_delay = 70;
        gtk4::glib::timeout_add_local_once(std::time::Duration::from_millis(reveal_delay), move || {
            i_c.remove_css_class("show-mini-prep"); pl_c.remove_css_class("show-mini-prep"); pa_c.remove_css_class("show-mini-prep");
        });
        gtk4::glib::timeout_add_local_once(std::time::Duration::from_millis(260), move || {
            win_c.set_anchor(Edge::Bottom, false);
            win_c.set_anchor(Edge::Left, false);
            win_c.set_anchor(Edge::Right, false);
            s_rmpc_c.is_animating.set(false);
            if s_rmpc_c.opened_while_hidden.get() {
                s_rmpc_c.opened_while_hidden.set(false);
                win_c.set_visible(false);
            }
        });
    });

    let _ = std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            let mut last_vol = -1.0f64;
            while let Ok(mut vol) = vol_rx.recv_blocking() {
                std::thread::sleep(std::time::Duration::from_millis(50));
                while let Ok(v) = vol_rx.try_recv() {
                    vol = v;
                }
                if (vol - last_vol).abs() >= 1.0 {
                    if let Ok(mut client) = backend::connect_mpd() {
                        let _ = client.volume(vol.round() as i8);
                    }
                    last_vol = vol;
                }
            }
        });

    let mpd_sender_for_search = mpd_sender.clone();
    let _ = std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            while let Ok((mut scope, mut query)) = search_rx.recv_blocking() {
                std::thread::sleep(std::time::Duration::from_millis(150));
                while let Ok((s, q)) = search_rx.try_recv() {
                    scope = s;
                    query = q;
                }

                let search_empty = query.trim().is_empty();

                if search_empty && scope == "any" {
                    let _ = mpd_sender_for_search.send_blocking(());
                    continue;
                }

                if search_empty && scope == "artist" {
                    let _ = search_res_tx.send_blocking(Vec::new());
                    continue;
                }

                let mut results = Vec::new();
                let active_scope = if scope == "any" {
                    "any"
                } else {
                    scope.as_str()
                };

                let addr = backend::get_mpd_address();
                let (stream_result, stream_clone_result): (
                    Option<Box<dyn std::io::Read>>,
                    Option<Box<dyn std::io::Write>>,
                ) = if addr.starts_with('/') {
                    use std::os::unix::net::UnixStream;
                    if let Ok(s) = UnixStream::connect(&addr) {
                        if let Ok(c) = s.try_clone() {
                            (Some(Box::new(s)), Some(Box::new(c)))
                        } else {
                            (None, None)
                        }
                    } else {
                        (None, None)
                    }
                } else {
                    if let Ok(s) = std::net::TcpStream::connect(&addr) {
                        if let Ok(c) = s.try_clone() {
                            (Some(Box::new(s)), Some(Box::new(c)))
                        } else {
                            (None, None)
                        }
                    } else {
                        (None, None)
                    }
                };
                if let (Some(stream_read), Some(mut stream_write)) =
                    (stream_result, stream_clone_result)
                {
                    use std::io::{BufRead, BufReader, Write};

                    let mut reader = BufReader::new(stream_read);
                    let mut buf = String::new();
                    let _ = reader.read_line(&mut buf);

                    if active_scope == "playlist" {
                        results.push(TrackData {
                            title: "󱍙 Master Library (All Songs)".to_string(),
                            artist: "Entire Music Collection".to_string(),
                            duration: "".to_string(),
                            file_uri: "master".to_string(),
                            is_playing: false,
                            queue_pos: None,
                            track_count: None,
                            album: None,
                            album_artist: None,
                        });

                        if stream_write.write_all(b"lsplaylists\n").is_ok() {
                            loop {
                                buf.clear();
                                if reader.read_line(&mut buf).is_err() || buf.is_empty() {
                                    break;
                                }
                                let line = buf.trim();
                                if line == "OK" || line.starts_with("ACK") {
                                    break;
                                }

                                if line.starts_with("playlist: ") {
                                    let pl_name = line[10..].to_string();
                                    if search_empty
                                        || pl_name
                                            .to_lowercase()
                                            .contains(&query.trim().to_lowercase())
                                    {
                                        results.push(TrackData {
                                            title: pl_name,
                                            artist: "Saved Playlist".to_string(),
                                            duration: "".to_string(),
                                            file_uri: "playlist".to_string(),
                                            is_playing: false,
                                            queue_pos: None,
                                            track_count: None,
                                            album: None,
                                            album_artist: None,
                                        });
                                    }
                                }
                            }
                        }
                    } else {
                        let cmd = if search_empty {
                            if active_scope == "album" {
                                "search album \"\"\n".to_string()
                            } else if active_scope == "title" {
                                "search title \"\"\n".to_string()
                            } else {
                                format!(
                                    "search {} \"{}\"\n",
                                    active_scope,
                                    query.replace("\"", "\\\"")
                                )
                            }
                        } else {
                            format!(
                                "search {} \"{}\"\n",
                                active_scope,
                                query.replace("\"", "\\\"")
                            )
                        };

                        if stream_write.write_all(cmd.as_bytes()).is_ok() {
                            let mut current_track: Option<TrackData> = None;
                            let mut current_album = String::new();
                            let mut album_map: std::collections::HashMap<String, TrackData> =
                                std::collections::HashMap::new();

                            loop {
                                buf.clear();
                                if reader.read_line(&mut buf).is_err() || buf.is_empty() {
                                    break;
                                }
                                let line = buf.trim();

                                if line == "OK" || line.starts_with("ACK") {
                                    if let Some(mut track) = current_track.take() {
                                        if track.title == "Unknown" {
                                            track.title = track
                                                .file_uri
                                                .split('/')
                                                .next_back()
                                                .unwrap_or("Unknown")
                                                .to_string();
                                        }
                                        if active_scope == "album" {
                                            if !current_album.is_empty() {
                                                let entry = album_map
                                                    .entry(current_album.clone())
                                                    .or_insert(TrackData {
                                                        title: current_album.clone(),
                                                        artist: track.artist.clone(),
                                                        duration: "".to_string(),
                                                        file_uri: "".to_string(),
                                                        is_playing: false,
                                                        queue_pos: None,
                                                        track_count: Some(0),
                                                        album: Some(current_album.clone()),
                                                        album_artist: None,
                                                    });
                                                entry.track_count =
                                                    Some(entry.track_count.unwrap() + 1);
                                            }
                                        } else {
                                            results.push(track);
                                        }
                                    }
                                    break;
                                }

                                if line.starts_with("file: ") {
                                    if let Some(mut track) = current_track.take() {
                                        if track.title == "Unknown" {
                                            track.title = track
                                                .file_uri
                                                .split('/')
                                                .next_back()
                                                .unwrap_or("Unknown")
                                                .to_string();
                                        }
                                        if active_scope == "album" {
                                            if !current_album.is_empty() {
                                                let entry = album_map
                                                    .entry(current_album.clone())
                                                    .or_insert(TrackData {
                                                        title: current_album.clone(),
                                                        artist: track.artist.clone(),
                                                        duration: "".to_string(),
                                                        file_uri: "".to_string(),
                                                        is_playing: false,
                                                        queue_pos: None,
                                                        track_count: Some(0),
                                                        album: Some(current_album.clone()),
                                                        album_artist: None,
                                                    });
                                                entry.track_count =
                                                    Some(entry.track_count.unwrap() + 1);
                                            }
                                        } else {
                                            results.push(track);
                                            if !search_empty && results.len() >= 40 {
                                                break;
                                            }
                                        }
                                    }
                                    current_album = String::new();
                                    current_track = Some(TrackData {
                                        title: "Unknown".to_string(),
                                        artist: "Unknown Artist".to_string(),
                                        duration: "0:00".to_string(),
                                        file_uri: line[6..].to_string(),
                                        is_playing: false,
                                        queue_pos: None,
                                        track_count: None,
                                        album: None,
                                        album_artist: None,
                                    });
                                } else if line.starts_with("Title: ") {
                                    if let Some(track) = current_track.as_mut() {
                                        track.title = line[7..].to_string();
                                    }
                                } else if line.starts_with("Artist: ") {
                                    if let Some(track) = current_track.as_mut() {
                                        track.artist = line[8..].to_string();
                                    }
                                } else if line.starts_with("Album: ") {
                                    current_album = line[7..].to_string();
                                    if let Some(track) = current_track.as_mut() {
                                        track.album = Some(current_album.clone());
                                    }
                                } else if line.starts_with("Time: ") {
                                    if let Some(track) = current_track.as_mut() {
                                        if let Ok(secs) = line[6..].parse::<u32>() {
                                            track.duration =
                                                format!("{}:{:02}", secs / 60, secs % 60);
                                        }
                                    }
                                }
                            }

                            if active_scope == "album" {
                                let mut albums: Vec<TrackData> = album_map.into_values().collect();
                                albums.sort_by(|a, b| a.title.cmp(&b.title));
                                if search_empty {
                                    albums.truncate(30);
                                }
                                results.extend(albums);
                            }

                            if active_scope == "title" && search_empty {
                                results.reverse();
                                results.truncate(30);
                            }
                        }
                    }
                }
                let _ = search_res_tx.send_blocking(results);
            }
        });

    let _ = mpd_sender.send_blocking(());
    backend::start_idle_watcher(mpd_sender);

    let is_mpd_playing_thread = is_mpd_playing.clone();
    crate::visualizer::spawn_audio_thread(
        crate::config::VisualizerConfig::default(),
        is_mpd_playing_thread.clone(),
        is_mpd_playing_thread,
        bar_targets.clone(),
    );
}
