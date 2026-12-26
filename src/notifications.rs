//! Reusable `org.freedesktop.Notifications` v1.2 backend for Island v2.
//!
//! Uses `gtk4::gio::DBusConnection` (already linked with GTK4) so there are
//! zero extra crates, zero extra async runtimes, and zero extra compile bloat.
//! Designed to replace both `dunst` and `sway-notif-center` cleanly once the
//! Island v2 UI plugs into `NotificationStore` and `NotificationServer`.

use gtk4::gio;
use gtk4::glib::prelude::ToVariant;
use gtk4::glib::Variant;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_HISTORY_CAP: usize = 100;
pub const BUS_NAME: &str = "org.freedesktop.Notifications";
pub const OBJECT_PATH: &str = "/org/freedesktop/Notifications";

pub const CLOSE_REASON_EXPIRED: u32 = 1;
pub const CLOSE_REASON_DISMISSED: u32 = 2;
pub const CLOSE_REASON_CLOSED_BY_CALL: u32 = 3;

pub const NOTIFICATIONS_XML: &str = r#"
<node>
  <interface name="org.freedesktop.Notifications">
    <method name="GetCapabilities">
      <arg type="as" name="capabilities" direction="out"/>
    </method>
    <method name="Notify">
      <arg type="s" name="app_name" direction="in"/>
      <arg type="u" name="replaces_id" direction="in"/>
      <arg type="s" name="app_icon" direction="in"/>
      <arg type="s" name="summary" direction="in"/>
      <arg type="s" name="body" direction="in"/>
      <arg type="as" name="actions" direction="in"/>
      <arg type="a{sv}" name="hints" direction="in"/>
      <arg type="i" name="expire_timeout" direction="in"/>
      <arg type="u" name="id" direction="out"/>
    </method>
    <method name="CloseNotification">
      <arg type="u" name="id" direction="in"/>
    </method>
    <method name="GetServerInformation">
      <arg type="s" name="name" direction="out"/>
      <arg type="s" name="vendor" direction="out"/>
      <arg type="s" name="version" direction="out"/>
      <arg type="s" name="spec_version" direction="out"/>
    </method>
    <signal name="NotificationClosed">
      <arg type="u" name="id"/>
      <arg type="u" name="reason"/>
    </signal>
    <signal name="ActionInvoked">
      <arg type="u" name="id"/>
      <arg type="s" name="action_key"/>
    </signal>
  </interface>
</node>
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Urgency {
    Low,
    #[default]
    Normal,
    Critical,
}

impl Urgency {
    pub fn from_byte(val: u8) -> Self {
        match val {
            0 => Self::Low,
            2 => Self::Critical,
            _ => Self::Normal,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationAction {
    pub key: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingNotification {
    pub app_name: String,
    pub replaces_id: u32,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub actions: Vec<String>,
    pub urgency: Urgency,
    pub progress: Option<u8>,
    pub transient: bool,
    pub sync_tag: Option<String>,
    pub expire_timeout_ms: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationItem {
    pub id: u32,
    pub app_name: String,
    pub app_icon: String,
    pub icon_glyph: &'static str,
    pub summary: String,
    pub body: String,
    pub actions: Vec<NotificationAction>,
    pub urgency: Urgency,
    pub progress: Option<u8>,
    pub transient: bool,
    pub sync_tag: Option<String>,
    pub created_epoch_secs: u64,
    /// Effective timeout in ms (`0` = sticky until dismissed).
    pub timeout_ms: u32,
    pub count: u32,
    pub dismissed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationEvent {
    Added {
        item: NotificationItem,
        show_popup: bool,
    },
    Closed {
        id: u32,
        reason: u32,
    },
    Cleared,
    DndChanged(bool),
}

pub fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Safely strips HTML/Pango tags and decodes common entities.
pub fn clean_markup(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for ch in text.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

/// Maps common app names to Nerd Font glyphs (adapted from `sway-notif-center`).
pub fn app_icon_glyph(app_name: &str) -> &'static str {
    let lower = app_name.to_ascii_lowercase();
    if lower.contains("firefox")
        || lower.contains("zen")
        || lower.contains("chrome")
        || lower.contains("browser")
    {
        "󰈹"
    } else if lower.contains("discord") || lower.contains("vesktop") || lower.contains("webcord") {
        "󰙯"
    } else if lower.contains("spotify") || lower.contains("music") {
        "󰓇"
    } else if lower.contains("dynamusic") {
        "󰂚"
    } else if lower.contains("terminal")
        || lower.contains("alacritty")
        || lower.contains("kitty")
        || lower.contains("foot")
        || lower.contains("bash")
    {
        ""
    } else if lower.contains("pacman")
        || lower.contains("yay")
        || lower.contains("paru")
        || lower.contains("update")
    {
        "󰏓"
    } else if lower.contains("slack") || lower.contains("telegram") || lower.contains("signal") {
        "󰒱"
    } else if lower.contains("screen recorder") || lower.contains("wl-screenrec") {
        "󰑊"
    } else if lower.contains("screenshot") || lower.contains("grim") {
        "󰹑"
    } else if lower.contains("antigravity")
        || lower.contains("code")
        || lower.contains("nvim")
        || lower.contains("editor")
    {
        "󰅩"
    } else {
        "󰂚"
    }
}

pub fn format_relative_time(created_epoch_secs: u64, now_epoch_secs: u64) -> String {
    if created_epoch_secs == 0 || now_epoch_secs < created_epoch_secs {
        return String::new();
    }
    let diff = now_epoch_secs - created_epoch_secs;
    if diff < 60 {
        "now".to_string()
    } else if diff < 3600 {
        format!("{}m", diff / 60)
    } else if diff < 86_400 {
        format!("{}h", diff / 3600)
    } else {
        format!("{}d", diff / 86_400)
    }
}

pub fn parse_actions(raw: &[String]) -> Vec<NotificationAction> {
    raw.chunks_exact(2)
        .filter_map(|pair| {
            let key = pair[0].trim();
            let label = pair[1].trim();
            if key.is_empty() {
                None
            } else {
                Some(NotificationAction {
                    key: key.to_string(),
                    label: if label.is_empty() {
                        key.to_string()
                    } else {
                        label.to_string()
                    },
                })
            }
        })
        .collect()
}

pub fn effective_timeout_ms(urgency: Urgency, requested_ms: i32) -> u32 {
    if requested_ms == 0 {
        return 0;
    }
    if requested_ms > 0 {
        return (requested_ms as u32).min(60_000);
    }
    match urgency {
        Urgency::Low => 4_000,
        Urgency::Normal => 6_000,
        Urgency::Critical => 0,
    }
}

#[derive(Debug)]
pub struct NotificationStore {
    next_id: u32,
    cap: usize,
    dnd: bool,
    /// Newest notifications sit at index `0`.
    items: Vec<NotificationItem>,
}

impl Default for NotificationStore {
    fn default() -> Self {
        Self::new(DEFAULT_HISTORY_CAP)
    }
}

impl NotificationStore {
    pub fn new(cap: usize) -> Self {
        Self {
            next_id: 1,
            cap: cap.max(1),
            dnd: false,
            items: Vec::new(),
        }
    }

    pub fn is_dnd(&self) -> bool {
        self.dnd
    }

    pub fn set_dnd(&mut self, dnd: bool) {
        self.dnd = dnd;
    }

    /// Inserts or replaces a notification. Returns `(item, show_popup)`.
    pub fn push(&mut self, incoming: IncomingNotification, now_secs: u64) -> (NotificationItem, bool) {
        let summary = clean_markup(&incoming.summary);
        let body = clean_markup(&incoming.body);
        let actions = parse_actions(&incoming.actions);
        let icon_glyph = app_icon_glyph(&incoming.app_name);
        let timeout_ms = effective_timeout_ms(incoming.urgency, incoming.expire_timeout_ms);
        let show_popup = !self.dnd;

        // Replace by explicit `replaces_id`, or by matching synchronous tag.
        let replace_pos = if incoming.replaces_id != 0 {
            self.items.iter().position(|n| n.id == incoming.replaces_id)
        } else if let Some(ref tag) = incoming.sync_tag {
            self.items
                .iter()
                .position(|n| n.sync_tag.as_deref() == Some(tag.as_str()))
        } else {
            None
        };

        let (id, count) = if let Some(pos) = replace_pos {
            let old = self.items.remove(pos);
            let next_count = if incoming.sync_tag.is_some() && incoming.replaces_id == 0 {
                old.count.saturating_add(1)
            } else {
                old.count
            };
            (old.id, next_count)
        } else {
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1).max(1);
            (id, 1)
        };

        let item = NotificationItem {
            id,
            app_name: incoming.app_name,
            app_icon: incoming.app_icon,
            icon_glyph,
            summary,
            body,
            actions,
            urgency: incoming.urgency,
            progress: incoming.progress.map(|p| p.min(100)),
            transient: incoming.transient,
            sync_tag: incoming.sync_tag,
            created_epoch_secs: now_secs,
            timeout_ms,
            count,
            dismissed: !show_popup,
        };

        // Keep transient items out of persistent history once DND hides them.
        if !(item.transient && !show_popup) {
            self.items.insert(0, item.clone());
            self.enforce_cap();
        }
        (item, show_popup)
    }

    pub fn dismiss(&mut self, id: u32) -> bool {
        if let Some(item) = self.items.iter_mut().find(|n| n.id == id) {
            item.dismissed = true;
            if item.transient {
                self.items.retain(|n| n.id != id);
            }
            return true;
        }
        false
    }

    pub fn dismiss_all(&mut self) {
        for item in &mut self.items {
            item.dismissed = true;
        }
        self.items.retain(|n| !n.transient);
    }

    pub fn remove(&mut self, id: u32) -> bool {
        let before = self.items.len();
        self.items.retain(|n| n.id != id);
        self.items.len() != before
    }

    pub fn clear_history(&mut self) {
        self.items.clear();
    }

    pub fn active_popups(&self) -> Vec<&NotificationItem> {
        self.items.iter().filter(|n| !n.dismissed).collect()
    }

    pub fn history(&self) -> &[NotificationItem] {
        &self.items
    }

    pub fn count(&self) -> usize {
        self.items.len()
    }

    fn enforce_cap(&mut self) {
        if self.items.len() > self.cap {
            self.items.truncate(self.cap);
        }
    }
}

// ============================================================================
// Session D-Bus server (`gtk4::gio`, zero extra dependencies)
// ============================================================================

pub struct NotificationServer {
    conn: gio::DBusConnection,
    _registration_id: gio::RegistrationId,
    _owner_id: gio::OwnerId,
    pub store: Rc<RefCell<NotificationStore>>,
}

impl NotificationServer {
    /// Connects to the session D-Bus and claims `org.freedesktop.Notifications`
    /// without queuing/blocking (fails cleanly if `dunst` is still running).
    pub fn start(
        store: Rc<RefCell<NotificationStore>>,
        on_event: impl Fn(NotificationEvent) + 'static,
    ) -> Result<Self, String> {
        let conn = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
            .map_err(|err| format!("Failed to connect to session D-Bus: {err}"))?;
        let node_info = gio::DBusNodeInfo::for_xml(NOTIFICATIONS_XML)
            .map_err(|err| format!("Invalid notifications D-Bus XML: {err}"))?;
        let iface_info = node_info
            .lookup_interface(BUS_NAME)
            .ok_or_else(|| "Missing org.freedesktop.Notifications interface".to_string())?;

        let on_event = Rc::new(on_event);
        let store_ref = store.clone();
        let on_ev_ref = on_event.clone();

        let reg_id = conn
            .register_object(OBJECT_PATH, &iface_info)
            .method_call(move |_conn, _sender, _path, _iface, method, params, invocation| {
                match method {
                    "GetCapabilities" => {
                        let caps: Vec<&str> = vec![
                            "body",
                            "body-markup",
                            "actions",
                            "icon-static",
                            "persistence",
                            "action-icons",
                        ];
                        let val = (caps,).to_variant();
                        invocation.return_value(Some(&val));
                    }
                    "GetServerInformation" => {
                        let val = ("dynamusic", "dynamusic", "0.1.0", "1.2").to_variant();
                        invocation.return_value(Some(&val));
                    }
                    "Notify" => {
                        let incoming = parse_notify_params(&params);
                        let (item, show_popup) =
                            store_ref.borrow_mut().push(incoming, now_epoch_secs());
                        let id = item.id;
                        invocation.return_value(Some(&(id,).to_variant()));
                        on_ev_ref(NotificationEvent::Added { item, show_popup });
                    }
                    "CloseNotification" => {
                        let id = params.child_value(0).get::<u32>().unwrap_or(0);
                        let existed = store_ref.borrow_mut().remove(id);
                        invocation.return_value(None);
                        if existed {
                            on_ev_ref(NotificationEvent::Closed {
                                id,
                                reason: CLOSE_REASON_CLOSED_BY_CALL,
                            });
                        }
                    }
                    _ => {
                        invocation.return_error(
                            gio::DBusError::UnknownMethod,
                            &format!("Unknown method: {method}"),
                        );
                    }
                }
            })
            .build()
            .map_err(|err| format!("Failed to register D-Bus object: {err}"))?;

        let owner_id = gio::bus_own_name_on_connection(
            &conn,
            BUS_NAME,
            gio::BusNameOwnerFlags::DO_NOT_QUEUE,
            |_conn, _name| {},
            |_conn, _name| {},
        );

        Ok(Self {
            conn,
            _registration_id: reg_id,
            _owner_id: owner_id,
            store,
        })
    }

    pub fn emit_closed(&self, id: u32, reason: u32) {
        let params = (id, reason).to_variant();
        let _ = self.conn.emit_signal(
            None::<&str>,
            OBJECT_PATH,
            BUS_NAME,
            "NotificationClosed",
            Some(&params),
        );
    }

    pub fn emit_action_invoked(&self, id: u32, action_key: &str) {
        let params = (id, action_key).to_variant();
        let _ = self.conn.emit_signal(
            None::<&str>,
            OBJECT_PATH,
            BUS_NAME,
            "ActionInvoked",
            Some(&params),
        );
    }
}

fn parse_notify_params(params: &Variant) -> IncomingNotification {
    let app_name = params.child_value(0).get::<String>().unwrap_or_default();
    let replaces_id = params.child_value(1).get::<u32>().unwrap_or(0);
    let app_icon = params.child_value(2).get::<String>().unwrap_or_default();
    let summary = params.child_value(3).get::<String>().unwrap_or_default();
    let body = params.child_value(4).get::<String>().unwrap_or_default();
    let actions = params
        .child_value(5)
        .get::<Vec<String>>()
        .unwrap_or_default();
    let hints_var = params.child_value(6);
    let expire_timeout_ms = params.child_value(7).get::<i32>().unwrap_or(-1);

    let hints: HashMap<String, Variant> = hints_var
        .get::<HashMap<String, Variant>>()
        .unwrap_or_default();

    let urgency = hints
        .get("urgency")
        .and_then(|v| {
            let inner = unwrap_variant(v);
            inner.get::<u8>().map(Urgency::from_byte)
        })
        .unwrap_or_default();

    let progress = hints.get("value").and_then(|v| {
        let inner = unwrap_variant(v);
        inner
            .get::<i32>()
            .map(|n| n.clamp(0, 100) as u8)
            .or_else(|| inner.get::<u32>().map(|n| n.min(100) as u8))
    });

    let transient = hints
        .get("transient")
        .and_then(|v| unwrap_variant(v).get::<bool>())
        .unwrap_or(false);

    let sync_tag = hints
        .get("x-canonical-private-synchronous")
        .or_else(|| hints.get("synchronous"))
        .and_then(|v| unwrap_variant(v).get::<String>())
        .filter(|s| !s.is_empty());

    IncomingNotification {
        app_name,
        replaces_id,
        app_icon,
        summary,
        body,
        actions,
        urgency,
        progress,
        transient,
        sync_tag,
        expire_timeout_ms,
    }
}

fn unwrap_variant(v: &Variant) -> Variant {
    if v.type_().as_str() == "v" {
        v.child_value(0)
    } else {
        v.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(app: &str, summary: &str, body: &str) -> IncomingNotification {
        IncomingNotification {
            app_name: app.into(),
            replaces_id: 0,
            app_icon: String::new(),
            summary: summary.into(),
            body: body.into(),
            actions: vec![],
            urgency: Urgency::Normal,
            progress: None,
            transient: false,
            sync_tag: None,
            expire_timeout_ms: -1,
        }
    }

    #[test]
    fn test_markup_icons_time_and_actions() {
        assert_eq!(clean_markup("<b>Hello</b> &amp; <i>\"world\"</i>"), "Hello & \"world\"");
        assert_eq!(app_icon_glyph("Zen Browser"), "󰈹");
        assert_eq!(app_icon_glyph("Screen Recorder"), "󰑊");
        assert_eq!(app_icon_glyph("Unknown App"), "󰂚");
        assert_eq!(format_relative_time(1000, 1020), "now");
        assert_eq!(format_relative_time(1000, 1180), "3m");
        assert_eq!(format_relative_time(1000, 8200), "2h");
        assert_eq!(format_relative_time(1000, 1000 + 2 * 86_400), "2d");
        assert_eq!(format_relative_time(0, 100_000), "");
        assert_eq!(
            parse_actions(&["open".into(), "Open Video".into(), "bad_tail".into()]),
            vec![NotificationAction {
                key: "open".into(),
                label: "Open Video".into()
            }]
        );
    }

    #[test]
    fn test_store_replace_sync_dnd_and_cap() {
        let mut store = NotificationStore::new(2);
        let (first, show) = store.push(sample("Test", "First", "hello"), 100);
        assert_eq!(first.id, 1);
        assert!(show);

        // replaces_id updates in place without increasing count
        let mut repl = sample("Test", "<b>Updated</b>", "world");
        repl.replaces_id = first.id;
        let (updated, _) = store.push(repl, 101);
        assert_eq!(updated.id, first.id);
        assert_eq!(updated.summary, "Updated");
        assert_eq!(store.count(), 1);

        // DND suppresses popup but preserves non-transient history
        store.set_dnd(true);
        let (dnd_item, show_dnd) = store.push(sample("Discord", "Ping", "hi"), 102);
        assert!(!show_dnd);
        assert!(dnd_item.dismissed);
        assert_eq!(store.count(), 2);

        // Transient item during DND is not saved to history
        let mut tr = sample("OSD", "Vol 50%", "");
        tr.transient = true;
        store.push(tr, 103);
        assert_eq!(store.count(), 2);

        // Cap drops oldest item
        store.set_dnd(false);
        let (third, _) = store.push(sample("Pacman", "Updates", "4"), 104);
        assert_eq!(store.count(), 2);
        assert_eq!(store.history()[0].id, third.id);

        // Synchronous tag stacks cleanly
        let mut s1 = sample("OSD", "Volume", "50%");
        s1.sync_tag = Some("vol".into());
        let (v1, _) = store.push(s1, 105);
        let mut s2 = sample("OSD", "Volume", "60%");
        s2.sync_tag = Some("vol".into());
        let (v2, _) = store.push(s2, 106);
        assert_eq!(v1.id, v2.id);
        assert_eq!(v2.count, 2);
        assert_eq!(v2.body, "60%");
    }

    #[test]
    fn test_effective_timeouts_and_dbus_xml() {
        assert_eq!(effective_timeout_ms(Urgency::Low, -1), 4_000);
        assert_eq!(effective_timeout_ms(Urgency::Normal, -1), 6_000);
        assert_eq!(effective_timeout_ms(Urgency::Critical, -1), 0);
        assert_eq!(effective_timeout_ms(Urgency::Normal, 0), 0);
        assert_eq!(effective_timeout_ms(Urgency::Normal, 2500), 2_500);

        let info = gio::DBusNodeInfo::for_xml(NOTIFICATIONS_XML).expect("valid DBus XML");
        assert!(info.lookup_interface(BUS_NAME).is_some());
    }
}
