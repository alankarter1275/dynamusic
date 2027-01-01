//! Island v2 Polkit authentication prompt (`06-polkit.png` & `36-polkit-wrong-password.png`).
//!
//! Displays a clean modal password card inside the island. When invoked via
//! `dynamusic polkit-prompt`, replies directly to the caller's private Unix
//! socket with either the entered password or a cancellation notice, never
//! logging secrets to disk.

use gtk4::gdk::Key;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Button, Entry, EventControllerKey, Label, Orientation};
use std::cell::RefCell;
use std::rc::Rc;

pub enum PolkitReply {
    Password(String),
    Cancelled,
}

#[derive(Clone)]
pub struct PolkitPanel {
    pub container: GtkBox,
    msg_lbl: Label,
    action_lbl: Label,
    error_lbl: Label,
    pw_entry: Entry,
    pending_reply: Rc<RefCell<Option<std::sync::mpsc::SyncSender<PolkitReply>>>>,
    on_close: Rc<dyn Fn()>,
}

impl PolkitPanel {
    pub fn new(on_close: Rc<dyn Fn()>) -> Self {
        let container = GtkBox::new(Orientation::Vertical, 14);
        container.add_css_class("iv2-polkit-panel");
        container.set_hexpand(true);

        // Header: accent lock circle + "Authentication required"
        let hdr = GtkBox::new(Orientation::Horizontal, 12);
        hdr.set_valign(Align::Center);
        let lock_circle = Label::new(Some("󰌾"));
        lock_circle.add_css_class("iv2-polkit-badge");
        lock_circle.set_size_request(40, 40);
        lock_circle.set_halign(Align::Center);
        lock_circle.set_valign(Align::Center);
        let title = Label::new(Some("Authentication required"));
        title.add_css_class("iv2-card-title");
        title.set_halign(Align::Start);
        hdr.append(&lock_circle);
        hdr.append(&title);

        // Message card
        let msg_box = GtkBox::new(Orientation::Vertical, 4);
        msg_box.add_css_class("iv2-box");
        let msg_lbl = Label::new(Some("Authentication is needed to continue"));
        msg_lbl.add_css_class("iv2-tile-title");
        msg_lbl.set_halign(Align::Start);
        msg_lbl.set_wrap(true);
        msg_lbl.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        msg_lbl.set_max_width_chars(46);
        msg_lbl.set_xalign(0.0);
        let action_lbl = Label::new(Some("org.freedesktop.policykit.exec"));
        action_lbl.add_css_class("iv2-meta");
        action_lbl.set_halign(Align::Start);
        action_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
        msg_box.append(&msg_lbl);
        msg_box.append(&action_lbl);

        // Password label + error text
        let pw_hdr = GtkBox::new(Orientation::Horizontal, 8);
        let pw_lbl = Label::new(Some("Password"));
        pw_lbl.add_css_class("iv2-meta");
        pw_lbl.set_halign(Align::Start);
        pw_lbl.set_hexpand(true);
        let error_lbl = Label::new(Some(""));
        error_lbl.add_css_class("iv2-polkit-err");
        error_lbl.set_halign(Align::End);
        error_lbl.set_visible(false);
        pw_hdr.append(&pw_lbl);
        pw_hdr.append(&error_lbl);

        // Password entry pill with lock circle
        let pw_row = GtkBox::new(Orientation::Horizontal, 10);
        pw_row.add_css_class("iv2-polkit-pw-wrap");
        pw_row.set_valign(Align::Center);
        let pw_ico = Label::new(Some("󰌾"));
        pw_ico.add_css_class("iv2-polkit-pw-ico");
        pw_ico.set_size_request(30, 30);
        pw_ico.set_halign(Align::Center);
        pw_ico.set_valign(Align::Center);
        pw_ico.set_hexpand(false);
        pw_ico.set_vexpand(false);
        let pw_entry = Entry::new();
        pw_entry.add_css_class("iv2-polkit-entry");
        pw_entry.set_visibility(false);
        pw_entry.set_invisible_char(Some('●'));
        pw_entry.set_input_purpose(gtk4::InputPurpose::Password);
        pw_entry.set_placeholder_text(Some("Enter your password"));
        pw_entry.set_hexpand(true);
        {
            let ico = pw_ico.clone();
            pw_entry.connect_changed(move |ent| {
                if ent.text().is_empty() {
                    ico.remove_css_class("has-text");
                } else {
                    ico.add_css_class("has-text");
                }
            });
        }
        pw_row.append(&pw_ico);
        pw_row.append(&pw_entry);

        // Footer buttons
        let btn_row = GtkBox::new(Orientation::Horizontal, 8);
        btn_row.set_halign(Align::End);
        let cancel_btn = Button::with_label("Cancel");
        cancel_btn.add_css_class("iv2-drop-act");
        cancel_btn.set_can_focus(false);
        let auth_btn = Button::with_label("Authenticate");
        auth_btn.add_css_class("iv2-drop-go");
        auth_btn.set_can_focus(false);
        btn_row.append(&cancel_btn);
        btn_row.append(&auth_btn);

        container.append(&hdr);
        container.append(&msg_box);
        container.append(&pw_hdr);
        container.append(&pw_row);
        container.append(&btn_row);

        let panel = Self {
            container,
            msg_lbl,
            action_lbl,
            error_lbl,
            pw_entry,
            pending_reply: Rc::new(RefCell::new(None)),
            on_close,
        };

        {
            let p = panel.clone();
            cancel_btn.connect_clicked(move |_| p.cancel());
        }
        {
            let p = panel.clone();
            auth_btn.connect_clicked(move |_| p.submit());
        }
        {
            let p = panel.clone();
            panel.pw_entry.connect_activate(move |_| p.submit());
        }
        {
            let kc = EventControllerKey::new();
            let p = panel.clone();
            kc.connect_key_pressed(move |_, keyval, _, _| {
                if keyval == Key::Escape {
                    p.cancel();
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
            panel.pw_entry.add_controller(kc);
        }

        panel
    }

    pub fn show_prompt(
        &self,
        message: &str,
        action_id: Option<&str>,
        error: Option<&str>,
        reply_tx: Option<std::sync::mpsc::SyncSender<PolkitReply>>,
    ) {
        self.cancel_pending_only();
        self.msg_lbl.set_label(if message.trim().is_empty() {
            "Authentication is needed to continue"
        } else {
            message.trim()
        });
        if let Some(aid) = action_id.filter(|s| !s.trim().is_empty()) {
            self.action_lbl.set_label(aid.trim());
            self.action_lbl.set_visible(true);
        } else {
            self.action_lbl.set_visible(false);
        }
        if let Some(err) = error.filter(|s| !s.trim().is_empty()) {
            self.error_lbl.set_label(err.trim());
            self.error_lbl.set_visible(true);
            self.container.add_css_class("has-error");
        } else {
            self.error_lbl.set_visible(false);
            self.container.remove_css_class("has-error");
        }
        self.pw_entry.set_text("");
        *self.pending_reply.borrow_mut() = reply_tx;
        let ent = self.pw_entry.clone();
        glib::idle_add_local_once(move || {
            ent.grab_focus();
        });
    }

    pub fn submit(&self) {
        let pw = self.pw_entry.text().to_string();
        self.pw_entry.set_text("");
        if let Some(tx) = self.pending_reply.borrow_mut().take() {
            let _ = tx.send(PolkitReply::Password(pw));
        }
        (self.on_close)();
    }

    pub fn cancel(&self) {
        self.pw_entry.set_text("");
        self.cancel_pending_only();
        (self.on_close)();
    }

    pub fn cancel_pending_only(&self) {
        if let Some(tx) = self.pending_reply.borrow_mut().take() {
            let _ = tx.send(PolkitReply::Cancelled);
        }
    }
}
