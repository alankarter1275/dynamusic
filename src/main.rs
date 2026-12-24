#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod action_center;
mod config;
mod drop_tray;
mod ipc;
mod mpd_client;
mod player_view;
mod queue;
mod search;
mod state;
mod system;
mod toast;
mod ui;
mod visualizer;

use gtk4::gdk::{Key, ModifierType};
use gtk4::glib::{self, Propagation};
use gtk4::prelude::*;
use gtk4::{Application, ApplicationWindow, Button, EventControllerKey, GestureClick};
use ipc::{IpcCommand, IpcResponse, RecordMode, ToggleAction};
use mpd_client::{BackendCommand, BackendEvent, MpdSnapshot, MpdState, RepeatMode};
use queue::{QueuePanel, TrackData};
use search::SearchScope;
use state::{AppState, Room, WindowController, WindowMode};
use std::cell::{Cell, RefCell};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use ui::AppWidgets;

const ICON_PLAY: &str = "";
const ICON_PAUSE: &str = "";
const RESTING_DOT_PX: f64 = 3.5;

fn run_cli_and_exit_if_args() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(parsed) = ipc::parse_cli_args(&args) else {
        return;
    };

    match parsed {
        Ok(cmd) => {
            let is_status = matches!(cmd, IpcCommand::StatusJson);
            match ipc::send_command(&ipc::socket_path(), &cmd) {
                Ok(resp) => {
                    if is_status {
                        if resp.ok {
                            if let Some(data) = resp.data {
                                match serde_json::to_string(&data) {
                                    Ok(json) => println!("{json}"),
                                    Err(err) => {
                                        eprintln!("dynamusic: failed to format status JSON: {err}");
                                        std::process::exit(1);
                                    }
                                }
                            } else {
                                println!("{{}}");
                            }
                        } else if let Some(msg) = resp.message {
                            eprintln!("{msg}");
                        }
                    } else if resp.ok {
                        if let Some(msg) = resp.message {
                            println!("{msg}");
                        }
                    } else if let Some(msg) = resp.message {
                        eprintln!("{msg}");
                    }
                    std::process::exit(if resp.ok { 0 } else { 1 });
                }
                Err(err) => {
                    eprintln!("{err}");
                    std::process::exit(1);
                }
            }
        }
        Err(msg) => {
            eprintln!("{msg}");
            std::process::exit(2);
        }
    }
}

fn expand_music_dir(raw: Option<&str>) -> Option<PathBuf> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        let home = std::env::var_os("HOME").filter(|v| !v.is_empty())?;
        return Some(PathBuf::from(home).join(rest));
    }
    if trimmed == "~" {
        let home = std::env::var_os("HOME").filter(|v| !v.is_empty())?;
        return Some(PathBuf::from(home));
    }
    Some(PathBuf::from(trimmed))
}

fn mode_name(mode: WindowMode) -> &'static str {
    match mode {
        WindowMode::Collapsed => "collapsed",
        WindowMode::Overlay => "overlay",
        WindowMode::Floating => "floating",
    }
}

fn mpd_state_name(state: MpdState) -> &'static str {
    match state {
        MpdState::Stopped => "stopped",
        MpdState::Playing => "playing",
        MpdState::Paused => "paused",
    }
}

fn repeat_mode_name(mode: RepeatMode) -> &'static str {
    match mode {
        RepeatMode::Off => "off",
        RepeatMode::All => "all",
        RepeatMode::One => "one",
    }
}

fn is_entry_focused(window: &ApplicationWindow) -> bool {
    GtkWindowExt::focus(window).is_some_and(|w| {
        w.is::<gtk4::Entry>()
            || w.is::<gtk4::Editable>()
            || w.ancestor(gtk4::Entry::static_type()).is_some()
    })
}

fn send_backend_cmd(tx: &async_channel::Sender<BackendCommand>, cmd: BackendCommand) -> bool {
    match tx.try_send(cmd) {
        Ok(()) => true,
        Err(async_channel::TrySendError::Full(_)) => {
            eprintln!("dynamusic: backend command channel full, dropping command");
            false
        }
        Err(async_channel::TrySendError::Closed(_)) => {
            eprintln!("dynamusic: backend command channel closed");
            false
        }
    }
}

fn toggle_play_optimistic(
    state: &AppState,
    btn_play: &Button,
    is_mpd_playing: &AtomicBool,
    cmd_tx: &async_channel::Sender<BackendCommand>,
    player: &player_view::PlayerHandles,
) {
    if state.current_mpd_state.get() == MpdState::Playing {
        state.current_mpd_state.set(MpdState::Paused);
        state.anim_playing.set(false);
        is_mpd_playing.store(false, Ordering::Relaxed);
        btn_play.set_label(ICON_PLAY);
    } else {
        state.current_mpd_state.set(MpdState::Playing);
        state.anim_playing.set(true);
        is_mpd_playing.store(true, Ordering::Relaxed);
        btn_play.set_label(ICON_PAUSE);
    }
    let _ = send_backend_cmd(cmd_tx, BackendCommand::TogglePlay);
    player.wake_tick();
}

fn is_unfiltered_queue(q_panel: &QueuePanel) -> bool {
    q_panel.search_bar.text().trim().is_empty()
        && *q_panel.current_scope.borrow() == SearchScope::Any.as_tag()
}

fn restore_queue_from_snapshot(q_panel: &QueuePanel, latest_snap: &RefCell<Option<MpdSnapshot>>) {
    if let Some(snap) = latest_snap.borrow().as_ref() {
        *q_panel.current_playback_index.borrow_mut() = snap.curr_idx;
        q_panel.update(snap.queue_window.clone(), false, snap.total_queue_len);
    } else {
        q_panel.update(Vec::new(), false, 0);
    }
}

fn scroll_queue_to_current(
    q_panel: &Rc<QueuePanel>,
    latest_snap: &Rc<RefCell<Option<MpdSnapshot>>>,
) {
    let (first_visible_idx, current_idx) = match latest_snap.borrow().as_ref() {
        Some(snap) => {
            let first = snap
                .queue_window
                .first()
                .and_then(|t| t.queue_pos)
                .unwrap_or_else(|| snap.curr_idx.saturating_sub(3));
            (first, snap.curr_idx)
        }
        None => (0, *q_panel.current_playback_index.borrow()),
    };
    let qp = q_panel.clone();
    glib::timeout_add_local_once(Duration::from_millis(50), move || {
        qp.scroll_to_current(first_visible_idx, current_idx);
    });
}

fn prepare_music_page(
    widgets: &AppWidgets,
    state: &AppState,
    win_ctrl: &WindowController,
    q_panel: &Rc<QueuePanel>,
    latest_snap: &Rc<RefCell<Option<MpdSnapshot>>>,
) {
    let opening_music = !win_ctrl.is_visible()
        || !win_ctrl.is_expanded()
        || win_ctrl.active_room() != Room::Music;
    if !opening_music {
        return;
    }

    if state.current_mpd_state.get() == MpdState::Stopped {
        widgets.view_stack.set_visible_child_name("queue_page");
        scroll_queue_to_current(q_panel, latest_snap);
    } else {
        widgets.view_stack.set_visible_child_name("player_page");
    }
}

fn sync_shuffle_ui(widgets: &AppWidgets, random: bool) {
    if random {
        widgets.btn_shuffle.add_css_class("active");
        widgets.shuffle_stack.set_visible_child_name("on");
    } else {
        widgets.btn_shuffle.remove_css_class("active");
        widgets.shuffle_stack.set_visible_child_name("off");
    }
}

fn sync_room_tabs_and_badge(
    widgets: &AppWidgets,
    win_ctrl: &WindowController,
    mpd_state: MpdState,
    drop_count: usize,
    recording: bool,
    recording_paused: bool,
    recording_secs: u64,
) {
    let active = win_ctrl.active_room();
    let show_drop_tab = drop_count > 0 || active == Room::DropTray;
    widgets.drop_tab_btn.set_visible(show_drop_tab);
    widgets.drop_tab_btn.set_label(&if drop_count > 0 {
        format!("Drop ({drop_count})")
    } else {
        "Drop Tray".to_string()
    });

    for (btn, room) in [
        (&widgets.music_tab_btn, Room::Music),
        (&widgets.actions_tab_btn, Room::ActionCenter),
        (&widgets.drop_tab_btn, Room::DropTray),
    ] {
        if active == room {
            btn.add_css_class("active");
        } else {
            btn.remove_css_class("active");
        }
    }

    let expanded = win_ctrl.is_expanded();
    let show_rec = recording && !expanded;
    let show_drop = drop_count > 0 && !expanded;

    // Collapsed pill priority: Recording > Drop (when idle) > Music > Arch logo.
    // Hide the Arch logo whenever recording or files are staged.
    let hide_content_stack = !expanded && (show_rec || (show_drop && mpd_state == MpdState::Stopped));
    widgets.content_stack.set_visible(!hide_content_stack);

    if show_rec {
        let icon = if recording_paused { "󰏤" } else { "󰑊" };
        widgets.rec_timer_label.set_label(&format!(
            "{icon} {}",
            system::format_elapsed_mm_ss(recording_secs)
        ));
        if recording_paused {
            widgets.rec_timer_label.add_css_class("paused");
            widgets.rec_pill_pause_btn.set_label("󰐊");
        } else {
            widgets.rec_timer_label.remove_css_class("paused");
            widgets.rec_pill_pause_btn.set_label("󰏤");
        }
    }
    widgets.rec_pill_box.set_visible(show_rec);

    if show_drop {
        widgets.drop_badge_btn.set_label(&if mpd_state == MpdState::Stopped && !show_rec {
            if drop_count == 1 {
                "󰆏 1 file".to_string()
            } else {
                format!("󰆏 {drop_count} files")
            }
        } else {
            format!("󰆏 {drop_count}")
        });
    }
    widgets.drop_badge_btn.set_visible(show_drop);

    if show_rec || show_drop {
        widgets.morph_box.add_css_class("has-drop");
    } else {
        widgets.morph_box.remove_css_class("has-drop");
    }
}

fn apply_toggle_action(current: bool, action: ToggleAction) -> bool {
    match action {
        ToggleAction::Toggle => !current,
        ToggleAction::On => true,
        ToggleAction::Off => false,
    }
}

#[derive(Clone)]
struct RuntimeCtx {
    widgets: AppWidgets,
    state: Rc<AppState>,
    win_ctrl: Rc<WindowController>,
    q_panel: Rc<QueuePanel>,
    drop_tray: Rc<drop_tray::DropTrayPanel>,
    action_center: Rc<action_center::ActionCenterPanel>,
    coffee: Rc<RefCell<system::CoffeeInhibitor>>,
    dnd_enabled: Rc<Cell<bool>>,
    rec_active: Rc<Cell<bool>>,
    rec_paused: Rc<Cell<bool>>,
    rec_secs: Rc<Cell<u64>>,
    rec_timer_running: Rc<Cell<bool>>,
    player: player_view::PlayerHandles,
    latest_snap: Rc<RefCell<Option<MpdSnapshot>>>,
    cmd_tx: async_channel::Sender<BackendCommand>,
    is_mpd_playing: Arc<AtomicBool>,
    track_generation: Arc<AtomicUsize>,
    pill_anim_gen: Rc<Cell<u64>>,
    ep: mpd_client::MpdEndpoint,
    music_dir: Option<PathBuf>,
    event_tx: async_channel::Sender<BackendEvent>,
}

fn ensure_recording_timer(ctx: &RuntimeCtx) {
    if ctx.rec_timer_running.get() {
        return;
    }
    ctx.rec_timer_running.set(true);
    let c = ctx.clone();
    glib::timeout_add_local(Duration::from_secs(1), move || {
        let (active, paused, _wall_secs) = system::check_recording_detail();
        let next_secs = if !active {
            0
        } else if !paused {
            c.rec_secs.get().saturating_add(1)
        } else {
            c.rec_secs.get()
        };
        c.rec_active.set(active);
        c.rec_paused.set(paused);
        c.rec_secs.set(next_secs);
        c.action_center.set_recording_ui(active, paused, next_secs);
        sync_room_tabs_and_badge(
            &c.widgets,
            &c.win_ctrl,
            c.state.current_mpd_state.get(),
            c.drop_tray.count(),
            active,
            paused,
            next_secs,
        );
        if active {
            glib::ControlFlow::Continue
        } else {
            c.rec_timer_running.set(false);
            glib::ControlFlow::Break
        }
    });
}

fn set_coffee_state(ctx: &RuntimeCtx, enable: bool) -> Result<bool, String> {
    let active = ctx.coffee.borrow_mut().set_enabled(enable)?;
    ctx.action_center.set_coffee_ui(active);
    ctx.widgets.toast.show(
        if active {
            "Coffee mode enabled"
        } else {
            "Coffee mode disabled"
        },
        false,
    );
    Ok(active)
}

fn set_dnd_state(ctx: &RuntimeCtx, enable: bool) {
    ctx.dnd_enabled.set(enable);
    ctx.action_center.set_dnd_ui(enable);
    ctx.widgets.toast.show(
        if enable {
            "Do Not Disturb enabled"
        } else {
            "Do Not Disturb disabled"
        },
        false,
    );
}

fn trigger_recording(ctx: &RuntimeCtx, mode: RecordMode, audio: bool) -> Result<(), String> {
    let mut child = system::run_recording_script(mode, audio)?;
    let (tx, rx) = async_channel::bounded::<(bool, bool, u64)>(1);
    std::thread::spawn(move || {
        let _ = child.wait();
        let _ = tx.send_blocking(system::check_recording_detail());
    });
    let c = ctx.clone();
    glib::spawn_future_local(async move {
        if let Ok((active, paused, wall_secs)) = rx.recv().await {
            let secs = if !active {
                0
            } else if c.rec_active.get() {
                c.rec_secs.get()
            } else {
                wall_secs
            };
            c.rec_active.set(active);
            c.rec_paused.set(paused);
            c.rec_secs.set(secs);
            c.action_center.set_recording_ui(active, paused, secs);
            sync_room_tabs_and_badge(
                &c.widgets,
                &c.win_ctrl,
                c.state.current_mpd_state.get(),
                c.drop_tray.count(),
                active,
                paused,
                secs,
            );
            if active {
                ensure_recording_timer(&c);
            }
        }
    });
    Ok(())
}

fn toggle_pause_recording(ctx: &RuntimeCtx) -> Result<bool, String> {
    let paused = system::toggle_recording_pause()?;
    let (active, _, _wall_secs) = system::check_recording_detail();
    let secs = if active { ctx.rec_secs.get() } else { 0 };
    ctx.rec_active.set(active);
    ctx.rec_paused.set(paused);
    ctx.rec_secs.set(secs);
    ctx.action_center.set_recording_ui(active, paused, secs);
    sync_room_tabs_and_badge(
        &ctx.widgets,
        &ctx.win_ctrl,
        ctx.state.current_mpd_state.get(),
        ctx.drop_tray.count(),
        active,
        paused,
        secs,
    );
    ctx.widgets.toast.show(
        if paused {
            "Recording paused"
        } else {
            "Recording resumed"
        },
        false,
    );
    Ok(paused)
}

fn handle_ipc_command(ctx: &RuntimeCtx, cmd: IpcCommand) -> IpcResponse {
    match cmd {
        IpcCommand::Toggle { room } => {
            let name = room.as_deref().unwrap_or(Room::Music.as_name());
            let Some(target) = Room::from_name(name) else {
                return IpcResponse {
                    ok: false,
                    message: Some(format!("unknown room '{name}'")),
                    data: None,
                };
            };
            if target == Room::Music {
                prepare_music_page(
                    &ctx.widgets,
                    &ctx.state,
                    &ctx.win_ctrl,
                    &ctx.q_panel,
                    &ctx.latest_snap,
                );
            }
            ctx.win_ctrl.toggle(target);
            IpcResponse {
                ok: true,
                message: Some(format!("toggled {}", target.as_name())),
                data: None,
            }
        }
        IpcCommand::Open { room } => {
            let Some(target) = Room::from_name(&room) else {
                return IpcResponse {
                    ok: false,
                    message: Some(format!("unknown room '{room}'")),
                    data: None,
                };
            };
            if target == Room::Music {
                prepare_music_page(
                    &ctx.widgets,
                    &ctx.state,
                    &ctx.win_ctrl,
                    &ctx.q_panel,
                    &ctx.latest_snap,
                );
            }
            ctx.win_ctrl.open_room(target);
            IpcResponse {
                ok: true,
                message: Some(format!("opened {}", target.as_name())),
                data: None,
            }
        }
        IpcCommand::Close => {
            ctx.win_ctrl.close();
            IpcResponse {
                ok: true,
                message: Some("closed".to_string()),
                data: None,
            }
        }
        IpcCommand::VisibilityToggle => {
            ctx.win_ctrl.toggle_visibility();
            IpcResponse {
                ok: true,
                message: Some(
                    if ctx.win_ctrl.is_visible() {
                        "visible"
                    } else {
                        "hidden"
                    }
                    .to_string(),
                ),
                data: None,
            }
        }
        IpcCommand::PlayPause => {
            let ok = send_backend_cmd(&ctx.cmd_tx, BackendCommand::TogglePlay);
            IpcResponse {
                ok,
                message: Some(if ok { "ok" } else { "failed to queue play-pause" }.to_string()),
                data: None,
            }
        }
        IpcCommand::Next => {
            let ok = send_backend_cmd(&ctx.cmd_tx, BackendCommand::Next);
            IpcResponse {
                ok,
                message: Some(if ok { "ok" } else { "failed to queue next" }.to_string()),
                data: None,
            }
        }
        IpcCommand::Prev => {
            let ok = send_backend_cmd(&ctx.cmd_tx, BackendCommand::Prev);
            IpcResponse {
                ok,
                message: Some(if ok { "ok" } else { "failed to queue prev" }.to_string()),
                data: None,
            }
        }
        IpcCommand::ReloadCss => {
            if ctx.widgets.style_path.exists() {
                ctx.widgets.css_provider.load_from_path(&ctx.widgets.style_path);
                ctx.widgets.toast.show("Reloaded CSS", false);
                IpcResponse {
                    ok: true,
                    message: Some(format!("reloaded {}", ctx.widgets.style_path.display())),
                    data: None,
                }
            } else {
                IpcResponse {
                    ok: false,
                    message: Some(format!(
                        "style file not found: {}",
                        ctx.widgets.style_path.display()
                    )),
                    data: None,
                }
            }
        }
        IpcCommand::StatusJson => {
            let snap_ref = ctx.latest_snap.borrow();
            let (title, artist, file, duration, random, repeat_mode) = match snap_ref.as_ref() {
                Some(snap) => (
                    snap.title.as_str(),
                    snap.artist.as_str(),
                    snap.file.as_str(),
                    snap.duration,
                    snap.random,
                    snap.repeat_mode,
                ),
                None => ("", "", "", 0.0, false, RepeatMode::Off),
            };
            let data = serde_json::json!({
                "mode": mode_name(ctx.win_ctrl.mode()),
                "active_room": ctx.win_ctrl.active_room().as_name(),
                "visible": ctx.win_ctrl.is_visible(),
                "mpd_state": mpd_state_name(ctx.state.current_mpd_state.get()),
                "title": title,
                "artist": artist,
                "file": file,
                "volume": ctx.state.current_volume.get(),
                "elapsed": ctx.state.cairo_current.get(),
                "duration": duration,
                "random": random,
                "repeat_mode": repeat_mode_name(repeat_mode),
                "drop_count": ctx.drop_tray.count(),
                "dnd": ctx.dnd_enabled.get(),
                "coffee": ctx.coffee.borrow_mut().is_enabled(),
                "recording": ctx.rec_active.get(),
                "recording_paused": ctx.rec_paused.get(),
                "recording_secs": ctx.rec_secs.get(),
            });
            IpcResponse {
                ok: true,
                message: None,
                data: Some(data),
            }
        }
        IpcCommand::Drop { paths } => {
            let report = ctx.drop_tray.stage_paths(&paths);
            let total = ctx.drop_tray.count();
            let has_valid = report.added > 0 || report.skipped_duplicates > 0;

            if !report.missing.is_empty() {
                let msg = if report.missing.len() == 1 {
                    format!("Missing file skipped: {}", report.missing[0])
                } else {
                    format!("Skipped {} missing files", report.missing.len())
                };
                ctx.widgets.toast.show(&msg, true);
            } else if report.added == 0 && report.skipped_duplicates > 0 {
                ctx.widgets.toast.show("Already in Drop Tray", false);
            }

            if has_valid {
                if ctx.win_ctrl.is_expanded() && ctx.win_ctrl.active_room() == Room::DropTray {
                    ctx.drop_tray.set_open(true);
                } else {
                    ctx.win_ctrl.open_room(Room::DropTray);
                }
            }
            sync_room_tabs_and_badge(
                &ctx.widgets,
                &ctx.win_ctrl,
                ctx.state.current_mpd_state.get(),
                total,
                ctx.rec_active.get(),
                ctx.rec_paused.get(),
                ctx.rec_secs.get(),
            );

            if !report.missing.is_empty() && !has_valid && !ctx.win_ctrl.is_expanded() {
                let badge = ctx.widgets.drop_badge_btn.clone();
                let morph = ctx.widgets.morph_box.clone();
                let wc_warn = ctx.win_ctrl.clone();
                let dt_warn = ctx.drop_tray.clone();
                morph.add_css_class("has-drop");
                badge.add_css_class("drop-warn");
                badge.set_label("!");
                badge.set_visible(true);
                glib::timeout_add_local_once(Duration::from_millis(2500), move || {
                    badge.remove_css_class("drop-warn");
                    let count = dt_warn.count();
                    let show = count > 0 && !wc_warn.is_expanded();
                    if show {
                        morph.add_css_class("has-drop");
                        badge.set_label(&format!("󰆏 {count}"));
                    } else {
                        morph.remove_css_class("has-drop");
                    }
                    badge.set_visible(show);
                });
            }

            let ok = has_valid;
            let message = if report.missing.is_empty() {
                Some(format!(
                    "staged {} file(s) ({total} total)",
                    report.added
                ))
            } else {
                Some(format!(
                    "staged {} file(s), skipped {} missing ({total} total)",
                    report.added,
                    report.missing.len()
                ))
            };
            IpcResponse {
                ok,
                message,
                data: Some(serde_json::json!({
                    "added": report.added,
                    "skipped_duplicates": report.skipped_duplicates,
                    "missing": report.missing,
                    "total": total,
                })),
            }
        }
        IpcCommand::DropClear => {
            ctx.drop_tray.clear();
            sync_room_tabs_and_badge(
                &ctx.widgets,
                &ctx.win_ctrl,
                ctx.state.current_mpd_state.get(),
                0,
                ctx.rec_active.get(),
                ctx.rec_paused.get(),
                ctx.rec_secs.get(),
            );
            IpcResponse {
                ok: true,
                message: Some("drop tray cleared".to_string()),
                data: Some(serde_json::json!({ "total": 0 })),
            }
        }
        IpcCommand::RecordToggle { mode, audio } => match trigger_recording(ctx, mode, audio) {
            Ok(()) => IpcResponse {
                ok: true,
                message: Some("toggled screen recording".to_string()),
                data: None,
            },
            Err(err) => IpcResponse {
                ok: false,
                message: Some(err),
                data: None,
            },
        },
        IpcCommand::RecordPause => match toggle_pause_recording(ctx) {
            Ok(paused) => IpcResponse {
                ok: true,
                message: Some(if paused { "paused" } else { "resumed" }.to_string()),
                data: Some(serde_json::json!({ "paused": paused })),
            },
            Err(err) => IpcResponse {
                ok: false,
                message: Some(err),
                data: None,
            },
        },
        IpcCommand::RecordStatus => {
            let (active, paused, wall_secs) = system::check_recording_detail();
            let secs = if !active {
                0
            } else if ctx.rec_active.get() {
                ctx.rec_secs.get()
            } else {
                wall_secs
            };
            ctx.rec_active.set(active);
            ctx.rec_paused.set(paused);
            ctx.rec_secs.set(secs);
            ctx.action_center.set_recording_ui(active, paused, secs);
            sync_room_tabs_and_badge(
                &ctx.widgets,
                &ctx.win_ctrl,
                ctx.state.current_mpd_state.get(),
                ctx.drop_tray.count(),
                active,
                paused,
                secs,
            );
            if active {
                ensure_recording_timer(ctx);
            }
            IpcResponse {
                ok: true,
                message: None,
                data: Some(serde_json::json!({
                    "recording": active,
                    "paused": paused,
                    "elapsed_secs": secs,
                    "formatted": system::format_elapsed_mm_ss(secs),
                })),
            }
        }
        IpcCommand::Dnd { action } => {
            let next = apply_toggle_action(ctx.dnd_enabled.get(), action);
            set_dnd_state(ctx, next);
            IpcResponse {
                ok: true,
                message: Some(if next { "dnd on" } else { "dnd off" }.to_string()),
                data: Some(serde_json::json!({ "dnd": next })),
            }
        }
        IpcCommand::Coffee { action } => {
            let curr = ctx.coffee.borrow_mut().is_enabled();
            let target = apply_toggle_action(curr, action);
            match set_coffee_state(ctx, target) {
                Ok(active) => IpcResponse {
                    ok: true,
                    message: Some(if active { "coffee on" } else { "coffee off" }.to_string()),
                    data: Some(serde_json::json!({ "coffee": active })),
                },
                Err(err) => IpcResponse {
                    ok: false,
                    message: Some(err),
                    data: None,
                },
            }
        }
    }
}

fn update_track_metadata(ctx: &RuntimeCtx, snap: &MpdSnapshot, first: bool) {
    if snap.has_song {
        if *ctx.state.current_playing_file.borrow() != snap.file {
            *ctx.state.current_playing_file.borrow_mut() = snap.file.clone();
            ctx.state.cairo_manual_seek.set(false);
            ctx.state.cairo_current.set(snap.elapsed);
            ctx.state
                .cairo_rewind_speed
                .set(ctx.state.cairo_visual_curr.get() / 0.25);

            ctx.widgets.mini_title.set_label(&snap.title);
            ctx.widgets.paused_title.set_label(&snap.title);
            ctx.widgets.title_label.set_label(&snap.title);
            ctx.widgets.artist_label.set_label(&snap.artist);

            let gen = ctx
                .track_generation
                .fetch_add(1, Ordering::SeqCst)
                .wrapping_add(1);
            mpd_client::spawn_art_loader(
                ctx.ep.clone(),
                ctx.music_dir.clone(),
                snap.file.clone(),
                gen,
                ctx.track_generation.clone(),
                ctx.event_tx.clone(),
            );
        }
    } else if first
        || !ctx.state.current_playing_file.borrow().is_empty()
        || ctx.state.current_mpd_state.get() == MpdState::Stopped
    {
        if !ctx.state.current_playing_file.borrow().is_empty() {
            *ctx.state.current_playing_file.borrow_mut() = String::new();
            ctx.track_generation.fetch_add(1, Ordering::SeqCst);
        }
        ctx.widgets.mini_title.set_label("Not Playing");
        ctx.widgets.paused_title.set_label("Not Playing");
        ctx.widgets.title_label.set_label("No Music Playing");
        ctx.widgets.artist_label.set_label("Queue Empty");
        ctx.player.set_album_art(None);
    }
}

fn apply_snapshot(ctx: &RuntimeCtx, snap: MpdSnapshot, is_first_sync: &Cell<bool>) {
    let is_playing = snap.state == MpdState::Playing;
    ctx.state.anim_playing.set(is_playing);
    ctx.is_mpd_playing.store(is_playing, Ordering::Relaxed);

    if snap.volume >= 0.0
        && ctx.state.volume_timer.get() <= 0.0
        && (ctx.state.current_volume.get() - snap.volume).abs() > 1.0
    {
        ctx.state.current_volume.set(snap.volume);
        ctx.player
            .latest_vol
            .store(snap.volume.round() as i32, Ordering::Relaxed);
    }

    if snap.state == MpdState::Stopped {
        ctx.state.cairo_manual_seek.set(false);
        ctx.state.cairo_current.set(0.0);
    }

    ctx.state.cairo_total.set(snap.duration);
    let now = glib::monotonic_time() as f64 / 1_000_000.0;
    if now - ctx.state.last_seek_time.get() > 1.5
        && !ctx.state.cairo_dragging.get()
        && (ctx.state.cairo_current.get() - snap.elapsed).abs() > 1.5
    {
        ctx.state.cairo_current.set(snap.elapsed);
        let diff = ctx.state.cairo_visual_curr.get() - snap.elapsed;
        if diff < -3.0 {
            ctx.state.cairo_visual_curr.set(snap.elapsed);
        } else if diff > 1.5 {
            ctx.state.cairo_rewind_speed.set(diff / 0.30);
        }
        ctx.widgets.progress_area.queue_draw();
    }
    ctx.widgets
        .time_total
        .set_label(&player_view::format_time(snap.duration));

    let prev_state = ctx.state.current_mpd_state.get();
    let new_state = snap.state;
    ctx.state.current_mpd_state.set(new_state);
    let first = is_first_sync.replace(false);
    let expanded = ctx.win_ctrl.is_expanded();
    let win_animating = ctx.state.transition.borrow().is_animating;

    ctx.widgets.btn_play.set_label(if is_playing {
        ICON_PAUSE
    } else {
        ICON_PLAY
    });
    sync_shuffle_ui(&ctx.widgets, snap.random);
    ctx.player.set_repeat_mode(snap.repeat_mode);
    update_track_metadata(ctx, &snap, first);

    match new_state {
        MpdState::Stopped => {
            let token = ctx.pill_anim_gen.get().wrapping_add(1);
            ctx.pill_anim_gen.set(token);
            ctx.widgets.morph_box.remove_css_class("music-playing");

            if !first && prev_state != MpdState::Stopped && !expanded && !win_animating {
                ctx.widgets.playing_view.add_css_class("collapse-prep");
                ctx.widgets.paused_view.add_css_class("collapse-prep");
                ctx.widgets.idle_view.add_css_class("show-mini-prep");

                let mw = ctx.widgets.clone();
                let wc = ctx.win_ctrl.clone();
                let pill_gen = ctx.pill_anim_gen.clone();
                glib::timeout_add_local_once(Duration::from_millis(70), move || {
                    if pill_gen.get() != token || wc.is_expanded() {
                        return;
                    }
                    mw.content_stack.set_visible_child_name("idle");
                    mw.playing_view.remove_css_class("collapse-prep");
                    mw.paused_view.remove_css_class("collapse-prep");
                    mw.idle_view.remove_css_class("show-mini-prep");
                    mw.idle_view.remove_css_class("hide-mini");
                });
            } else {
                ctx.widgets.content_stack.set_visible_child_name("idle");
                ctx.widgets.playing_view.remove_css_class("collapse-prep");
                ctx.widgets.paused_view.remove_css_class("collapse-prep");
                if !expanded && !win_animating {
                    ctx.widgets.idle_view.remove_css_class("show-mini-prep");
                    ctx.widgets.idle_view.remove_css_class("hide-mini");
                }
            }
        }
        MpdState::Playing | MpdState::Paused => {
            let target_child = if is_playing { "playing" } else { "paused" };
            let token = ctx.pill_anim_gen.get().wrapping_add(1);
            ctx.pill_anim_gen.set(token);

            if !first && prev_state == MpdState::Stopped && !expanded && !win_animating {
                ctx.widgets.morph_box.add_css_class("music-playing");
                ctx.widgets.idle_view.add_css_class("hide-mini");
                ctx.widgets.playing_view.add_css_class("show-mini-prep");
                ctx.widgets.paused_view.add_css_class("show-mini-prep");

                let mw = ctx.widgets.clone();
                let wc = ctx.win_ctrl.clone();
                let pill_gen = ctx.pill_anim_gen.clone();
                glib::timeout_add_local_once(Duration::from_millis(70), move || {
                    if pill_gen.get() != token || wc.is_expanded() {
                        return;
                    }
                    mw.content_stack.set_visible_child_name(target_child);
                    mw.playing_view.remove_css_class("show-mini-prep");
                    mw.paused_view.remove_css_class("show-mini-prep");
                });
            } else {
                ctx.widgets.content_stack.set_visible_child_name(target_child);
                ctx.widgets.playing_view.remove_css_class("collapse-prep");
                ctx.widgets.paused_view.remove_css_class("collapse-prep");
                if !expanded {
                    ctx.widgets.morph_box.add_css_class("music-playing");
                    if !win_animating {
                        ctx.widgets.playing_view.remove_css_class("show-mini-prep");
                        ctx.widgets.playing_view.remove_css_class("hide-mini");
                        ctx.widgets.paused_view.remove_css_class("show-mini-prep");
                        ctx.widgets.paused_view.remove_css_class("hide-mini");
                    }
                }
            }
        }
    }

    let unfiltered = is_unfiltered_queue(&ctx.q_panel);
    if unfiltered {
        *ctx.q_panel.current_playback_index.borrow_mut() = snap.curr_idx;
        ctx.q_panel
            .update(snap.queue_window.clone(), false, snap.total_queue_len);
    }

    *ctx.latest_snap.borrow_mut() = Some(snap);
    ctx.player.wake_tick();
}

fn start_runtime(app: &Application, listener: UnixListener, cfg: &config::Config) {
    let mpd_host_env = std::env::var("MPD_HOST").ok();
    let mpd_port_env = std::env::var("MPD_PORT").ok();
    let ep = mpd_client::parse_mpd_endpoint(
        mpd_host_env.as_deref(),
        mpd_port_env.as_deref(),
        cfg.mpd.host.as_deref(),
        cfg.mpd.port,
    );
    let music_dir = expand_music_dir(cfg.mpd.music_dir.as_deref());

    let widgets = ui::build(app);
    let num_bars = cfg.visualizer.num_bars.max(1);
    let state = Rc::new(AppState::new(num_bars));

    let (cmd_tx, cmd_rx) = async_channel::bounded::<BackendCommand>(32);
    let (event_tx, event_rx) = async_channel::bounded::<BackendEvent>(32);
    let (idle_tx, idle_rx) = async_channel::bounded::<()>(20);
    let (snap_tx, snap_rx) = async_channel::bounded::<MpdSnapshot>(4);
    let (search_tx, search_rx) = async_channel::bounded::<(usize, SearchScope, String)>(64);
    let (search_res_tx, search_res_rx) = async_channel::bounded::<(usize, Vec<TrackData>)>(16);
    let (ipc_tx, ipc_rx) =
        async_channel::bounded::<(IpcCommand, std::sync::mpsc::SyncSender<IpcResponse>)>(16);
    let (sig_tx, sig_rx) = async_channel::bounded::<IpcCommand>(8);

    let bar_targets = Arc::new(Mutex::new(vec![RESTING_DOT_PX; num_bars]));
    let is_vis_active = Arc::new(AtomicBool::new(true));
    let is_mpd_playing = Arc::new(AtomicBool::new(false));
    let track_generation = Arc::new(AtomicUsize::new(0));
    let search_gen = Arc::new(AtomicUsize::new(0));
    let pill_anim_gen = Rc::new(Cell::new(0_u64));
    let latest_snap: Rc<RefCell<Option<MpdSnapshot>>> = Rc::new(RefCell::new(None));

    let q_panel = Rc::new(QueuePanel::new(widgets.view_stack.clone(), cmd_tx.clone()));
    widgets
        .view_stack
        .add_named(&q_panel.container, Some("queue_page"));

    let win_ctrl = Rc::new(WindowController::new(
        state.clone(),
        widgets.window.clone(),
        widgets.bg_catcher.clone(),
        widgets.morph_box.clone(),
        widgets.main_container.clone(),
        widgets.idle_view.clone(),
        widgets.playing_view.clone(),
        widgets.paused_view.clone(),
        widgets.room_stack.clone(),
    ));

    let coffee = Rc::new(RefCell::new(system::CoffeeInhibitor::new()));
    let dnd_enabled = Rc::new(Cell::new(false));
    let rec_active = Rc::new(Cell::new(false));
    let rec_paused = Rc::new(Cell::new(false));
    let rec_secs = Rc::new(Cell::new(0_u64));
    let rec_timer_running = Rc::new(Cell::new(false));

    let drop_tray = {
        let w_change = widgets.clone();
        let wc_change = win_ctrl.clone();
        let ra_change = rec_active.clone();
        let rp_change = rec_paused.clone();
        let rs_change = rec_secs.clone();
        let st_change = state.clone();
        let on_change: Rc<dyn Fn(usize)> = Rc::new(move |count| {
            sync_room_tabs_and_badge(
                &w_change,
                &wc_change,
                st_change.current_mpd_state.get(),
                count,
                ra_change.get(),
                rp_change.get(),
                rs_change.get(),
            );
        });
        let toast_ref = widgets.toast.clone();
        let on_toast: Rc<dyn Fn(&str, bool)> = Rc::new(move |msg, is_err| {
            toast_ref.show(msg, is_err);
        });
        let wc_close = win_ctrl.clone();
        let on_close: Rc<dyn Fn()> = Rc::new(move || {
            wc_close.close();
        });
        Rc::new(drop_tray::DropTrayPanel::new(on_change, on_toast, on_close))
    };
    widgets
        .room_stack
        .add_named(&drop_tray.container, Some(Room::DropTray.as_name()));

    let coffee_for_shutdown = coffee.clone();
    let rec_trigger_slot: Rc<RefCell<Option<Rc<dyn Fn(RecordMode, bool)>>>> =
        Rc::new(RefCell::new(None));
    let rec_pause_slot: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));

    let action_center = {
        let toast_ref = widgets.toast.clone();
        let on_toast: Rc<dyn Fn(&str, bool)> = Rc::new(move |msg, is_err| {
            toast_ref.show(msg, is_err);
        });
        let wc_close = win_ctrl.clone();
        let on_close: Rc<dyn Fn()> = Rc::new(move || {
            wc_close.close();
        });
        let coffee_ref = coffee.clone();
        let toast_coffee = widgets.toast.clone();
        let ac_coffee_slot: Rc<RefCell<Option<action_center::ActionCenterPanel>>> =
            Rc::new(RefCell::new(None));
        let ac_coffee_cb = ac_coffee_slot.clone();
        let on_toggle_coffee: Rc<dyn Fn(bool)> = Rc::new(move |enable| {
            match coffee_ref.borrow_mut().set_enabled(enable) {
                Ok(active) => toast_coffee.show(
                    if active {
                        "Coffee mode enabled"
                    } else {
                        "Coffee mode disabled"
                    },
                    false,
                ),
                Err(err) => {
                    if let Some(ac) = ac_coffee_cb.borrow().as_ref() {
                        ac.set_coffee_ui(false);
                    }
                    toast_coffee.show(&err, true);
                }
            }
        });
        let dnd_ref = dnd_enabled.clone();
        let toast_dnd = widgets.toast.clone();
        let on_toggle_dnd: Rc<dyn Fn(bool)> = Rc::new(move |enable| {
            dnd_ref.set(enable);
            toast_dnd.show(
                if enable {
                    "Do Not Disturb enabled"
                } else {
                    "Do Not Disturb disabled"
                },
                false,
            );
        });
        let slot_rec = rec_trigger_slot.clone();
        let on_record: Rc<dyn Fn(RecordMode, bool)> = Rc::new(move |mode, audio| {
            if let Some(cb) = slot_rec.borrow().as_ref() {
                cb(mode, audio);
            }
        });
        let slot_pause = rec_pause_slot.clone();
        let on_record_pause: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(cb) = slot_pause.borrow().as_ref() {
                cb();
            }
        });
        let panel = action_center::ActionCenterPanel::new(
            cfg.commands.clone(),
            on_toast,
            on_close,
            on_toggle_coffee,
            on_toggle_dnd,
            on_record,
            on_record_pause,
        );
        *ac_coffee_slot.borrow_mut() = Some(panel.clone());
        Rc::new(panel)
    };
    widgets
        .room_stack
        .add_named(&action_center.container, Some(Room::ActionCenter.as_name()));

    let player = player_view::attach(&widgets, &state, cfg, cmd_tx.clone(), bar_targets.clone());

    let ctx = RuntimeCtx {
        widgets: widgets.clone(),
        state: state.clone(),
        win_ctrl: win_ctrl.clone(),
        q_panel: q_panel.clone(),
        drop_tray: drop_tray.clone(),
        action_center: action_center.clone(),
        coffee: coffee.clone(),
        dnd_enabled: dnd_enabled.clone(),
        rec_active: rec_active.clone(),
        rec_paused: rec_paused.clone(),
        rec_secs: rec_secs.clone(),
        rec_timer_running: rec_timer_running.clone(),
        player: player.clone(),
        latest_snap: latest_snap.clone(),
        cmd_tx: cmd_tx.clone(),
        is_mpd_playing: is_mpd_playing.clone(),
        track_generation: track_generation.clone(),
        pill_anim_gen: pill_anim_gen.clone(),
        ep: ep.clone(),
        music_dir,
        event_tx: event_tx.clone(),
    };

    // Bind Action Center recording callbacks and shutdown cleanup.
    {
        let ctx_rec = ctx.clone();
        *rec_trigger_slot.borrow_mut() = Some(Rc::new(move |mode, audio| {
            if let Err(err) = trigger_recording(&ctx_rec, mode, audio) {
                ctx_rec.widgets.toast.show(&err, true);
            }
        }));
    }
    {
        let ctx_pause = ctx.clone();
        *rec_pause_slot.borrow_mut() = Some(Rc::new(move || {
            if let Err(err) = toggle_pause_recording(&ctx_pause) {
                ctx_pause.widgets.toast.show(&err, true);
            }
        }));
    }
    {
        let ctx_for_rec = ctx.clone();
        action_center.set_on_recording_detected(move |active, paused, wall_secs| {
            let secs = if !active {
                0
            } else if ctx_for_rec.rec_active.get() {
                ctx_for_rec.rec_secs.get()
            } else {
                wall_secs
            };
            ctx_for_rec.rec_active.set(active);
            ctx_for_rec.rec_paused.set(paused);
            ctx_for_rec.rec_secs.set(secs);
            sync_room_tabs_and_badge(
                &ctx_for_rec.widgets,
                &ctx_for_rec.win_ctrl,
                ctx_for_rec.state.current_mpd_state.get(),
                ctx_for_rec.drop_tray.count(),
                active,
                paused,
                secs,
            );
            if active {
                ensure_recording_timer(&ctx_for_rec);
            }
        });
    }
    widgets.window.connect_destroy(move |_| {
        coffee_for_shutdown.borrow_mut().stop();
    });

    // Update visualizer activity, tick wake, and queue cleanup on window transitions.
    {
        let wc = win_ctrl.clone();
        let st = state.clone();
        let vis_active = is_vis_active.clone();
        let pl = player.clone();
        let qp = q_panel.clone();
        let snap_ref = latest_snap.clone();
        let pill_gen = pill_anim_gen.clone();
        let search_gen_win = search_gen.clone();
        let dt_win = drop_tray.clone();
        let ac_win = action_center.clone();
        let ra_win = rec_active.clone();
        let rp_win = rec_paused.clone();
        let rs_win = rec_secs.clone();
        let ac_was_open = Cell::new(false);
        let mw = widgets.clone();
        win_ctrl.set_on_change(move || {
            pill_gen.set(pill_gen.get().wrapping_add(1));
            mw.playing_view.remove_css_class("collapse-prep");
            mw.paused_view.remove_css_class("collapse-prep");

            let visible = wc.is_visible();
            let expanded = wc.is_expanded();
            let animating = st.transition.borrow().is_animating;
            let active_room = wc.active_room();
            vis_active.store(visible && !expanded, Ordering::Relaxed);
            pl.wake_tick();

            sync_room_tabs_and_badge(
                &mw,
                &wc,
                st.current_mpd_state.get(),
                dt_win.count(),
                ra_win.get(),
                rp_win.get(),
                rs_win.get(),
            );

            let ac_is_open = expanded && active_room == Room::ActionCenter;
            let entered_ac = ac_is_open && !ac_was_open.get();
            ac_was_open.set(ac_is_open);

            if expanded {
                if active_room == Room::DropTray {
                    dt_win.set_open(true);
                    ac_win.reset_power_confirms();
                } else if active_room == Room::ActionCenter {
                    dt_win.set_open(false);
                    if entered_ac {
                        ac_win.refresh();
                    }
                } else {
                    dt_win.set_open(false);
                    ac_win.reset_power_confirms();
                    if is_unfiltered_queue(&qp) {
                        restore_queue_from_snapshot(&qp, &snap_ref);
                    }
                }
            } else {
                search_gen_win.fetch_add(1, Ordering::SeqCst);
                ac_win.reset_power_confirms();
                if !animating {
                    qp.clear_search();
                    qp.clear_ephemeral_rows();
                    dt_win.set_open(false);
                }
            }
        });
    }

    // Room tab buttons and collapsed badges route through WindowController so
    // transitions stay smooth and recording can be stopped in one click.
    {
        let w = widgets.clone();
        let st = state.clone();
        let wc = win_ctrl.clone();
        let qp = q_panel.clone();
        let snap_ref = latest_snap.clone();
        widgets.music_tab_btn.connect_clicked(move |_| {
            prepare_music_page(&w, &st, &wc, &qp, &snap_ref);
            wc.open_room(Room::Music);
        });
    }
    {
        let wc = win_ctrl.clone();
        widgets.actions_tab_btn.connect_clicked(move |_| {
            wc.open_room(Room::ActionCenter);
        });
    }
    {
        let wc = win_ctrl.clone();
        widgets.drop_tab_btn.connect_clicked(move |_| {
            wc.open_room(Room::DropTray);
        });
    }
    {
        let wc = win_ctrl.clone();
        widgets.drop_badge_btn.connect_clicked(move |_| {
            wc.open_room(Room::DropTray);
        });
    }
    {
        let ctx_pause = ctx.clone();
        widgets.rec_pill_pause_btn.connect_clicked(move |_| {
            if let Err(err) = toggle_pause_recording(&ctx_pause) {
                ctx_pause.widgets.toast.show(&err, true);
            }
        });
    }
    {
        let ctx_stop = ctx.clone();
        widgets.rec_pill_stop_btn.connect_clicked(move |_| {
            let _ = trigger_recording(&ctx_stop, RecordMode::Full, false);
        });
    }
    // Check once on startup if a recording is already running.
    {
        let (active, paused, secs) = system::check_recording_detail();
        ctx.rec_active.set(active);
        ctx.rec_paused.set(paused);
        ctx.rec_secs.set(secs);
        if active {
            ctx.action_center.set_recording_ui(true, paused, secs);
            sync_room_tabs_and_badge(
                &ctx.widgets,
                &ctx.win_ctrl,
                ctx.state.current_mpd_state.get(),
                ctx.drop_tray.count(),
                true,
                paused,
                secs,
            );
            ensure_recording_timer(&ctx);
        }
    }

    // Search callback: bump generation, immediately restore cached queue on empty `Any`.
    {
        let search_gen_cb = search_gen.clone();
        let search_tx_cb = search_tx.clone();
        let qp_cb = q_panel.clone();
        let snap_cb = latest_snap.clone();
        q_panel.set_on_search(move |scope, query| {
            let my_gen = search_gen_cb.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
            if scope == SearchScope::Any && query.trim().is_empty() {
                restore_queue_from_snapshot(&qp_cb, &snap_cb);
                return;
            }
            if let Err(err) = search_tx_cb.try_send((my_gen, scope, query)) {
                eprintln!("dynamusic: failed to enqueue search query: {err}");
            }
        });
    }

    // Bind external music client launch button.
    {
        let wc = win_ctrl.clone();
        q_panel.bind_music_client(cfg.commands.music_client.clone(), move || {
            wc.close();
        });
    }

    // Queue / Player navigation buttons.
    {
        let vs = widgets.view_stack.clone();
        let qp = q_panel.clone();
        let snap_ref = latest_snap.clone();
        widgets.queue_btn.connect_clicked(move |_| {
            if is_unfiltered_queue(&qp) {
                restore_queue_from_snapshot(&qp, &snap_ref);
            }
            vs.set_visible_child_name("queue_page");
            scroll_queue_to_current(&qp, &snap_ref);
        });
    }
    {
        let vs = widgets.view_stack.clone();
        q_panel.btn_back.connect_clicked(move |_| {
            vs.set_visible_child_name("player_page");
        });
    }

    // Collapsed pill click gesture opens Music room (WindowController owns bg_catcher close).
    {
        let open_gesture = GestureClick::new();
        open_gesture.set_button(1);
        open_gesture.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let w = widgets.clone();
        let st = state.clone();
        let wc = win_ctrl.clone();
        let qp = q_panel.clone();
        let snap_ref = latest_snap.clone();
        let dt_open = drop_tray.clone();
        let ra_open = rec_active.clone();
        open_gesture.connect_pressed(move |gesture, _, x, y| {
            if wc.is_expanded() {
                return;
            }
            if let Some(widget) = gesture.widget() {
                if let Some(picked) = widget.pick(x, y, gtk4::PickFlags::DEFAULT) {
                    if picked == w.drop_badge_btn
                        || picked.is_ancestor(&w.drop_badge_btn)
                        || picked == w.rec_pill_pause_btn
                        || picked.is_ancestor(&w.rec_pill_pause_btn)
                        || picked == w.rec_pill_stop_btn
                        || picked.is_ancestor(&w.rec_pill_stop_btn)
                    {
                        return;
                    }
                }
            }
            gesture.set_state(gtk4::EventSequenceState::Claimed);
            if ra_open.get() {
                wc.open_room(Room::ActionCenter);
            } else if dt_open.count() > 0 {
                wc.open_room(Room::DropTray);
            } else {
                prepare_music_page(&w, &st, &wc, &qp, &snap_ref);
                wc.open_room(Room::Music);
            }
        });
        widgets.morph_box.add_controller(open_gesture);
    }

    // Global key handler (entries run first in bubble phase and consume Escape).
    {
        let key_ctrl = EventControllerKey::new();
        let w = widgets.clone();
        let st = state.clone();
        let wc = win_ctrl.clone();
        let qp = q_panel.clone();
        let pl = player.clone();
        let playing_flag = is_mpd_playing.clone();
        let tx = cmd_tx.clone();
        key_ctrl.connect_key_pressed(move |_, keyval, _, mask| {
            if !wc.is_expanded() {
                return Propagation::Proceed;
            }

            let entry_focused = is_entry_focused(&w.window);

            if matches!(keyval, Key::s | Key::S) && mask.contains(ModifierType::CONTROL_MASK) {
                if wc.active_room() != Room::Music {
                    wc.open_room(Room::Music);
                }
                w.view_stack.set_visible_child_name("queue_page");
                qp.show_save_ui();
                return Propagation::Stop;
            }

            if keyval == Key::space
                && wc.active_room() == Room::Music
                && w.view_stack.visible_child_name().as_deref() == Some("player_page")
                && !entry_focused
                && !mask.intersects(
                    ModifierType::CONTROL_MASK
                        | ModifierType::ALT_MASK
                        | ModifierType::SUPER_MASK,
                )
            {
                toggle_play_optimistic(&st, &w.btn_play, &playing_flag, &tx, &pl);
                return Propagation::Stop;
            }

            if keyval == Key::slash
                && !entry_focused
                && !mask.intersects(
                    ModifierType::CONTROL_MASK
                        | ModifierType::ALT_MASK
                        | ModifierType::SUPER_MASK,
                )
            {
                if wc.active_room() != Room::Music {
                    wc.open_room(Room::Music);
                }
                w.view_stack.set_visible_child_name("queue_page");
                qp.search_bar.grab_focus();
                qp.search_bar.set_text("/");
                qp.search_bar.set_position(-1);
                return Propagation::Stop;
            }

            if keyval == Key::Escape {
                wc.close();
                return Propagation::Stop;
            }

            Propagation::Proceed
        });
        widgets.window.add_controller(key_ctrl);
    }

    // Main-loop event consumers.
    {
        let ctx_snap = ctx.clone();
        let is_first_sync = Cell::new(true);
        glib::spawn_future_local(async move {
            while let Ok(snap) = snap_rx.recv().await {
                apply_snapshot(&ctx_snap, snap, &is_first_sync);
            }
        });
    }
    {
        let toast = widgets.toast.clone();
        let pl = player.clone();
        let gen_ref = track_generation.clone();
        glib::spawn_future_local(async move {
            while let Ok(ev) = event_rx.recv().await {
                match ev {
                    BackendEvent::Toast { message, is_error } => {
                        toast.show(&message, is_error);
                    }
                    BackendEvent::ArtLoaded {
                        texture,
                        generation,
                    } => {
                        if generation == gen_ref.load(Ordering::SeqCst) {
                            pl.set_album_art(texture.as_ref());
                        }
                    }
                }
            }
        });
    }
    {
        let qp = q_panel.clone();
        let wc = win_ctrl.clone();
        let gen_ref = search_gen.clone();
        glib::spawn_future_local(async move {
            while let Ok((gen, tracks)) = search_res_rx.recv().await {
                if gen == gen_ref.load(Ordering::SeqCst)
                    && wc.is_expanded()
                    && !is_unfiltered_queue(&qp)
                {
                    qp.update(tracks, true, 0);
                }
            }
        });
    }
    {
        let ctx_ipc = ctx.clone();
        glib::spawn_future_local(async move {
            while let Ok((cmd, reply)) = ipc_rx.recv().await {
                let resp = handle_ipc_command(&ctx_ipc, cmd);
                let _ = reply.send(resp);
            }
        });
    }
    {
        let ctx_sig = ctx;
        glib::spawn_future_local(async move {
            while let Ok(cmd) = sig_rx.recv().await {
                let _ = handle_ipc_command(&ctx_sig, cmd);
            }
        });
    }

    // Background workers.
    mpd_client::start_worker(ep.clone(), cmd_rx, event_tx);
    mpd_client::start_idle_watcher(ep.clone(), idle_tx);
    {
        let ep_snap = ep.clone();
        let spawn_snap = std::thread::Builder::new()
            .name("dynamusic-mpd-snapshot".to_string())
            .stack_size(256 * 1024)
            .spawn(move || {
                let mut conn = None;
                while idle_rx.recv_blocking().is_ok() {
                    while idle_rx.try_recv().is_ok() {}
                    if let Some(snap) = mpd_client::fetch_snapshot(&mut conn, &ep_snap) {
                        if snap_tx.send_blocking(snap).is_err() {
                            break;
                        }
                    }
                }
            });
        if let Err(err) = spawn_snap {
            eprintln!("dynamusic: failed to spawn MPD snapshot thread: {err}");
        }
    }
    search::start_search_worker(ep, search_rx, search_gen, search_res_tx);
    visualizer::spawn_audio_thread(
        cfg.visualizer.clone(),
        is_vis_active,
        is_mpd_playing,
        bar_targets,
    );
    ipc::start_socket_server(listener, ipc_tx);
    ipc::start_signal_watcher(sig_tx);

    // Sway input region fix.
    let initial_window = widgets.window;
    glib::timeout_add_local_once(Duration::from_millis(300), move || {
        initial_window.present();
    });
}

fn main() {
    run_cli_and_exit_if_args();

    let sock_path = ipc::socket_path();
    let listener = match ipc::bind_listener(&sock_path) {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("dynamusic: {err}");
            return;
        }
    };
    let socket_guard = Rc::new(RefCell::new(Some(ipc::SocketGuard::new(sock_path))));

    mpd_client::cleanup_album_art_cache();

    if std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GSK_RENDERER", "cairo");
    }

    let cfg = config::load_or_create();
    let app = Application::builder()
        .application_id("com.kunalsingh.dynamicisland")
        .build();

    let listener_slot = Rc::new(RefCell::new(Some(listener)));
    let listener_activate = listener_slot.clone();
    app.connect_activate(move |app| {
        let Some(listener) = listener_activate.borrow_mut().take() else {
            return;
        };
        start_runtime(app, listener, &cfg);
    });

    let guard_shutdown = socket_guard.clone();
    app.connect_shutdown(move |_| {
        let _ = guard_shutdown.borrow_mut().take();
    });

    app.run();
    drop(socket_guard);
}
