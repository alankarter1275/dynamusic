use crate::config::CommandsConfig;
use crate::ipc::RecordMode;
use crate::queue::spawn_detached_command;
use crate::system::{self, PowerProfile, SystemSnapshot};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Adjustment, Align, Box as GtkBox, Button, Grid, Label, Orientation, Scale, ToggleButton,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

const CONFIRM_TIMEOUT: Duration = Duration::from_secs(4);
const SLIDER_DEBOUNCE: Duration = Duration::from_millis(60);

#[derive(Clone)]
pub struct ActionCenterPanel {
    pub container: GtkBox,
    suppress_signals: Rc<Cell<bool>>,
    vol_mute_btn: Button,
    vol_scale: Scale,
    vol_pct_label: Label,
    mic_mute_btn: Button,
    bright_scale: Scale,
    bright_pct_label: Label,
    wifi_btn: ToggleButton,
    bt_btn: ToggleButton,
    coffee_btn: ToggleButton,
    coffee_timer_row: GtkBox,
    coffee_dur_btns: Vec<(Option<u64>, Button)>,
    dnd_btn: ToggleButton,
    btn_perf: Button,
    btn_bal: Button,
    btn_save: Button,
    rec_idle_box: GtkBox,
    rec_active_box: GtkBox,
    rec_audio_btn: ToggleButton,
    rec_stop_btn: Button,
    power_buttons: Rc<RefCell<Vec<(String, Button, String, u64)>>>,
    on_toast: Rc<dyn Fn(&str, bool)>,
    on_recording_detected: Rc<RefCell<Option<Rc<dyn Fn(bool, u64)>>>>,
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
        on_record: Rc<dyn Fn(RecordMode, bool)>,
    ) -> Self {
        let suppress_signals = Rc::new(Cell::new(false));
        let vol_timer_gen = Rc::new(Cell::new(0_u64));
        let bright_timer_gen = Rc::new(Cell::new(0_u64));
        let power_buttons: Rc<RefCell<Vec<(String, Button, String, u64)>>> =
            Rc::new(RefCell::new(Vec::new()));

        let container = GtkBox::new(Orientation::Vertical, 10);
        container.add_css_class("action-center-panel");
        container.set_hexpand(true);
        container.set_vexpand(true);

        // --- SLIDERS SECTION ---
        let sliders_card = GtkBox::new(Orientation::Vertical, 8);
        sliders_card.add_css_class("ac-card");

        // Volume row
        let vol_row = GtkBox::new(Orientation::Horizontal, 8);
        let vol_mute_btn = Button::with_label("󰕾");
        vol_mute_btn.add_css_class("ac-icon-btn");
        vol_mute_btn.set_can_focus(false);
        vol_mute_btn.set_tooltip_text(Some("Toggle Speaker Mute"));

        let vol_adj = Adjustment::new(50.0, 0.0, 100.0, 1.0, 5.0, 0.0);
        let vol_scale = Scale::new(Orientation::Horizontal, Some(&vol_adj));
        vol_scale.add_css_class("ac-scale");
        vol_scale.set_hexpand(true);
        vol_scale.set_draw_value(false);
        vol_scale.set_can_focus(false);

        let vol_pct_label = Label::new(Some("--%"));
        vol_pct_label.add_css_class("ac-val-label");
        vol_pct_label.set_size_request(36, -1);
        vol_pct_label.set_xalign(1.0);

        let mic_mute_btn = Button::with_label("󰍬");
        mic_mute_btn.add_css_class("ac-icon-btn");
        mic_mute_btn.set_can_focus(false);
        mic_mute_btn.set_tooltip_text(Some("Toggle Mic Mute"));

        let audio_tui_btn = Button::with_label("󰒓");
        audio_tui_btn.add_css_class("ac-icon-btn");
        audio_tui_btn.set_can_focus(false);
        audio_tui_btn.set_tooltip_text(Some("Open Audio Mixer"));

        vol_row.append(&vol_mute_btn);
        vol_row.append(&vol_scale);
        vol_row.append(&vol_pct_label);
        vol_row.append(&mic_mute_btn);
        vol_row.append(&audio_tui_btn);

        // Brightness row
        let bright_row = GtkBox::new(Orientation::Horizontal, 8);
        let bright_icon = Label::new(Some("󰃠"));
        bright_icon.add_css_class("ac-static-icon");

        let bright_adj = Adjustment::new(50.0, 1.0, 100.0, 1.0, 5.0, 0.0);
        let bright_scale = Scale::new(Orientation::Horizontal, Some(&bright_adj));
        bright_scale.add_css_class("ac-scale");
        bright_scale.set_hexpand(true);
        bright_scale.set_draw_value(false);
        bright_scale.set_can_focus(false);

        let bright_pct_label = Label::new(Some("--%"));
        bright_pct_label.add_css_class("ac-val-label");
        bright_pct_label.set_size_request(36, -1);
        bright_pct_label.set_xalign(1.0);

        bright_row.append(&bright_icon);
        bright_row.append(&bright_scale);
        bright_row.append(&bright_pct_label);

        sliders_card.append(&vol_row);
        sliders_card.append(&bright_row);
        container.append(&sliders_card);

        // --- QUICK TOGGLES (2x2) ---
        let toggles_grid = Grid::new();
        toggles_grid.set_column_spacing(8);
        toggles_grid.set_row_spacing(8);
        toggles_grid.set_column_homogeneous(true);

        let wifi_group = GtkBox::new(Orientation::Horizontal, 4);
        let wifi_btn = ToggleButton::with_label("󰖩  Wi-Fi");
        wifi_btn.add_css_class("ac-tile-btn");
        wifi_btn.set_hexpand(true);
        wifi_btn.set_can_focus(false);
        let wifi_tui_btn = Button::with_label("󰒓");
        wifi_tui_btn.add_css_class("ac-tile-tui-btn");
        wifi_tui_btn.set_can_focus(false);
        wifi_tui_btn.set_tooltip_text(Some("Open Impala (Wi-Fi)"));
        wifi_group.append(&wifi_btn);
        wifi_group.append(&wifi_tui_btn);

        let bt_group = GtkBox::new(Orientation::Horizontal, 4);
        let bt_btn = ToggleButton::with_label("󰂯  Bluetooth");
        bt_btn.add_css_class("ac-tile-btn");
        bt_btn.set_hexpand(true);
        bt_btn.set_can_focus(false);
        let bt_tui_btn = Button::with_label("󰒓");
        bt_tui_btn.add_css_class("ac-tile-tui-btn");
        bt_tui_btn.set_can_focus(false);
        bt_tui_btn.set_tooltip_text(Some("Open Bluetui (Bluetooth)"));
        bt_group.append(&bt_btn);
        bt_group.append(&bt_tui_btn);

        let coffee_btn = ToggleButton::with_label("󰅶  Coffee Mode");
        coffee_btn.add_css_class("ac-tile-btn");
        coffee_btn.set_hexpand(true);
        coffee_btn.set_can_focus(false);
        coffee_btn.set_tooltip_text(Some("Keep screen awake"));

        let dnd_btn = ToggleButton::with_label("󰂛  Do Not Disturb");
        dnd_btn.add_css_class("ac-tile-btn");
        dnd_btn.set_hexpand(true);
        dnd_btn.set_can_focus(false);
        dnd_btn.set_tooltip_text(Some("Silence notifications"));

        toggles_grid.attach(&wifi_group, 0, 0, 1, 1);
        toggles_grid.attach(&bt_group, 1, 0, 1, 1);
        toggles_grid.attach(&coffee_btn, 0, 1, 1, 1);
        toggles_grid.attach(&dnd_btn, 1, 1, 1, 1);
        container.append(&toggles_grid);

        // --- COFFEE TIMER PRESETS (shown while Coffee Mode is active) ---
        let coffee_timer_row = GtkBox::new(Orientation::Horizontal, 6);
        coffee_timer_row.add_css_class("ac-card");
        coffee_timer_row.set_visible(false);

        let coffee_timer_label = Label::new(Some("Timer"));
        coffee_timer_label.add_css_class("ac-section-label");
        coffee_timer_label.set_margin_end(4);
        coffee_timer_row.append(&coffee_timer_label);

        let mut coffee_dur_btns = Vec::new();
        for (label, secs) in [
            ("5m", Some(5 * 60_u64)),
            ("15m", Some(15 * 60)),
            ("30m", Some(30 * 60)),
            ("1h", Some(60 * 60)),
            ("∞", None),
        ] {
            let btn = Button::with_label(label);
            btn.add_css_class("ac-seg-btn");
            btn.set_hexpand(true);
            btn.set_can_focus(false);
            if secs.is_none() {
                btn.add_css_class("active");
            }
            let on_dur = on_coffee_duration.clone();
            btn.connect_clicked(move |_| {
                on_dur(secs);
            });
            coffee_timer_row.append(&btn);
            coffee_dur_btns.push((secs, btn));
        }
        container.append(&coffee_timer_row);

        // --- POWER PROFILE (TLP 1.11) ---
        let profile_row = GtkBox::new(Orientation::Horizontal, 6);
        profile_row.add_css_class("ac-card");

        let profile_label = Label::new(Some("Power"));
        profile_label.add_css_class("ac-section-label");
        profile_label.set_margin_end(4);

        let btn_perf = Button::with_label("󰓅 Perf");
        btn_perf.add_css_class("ac-seg-btn");
        btn_perf.set_hexpand(true);
        btn_perf.set_can_focus(false);

        let btn_bal = Button::with_label("󰃚 Balanced");
        btn_bal.add_css_class("ac-seg-btn");
        btn_bal.set_hexpand(true);
        btn_bal.set_can_focus(false);

        let btn_save = Button::with_label("󰌪 Saver");
        btn_save.add_css_class("ac-seg-btn");
        btn_save.set_hexpand(true);
        btn_save.set_can_focus(false);

        let power_tui_btn = Button::with_label("󰒓");
        power_tui_btn.add_css_class("ac-icon-btn");
        power_tui_btn.set_can_focus(false);
        power_tui_btn.set_tooltip_text(Some("Open Power Monitor"));

        profile_row.append(&profile_label);
        profile_row.append(&btn_perf);
        profile_row.append(&btn_bal);
        profile_row.append(&btn_save);
        profile_row.append(&power_tui_btn);
        container.append(&profile_row);

        // --- SCREEN RECORDING ---
        let rec_card = GtkBox::new(Orientation::Horizontal, 6);
        rec_card.add_css_class("ac-card");

        let rec_label = Label::new(Some("Record"));
        rec_label.add_css_class("ac-section-label");
        rec_label.set_margin_end(4);

        let rec_idle_box = GtkBox::new(Orientation::Horizontal, 6);
        rec_idle_box.set_hexpand(true);

        let rec_full_btn = Button::with_label("󰹑 Full");
        rec_full_btn.add_css_class("ac-seg-btn");
        rec_full_btn.set_hexpand(true);
        rec_full_btn.set_can_focus(false);

        let rec_region_btn = Button::with_label("󰩭 Region");
        rec_region_btn.add_css_class("ac-seg-btn");
        rec_region_btn.set_hexpand(true);
        rec_region_btn.set_can_focus(false);

        let rec_audio_btn = ToggleButton::with_label("󰍬 +Audio");
        rec_audio_btn.add_css_class("ac-seg-btn");
        rec_audio_btn.set_can_focus(false);

        rec_idle_box.append(&rec_full_btn);
        rec_idle_box.append(&rec_region_btn);
        rec_idle_box.append(&rec_audio_btn);

        let rec_active_box = GtkBox::new(Orientation::Horizontal, 6);
        rec_active_box.set_hexpand(true);
        rec_active_box.set_visible(false);

        let rec_stop_btn = Button::with_label("󰑊 Stop Recording (00:00)");
        rec_stop_btn.add_css_class("ac-rec-stop-btn");
        rec_stop_btn.set_hexpand(true);
        rec_stop_btn.set_can_focus(false);

        rec_active_box.append(&rec_stop_btn);

        rec_card.append(&rec_label);
        rec_card.append(&rec_idle_box);
        rec_card.append(&rec_active_box);
        container.append(&rec_card);

        // --- POWER ACTIONS (Lock immediate; others inline 2-click confirm) ---
        let power_row = GtkBox::new(Orientation::Horizontal, 6);
        power_row.set_halign(Align::Fill);
        power_row.set_margin_top(2);

        let btn_lock = Button::with_label("󰌾 Lock");
        btn_lock.add_css_class("ac-power-btn");
        btn_lock.set_hexpand(true);
        btn_lock.set_can_focus(false);
        power_row.append(&btn_lock);

        let confirm_specs = [
            ("logout", "󰍃 Logout"),
            ("reboot", "󰜉 Reboot"),
            ("shutdown", "󰐥 Shutdown"),
        ];
        for (key, label) in confirm_specs {
            let btn = Button::with_label(label);
            btn.add_css_class("ac-power-btn");
            if key == "shutdown" {
                btn.add_css_class("danger");
            }
            btn.set_hexpand(true);
            btn.set_can_focus(false);
            power_row.append(&btn);
            power_buttons
                .borrow_mut()
                .push((key.to_string(), btn, label.to_string(), 0));
        }
        container.append(&power_row);

        let panel = Self {
            container,
            suppress_signals: suppress_signals.clone(),
            vol_mute_btn,
            vol_scale,
            vol_pct_label,
            mic_mute_btn,
            bright_scale,
            bright_pct_label,
            wifi_btn,
            bt_btn,
            coffee_btn,
            coffee_timer_row,
            coffee_dur_btns,
            dnd_btn,
            btn_perf,
            btn_bal,
            btn_save,
            rec_idle_box,
            rec_active_box,
            rec_audio_btn,
            rec_stop_btn,
            power_buttons: power_buttons.clone(),
            on_toast: on_toast.clone(),
            on_recording_detected: Rc::new(RefCell::new(None)),
        };

        // Wire TUI fallback buttons
        wire_tui_button(&audio_tui_btn, commands.audio_tui, on_close.clone());
        wire_tui_button(&wifi_tui_btn, commands.wifi_tui, on_close.clone());
        wire_tui_button(&bt_tui_btn, commands.bt_tui, on_close.clone());
        wire_tui_button(&power_tui_btn, commands.power_tui, on_close.clone());

        // Wire Volume slider & mute
        {
            let sup = suppress_signals.clone();
            let gen_ref = vol_timer_gen;
            let lbl = panel.vol_pct_label.clone();
            panel.vol_scale.connect_value_changed(move |scale| {
                let pct = scale.value().round().clamp(0.0, 100.0) as u8;
                lbl.set_label(&format!("{pct}%"));
                if sup.get() {
                    return;
                }
                let tok = gen_ref.get().wrapping_add(1);
                gen_ref.set(tok);
                let gen_chk = gen_ref.clone();
                glib::timeout_add_local_once(SLIDER_DEBOUNCE, move || {
                    if gen_chk.get() != tok {
                        return;
                    }
                    std::thread::spawn(move || {
                        let _ = system::set_sink_volume(pct);
                    });
                });
            });
        }
        {
            let p = panel.clone();
            panel.vol_mute_btn.connect_clicked(move |_| {
                let p_bg = p.clone();
                spawn_and_refresh(
                    move || system::toggle_sink_mute(),
                    move || p_bg.refresh(),
                    p.on_toast.clone(),
                );
            });
        }
        {
            let p = panel.clone();
            panel.mic_mute_btn.connect_clicked(move |_| {
                let p_bg = p.clone();
                spawn_and_refresh(
                    move || system::toggle_source_mute(),
                    move || p_bg.refresh(),
                    p.on_toast.clone(),
                );
            });
        }

        // Wire Brightness slider
        {
            let sup = suppress_signals.clone();
            let gen_ref = bright_timer_gen;
            let lbl = panel.bright_pct_label.clone();
            panel.bright_scale.connect_value_changed(move |scale| {
                let pct = scale.value().round().clamp(1.0, 100.0) as u8;
                lbl.set_label(&format!("{pct}%"));
                if sup.get() {
                    return;
                }
                let tok = gen_ref.get().wrapping_add(1);
                gen_ref.set(tok);
                let gen_chk = gen_ref.clone();
                glib::timeout_add_local_once(SLIDER_DEBOUNCE, move || {
                    if gen_chk.get() != tok {
                        return;
                    }
                    std::thread::spawn(move || {
                        let _ = system::set_brightness(pct);
                    });
                });
            });
        }

        // Wire Wi-Fi / BT / Coffee / DND toggles
        {
            let sup = suppress_signals.clone();
            let p = panel.clone();
            panel.wifi_btn.connect_toggled(move |btn| {
                if sup.get() {
                    return;
                }
                let enable = btn.is_active();
                let p_bg = p.clone();
                spawn_and_refresh(
                    move || system::toggle_wifi(enable),
                    move || p_bg.refresh(),
                    p.on_toast.clone(),
                );
            });
        }
        {
            let sup = suppress_signals.clone();
            let p = panel.clone();
            panel.bt_btn.connect_toggled(move |btn| {
                if sup.get() {
                    return;
                }
                let enable = btn.is_active();
                let p_bg = p.clone();
                spawn_and_refresh(
                    move || system::toggle_bt(enable),
                    move || p_bg.refresh(),
                    p.on_toast.clone(),
                );
            });
        }
        {
            let sup = suppress_signals.clone();
            panel.coffee_btn.connect_toggled(move |btn| {
                if sup.get() {
                    return;
                }
                on_toggle_coffee(btn.is_active());
            });
        }
        {
            let sup = suppress_signals.clone();
            panel.dnd_btn.connect_toggled(move |btn| {
                if sup.get() {
                    return;
                }
                on_toggle_dnd(btn.is_active());
            });
        }

        // Wire TLP 1.11 power profiles
        for (btn, profile) in [
            (&panel.btn_perf, PowerProfile::Performance),
            (&panel.btn_bal, PowerProfile::Balanced),
            (&panel.btn_save, PowerProfile::PowerSaver),
        ] {
            let p = panel.clone();
            btn.connect_clicked(move |_| {
                let toast = p.on_toast.clone();
                let p_done = p.clone();
                let (tx, rx) = async_channel::bounded::<Result<PowerProfile, String>>(1);
                std::thread::spawn(move || {
                    let _ = tx.send_blocking(system::set_power_profile(profile));
                });
                glib::spawn_future_local(async move {
                    if let Ok(res) = rx.recv().await {
                        match res {
                            Ok(prof) => {
                                p_done.highlight_profile(prof);
                                toast(&format!("Power mode: {}", prof.as_str()), false);
                            }
                            Err(err) => toast(&err, true),
                        }
                    }
                });
            });
        }

        // Wire recording buttons
        {
            let on_rec = on_record.clone();
            let audio_btn = panel.rec_audio_btn.clone();
            let close_cb = on_close.clone();
            rec_full_btn.connect_clicked(move |_| {
                close_cb();
                on_rec(RecordMode::Full, audio_btn.is_active());
            });
        }
        {
            let on_rec = on_record.clone();
            let audio_btn = panel.rec_audio_btn.clone();
            let close_cb = on_close.clone();
            rec_region_btn.connect_clicked(move |_| {
                close_cb();
                on_rec(RecordMode::Region, audio_btn.is_active());
            });
        }
        {
            let on_rec = on_record;
            panel.rec_stop_btn.connect_clicked(move |_| {
                on_rec(RecordMode::Full, false);
            });
        }

        // Wire Lock (immediate)
        {
            let close_cb = on_close.clone();
            let toast_cb = on_toast.clone();
            btn_lock.connect_clicked(move |_| {
                close_cb();
                if let Err(err) = system::spawn_power_action("lock") {
                    toast_cb(&err, true);
                }
            });
        }

        // Wire Logout / Reboot / Shutdown (2-click inline confirm, 4s timeout)
        let len = power_buttons.borrow().len();
        for idx in 0..len {
            let (key, btn, orig_label) = {
                let list = power_buttons.borrow();
                (list[idx].0.clone(), list[idx].1.clone(), list[idx].2.clone())
            };
            let pb = power_buttons.clone();
            let close_cb = on_close.clone();
            let toast_cb = on_toast.clone();
            btn.connect_clicked(move |b| {
                let armed = {
                    let list = pb.borrow();
                    list[idx].3 != 0
                };
                if armed {
                    {
                        let mut list = pb.borrow_mut();
                        list[idx].3 = 0;
                    }
                    b.remove_css_class("armed");
                    b.set_label(&orig_label);
                    close_cb();
                    if let Err(err) = system::spawn_power_action(&key) {
                        toast_cb(&err, true);
                    }
                } else {
                    let token = {
                        let mut list = pb.borrow_mut();
                        let next = list[idx].3.wrapping_add(1).max(1);
                        list[idx].3 = next;
                        next
                    };
                    b.add_css_class("armed");
                    b.set_label("Confirm?");
                    let pb_reset = pb.clone();
                    let btn_reset = b.clone();
                    let label_reset = orig_label.clone();
                    glib::timeout_add_local_once(CONFIRM_TIMEOUT, move || {
                        let mut list = pb_reset.borrow_mut();
                        if list[idx].3 == token {
                            list[idx].3 = 0;
                            btn_reset.remove_css_class("armed");
                            btn_reset.set_label(&label_reset);
                        }
                    });
                }
            });
        }

        panel
    }

    pub fn set_on_recording_detected(&self, cb: impl Fn(bool, u64) + 'static) {
        *self.on_recording_detected.borrow_mut() = Some(Rc::new(cb));
    }

    pub fn refresh(&self) {
        let p = self.clone();
        let (tx, rx) = async_channel::bounded::<SystemSnapshot>(1);
        std::thread::spawn(move || {
            let _ = tx.send_blocking(system::probe_snapshot());
        });
        glib::spawn_future_local(async move {
            if let Ok(snap) = rx.recv().await {
                p.apply_snapshot(&snap);
            }
        });
    }

    pub fn apply_snapshot(&self, snap: &SystemSnapshot) {
        self.suppress_signals.set(true);

        if let Some(sink) = snap.sink {
            self.vol_scale.set_sensitive(true);
            self.vol_mute_btn.set_sensitive(true);
            self.vol_scale.set_value(sink.percent as f64);
            self.vol_pct_label.set_label(&format!("{}%", sink.percent));
            self.vol_mute_btn
                .set_label(if sink.muted { "󰖁" } else { "󰕾" });
            if sink.muted {
                self.vol_mute_btn.add_css_class("muted");
            } else {
                self.vol_mute_btn.remove_css_class("muted");
            }
        } else {
            self.vol_scale.set_sensitive(false);
            self.vol_pct_label.set_label("--%");
        }

        if let Some(source) = snap.source {
            self.mic_mute_btn.set_sensitive(true);
            self.mic_mute_btn
                .set_label(if source.muted { "󰍭" } else { "󰍬" });
            self.mic_mute_btn.set_tooltip_text(Some("Toggle Mic Mute"));
            if source.muted {
                self.mic_mute_btn.add_css_class("muted");
            } else {
                self.mic_mute_btn.remove_css_class("muted");
            }
        } else {
            self.mic_mute_btn.set_sensitive(false);
            self.mic_mute_btn.set_label("󰍭");
            self.mic_mute_btn
                .set_tooltip_text(Some("No microphone available"));
        }

        if let Some(pct) = snap.brightness_pct {
            self.bright_scale.set_sensitive(true);
            self.bright_scale.set_value(pct as f64);
            self.bright_pct_label.set_label(&format!("{pct}%"));
        } else {
            self.bright_scale.set_sensitive(false);
            self.bright_pct_label.set_label("--%");
        }

        self.wifi_btn.set_active(snap.wifi.powered);
        if let Some(ref ssid) = snap.wifi.connected_label {
            self.wifi_btn.set_label(&format!("󰖩  {ssid}"));
        } else if snap.wifi.powered {
            self.wifi_btn.set_label("󰖩  Wi-Fi On");
        } else {
            self.wifi_btn.set_label("󰖪  Wi-Fi Off");
        }

        self.bt_btn.set_active(snap.bt.powered);
        self.bt_btn.set_label(if snap.bt.powered {
            "󰂯  Bluetooth On"
        } else {
            "󰂲  Bluetooth Off"
        });

        if let Some(paused) = snap.dnd_paused {
            self.dnd_btn.set_active(paused);
        }

        self.highlight_profile(snap.power_profile);
        if let Some(cb) = self.on_recording_detected.borrow().clone() {
            cb(snap.recording, snap.recording_secs);
        } else {
            self.set_recording_ui(snap.recording, snap.recording_secs);
        }

        self.suppress_signals.set(false);
    }

    pub fn set_coffee_ui(&self, enabled: bool, remaining_secs: Option<u64>, selected: Option<u64>) {
        self.suppress_signals.set(true);
        self.coffee_btn.set_active(enabled);
        self.coffee_timer_row.set_visible(enabled);
        if enabled {
            match remaining_secs {
                Some(secs) => self.coffee_btn.set_label(&format!(
                    "󰅶  Coffee · {}",
                    system::format_elapsed_mm_ss(secs)
                )),
                None => self.coffee_btn.set_label("󰅶  Coffee · ∞"),
            }
            for (preset, btn) in &self.coffee_dur_btns {
                if *preset == selected {
                    btn.add_css_class("active");
                } else {
                    btn.remove_css_class("active");
                }
            }
        } else {
            self.coffee_btn.set_label("󰅶  Coffee Mode");
        }
        self.suppress_signals.set(false);
    }

    pub fn set_dnd_ui(&self, enabled: bool) {
        self.suppress_signals.set(true);
        self.dnd_btn.set_active(enabled);
        self.suppress_signals.set(false);
    }

    pub fn set_recording_ui(&self, active: bool, secs: u64) {
        self.rec_idle_box.set_visible(!active);
        self.rec_active_box.set_visible(active);
        if active {
            self.rec_stop_btn.set_label(&format!(
                "󰑊 Stop Recording ({})",
                system::format_elapsed_mm_ss(secs)
            ));
        }
    }

    pub fn reset_power_confirms(&self) {
        for (_, btn, orig_label, token) in self.power_buttons.borrow_mut().iter_mut() {
            *token = 0;
            btn.remove_css_class("armed");
            btn.set_label(orig_label);
        }
    }

    fn highlight_profile(&self, profile: PowerProfile) {
        for (btn, target) in [
            (&self.btn_perf, PowerProfile::Performance),
            (&self.btn_bal, PowerProfile::Balanced),
            (&self.btn_save, PowerProfile::PowerSaver),
        ] {
            if profile == target {
                btn.add_css_class("active");
            } else {
                btn.remove_css_class("active");
            }
        }
    }
}

fn wire_tui_button(btn: &Button, cmd: String, on_close: Rc<dyn Fn()>) {
    btn.connect_clicked(move |_| {
        on_close();
        spawn_detached_command(&cmd);
    });
}

fn spawn_and_refresh(
    action: impl FnOnce() -> Result<(), String> + Send + 'static,
    on_done: impl FnOnce() + 'static,
    on_toast: Rc<dyn Fn(&str, bool)>,
) {
    let (tx, rx) = async_channel::bounded::<Result<(), String>>(1);
    std::thread::spawn(move || {
        let _ = tx.send_blocking(action());
    });
    glib::spawn_future_local(async move {
        if let Ok(res) = rx.recv().await {
            if let Err(err) = res {
                on_toast(&err, true);
            }
            on_done();
        }
    });
}
