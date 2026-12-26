pub use crate::mpd_client::MpdState;

use gtk4::prelude::*;
use gtk4::{ApplicationWindow, GestureClick, Label, PropagationPhase, Stack};
use gtk4_layer_shell::{Edge, KeyboardMode, LayerShell};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

const DEFAULT_NUM_BARS: usize = 8;
const RESTING_DOT_PX: f64 = 3.5;
const DEFAULT_VISUALIZER_ALPHA: f64 = 0.50;
const DEFAULT_VOLUME: f64 = 50.0;
const DEFAULT_CAIRO_TOTAL: f64 = 100.0;

const REANCHOR_DELAY: Duration = Duration::from_millis(16);
const CONTENT_REVEAL_DELAY: Duration = Duration::from_millis(50);
const MINI_REVEAL_DELAY: Duration = Duration::from_millis(70);
const OPEN_ANIM_DURATION: Duration = Duration::from_millis(300);
const CLOSE_ANIM_DURATION: Duration = Duration::from_millis(260);

const MINI_PREP_CLASSES: [&str; 2] = ["show-mini-prep", "collapse-prep"];
const ALL_MINI_CLASSES: [&str; 3] = ["hide-mini", "show-mini-prep", "collapse-prep"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Room {
    #[default]
    Music,
    DropTray,
    ActionCenter,
    ClipboardText,
    ClipboardImage,
    Launcher,
    Notifications,
    Extras,
    Polkit,
}

impl Room {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "music" => Some(Self::Music),
            "drop_tray" => Some(Self::DropTray),
            "action_center" => Some(Self::ActionCenter),
            "clipboard_text" | "clip-text" => Some(Self::ClipboardText),
            "clipboard_image" | "clip-image" => Some(Self::ClipboardImage),
            "launcher" | "command" | "power" | "timer" | "weather" | "battery" | "theme"
            | "calc" | "convert" => Some(Self::Launcher),
            "notifications" => Some(Self::Notifications),
            "extras" | "calendar" => Some(Self::Extras),
            "polkit" => Some(Self::Polkit),
            _ => None,
        }
    }

    pub fn as_name(&self) -> &'static str {
        match self {
            Self::Music => "music",
            Self::DropTray => "drop_tray",
            Self::ActionCenter => "action_center",
            Self::ClipboardText => "clipboard_text",
            Self::ClipboardImage => "clipboard_image",
            Self::Launcher => "launcher",
            Self::Notifications => "notifications",
            Self::Extras => "extras",
            Self::Polkit => "polkit",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WindowMode {
    #[default]
    Collapsed,
    Overlay,
    Floating,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransitionState {
    pub mode: WindowMode,
    pub active_room: Room,
    pub visible: bool,
    pub opened_while_hidden: bool,
    pub anim_gen: u64,
    pub is_animating: bool,
}

impl Default for TransitionState {
    fn default() -> Self {
        Self {
            mode: WindowMode::Collapsed,
            active_room: Room::Music,
            visible: true,
            opened_while_hidden: false,
            anim_gen: 0,
            is_animating: false,
        }
    }
}

impl TransitionState {
    pub fn begin_open(&mut self, room: Room, target_mode: WindowMode) -> u64 {
        self.anim_gen = self.anim_gen.wrapping_add(1);
        self.is_animating = true;
        if !self.visible {
            self.opened_while_hidden = true;
            self.visible = true;
        }
        self.active_room = room;
        self.mode = target_mode;
        self.anim_gen
    }

    pub fn begin_close(&mut self) -> Option<u64> {
        if self.mode == WindowMode::Collapsed {
            return None;
        }
        self.anim_gen = self.anim_gen.wrapping_add(1);
        self.mode = WindowMode::Collapsed;
        self.is_animating = true;
        Some(self.anim_gen)
    }

    pub fn toggle_visibility(&mut self) -> (bool, u64) {
        self.anim_gen = self.anim_gen.wrapping_add(1);
        self.is_animating = false;
        self.opened_while_hidden = false;
        self.visible = !self.visible;
        if !self.visible {
            self.mode = WindowMode::Collapsed;
        }
        (self.visible, self.anim_gen)
    }

    pub fn finish_anim(&mut self, token: u64) -> bool {
        if token != self.anim_gen {
            return false;
        }
        self.is_animating = false;
        if self.mode == WindowMode::Collapsed && self.opened_while_hidden {
            self.opened_while_hidden = false;
            self.visible = false;
        }
        true
    }

    pub fn target_mode_for(room: Room) -> WindowMode {
        match room {
            Room::Music
            | Room::DropTray
            | Room::ActionCenter
            | Room::ClipboardText
            | Room::ClipboardImage
            | Room::Launcher
            | Room::Notifications
            | Room::Extras
            | Room::Polkit => WindowMode::Overlay,
        }
    }

    pub fn keyboard_mode_for(mode: WindowMode) -> KeyboardMode {
        match mode {
            WindowMode::Overlay => KeyboardMode::Exclusive,
            WindowMode::Floating => KeyboardMode::OnDemand,
            WindowMode::Collapsed => KeyboardMode::None,
        }
    }

    pub fn is_expanded(&self) -> bool {
        self.mode != WindowMode::Collapsed
    }
}

pub struct AppState {
    pub visualizer_current: RefCell<Vec<f64>>,
    pub visualizer_alpha: Cell<f64>,
    pub current_volume: Cell<f64>,
    pub visual_volume: Cell<f64>,
    pub last_unmuted_volume: Cell<f64>,
    pub volume_alpha: Cell<f64>,
    pub volume_timer: Cell<f64>,
    pub current_mpd_state: Cell<MpdState>,
    pub current_playing_file: RefCell<String>,
    pub last_seek_time: Cell<f64>,
    pub cairo_current: Cell<f64>,
    pub cairo_total: Cell<f64>,
    pub cairo_dragging: Cell<bool>,
    pub cairo_visual_curr: Cell<f64>,
    pub cairo_pill_stretch: Cell<f64>,
    pub cairo_manual_seek: Cell<bool>,
    pub cairo_rewind_speed: Cell<f64>,
    pub cairo_anim_phase: Cell<f64>,
    pub cairo_anim_amp: Cell<f64>,
    pub anim_playing: Cell<bool>,
    pub transition: RefCell<TransitionState>,
}

impl AppState {
    pub fn new(num_bars: usize) -> Self {
        Self {
            visualizer_current: RefCell::new(vec![RESTING_DOT_PX; num_bars.max(1)]),
            visualizer_alpha: Cell::new(DEFAULT_VISUALIZER_ALPHA),
            current_volume: Cell::new(DEFAULT_VOLUME),
            visual_volume: Cell::new(DEFAULT_VOLUME),
            last_unmuted_volume: Cell::new(DEFAULT_VOLUME),
            volume_alpha: Cell::new(0.0),
            volume_timer: Cell::new(0.0),
            current_mpd_state: Cell::new(MpdState::Stopped),
            current_playing_file: RefCell::new(String::new()),
            last_seek_time: Cell::new(0.0),
            cairo_current: Cell::new(0.0),
            cairo_total: Cell::new(DEFAULT_CAIRO_TOTAL),
            cairo_dragging: Cell::new(false),
            cairo_visual_curr: Cell::new(0.0),
            cairo_pill_stretch: Cell::new(0.0),
            cairo_manual_seek: Cell::new(false),
            cairo_rewind_speed: Cell::new(0.0),
            cairo_anim_phase: Cell::new(0.0),
            cairo_anim_amp: Cell::new(0.0),
            anim_playing: Cell::new(false),
            transition: RefCell::new(TransitionState::default()),
        }
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new(DEFAULT_NUM_BARS)
    }
}

#[derive(Clone)]
pub struct WindowController {
    state: Rc<AppState>,
    window: ApplicationWindow,
    bg_catcher: gtk4::Box,
    morph_box: gtk4::Box,
    main_container: gtk4::Box,
    idle_view: Label,
    playing_view: gtk4::Box,
    paused_view: gtk4::Box,
    room_stack: Stack,
    close_gesture: GestureClick,
    on_change: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
}

impl WindowController {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        state: Rc<AppState>,
        window: ApplicationWindow,
        bg_catcher: gtk4::Box,
        morph_box: gtk4::Box,
        main_container: gtk4::Box,
        idle_view: Label,
        playing_view: gtk4::Box,
        paused_view: gtk4::Box,
        room_stack: Stack,
    ) -> Self {
        let close_gesture = GestureClick::new();
        close_gesture.set_button(1);
        close_gesture.set_propagation_phase(PropagationPhase::None);

        let controller = Self {
            state,
            window,
            bg_catcher,
            morph_box,
            main_container,
            idle_view,
            playing_view,
            paused_view,
            room_stack,
            close_gesture,
            on_change: Rc::new(RefCell::new(None)),
        };

        let c_close = controller.clone();
        let ignore_box = controller.morph_box.clone();
        controller
            .close_gesture
            .connect_released(move |gesture, _, x, y| {
                if c_close.state.transition.borrow().mode != WindowMode::Overlay {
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
                c_close.close();
            });
        controller
            .bg_catcher
            .add_controller(controller.close_gesture.clone());

        controller
    }

    pub fn set_on_change(&self, cb: impl Fn() + 'static) {
        *self.on_change.borrow_mut() = Some(Rc::new(cb));
    }

    pub fn mode(&self) -> WindowMode {
        self.state.transition.borrow().mode
    }

    pub fn active_room(&self) -> Room {
        self.state.transition.borrow().active_room
    }

    pub fn is_visible(&self) -> bool {
        self.state.transition.borrow().visible
    }

    pub fn is_expanded(&self) -> bool {
        self.state.transition.borrow().is_expanded()
    }

    pub fn open_room(&self, room: Room) {
        let target_mode = TransitionState::target_mode_for(room);
        let (prev_mode, was_visible, was_animating, token) = {
            let mut ts = self.state.transition.borrow_mut();
            let prev_mode = ts.mode;
            let was_visible = ts.visible;
            let was_animating = ts.is_animating;
            let token = ts.begin_open(room, target_mode);
            (prev_mode, was_visible, was_animating, token)
        };

        self.window
            .set_keyboard_mode(TransitionState::keyboard_mode_for(target_mode));
        self.set_bg_close_enabled(target_mode == WindowMode::Overlay);
        self.bg_catcher.set_visible(true);
        self.morph_box.remove_css_class("music-playing");
        self.main_container.set_can_target(true);
        if room == Room::DropTray {
            self.morph_box.add_css_class("floating-mode");
            self.main_container.add_css_class("floating-mode");
        } else {
            self.morph_box.remove_css_class("floating-mode");
            self.main_container.remove_css_class("floating-mode");
        }
        if matches!(room, Room::ClipboardText | Room::ClipboardImage) {
            self.morph_box.add_css_class("clipboard-mode");
            self.main_container.add_css_class("clipboard-mode");
        } else {
            self.morph_box.remove_css_class("clipboard-mode");
            self.main_container.remove_css_class("clipboard-mode");
        }
        if room == Room::ActionCenter {
            self.morph_box.add_css_class("compact-card-mode");
            self.main_container.add_css_class("compact-card-mode");
        } else {
            for cls in crate::action_center::ACTION_CENTER_MODE_CLASSES {
                self.morph_box.remove_css_class(cls);
                self.main_container.remove_css_class(cls);
            }
        }
        if room == Room::Launcher {
            self.morph_box.add_css_class("launcher-card-mode");
            self.main_container.add_css_class("launcher-card-mode");
        } else {
            for cls in crate::launcher_view::LAUNCHER_MODE_CLASSES {
                self.morph_box.remove_css_class(cls);
                self.main_container.remove_css_class(cls);
            }
        }
        if room == Room::Extras {
            self.morph_box.add_css_class("peek-card-mode");
            self.main_container.add_css_class("peek-card-mode");
        } else {
            self.morph_box.remove_css_class("peek-card-mode");
            self.main_container.remove_css_class("peek-card-mode");
            self.morph_box.remove_css_class("calendar-card-mode");
            self.main_container.remove_css_class("calendar-card-mode");
        }
        if room == Room::Polkit {
            self.morph_box.add_css_class("polkit-card-mode");
            self.main_container.add_css_class("polkit-card-mode");
        } else {
            self.morph_box.remove_css_class("polkit-card-mode");
            self.main_container.remove_css_class("polkit-card-mode");
        }
        if room == Room::Music {
            self.morph_box.add_css_class("music-card-mode");
            self.main_container.add_css_class("music-card-mode");
        } else {
            self.morph_box.remove_css_class("music-card-mode");
            self.main_container.remove_css_class("music-card-mode");
        }
        self.show_room(room);
        self.hide_mini_views();

        if prev_mode == target_mode && was_visible && !was_animating {
            self.morph_box.add_css_class("expanded");
            self.main_container.remove_css_class("ui-hide");
            self.window.present();
            self.state.transition.borrow_mut().finish_anim(token);
            self.notify_change();
            return;
        }

        if prev_mode != WindowMode::Collapsed
            && prev_mode != target_mode
            && was_visible
            && !was_animating
        {
            self.morph_box.add_css_class("expanded");
            self.main_container.remove_css_class("ui-hide");

            self.window.set_visible(false);
            apply_anchors(&self.window, target_mode);
            let ctrl = self.clone();
            gtk4::glib::idle_add_local_once(move || {
                if ctrl.state.transition.borrow().anim_gen != token {
                    return;
                }
                ctrl.window.queue_allocate();
                ctrl.window.set_visible(true);
                ctrl.window.present();
                let finished = ctrl.state.transition.borrow_mut().finish_anim(token);
                if finished {
                    ctrl.notify_change();
                }
            });
            self.notify_change();
            return;
        }

        if was_visible {
            self.window.present();
        }

        let ctrl = self.clone();
        gtk4::glib::timeout_add_local_once(REANCHOR_DELAY, move || {
            if ctrl.state.transition.borrow().anim_gen != token {
                return;
            }
            ctrl.window.set_visible(false);
            apply_anchors(&ctrl.window, target_mode);

            let ctrl_idle = ctrl.clone();
            gtk4::glib::idle_add_local_once(move || {
                if ctrl_idle.state.transition.borrow().anim_gen != token {
                    return;
                }
                ctrl_idle.window.queue_allocate();
                ctrl_idle.window.set_visible(true);
                ctrl_idle.morph_box.add_css_class("expanded");
                ctrl_idle.window.present();

                let ctrl_reveal = ctrl_idle.clone();
                gtk4::glib::timeout_add_local_once(CONTENT_REVEAL_DELAY, move || {
                    if ctrl_reveal.state.transition.borrow().anim_gen != token {
                        return;
                    }
                    ctrl_reveal.main_container.remove_css_class("ui-hide");
                });

                let ctrl_done = ctrl_idle.clone();
                gtk4::glib::timeout_add_local_once(OPEN_ANIM_DURATION, move || {
                    let finished = ctrl_done.state.transition.borrow_mut().finish_anim(token);
                    if finished {
                        ctrl_done.notify_change();
                    }
                });
            });
        });
        self.notify_change();
    }

    pub fn close(&self) {
        self.window
            .set_keyboard_mode(TransitionState::keyboard_mode_for(WindowMode::Collapsed));
        self.set_bg_close_enabled(false);

        let maybe_token = self.state.transition.borrow_mut().begin_close();
        let token = match maybe_token {
            Some(token) => token,
            None => {
                let (visible, is_animating) = {
                    let ts = self.state.transition.borrow();
                    (ts.visible, ts.is_animating)
                };
                if !is_animating {
                    if let Some(target_vis) =
                        post_close_visibility_action(!visible, self.window.is_visible())
                    {
                        if target_vis {
                            apply_anchors(&self.window, WindowMode::Collapsed);
                            self.window.queue_allocate();
                        }
                        self.window.set_visible(target_vis);
                    }
                }
                return;
            }
        };

        self.prep_mini_views_for_reveal();
        self.morph_box.remove_css_class("expanded");
        self.main_container.add_css_class("ui-hide");
        self.main_container.set_can_target(false);
        if self.state.current_mpd_state.get() != MpdState::Stopped {
            self.morph_box.add_css_class("music-playing");
        }

        let ctrl_mini = self.clone();
        gtk4::glib::timeout_add_local_once(MINI_REVEAL_DELAY, move || {
            if ctrl_mini.state.transition.borrow().anim_gen != token {
                return;
            }
            ctrl_mini.remove_mini_class("show-mini-prep");
        });

        let ctrl_done = self.clone();
        gtk4::glib::timeout_add_local_once(CLOSE_ANIM_DURATION, move || {
            let (finished, should_hide) = {
                let mut ts = ctrl_done.state.transition.borrow_mut();
                let finished = ts.finish_anim(token);
                (finished, finished && !ts.visible)
            };
            if !finished {
                return;
            }
            apply_anchors(&ctrl_done.window, WindowMode::Collapsed);
            ctrl_done.morph_box.remove_css_class("floating-mode");
            ctrl_done.main_container.remove_css_class("floating-mode");
            ctrl_done.morph_box.remove_css_class("clipboard-mode");
            ctrl_done.main_container.remove_css_class("clipboard-mode");
            for cls in crate::action_center::ACTION_CENTER_MODE_CLASSES {
                ctrl_done.morph_box.remove_css_class(cls);
                ctrl_done.main_container.remove_css_class(cls);
            }
            ctrl_done.morph_box.remove_css_class("peek-card-mode");
            ctrl_done.main_container.remove_css_class("peek-card-mode");
            ctrl_done.morph_box.remove_css_class("calendar-card-mode");
            ctrl_done.main_container.remove_css_class("calendar-card-mode");
            for cls in crate::launcher_view::LAUNCHER_MODE_CLASSES {
                ctrl_done.morph_box.remove_css_class(cls);
                ctrl_done.main_container.remove_css_class(cls);
            }
            ctrl_done.morph_box.remove_css_class("music-card-mode");
            ctrl_done.main_container.remove_css_class("music-card-mode");
            ctrl_done
                .window
                .set_keyboard_mode(TransitionState::keyboard_mode_for(WindowMode::Collapsed));
            if let Some(target_vis) =
                post_close_visibility_action(should_hide, ctrl_done.window.is_visible())
            {
                if target_vis {
                    ctrl_done.window.queue_allocate();
                }
                ctrl_done.window.set_visible(target_vis);
            }
            ctrl_done.notify_change();
        });
        self.notify_change();
    }

    pub fn toggle(&self, room: Room) {
        let should_open = {
            let ts = self.state.transition.borrow();
            !ts.visible || ts.mode == WindowMode::Collapsed || ts.active_room != room
        };
        if should_open {
            self.open_room(room);
        } else {
            self.close();
        }
    }

    pub fn toggle_visibility(&self) {
        let (new_visible, _token) = self.state.transition.borrow_mut().toggle_visibility();
        self.window
            .set_keyboard_mode(TransitionState::keyboard_mode_for(WindowMode::Collapsed));
        self.set_bg_close_enabled(false);
        apply_anchors(&self.window, WindowMode::Collapsed);

        if !new_visible {
            self.morph_box.remove_css_class("expanded");
            self.morph_box.remove_css_class("floating-mode");
            self.main_container.remove_css_class("floating-mode");
            self.morph_box.remove_css_class("clipboard-mode");
            self.main_container.remove_css_class("clipboard-mode");
            self.main_container.add_css_class("ui-hide");
            self.main_container.set_can_target(false);
            if self.state.current_mpd_state.get() != MpdState::Stopped {
                self.morph_box.add_css_class("music-playing");
            }
            self.clear_mini_classes();
            self.window.set_visible(false);
        } else {
            self.bg_catcher.set_visible(true);
            self.window.set_visible(true);
            self.window.present();
        }
        self.notify_change();
    }

    fn show_room(&self, room: Room) {
        let name = match room {
            Room::ClipboardImage => Room::ClipboardText.as_name(),
            other => other.as_name(),
        };
        if self.room_stack.child_by_name(name).is_some() {
            self.room_stack.set_visible_child_name(name);
        }
    }

    fn set_bg_close_enabled(&self, enabled: bool) {
        // Keep bg_catcher itself visible because morph_box is a descendant;
        // toggle only the click-outside gesture propagation phase.
        self.close_gesture.set_propagation_phase(if enabled {
            PropagationPhase::Bubble
        } else {
            PropagationPhase::None
        });
    }

    fn hide_mini_views(&self) {
        for class in MINI_PREP_CLASSES {
            self.remove_mini_class(class);
        }
        self.add_mini_class("hide-mini");
    }

    fn prep_mini_views_for_reveal(&self) {
        self.remove_mini_class("hide-mini");
        self.remove_mini_class("collapse-prep");
        self.add_mini_class("show-mini-prep");
    }

    fn clear_mini_classes(&self) {
        for class in ALL_MINI_CLASSES {
            self.remove_mini_class(class);
        }
    }

    fn add_mini_class(&self, class: &str) {
        self.idle_view.add_css_class(class);
        self.playing_view.add_css_class(class);
        self.paused_view.add_css_class(class);
    }

    fn remove_mini_class(&self, class: &str) {
        self.idle_view.remove_css_class(class);
        self.playing_view.remove_css_class(class);
        self.paused_view.remove_css_class(class);
    }

    fn notify_change(&self) {
        let cb = self.on_change.borrow().clone();
        if let Some(cb) = cb {
            cb();
        }
    }
}

fn apply_anchors(window: &ApplicationWindow, mode: WindowMode) {
    let fill = matches!(mode, WindowMode::Overlay);
    window.set_anchor(Edge::Top, true);
    window.set_anchor(Edge::Bottom, fill);
    window.set_anchor(Edge::Left, fill);
    window.set_anchor(Edge::Right, fill);
}

fn post_close_visibility_action(should_hide: bool, is_currently_visible: bool) -> Option<bool> {
    if should_hide {
        Some(false)
    } else if !is_currently_visible {
        Some(true)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_room_target_modes() {
        assert_eq!(
            TransitionState::target_mode_for(Room::DropTray),
            WindowMode::Overlay
        );
        assert_eq!(
            TransitionState::target_mode_for(Room::Music),
            WindowMode::Overlay
        );
        assert_eq!(
            TransitionState::target_mode_for(Room::ClipboardImage),
            WindowMode::Overlay
        );
    }

    #[test]
    fn test_stale_timer_token_ignored_after_rapid_toggle() {
        let mut ts = TransitionState::default();
        let t1 = ts.begin_open(Room::Music, WindowMode::Overlay);
        let t2 = ts.begin_close().unwrap();
        assert!(!ts.finish_anim(t1)); // stale open timer must not clear state
        assert!(ts.is_animating);
        assert!(ts.finish_anim(t2));
        assert!(!ts.is_animating);
    }

    #[test]
    fn test_toggle_visibility_cancels_animation_and_resets_mode() {
        let mut ts = TransitionState::default();
        let t_open = ts.begin_open(Room::Music, WindowMode::Overlay);
        let (vis, t_hide) = ts.toggle_visibility();
        assert!(!vis);
        assert_eq!(ts.mode, WindowMode::Collapsed);
        assert!(!ts.is_animating);
        assert!(!ts.finish_anim(t_open));
        assert_ne!(t_open, t_hide);
    }

    #[test]
    fn test_open_while_hidden_restores_hidden_flag() {
        let mut ts = TransitionState::default();
        ts.visible = false;
        let _ = ts.begin_open(Room::Music, WindowMode::Overlay);
        assert!(ts.opened_while_hidden);
        assert!(ts.visible);
    }

    #[test]
    fn test_room_name_round_trip() {
        let rooms = [
            Room::Music,
            Room::DropTray,
            Room::ActionCenter,
            Room::ClipboardText,
            Room::ClipboardImage,
            Room::Launcher,
            Room::Notifications,
            Room::Extras,
        ];
        for room in rooms {
            assert_eq!(Room::from_name(room.as_name()), Some(room));
        }
        assert_eq!(Room::from_name("unknown"), None);
        assert_eq!(Room::from_name(""), None);
    }

    #[test]
    fn test_keyboard_modes() {
        assert_eq!(
            TransitionState::keyboard_mode_for(WindowMode::Overlay),
            KeyboardMode::Exclusive
        );
        assert_eq!(
            TransitionState::keyboard_mode_for(WindowMode::Floating),
            KeyboardMode::OnDemand
        );
        assert_eq!(
            TransitionState::keyboard_mode_for(WindowMode::Collapsed),
            KeyboardMode::None
        );
    }

    #[test]
    fn test_begin_close_none_when_collapsed_and_restores_hidden_on_finish() {
        let mut ts = TransitionState::default();
        assert_eq!(ts.begin_close(), None);

        ts.visible = false;
        let t_open = ts.begin_open(Room::Music, WindowMode::Overlay);
        assert!(ts.opened_while_hidden);
        assert!(ts.visible);

        // Switching directly between Overlay and Floating preserves opened_while_hidden.
        let t_switch = ts.begin_open(Room::DropTray, WindowMode::Floating);
        assert_ne!(t_open, t_switch);
        assert!(ts.opened_while_hidden);
        assert!(ts.finish_anim(t_switch));
        assert!(ts.opened_while_hidden);
        assert!(ts.visible);

        // Closing after opening while hidden restores visible = false on completion.
        let t_close = ts.begin_close().unwrap();
        assert_eq!(ts.mode, WindowMode::Collapsed);
        assert!(ts.opened_while_hidden);
        assert!(ts.visible);
        assert!(ts.finish_anim(t_close));
        assert!(!ts.opened_while_hidden);
        assert!(!ts.visible);
        assert!(!ts.is_animating);
    }

    #[test]
    fn test_app_state_sizes_visualizer_bars() {
        let s12 = AppState::new(12);
        assert_eq!(s12.visualizer_current.borrow().len(), 12);
        assert_eq!(s12.current_mpd_state.get(), MpdState::Stopped);
        assert_eq!(s12.transition.borrow().mode, WindowMode::Collapsed);

        let s0 = AppState::new(0);
        assert_eq!(s0.visualizer_current.borrow().len(), 1);
    }

    #[test]
    fn test_post_close_visibility_action() {
        assert_eq!(post_close_visibility_action(true, true), Some(false));
        assert_eq!(post_close_visibility_action(true, false), Some(false));
        assert_eq!(post_close_visibility_action(false, false), Some(true));
        assert_eq!(post_close_visibility_action(false, true), None);
    }
}
