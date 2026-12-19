use gtk4::glib;
use gtk4::pango::EllipsizeMode;
use gtk4::prelude::*;
use gtk4::{Align, GestureClick, Label, Revealer, RevealerTransitionType};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

const TOAST_AUTO_HIDE_DURATION: Duration = Duration::from_millis(2500);
const TOAST_TRANSITION_DURATION_MS: u32 = 150;

#[derive(Clone)]
pub struct ToastBanner {
    pub widget: Revealer,
    label: Label,
    token: Rc<Cell<u64>>,
}

impl Default for ToastBanner {
    fn default() -> Self {
        Self::new()
    }
}

impl ToastBanner {
    pub fn new() -> Self {
        let widget = Revealer::new();
        widget.set_transition_type(RevealerTransitionType::SlideUp);
        widget.set_transition_duration(TOAST_TRANSITION_DURATION_MS);
        widget.set_reveal_child(false);
        widget.set_halign(Align::Center);
        widget.set_valign(Align::End);
        widget.set_margin_bottom(12);

        let label = Label::new(None);
        label.set_use_markup(false);
        label.add_css_class("toast-banner");
        label.set_ellipsize(EllipsizeMode::End);
        label.set_max_width_chars(48);
        label.set_halign(Align::Center);
        label.set_valign(Align::Center);

        let token = Rc::new(Cell::new(0_u64));

        let click = GestureClick::new();
        click.set_button(1);
        let token_click = token.clone();
        let widget_click = widget.clone();
        click.connect_released(move |gesture, _, _, _| {
            gesture.set_state(gtk4::EventSequenceState::Claimed);
            dismiss_with(&token_click, &widget_click);
        });
        label.add_controller(click);

        widget.set_child(Some(&label));

        Self {
            widget,
            label,
            token,
        }
    }

    pub fn show(&self, msg: &str, is_error: bool) {
        self.label.set_use_markup(false);
        self.label.set_text(msg);

        if is_error {
            self.label.add_css_class("toast-error");
        } else {
            self.label.remove_css_class("toast-error");
        }

        let current_token = advance_token(&self.token);
        self.widget.set_reveal_child(true);

        let token_ref = self.token.clone();
        let widget_ref = self.widget.clone();
        glib::timeout_add_local_once(TOAST_AUTO_HIDE_DURATION, move || {
            if should_auto_hide(&token_ref, current_token) {
                widget_ref.set_reveal_child(false);
            }
        });
    }

    // Kept as part of ToastBanner's API for programmatic dismissal in future rooms.
    #[allow(dead_code)]
    pub fn dismiss(&self) {
        dismiss_with(&self.token, &self.widget);
    }
}

fn advance_token(token: &Cell<u64>) -> u64 {
    let next = token.get().wrapping_add(1);
    token.set(next);
    next
}

fn should_auto_hide(token: &Cell<u64>, scheduled_token: u64) -> bool {
    token.get() == scheduled_token
}

fn dismiss_with(token: &Cell<u64>, widget: &Revealer) {
    let _ = advance_token(token);
    widget.set_reveal_child(false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rapid_toasts_invalidate_previous_auto_hide_token() {
        let token = Cell::new(0);
        let t1 = advance_token(&token);
        let t2 = advance_token(&token);
        assert_ne!(t1, t2);
        assert!(!should_auto_hide(&token, t1));
        assert!(should_auto_hide(&token, t2));
    }

    #[test]
    fn test_dismiss_invalidates_pending_auto_hide_token() {
        let token = Cell::new(0);
        let t1 = advance_token(&token);
        let t_dismiss = advance_token(&token);
        assert_ne!(t1, t_dismiss);
        assert!(!should_auto_hide(&token, t1));
    }
}
