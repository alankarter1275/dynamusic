//! Smooth morphing notification & action-toast banner.
//!
//! Two presentations share the same styling and hover-to-pause timer:
//! 1. **Morph mode** (when the island is collapsed): mounted inside
//!    `IslandMorph` so the idle pill itself expands smoothly into a compact
//!    2-line banner (or sleek 1-line pill for short action toasts) and
//!    contracts back when dismissed.
//! 2. **Under-card strip mode** (when another card is already open, except
//!    Polkit): slides smoothly down right beneath the open card via a
//!    `GtkRevealer` so open cards stay untouched and interactive.

use gtk4::glib;
use gtk4::pango::EllipsizeMode;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, EventControllerMotion, GestureClick, Label, Orientation, Revealer,
    RevealerTransitionType,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

const NOTIF_DURATION_MS: u64 = 3000;
const TOAST_DURATION_MS: u64 = 2000;
const TOAST_DANGER_DURATION_MS: u64 = 2800;
const MIN_RESUME_MS: u64 = 1200;
const MIN_HANDOFF_MS: u64 = 400;

#[derive(Clone, Debug)]
struct ShownBanner {
    icon: String,
    summary: String,
    body: Option<String>,
    is_danger: bool,
    is_notification: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BannerMode {
    Hidden,
    Morph,
    Strip,
}

#[derive(Clone)]
struct BannerViews {
    root: GtkBox,
    icon_lbl: Label,
    summary_lbl: Label,
    body_lbl: Label,
}

impl BannerViews {
    fn new(extra_class: &str) -> Self {
        let root = GtkBox::new(Orientation::Horizontal, 12);
        root.add_css_class("iv2-notif-banner");
        root.add_css_class(extra_class);
        root.set_valign(Align::Center);
        root.set_halign(Align::Center);

        let icon_lbl = Label::new(Some("󰂚"));
        icon_lbl.add_css_class("iv2-notif-banner-ico");
        icon_lbl.set_halign(Align::Center);
        icon_lbl.set_valign(Align::Center);
        icon_lbl.set_hexpand(false);
        icon_lbl.set_vexpand(false);
        icon_lbl.set_size_request(38, 38);

        let text_col = GtkBox::new(Orientation::Vertical, 2);
        text_col.set_valign(Align::Center);
        text_col.set_hexpand(true);

        let summary_lbl = Label::new(Some(""));
        summary_lbl.add_css_class("iv2-notif-banner-title");
        summary_lbl.set_halign(Align::Start);
        summary_lbl.set_xalign(0.0);
        summary_lbl.set_ellipsize(EllipsizeMode::End);
        summary_lbl.set_max_width_chars(34);

        let body_lbl = Label::new(Some(""));
        body_lbl.add_css_class("iv2-notif-banner-body");
        body_lbl.set_halign(Align::Start);
        body_lbl.set_xalign(0.0);
        body_lbl.set_ellipsize(EllipsizeMode::End);
        body_lbl.set_max_width_chars(40);
        body_lbl.set_visible(false);

        text_col.append(&summary_lbl);
        text_col.append(&body_lbl);

        root.append(&icon_lbl);
        root.append(&text_col);

        Self {
            root,
            icon_lbl,
            summary_lbl,
            body_lbl,
        }
    }

    fn apply(
        &self,
        icon: &str,
        summary: &str,
        body: Option<&str>,
        is_danger: bool,
        is_notification: bool,
    ) {
        self.icon_lbl.set_label(icon);
        self.summary_lbl.set_label(summary);

        let body_flat = body.map(|raw| {
            raw.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>()
                .join(" · ")
        });
        let body_text = body_flat.as_deref().filter(|s| !s.is_empty());
        let tall = is_notification || body_text.is_some();

        if let Some(b) = body_text {
            self.body_lbl.set_label(b);
            self.body_lbl.set_visible(true);
        } else {
            self.body_lbl.set_label("");
            self.body_lbl.set_visible(false);
        }

        if tall {
            self.root.remove_css_class("compact");
            self.root.add_css_class("tall");
            self.icon_lbl.set_size_request(38, 38);
            self.root.set_size_request(360, 68);
        } else {
            self.root.remove_css_class("tall");
            self.root.add_css_class("compact");
            self.icon_lbl.set_size_request(30, 30);
            self.root.set_size_request(-1, 46);
        }

        if is_danger {
            self.root.add_css_class("danger");
            self.icon_lbl.add_css_class("danger");
        } else {
            self.root.remove_css_class("danger");
            self.icon_lbl.remove_css_class("danger");
        }
    }
}

#[derive(Clone)]
pub struct NotifBanner {
    pub morph_widget: GtkBox,
    pub strip_revealer: Revealer,
    morph_views: BannerViews,
    strip_views: BannerViews,
    mode: Rc<Cell<BannerMode>>,
    is_notification: Rc<Cell<bool>>,
    sticky: Rc<Cell<bool>>,
    last_shown: Rc<RefCell<Option<ShownBanner>>>,
    timer_gen: Rc<Cell<u64>>,
    hovered: Rc<Cell<bool>>,
    card_expanded: Rc<Cell<bool>>,
    card_is_polkit: Rc<Cell<bool>>,
    deadline: Rc<Cell<Option<Instant>>>,
    remaining_ms: Rc<Cell<u64>>,
    on_show_morph: Rc<RefCell<Option<Rc<dyn Fn(bool)>>>>,
    on_hide_morph: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
    on_open_notifications: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
}

impl NotifBanner {
    pub fn new() -> Self {
        let morph_views = BannerViews::new("in-morph");
        let strip_views = BannerViews::new("under-card");

        let strip_revealer = Revealer::new();
        strip_revealer.set_transition_type(RevealerTransitionType::SlideDown);
        strip_revealer.set_transition_duration(260);
        strip_revealer.set_reveal_child(false);
        strip_revealer.set_halign(Align::Center);
        strip_revealer.set_valign(Align::Start);
        strip_revealer.add_css_class("iv2-notif-strip-rev");
        strip_revealer.set_child(Some(&strip_views.root));

        let banner = Self {
            morph_widget: morph_views.root.clone(),
            strip_revealer,
            morph_views,
            strip_views,
            mode: Rc::new(Cell::new(BannerMode::Hidden)),
            is_notification: Rc::new(Cell::new(false)),
            sticky: Rc::new(Cell::new(false)),
            last_shown: Rc::new(RefCell::new(None)),
            timer_gen: Rc::new(Cell::new(0)),
            hovered: Rc::new(Cell::new(false)),
            card_expanded: Rc::new(Cell::new(false)),
            card_is_polkit: Rc::new(Cell::new(false)),
            deadline: Rc::new(Cell::new(None)),
            remaining_ms: Rc::new(Cell::new(NOTIF_DURATION_MS)),
            on_show_morph: Rc::new(RefCell::new(None)),
            on_hide_morph: Rc::new(RefCell::new(None)),
            on_open_notifications: Rc::new(RefCell::new(None)),
        };

        banner.wire_interactions(&banner.morph_widget);
        banner.wire_interactions(&banner.strip_views.root);
        banner
    }

    pub fn set_callbacks(
        &self,
        on_show_morph: impl Fn(bool /* already_showing */) + 'static,
        on_hide_morph: impl Fn() + 'static,
        on_open_notifications: impl Fn() + 'static,
    ) {
        *self.on_show_morph.borrow_mut() = Some(Rc::new(on_show_morph));
        *self.on_hide_morph.borrow_mut() = Some(Rc::new(on_hide_morph));
        *self.on_open_notifications.borrow_mut() = Some(Rc::new(on_open_notifications));
    }

    fn wire_interactions(&self, widget: &GtkBox) {
        // Hovering pauses the auto-dismiss timer while reading; leaving resumes it.
        let motion = EventControllerMotion::new();
        {
            let b = self.clone();
            motion.connect_enter(move |_, _, _| {
                if b.mode.get() == BannerMode::Hidden || b.sticky.get() {
                    return;
                }
                b.hovered.set(true);
                if let Some(dl) = b.deadline.take() {
                    let rem = dl.saturating_duration_since(Instant::now()).as_millis() as u64;
                    b.remaining_ms.set(rem.max(MIN_RESUME_MS));
                }
                // Invalidate pending timeout without hiding.
                b.timer_gen.set(b.timer_gen.get().wrapping_add(1));
            });
        }
        {
            let b = self.clone();
            motion.connect_leave(move |_| {
                b.hovered.set(false);
                if b.mode.get() == BannerMode::Hidden || b.sticky.get() {
                    return;
                }
                let rem = b.remaining_ms.get().max(MIN_RESUME_MS);
                b.schedule_dismiss(rem);
            });
        }
        widget.add_controller(motion);

        // Claim press + release so clicks on the under-card strip never trigger
        // `bg_catcher`'s close-on-outside-click gesture.
        let click = GestureClick::new();
        click.set_button(1);
        click.set_propagation_phase(gtk4::PropagationPhase::Capture);
        click.connect_pressed(|g, _, _, _| {
            g.set_state(gtk4::EventSequenceState::Claimed);
        });
        {
            let b = self.clone();
            click.connect_released(move |g, _, _, _| {
                g.set_state(gtk4::EventSequenceState::Claimed);
                if b.mode.get() == BannerMode::Hidden {
                    return;
                }
                let open_notif = b.is_notification.get();
                if open_notif {
                    b.cancel_timer();
                    b.hovered.set(false);
                    b.sticky.set(false);
                    b.last_shown.borrow_mut().take();
                    b.strip_revealer.set_reveal_child(false);
                    b.mode.set(BannerMode::Hidden);
                    if let Some(cb) = b.on_open_notifications.borrow().clone() {
                        cb();
                    }
                } else {
                    b.dismiss();
                }
            });
        }
        widget.add_controller(click);
    }

    pub fn mode(&self) -> BannerMode {
        self.mode.get()
    }

    pub fn set_host_state(&self, card_expanded: bool, card_is_polkit: bool) {
        self.card_expanded.set(card_expanded);
        self.card_is_polkit.set(card_is_polkit);
    }

    pub fn is_morph_showing(&self) -> bool {
        self.mode.get() == BannerMode::Morph
    }

    pub fn show(
        &self,
        icon: &str,
        summary: &str,
        body: Option<&str>,
        is_danger: bool,
        is_notification: bool,
    ) {
        let card_expanded = self.card_expanded.get();
        let card_is_polkit = self.card_is_polkit.get();
        if card_expanded && card_is_polkit {
            return;
        }

        let is_sticky = is_notification && is_danger;
        let duration_ms = match (is_notification, is_danger) {
            (true, _) => NOTIF_DURATION_MS,
            (false, true) => TOAST_DANGER_DURATION_MS,
            (false, false) => TOAST_DURATION_MS,
        };

        self.is_notification.set(is_notification);
        self.sticky.set(is_sticky);
        self.remaining_ms.set(duration_ms);
        *self.last_shown.borrow_mut() = Some(ShownBanner {
            icon: icon.to_string(),
            summary: summary.to_string(),
            body: body.map(ToString::to_string),
            is_danger,
            is_notification,
        });

        let prev_mode = self.mode.get();
        if card_expanded {
            if prev_mode == BannerMode::Morph {
                if let Some(cb) = self.on_hide_morph.borrow().clone() {
                    cb();
                }
            }
            self.strip_views
                .apply(icon, summary, body, is_danger, is_notification);
            self.mode.set(BannerMode::Strip);
            self.strip_revealer.set_reveal_child(true);
        } else {
            if prev_mode == BannerMode::Strip {
                self.strip_revealer.set_reveal_child(false);
            }
            self.morph_views
                .apply(icon, summary, body, is_danger, is_notification);
            let already_showing = prev_mode == BannerMode::Morph;
            self.mode.set(BannerMode::Morph);
            if let Some(cb) = self.on_show_morph.borrow().clone() {
                cb(already_showing);
            }
        }

        if is_sticky {
            self.cancel_timer();
        } else if self.hovered.get() {
            self.cancel_timer();
            self.remaining_ms.set(duration_ms);
        } else {
            self.schedule_dismiss(duration_ms);
        }
    }

    pub fn dismiss(&self) {
        self.cancel_timer();
        self.hovered.set(false);
        self.sticky.set(false);
        self.last_shown.borrow_mut().take();
        match self.mode.replace(BannerMode::Hidden) {
            BannerMode::Morph => {
                if let Some(cb) = self.on_hide_morph.borrow().clone() {
                    cb();
                }
            }
            BannerMode::Strip => {
                self.strip_revealer.set_reveal_child(false);
            }
            BannerMode::Hidden => {}
        }
    }

    /// Clear morph banner state without animating back to the pill, because
    /// the caller is about to morph directly from banner -> card.
    pub fn clear_for_card_open(&self) {
        self.cancel_timer();
        self.hovered.set(false);
        self.sticky.set(false);
        self.last_shown.borrow_mut().take();
        if self.mode.get() == BannerMode::Morph {
            self.mode.set(BannerMode::Hidden);
        }
    }

    /// Hand off an active under-card notification strip into the pill banner
    /// with its remaining time when the card closes (or clear if hidden/expired).
    pub fn clear_for_card_close(&self, island_visible: bool) {
        if self.mode.get() != BannerMode::Strip {
            return;
        }
        if !island_visible {
            self.cancel_timer();
            self.hovered.set(false);
            self.sticky.set(false);
            self.last_shown.borrow_mut().take();
            self.strip_revealer.set_reveal_child(false);
            self.mode.set(BannerMode::Hidden);
            return;
        }

        let is_sticky = self.sticky.get();
        let remaining = if is_sticky {
            None
        } else if self.hovered.get() {
            Some(self.remaining_ms.get().max(MIN_RESUME_MS))
        } else if let Some(dl) = self.deadline.take() {
            let rem = dl.saturating_duration_since(Instant::now()).as_millis() as u64;
            if rem < MIN_HANDOFF_MS {
                self.dismiss();
                return;
            }
            Some(rem)
        } else {
            self.dismiss();
            return;
        };

        let Some(content) = self.last_shown.borrow().clone() else {
            self.dismiss();
            return;
        };

        self.cancel_timer();
        self.hovered.set(false);
        self.strip_revealer.set_reveal_child(false);
        self.morph_views.apply(
            &content.icon,
            &content.summary,
            content.body.as_deref(),
            content.is_danger,
            content.is_notification,
        );
        self.mode.set(BannerMode::Morph);
        if let Some(cb) = self.on_show_morph.borrow().clone() {
            cb(false);
        }
        if let Some(rem) = remaining {
            self.schedule_dismiss(rem);
        }
    }

    /// Immediately cancel an active morph banner so fast OSD bars appear without delay.
    pub fn cancel_timer_only(&self) {
        self.cancel_timer();
        self.hovered.set(false);
        self.sticky.set(false);
        self.last_shown.borrow_mut().take();
        self.mode.set(BannerMode::Hidden);
    }

    fn cancel_timer(&self) {
        self.timer_gen.set(self.timer_gen.get().wrapping_add(1));
        self.deadline.set(None);
    }

    fn schedule_dismiss(&self, ms: u64) {
        let token = self.timer_gen.get().wrapping_add(1);
        self.timer_gen.set(token);
        self.remaining_ms.set(ms);
        self.deadline
            .set(Some(Instant::now() + Duration::from_millis(ms)));
        let this = self.clone();
        glib::timeout_add_local_once(Duration::from_millis(ms), move || {
            if this.timer_gen.get() != token || this.hovered.get() {
                return;
            }
            this.dismiss();
        });
    }
}

impl Default for NotifBanner {
    fn default() -> Self {
        Self::new()
    }
}
