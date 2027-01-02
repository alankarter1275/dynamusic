use crate::island_morph::IslandMorph;
pub use crate::mpd_client::MpdState;
use crate::page_stack::PageStack;

use gtk4::prelude::*;
use gtk4::{ApplicationWindow, GestureClick, Label, PropagationPhase, Stack};
use gtk4_layer_shell::{KeyboardMode, LayerShell};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

pub const STACK_CROSSFADE_MS: u32 = 180;

/// Switch a `GtkStack` immediately (no crossfade) while keeping its configured
/// transition type intact for switches while the card is already open.
pub fn snap_stack(stack: &Stack, name: &str) {
    let prev = stack.transition_type();
    stack.set_transition_type(gtk4::StackTransitionType::None);
    stack.set_visible_child_name(name);
    stack.set_transition_type(prev);
}

const DEFAULT_NUM_BARS: usize = 8;
const RESTING_DOT_PX: f64 = 3.5;
const DEFAULT_VISUALIZER_ALPHA: f64 = 0.50;
const DEFAULT_VOLUME: f64 = 50.0;
const DEFAULT_CAIRO_TOTAL: f64 = 100.0;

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
            | "wallpaper" | "calc" | "convert" => Some(Self::Launcher),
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
    pub music_card_h: Cell<i32>,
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
            music_card_h: Cell::new(188),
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
    strut_window: ApplicationWindow,
    bg_catcher: gtk4::Box,
    morph_box: IslandMorph,
    main_container: gtk4::Box,
    idle_view: Label,
    playing_view: gtk4::Box,
    paused_view: gtk4::Box,
    room_stack: PageStack,
    close_gesture: GestureClick,
    last_input_rect: Rc<Cell<Option<(i32, i32, i32, i32)>>>,
    pending_card_size: Rc<Cell<Option<(i32, i32)>>>,
    on_change: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
}

impl WindowController {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        state: Rc<AppState>,
        window: ApplicationWindow,
        strut_window: ApplicationWindow,
        bg_catcher: gtk4::Box,
        morph_box: IslandMorph,
        main_container: gtk4::Box,
        idle_view: Label,
        playing_view: gtk4::Box,
        paused_view: gtk4::Box,
        room_stack: PageStack,
    ) -> Self {
        let close_gesture = GestureClick::new();
        close_gesture.set_button(1);
        close_gesture.set_propagation_phase(PropagationPhase::None);

        let controller = Self {
            state,
            window,
            strut_window,
            bg_catcher,
            morph_box,
            main_container,
            idle_view,
            playing_view,
            paused_view,
            room_stack,
            close_gesture,
            last_input_rect: Rc::new(Cell::new(None)),
            pending_card_size: Rc::new(Cell::new(None)),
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
                        if picked == *ignore_box.upcast_ref::<gtk4::Widget>()
                            || picked.is_ancestor(&ignore_box)
                        {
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

        let c_fin = controller.clone();
        controller.morph_box.set_on_finish(move |expanded| {
            let token = c_fin.state.transition.borrow().anim_gen;
            let (finished, should_hide) = {
                let mut ts = c_fin.state.transition.borrow_mut();
                let finished = ts.finish_anim(token);
                (finished, finished && !ts.visible)
            };
            if !expanded && !c_fin.morph_box.is_banner_target() {
                c_fin.remove_mini_class("show-mini-prep");
                c_fin.cleanup_room_classes();
                c_fin
                    .window
                    .set_keyboard_mode(TransitionState::keyboard_mode_for(WindowMode::Collapsed));
            }
            if finished {
                if let Some(target_vis) =
                    post_close_visibility_action(should_hide, c_fin.window.is_visible())
                {
                    if target_vis {
                        c_fin.window.queue_allocate();
                    }
                    c_fin.window.set_visible(target_vis);
                }
            }
            if !expanded {
                c_fin.schedule_input_region_sync();
            } else {
                if let Some((pw, ph)) = c_fin.pending_card_size.take() {
                    c_fin.main_container.set_size_request(pw, ph);
                }
                c_fin.sync_input_region();
            }
            c_fin.notify_change();
        });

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

    /// Update the Wayland input region so collapsed mode only intercepts events
    /// on `#morph_box` itself while every other pixel clicks straight through.
    pub fn sync_input_region(&self) {
        let Some(surface) = self.window.surface() else {
            return;
        };
        let expanded = self.is_expanded();
        if expanded {
            self.last_input_rect.set(None);
            surface.set_input_region(None);
            return;
        }
        // While closing, the morph box still spans the old card height until
        // `on_finish` settles. Pass clicks straight through during the shrink
        // so clicking below the pill never re-opens Action Centre.
        if self.morph_box.is_animating() {
            let empty_key = (0, 0, 0, 0);
            if self.last_input_rect.get() != Some(empty_key) {
                self.last_input_rect.set(Some(empty_key));
                let empty = gtk4::cairo::Region::create();
                surface.set_input_region(Some(&empty));
                // Force a Wayland surface commit so the new region takes effect immediately.
                self.morph_box.queue_draw();
            }
            return;
        }
        if let Some(bounds) = self.morph_box.compute_bounds(&self.window) {
            let w = bounds.width().ceil() as i32;
            let h = bounds.height().ceil() as i32;
            // Ignore unallocated/tiny initial layout bounds so we never lock the
            // Wayland input region to a 1x1 dead pixel after startup.
            if w < 20 || h < 20 {
                return;
            }
            let x = bounds.x().floor() as i32;
            let y = bounds.y().floor() as i32;
            let key = (x, y, w, h);
            if self.last_input_rect.get() == Some(key) {
                return;
            }
            self.last_input_rect.set(Some(key));
            let rect = gtk4::cairo::RectangleInt::new(key.0, key.1, key.2, key.3);
            let region = gtk4::cairo::Region::create_rectangle(&rect);
            surface.set_input_region(Some(&region));
            // Force a Wayland surface commit so the updated pill rect takes effect
            // immediately instead of waiting for the next clock/battery redraw.
            self.morph_box.queue_draw();
        }
    }

    /// Sync input region now and once more after live-activity Revealer finishes.
    pub fn schedule_input_region_sync(&self) {
        let c1 = self.clone();
        gtk4::glib::idle_add_local_once(move || {
            c1.sync_input_region();
        });
        let c2 = self.clone();
        gtk4::glib::timeout_add_local_once(Duration::from_millis(280), move || {
            c2.sync_input_region();
        });
    }

    pub fn open_room(&self, room: Room) {
        self.open_room_sized(room, None);
    }

    pub fn open_room_sized(&self, room: Room, size_override: Option<(i32, i32)>) {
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
        self.main_container.set_visible(true);
        self.main_container.set_can_target(true);
        self.pending_card_size.set(None);
        let (target_w, target_h) = match size_override {
            Some((w, h)) => {
                self.main_container.set_size_request(w, h);
                (w, h)
            }
            None => self.apply_room_classes(room),
        };
        self.show_room(room, prev_mode == WindowMode::Collapsed || !was_visible);
        self.hide_mini_views();

        if !self.window.is_visible() {
            self.window.set_visible(true);
        }
        self.sync_input_region();
        self.window.present();

        if prev_mode != WindowMode::Collapsed && was_visible && !was_animating {
            // Already open (switching room directly): tween card size smoothly without showing the pill.
            self.state.transition.borrow_mut().finish_anim(token);
            self.morph_box.morph_card_to(target_w as f64, target_h as f64);
            self.notify_change();
            return;
        }

        // Smoothly morph pill -> card from CURRENT rendered size via add_tick_callback.
        self.morph_box.morph_to(true);
        self.notify_change();
    }

    /// Update the expanded card's target size and tween smoothly if already open.
    /// When shrinking, hold `main_container` at the taller size until the morph
    /// finishes so outgoing pages (Lyrics/Queue) aren't squished or shifted off
    /// the top edge while `IslandMorph`'s rounded clip sweeps upward.
    pub fn morph_card_size(&self, w: i32, h: i32) {
        if self.is_expanded() {
            let mid_open = self.state.transition.borrow().is_animating;
            let (_, cur_h) = self.main_container.size_request();
            if !mid_open && cur_h > h {
                self.pending_card_size.set(Some((w, h)));
                self.main_container.set_size_request(w, cur_h);
            } else {
                self.pending_card_size.set(None);
                self.main_container.set_size_request(w, h);
            }
            if !self.morph_box.morph_card_to(w as f64, h as f64) {
                self.pending_card_size.set(None);
                self.main_container.set_size_request(w, h);
            }
        } else {
            self.pending_card_size.set(None);
            self.main_container.set_size_request(w, h);
        }
    }

    pub fn close(&self) {
        self.pending_card_size.set(None);
        self.window
            .set_keyboard_mode(TransitionState::keyboard_mode_for(WindowMode::Collapsed));
        self.set_bg_close_enabled(false);

        let maybe_token = self.state.transition.borrow_mut().begin_close();
        if maybe_token.is_none() {
            let (visible, is_animating) = {
                let ts = self.state.transition.borrow();
                (ts.visible, ts.is_animating)
            };
            if !is_animating {
                if let Some(target_vis) =
                    post_close_visibility_action(!visible, self.window.is_visible())
                {
                    self.window.set_visible(target_vis);
                }
                self.sync_input_region();
            }
            return;
        }

        self.prep_mini_views_for_reveal();
        self.main_container.set_can_target(false);

        // Smoothly morph card -> pill; keep card visible & room classes intact
        // until IslandMorph::on_finish runs when the animation ends.
        self.morph_box.morph_to(false);
        self.sync_input_region();
        self.notify_change();
    }

    fn apply_room_classes(&self, room: Room) -> (i32, i32) {
        // Set size directly via set_size_request instead of toggling CSS classes
        // on `morph_box` or `main_container` — mutating classes on an ancestor of
        // all 9 rooms invalidates 2,000+ CSS nodes (~400ms stall on every open!).
        let (w, h) = match room {
            Room::DropTray => (430, 296),
            Room::Polkit => (430, 286),
            Room::ClipboardText | Room::ClipboardImage => (680, 492),
            Room::ActionCenter => (430, 540),
            Room::Launcher => (430, 410),
            Room::Extras => (430, 140),
            Room::Music => (460, self.state.music_card_h.get()),
            Room::Notifications => (530, 430),
        };
        self.main_container.set_size_request(w, h);
        (w, h)
    }

    fn cleanup_room_classes(&self) {
        // Room sizing is driven directly by `set_size_request` in `apply_room_classes`.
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

        if !new_visible {
            self.main_container.set_can_target(false);
            self.clear_mini_classes();
            self.morph_box.snap_to(false);
            self.window.set_visible(false);
            self.strut_window.set_visible(false);
        } else {
            self.strut_window.set_visible(true);
            self.strut_window.present();
            self.bg_catcher.set_visible(true);
            self.window.set_visible(true);
            self.window.present();
            self.schedule_input_region_sync();
        }
        self.notify_change();
    }

    fn show_room(&self, room: Room, instant: bool) {
        let name = match room {
            Room::ClipboardImage => Room::ClipboardText.as_name(),
            other => other.as_name(),
        };
        if self.room_stack.has_child(name) {
            if instant {
                self.room_stack.snap_to(name);
            } else {
                self.room_stack.set_visible_child_name(name);
            }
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
