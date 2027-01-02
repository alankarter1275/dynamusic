//! Island v2 Control centre (`03-control-centre.png`) with live drill-downs:
//! - Sound (`05-sound.png`): Outputs, Inputs, Per-app sliders (`pactl -f json`)
//! - Wi-Fi (`09-wi-fi.png`, `33-wi-fi-password.png`, `34-wi-fi-off.png`): `iwctl`
//! - Bluetooth (`10-bluetooth.png`): Saved & Nearby devices (`bluetoothctl`)
//! - Display (`11-display.png`): Outputs, scale chips, Night light (`wlsunset`)
//! - Coffee mode duration presets (`5m | 15m | 30m | 1h | ∞`)
//!
//! Tray row is intentionally omitted per user choice.

use crate::config::CommandsConfig;
use crate::controls::{self, AudioAppStream, AudioDevice, BtDevice, DisplayOutput, NightLightController, WifiNetwork};
use crate::ipc::RecordMode;
use crate::island_widgets::{
    action_btn, chip_btn, empty_state, panel_header, round_btn, ActionStyle, SplitSlider,
};
use crate::notifications::{NotificationItem, Urgency};
use crate::page_stack::{CascadeBox, PageStack, SlideItem};
use crate::system::{self, SystemSnapshot};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, Entry, Grid, Label, Orientation, ScrolledWindow, Switch,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

#[derive(Clone)]
struct Tile {
    icon_btn: Button,
    subtitle: Label,
    is_on: Rc<Cell<bool>>,
}

impl Tile {
    fn new(
        icon: &str,
        title: &str,
        sub_init: &str,
        on_toggle: impl Fn(bool) + 'static,
        on_open: Option<Rc<dyn Fn()>>,
    ) -> (GtkBox, Self) {
        let root = GtkBox::new(Orientation::Horizontal, 8);
        root.add_css_class("iv2-tile");
        root.set_hexpand(true);
        root.set_valign(Align::Center);

        let is_on = Rc::new(Cell::new(false));
        let icon_btn = round_btn(icon, title);
        icon_btn.add_css_class("iv2-tile-icon");
        {
            let on_r = is_on.clone();
            icon_btn.connect_clicked(move |_| on_toggle(!on_r.get()));
        }

        let text_col = GtkBox::new(Orientation::Vertical, 1);
        text_col.set_valign(Align::Center);
        text_col.set_hexpand(true);

        let title_lbl = Label::new(Some(title));
        title_lbl.add_css_class("iv2-tile-title");
        title_lbl.set_halign(Align::Start);

        let subtitle = Label::new(Some(sub_init));
        subtitle.add_css_class("iv2-sub");
        subtitle.set_halign(Align::Start);
        subtitle.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        subtitle.set_max_width_chars(11);

        text_col.append(&title_lbl);
        text_col.append(&subtitle);

        let text_btn = Button::new();
        text_btn.add_css_class("iv2-tile-text");
        text_btn.set_hexpand(true);
        text_btn.set_can_focus(false);
        text_btn.set_child(Some(&text_col));
        if let Some(open) = on_open {
            text_btn.connect_clicked(move |_| open());
        } else {
            let icon_r = icon_btn.clone();
            text_btn.connect_clicked(move |_| icon_r.emit_clicked());
        }

        root.append(&icon_btn);
        root.append(&text_btn);

        (
            root,
            Self {
                icon_btn,
                subtitle,
                is_on,
            },
        )
    }

    fn set_state(&self, on: bool, sub: &str, glyph: Option<&str>) {
        self.is_on.set(on);
        if on {
            self.icon_btn.add_css_class("active");
        } else {
            self.icon_btn.remove_css_class("active");
        }
        self.subtitle.set_label(sub);
        if let Some(g) = glyph {
            if let Some(lbl) = self
                .icon_btn
                .child()
                .and_then(|w| w.downcast::<Label>().ok())
            {
                lbl.set_label(g);
            }
        }
    }
}

pub const ACTION_CENTER_MODE_CLASSES: &[&str] = &[
    "compact-card-mode",
    "coffee-card-mode",
    "coffee-active-card-mode",
    "wifi-pw-card-mode",
];

#[derive(Clone)]
pub struct ActionCenterPanel {
    pub container: GtkBox,
    stack: PageStack,
    main_page: GtkBox,
    wifi_tile: Tile,
    bt_tile: Tile,
    coffee_tile: Tile,
    dnd_tile: Tile,
    night_btn: Button,
    sound_slider: SplitSlider,
    sound_pct_lbl: Label,
    sound_pct_val: Rc<Cell<u8>>,
    display_slider: SplitSlider,
    display_pct_lbl: Label,

    // Sound drill-down
    sound_outputs_box: GtkBox,
    sound_inputs_box: GtkBox,
    sound_apps_box: GtkBox,
    sound_out_slider: SplitSlider,
    sound_in_slider: SplitSlider,

    // Wi-Fi drill-down
    wifi_switch: Switch,
    wifi_switch_guard: Rc<Cell<bool>>,
    wifi_list_box: CascadeBox,
    wifi_has_rows: Rc<Cell<bool>>,
    wifi_pending_cascade: Rc<Cell<bool>>,
    wifi_suppress_cold_cascade: Rc<Cell<bool>>,
    wifi_pw_ssid_lbl: Label,
    wifi_pw_entry: Entry,
    wifi_pw_target: Rc<RefCell<String>>,

    // Bluetooth drill-down
    bt_switch: Switch,
    bt_switch_guard: Rc<Cell<bool>>,
    bt_list_box: CascadeBox,
    bt_has_rows: Rc<Cell<bool>>,
    bt_pending_cascade: Rc<Cell<bool>>,
    bt_suppress_cold_cascade: Rc<Cell<bool>>,

    // Display & Night light drill-down
    display_outputs_box: GtkBox,
    night_switch: Switch,
    night_temp_lbl: Label,
    night_slider: SplitSlider,
    night_ctrl: Rc<RefCell<NightLightController>>,

    // Coffee presets
    coffee_dur_btns: Vec<(Option<u64>, Button)>,
    coffee_status_lbl: Label,
    coffee_off_btn: Button,
    coffee_active: Rc<Cell<bool>>,

    // Live Notifications box + dedicated Notifications subpage
    notif_list_box: GtkBox,
    notif_clear_btn: Button,
    notif_page_list_box: CascadeBox,
    notif_page_clear_btn: Button,
    on_notif_dismiss: Rc<RefCell<Option<Rc<dyn Fn(u32)>>>>,
    on_notif_clear: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
    on_notif_action: Rc<RefCell<Option<Rc<dyn Fn(u32, String)>>>>,

    // Shared state
    on_toast: Rc<dyn Fn(&str, bool)>,
    on_recording_detected: Rc<RefCell<Option<Rc<dyn Fn(bool, u64)>>>>,
    on_subpage_change: Rc<RefCell<Option<Rc<dyn Fn(&'static str)>>>>,
    on_open_power: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
    vol_debounce: Rc<Cell<u64>>,
    bright_debounce: Rc<Cell<u64>>,
    night_debounce: Rc<Cell<u64>>,
}

impl ActionCenterPanel {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        commands: CommandsConfig,
        on_toast: Rc<dyn Fn(&str, bool)>,
        on_close: Rc<dyn Fn()>,
        on_toggle_coffee: Rc<dyn Fn(bool)>,
        on_coffee_duration: Rc<dyn Fn(Option<u64>)>,
        on_toggle_dnd: Rc<dyn Fn(bool)>,
        _on_record: Rc<dyn Fn(RecordMode, bool)>,
    ) -> Self {
        let on_recording_detected: Rc<RefCell<Option<Rc<dyn Fn(bool, u64)>>>> =
            Rc::new(RefCell::new(None));
        let night_ctrl = Rc::new(RefCell::new(NightLightController::new()));
        let vol_debounce = Rc::new(Cell::new(0_u64));
        let bright_debounce = Rc::new(Cell::new(0_u64));
        let night_debounce = Rc::new(Cell::new(0_u64));
        let wifi_switch_guard = Rc::new(Cell::new(false));
        let bt_switch_guard = Rc::new(Cell::new(false));
        let wifi_has_rows = Rc::new(Cell::new(false));
        let wifi_pending_cascade = Rc::new(Cell::new(false));
        let wifi_suppress_cold_cascade = Rc::new(Cell::new(false));
        let bt_has_rows = Rc::new(Cell::new(false));
        let bt_pending_cascade = Rc::new(Cell::new(false));
        let bt_suppress_cold_cascade = Rc::new(Cell::new(false));
        let wifi_pw_target = Rc::new(RefCell::new(String::new()));

        let container = GtkBox::new(Orientation::Vertical, 0);
        container.add_css_class("iv2-panel-root");
        container.set_hexpand(true);
        container.set_vexpand(true);

        let stack = PageStack::new();
        container.append(&stack);

        // ====================================================================
        // MAIN PAGE (03-control-centre.png — Tray row intentionally omitted)
        // ====================================================================
        let main_page = GtkBox::new(Orientation::Vertical, 12);
        main_page.add_css_class("iv2-panel");

        let tiles_grid = Grid::new();
        tiles_grid.set_column_homogeneous(true);
        tiles_grid.set_column_spacing(8);
        tiles_grid.set_row_spacing(8);

        let st_wifi = stack.clone();
        let wifi_toggle_slot: Rc<RefCell<Option<Rc<dyn Fn(bool)>>>> = Rc::new(RefCell::new(None));
        let wts = wifi_toggle_slot.clone();
        let (wifi_w, wifi_tile) = Tile::new(
            "󰤨",
            "Wi-Fi",
            "Checking…",
            move |enable| {
                if let Some(cb) = wts.borrow().as_ref() {
                    cb(enable);
                }
            },
            Some(Rc::new(move || st_wifi.set_visible_child_name("wifi"))),
        );

        let st_bt = stack.clone();
        let bt_toggle_slot: Rc<RefCell<Option<Rc<dyn Fn(bool)>>>> = Rc::new(RefCell::new(None));
        let bts = bt_toggle_slot.clone();
        let (bt_w, bt_tile) = Tile::new(
            "󰂯",
            "Bluetooth",
            "Checking…",
            move |enable| {
                if let Some(cb) = bts.borrow().as_ref() {
                    cb(enable);
                }
            },
            Some(Rc::new(move || st_bt.set_visible_child_name("bt"))),
        );

        let st_cf = stack.clone();
        let coffee_cb = on_toggle_coffee.clone();
        let (coffee_w, coffee_tile) = Tile::new(
            "󰅶",
            "Caffeine",
            "Off",
            move |enable| coffee_cb(enable),
            Some(Rc::new(move || st_cf.set_visible_child_name("coffee"))),
        );

        let dnd_cb = on_toggle_dnd;
        let (dnd_w, dnd_tile) = Tile::new("󰂛", "DND", "Off", move |enable| dnd_cb(enable), None);

        // Compact circular icon-only buttons stacked vertically on the right edge:
        // Night Light (top), Power menu (bottom)
        let quick_col = GtkBox::new(Orientation::Vertical, 8);
        quick_col.set_halign(Align::End);
        quick_col.set_valign(Align::Center);

        let make_quick_btn = |glyph: &str, tooltip: &str| {
            let btn = Button::new();
            btn.add_css_class("iv2-quick-btn");
            btn.set_size_request(56, 56);
            btn.set_halign(Align::Center);
            btn.set_valign(Align::Center);
            btn.set_can_focus(false);
            btn.set_tooltip_text(Some(tooltip));
            let lbl = Label::new(Some(glyph));
            lbl.set_halign(Align::Center);
            lbl.set_valign(Align::Center);
            btn.set_child(Some(&lbl));
            btn
        };

        let night_btn = make_quick_btn("󰖔", "Night light");
        let power_btn = make_quick_btn("󰐥", "Power menu");
        power_btn.add_css_class("power");
        let on_open_power: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        {
            let cb_ref = on_open_power.clone();
            power_btn.connect_clicked(move |_| {
                if let Some(cb) = cb_ref.borrow().as_ref() {
                    cb();
                }
            });
        }

        quick_col.append(&night_btn);
        quick_col.append(&power_btn);

        tiles_grid.set_hexpand(true);
        tiles_grid.attach(&wifi_w, 0, 0, 1, 1);
        tiles_grid.attach(&bt_w, 1, 0, 1, 1);
        tiles_grid.attach(&coffee_w, 0, 1, 1, 1);
        tiles_grid.attach(&dnd_w, 1, 1, 1, 1);

        let top_row = GtkBox::new(Orientation::Horizontal, 8);
        top_row.set_hexpand(true);
        top_row.append(&tiles_grid);
        top_row.append(&quick_col);
        main_page.append(&top_row);

        // Sound box with SplitSlider
        let sound_box = GtkBox::new(Orientation::Vertical, 10);
        sound_box.add_css_class("iv2-box");
        let (sound_hdr, sound_pct_lbl) = make_section_link_with_value("Sound", "sound", &stack);
        let sound_pct_val = Rc::new(Cell::new(50_u8));
        let sound_slider = SplitSlider::new(0.5, "󰕾");
        {
            let lbl = sound_pct_lbl.clone();
            let val = sound_pct_val.clone();
            let sl = sound_slider.clone();
            wire_debounced_slider_with_cb(
                &sound_slider,
                &vol_debounce,
                on_toast.clone(),
                move |pct| {
                    val.set(pct);
                    if !sl.is_muted() {
                        lbl.set_label(&format!("{pct}%"));
                    }
                },
                |pct| system::set_sink_volume(pct),
            );
        }
        sound_box.append(&sound_hdr);
        sound_box.append(&sound_slider.widget);
        main_page.append(&sound_box);

        // Display box with SplitSlider
        let display_box = GtkBox::new(Orientation::Vertical, 10);
        display_box.add_css_class("iv2-box");
        let (display_hdr, display_pct_lbl) =
            make_section_link_with_value("Display", "display", &stack);
        let display_slider = SplitSlider::new(0.5, "󰃠");
        {
            let lbl = display_pct_lbl.clone();
            wire_debounced_slider_with_cb(
                &display_slider,
                &bright_debounce,
                on_toast.clone(),
                move |pct| lbl.set_label(&format!("{}%", pct.max(1))),
                |pct| system::set_brightness(pct.max(1)),
            );
        }
        display_box.append(&display_hdr);
        display_box.append(&display_slider.widget);
        main_page.append(&display_box);

        // Live Notifications box (29, 30, 31, 39) — clickable header opens full date-sorted page
        let notif_box = GtkBox::new(Orientation::Vertical, 8);
        notif_box.add_css_class("iv2-box");
        let notif_hdr = GtkBox::new(Orientation::Horizontal, 6);
        let notif_link = make_section_link("Notifications", "notifications", &stack);
        notif_link.set_hexpand(true);
        let notif_clear_btn = Button::with_label("Clear all");
        notif_clear_btn.add_css_class("iv2-notif-clear");
        notif_clear_btn.set_can_focus(false);
        notif_clear_btn.set_visible(false);
        notif_hdr.append(&notif_link);
        notif_hdr.append(&notif_clear_btn);
        notif_box.append(&notif_hdr);
        let notif_list_box = GtkBox::new(Orientation::Vertical, 6);
        notif_list_box.append(&empty_state(
            "󰂚",
            "No notifications",
            "You're all caught up",
        ));
        notif_box.append(&notif_list_box);
        main_page.append(&notif_box);

        stack.add_named(&main_page, "main", 0);

        // ====================================================================
        // SOUND DRILL-DOWN (05-sound.png)
        // ====================================================================
        let sound_page = GtkBox::new(Orientation::Vertical, 10);
        sound_page.add_css_class("iv2-panel");
        let st_back = stack.clone();
        let (s_hdr, _) = panel_header("Sound", move || st_back.set_visible_child_name("main"), false);
        sound_page.append(&s_hdr);

        let sound_scroll = ScrolledWindow::new();
        sound_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        sound_scroll.set_max_content_height(468);
        sound_scroll.set_vexpand(true);
        sound_scroll.set_propagate_natural_height(true);

        let sound_inner = GtkBox::new(Orientation::Vertical, 10);
        let out_lbl = section_caption("Output");
        let sound_outputs_box = GtkBox::new(Orientation::Vertical, 8);
        let sound_out_slider = SplitSlider::new(0.5, "󰕾");
        {
            let lbl = sound_pct_lbl.clone();
            let val = sound_pct_val.clone();
            let sl = sound_slider.clone();
            wire_debounced_slider_with_cb(
                &sound_out_slider,
                &vol_debounce,
                on_toast.clone(),
                move |pct| {
                    val.set(pct);
                    if !sl.is_muted() {
                        lbl.set_label(&format!("{pct}%"));
                    }
                },
                |pct| system::set_sink_volume(pct),
            );
        }

        let in_lbl = section_caption("Input");
        let sound_inputs_box = GtkBox::new(Orientation::Vertical, 8);
        let sound_in_slider = SplitSlider::new(0.8, "󰍬");

        let apps_lbl = section_caption("Apps");
        let sound_apps_box = GtkBox::new(Orientation::Vertical, 8);

        sound_inner.append(&out_lbl);
        sound_inner.append(&sound_outputs_box);
        sound_inner.append(&sound_out_slider.widget);
        sound_inner.append(&in_lbl);
        sound_inner.append(&sound_inputs_box);
        sound_inner.append(&sound_in_slider.widget);
        sound_inner.append(&apps_lbl);
        sound_inner.append(&sound_apps_box);
        sound_scroll.set_child(Some(&sound_inner));
        sound_page.append(&sound_scroll);
        stack.add_named(&sound_page, "sound", 1);

        // ====================================================================
        // WI-FI DRILL-DOWN (09-wi-fi.png, 33-wi-fi-password.png, 34-wi-fi-off.png)
        // ====================================================================
        let wifi_page = GtkBox::new(Orientation::Vertical, 12);
        wifi_page.add_css_class("iv2-panel");
        // Keep Wi-Fi pinned to its target card height so `Open impala` never rides
        // the shrinking card bottom edge when navigating from a taller main page.
        wifi_page.set_valign(Align::Start);
        wifi_page.set_size_request(-1, 540);
        let st_wb = stack.clone();
        let (w_hdr, w_sw) = panel_header(
            "Wi-Fi",
            move || st_wb.set_visible_child_name("main"),
            true,
        );
        let wifi_switch = w_sw.expect("toggle requested");
        let w_refresh_btn = round_btn("󰑐", "Rescan Wi-Fi");
        w_hdr.insert_child_after(&w_refresh_btn, wifi_switch.prev_sibling().as_ref());
        let w_hdr_slot = SlideItem::new(&w_hdr);
        let wifi_list_box = CascadeBox::new(8);
        let wifi_scroll = ScrolledWindow::new();
        wifi_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        wifi_scroll.set_max_content_height(468);
        wifi_scroll.set_vexpand(true);
        wifi_scroll.set_propagate_natural_height(true);
        wifi_scroll.set_child(Some(&wifi_list_box));
        wifi_page.append(&w_hdr_slot);
        wifi_page.append(&wifi_scroll);
        let impala_btn = action_btn("󰞷  Open impala", ActionStyle::Control);
        impala_btn.set_halign(Align::End);
        {
            let term = commands.terminal.clone();
            let close_cb = on_close.clone();
            let toast_cb = on_toast.clone();
            impala_btn.connect_clicked(move |_| {
                close_cb();
                if let Err(err) = spawn_tui(&term, "impala") {
                    toast_cb(&err, true);
                }
            });
        }
        let impala_slot = SlideItem::new(&impala_btn);
        impala_slot.set_halign(Align::End);
        wifi_page.append(&impala_slot);
        stack.add_named(&wifi_page, "wifi", 1);
        {
            let hr = wifi_has_rows.clone();
            stack.register_cascade(
                "wifi",
                w_hdr_slot,
                wifi_list_box.clone(),
                Some(impala_slot),
                move || hr.get(),
            );
        }

        // Wi-Fi password sub-page (33-wi-fi-password.png)
        let wifi_pw_page = GtkBox::new(Orientation::Vertical, 12);
        wifi_pw_page.add_css_class("iv2-panel");
        let st_pwb = stack.clone();
        let (pw_hdr, _) = panel_header(
            "Join network",
            move || st_pwb.set_visible_child_name("wifi"),
            false,
        );
        let wifi_pw_ssid_lbl = Label::new(Some(""));
        wifi_pw_ssid_lbl.add_css_class("iv2-tile-title");
        wifi_pw_ssid_lbl.set_halign(Align::Start);
        let wifi_pw_entry = Entry::new();
        wifi_pw_entry.add_css_class("iv2-search-field");
        wifi_pw_entry.set_visibility(false);
        wifi_pw_entry.set_placeholder_text(Some("Password"));

        let pw_btns = GtkBox::new(Orientation::Horizontal, 8);
        pw_btns.set_halign(Align::End);
        let pw_cancel = action_btn("Cancel", ActionStyle::Control);
        let pw_join = action_btn("Join", ActionStyle::Primary);
        {
            let st_c = stack.clone();
            let ent = wifi_pw_entry.clone();
            pw_cancel.connect_clicked(move |_| {
                ent.set_text("");
                st_c.set_visible_child_name("wifi");
            });
        }
        pw_btns.append(&pw_cancel);
        pw_btns.append(&pw_join);
        wifi_pw_page.append(&pw_hdr);
        wifi_pw_page.append(&wifi_pw_ssid_lbl);
        wifi_pw_page.append(&wifi_pw_entry);
        wifi_pw_page.append(&pw_btns);
        stack.add_named(&wifi_pw_page, "wifi_pw", 2);

        // ====================================================================
        // BLUETOOTH DRILL-DOWN (10-bluetooth.png)
        // ====================================================================
        let bt_page = GtkBox::new(Orientation::Vertical, 12);
        bt_page.add_css_class("iv2-panel");
        bt_page.set_valign(Align::Start);
        bt_page.set_size_request(-1, 540);
        let st_bb = stack.clone();
        let (b_hdr, b_sw) = panel_header(
            "Bluetooth",
            move || st_bb.set_visible_child_name("main"),
            true,
        );
        let bt_switch = b_sw.expect("toggle requested");
        let b_refresh_btn = round_btn("󰑐", "Rescan Bluetooth");
        b_hdr.insert_child_after(&b_refresh_btn, bt_switch.prev_sibling().as_ref());
        let b_hdr_slot = SlideItem::new(&b_hdr);
        let bt_list_box = CascadeBox::new(8);
        let bt_scroll = ScrolledWindow::new();
        bt_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        bt_scroll.set_max_content_height(468);
        bt_scroll.set_vexpand(true);
        bt_scroll.set_propagate_natural_height(true);
        bt_scroll.set_child(Some(&bt_list_box));
        bt_page.append(&b_hdr_slot);
        bt_page.append(&bt_scroll);
        let bluetui_btn = action_btn("󰞷  Open bluetui", ActionStyle::Control);
        bluetui_btn.set_halign(Align::End);
        {
            let term = commands.terminal.clone();
            let close_cb = on_close.clone();
            let toast_cb = on_toast.clone();
            bluetui_btn.connect_clicked(move |_| {
                close_cb();
                if let Err(err) = spawn_tui(&term, "bluetui") {
                    toast_cb(&err, true);
                }
            });
        }
        let bluetui_slot = SlideItem::new(&bluetui_btn);
        bluetui_slot.set_halign(Align::End);
        bt_page.append(&bluetui_slot);
        stack.add_named(&bt_page, "bt", 1);
        {
            let hr = bt_has_rows.clone();
            stack.register_cascade(
                "bt",
                b_hdr_slot,
                bt_list_box.clone(),
                Some(bluetui_slot),
                move || hr.get(),
            );
        }

        // ====================================================================
        // DISPLAY & NIGHT LIGHT DRILL-DOWN (11-display.png)
        // ====================================================================
        let display_page = GtkBox::new(Orientation::Vertical, 12);
        display_page.add_css_class("iv2-panel");
        let st_db = stack.clone();
        let (d_hdr, _) = panel_header(
            "Display",
            move || st_db.set_visible_child_name("main"),
            false,
        );
        let display_outputs_box = GtkBox::new(Orientation::Vertical, 10);

        let night_box = GtkBox::new(Orientation::Vertical, 10);
        night_box.add_css_class("iv2-box");
        let night_row = GtkBox::new(Orientation::Horizontal, 12);
        night_row.set_valign(Align::Center);
        let night_ico = round_btn("󰖔", "Night light");
        night_ico.add_css_class("iv2-tile-icon");
        let night_col = GtkBox::new(Orientation::Vertical, 1);
        night_col.set_hexpand(true);
        let night_title = Label::new(Some("Night light"));
        night_title.add_css_class("iv2-tile-title");
        night_title.set_halign(Align::Start);
        let night_temp_lbl = Label::new(Some("3700 K"));
        night_temp_lbl.add_css_class("iv2-sub");
        night_temp_lbl.set_halign(Align::Start);
        night_col.append(&night_title);
        night_col.append(&night_temp_lbl);
        let night_switch = Switch::new();
        night_switch.add_css_class("iv2-switch");
        night_switch.set_valign(Align::Center);
        night_switch.set_can_focus(false);
        night_row.append(&night_ico);
        night_row.append(&night_col);
        night_row.append(&night_switch);
        let night_slider = SplitSlider::new(0.55, "󰖔");
        night_box.append(&night_row);
        night_box.append(&night_slider.widget);

        display_page.append(&d_hdr);
        display_page.append(&display_outputs_box);
        display_page.append(&night_box);
        stack.add_named(&display_page, "display", 1);

        // ====================================================================
        // COFFEE PRESETS SUB-PAGE
        // ====================================================================
        let coffee_page = GtkBox::new(Orientation::Vertical, 12);
        coffee_page.add_css_class("iv2-panel");
        let st_cb = stack.clone();
        let (c_hdr, _) = panel_header(
            "Caffeine",
            move || st_cb.set_visible_child_name("main"),
            false,
        );
        let coffee_status_lbl = Label::new(Some("Keep the screen awake for:"));
        coffee_status_lbl.add_css_class("iv2-sub");
        coffee_status_lbl.set_halign(Align::Start);
        let dur_row = GtkBox::new(Orientation::Horizontal, 6);
        let presets: &[(Option<u64>, &str)] = &[
            (Some(300), "5m"),
            (Some(900), "15m"),
            (Some(1800), "30m"),
            (Some(3600), "1h"),
            (None, "∞"),
        ];
        let mut coffee_dur_btns = Vec::new();
        for &(dur, lbl) in presets {
            let b = chip_btn(lbl, false);
            b.set_hexpand(true);
            let cb = on_coffee_duration.clone();
            b.connect_clicked(move |_| cb(dur));
            dur_row.append(&b);
            coffee_dur_btns.push((dur, b));
        }

        // Manual duration type-in row (e.g. "12m", "2h", "1h30m", "45")
        let custom_row = GtkBox::new(Orientation::Horizontal, 8);
        custom_row.add_css_class("iv2-coffee-custom-row");
        let custom_entry = Entry::new();
        custom_entry.add_css_class("iv2-search-field");
        custom_entry.set_placeholder_text(Some("Custom: 12m, 2h, 1h30m, 45"));
        custom_entry.set_hexpand(true);
        let custom_go = action_btn("Start", ActionStyle::Primary);
        let ce_r = custom_entry.clone();
        let cb_custom = on_coffee_duration.clone();
        let t_custom = on_toast.clone();
        let submit_custom: Rc<dyn Fn()> = Rc::new(move || {
            let raw = ce_r.text().to_string();
            match crate::pill_data::parse_duration_secs(&raw) {
                Some(secs) => {
                    ce_r.set_text("");
                    cb_custom(Some(secs));
                }
                None => t_custom("Enter a time like 12m, 2h, 1h30m, or 45", true),
            }
        });
        {
            let sc = submit_custom.clone();
            custom_go.connect_clicked(move |_| sc());
        }
        {
            let sc = submit_custom.clone();
            custom_entry.connect_activate(move |_| sc());
        }
        custom_row.append(&custom_entry);
        custom_row.append(&custom_go);

        let coffee_off_btn = action_btn("Turn off Caffeine", ActionStyle::Danger);
        coffee_off_btn.set_hexpand(true);
        coffee_off_btn.set_visible(false);
        {
            let cb_off = on_toggle_coffee.clone();
            coffee_off_btn.connect_clicked(move |_| cb_off(false));
        }

        coffee_page.append(&c_hdr);
        coffee_page.append(&coffee_status_lbl);
        coffee_page.append(&dur_row);
        coffee_page.append(&custom_row);
        coffee_page.append(&coffee_off_btn);
        stack.add_named(&coffee_page, "coffee", 1);

        // ====================================================================
        // NOTIFICATIONS DRILL-DOWN (sorted newest-first & grouped by date)
        // ====================================================================
        let notif_page = GtkBox::new(Orientation::Vertical, 12);
        notif_page.add_css_class("iv2-panel");
        notif_page.set_valign(Align::Start);
        notif_page.set_size_request(-1, 540);
        let st_nb = stack.clone();
        let (n_hdr, _) = panel_header(
            "Notifications",
            move || st_nb.set_visible_child_name("main"),
            false,
        );
        let notif_page_clear_btn = Button::with_label("Clear all");
        notif_page_clear_btn.add_css_class("iv2-notif-clear");
        notif_page_clear_btn.set_can_focus(false);
        notif_page_clear_btn.set_valign(Align::Center);
        notif_page_clear_btn.set_visible(false);
        n_hdr.append(&notif_page_clear_btn);
        let n_hdr_slot = SlideItem::new(&n_hdr);
        let notif_page_list_box = CascadeBox::new(8);
        notif_page_list_box.append(&empty_state(
            "󰂚",
            "No notifications",
            "You're all caught up",
        ));
        let notif_scroll = ScrolledWindow::new();
        notif_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        notif_scroll.set_max_content_height(468);
        notif_scroll.set_vexpand(true);
        notif_scroll.set_propagate_natural_height(true);
        notif_scroll.set_child(Some(&notif_page_list_box));
        notif_page.append(&n_hdr_slot);
        notif_page.append(&notif_scroll);
        stack.add_named(&notif_page, "notifications", 1);
        stack.register_cascade(
            "notifications",
            n_hdr_slot,
            notif_page_list_box.clone(),
            None,
            || true,
        );

        stack.snap_to("main");

        let panel = Self {
            container,
            stack: stack.clone(),
            main_page,
            wifi_tile,
            bt_tile,
            coffee_tile,
            dnd_tile,
            night_btn,
            sound_slider,
            sound_pct_lbl,
            sound_pct_val,
            display_slider,
            display_pct_lbl,
            sound_outputs_box,
            sound_inputs_box,
            sound_apps_box,
            sound_out_slider,
            sound_in_slider,
            wifi_switch,
            wifi_switch_guard,
            wifi_list_box,
            wifi_has_rows,
            wifi_pending_cascade,
            wifi_suppress_cold_cascade,
            wifi_pw_ssid_lbl,
            wifi_pw_entry,
            wifi_pw_target,
            bt_switch,
            bt_switch_guard,
            bt_list_box,
            bt_has_rows,
            bt_pending_cascade,
            bt_suppress_cold_cascade,
            display_outputs_box,
            night_switch,
            night_temp_lbl,
            night_slider,
            night_ctrl,
            coffee_dur_btns,
            coffee_status_lbl,
            coffee_off_btn,
            coffee_active: Rc::new(Cell::new(false)),
            on_toast,
            on_recording_detected,
            notif_list_box,
            notif_clear_btn,
            notif_page_list_box,
            notif_page_clear_btn,
            on_notif_dismiss: Rc::new(RefCell::new(None)),
            on_notif_clear: Rc::new(RefCell::new(None)),
            on_notif_action: Rc::new(RefCell::new(None)),
            on_subpage_change: Rc::new(RefCell::new(None)),
            on_open_power,
            vol_debounce,
            bright_debounce,
            night_debounce,
        };

        for clr_btn in [panel.notif_clear_btn.clone(), panel.notif_page_clear_btn.clone()] {
            let clear_cb = panel.on_notif_clear.clone();
            clr_btn.connect_clicked(move |_| {
                if let Some(cb) = clear_cb.borrow().as_ref() {
                    cb();
                }
            });
        }

        // Click Sound slider icon -> toggle mute (grey out bar immediately).
        for slider in [panel.sound_slider.clone(), panel.sound_out_slider.clone()] {
            let p_m = panel.clone();
            slider.set_on_icon_click(move || {
                let next_muted = !p_m.sound_slider.is_muted();
                p_m.sound_slider.set_muted(next_muted);
                p_m.sound_out_slider.set_muted(next_muted);
                let ico = if next_muted { "󰝟" } else { "󰕾" };
                p_m.sound_slider.set_icon(ico);
                p_m.sound_out_slider.set_icon(ico);
                p_m.sound_pct_lbl.set_label(&if next_muted {
                    "Muted".to_string()
                } else {
                    format!("{}%", p_m.sound_pct_val.get())
                });
                let t_cb = p_m.on_toast.clone();
                spawn_task(system::toggle_sink_mute, move |res| {
                    if let Err(err) = res {
                        t_cb(&err, true);
                    }
                });
            });
        }

        // Optimistic Wi-Fi & Bluetooth tile toggles with sync + error revert.
        {
            let p_w = panel.clone();
            *wifi_toggle_slot.borrow_mut() = Some(Rc::new(move |enable| {
                p_w.wifi_tile.set_state(
                    enable,
                    if enable { "Turning on…" } else { "Turning off…" },
                    Some(if enable { "󰤨" } else { "󰤮" }),
                );
                p_w.wifi_switch_guard.set(true);
                p_w.wifi_switch.set_state(enable);
                p_w.wifi_switch.set_active(enable);
                p_w.wifi_switch_guard.set(false);
                let p_done = p_w.clone();
                spawn_task(
                    move || system::toggle_wifi(enable),
                    move |res| match res {
                        Ok(()) => {
                            p_done.refresh();
                            if enable {
                                let p_ssid = p_done.clone();
                                glib::timeout_add_local_once(
                                    Duration::from_millis(2200),
                                    move || p_ssid.refresh(),
                                );
                            }
                        }
                        Err(err) => {
                            p_done.wifi_tile.set_state(
                                !enable,
                                if !enable { "On" } else { "Off" },
                                Some(if !enable { "󰤨" } else { "󰤮" }),
                            );
                            p_done.wifi_switch_guard.set(true);
                            p_done.wifi_switch.set_state(!enable);
                            p_done.wifi_switch.set_active(!enable);
                            p_done.wifi_switch_guard.set(false);
                            (p_done.on_toast)(&err, true);
                        }
                    },
                );
            }));
        }
        {
            let p_b = panel.clone();
            *bt_toggle_slot.borrow_mut() = Some(Rc::new(move |enable| {
                p_b.bt_tile.set_state(
                    enable,
                    if enable { "Turning on…" } else { "Turning off…" },
                    Some(if enable { "󰂯" } else { "󰂲" }),
                );
                p_b.bt_switch_guard.set(true);
                p_b.bt_switch.set_state(enable);
                p_b.bt_switch.set_active(enable);
                p_b.bt_switch_guard.set(false);
                let p_done = p_b.clone();
                spawn_task(
                    move || system::toggle_bt(enable),
                    move |res| match res {
                        Ok(()) => p_done.refresh(),
                        Err(err) => {
                            p_done.bt_tile.set_state(
                                !enable,
                                if !enable { "On" } else { "Off" },
                                Some(if !enable { "󰂯" } else { "󰂲" }),
                            );
                            p_done.bt_switch_guard.set(true);
                            p_done.bt_switch.set_state(!enable);
                            p_done.bt_switch.set_active(!enable);
                            p_done.bt_switch_guard.set(false);
                            (p_done.on_toast)(&err, true);
                        }
                    },
                );
            }));
        }

        // Compact Night Light quick button on the main card.
        {
            let p_nl = panel.clone();
            panel.night_btn.connect_clicked(move |_| {
                match p_nl.toggle_night_light() {
                    Ok(on) => (p_nl.on_toast)(
                        if on {
                            "Night light on"
                        } else {
                            "Night light off"
                        },
                        false,
                    ),
                    Err(err) => (p_nl.on_toast)(&err, true),
                }
            });
        }

        // Header rescan buttons for Wi-Fi and Bluetooth (update in place, no cascade replay).
        {
            let p_r = panel.clone();
            let btn_r = w_refresh_btn.clone();
            w_refresh_btn.connect_clicked(move |_| {
                if !p_r.wifi_switch.is_active() {
                    return;
                }
                btn_r.set_sensitive(false);
                let p_done = p_r.clone();
                let b_done = btn_r.clone();
                spawn_task(
                    || {
                        let _ = controls::wifi_scan(controls::DEFAULT_WIFI_IFACE);
                        controls::wifi_list_networks(controls::DEFAULT_WIFI_IFACE)
                    },
                    move |res| {
                        b_done.set_sensitive(true);
                        match res {
                            Ok(nets) => p_done.populate_wifi(&nets),
                            Err(err) => (p_done.on_toast)(&err, true),
                        }
                    },
                );
            });
        }
        {
            let p_r = panel.clone();
            let btn_r = b_refresh_btn.clone();
            b_refresh_btn.connect_clicked(move |_| {
                if !p_r.bt_switch.is_active() {
                    return;
                }
                btn_r.set_sensitive(false);
                let p_done = p_r.clone();
                let b_done = btn_r.clone();
                spawn_task(
                    || {
                        let _ = controls::bt_scan(4);
                        controls::bt_list_devices()
                    },
                    move |res| {
                        b_done.set_sensitive(true);
                        match res {
                            Ok(devs) => p_done.populate_bt(&devs),
                            Err(err) => (p_done.on_toast)(&err, true),
                        }
                    },
                );
            });
        }

        // Wire Wi-Fi password submit
        {
            let p = panel.clone();
            let join_fn = Rc::new(move || {
                let ssid = p.wifi_pw_target.borrow().clone();
                let pw = p.wifi_pw_entry.text().to_string();
                if ssid.is_empty() || pw.is_empty() {
                    return;
                }
                p.wifi_pw_entry.set_text("");
                p.stack.set_visible_child_name("wifi");
                let toast = p.on_toast.clone();
                let p_ref = p.clone();
                spawn_task(
                    move || controls::wifi_connect(controls::DEFAULT_WIFI_IFACE, &ssid, Some(&pw)),
                    move |res| match res {
                        Ok(()) => {
                            toast("Connected to Wi-Fi", false);
                            p_ref.refresh_wifi();
                        }
                        Err(err) => toast(&err, true),
                    },
                );
            });
            let jf1 = join_fn.clone();
            pw_join.connect_clicked(move |_| jf1());
            panel.wifi_pw_entry.connect_activate(move |_| join_fn());
        }

        // Wire Wi-Fi switch
        {
            let p = panel.clone();
            panel.wifi_switch.connect_state_set(move |_, active| {
                if p.wifi_switch_guard.get() {
                    return glib::Propagation::Proceed;
                }
                p.wifi_tile.set_state(
                    active,
                    if active { "Turning on…" } else { "Turning off…" },
                    Some(if active { "󰤨" } else { "󰤮" }),
                );
                let t = p.on_toast.clone();
                let p_r = p.clone();
                spawn_task(
                    move || system::toggle_wifi(active),
                    move |res| {
                        if let Err(err) = res {
                            t(&err, true);
                        }
                        p_r.refresh();
                        p_r.refresh_wifi();
                    },
                );
                glib::Propagation::Proceed
            });
        }

        // Wire Bluetooth switch
        {
            let p = panel.clone();
            panel.bt_switch.connect_state_set(move |_, active| {
                if p.bt_switch_guard.get() {
                    return glib::Propagation::Proceed;
                }
                p.bt_tile.set_state(
                    active,
                    if active { "Turning on…" } else { "Turning off…" },
                    Some(if active { "󰂯" } else { "󰂲" }),
                );
                let t = p.on_toast.clone();
                let p_r = p.clone();
                spawn_task(
                    move || system::toggle_bt(active),
                    move |res| {
                        if let Err(err) = res {
                            t(&err, true);
                        }
                        p_r.refresh();
                        p_r.refresh_bt();
                    },
                );
                glib::Propagation::Proceed
            });
        }

        // Wire Night light switch + warmth slider (6500K cool -> 1500K warm)
        {
            let nc = panel.night_ctrl.clone();
            let toast = panel.on_toast.clone();
            let ico = night_ico.clone();
            let nb = panel.night_btn.clone();
            panel.night_switch.connect_state_set(move |_, active| {
                match nc.borrow_mut().set_enabled(active) {
                    Ok(on) => {
                        if on {
                            ico.add_css_class("active");
                            nb.add_css_class("active");
                        } else {
                            ico.remove_css_class("active");
                            nb.remove_css_class("active");
                        }
                    }
                    Err(err) => toast(&err, true),
                }
                glib::Propagation::Proceed
            });
        }
        {
            let nc = panel.night_ctrl.clone();
            let lbl = panel.night_temp_lbl.clone();
            let deb = panel.night_debounce.clone();
            let toast = panel.on_toast.clone();
            let last_sent = Rc::new(Cell::new(
                std::time::Instant::now() - Duration::from_millis(200),
            ));
            let latest_temp = Rc::new(Cell::new(3700_u32));
            panel.night_slider.set_on_change(move |frac| {
                // Left = warmer (1500K), Right = cooler (6500K) — matches intuitive warmth slider.
                // Throttle (~50ms) so colour temperature glides live while dragging.
                let temp = (1500.0 + frac.clamp(0.0, 1.0) * 5000.0).round() as u32;
                lbl.set_label(&format!("{temp} K"));
                latest_temp.set(temp);
                let tok = deb.get().wrapping_add(1);
                deb.set(tok);
                let now = std::time::Instant::now();
                if now.duration_since(last_sent.get()) >= Duration::from_millis(50) {
                    last_sent.set(now);
                    if let Err(err) = nc.borrow_mut().set_temp(temp) {
                        toast(&err, true);
                    }
                    return;
                }
                let deb_r = deb.clone();
                let nc_r = nc.clone();
                let t_r = toast.clone();
                let last_r = last_sent.clone();
                let lt_r = latest_temp.clone();
                glib::timeout_add_local_once(Duration::from_millis(55), move || {
                    if deb_r.get() != tok {
                        return;
                    }
                    last_r.set(std::time::Instant::now());
                    if let Err(err) = nc_r.borrow_mut().set_temp(lt_r.get()) {
                        t_r(&err, true);
                    }
                });
            });
        }

        // Load drill-down contents lazily whenever the user navigates to them.
        {
            let p = panel.clone();
            panel.stack.set_on_change(move |page, _dir, instant| {
                if instant && page == "wifi" {
                    p.wifi_suppress_cold_cascade.set(true);
                }
                if instant && page == "bt" {
                    p.bt_suppress_cold_cascade.set(true);
                }
                if page != "wifi" {
                    p.wifi_pending_cascade.set(false);
                }
                if page != "bt" {
                    p.bt_pending_cascade.set(false);
                }
                match page {
                    "sound" => p.refresh_sound(),
                    "wifi" => p.refresh_wifi(),
                    "bt" => p.refresh_bt(),
                    "display" => p.refresh_display(),
                    _ => {}
                }
                p.emit_subpage_mode();
            });
        }

        panel
    }

    pub fn set_on_subpage_change<F: Fn(&'static str) + 'static>(&self, cb: F) {
        *self.on_subpage_change.borrow_mut() = Some(Rc::new(cb));
    }

    pub fn set_on_open_power<F: Fn() + 'static>(&self, cb: F) {
        *self.on_open_power.borrow_mut() = Some(Rc::new(cb));
    }

    fn current_mode_class(&self) -> &'static str {
        match self.stack.visible_child_name().as_deref() {
            Some("coffee") if self.coffee_active.get() => "coffee-active-card-mode",
            Some("coffee") => "coffee-card-mode",
            Some("wifi") | Some("bt") => "list-card-mode",
            Some("wifi_pw") => "wifi-pw-card-mode",
            Some("main") => "main-card-mode",
            _ => "compact-card-mode",
        }
    }

    pub fn main_height(&self) -> i32 {
        let (min_h, nat_h, _, _) = self.main_page.measure(Orientation::Vertical, 430);
        min_h.max(nat_h).clamp(420, 620)
    }

    fn emit_subpage_mode(&self) {
        let cls = self.current_mode_class();
        if let Some(cb) = self.on_subpage_change.borrow().as_ref() {
            cb(cls);
        }
    }

    pub fn set_on_recording_detected(&self, cb: impl Fn(bool, u64) + 'static) {
        *self.on_recording_detected.borrow_mut() = Some(Rc::new(cb));
    }

    pub fn refresh(&self) {
        let p = self.clone();
        spawn_task(
            system::probe_snapshot,
            move |snap| p.apply_snapshot(&snap),
        );
    }

    pub fn apply_snapshot(&self, snap: &SystemSnapshot) {
        if let Some(sink) = snap.sink {
            let pct = sink.percent as f64 / 100.0;
            let is_muted = sink.muted;
            let ico = if is_muted || sink.percent == 0 {
                "󰝟"
            } else {
                "󰕾"
            };
            self.sound_pct_val.set(sink.percent);
            self.sound_pct_lbl.set_label(&if is_muted {
                "Muted".to_string()
            } else {
                format!("{}%", sink.percent)
            });
            self.sound_slider.set_value(pct);
            self.sound_slider.set_muted(is_muted);
            self.sound_slider.set_icon(ico);
            self.sound_out_slider.set_value(pct);
            self.sound_out_slider.set_muted(is_muted);
            self.sound_out_slider.set_icon(ico);
        }
        if let Some(src) = snap.source {
            self.sound_in_slider.set_value(src.percent as f64 / 100.0);
        }
        if let Some(bright) = snap.brightness_pct {
            self.display_slider.set_value(bright as f64 / 100.0);
            self.display_pct_lbl.set_label(&format!("{bright}%"));
        }

        let wifi_sub = if snap.wifi.powered {
            snap.wifi
                .connected_label
                .as_deref()
                .unwrap_or("On")
                .to_string()
        } else {
            "Off".to_string()
        };
        let wifi_glyph = if snap.wifi.powered {
            system::wifi_signal_glyph(snap.wifi.signal_bars.unwrap_or(4))
        } else {
            "󰤮"
        };
        self.wifi_tile.set_state(
            snap.wifi.powered,
            &wifi_sub,
            Some(wifi_glyph),
        );
        self.wifi_switch_guard.set(true);
        self.wifi_switch.set_state(snap.wifi.powered);
        self.wifi_switch.set_active(snap.wifi.powered);
        self.wifi_switch_guard.set(false);

        let bt_sub = if snap.bt.powered { "On" } else { "Off" };
        self.bt_tile.set_state(
            snap.bt.powered,
            bt_sub,
            Some(if snap.bt.powered { "󰂯" } else { "󰂲" }),
        );
        self.bt_switch_guard.set(true);
        self.bt_switch.set_state(snap.bt.powered);
        self.bt_switch.set_active(snap.bt.powered);
        self.bt_switch_guard.set(false);

        if let Some(dnd) = snap.dnd_paused {
            self.set_dnd_ui(dnd);
        }
        if let Some(cb) = self.on_recording_detected.borrow().as_ref() {
            cb(snap.recording, snap.recording_secs);
        }
    }

    pub fn set_coffee_ui(&self, enabled: bool, remaining_secs: Option<u64>, selected: Option<u64>) {
        let sub = if enabled {
            match remaining_secs {
                Some(s) => system::format_elapsed_mm_ss(s),
                None => "On".to_string(),
            }
        } else {
            "Off".to_string()
        };
        let was_active = self.coffee_active.replace(enabled);
        self.coffee_tile.set_state(enabled, &sub, None);
        self.coffee_off_btn.set_visible(enabled);
        if enabled {
            let status_txt = match remaining_secs {
                Some(s) => format!("Awake · {} remaining", system::format_elapsed_mm_ss(s)),
                None => "Awake · no time limit".to_string(),
            };
            self.coffee_status_lbl.set_label(&status_txt);
            self.coffee_status_lbl.add_css_class("iv2-accent-text");
        } else {
            self.coffee_status_lbl
                .set_label("Keep the screen awake for:");
            self.coffee_status_lbl.remove_css_class("iv2-accent-text");
        }
        if was_active != enabled && self.stack.visible_child_name().as_deref() == Some("coffee") {
            self.emit_subpage_mode();
        }
        for (dur, btn) in &self.coffee_dur_btns {
            if enabled && *dur == selected {
                btn.add_css_class("active");
            } else {
                btn.remove_css_class("active");
            }
        }
    }

    pub fn set_wifi_signal(&self, bars: u8) {
        if self.wifi_tile.is_on.get() {
            if let Some(lbl) = self
                .wifi_tile
                .icon_btn
                .child()
                .and_then(|w| w.downcast::<Label>().ok())
            {
                lbl.set_label(system::wifi_signal_glyph(bars));
            }
        }
    }

    pub fn set_dnd_ui(&self, enabled: bool) {
        self.dnd_tile
            .set_state(enabled, if enabled { "On" } else { "Off" }, None);
    }

    pub fn set_notification_callbacks(
        &self,
        on_dismiss: impl Fn(u32) + 'static,
        on_clear: impl Fn() + 'static,
        on_action: impl Fn(u32, String) + 'static,
    ) {
        *self.on_notif_dismiss.borrow_mut() = Some(Rc::new(on_dismiss));
        *self.on_notif_clear.borrow_mut() = Some(Rc::new(on_clear));
        *self.on_notif_action.borrow_mut() = Some(Rc::new(on_action));
    }

    pub fn update_notifications(&self, items: &[NotificationItem]) {
        clear_box(&self.notif_list_box);
        self.notif_page_list_box.remove_all();

        let mut active: Vec<&NotificationItem> = items.iter().filter(|n| !n.dismissed).collect();
        active.sort_by(|a, b| {
            b.created_epoch_secs
                .cmp(&a.created_epoch_secs)
                .then_with(|| b.id.cmp(&a.id))
        });

        if active.is_empty() {
            self.notif_clear_btn.set_visible(false);
            self.notif_page_clear_btn.set_visible(false);
            self.notif_list_box.append(&empty_state(
                "󰂚",
                "No notifications",
                "You're all caught up",
            ));
            self.notif_page_list_box.append(&empty_state(
                "󰂚",
                "No notifications",
                "You're all caught up",
            ));
            if self.stack.visible_child_name().as_deref() == Some("main") {
                self.emit_subpage_mode();
            }
            return;
        }
        self.notif_clear_btn.set_visible(true);
        self.notif_page_clear_btn.set_visible(true);

        // Compact preview on the main Control centre card (latest 2).
        for item in active.iter().take(2) {
            self.notif_list_box.append(&self.build_notif_card(item, false));
        }

        // Full Notifications subpage grouped by local date (newest first).
        let today = glib::DateTime::now_local().ok();
        let mut last_bucket: Option<String> = None;
        for item in &active {
            let bucket = format_notif_date_bucket(item.created_epoch_secs, today.as_ref());
            if last_bucket.as_deref() != Some(bucket.as_str()) {
                let hdr = section_caption(&bucket);
                self.notif_page_list_box.append(&hdr);
                last_bucket = Some(bucket);
            }
            self.notif_page_list_box
                .append(&self.build_notif_card(item, true));
        }
        if self.stack.visible_child_name().as_deref() == Some("main") {
            self.emit_subpage_mode();
        }
    }

    fn build_notif_card(&self, item: &NotificationItem, show_time: bool) -> GtkBox {
        let card = GtkBox::new(Orientation::Vertical, 6);
        card.add_css_class("iv2-notif-item");
        if item.urgency == Urgency::Critical {
            card.add_css_class("critical");
        }
        let top = GtkBox::new(Orientation::Horizontal, 10);
        let badge = Label::new(Some(if item.urgency == Urgency::Critical {
            "!"
        } else {
            item.icon_glyph
        }));
        badge.add_css_class("iv2-notif-badge");
        if item.urgency == Urgency::Critical {
            badge.add_css_class("critical");
        }
        badge.set_size_request(32, 32);
        badge.set_valign(Align::Center);

        let col = GtkBox::new(Orientation::Vertical, 1);
        col.set_hexpand(true);
        let title_row = GtkBox::new(Orientation::Horizontal, 6);
        let sum = Label::new(Some(&item.summary));
        sum.add_css_class("iv2-tile-title");
        sum.set_halign(Align::Start);
        sum.set_hexpand(true);
        sum.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        title_row.append(&sum);
        if show_time {
            let ts = format_notif_time(item.created_epoch_secs);
            if !ts.is_empty() {
                let time_lbl = Label::new(Some(&ts));
                time_lbl.add_css_class("iv2-meta");
                time_lbl.set_halign(Align::End);
                title_row.append(&time_lbl);
            }
        }
        col.append(&title_row);
        if !item.body.is_empty() {
            let b = Label::new(Some(&item.body));
            b.add_css_class("iv2-meta");
            b.set_halign(Align::Start);
            b.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            col.append(&b);
        }

        let dismiss = Button::with_label("×");
        dismiss.add_css_class("iv2-notif-dismiss");
        dismiss.set_can_focus(false);
        dismiss.set_valign(Align::Center);
        let nid = item.id;
        let dis_cb = self.on_notif_dismiss.clone();
        dismiss.connect_clicked(move |_| {
            if let Some(cb) = dis_cb.borrow().as_ref() {
                cb(nid);
            }
        });

        top.append(&badge);
        top.append(&col);
        top.append(&dismiss);
        card.append(&top);

        if !item.actions.is_empty() {
            let acts = GtkBox::new(Orientation::Horizontal, 6);
            acts.set_halign(Align::End);
            for (ai, act) in item.actions.iter().take(2).enumerate() {
                let ab = Button::with_label(&act.label);
                ab.add_css_class(if ai == item.actions.len().min(2) - 1 {
                    "iv2-drop-go"
                } else {
                    "iv2-drop-act"
                });
                ab.add_css_class("iv2-notif-act");
                ab.set_can_focus(false);
                let key = act.key.clone();
                let act_cb = self.on_notif_action.clone();
                ab.connect_clicked(move |_| {
                    if let Some(cb) = act_cb.borrow().as_ref() {
                        cb(nid, key.clone());
                    }
                });
                acts.append(&ab);
            }
            card.append(&acts);
        }
        card
    }

    pub fn set_recording_ui(&self, _active: bool, _secs: u64) {}

    pub fn open_subpage(&self, page: &str) {
        self.open_subpage_with_snap(page, false);
    }

    pub fn open_subpage_instant(&self, page: &str) {
        self.open_subpage_with_snap(page, true);
    }

    fn open_subpage_with_snap(&self, page: &str, instant: bool) {
        let already = self.stack.visible_child_name().as_deref() == Some(page);
        if instant {
            if page == "wifi" {
                self.wifi_suppress_cold_cascade.set(true);
                self.wifi_pending_cascade.set(false);
            }
            if page == "bt" {
                self.bt_suppress_cold_cascade.set(true);
                self.bt_pending_cascade.set(false);
            }
            self.stack.snap_to(page);
        } else {
            self.stack.set_visible_child_name(page);
        }
        if already {
            match page {
                "sound" => self.refresh_sound(),
                "wifi" => self.refresh_wifi(),
                "bt" => self.refresh_bt(),
                "display" => self.refresh_display(),
                _ => {}
            }
            self.emit_subpage_mode();
        } else if instant {
            self.emit_subpage_mode();
        }
    }

    pub fn adopt_night_light(&self) {
        let on = self.night_ctrl.borrow_mut().adopt_existing();
        if !on {
            return;
        }
        let temp = self.night_ctrl.borrow().temp_k();
        let frac = ((temp as f64 - 1500.0) / 5000.0).clamp(0.0, 1.0);
        self.night_temp_lbl.set_label(&format!("{temp} K"));
        self.night_slider.set_value(frac);
        self.night_btn.add_css_class("active");
        self.night_switch.set_state(true);
        self.night_switch.set_active(true);
    }

    pub fn toggle_night_light(&self) -> Result<bool, String> {
        let next = !self.night_ctrl.borrow_mut().is_enabled();
        let on = self.night_ctrl.borrow_mut().set_enabled(next)?;
        self.night_switch.set_state(on);
        self.night_switch.set_active(on);
        if on {
            self.night_btn.add_css_class("active");
        } else {
            self.night_btn.remove_css_class("active");
        }
        Ok(on)
    }

    pub fn reset_power_confirms(&self) {
        self.wifi_pending_cascade.set(false);
        self.bt_pending_cascade.set(false);
        self.stack.snap_to("main");
    }

    /// Navigate back one level inside Control centre (used by `Alt+Esc`).
    pub fn go_back(&self) -> bool {
        match self.stack.visible_child_name().as_deref() {
            Some("wifi_pw") => {
                self.stack.set_visible_child_name("wifi");
                true
            }
            Some("sound" | "wifi" | "bt" | "display" | "coffee" | "notifications") => {
                self.stack.set_visible_child_name("main");
                true
            }
            _ => false,
        }
    }

    fn refresh_sound(&self) {
        let p = self.clone();
        spawn_task(
            || {
                (
                    controls::audio_list_sinks().unwrap_or_default(),
                    controls::audio_list_sources().unwrap_or_default(),
                    controls::audio_list_app_streams().unwrap_or_default(),
                )
            },
            move |(sinks, sources, apps)| {
                p.populate_sound(&sinks, &sources, &apps);
            },
        );
    }

    fn populate_sound(&self, sinks: &[AudioDevice], sources: &[AudioDevice], apps: &[AudioAppStream]) {
        clear_box(&self.sound_outputs_box);
        for s in sinks {
            let row = GtkBox::new(Orientation::Horizontal, 12);
            row.add_css_class("iv2-row");
            let ico = round_btn("󰕾", &s.description);
            if s.is_default {
                ico.add_css_class("active");
            }
            let lbl = Label::new(Some(&s.description));
            lbl.add_css_class("iv2-tile-title");
            lbl.set_halign(Align::Start);
            lbl.set_hexpand(true);
            lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            let name = s.name.clone();
            let p_r = self.clone();
            let toast = self.on_toast.clone();
            ico.connect_clicked(move |_| {
                let n = name.clone();
                let p_c = p_r.clone();
                let t = toast.clone();
                spawn_task(
                    move || controls::audio_set_default_sink(&n),
                    move |res| match res {
                        Ok(()) => p_c.refresh_sound(),
                        Err(err) => t(&err, true),
                    },
                );
            });
            row.append(&ico);
            row.append(&lbl);
            if s.is_default {
                let chk = Label::new(Some("✓"));
                chk.add_css_class("iv2-accent-text");
                row.append(&chk);
            }
            self.sound_outputs_box.append(&row);
        }

        clear_box(&self.sound_inputs_box);
        if sources.is_empty() {
            let empty = Label::new(Some("No microphone detected"));
            empty.add_css_class("iv2-sub");
            empty.set_halign(Align::Start);
            self.sound_inputs_box.append(&empty);
        } else {
            for s in sources {
                let row = GtkBox::new(Orientation::Horizontal, 12);
                row.add_css_class("iv2-row");
                let ico = round_btn("󰍬", &s.description);
                if s.is_default {
                    ico.add_css_class("active");
                }
                let lbl = Label::new(Some(&s.description));
                lbl.add_css_class("iv2-tile-title");
                lbl.set_halign(Align::Start);
                lbl.set_hexpand(true);
                let name = s.name.clone();
                let p_r = self.clone();
                ico.connect_clicked(move |_| {
                    let n = name.clone();
                    let p_c = p_r.clone();
                    spawn_task(
                        move || controls::audio_set_default_source(&n),
                        move |_| p_c.refresh_sound(),
                    );
                });
                row.append(&ico);
                row.append(&lbl);
                self.sound_inputs_box.append(&row);
            }
        }

        clear_box(&self.sound_apps_box);
        if apps.is_empty() {
            let empty = Label::new(Some("No apps playing audio"));
            empty.add_css_class("iv2-sub");
            empty.set_halign(Align::Start);
            self.sound_apps_box.append(&empty);
        } else {
            for app in apps {
                let card = GtkBox::new(Orientation::Vertical, 8);
                card.add_css_class("iv2-box");
                let lbl = Label::new(Some(&app.name));
                lbl.add_css_class("iv2-tile-title");
                lbl.set_halign(Align::Start);
                let slider = SplitSlider::new(app.volume_pct as f64 / 100.0, "󰕾");
                let idx = app.index;
                let deb = Rc::new(Cell::new(0_u64));
                wire_debounced_slider(&slider, &deb, self.on_toast.clone(), move |pct| {
                    controls::audio_set_app_volume(idx, pct)
                });
                card.append(&lbl);
                card.append(&slider.widget);
                self.sound_apps_box.append(&card);
            }
        }
    }

    fn refresh_wifi(&self) {
        let p = self.clone();
        if !self.wifi_switch.is_active() {
            self.wifi_pending_cascade.set(false);
            self.wifi_has_rows.set(false);
            self.wifi_suppress_cold_cascade.set(false);
            self.wifi_list_box.cancel_cascade();
            self.wifi_list_box.remove_all();
            self.wifi_list_box.append(&empty_state(
                "󰤮",
                "Wi-Fi is off",
                "Turn on Wi-Fi to see nearby networks",
            ));
            return;
        }
        if !self.wifi_has_rows.get() {
            self.wifi_list_box.cancel_cascade();
            self.wifi_list_box.remove_all();
            self.wifi_list_box.append(&empty_state(
                "󰤨",
                "Scanning…",
                "Looking for nearby networks",
            ));
            if !self.wifi_suppress_cold_cascade.replace(false) {
                self.wifi_pending_cascade.set(true);
                self.wifi_list_box
                    .trigger_cascade(crate::page_stack::NEW_DELAY_MS);
            }
        }
        spawn_task(
            || controls::wifi_list_networks(controls::DEFAULT_WIFI_IFACE),
            move |res| match res {
                Ok(nets) => p.populate_wifi(&nets),
                Err(err) => {
                    p.wifi_pending_cascade.set(false);
                    p.wifi_has_rows.set(false);
                    p.wifi_list_box.cancel_cascade();
                    p.wifi_list_box.remove_all();
                    p.wifi_list_box
                        .append(&empty_state("󰤮", "Couldn't load Wi-Fi", &err));
                }
            },
        );
    }

    fn populate_wifi(&self, nets: &[WifiNetwork]) {
        let want_cascade = self.wifi_pending_cascade.replace(false)
            && !nets.is_empty()
            && self.stack.visible_child_name().as_deref() == Some("wifi");
        self.wifi_list_box.remove_all();
        if nets.is_empty() {
            self.wifi_has_rows.set(false);
            self.wifi_list_box.cancel_cascade();
            self.wifi_list_box.append(&empty_state(
                "󰤮",
                "No networks found",
                "Try again in a moment",
            ));
            return;
        }
        self.wifi_has_rows.set(true);
        for net in nets {
            let row = GtkBox::new(Orientation::Horizontal, 12);
            row.add_css_class("iv2-row");
            let ico = round_btn(system::wifi_signal_glyph(net.signal_bars), &net.ssid);
            if net.connected {
                ico.add_css_class("active");
            }
            let col = GtkBox::new(Orientation::Vertical, 1);
            col.set_hexpand(true);
            let title = Label::new(Some(&net.ssid));
            title.add_css_class("iv2-tile-title");
            title.set_halign(Align::Start);
            title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            let sub_text = if net.connected {
                format!("Connected · {}", net.security)
            } else if net.saved {
                format!("Saved · {}", net.security)
            } else {
                net.security.clone()
            };
            let sub = Label::new(Some(&sub_text));
            sub.add_css_class("iv2-sub");
            sub.set_halign(Align::Start);
            col.append(&title);
            col.append(&sub);

            let btn = chip_btn(
                if net.connected {
                    "Disconnect"
                } else if net.saved || net.security.eq_ignore_ascii_case("open") {
                    "Connect"
                } else {
                    "Join"
                },
                false,
            );
            let p_r = self.clone();
            let net_c = net.clone();
            let toast = self.on_toast.clone();
            btn.connect_clicked(move |_| {
                if net_c.connected {
                    let p_c = p_r.clone();
                    let t = toast.clone();
                    spawn_task(
                        || controls::wifi_disconnect(controls::DEFAULT_WIFI_IFACE),
                        move |res| {
                            if let Err(err) = res {
                                t(&err, true);
                            }
                            p_c.refresh_wifi();
                        },
                    );
                } else if net_c.saved || net_c.security.eq_ignore_ascii_case("open") {
                    let ssid = net_c.ssid.clone();
                    let p_c = p_r.clone();
                    let t = toast.clone();
                    spawn_task(
                        move || controls::wifi_connect(controls::DEFAULT_WIFI_IFACE, &ssid, None),
                        move |res| {
                            if let Err(err) = res {
                                t(&err, true);
                            }
                            p_c.refresh_wifi();
                        },
                    );
                } else {
                    *p_r.wifi_pw_target.borrow_mut() = net_c.ssid.clone();
                    p_r.wifi_pw_ssid_lbl.set_label(&net_c.ssid);
                    p_r.wifi_pw_entry.set_text("");
                    p_r.stack.set_visible_child_name("wifi_pw");
                    p_r.wifi_pw_entry.grab_focus();
                }
            });

            row.append(&ico);
            row.append(&col);
            row.append(&btn);
            self.wifi_list_box.append(&row);
        }
        if want_cascade {
            self.wifi_list_box.trigger_cascade(0.0);
        }
    }

    fn refresh_bt(&self) {
        let p = self.clone();
        if !self.bt_switch.is_active() {
            self.bt_pending_cascade.set(false);
            self.bt_has_rows.set(false);
            self.bt_suppress_cold_cascade.set(false);
            self.bt_list_box.cancel_cascade();
            self.bt_list_box.remove_all();
            self.bt_list_box.append(&empty_state(
                "󰂲",
                "Bluetooth is off",
                "Turn on Bluetooth to connect devices",
            ));
            return;
        }
        if !self.bt_has_rows.get() {
            self.bt_list_box.cancel_cascade();
            self.bt_list_box.remove_all();
            self.bt_list_box.append(&empty_state(
                "󰂯",
                "Scanning…",
                "Looking for nearby devices",
            ));
            if !self.bt_suppress_cold_cascade.replace(false) {
                self.bt_pending_cascade.set(true);
                self.bt_list_box
                    .trigger_cascade(crate::page_stack::NEW_DELAY_MS);
            }
        }
        spawn_task(controls::bt_list_devices, move |res| match res {
            Ok(devs) => p.populate_bt(&devs),
            Err(err) => {
                p.bt_pending_cascade.set(false);
                p.bt_has_rows.set(false);
                p.bt_list_box.cancel_cascade();
                p.bt_list_box.remove_all();
                p.bt_list_box
                    .append(&empty_state("󰂲", "Couldn't load Bluetooth", &err));
            }
        });
    }

    fn populate_bt(&self, devs: &[BtDevice]) {
        let want_cascade = self.bt_pending_cascade.replace(false)
            && !devs.is_empty()
            && self.stack.visible_child_name().as_deref() == Some("bt");
        self.bt_list_box.remove_all();
        if devs.is_empty() {
            self.bt_has_rows.set(false);
            self.bt_list_box.cancel_cascade();
            self.bt_list_box.append(&empty_state(
                "󰂯",
                "No devices found",
                "Put a device in pairing mode and reopen",
            ));
            return;
        }
        self.bt_has_rows.set(true);
        for dev in devs {
            let row = GtkBox::new(Orientation::Horizontal, 12);
            row.add_css_class("iv2-row");
            let ico = round_btn(if dev.connected { "󰂱" } else { "󰋋" }, &dev.name);
            if dev.connected {
                ico.add_css_class("active");
            }
            let col = GtkBox::new(Orientation::Vertical, 1);
            col.set_hexpand(true);
            let title = Label::new(Some(&dev.name));
            title.add_css_class("iv2-tile-title");
            title.set_halign(Align::Start);
            title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            let sub_text = if dev.connected {
                match dev.battery_pct {
                    Some(b) => format!("Connected · {b}%"),
                    None => "Connected".to_string(),
                }
            } else if dev.paired {
                "Saved".to_string()
            } else {
                "Not paired".to_string()
            };
            let sub = Label::new(Some(&sub_text));
            sub.add_css_class("iv2-sub");
            sub.set_halign(Align::Start);
            col.append(&title);
            col.append(&sub);

            let btn = chip_btn(
                if dev.connected {
                    "Disconnect"
                } else if dev.paired {
                    "Connect"
                } else {
                    "Pair"
                },
                false,
            );
            let mac = dev.mac.clone();
            let connected = dev.connected;
            let paired = dev.paired;
            let p_r = self.clone();
            let toast = self.on_toast.clone();
            btn.connect_clicked(move |_| {
                let m = mac.clone();
                let p_c = p_r.clone();
                let t = toast.clone();
                spawn_task(
                    move || {
                        if connected {
                            controls::bt_disconnect(&m)
                        } else if paired {
                            controls::bt_connect(&m)
                        } else {
                            controls::bt_pair_and_trust(&m)
                        }
                    },
                    move |res| {
                        if let Err(err) = res {
                            t(&err, true);
                        }
                        p_c.refresh_bt();
                    },
                );
            });
            row.append(&ico);
            row.append(&col);
            row.append(&btn);
            self.bt_list_box.append(&row);
        }
        if want_cascade {
            self.bt_list_box.trigger_cascade(0.0);
        }
    }

    fn refresh_display(&self) {
        let p = self.clone();
        spawn_task(controls::display_list_outputs, move |res| {
            if let Ok(outputs) = res {
                p.populate_display(&outputs);
            }
        });
    }

    fn populate_display(&self, outputs: &[DisplayOutput]) {
        clear_box(&self.display_outputs_box);
        for out in outputs {
            let card = GtkBox::new(Orientation::Vertical, 10);
            card.add_css_class("iv2-box");

            let hdr = GtkBox::new(Orientation::Horizontal, 12);
            let ico = round_btn("󰍹", &out.name);
            if out.active {
                ico.add_css_class("active");
            }
            let col = GtkBox::new(Orientation::Vertical, 1);
            let title = Label::new(Some(&out.name));
            title.add_css_class("iv2-tile-title");
            title.set_halign(Align::Start);
            let sub = Label::new(Some(&format!(
                "{}×{} · {} Hz",
                out.width, out.height, out.refresh_hz
            )));
            sub.add_css_class("iv2-sub");
            sub.set_halign(Align::Start);
            col.append(&title);
            col.append(&sub);
            hdr.append(&ico);
            hdr.append(&col);
            card.append(&hdr);

            let scales = GtkBox::new(Orientation::Horizontal, 6);
            for &sc in &[1.0_f64, 1.25, 1.5, 2.0] {
                let active = (out.scale - sc).abs() < 0.05;
                let btn = chip_btn(&format!("{sc}×"), active);
                let name = out.name.clone();
                let toast = self.on_toast.clone();
                let p_r = self.clone();
                btn.connect_clicked(move |_| {
                    let n = name.clone();
                    let t = toast.clone();
                    let p_c = p_r.clone();
                    spawn_task(
                        move || controls::display_set_scale(&n, sc),
                        move |res| match res {
                            Ok(()) => p_c.refresh_display(),
                            Err(err) => t(&err, true),
                        },
                    );
                });
                scales.append(&btn);
            }
            card.append(&scales);
            self.display_outputs_box.append(&card);
        }
    }
}

fn make_section_link(title: &str, target: &'static str, stack: &PageStack) -> Button {
    let (btn, _) = make_section_link_inner(title, target, stack, false);
    btn
}

fn make_section_link_with_value(
    title: &str,
    target: &'static str,
    stack: &PageStack,
) -> (Button, Label) {
    let (btn, val) = make_section_link_inner(title, target, stack, true);
    (btn, val.expect("value label requested"))
}

fn make_section_link_inner(
    title: &str,
    target: &'static str,
    stack: &PageStack,
    with_value: bool,
) -> (Button, Option<Label>) {
    let row = GtkBox::new(Orientation::Horizontal, 6);
    let lbl = Label::new(Some(title));
    lbl.add_css_class("iv2-tile-title");
    lbl.set_halign(Align::Start);
    lbl.set_hexpand(true);
    row.append(&lbl);
    let val_lbl = if with_value {
        let vl = Label::new(Some(""));
        vl.add_css_class("iv2-sub");
        vl.set_margin_end(4);
        row.append(&vl);
        Some(vl)
    } else {
        None
    };
    let chev = Label::new(Some("󰅂"));
    chev.add_css_class("iv2-sub");
    row.append(&chev);

    let btn = Button::new();
    btn.add_css_class("iv2-tile-text");
    btn.set_can_focus(false);
    btn.set_child(Some(&row));
    let st = stack.clone();
    btn.connect_clicked(move |_| st.set_visible_child_name(target));
    (btn, val_lbl)
}

fn section_caption(text: &str) -> Label {
    let l = Label::new(Some(text));
    l.add_css_class("iv2-sub");
    l.set_halign(Align::Start);
    l
}

fn clear_box(b: &GtkBox) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
    }
}

fn wire_debounced_slider(
    slider: &SplitSlider,
    debounce_gen: &Rc<Cell<u64>>,
    toast: Rc<dyn Fn(&str, bool)>,
    apply: impl Fn(u8) -> Result<(), String> + Send + Sync + 'static,
) {
    wire_debounced_slider_with_cb(slider, debounce_gen, toast, |_| {}, apply);
}

fn wire_debounced_slider_with_cb(
    slider: &SplitSlider,
    debounce_gen: &Rc<Cell<u64>>,
    toast: Rc<dyn Fn(&str, bool)>,
    on_pct: impl Fn(u8) + 'static,
    apply: impl Fn(u8) -> Result<(), String> + Send + Sync + 'static,
) {
    // Throttle instead of pure debounce: apply immediately on drag start and
    // every ~50ms while sliding, plus one trailing apply so the final value sticks.
    let apply = std::sync::Arc::new(apply);
    let deb = debounce_gen.clone();
    let last_sent = Rc::new(Cell::new(
        std::time::Instant::now() - Duration::from_millis(200),
    ));
    let in_flight = Rc::new(Cell::new(false));
    let latest_pct = Rc::new(Cell::new(0_u8));
    slider.set_on_change(move |frac| {
        let pct = (frac.clamp(0.0, 1.0) * 100.0).round() as u8;
        latest_pct.set(pct);
        on_pct(pct);
        let tok = deb.get().wrapping_add(1);
        deb.set(tok);

        let now = std::time::Instant::now();
        if !in_flight.get() && now.duration_since(last_sent.get()) >= Duration::from_millis(50) {
            last_sent.set(now);
            in_flight.set(true);
            let t_r = toast.clone();
            let fn_r = apply.clone();
            let inf_r = in_flight.clone();
            spawn_task(
                move || fn_r(pct),
                move |res| {
                    inf_r.set(false);
                    if let Err(err) = res {
                        t_r(&err, true);
                    }
                },
            );
            return;
        }

        let deb_r = deb.clone();
        let t_r = toast.clone();
        let fn_r = apply.clone();
        let last_r = last_sent.clone();
        let inf_r = in_flight.clone();
        let lp_r = latest_pct.clone();
        glib::timeout_add_local_once(Duration::from_millis(55), move || {
            if deb_r.get() != tok {
                return;
            }
            let send_pct = lp_r.get();
            last_r.set(std::time::Instant::now());
            inf_r.set(true);
            spawn_task(
                move || fn_r(send_pct),
                move |res| {
                    inf_r.set(false);
                    if let Err(err) = res {
                        t_r(&err, true);
                    }
                },
            );
        });
    });
}

fn spawn_tui(terminal: &str, tool: &str) -> Result<(), String> {
    let mut parts = terminal.split_whitespace();
    let Some(bin) = parts.next() else {
        return Err("No terminal configured".to_string());
    };
    let mut cmd = std::process::Command::new(bin);
    for arg in parts {
        cmd.arg(arg);
    }
    cmd.args([
        "-e",
        "sh",
        "-c",
        "cat \"$HOME/.config/foot/colors.osc\" 2>/dev/null; exec \"$1\"",
        "_",
        tool,
    ])
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null())
    .spawn()
    .map(|_| ())
    .map_err(|e| format!("Failed to launch {tool}: {e}"))
}

fn format_notif_date_bucket(epoch_secs: u64, today: Option<&glib::DateTime>) -> String {
    let Ok(dt) = glib::DateTime::from_unix_local(epoch_secs as i64) else {
        return "Earlier".to_string();
    };
    if let Some(now) = today {
        if dt.year() == now.year() && dt.day_of_year() == now.day_of_year() {
            return "Today".to_string();
        }
        if let Ok(yest) = now.add_days(-1) {
            if dt.year() == yest.year() && dt.day_of_year() == yest.day_of_year() {
                return "Yesterday".to_string();
            }
        }
    }
    dt.format("%b %e")
        .map(|s| s.to_string().replace("  ", " "))
        .unwrap_or_else(|_| "Earlier".to_string())
}

fn format_notif_time(epoch_secs: u64) -> String {
    glib::DateTime::from_unix_local(epoch_secs as i64)
        .ok()
        .and_then(|dt| dt.format("%H:%M").ok())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

fn spawn_task<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    on_done: impl FnOnce(T) + 'static,
) {
    let (tx, rx) = async_channel::bounded::<T>(1);
    std::thread::spawn(move || {
        let _ = tx.send_blocking(work());
    });
    glib::spawn_future_local(async move {
        if let Ok(val) = rx.recv().await {
            on_done(val);
        }
    });
}
