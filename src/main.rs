#[cfg(feature = "mimalloc-alloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod action_center;
mod activity_strip;
mod calendar_view;
mod clipboard_backend;
mod clipboard_view;
mod config;
#[allow(dead_code)]
mod controls;
mod drop_tray;
mod ipc;
mod island_morph;
mod island_pill;
mod island_widgets;
mod launcher_backend;
mod launcher_view;
mod lyrics;
mod lyrics_view;
mod mpd_client;
mod notif_banner;
#[allow(dead_code)]
mod notifications;
mod page_stack;
mod pill_data;
mod player_view;
mod polkit_view;
mod queue;
mod search;
mod state;
mod system;
mod system_theme;
mod theme;
mod theme_picker;
mod toast;
mod ui;
mod wallpaper_picker;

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
use std::sync::Arc;
use std::time::Duration;
use ui::AppWidgets;

const ICON_PLAY: &str = "";
const ICON_PAUSE: &str = "";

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
    _latest_snap: &Rc<RefCell<Option<MpdSnapshot>>>,
) {
    let qp = q_panel.clone();
    glib::timeout_add_local_once(Duration::from_millis(50), move || {
        // Up next shows only tracks after Now playing, so always scroll to the top.
        qp.scroll_to_current(0, 0);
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
        widgets.view_stack.snap_to("queue_page");
        scroll_queue_to_current(q_panel, latest_snap);
    } else {
        if !state.anim_playing.get() {
            state.cairo_anim_amp.set(0.0);
        }
        widgets.progress_area.queue_draw();
        widgets.view_stack.snap_to("player_page");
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
    if matches!(active, Room::ClipboardText | Room::ClipboardImage) {
        widgets.clip_tab_btn.add_css_class("active");
    } else {
        widgets.clip_tab_btn.remove_css_class("active");
    }

    let _expanded = win_ctrl.is_expanded();

    // Island v2 single 44px pill replaces the legacy Arch / rec / drop widgets.
    widgets.content_stack.set_visible(false);
    widgets.rec_pill_box.set_visible(false);
    widgets.drop_badge_btn.set_visible(false);
    // IslandMorph owns pill/card visibility and crossfade timing directly.
    widgets.island_pill.stack.set_visible(true);
    widgets
        .island_pill
        .set_music(mpd_state == MpdState::Playing, &widgets.mini_title.text());
    widgets.island_pill.set_drop_count(drop_count);
    widgets.island_pill.sync_mode(
        recording,
        &system::format_elapsed_mm_ss(recording_secs),
        false,
        "00:00",
    );

    // Legacy morph_box CSS classes removed to avoid invalidating the full CSS tree.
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
    lyrics_panel: Rc<lyrics_view::LyricsPanel>,
    drop_tray: Rc<drop_tray::DropTrayPanel>,
    action_center: Rc<action_center::ActionCenterPanel>,
    launcher_panel: launcher_view::LauncherPanel,
    lp_skip_default: Rc<Cell<bool>>,
    polkit_panel: Rc<polkit_view::PolkitPanel>,
    notif_store: Rc<RefCell<notifications::NotificationStore>>,
    notif_server: Rc<RefCell<Option<notifications::NotificationServer>>>,
    coffee: Rc<RefCell<system::CoffeeInhibitor>>,
    coffee_duration_preset: Rc<Cell<Option<u64>>>,
    coffee_remaining_secs: Rc<Cell<Option<u64>>>,
    coffee_timer_gen: Rc<Cell<u64>>,
    dnd_enabled: Rc<Cell<bool>>,
    rec_active: Rc<Cell<bool>>,
    rec_secs: Rc<Cell<u64>>,
    rec_timer_running: Rc<Cell<bool>>,
    countdown: Rc<RefCell<pill_data::CountdownTimer>>,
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
        let (active, has_data) = system::check_recording_detail();
        let next_secs = if !active {
            0
        } else if has_data > 0 {
            c.rec_secs.get().saturating_add(1)
        } else {
            0
        };
        c.rec_active.set(active);
        c.rec_secs.set(next_secs);
        c.action_center.set_recording_ui(active, next_secs);
        sync_room_tabs_and_badge(
            &c.widgets,
            &c.win_ctrl,
            c.state.current_mpd_state.get(),
            c.drop_tray.count(),
            active,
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

fn format_short_dur(secs: u64) -> String {
    if secs >= 3600 && secs % 3600 == 0 {
        format!("{}h", secs / 3600)
    } else if secs >= 60 && secs % 60 == 0 {
        format!("{}m", secs / 60)
    } else if secs >= 60 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

fn launcher_subpage_size(sub: &str) -> (i32, i32) {
    match sub {
        "calc" | "calc-card-mode" => (430, 216),
        "convert" | "convert-app-mode" => (446, 353),
        "theme" | "theme-picker-mode" => (920, 170),
        "wallpaper" | "wallpaper-picker-mode" => (920, 204),
        "wallpaper-preview-mode" => (920, 420),
        "power" | "power-card-mode" => (468, 120),
        "power-confirm-mode" => (430, 134),
        "battery" | "battery-card-mode" => (430, 188),
        "timer" | "timer-card-mode" => (430, 256),
        "weather" | "weather-card-mode" => (430, 346),
        _ => (430, 373),
    }
}

fn show_ctx_pill_toast(
    widgets: &AppWidgets,
    _rec_active: &Rc<Cell<bool>>,
    _rec_secs: &Rc<Cell<u64>>,
    _countdown: &Rc<RefCell<pill_data::CountdownTimer>>,
    icon: &str,
    text: &str,
    extra: Option<&str>,
    is_danger: bool,
) {
    widgets
        .notif_banner
        .show(icon, text, extra, is_danger, false);
}

fn set_coffee_state(ctx: &RuntimeCtx, enable: bool, duration: Option<u64>) -> Result<bool, String> {
    let active = ctx.coffee.borrow_mut().set_enabled(enable)?;
    let tok = ctx.coffee_timer_gen.get().wrapping_add(1);
    ctx.coffee_timer_gen.set(tok);

    if active {
        ctx.coffee_duration_preset.set(duration);
        ctx.coffee_remaining_secs.set(duration);
        ctx.action_center.set_coffee_ui(true, duration, duration);
        ctx.widgets.island_pill.set_coffee_active(true);
        if let Some(_secs) = duration {
            let c = ctx.clone();
            glib::timeout_add_local(Duration::from_secs(1), move || {
                if c.coffee_timer_gen.get() != tok {
                    return glib::ControlFlow::Break;
                }
                let next = c
                    .coffee_remaining_secs
                    .get()
                    .unwrap_or(0)
                    .saturating_sub(1);
                if next == 0 {
                    c.coffee_timer_gen.set(c.coffee_timer_gen.get().wrapping_add(1));
                    let _ = c.coffee.borrow_mut().set_enabled(false);
                    c.coffee_remaining_secs.set(None);
                    c.action_center.set_coffee_ui(false, None, None);
                    c.widgets.island_pill.set_coffee_active(false);
                    show_ctx_pill_toast(
                        &c.widgets,
                        &c.rec_active,
                        &c.rec_secs,
                        &c.countdown,
                        "󰅶",
                        "Caffeine ended",
                        None,
                        false,
                    );
                    return glib::ControlFlow::Break;
                }
                c.coffee_remaining_secs.set(Some(next));
                c.action_center
                    .set_coffee_ui(true, Some(next), c.coffee_duration_preset.get());
                glib::ControlFlow::Continue
            });
        }
        let extra = duration.map(format_short_dur);
        show_ctx_pill_toast(
            &ctx.widgets,
            &ctx.rec_active,
            &ctx.rec_secs,
            &ctx.countdown,
            "󰅶",
            "Caffeine on",
            extra.as_deref().or(Some("∞")),
            false,
        );
    } else {
        ctx.coffee_remaining_secs.set(None);
        ctx.action_center.set_coffee_ui(false, None, None);
        ctx.widgets.island_pill.set_coffee_active(false);
        show_ctx_pill_toast(
            &ctx.widgets,
            &ctx.rec_active,
            &ctx.rec_secs,
            &ctx.countdown,
            "󰅶",
            "Caffeine off",
            None,
            false,
        );
    }
    Ok(active)
}

fn set_dnd_state(ctx: &RuntimeCtx, enable: bool) {
    // DND is owned natively by Sway Island's built-in notification store (dunst is masked).
    ctx.dnd_enabled.set(enable);
    ctx.notif_store.borrow_mut().set_dnd(enable);
    ctx.action_center.set_dnd_ui(enable);
    ctx.widgets.island_pill.set_dnd_active(enable);
    show_ctx_pill_toast(
        &ctx.widgets,
        &ctx.rec_active,
        &ctx.rec_secs,
        &ctx.countdown,
        if enable { "󰂛" } else { "󰂚" },
        if enable {
            "Do Not Disturb on"
        } else {
            "Do Not Disturb off"
        },
        None,
        false,
    );
}

fn trigger_recording(ctx: &RuntimeCtx, mode: RecordMode, audio: bool) -> Result<(), String> {
    let mut child = system::run_recording_script(mode, audio)?;
    let (tx, rx) = async_channel::bounded::<(bool, u64)>(1);
    std::thread::spawn(move || {
        let _ = child.wait();
        let _ = tx.send_blocking(system::check_recording_detail());
    });
    let c = ctx.clone();
    glib::spawn_future_local(async move {
        if let Ok((active, has_data)) = rx.recv().await {
            let secs = if !active {
                0
            } else if c.rec_active.get() {
                c.rec_secs.get()
            } else if has_data > 0 {
                c.rec_secs.get().max(1)
            } else {
                0
            };
            c.rec_active.set(active);
            c.rec_secs.set(secs);
            c.action_center.set_recording_ui(active, secs);
            sync_room_tabs_and_badge(
                &c.widgets,
                &c.win_ctrl,
                c.state.current_mpd_state.get(),
                c.drop_tray.count(),
                active,
                secs,
            );
            if active {
                ensure_recording_timer(&c);
            }
        }
    });
    Ok(())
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
            let launcher_submode = (target == Room::Launcher
                && matches!(
                    room.as_str(),
                    "power" | "timer" | "weather" | "battery" | "theme" | "wallpaper" | "calc"
                    | "convert"
                ))
            .then_some(room.as_str());
            let was_in_launcher =
                ctx.win_ctrl.is_expanded() && ctx.win_ctrl.active_room() == Room::Launcher;
            if launcher_submode.is_some() && !was_in_launcher {
                ctx.lp_skip_default.set(true);
            }
            ctx.win_ctrl
                .open_room_sized(target, launcher_submode.map(launcher_subpage_size));
            if let Some(sub) = launcher_submode {
                ctx.launcher_panel.open_mode_with_snap(sub, !was_in_launcher);
            }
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
        IpcCommand::RecordStatus => {
            let (active, has_data) = system::check_recording_detail();
            let secs = if !active {
                0
            } else if ctx.rec_active.get() {
                ctx.rec_secs.get()
            } else if has_data > 0 {
                ctx.rec_secs.get().max(1)
            } else {
                0
            };
            ctx.rec_active.set(active);
            ctx.rec_secs.set(secs);
            ctx.action_center.set_recording_ui(active, secs);
            sync_room_tabs_and_badge(
                &ctx.widgets,
                &ctx.win_ctrl,
                ctx.state.current_mpd_state.get(),
                ctx.drop_tray.count(),
                active,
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
            match set_coffee_state(ctx, target, None) {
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
        IpcCommand::Osd { kind, pct, muted } => {
            let osd_kind = match kind {
                ipc::OsdTarget::Volume => island_pill::OsdKind::Volume,
                ipc::OsdTarget::Brightness => island_pill::OsdKind::Brightness,
            };
            let ra = ctx.rec_active.clone();
            let rs = ctx.rec_secs.clone();
            let cd = ctx.countdown.clone();
            if ctx.widgets.morph_box.is_banner_target() {
                ctx.widgets.notif_banner.cancel_timer_only();
                ctx.widgets.morph_box.snap_to(false);
            }
            ctx.widgets
                .island_pill
                .show_osd(osd_kind, pct, muted, move |pill| {
                    let active = cd.borrow().is_active();
                    let rem = cd.borrow().remaining_secs(std::time::Instant::now());
                    pill.sync_mode_force(
                        ra.get(),
                        &system::format_elapsed_mm_ss(rs.get()),
                        active,
                        &pill_data::format_timer(rem),
                    );
                });
            IpcResponse {
                ok: true,
                message: Some("ok".to_string()),
                data: None,
            }
        }
        IpcCommand::OsdStep { action } => {
            let (tx, rx) = async_channel::bounded::<(island_pill::OsdKind, u8, bool)>(1);
            std::thread::spawn(move || {
                if let Some(res) = run_osd_step(action) {
                    let _ = tx.send_blocking(res);
                }
            });
            let pill = ctx.widgets.island_pill.clone();
            let nb_osd = ctx.widgets.notif_banner.clone();
            let mb_osd = ctx.widgets.morph_box.clone();
            let ra = ctx.rec_active.clone();
            let rs = ctx.rec_secs.clone();
            let cd = ctx.countdown.clone();
            glib::spawn_future_local(async move {
                if let Ok((osd_kind, pct, muted)) = rx.recv().await {
                    if mb_osd.is_banner_target() {
                        nb_osd.cancel_timer_only();
                        mb_osd.snap_to(false);
                    }
                    pill.show_osd(osd_kind, pct, muted, move |p| {
                        let active = cd.borrow().is_active();
                        let rem = cd.borrow().remaining_secs(std::time::Instant::now());
                        p.sync_mode_force(
                            ra.get(),
                            &system::format_elapsed_mm_ss(rs.get()),
                            active,
                            &pill_data::format_timer(rem),
                        );
                    });
                }
            });
            IpcResponse {
                ok: true,
                message: Some("ok".to_string()),
                data: None,
            }
        }
        IpcCommand::Notify {
            summary,
            body,
            critical,
        } => {
            let incoming = notifications::IncomingNotification {
                app_name: "dynamusic".to_string(),
                replaces_id: 0,
                app_icon: String::new(),
                summary: summary.clone(),
                body: body.clone(),
                actions: Vec::new(),
                urgency: if critical {
                    notifications::Urgency::Critical
                } else {
                    notifications::Urgency::Normal
                },
                progress: None,
                transient: false,
                sync_tag: None,
                expire_timeout_ms: if critical { 0 } else { 5000 },
            };
            let (item, show_popup) = ctx
                .notif_store
                .borrow_mut()
                .push(incoming, notifications::now_epoch_secs());
            let all_items: Vec<_> = ctx.notif_store.borrow().history().to_vec();
            ctx.action_center.update_notifications(&all_items);
            if show_popup {
                ctx.widgets.notif_banner.show(
                    if critical { "!" } else { item.icon_glyph },
                    &item.summary,
                    if item.body.is_empty() {
                        None
                    } else {
                        Some(&item.body)
                    },
                    critical,
                    true,
                );
            }
            IpcResponse {
                ok: true,
                message: Some(format!("notified #{}", item.id)),
                data: None,
            }
        }
        IpcCommand::PolkitPrompt { .. } => IpcResponse {
            ok: false,
            message: Some("handled asynchronously".to_string()),
            data: None,
        },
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
            let album_text = if snap.album.trim().is_empty() {
                "MPD".to_string()
            } else {
                format!("{} · MPD", snap.album.trim())
            };
            ctx.widgets.album_label.set_label(&album_text);

            if ctx.widgets.view_stack.visible_child_name().as_deref() == Some("lyrics_page") {
                let audio_path = ctx.music_dir.as_ref().map(|d| d.join(&snap.file));
                ctx.lyrics_panel
                    .load_for_track(audio_path, &snap.artist, &snap.title, snap.duration);
            }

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
        ctx.widgets.album_label.set_label("MPD");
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
    ctx.widgets
        .island_pill
        .set_music(is_playing, &ctx.widgets.mini_title.text());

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

    let is_mpd_playing = Arc::new(AtomicBool::new(false));
    let track_generation = Arc::new(AtomicUsize::new(0));
    let search_gen = Arc::new(AtomicUsize::new(0));
    let pill_anim_gen = Rc::new(Cell::new(0_u64));
    let latest_snap: Rc<RefCell<Option<MpdSnapshot>>> = Rc::new(RefCell::new(None));

    let q_panel = Rc::new(QueuePanel::new(widgets.view_stack.clone(), cmd_tx.clone()));
    q_panel.set_art_config(ep.clone(), music_dir.clone());
    widgets
        .view_stack
        .add_named(&q_panel.container, "queue_page", 1);

    let lyrics_panel = Rc::new(lyrics_view::LyricsPanel::new(
        widgets.view_stack.clone(),
        cmd_tx.clone(),
    ));
    widgets
        .view_stack
        .add_named(&lyrics_panel.container, "lyrics_page", 1);

    let win_ctrl = Rc::new(WindowController::new(
        state.clone(),
        widgets.window.clone(),
        widgets.strut_window.clone(),
        widgets.bg_catcher.clone(),
        widgets.morph_box.clone(),
        widgets.main_container.clone(),
        widgets.idle_view.clone(),
        widgets.playing_view.clone(),
        widgets.paused_view.clone(),
        widgets.room_stack.clone(),
    ));

    let coffee = Rc::new(RefCell::new(system::CoffeeInhibitor::new()));
    let coffee_duration_preset: Rc<Cell<Option<u64>>> = Rc::new(Cell::new(None));
    let coffee_remaining_secs: Rc<Cell<Option<u64>>> = Rc::new(Cell::new(None));
    let coffee_timer_gen = Rc::new(Cell::new(0_u64));
    let dnd_enabled = Rc::new(Cell::new(false));
    let rec_active = Rc::new(Cell::new(false));
    let rec_secs = Rc::new(Cell::new(0_u64));
    let rec_timer_running = Rc::new(Cell::new(false));

    let drop_tray = {
        let w_change = widgets.clone();
        let wc_change = win_ctrl.clone();
        let ra_change = rec_active.clone();
        let rs_change = rec_secs.clone();
        let st_change = state.clone();
        let on_change: Rc<dyn Fn(usize)> = Rc::new(move |count| {
            sync_room_tabs_and_badge(
                &w_change,
                &wc_change,
                st_change.current_mpd_state.get(),
                count,
                ra_change.get(),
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
        .add_named(&drop_tray.container, Room::DropTray.as_name(), 0);

    let rec_trigger_slot: Rc<RefCell<Option<Rc<dyn Fn(RecordMode, bool)>>>> =
        Rc::new(RefCell::new(None));
    let coffee_state_slot: Rc<RefCell<Option<Rc<dyn Fn(bool, Option<u64>)>>>> =
        Rc::new(RefCell::new(None));
    let dnd_state_slot: Rc<RefCell<Option<Rc<dyn Fn(bool)>>>> = Rc::new(RefCell::new(None));

    let action_center = {
        let toast_ref = widgets.toast.clone();
        let on_toast: Rc<dyn Fn(&str, bool)> = Rc::new(move |msg, is_err| {
            toast_ref.show(msg, is_err);
        });
        let wc_close = win_ctrl.clone();
        let on_close: Rc<dyn Fn()> = Rc::new(move || {
            wc_close.close();
        });
        let slot_coffee = coffee_state_slot.clone();
        let on_toggle_coffee: Rc<dyn Fn(bool)> = Rc::new(move |enable| {
            if let Some(cb) = slot_coffee.borrow().as_ref() {
                cb(enable, None);
            }
        });
        let slot_dur = coffee_state_slot.clone();
        let on_coffee_duration: Rc<dyn Fn(Option<u64>)> = Rc::new(move |dur| {
            if let Some(cb) = slot_dur.borrow().as_ref() {
                cb(true, dur);
            }
        });
        let slot_dnd = dnd_state_slot.clone();
        let on_toggle_dnd: Rc<dyn Fn(bool)> = Rc::new(move |enable| {
            if let Some(cb) = slot_dnd.borrow().as_ref() {
                cb(enable);
            }
        });
        let slot_rec = rec_trigger_slot.clone();
        let on_record: Rc<dyn Fn(RecordMode, bool)> = Rc::new(move |mode, audio| {
            if let Some(cb) = slot_rec.borrow().as_ref() {
                cb(mode, audio);
            }
        });
        Rc::new(action_center::ActionCenterPanel::new(
            cfg.commands.clone(),
            on_toast,
            on_close,
            on_toggle_coffee,
            on_coffee_duration,
            on_toggle_dnd,
            on_record,
        ))
    };
    action_center.set_on_subpage_change({
        let wc_ac = win_ctrl.clone();
        let ac_sz = action_center.clone();
        move |mode_cls| {
            if wc_ac.active_room() != Room::ActionCenter {
                return;
            }
            let (w, h) = match mode_cls {
                "coffee-active-card-mode" => (430, 258),
                "coffee-card-mode" => (430, 212),
                "list-card-mode" => (430, 540),
                "wifi-pw-card-mode" => (430, 230),
                "main-card-mode" => (430, ac_sz.main_height()),
                _ => (430, 540),
            };
            wc_ac.morph_card_size(w, h);
        }
    });
    widgets
        .room_stack
        .add_named(&action_center.container, Room::ActionCenter.as_name(), 0);

    let clipboard_panel = {
        let toast_ref = widgets.toast.clone();
        let on_toast: Rc<dyn Fn(&str, bool)> = Rc::new(move |msg, is_err| {
            toast_ref.show(msg, is_err);
        });
        let wc_close = win_ctrl.clone();
        let on_close: Rc<dyn Fn()> = Rc::new(move || {
            wc_close.close();
        });
        Rc::new(clipboard_view::ClipboardPanel::new(on_toast, on_close))
    };
    widgets
        .room_stack
        .add_named(&clipboard_panel.container, Room::ClipboardText.as_name(), 0);

    let calendar_panel = calendar_view::CalendarPanel::new();
    {
        let wc_cal = win_ctrl.clone();
        calendar_panel.set_on_mode_change(move |is_cal| {
            if is_cal {
                wc_cal.morph_card_size(430, 334);
            } else {
                wc_cal.morph_card_size(430, 140);
            }
        });
    }
    widgets
        .room_stack
        .add_named(&calendar_panel.container, Room::Extras.as_name(), 0);

    let countdown = Rc::new(RefCell::new(pill_data::CountdownTimer::new()));
    let timer_tick_running = Rc::new(Cell::new(false));
    let ensure_countdown_loop: Rc<dyn Fn()> = {
        let cd = countdown.clone();
        let running = timer_tick_running.clone();
        let w_t = widgets.clone();
        let ra_t = rec_active.clone();
        let rs_t = rec_secs.clone();
        Rc::new(move || {
            if running.replace(true) {
                return;
            }
            let cd_r = cd.clone();
            let run_r = running.clone();
            let w_r = w_t.clone();
            let ra_r = ra_t.clone();
            let rs_r = rs_t.clone();
            glib::timeout_add_local(std::time::Duration::from_millis(500), move || {
                let now = std::time::Instant::now();
                let ev = cd_r.borrow_mut().tick(now);
                match ev {
                    pill_data::TimerEvent::Finished => {
                        run_r.set(false);
                        w_r.island_pill.set_timer_state(false, "00:00");
                        w_r.island_pill.show_timer_finished();
                        play_timer_chime();
                        glib::ControlFlow::Break
                    }
                    pill_data::TimerEvent::Tick => {
                        let rem = cd_r.borrow().remaining_secs(now);
                        w_r.island_pill.sync_mode(
                            ra_r.get(),
                            &system::format_elapsed_mm_ss(rs_r.get()),
                            true,
                            &pill_data::format_timer(rem),
                        );
                        glib::ControlFlow::Continue
                    }
                    pill_data::TimerEvent::None => {
                        if !cd_r.borrow().is_running() {
                            run_r.set(false);
                            glib::ControlFlow::Break
                        } else {
                            glib::ControlFlow::Continue
                        }
                    }
                }
            });
        })
    };
    let start_timer_cb: Rc<dyn Fn(u64)> = {
        let cd = countdown.clone();
        let w_t = widgets.clone();
        let ra_t = rec_active.clone();
        let rs_t = rec_secs.clone();
        let ens = ensure_countdown_loop.clone();
        Rc::new(move |secs| {
            let now = std::time::Instant::now();
            cd.borrow_mut().start(secs, "Timer", now);
            let txt = pill_data::format_timer(secs);
            w_t.island_pill.sync_mode_force(
                ra_t.get(),
                &system::format_elapsed_mm_ss(rs_t.get()),
                true,
                &txt,
            );
            ens();
        })
    };
    let sync_timer_cb: Rc<dyn Fn()> = {
        let cd = countdown.clone();
        let w_t = widgets.clone();
        let ra_t = rec_active.clone();
        let rs_t = rec_secs.clone();
        let ens = ensure_countdown_loop.clone();
        Rc::new(move || {
            let now = std::time::Instant::now();
            let (active, running, rem) = {
                let c = cd.borrow();
                (c.is_active(), c.is_running(), c.remaining_secs(now))
            };
            w_t.island_pill.sync_mode_force(
                ra_t.get(),
                &system::format_elapsed_mm_ss(rs_t.get()),
                active,
                &pill_data::format_timer(rem),
            );
            if running {
                ens();
            }
        })
    };
    {
        let cd = countdown.clone();
        let w_d = widgets.clone();
        widgets.island_pill.timer_dismiss_btn.connect_clicked(move |_| {
            cd.borrow_mut().reset();
            w_d.island_pill.dismiss_timer_done();
        });
    }

    let launcher_panel = {
        let wc_c = win_ctrl.clone();
        let on_close: Rc<dyn Fn()> = Rc::new(move || wc_c.close());
        let toast_l = widgets.toast.clone();
        let on_toast: Rc<dyn Fn(&str, bool)> = Rc::new(move |msg, err| toast_l.show(msg, err));
        let wc_open = win_ctrl.clone();
        let on_open_room: Rc<dyn Fn(&'static str)> = Rc::new(move |name| {
            if let Some(r) = Room::from_name(name) {
                wc_open.open_room(r);
            }
        });
        let wc_ac = win_ctrl.clone();
        let ac_sub = action_center.clone();
        let on_open_action_subpage: Rc<dyn Fn(&'static str)> = Rc::new(move |sub| {
            let was_in_ac = wc_ac.is_expanded() && wc_ac.active_room() == Room::ActionCenter;
            wc_ac.open_room(Room::ActionCenter);
            if was_in_ac {
                ac_sub.open_subpage(sub);
            } else {
                ac_sub.open_subpage_instant(sub);
            }
        });
        let ac_nl = action_center.clone();
        let w_nl = widgets.clone();
        let ra_nl = rec_active.clone();
        let rs_nl = rec_secs.clone();
        let cd_nl = countdown.clone();
        let on_night_light: Rc<dyn Fn()> = Rc::new(move || match ac_nl.toggle_night_light() {
            Ok(on) => show_ctx_pill_toast(
                &w_nl,
                &ra_nl,
                &rs_nl,
                &cd_nl,
                "󰖔",
                if on {
                    "Night light on"
                } else {
                    "Night light off"
                },
                None,
                false,
            ),
            Err(err) => w_nl.toast.show(&err, true),
        });
        let dnd_slot = dnd_state_slot.clone();
        let dnd_flag = dnd_enabled.clone();
        let on_dnd: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(cb) = dnd_slot.borrow().as_ref() {
                cb(!dnd_flag.get());
            }
        });
        let on_rec: Rc<dyn Fn(bool)> = Rc::new(move |region| {
            let _ = system::run_recording_script(
                if region {
                    RecordMode::Region
                } else {
                    RecordMode::Full
                },
                false,
            );
        });
        let w_cp = widgets.clone();
        let ra_cp = rec_active.clone();
        let rs_cp = rec_secs.clone();
        let cd_cp = countdown.clone();
        let on_copied: Rc<dyn Fn()> = Rc::new(move || {
            show_ctx_pill_toast(
                &w_cp,
                &ra_cp,
                &rs_cp,
                &cd_cp,
                "󰄬",
                "Copied",
                None,
                false,
            );
        });
        let theme_provider = theme_picker::create_theme_provider();
        if let Some(saved) = theme_picker::load_saved_theme() {
            theme::set_active_palette(&saved);
            theme_provider.load_from_data(&saved.to_css_overrides());
        }
        let tp_apply = theme_provider.clone();
        let w_th = widgets.clone();
        let ra_th = rec_active.clone();
        let rs_th = rec_secs.clone();
        let cd_th = countdown.clone();
        let on_apply_theme: Rc<dyn Fn(theme::Theme)> = Rc::new(move |th| {
            theme::set_active_palette(&th);
            tp_apply.load_from_data(&th.to_css_overrides());
            redraw_all_drawing_areas(&w_th.window);
            let th_bg = th.clone();
            let _ = std::thread::Builder::new()
                .name("dynamusic-sys-theme".to_string())
                .stack_size(256 * 1024)
                .spawn(move || {
                    let _ = system_theme::apply_system_theme(&th_bg);
                });
            show_ctx_pill_toast(
                &w_th,
                &ra_th,
                &rs_th,
                &cd_th,
                "󰏘",
                "Theme",
                Some(&th.name),
                false,
            );
        });
        launcher_view::LauncherPanel::new(
            cfg.commands.clone(),
            countdown.clone(),
            on_close,
            on_toast,
            on_open_room,
            on_open_action_subpage,
            start_timer_cb,
            sync_timer_cb,
            on_night_light,
            on_dnd,
            on_rec,
            on_copied,
            on_apply_theme,
        )
    };
    launcher_panel.set_on_subpage_change({
        let wc_lp = win_ctrl.clone();
        let lp_sz = launcher_panel.clone();
        move |mode_cls| {
            if wc_lp.active_room() != Room::Launcher {
                return;
            }
            let (w, h) = if mode_cls == "launcher-card-mode" {
                (430, lp_sz.preferred_search_height())
            } else {
                launcher_subpage_size(mode_cls)
            };
            wc_lp.morph_card_size(w, h);
        }
    });
    widgets
        .room_stack
        .add_named(&launcher_panel.container, Room::Launcher.as_name(), 0);

    let player = player_view::attach(&widgets, &state, cfg, cmd_tx.clone());
    {
        let st_h = state.clone();
        let wc_m = win_ctrl.clone();
        widgets.view_stack.set_on_change(move |page, _dir, _instant| {
            let h = match page {
                "queue_page" => 492,
                "lyrics_page" => 520,
                _ => 188,
            };
            st_h.music_card_h.set(h);
            if wc_m.active_room() == Room::Music {
                wc_m.morph_card_size(460, h);
            }
        });
    }
    {
        let lp = lyrics_panel.clone();
        let vs = widgets.view_stack.clone();
        let st_lp = state.clone();
        player.set_on_elapsed(move |elapsed| {
            if vs.visible_child_name().as_deref() == Some("lyrics_page") {
                lp.set_playback_state(
                    st_lp.current_mpd_state.get() == MpdState::Playing,
                    st_lp.cairo_anim_phase.get(),
                );
                lp.update_elapsed(elapsed);
            }
        });
    }

    let polkit_panel = {
        let wc_pk = win_ctrl.clone();
        let on_close: Rc<dyn Fn()> = Rc::new(move || wc_pk.close());
        Rc::new(polkit_view::PolkitPanel::new(on_close))
    };
    widgets
        .room_stack
        .add_named(&polkit_panel.container, Room::Polkit.as_name(), 0);

    let notif_store = Rc::new(RefCell::new(notifications::NotificationStore::new(
        notifications::DEFAULT_HISTORY_CAP,
    )));
    let notif_server: Rc<RefCell<Option<notifications::NotificationServer>>> =
        Rc::new(RefCell::new(None));
    {
        let store_ev = notif_store.clone();
        let ac_ev = action_center.clone();
        let w_ev = widgets.clone();
        let srv_exp_root = notif_server.clone();
        let ns_exp_root = notif_store.clone();
        match notifications::NotificationServer::start(notif_store.clone(), move |ev| {
            let items: Vec<_> = store_ev.borrow().history().to_vec();
            ac_ev.update_notifications(&items);
            if let notifications::NotificationEvent::Added { item, show_popup } = ev {
                // Reap `--wait` / `-A` clients (foot, screenshot.sh) by emitting
                // NotificationClosed(EXPIRED) while keeping the card in history.
                let has_custom_action = item.actions.iter().any(|a| a.key != "default");
                let expire_secs = if has_custom_action { 60 } else { 15 };
                let nid = item.id;
                let created = item.created_epoch_secs;
                let srv_exp = srv_exp_root.clone();
                let ns_exp = ns_exp_root.clone();
                glib::timeout_add_seconds_local_once(expire_secs, move || {
                    let still_same = ns_exp
                        .borrow()
                        .history()
                        .iter()
                        .any(|n| n.id == nid && n.created_epoch_secs == created);
                    if still_same {
                        if let Some(s) = srv_exp.borrow().as_ref() {
                            s.emit_closed(nid, notifications::CLOSE_REASON_EXPIRED);
                        }
                    }
                });
                if show_popup {
                    let crit = item.urgency == notifications::Urgency::Critical;
                    w_ev.notif_banner.show(
                        if crit { "!" } else { item.icon_glyph },
                        &item.summary,
                        if item.body.is_empty() {
                            None
                        } else {
                            Some(&item.body)
                        },
                        crit,
                        true,
                    );
                }
            }
        }) {
            Ok(srv) => *notif_server.borrow_mut() = Some(srv),
            Err(err) => eprintln!("dynamusic: notifications bus skipped ({err})"),
        }
    }
    {
        let ns_dis = notif_store.clone();
        let srv_dis = notif_server.clone();
        let ac_dis = action_center.clone();
        let ns_clr = notif_store.clone();
        let srv_clr = notif_server.clone();
        let ac_clr = action_center.clone();
        let srv_act = notif_server.clone();
        let ns_act = notif_store.clone();
        let ac_act = action_center.clone();
        action_center.set_notification_callbacks(
            move |id| {
                ns_dis.borrow_mut().remove(id);
                if let Some(s) = srv_dis.borrow().as_ref() {
                    s.emit_closed(id, notifications::CLOSE_REASON_DISMISSED);
                }
                let items: Vec<_> = ns_dis.borrow().history().to_vec();
                ac_dis.update_notifications(&items);
            },
            move || {
                let ids: Vec<u32> = ns_clr.borrow().history().iter().map(|n| n.id).collect();
                ns_clr.borrow_mut().dismiss_all();
                if let Some(s) = srv_clr.borrow().as_ref() {
                    for id in ids {
                        s.emit_closed(id, notifications::CLOSE_REASON_DISMISSED);
                    }
                }
                ac_clr.update_notifications(&[]);
            },
            move |id, key| {
                if let Some(s) = srv_act.borrow().as_ref() {
                    s.emit_action_invoked(id, &key);
                    s.emit_closed(id, notifications::CLOSE_REASON_DISMISSED);
                }
                ns_act.borrow_mut().remove(id);
                let items: Vec<_> = ns_act.borrow().history().to_vec();
                ac_act.update_notifications(&items);
            },
        );
    }

    let lp_skip_default = Rc::new(Cell::new(false));
    {
        let wc_pwr = win_ctrl.clone();
        let lp_pwr = launcher_panel.clone();
        let lp_skip_pwr = lp_skip_default.clone();
        action_center.set_on_open_power(move || {
            lp_skip_pwr.set(true);
            wc_pwr.open_room_sized(Room::Launcher, Some(launcher_subpage_size("power")));
            lp_pwr.open_mode_instant("power");
        });
    }
    let ctx = RuntimeCtx {
        widgets: widgets.clone(),
        state: state.clone(),
        win_ctrl: win_ctrl.clone(),
        q_panel: q_panel.clone(),
        lyrics_panel: lyrics_panel.clone(),
        drop_tray: drop_tray.clone(),
        action_center: action_center.clone(),
        launcher_panel: launcher_panel.clone(),
        lp_skip_default: lp_skip_default.clone(),
        polkit_panel: polkit_panel.clone(),
        notif_store: notif_store.clone(),
        notif_server: notif_server.clone(),
        coffee: coffee.clone(),
        coffee_duration_preset: coffee_duration_preset.clone(),
        coffee_remaining_secs: coffee_remaining_secs.clone(),
        coffee_timer_gen: coffee_timer_gen.clone(),
        dnd_enabled: dnd_enabled.clone(),
        rec_active: rec_active.clone(),
        rec_secs: rec_secs.clone(),
        rec_timer_running: rec_timer_running.clone(),
        countdown: countdown.clone(),
        player: player.clone(),
        latest_snap: latest_snap.clone(),
        cmd_tx: cmd_tx.clone(),
        is_mpd_playing: is_mpd_playing.clone(),
        track_generation: track_generation.clone(),
        pill_anim_gen: pill_anim_gen.clone(),
        ep: ep.clone(),
        music_dir: music_dir.clone(),
        event_tx: event_tx.clone(),
    };

    // Bind Action Center recording, coffee, and DND callbacks + shutdown cleanup.
    {
        let ctx_coffee = ctx.clone();
        *coffee_state_slot.borrow_mut() = Some(Rc::new(move |enable, dur| {
            if let Err(err) = set_coffee_state(&ctx_coffee, enable, dur) {
                ctx_coffee.action_center.set_coffee_ui(false, None, None);
                ctx_coffee.widgets.toast.show(&err, true);
            }
        }));
    }
    {
        let ctx_dnd = ctx.clone();
        *dnd_state_slot.borrow_mut() = Some(Rc::new(move |enable| {
            set_dnd_state(&ctx_dnd, enable);
        }));
    }
    {
        let ctx_rec = ctx.clone();
        *rec_trigger_slot.borrow_mut() = Some(Rc::new(move |mode, audio| {
            if let Err(err) = trigger_recording(&ctx_rec, mode, audio) {
                ctx_rec.widgets.toast.show(&err, true);
            }
        }));
    }
    {
        let ctx_for_rec = ctx.clone();
        action_center.set_on_recording_detected(move |active, has_data| {
            let secs = if !active {
                0
            } else if ctx_for_rec.rec_active.get() {
                ctx_for_rec.rec_secs.get()
            } else if has_data > 0 {
                ctx_for_rec.rec_secs.get().max(1)
            } else {
                0
            };
            ctx_for_rec.rec_active.set(active);
            ctx_for_rec.rec_secs.set(secs);
            ctx_for_rec.action_center.set_recording_ui(active, secs);
            sync_room_tabs_and_badge(
                &ctx_for_rec.widgets,
                &ctx_for_rec.win_ctrl,
                ctx_for_rec.state.current_mpd_state.get(),
                ctx_for_rec.drop_tray.count(),
                active,
                secs,
            );
            if active {
                ensure_recording_timer(&ctx_for_rec);
            }
        });
    }
    // Adopt Coffee mode / Night Light processes left running across reloads.
    if ctx.coffee.borrow_mut().adopt_existing() {
        ctx.action_center.set_coffee_ui(true, None, None);
        ctx.widgets.island_pill.set_coffee_active(true);
    }
    ctx.action_center.adopt_night_light();

    // Update tick wake and queue cleanup on window transitions.
    let hover_peek_active = Rc::new(Cell::new(false));
    {
        let wc = win_ctrl.clone();
        let st = state.clone();
        let pl = player.clone();
        let qp = q_panel.clone();
        let snap_ref = latest_snap.clone();
        let pill_gen = pill_anim_gen.clone();
        let search_gen_win = search_gen.clone();
        let dt_win = drop_tray.clone();
        let ac_win = action_center.clone();
        let cp_win = clipboard_panel.clone();
        let cal_win = calendar_panel.clone();
        let lp_win = launcher_panel.clone();
        let lp_skip = lp_skip_default.clone();
        let pk_win = polkit_panel.clone();
        let ns_win = notif_store.clone();
        let ra_win = rec_active.clone();
        let rs_win = rec_secs.clone();
        let ac_was_open = Cell::new(false);
        let lp_was_open = Cell::new(false);
        let cal_was_open = Cell::new(false);
        let was_expanded = Cell::new(false);
        let hp_win = hover_peek_active.clone();
        let mw = widgets.clone();
        {
            let wc_hero = win_ctrl.clone();
            let vs_hero = widgets.view_stack.clone();
            let pill_hero = widgets.island_pill.clone();
            widgets.morph_box.set_hero_art(
                widgets.island_pill.music_art_widget(),
                &widgets.large_art_stack,
                move || {
                    wc_hero.active_room() == Room::Music
                        && vs_hero.visible_child_name().as_deref() == Some("player_page")
                        && pill_hero.has_music_art()
                },
            );
        }
        {
            let mb_show = widgets.morph_box.clone();
            let mb_hide = widgets.morph_box.clone();
            let wc_hide = win_ctrl.clone();
            let wc_open = win_ctrl.clone();
            let ac_open = action_center.clone();
            let ns_open = notif_store.clone();
            widgets.notif_banner.set_callbacks(
                move |already_showing| {
                    mb_show.morph_to_banner(already_showing);
                },
                move || {
                    if !wc_hide.is_expanded() {
                        mb_hide.morph_to(false);
                    }
                },
                move || {
                    let was_in_ac =
                        wc_open.is_expanded() && wc_open.active_room() == Room::ActionCenter;
                    let items: Vec<_> = ns_open.borrow().history().to_vec();
                    ac_open.update_notifications(&items);
                    wc_open.open_room(Room::ActionCenter);
                    if was_in_ac {
                        ac_open.open_subpage("notifications");
                    } else {
                        ac_open.open_subpage_instant("notifications");
                    }
                },
            );
        }
        win_ctrl.set_on_change(move || {
            pill_gen.set(pill_gen.get().wrapping_add(1));
            mw.playing_view.remove_css_class("collapse-prep");
            mw.paused_view.remove_css_class("collapse-prep");

            let _visible = wc.is_visible();
            let expanded = wc.is_expanded();
            let animating = st.transition.borrow().is_animating;
            let active_room = wc.active_room();
            let prev_exp = was_expanded.replace(expanded);
            mw.notif_banner
                .set_host_state(expanded, expanded && active_room == Room::Polkit);
            mw.island_pill.set_host_expanded(expanded);
            if expanded && !prev_exp {
                mw.notif_banner.clear_for_card_open();
            } else if !expanded && prev_exp {
                mw.notif_banner.clear_for_card_close(_visible);
            }
            pl.wake_tick();

            sync_room_tabs_and_badge(
                &mw,
                &wc,
                st.current_mpd_state.get(),
                dt_win.count(),
                ra_win.get(),
                rs_win.get(),
            );

            let ac_is_open = expanded && active_room == Room::ActionCenter;
            let entered_ac = ac_is_open && !ac_was_open.get();
            ac_was_open.set(ac_is_open);

            let lp_is_open = expanded && active_room == Room::Launcher;
            let entered_lp = lp_is_open && !lp_was_open.get();
            lp_was_open.set(lp_is_open);

            let cal_is_open = expanded && active_room == Room::Extras;
            let entered_cal = cal_is_open && !cal_was_open.get();
            cal_was_open.set(cal_is_open);
            if !cal_is_open {
                hp_win.set(false);
            }

            if expanded {
                if active_room == Room::DropTray {
                    dt_win.set_open(true);
                    cp_win.set_open(false, None);
                    ac_win.reset_power_confirms();
                } else if active_room == Room::ActionCenter {
                    dt_win.set_open(false);
                    cp_win.set_open(false, None);
                    if entered_ac {
                        ac_win.refresh();
                        let items: Vec<_> = ns_win.borrow().history().to_vec();
                        ac_win.update_notifications(&items);
                        wc.morph_card_size(430, ac_win.main_height());
                    }
                } else if matches!(active_room, Room::ClipboardText | Room::ClipboardImage) {
                    dt_win.set_open(false);
                    ac_win.reset_power_confirms();
                    let kind = if active_room == Room::ClipboardImage {
                        clipboard_backend::ClipKind::Image
                    } else {
                        clipboard_backend::ClipKind::Text
                    };
                    cp_win.set_open(true, Some(kind));
                } else if active_room == Room::Extras {
                    dt_win.set_open(false);
                    cp_win.set_open(false, None);
                    ac_win.reset_power_confirms();
                    if entered_cal {
                        cal_win.show_peek_instant();
                    }
                } else if active_room == Room::Launcher {
                    dt_win.set_open(false);
                    cp_win.set_open(false, None);
                    ac_win.reset_power_confirms();
                    if entered_lp && !lp_skip.replace(false) {
                        lp_win.open_mode_instant("search");
                    }
                } else {
                    dt_win.set_open(false);
                    cp_win.set_open(false, None);
                    ac_win.reset_power_confirms();
                    if !animating && is_unfiltered_queue(&qp) {
                        restore_queue_from_snapshot(&qp, &snap_ref);
                    }
                }
            } else {
                pk_win.cancel_pending_only();
                search_gen_win.fetch_add(1, Ordering::SeqCst);
                ac_win.reset_power_confirms();
                if !animating {
                    qp.clear_search();
                    qp.clear_ephemeral_rows();
                    dt_win.set_open(false);
                    cp_win.set_open(false, None);
                    lp_win.clear_rows();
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
        widgets.clip_tab_btn.connect_clicked(move |_| {
            wc.open_room(Room::ClipboardText);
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
        let wc = win_ctrl.clone();
        widgets.island_pill.on_drop_click.connect_clicked(move |_| {
            wc.open_room(Room::DropTray);
        });
    }
    widgets.island_pill.set_on_switch_workspace(|name| {
        std::thread::spawn(move || {
            let _ = pill_data::switch_workspace(&name);
        });
    });
    {
        let wc_bounds = win_ctrl.clone();
        widgets.island_pill.set_on_bounds_change(move || {
            wc_bounds.schedule_input_region_sync();
        });
    }
    {
        let wc_map = win_ctrl.clone();
        widgets.window.connect_map(move |_| {
            wc_map.schedule_input_region_sync();
        });
    }
    {
        let wc_alloc = win_ctrl.clone();
        widgets.morph_box.set_on_collapsed_alloc(move || {
            wc_alloc.sync_input_region();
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
        let (active, secs) = system::check_recording_detail();
        ctx.rec_active.set(active);
        ctx.rec_secs.set(secs);
        if active {
            ctx.action_center.set_recording_ui(true, secs);
            sync_room_tabs_and_badge(
                &ctx.widgets,
                &ctx.win_ctrl,
                ctx.state.current_mpd_state.get(),
                ctx.drop_tray.count(),
                true,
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

    // Queue / Lyrics / Player navigation buttons.
    {
        let vs = widgets.view_stack.clone();
        let lp = lyrics_panel.clone();
        let snap_ref = latest_snap.clone();
        let mdir = music_dir.clone();
        widgets.lyrics_btn.connect_clicked(move |_| {
            if let Some(snap) = snap_ref.borrow().as_ref() {
                let audio_path = mdir.as_ref().map(|d| d.join(&snap.file));
                lp.load_for_track(audio_path, &snap.artist, &snap.title, snap.duration);
                lp.set_playback_state(snap.state == MpdState::Playing, 0.0);
                lp.update_elapsed(snap.elapsed);
            } else {
                lp.load_for_track(None, "", "", 0.0);
            }
            vs.set_visible_child_name("lyrics_page");
        });
    }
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
            qp.schedule_visible_thumbs();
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
        let ctx_pill_rec = ctx.clone();
        let lp_pill = launcher_panel.clone();
        let lp_skip_pill = lp_skip_default.clone();
        let cd_pill = countdown.clone();
        let hover_open_gen = Rc::new(Cell::new(0_u64));
        let hover_close_gen = Rc::new(Cell::new(0_u64));
        let hp_click = hover_peek_active.clone();
        let hog_click = hover_open_gen.clone();
        let hcg_click = hover_close_gen.clone();
        open_gesture.connect_pressed(move |gesture, _, x, y| {
            // Any explicit click cancels hover auto-open/auto-close and pins the card open.
            hog_click.set(hog_click.get().wrapping_add(1));
            hcg_click.set(hcg_click.get().wrapping_add(1));
            hp_click.set(false);
            if wc.is_expanded() || w.morph_box.is_animating() || w.morph_box.is_banner_target() {
                return;
            }
            if let Some(widget) = gesture.widget() {
                if let Some(picked) = widget.pick(x, y, gtk4::PickFlags::DEFAULT) {
                    if picked == w.drop_badge_btn
                        || picked.is_ancestor(&w.drop_badge_btn)
                        || picked == w.rec_pill_stop_btn
                        || picked.is_ancestor(&w.rec_pill_stop_btn)
                        || picked == w.island_pill.timer_dismiss_btn
                        || picked.is_ancestor(&w.island_pill.timer_dismiss_btn)
                        || picked == w.island_pill.ws_area
                        || picked.is_ancestor(&w.island_pill.ws_area)
                        || w.island_pill.is_side_chip(&picked)
                    {
                        return;
                    }
                    let hit_front = w.island_pill.is_front_chip(&picked)
                        || w.island_pill.hit_activity_in(w.morph_box.upcast_ref(), x, y)
                            .is_some_and(|a| Some(a) == w.island_pill.active_front_activity());
                    if hit_front {
                        gesture.set_state(gtk4::EventSequenceState::Claimed);
                        match w.island_pill.active_front_activity() {
                            Some(island_pill::LiveActivity::Music) => {
                                prepare_music_page(&w, &st, &wc, &qp, &snap_ref);
                                wc.open_room(Room::Music);
                            }
                            Some(island_pill::LiveActivity::Recording) => {
                                let _ = trigger_recording(&ctx_pill_rec, RecordMode::Full, false);
                            }
                            Some(island_pill::LiveActivity::Timer) => {
                                lp_skip_pill.set(true);
                                wc.open_room_sized(
                                    Room::Launcher,
                                    Some(launcher_subpage_size("timer")),
                                );
                                lp_pill.open_mode_instant("timer");
                            }
                            Some(island_pill::LiveActivity::TimerDone) => {
                                cd_pill.borrow_mut().reset();
                                w.island_pill.dismiss_timer_done();
                            }
                            Some(island_pill::LiveActivity::Tray) => {
                                wc.open_room(Room::DropTray);
                            }
                            None => {}
                        }
                        return;
                    }
                }
            }
            gesture.set_state(gtk4::EventSequenceState::Claimed);
            // Zone routing on the always-visible idle pill:
            // full-height band over the clock (±6px) -> Hover Peek/Calendar,
            // everywhere else on the pill -> Control centre.
            let over_clock = w
                .island_pill
                .clock_label
                .compute_bounds(&w.morph_box)
                .is_some_and(|b| {
                    x >= (b.x() - 6.0) as f64 && x <= (b.x() + b.width() + 6.0) as f64
                });
            let target = if over_clock {
                Room::Extras
            } else {
                Room::ActionCenter
            };
            wc.open_room(target);
        });
        // Attach directly to morph_box so only clicks on the pill itself open it
        // (clicking above, below, or beside the pill passes through untouched).
        widgets.morph_box.add_controller(open_gesture);

        // Hover-on-clock opens Hover Peek after 350ms, and auto-closes 250ms after leaving
        // unless the user expanded to full Calendar or clicked the card.
        {
            let motion = gtk4::EventControllerMotion::new();
            let clock_hovered = Rc::new(Cell::new(false));
            let w_hm = widgets.clone();
            let wc_hm = win_ctrl.clone();
            let hp_hm = hover_peek_active.clone();
            let ch_hm = clock_hovered.clone();
            let hog_hm = hover_open_gen.clone();
            let hcg_hm = hover_close_gen.clone();
            motion.connect_motion(move |_, x, _y| {
                if wc_hm.is_expanded() {
                    if wc_hm.active_room() == Room::Extras {
                        hcg_hm.set(hcg_hm.get().wrapping_add(1));
                    } else {
                        ch_hm.set(false);
                        hog_hm.set(hog_hm.get().wrapping_add(1));
                    }
                    return;
                }
                if w_hm.morph_box.is_animating() || w_hm.morph_box.is_banner_target() {
                    ch_hm.set(false);
                    hog_hm.set(hog_hm.get().wrapping_add(1));
                    return;
                }
                let over_clock = w_hm
                    .island_pill
                    .clock_label
                    .compute_bounds(&w_hm.morph_box)
                    .is_some_and(|b| {
                        x >= (b.x() - 6.0) as f64 && x <= (b.x() + b.width() + 6.0) as f64
                    });
                if over_clock && !ch_hm.get() {
                    ch_hm.set(true);
                    let tok = hog_hm.get().wrapping_add(1);
                    hog_hm.set(tok);
                    let w_t = w_hm.clone();
                    let wc_t = wc_hm.clone();
                    let hp_t = hp_hm.clone();
                    let ch_t = ch_hm.clone();
                    let hog_t = hog_hm.clone();
                    glib::timeout_add_local_once(Duration::from_millis(350), move || {
                        if hog_t.get() == tok
                            && ch_t.get()
                            && !wc_t.is_expanded()
                            && !w_t.morph_box.is_animating()
                            && !w_t.morph_box.is_banner_target()
                        {
                            hp_t.set(true);
                            wc_t.open_room(Room::Extras);
                        }
                    });
                } else if !over_clock && ch_hm.get() {
                    ch_hm.set(false);
                    hog_hm.set(hog_hm.get().wrapping_add(1));
                }
            });

            let wc_hl = win_ctrl.clone();
            let cal_hl = calendar_panel.clone();
            let hp_hl = hover_peek_active.clone();
            let ch_hl = clock_hovered.clone();
            let hog_hl = hover_open_gen.clone();
            let hcg_hl = hover_close_gen.clone();
            motion.connect_leave(move |_| {
                ch_hl.set(false);
                hog_hl.set(hog_hl.get().wrapping_add(1));
                if hp_hl.get()
                    && wc_hl.is_expanded()
                    && wc_hl.active_room() == Room::Extras
                    && !cal_hl.is_calendar_open()
                {
                    let tok = hcg_hl.get().wrapping_add(1);
                    hcg_hl.set(tok);
                    let wc_t = wc_hl.clone();
                    let cal_t = cal_hl.clone();
                    let hp_t = hp_hl.clone();
                    let hcg_t = hcg_hl.clone();
                    glib::timeout_add_local_once(Duration::from_millis(250), move || {
                        if hcg_t.get() == tok
                            && hp_t.get()
                            && wc_t.is_expanded()
                            && wc_t.active_room() == Room::Extras
                            && !cal_t.is_calendar_open()
                        {
                            hp_t.set(false);
                            wc_t.close();
                        }
                    });
                }
            });
            widgets.morph_box.add_controller(motion);
        }

        // Drag-and-drop directly onto the pill (files from file manager / downloads,
        // raw images dragged from browser pages, direct image URLs, or web links).
        let drop_target = gtk4::DropTarget::new(
            gtk4::glib::Type::INVALID,
            gtk4::gdk::DragAction::COPY,
        );
        drop_target.set_types(&[
            gtk4::gdk::FileList::static_type(),
            gtk4::gdk::Texture::static_type(),
            gtk4::glib::Type::STRING,
        ]);
        {
            let mb_enter = widgets.morph_box.clone();
            drop_target.connect_enter(move |_, _, _| {
                mb_enter.add_css_class("drag-over");
                gtk4::gdk::DragAction::COPY
            });
        }
        {
            let mb_leave = widgets.morph_box.clone();
            drop_target.connect_leave(move |_| {
                mb_leave.remove_css_class("drag-over");
            });
        }
        {
            let mb_drop = widgets.morph_box.clone();
            let dt_drop = drop_tray.clone();
            let wc_drop = win_ctrl.clone();
            let w_drop = widgets.clone();
            let ra_drop = rec_active.clone();
            let rs_drop = rec_secs.clone();
            let cd_drop = countdown.clone();
            drop_target.connect_drop(move |_, value, _, _| {
                mb_drop.remove_css_class("drag-over");
                let mut local_paths: Vec<String> = Vec::new();
                let mut web_url: Option<String> = None;

                // 1. Raw image pixels dragged straight out of a browser page / canvas
                if let Ok(tex) = value.get::<gtk4::gdk::Texture>() {
                    if let Some(save_path) = next_drop_cache_path("png") {
                        match tex.save_to_png(&save_path) {
                            Ok(()) => {
                                let p_str = save_path.to_string_lossy().into_owned();
                                let report = dt_drop.stage_paths(&[p_str]);
                                if report.added > 0 {
                                    wc_drop.open_room(Room::DropTray);
                                    show_ctx_pill_toast(
                                        &w_drop,
                                        &ra_drop,
                                        &rs_drop,
                                        &cd_drop,
                                        "󰋩",
                                        "Image held",
                                        Some("Saved from browser"),
                                        false,
                                    );
                                }
                                return true;
                            }
                            Err(_) => {
                                show_ctx_pill_toast(
                                    &w_drop,
                                    &ra_drop,
                                    &rs_drop,
                                    &cd_drop,
                                    "󰅙",
                                    "Could not save image",
                                    None,
                                    true,
                                );
                                return false;
                            }
                        }
                    }
                }

                // 2. Local files (file manager or browser downloads)
                if let Ok(file_list) = value.get::<gtk4::gdk::FileList>() {
                    for f in file_list.files() {
                        if let Some(p) = f.path() {
                            local_paths.push(p.to_string_lossy().into_owned());
                        } else {
                            let uri = f.uri().to_string();
                            if uri.starts_with("http://") || uri.starts_with("https://") {
                                web_url = Some(uri);
                            }
                        }
                    }
                } else if let Ok(raw) = value.get::<String>() {
                    for line in raw.lines() {
                        let s = line.trim();
                        if s.is_empty() || s.starts_with('#') {
                            continue;
                        }
                        if let Some(rest) = s.strip_prefix("file://") {
                            let decoded = percent_decode_path(rest);
                            local_paths.push(decoded);
                        } else if s.starts_with("http://") || s.starts_with("https://") {
                            web_url = Some(s.to_string());
                        } else if std::path::Path::new(s).exists() {
                            local_paths.push(s.to_string());
                        }
                    }
                }

                if !local_paths.is_empty() {
                    let report = dt_drop.stage_paths(&local_paths);
                    if report.added > 0 {
                        wc_drop.open_room(Room::DropTray);
                        show_ctx_pill_toast(
                            &w_drop,
                            &ra_drop,
                            &rs_drop,
                            &cd_drop,
                            "󰏚",
                            "Held",
                            Some(&format!("{} file(s)", report.added)),
                            false,
                        );
                    }
                    return true;
                }

                // 3. Browser image URL -> download into cache and stage; plain web link -> copy URL
                if let Some(url) = web_url {
                    if let Some(ext) = image_url_extension(&url) {
                        if let Some(dest) = next_drop_cache_path(ext) {
                            show_ctx_pill_toast(
                                &w_drop,
                                &ra_drop,
                                &rs_drop,
                                &cd_drop,
                                "󰇚",
                                "Saving image…",
                                None,
                                false,
                            );
                            let (tx, rx) = async_channel::bounded::<Option<String>>(1);
                            let url_dl = url.clone();
                            let dest_dl = dest.clone();
                            std::thread::spawn(move || {
                                let ok = std::process::Command::new("curl")
                                    .args([
                                        "-fsSL",
                                        "--max-time",
                                        "15",
                                        "--max-filesize",
                                        "26214400",
                                        "-o",
                                    ])
                                    .arg(&dest_dl)
                                    .arg(&url_dl)
                                    .status()
                                    .is_ok_and(|s| s.success());
                                let out = if ok {
                                    Some(dest_dl.to_string_lossy().into_owned())
                                } else {
                                    let _ = std::fs::remove_file(&dest_dl);
                                    None
                                };
                                let _ = tx.send_blocking(out);
                            });
                            let dt_cb = dt_drop.clone();
                            let wc_cb = wc_drop.clone();
                            let w_cb = w_drop.clone();
                            let ra_cb = ra_drop.clone();
                            let rs_cb = rs_drop.clone();
                            let cd_cb = cd_drop.clone();
                            glib::spawn_future_local(async move {
                                if let Ok(maybe_path) = rx.recv().await {
                                    if let Some(p_str) = maybe_path {
                                        let report = dt_cb.stage_paths(&[p_str]);
                                        if report.added > 0 {
                                            wc_cb.open_room(Room::DropTray);
                                            show_ctx_pill_toast(
                                                &w_cb,
                                                &ra_cb,
                                                &rs_cb,
                                                &cd_cb,
                                                "󰋩",
                                                "Image held",
                                                None,
                                                false,
                                            );
                                        }
                                    } else {
                                        show_ctx_pill_toast(
                                            &w_cb,
                                            &ra_cb,
                                            &rs_cb,
                                            &cd_cb,
                                            "󰅙",
                                            "Download failed",
                                            None,
                                            true,
                                        );
                                    }
                                }
                            });
                            return true;
                        }
                    }

                    if let Some(display) = gtk4::gdk::Display::default() {
                        display.clipboard().set_text(&url);
                    }
                    show_ctx_pill_toast(
                        &w_drop,
                        &ra_drop,
                        &rs_drop,
                        &cd_drop,
                        "󰌷",
                        "Link copied",
                        None,
                        false,
                    );
                    return true;
                }

                false
            });
        }
        widgets.morph_box.add_controller(drop_target);
    }

    // Global key handler (entries run first in bubble phase and consume Escape).
    {
        let key_ctrl = EventControllerKey::new();
        let w = widgets.clone();
        let st = state.clone();
        let wc = win_ctrl.clone();
        let qp = q_panel.clone();
        let pl = player.clone();
        let cp_key = clipboard_panel.clone();
        let lp_key = launcher_panel.clone();
        let ac_key = action_center.clone();
        let playing_flag = is_mpd_playing.clone();
        let tx = cmd_tx.clone();
        key_ctrl.connect_key_pressed(move |_, keyval, _, mask| {
            if !wc.is_expanded() {
                return Propagation::Proceed;
            }

            if keyval == Key::Escape && mask.contains(ModifierType::ALT_MASK) {
                match wc.active_room() {
                    Room::Launcher if lp_key.go_back() => return Propagation::Stop,
                    Room::ActionCenter if ac_key.go_back() => return Propagation::Stop,
                    _ => {}
                }
            }

            let entry_focused = is_entry_focused(&w.window);
            let in_clip = matches!(
                wc.active_room(),
                Room::ClipboardText | Room::ClipboardImage
            );

            if in_clip {
                if cp_key.handle_key(keyval, mask, entry_focused) {
                    return Propagation::Stop;
                }
                return Propagation::Proceed;
            }
            if wc.active_room() == Room::Launcher {
                if lp_key.active_subpage().as_deref() == Some("power") {
                    match keyval {
                        Key::Left => {
                            lp_key.move_power_selection(-1);
                            return Propagation::Stop;
                        }
                        Key::Right => {
                            lp_key.move_power_selection(1);
                            return Propagation::Stop;
                        }
                        Key::Return | Key::KP_Enter => {
                            lp_key.activate_power_selected();
                            return Propagation::Stop;
                        }
                        _ => {}
                    }
                } else if lp_key.active_subpage().as_deref() == Some("theme") {
                    match keyval {
                        Key::Left => {
                            lp_key.move_theme_selection(-1);
                            return Propagation::Stop;
                        }
                        Key::Right => {
                            lp_key.move_theme_selection(1);
                            return Propagation::Stop;
                        }
                        Key::Return | Key::KP_Enter if !entry_focused => {
                            lp_key.activate_theme_selected();
                            return Propagation::Stop;
                        }
                        _ => {}
                    }
                } else if lp_key.active_subpage().as_deref() == Some("wallpaper") {
                    match keyval {
                        Key::Left => {
                            lp_key.move_wallpaper_selection(-1);
                            return Propagation::Stop;
                        }
                        Key::Right => {
                            lp_key.move_wallpaper_selection(1);
                            return Propagation::Stop;
                        }
                        Key::space => {
                            lp_key.toggle_wallpaper_preview();
                            return Propagation::Stop;
                        }
                        Key::Return | Key::KP_Enter => {
                            lp_key.activate_wallpaper_selected();
                            return Propagation::Stop;
                        }
                        _ => {}
                    }
                } else {
                    match keyval {
                        Key::Down => {
                            lp_key.move_selection(1);
                            return Propagation::Stop;
                        }
                        Key::Up => {
                            lp_key.move_selection(-1);
                            return Propagation::Stop;
                        }
                        Key::Return | Key::KP_Enter if !entry_focused => {
                            lp_key.activate_selected();
                            return Propagation::Stop;
                        }
                        _ => {}
                    }
                }
            }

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
                && wc.active_room() == Room::Music
                && !entry_focused
                && !mask.intersects(
                    ModifierType::CONTROL_MASK
                        | ModifierType::ALT_MASK
                        | ModifierType::SUPER_MASK,
                )
            {
                w.view_stack.set_visible_child_name("queue_page");
                qp.search_bar.grab_focus();
                qp.search_bar.set_text("");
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
        let lp_art = lyrics_panel.clone();
        let pill_art = widgets.island_pill.clone();
        let mb_art = widgets.morph_box.clone();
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
                            lp_art.set_cover_art(texture.as_ref());
                            mb_art.set_hero_texture(texture.as_ref());
                            let paintable = texture
                                .as_ref()
                                .map(|t| t.upcast_ref::<gtk4::gdk::Paintable>());
                            pill_art.set_music_art(paintable);
                        }
                    }
                }
            }
        });
    }
    // Live Island v2 clock (zero subprocesses, updates every 15s).
    {
        let pill_clk = widgets.island_pill.clone();
        let update_clk = move || {
            if let Ok(now) = glib::DateTime::now_local() {
                if let Ok(s) = now.format("%H:%M") {
                    pill_clk.set_clock(&s);
                }
            }
            glib::ControlFlow::Continue
        };
        let _ = update_clk();
        glib::timeout_add_seconds_local(15, update_clk);
    }
    // Live Island v2 Sway workspaces (event-driven — wakes only on switch).
    {
        let (ws_tx, ws_rx) = async_channel::bounded::<Vec<pill_data::WorkspaceInfo>>(8);
        let pill_ws = widgets.island_pill.clone();
        glib::spawn_future_local(async move {
            while let Ok(list) = ws_rx.recv().await {
                pill_ws.set_workspaces(&list);
            }
        });
        let _ = std::thread::Builder::new()
            .name("dynamusic-sway-ws".to_string())
            .stack_size(256 * 1024)
            .spawn(move || {
                use std::io::{BufRead, BufReader};
                if let Ok(initial) = pill_data::list_workspaces() {
                    let _ = ws_tx.send_blocking(initial);
                }
                loop {
                    let Ok(mut child) = std::process::Command::new("swaymsg")
                        .args(["-r", "-t", "subscribe", "-m", "[\"workspace\"]"])
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::piped())
                        .stderr(std::process::Stdio::null())
                        .spawn()
                    else {
                        std::thread::sleep(std::time::Duration::from_secs(5));
                        continue;
                    };
                    if let Some(stdout) = child.stdout.take() {
                        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                            if !line.is_empty() {
                                if let Ok(list) = pill_data::list_workspaces() {
                                    if ws_tx.send_blocking(list).is_err() {
                                        let _ = child.kill();
                                        return;
                                    }
                                }
                            }
                        }
                    }
                    let _ = child.wait();
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
            });
    }
    // Fast, zero-fork Wi-Fi icon updates via sysfs (every 2s, only on change)
    // alongside gentle battery refresh (every 30s; plug/unplug has its own event watcher).
    {
        let (stat_tx, stat_rx) = async_channel::bounded::<(
            Option<pill_data::BatteryInfo>,
            bool,
            Option<u8>,
            Option<i32>,
            Option<String>,
        )>(4);
        let pill_stat = widgets.island_pill.clone();
        let ac_stat = action_center.clone();
        glib::spawn_future_local(async move {
            while let Ok((bat, wifi_on, wifi_bars, wifi_dbm, wifi_ssid)) = stat_rx.recv().await {
                pill_stat.set_battery(bat);
                pill_stat.set_wifi_state(wifi_on, wifi_bars, wifi_dbm, wifi_ssid.as_deref());
                if wifi_on {
                    if let Some(bars) = wifi_bars {
                        ac_stat.set_wifi_signal(bars);
                    }
                }
            }
        });
        let _ = std::thread::Builder::new()
            .name("dynamusic-pill-status".to_string())
            .stack_size(256 * 1024)
            .spawn(move || {
                let mut tick = 0_u32;
                let mut last_wifi: Option<(bool, Option<u8>, Option<i32>, Option<String>)> = None;
                let mut last_bat: Option<Option<pill_data::BatteryInfo>> = None;
                let mut cached_ssid: Option<String> = None;
                loop {
                    let wifi_iface = read_wifi_operstate_iface();
                    let wifi_connected = wifi_iface.is_some();
                    let wifi_dbm = if wifi_connected {
                        system::read_wifi_signal_dbm()
                    } else {
                        None
                    };
                    let wifi_bars = wifi_dbm.map(system::wifi_bars_from_rssi);
                    let was_connected = last_wifi.as_ref().map(|w| w.0).unwrap_or(false);
                    if !wifi_connected {
                        cached_ssid = None;
                    } else if !was_connected || cached_ssid.is_none() || tick % 15 == 0 {
                        if let Some(iface) = wifi_iface.as_deref() {
                            cached_ssid = system::read_wifi_ssid(iface);
                        }
                    }
                    let refresh_bat = tick == 0 || tick % 15 == 0;
                    let bat = if refresh_bat {
                        pill_data::read_battery()
                    } else {
                        last_bat.clone().flatten()
                    };
                    let wifi_now = (wifi_connected, wifi_bars, wifi_dbm, cached_ssid.clone());
                    let wifi_changed = last_wifi != Some(wifi_now.clone());
                    let bat_changed = refresh_bat && last_bat.as_ref() != Some(&bat);
                    if wifi_changed || bat_changed {
                        last_wifi = Some(wifi_now);
                        if refresh_bat {
                            last_bat = Some(bat.clone());
                        }
                        if stat_tx
                            .send_blocking((
                                bat,
                                wifi_connected,
                                wifi_bars,
                                wifi_dbm,
                                cached_ssid.clone(),
                            ))
                            .is_err()
                        {
                            return;
                        }
                    }
                    tick = tick.wrapping_add(1);
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
            });
    }
    // Instant event-driven battery updates (plug/unplug & charge changes) with 0% idle CPU.
    {
        let (bat_tx, bat_rx) = async_channel::bounded::<Option<pill_data::BatteryInfo>>(4);
        let pill_bat = widgets.island_pill.clone();
        glib::spawn_future_local(async move {
            while let Ok(bat) = bat_rx.recv().await {
                pill_bat.set_battery(bat);
            }
        });
        let _ = std::thread::Builder::new()
            .name("dynamusic-bat-udev".to_string())
            .stack_size(256 * 1024)
            .spawn(move || {
                use std::io::{BufRead, BufReader};
                loop {
                    let mut child = match std::process::Command::new("udevadm")
                        .args(["monitor", "--udev", "--subsystem-match=power_supply"])
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::piped())
                        .stderr(std::process::Stdio::null())
                        .spawn()
                    {
                        Ok(c) => c,
                        Err(_) => return,
                    };
                    if let Some(stdout) = child.stdout.take() {
                        let reader = BufReader::new(stdout);
                        for line in reader.lines().map_while(Result::ok) {
                            if line.contains("power_supply") && line.contains("change") {
                                if bat_tx.send_blocking(pill_data::read_battery()).is_err() {
                                    let _ = child.kill();
                                    return;
                                }
                                // Brief follow-up read so BAT0/status catches up with AC0/online.
                                std::thread::sleep(std::time::Duration::from_millis(200));
                                if bat_tx.send_blocking(pill_data::read_battery()).is_err() {
                                    let _ = child.kill();
                                    return;
                                }
                            }
                        }
                    }
                    let _ = child.wait();
                    std::thread::sleep(std::time::Duration::from_secs(2));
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
                if let IpcCommand::PolkitPrompt {
                    message,
                    action_id,
                    error,
                } = cmd
                {
                    let (pk_tx, pk_rx) =
                        std::sync::mpsc::sync_channel::<polkit_view::PolkitReply>(1);
                    ctx_ipc.polkit_panel.show_prompt(
                        &message,
                        action_id.as_deref(),
                        error.as_deref(),
                        Some(pk_tx),
                    );
                    ctx_ipc.win_ctrl.open_room_sized(Room::Polkit, Some((430, 286)));
                    std::thread::spawn(move || {
                        let resp = match pk_rx.recv_timeout(Duration::from_secs(115)) {
                            Ok(polkit_view::PolkitReply::Password(pw)) => IpcResponse {
                                ok: true,
                                message: Some(pw),
                                data: None,
                            },
                            _ => IpcResponse {
                                ok: false,
                                message: None,
                                data: None,
                            },
                        };
                        let _ = reply.send(resp);
                    });
                } else {
                    let resp = handle_ipc_command(&ctx_ipc, cmd);
                    let _ = reply.send(resp);
                }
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
    ipc::start_socket_server(listener, ipc_tx);
    ipc::start_signal_watcher(sig_tx);

    // Sway input region fix.
    let initial_window = widgets.window;
    let initial_strut = widgets.strut_window;
    glib::timeout_add_local_once(Duration::from_millis(300), move || {
        initial_strut.present();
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

fn redraw_all_drawing_areas(root: &impl IsA<gtk4::Widget>) {
    fn walk(w: &gtk4::Widget) {
        if w.is::<gtk4::DrawingArea>() {
            w.queue_draw();
        }
        let mut child = w.first_child();
        while let Some(c) = child {
            walk(&c);
            child = c.next_sibling();
        }
    }
    walk(root.as_ref());
}

fn percent_decode_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn image_url_extension(url: &str) -> Option<&'static str> {
    let without_frag = url.split('#').next().unwrap_or(url);
    let clean = without_frag.split('?').next().unwrap_or(without_frag);
    let lower = clean.to_ascii_lowercase();
    for (suffix, ext) in [
        (".png", "png"),
        (".jpg", "jpg"),
        (".jpeg", "jpg"),
        (".webp", "webp"),
        (".gif", "gif"),
        (".avif", "avif"),
    ] {
        if lower.ends_with(suffix) {
            return Some(ext);
        }
    }
    None
}

fn next_drop_cache_path(ext: &str) -> Option<std::path::PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let dir = std::path::PathBuf::from(home).join(".cache/dynamusic/drops");
    std::fs::create_dir_all(&dir).ok()?;
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    Some(dir.join(format!("drop-{ms}.{ext}")))
}

/// Zero-fork Wi-Fi link check via sysfs (`operstate == "up"`).
fn read_wifi_operstate_iface() -> Option<String> {
    if let Ok(state) = std::fs::read_to_string("/sys/class/net/wlan0/operstate") {
        if state.trim() == "up" {
            return Some("wlan0".to_string());
        }
    }
    let entries = std::fs::read_dir("/sys/class/net").ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with("wl") || name_str == "wlan0" {
            continue;
        }
        if let Ok(state) = std::fs::read_to_string(entry.path().join("operstate")) {
            if state.trim() == "up" {
                return Some(name_str.to_string());
            }
        }
    }
    None
}

/// Fast single-hop OSD volume/brightness step executed off the UI thread.
fn run_osd_step(action: ipc::OsdStepAction) -> Option<(island_pill::OsdKind, u8, bool)> {
    use ipc::OsdStepAction;
    use std::process::{Command, Stdio};
    match action {
        OsdStepAction::VolUp | OsdStepAction::VolDown | OsdStepAction::VolMute => {
            let args: &[&str] = match action {
                OsdStepAction::VolUp => &["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", "5%+"],
                OsdStepAction::VolDown => &["set-volume", "@DEFAULT_AUDIO_SINK@", "5%-"],
                OsdStepAction::VolMute => &["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"],
                _ => unreachable!(),
            };
            let _ = Command::new("wpctl")
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let out = Command::new("wpctl")
                .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .ok()?;
            let s = String::from_utf8_lossy(&out.stdout);
            let muted = s.contains("[MUTED]");
            let val: f64 = s
                .split_whitespace()
                .nth(1)
                .and_then(|v| v.parse().ok())
                .unwrap_or(0.0);
            let pct = (val * 100.0 + 0.5).clamp(0.0, 100.0) as u8;
            Some((island_pill::OsdKind::Volume, pct, muted))
        }
        OsdStepAction::MicMute => {
            let _ = Command::new("wpctl")
                .args(["set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            None
        }
        OsdStepAction::BriUp | OsdStepAction::BriDown => {
            let step = if action == OsdStepAction::BriUp {
                "5%+"
            } else {
                "5%-"
            };
            let _ = Command::new("brightnessctl")
                .args(["-q", "set", step])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let pct = read_backlight_pct()?;
            Some((island_pill::OsdKind::Brightness, pct, false))
        }
    }
}

/// Zero-fork backlight percentage read from sysfs.
fn read_backlight_pct() -> Option<u8> {
    let entries = std::fs::read_dir("/sys/class/backlight").ok()?;
    for entry in entries.flatten() {
        let dir = entry.path();
        let cur: f64 = std::fs::read_to_string(dir.join("brightness"))
            .ok()?
            .trim()
            .parse()
            .ok()?;
        let max: f64 = std::fs::read_to_string(dir.join("max_brightness"))
            .ok()?
            .trim()
            .parse()
            .ok()?;
        if max > 0.0 {
            return Some(((cur / max) * 100.0 + 0.5).clamp(0.0, 100.0) as u8);
        }
    }
    None
}

/// Play a gentle alarm chime off the UI thread when a countdown timer finishes.
fn play_timer_chime() {
    std::thread::spawn(|| {
        use std::process::{Command, Stdio};
        let sound = "/usr/share/sounds/freedesktop/stereo/alarm-clock-elapsed.oga";
        let ok = Command::new("pw-play")
            .arg(sound)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            let ok2 = Command::new("paplay")
                .arg(sound)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if !ok2 {
                let _ = Command::new("canberra-gtk-play")
                    .args(["-i", "alarm-clock-elapsed"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    });
}
