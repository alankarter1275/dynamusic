//! Island v2 Launcher, `>` Command Mode, Calculator, Converter, Battery/Power
//! profile switcher, Power Menu + Confirm, Timer Setup / Active Timer, and
//! on-demand Weather (`12`, `17`, `18`, `19`, `20`, `21`, `07`, `37`, `38`, `41`, `43`).

use crate::config::CommandsConfig;
use crate::island_widgets::{action_btn, chip_btn, empty_state, panel_header, ActionStyle};
use crate::launcher_backend::{
    self, eval_calculator, eval_conversion, CommandAction, DesktopApp, LauncherResult,
};
use crate::pill_data;
use crate::system::{self, PowerProfile};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, Entry, Grid, Image, Label, Orientation, ScrolledWindow, Stack,
    StackTransitionType,
};
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub const LAUNCHER_MODE_CLASSES: &[&str] = &[
    "launcher-card-mode",
    "power-card-mode",
    "power-confirm-mode",
    "battery-card-mode",
    "timer-card-mode",
    "weather-card-mode",
    "calc-card-mode",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum SearchMode {
    Normal,
    Calc,
    Convert,
}

#[derive(Clone)]
pub struct LauncherPanel {
    pub container: GtkBox,
    stack: Stack,
    entry: Entry,
    search_mode: Rc<Cell<SearchMode>>,
    scroll: ScrolledWindow,
    results_box: GtkBox,
    calc_card: GtkBox,
    calc_expr_lbl: Label,
    calc_val_lbl: Label,
    conv_card: GtkBox,
    conv_expr_lbl: Label,
    conv_val_lbl: Label,
    bat_pct_lbl: Label,
    bat_btns: Vec<(PowerProfile, Button)>,
    power_buttons: Vec<Button>,
    power_selected: Rc<Cell<usize>>,
    confirm_title: Label,
    confirm_go_btn: Button,
    pending_power: Rc<RefCell<Option<String>>>,
    timer_setup_box: GtkBox,
    timer_active_box: GtkBox,
    timer_big_lbl: Label,
    timer_active_lbl: Label,
    timer_pause_btn: Button,
    timer_selected_secs: Rc<Cell<u64>>,
    timer_preset_btns: Vec<(u64, Button)>,
    timer_ui_gen: Rc<Cell<u64>>,
    countdown: Rc<RefCell<pill_data::CountdownTimer>>,
    weather_content: GtkBox,
    weather_loaded: Rc<Cell<bool>>,

    apps: Rc<RefCell<Vec<DesktopApp>>>,
    apps_loaded: Rc<Cell<bool>>,
    current_results: Rc<RefCell<Vec<LauncherResult>>>,
    selected_idx: Rc<Cell<usize>>,
    row_widgets: Rc<RefCell<Vec<Button>>>,
    terminal_cmd: String,

    on_subpage_change: Rc<RefCell<Option<Rc<dyn Fn(&'static str)>>>>,
    on_close: Rc<dyn Fn()>,
    on_toast: Rc<dyn Fn(&str, bool)>,
    on_open_room: Rc<dyn Fn(&'static str)>,
    on_open_action_subpage: Rc<dyn Fn(&'static str)>,
    on_start_timer: Rc<dyn Fn(u64)>,
    on_timer_sync: Rc<dyn Fn()>,
    on_toggle_night_light: Rc<dyn Fn()>,
    on_toggle_dnd: Rc<dyn Fn()>,
    on_record: Rc<dyn Fn(bool)>,
    on_copied: Rc<dyn Fn()>,
}

impl LauncherPanel {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        commands: CommandsConfig,
        countdown: Rc<RefCell<pill_data::CountdownTimer>>,
        on_close: Rc<dyn Fn()>,
        on_toast: Rc<dyn Fn(&str, bool)>,
        on_open_room: Rc<dyn Fn(&'static str)>,
        on_open_action_subpage: Rc<dyn Fn(&'static str)>,
        on_start_timer: Rc<dyn Fn(u64)>,
        on_timer_sync: Rc<dyn Fn()>,
        on_toggle_night_light: Rc<dyn Fn()>,
        on_toggle_dnd: Rc<dyn Fn()>,
        on_record: Rc<dyn Fn(bool)>,
        on_copied: Rc<dyn Fn()>,
    ) -> Self {
        let container = GtkBox::new(Orientation::Vertical, 0);
        container.add_css_class("iv2-panel-root");
        container.set_hexpand(true);
        container.set_vexpand(true);

        let stack = Stack::new();
        stack.set_transition_type(StackTransitionType::Crossfade);
        stack.set_transition_duration(140);
        stack.set_hhomogeneous(false);
        stack.set_vhomogeneous(false);
        container.append(&stack);

        // ====================================================================
        // Page 1: Search / App Launcher / Command list (12 & 18)
        // ====================================================================
        let search_page = GtkBox::new(Orientation::Vertical, 12);
        search_page.add_css_class("iv2-panel");

        let entry = Entry::new();
        entry.add_css_class("iv2-search-field");
        entry.set_placeholder_text(Some("Search apps, math, or > for commands…"));
        entry.set_hexpand(true);

        let results_box = GtkBox::new(Orientation::Vertical, 4);
        let scroll = ScrolledWindow::new();
        scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        scroll.set_max_content_height(312);
        scroll.set_propagate_natural_height(true);
        scroll.set_child(Some(&results_box));

        // Inline big-result cards (Calculator 19 & Convert 20)
        let calc_card = GtkBox::new(Orientation::Vertical, 4);
        calc_card.add_css_class("iv2-big-result");
        calc_card.set_visible(false);
        let calc_expr_lbl = Label::new(Some(""));
        calc_expr_lbl.add_css_class("iv2-sub");
        calc_expr_lbl.set_halign(Align::Start);
        let calc_val_lbl = Label::new(Some(""));
        calc_val_lbl.add_css_class("iv2-big-result-val");
        calc_val_lbl.set_halign(Align::Start);
        let calc_hint = Label::new(Some("↵ to copy · Esc to close"));
        calc_hint.add_css_class("iv2-sub");
        calc_hint.set_halign(Align::Start);
        calc_card.append(&calc_expr_lbl);
        calc_card.append(&calc_val_lbl);
        calc_card.append(&calc_hint);

        let conv_card = GtkBox::new(Orientation::Vertical, 4);
        conv_card.add_css_class("iv2-big-result");
        conv_card.set_visible(false);
        let conv_expr_lbl = Label::new(Some(""));
        conv_expr_lbl.add_css_class("iv2-sub");
        conv_expr_lbl.set_halign(Align::Start);
        let conv_val_lbl = Label::new(Some(""));
        conv_val_lbl.add_css_class("iv2-big-result-val");
        conv_val_lbl.set_halign(Align::Start);
        let conv_hint = Label::new(Some("↵ to copy · Esc to close"));
        conv_hint.add_css_class("iv2-sub");
        conv_hint.set_halign(Align::Start);
        conv_card.append(&conv_expr_lbl);
        conv_card.append(&conv_val_lbl);
        conv_card.append(&conv_hint);

        search_page.append(&entry);
        search_page.append(&calc_card);
        search_page.append(&conv_card);
        search_page.append(&scroll);
        stack.add_named(&search_page, Some("search"));

        // ====================================================================
        // Page 2: Command: Battery / Power profile (21-command-battery.png)
        // ====================================================================
        let bat_page = GtkBox::new(Orientation::Vertical, 12);
        bat_page.add_css_class("iv2-panel");
        let st_bb = stack.clone();
        let (b_hdr, _) = panel_header(
            "Battery & Power",
            move || st_bb.set_visible_child_name("search"),
            false,
        );
        let bat_box = GtkBox::new(Orientation::Vertical, 10);
        bat_box.add_css_class("iv2-box");
        let bat_meta = GtkBox::new(Orientation::Horizontal, 8);
        let bat_pct_lbl = Label::new(Some("Battery"));
        bat_pct_lbl.add_css_class("iv2-tile-title");
        bat_pct_lbl.set_halign(Align::Start);
        bat_pct_lbl.set_hexpand(true);
        let pp_sub = Label::new(Some("Power profile"));
        pp_sub.add_css_class("iv2-sub");
        bat_meta.append(&bat_pct_lbl);
        bat_meta.append(&pp_sub);

        let modes_row = GtkBox::new(Orientation::Horizontal, 6);
        modes_row.set_homogeneous(true);
        let mut bat_btns = Vec::new();
        for (prof, lbl) in [
            (PowerProfile::PowerSaver, "Power saver"),
            (PowerProfile::Balanced, "Balanced"),
            (PowerProfile::Performance, "Performance"),
        ] {
            let btn = chip_btn(lbl, false);
            btn.add_css_class("iv2-mode-btn");
            modes_row.append(&btn);
            bat_btns.push((prof, btn));
        }
        bat_box.append(&bat_meta);
        bat_box.append(&modes_row);
        bat_page.append(&b_hdr);
        bat_page.append(&bat_box);
        stack.add_named(&bat_page, Some("battery"));

        // ====================================================================
        // Page 3: Power Menu (07-power-menu.png)
        // ====================================================================
        let power_page = GtkBox::new(Orientation::Vertical, 0);
        power_page.add_css_class("iv2-power-panel");
        power_page.set_vexpand(true);
        power_page.set_valign(Align::Center);
        let power_grid = Grid::new();
        power_grid.set_column_homogeneous(true);
        power_grid.set_column_spacing(8);
        power_grid.set_valign(Align::Center);

        let pending_power: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let confirm_title = Label::new(Some("Power off?"));
        confirm_title.add_css_class("iv2-card-title");
        confirm_title.set_halign(Align::Start);
        let confirm_go_btn = action_btn("Power off", ActionStyle::Danger);

        let mut power_buttons = Vec::new();
        let power_items = [
            ("󰌾", "Lock", "lock", false),
            ("󰤄", "Suspend", "suspend", false),
            ("󰍃", "Log out", "logout", true),
            ("󰜉", "Reboot", "reboot", true),
            ("󰐥", "Power off", "shutdown", true),
        ];
        for (i, (ico, label, act, needs_confirm)) in power_items.iter().enumerate() {
            let b = Button::new();
            b.add_css_class("iv2-power-tile");
            if i == 0 {
                b.add_css_class("selected");
            }
            b.set_can_focus(false);
            let col = GtkBox::new(Orientation::Vertical, 6);
            col.set_halign(Align::Center);
            col.set_valign(Align::Center);
            let icon_l = Label::new(Some(ico));
            icon_l.add_css_class("iv2-power-icon");
            let text_l = Label::new(Some(label));
            text_l.add_css_class("iv2-sub");
            col.append(&icon_l);
            col.append(&text_l);
            b.set_child(Some(&col));

            let act_s = (*act).to_string();
            let lbl_s = (*label).to_string();
            let need_c = *needs_confirm;
            let st_r = stack.clone();
            let pp_r = pending_power.clone();
            let ct_r = confirm_title.clone();
            let cg_r = confirm_go_btn.clone();
            let close_r = on_close.clone();
            let toast_r = on_toast.clone();
            b.connect_clicked(move |_| {
                if need_c {
                    *pp_r.borrow_mut() = Some(act_s.clone());
                    ct_r.set_label(&format!("{lbl_s}?"));
                    cg_r.set_label(&lbl_s);
                    st_r.set_visible_child_name("power_confirm");
                } else {
                    close_r();
                    if act_s == "suspend" {
                        let _ = std::process::Command::new("systemctl")
                            .arg("suspend")
                            .spawn();
                    } else if let Err(err) = system::spawn_power_action(&act_s) {
                        toast_r(&err, true);
                    }
                }
            });
            power_grid.attach(&b, i as i32, 0, 1, 1);
            power_buttons.push(b);
        }
        power_page.append(&power_grid);
        stack.add_named(&power_page, Some("power"));

        // ====================================================================
        // Page 4: Power Confirm (37-power-confirm.png)
        // ====================================================================
        let confirm_page = GtkBox::new(Orientation::Vertical, 10);
        confirm_page.add_css_class("iv2-panel");
        let confirm_sub = Label::new(Some("Unsaved work will be lost."));
        confirm_sub.add_css_class("iv2-sub");
        confirm_sub.set_halign(Align::Start);
        let confirm_btns = GtkBox::new(Orientation::Horizontal, 8);
        confirm_btns.set_halign(Align::End);
        let cancel_p = action_btn("Cancel", ActionStyle::Control);
        {
            let st_r = stack.clone();
            cancel_p.connect_clicked(move |_| st_r.set_visible_child_name("power"));
        }
        confirm_btns.append(&cancel_p);
        confirm_btns.append(&confirm_go_btn);
        confirm_page.append(&confirm_title);
        confirm_page.append(&confirm_sub);
        confirm_page.append(&confirm_btns);
        stack.add_named(&confirm_page, Some("power_confirm"));

        // ====================================================================
        // Page 5: Timer Setup + Active Timer Controls (38-timer-set.png)
        // ====================================================================
        let timer_page = GtkBox::new(Orientation::Vertical, 12);
        timer_page.add_css_class("iv2-panel");
        let st_tb = stack.clone();
        let (t_hdr, _) = panel_header(
            "Timer",
            move || st_tb.set_visible_child_name("search"),
            false,
        );

        // Setup sub-view
        let timer_setup_box = GtkBox::new(Orientation::Vertical, 12);
        let timer_big_lbl = Label::new(Some("05:00"));
        timer_big_lbl.add_css_class("iv2-timer-big");
        timer_big_lbl.set_halign(Align::Center);

        let timer_selected_secs = Rc::new(Cell::new(300_u64));
        let preset_row = GtkBox::new(Orientation::Horizontal, 8);
        preset_row.set_halign(Align::Center);
        let mut timer_preset_btns = Vec::new();
        for (secs, lbl) in [(60, "1 min"), (300, "5 min"), (900, "15 min"), (1800, "30 min")] {
            let b = chip_btn(lbl, secs == 300);
            preset_row.append(&b);
            timer_preset_btns.push((secs, b));
        }
        let start_timer_btn = action_btn("Start", ActionStyle::Primary);
        start_timer_btn.set_hexpand(true);
        timer_setup_box.append(&timer_big_lbl);
        timer_setup_box.append(&preset_row);
        timer_setup_box.append(&start_timer_btn);

        // Active countdown sub-view (Pause/Resume, +1 min, +5 min, Stop)
        let timer_active_box = GtkBox::new(Orientation::Vertical, 12);
        timer_active_box.set_visible(false);
        let timer_active_lbl = Label::new(Some("00:00"));
        timer_active_lbl.add_css_class("iv2-timer-big");
        timer_active_lbl.set_halign(Align::Center);

        let timer_add_row = GtkBox::new(Orientation::Horizontal, 8);
        timer_add_row.set_halign(Align::Center);
        let add_1m_btn = chip_btn("+1 min", false);
        let add_5m_btn = chip_btn("+5 min", false);
        timer_add_row.append(&add_1m_btn);
        timer_add_row.append(&add_5m_btn);

        let timer_ctrl_row = GtkBox::new(Orientation::Horizontal, 8);
        timer_ctrl_row.set_homogeneous(true);
        let timer_pause_btn = action_btn("Pause", ActionStyle::Control);
        let timer_stop_btn = action_btn("Stop", ActionStyle::Danger);
        timer_ctrl_row.append(&timer_pause_btn);
        timer_ctrl_row.append(&timer_stop_btn);

        timer_active_box.append(&timer_active_lbl);
        timer_active_box.append(&timer_add_row);
        timer_active_box.append(&timer_ctrl_row);

        timer_page.append(&t_hdr);
        timer_page.append(&timer_setup_box);
        timer_page.append(&timer_active_box);
        stack.add_named(&timer_page, Some("timer"));

        // ====================================================================
        // Page 6: Weather (17-weather.png / 43-error-weather.png)
        // ====================================================================
        let weather_page = GtkBox::new(Orientation::Vertical, 12);
        weather_page.add_css_class("iv2-panel");
        let st_wb = stack.clone();
        let (w_hdr, _) = panel_header(
            "Weather",
            move || st_wb.set_visible_child_name("search"),
            false,
        );
        let weather_content = GtkBox::new(Orientation::Vertical, 10);
        weather_page.append(&w_hdr);
        weather_page.append(&weather_content);
        stack.add_named(&weather_page, Some("weather"));

        stack.set_visible_child_name("search");

        let panel = Self {
            container,
            stack,
            entry,
            search_mode: Rc::new(Cell::new(SearchMode::Normal)),
            scroll,
            results_box,
            calc_card,
            calc_expr_lbl,
            calc_val_lbl,
            conv_card,
            conv_expr_lbl,
            conv_val_lbl,
            bat_pct_lbl,
            bat_btns,
            power_buttons,
            power_selected: Rc::new(Cell::new(0)),
            confirm_title,
            confirm_go_btn,
            pending_power,
            timer_setup_box,
            timer_active_box,
            timer_big_lbl,
            timer_active_lbl,
            timer_pause_btn,
            timer_selected_secs,
            timer_preset_btns,
            timer_ui_gen: Rc::new(Cell::new(0)),
            countdown,
            weather_content,
            weather_loaded: Rc::new(Cell::new(false)),
            apps: Rc::new(RefCell::new(Vec::new())),
            apps_loaded: Rc::new(Cell::new(false)),
            current_results: Rc::new(RefCell::new(Vec::new())),
            selected_idx: Rc::new(Cell::new(0)),
            row_widgets: Rc::new(RefCell::new(Vec::new())),
            terminal_cmd: commands.terminal,
            on_subpage_change: Rc::new(RefCell::new(None)),
            on_close,
            on_toast,
            on_open_room,
            on_open_action_subpage,
            on_start_timer,
            on_timer_sync,
            on_toggle_night_light,
            on_toggle_dnd,
            on_record,
            on_copied,
        };

        // Update outer card size whenever the active launcher subpage changes.
        {
            let p = panel.clone();
            panel.stack.connect_visible_child_name_notify(move |_| {
                if p.stack.visible_child_name().as_deref() == Some("timer") {
                    p.refresh_timer_view();
                } else {
                    p.stop_timer_ui_tick();
                }
                p.emit_subpage_mode();
            });
        }

        // Wire Power confirm execute
        {
            let p = panel.clone();
            panel.confirm_go_btn.connect_clicked(move |_| {
                if let Some(act) = p.pending_power.borrow_mut().take() {
                    (p.on_close)();
                    if let Err(err) = system::spawn_power_action(&act) {
                        (p.on_toast)(&err, true);
                    }
                }
            });
        }

        // Wire Timer presets & start
        for (secs, btn) in panel.timer_preset_btns.clone() {
            let p = panel.clone();
            btn.connect_clicked(move |_| {
                p.timer_selected_secs.set(secs);
                p.timer_big_lbl.set_label(&pill_data::format_timer(secs));
                for (s, b) in &p.timer_preset_btns {
                    if *s == secs {
                        b.add_css_class("active");
                    } else {
                        b.remove_css_class("active");
                    }
                }
            });
        }
        {
            let p = panel.clone();
            start_timer_btn.connect_clicked(move |_| {
                let s = p.timer_selected_secs.get();
                (p.on_start_timer)(s);
                (p.on_close)();
            });
        }

        // Wire Active Timer controls (+1m, +5m, Pause/Resume, Stop)
        {
            let p = panel.clone();
            add_1m_btn.connect_clicked(move |_| {
                p.countdown.borrow_mut().add_secs(60, Instant::now());
                p.refresh_timer_view();
                (p.on_timer_sync)();
            });
        }
        {
            let p = panel.clone();
            add_5m_btn.connect_clicked(move |_| {
                p.countdown.borrow_mut().add_secs(300, Instant::now());
                p.refresh_timer_view();
                (p.on_timer_sync)();
            });
        }
        {
            let p = panel.clone();
            panel.timer_pause_btn.connect_clicked(move |_| {
                let now = Instant::now();
                let mut cd = p.countdown.borrow_mut();
                if cd.is_running() {
                    cd.pause(now);
                } else {
                    cd.resume(now);
                }
                drop(cd);
                p.refresh_timer_view();
                (p.on_timer_sync)();
            });
        }
        {
            let p = panel.clone();
            timer_stop_btn.connect_clicked(move |_| {
                p.countdown.borrow_mut().reset();
                p.stop_timer_ui_tick();
                (p.on_timer_sync)();
                p.refresh_timer_view();
                (p.on_close)();
            });
        }

        // Wire Battery / Power profile buttons (TLP 1.11)
        for (prof, btn) in panel.bat_btns.clone() {
            let p = panel.clone();
            btn.connect_clicked(move |_| {
                let (tx, rx) = async_channel::bounded::<Result<PowerProfile, String>>(1);
                std::thread::spawn(move || {
                    let _ = tx.send_blocking(system::set_power_profile(prof));
                });
                let p_r = p.clone();
                glib::spawn_future_local(async move {
                    if let Ok(res) = rx.recv().await {
                        match res {
                            Ok(applied) => p_r.highlight_power_profile(applied),
                            Err(err) => (p_r.on_toast)(&err, true),
                        }
                    }
                });
            });
        }

        // Wire search entry typing + Enter
        {
            let p = panel.clone();
            panel.entry.connect_changed(move |ent| {
                let q = ent.text().to_string();
                let mode = p.search_mode.get();
                let expr_q = strip_math_prefix(&q);

                match mode {
                    SearchMode::Calc => {
                        p.scroll.set_visible(false);
                        p.conv_card.set_visible(false);
                        p.calc_card.set_visible(true);
                        if expr_q.is_empty() {
                            p.calc_expr_lbl.set_label("Calculator");
                            p.calc_val_lbl.set_label("Type an expression");
                            p.calc_val_lbl.add_css_class("placeholder");
                        } else if let Some(calc) = eval_calculator(expr_q) {
                            p.calc_expr_lbl.set_label(&calc.expression);
                            p.calc_val_lbl.set_label(&calc.display);
                            p.calc_val_lbl.remove_css_class("placeholder");
                        } else {
                            p.calc_expr_lbl.set_label(expr_q);
                            p.calc_val_lbl.set_label("Keep typing…");
                            p.calc_val_lbl.add_css_class("placeholder");
                        }
                    }
                    SearchMode::Convert => {
                        p.scroll.set_visible(false);
                        p.calc_card.set_visible(false);
                        p.conv_card.set_visible(true);
                        if expr_q.is_empty() {
                            p.conv_expr_lbl.set_label("Unit Converter");
                            p.conv_val_lbl.set_label("e.g. 5'10\" to cm, 255 to hex");
                            p.conv_val_lbl.add_css_class("placeholder");
                        } else if let Some(conv) = eval_conversion(expr_q) {
                            p.conv_expr_lbl.set_label(expr_q);
                            p.conv_val_lbl.set_label(&conv.display);
                            p.conv_val_lbl.remove_css_class("placeholder");
                        } else {
                            p.conv_expr_lbl.set_label(expr_q);
                            p.conv_val_lbl.set_label("Keep typing…");
                            p.conv_val_lbl.add_css_class("placeholder");
                        }
                    }
                    SearchMode::Normal => {
                        let show_big = if let Some(conv) = eval_conversion(expr_q) {
                            p.conv_expr_lbl.set_label(expr_q);
                            p.conv_val_lbl.set_label(&conv.display);
                            p.conv_val_lbl.remove_css_class("placeholder");
                            p.conv_card.set_visible(true);
                            p.calc_card.set_visible(false);
                            true
                        } else if let Some(calc) = eval_calculator(expr_q) {
                            p.calc_expr_lbl.set_label(&calc.expression);
                            p.calc_val_lbl.set_label(&calc.display);
                            p.calc_val_lbl.remove_css_class("placeholder");
                            p.calc_card.set_visible(true);
                            p.conv_card.set_visible(false);
                            true
                        } else {
                            p.calc_card.set_visible(false);
                            p.conv_card.set_visible(false);
                            false
                        };
                        p.scroll.set_visible(!show_big);
                        p.update_results(&q);
                    }
                }
                p.emit_subpage_mode();
            });
        }
        {
            let p = panel.clone();
            panel.entry.connect_activate(move |_| p.activate_selected());
        }

        panel
    }

    pub fn set_on_subpage_change<F: Fn(&'static str) + 'static>(&self, cb: F) {
        *self.on_subpage_change.borrow_mut() = Some(Rc::new(cb));
    }

    pub fn active_subpage(&self) -> Option<String> {
        self.stack.visible_child_name().map(|s| s.to_string())
    }

    fn current_mode_class(&self) -> &'static str {
        let sub = self.stack.visible_child_name();
        match sub.as_deref() {
            Some("power") => "power-card-mode",
            Some("power_confirm") => "power-confirm-mode",
            Some("battery") => "battery-card-mode",
            Some("timer") => "timer-card-mode",
            Some("weather") => "weather-card-mode",
            _ if self.calc_card.is_visible() || self.conv_card.is_visible() => "calc-card-mode",
            _ => "launcher-card-mode",
        }
    }

    fn emit_subpage_mode(&self) {
        let cls = self.current_mode_class();
        if let Some(cb) = self.on_subpage_change.borrow().as_ref() {
            cb(cls);
        }
    }

    pub fn open_mode(&self, mode: &str) {
        self.ensure_apps_loaded();
        match mode {
            "power" => {
                self.set_power_selected(0);
                self.stack.set_visible_child_name("power");
            }
            "timer" => {
                self.stack.set_visible_child_name("timer");
                self.refresh_timer_view();
            }
            "battery" => {
                self.refresh_battery();
                self.stack.set_visible_child_name("battery");
            }
            "weather" => {
                self.stack.set_visible_child_name("weather");
                if !self.weather_loaded.get() {
                    self.fetch_weather();
                }
            }
            _ => {
                self.search_mode.set(SearchMode::Normal);
                self.entry
                    .set_placeholder_text(Some("Search apps, math, or > for commands…"));
                self.calc_card.set_visible(false);
                self.conv_card.set_visible(false);
                self.scroll.set_visible(true);
                self.stack.set_visible_child_name("search");
                self.entry.set_text("");
                self.update_results("");
                let ent = self.entry.clone();
                glib::idle_add_local_once(move || {
                    ent.grab_focus();
                });
            }
        }
        self.emit_subpage_mode();
    }

    fn enter_math_mode(&self, mode: SearchMode) {
        self.search_mode.set(mode);
        self.scroll.set_visible(false);
        match mode {
            SearchMode::Calc => {
                self.entry
                    .set_placeholder_text(Some("Type math (e.g. 24*7, 15% of 480)…"));
                self.conv_card.set_visible(false);
                self.calc_expr_lbl.set_label("Calculator");
                self.calc_val_lbl.set_label("Type an expression");
                self.calc_val_lbl.add_css_class("placeholder");
                self.calc_card.set_visible(true);
            }
            SearchMode::Convert => {
                self.entry
                    .set_placeholder_text(Some("e.g. 5'10\" to cm, 255 to hex, 100 mbps to mb/s"));
                self.calc_card.set_visible(false);
                self.conv_expr_lbl.set_label("Unit Converter");
                self.conv_val_lbl.set_label("e.g. 5'10\" to cm, 255 to hex");
                self.conv_val_lbl.add_css_class("placeholder");
                self.conv_card.set_visible(true);
            }
            SearchMode::Normal => {}
        }
        self.entry.set_text("");
        self.emit_subpage_mode();
        let ent = self.entry.clone();
        glib::idle_add_local_once(move || {
            ent.grab_focus();
        });
    }

    fn refresh_timer_view(&self) {
        let now = Instant::now();
        let (active, running, rem) = {
            let cd = self.countdown.borrow();
            (cd.is_active(), cd.is_running(), cd.remaining_secs(now))
        };
        if active {
            self.timer_setup_box.set_visible(false);
            self.timer_active_box.set_visible(true);
            self.timer_active_lbl
                .set_label(&pill_data::format_timer(rem));
            self.timer_pause_btn
                .set_label(if running { "Pause" } else { "Resume" });
            self.ensure_timer_ui_tick();
        } else {
            self.stop_timer_ui_tick();
            self.timer_active_box.set_visible(false);
            self.timer_setup_box.set_visible(true);
            self.timer_big_lbl
                .set_label(&pill_data::format_timer(self.timer_selected_secs.get()));
        }
    }

    fn ensure_timer_ui_tick(&self) {
        let tok = self.timer_ui_gen.get().wrapping_add(1);
        self.timer_ui_gen.set(tok);
        let p = self.clone();
        glib::timeout_add_local(Duration::from_millis(500), move || {
            if p.timer_ui_gen.get() != tok
                || p.stack.visible_child_name().as_deref() != Some("timer")
            {
                return glib::ControlFlow::Break;
            }
            let now = Instant::now();
            let (active, running, rem) = {
                let cd = p.countdown.borrow();
                (cd.is_active(), cd.is_running(), cd.remaining_secs(now))
            };
            if !active {
                p.refresh_timer_view();
                return glib::ControlFlow::Break;
            }
            p.timer_active_lbl
                .set_label(&pill_data::format_timer(rem));
            p.timer_pause_btn
                .set_label(if running { "Pause" } else { "Resume" });
            glib::ControlFlow::Continue
        });
    }

    fn stop_timer_ui_tick(&self) {
        self.timer_ui_gen.set(self.timer_ui_gen.get().wrapping_add(1));
    }

    /// Drop list row widgets and loaded app icon textures while collapsed so
    /// resting RAM stays tight.
    pub fn clear_rows(&self) {
        self.stop_timer_ui_tick();
        while let Some(c) = self.results_box.first_child() {
            self.results_box.remove(&c);
        }
        self.row_widgets.borrow_mut().clear();
        self.current_results.borrow_mut().clear();
    }

    pub fn move_selection(&self, delta: isize) {
        if self.stack.visible_child_name().as_deref() != Some("search")
            || self.search_mode.get() != SearchMode::Normal
        {
            return;
        }
        let next_widget = {
            let rows = self.row_widgets.borrow();
            if rows.is_empty() {
                return;
            }
            let cur = self.selected_idx.get() as isize;
            let next = (cur + delta).clamp(0, rows.len() as isize - 1) as usize;
            if let Some(old) = rows.get(cur as usize) {
                old.remove_css_class("selected");
            }
            let Some(new_w) = rows.get(next) else {
                return;
            };
            new_w.add_css_class("selected");
            self.selected_idx.set(next);
            new_w.clone()
        };

        let scroll = self.scroll.clone();
        let results_box = self.results_box.clone();
        let next_idx = self.selected_idx.get();
        let ensure_visible = move || {
            let adj = scroll.vadjustment();
            let page = adj.page_size();
            if page <= 0.0 {
                return;
            }
            if next_idx == 0 {
                adj.set_value(0.0);
                return;
            }
            let Some(bounds) = next_widget.compute_bounds(&results_box) else {
                return;
            };
            let top = bounds.y() as f64;
            let bottom = top + bounds.height() as f64;
            let view_top = adj.value();
            let margin = 8.0;
            if top - margin < view_top {
                adj.set_value((top - margin).max(0.0));
            } else if bottom + margin > view_top + page {
                let max_val = (adj.upper() - page).max(0.0);
                adj.set_value((bottom + margin - page).clamp(0.0, max_val));
            }
        };
        glib::idle_add_local_once(ensure_visible);
    }

    pub fn move_power_selection(&self, delta: isize) {
        if self.power_buttons.is_empty() {
            return;
        }
        let len = self.power_buttons.len() as isize;
        let cur = self.power_selected.get() as isize;
        let next = (cur + delta).rem_euclid(len) as usize;
        self.set_power_selected(next);
    }

    pub fn activate_power_selected(&self) {
        if let Some(btn) = self.power_buttons.get(self.power_selected.get()) {
            btn.emit_clicked();
        }
    }

    fn set_power_selected(&self, idx: usize) {
        let clamped = idx.min(self.power_buttons.len().saturating_sub(1));
        for (i, b) in self.power_buttons.iter().enumerate() {
            if i == clamped {
                b.add_css_class("selected");
            } else {
                b.remove_css_class("selected");
            }
        }
        self.power_selected.set(clamped);
    }

    fn ensure_apps_loaded(&self) {
        if self.apps_loaded.replace(true) {
            return;
        }
        let (tx, rx) = async_channel::bounded::<Vec<DesktopApp>>(1);
        std::thread::spawn(move || {
            let dirs = launcher_backend::default_desktop_dirs();
            let _ = tx.send_blocking(launcher_backend::scan_desktop_apps(&dirs));
        });
        let p = self.clone();
        glib::spawn_future_local(async move {
            if let Ok(list) = rx.recv().await {
                *p.apps.borrow_mut() = list;
                if p.stack.visible_child_name().as_deref() == Some("search")
                    && p.search_mode.get() == SearchMode::Normal
                {
                    let q = p.entry.text().to_string();
                    p.update_results(&q);
                }
            }
        });
    }

    fn build_app_icon(icon_theme: Option<&gtk4::IconTheme>, app: &DesktopApp) -> gtk4::Widget {
        if let Some(icon_name) = app.icon.as_deref() {
            if icon_name.starts_with('/') && Path::new(icon_name).exists() {
                let frame = GtkBox::new(Orientation::Vertical, 0);
                frame.add_css_class("iv2-app-icon-frame");
                frame.set_size_request(36, 36);
                frame.set_valign(Align::Center);
                let img = Image::from_file(icon_name);
                img.set_pixel_size(28);
                img.set_halign(Align::Center);
                img.set_valign(Align::Center);
                img.set_vexpand(true);
                frame.append(&img);
                return frame.upcast();
            }
            if icon_theme.is_some_and(|t| t.has_icon(icon_name)) {
                let frame = GtkBox::new(Orientation::Vertical, 0);
                frame.add_css_class("iv2-app-icon-frame");
                frame.set_size_request(36, 36);
                frame.set_valign(Align::Center);
                let img = Image::from_icon_name(icon_name);
                img.set_pixel_size(28);
                img.set_halign(Align::Center);
                img.set_valign(Align::Center);
                img.set_vexpand(true);
                frame.append(&img);
                return frame.upcast();
            }
        }
        let ch = app
            .name
            .chars()
            .next()
            .unwrap_or('A')
            .to_uppercase()
            .to_string();
        let ico = Label::new(Some(&ch));
        ico.add_css_class("iv2-list-badge");
        ico.set_size_request(36, 36);
        ico.upcast()
    }

    fn update_results(&self, query: &str) {
        while let Some(c) = self.results_box.first_child() {
            self.results_box.remove(&c);
        }
        self.row_widgets.borrow_mut().clear();

        let apps = self.apps.borrow();
        let visible = launcher_backend::search_launcher(query, &apps);
        drop(apps);

        *self.current_results.borrow_mut() = visible.clone();
        self.selected_idx.set(0);
        self.scroll.vadjustment().set_value(0.0);

        if visible.is_empty() {
            self.results_box.append(&empty_state(
                "󰍉",
                "No results",
                "Try another app name, math, or > command",
            ));
            return;
        }

        let icon_theme =
            gtk4::gdk::Display::default().map(|d| gtk4::IconTheme::for_display(&d));

        for (i, item) in visible.iter().enumerate() {
            let (icon_widget, title, sub): (gtk4::Widget, String, String) = match item {
                LauncherResult::Command(c) => {
                    let ico = Label::new(Some(c.icon));
                    ico.add_css_class("iv2-list-badge");
                    ico.set_size_request(36, 36);
                    (ico.upcast(), c.title.to_string(), c.subtitle.to_string())
                }
                LauncherResult::Calc(c) => {
                    let ico = Label::new(Some("="));
                    ico.add_css_class("iv2-list-badge");
                    ico.set_size_request(36, 36);
                    (
                        ico.upcast(),
                        c.display.clone(),
                        format!("{} · Enter to copy", c.expression),
                    )
                }
                LauncherResult::Conversion(c) => {
                    let ico = Label::new(Some("⇄"));
                    ico.add_css_class("iv2-list-badge");
                    ico.set_size_request(36, 36);
                    (
                        ico.upcast(),
                        c.display.clone(),
                        "Conversion · Enter to copy".to_string(),
                    )
                }
                LauncherResult::App(a) => (
                    Self::build_app_icon(icon_theme.as_ref(), a),
                    a.name.clone(),
                    a.generic_name
                        .clone()
                        .or_else(|| a.comment.clone())
                        .unwrap_or_default(),
                ),
            };

            let row_btn = Button::new();
            row_btn.add_css_class("iv2-list-row");
            if i == 0 {
                row_btn.add_css_class("selected");
            }
            row_btn.set_can_focus(false);
            let h = GtkBox::new(Orientation::Horizontal, 12);
            let col = GtkBox::new(Orientation::Vertical, 1);
            col.set_hexpand(true);
            col.set_valign(Align::Center);
            let t = Label::new(Some(&title));
            t.add_css_class("iv2-tile-title");
            t.set_halign(Align::Start);
            t.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            col.append(&t);
            if !sub.is_empty() {
                let s = Label::new(Some(&sub));
                s.add_css_class("iv2-sub");
                s.set_halign(Align::Start);
                s.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                col.append(&s);
            }
            h.append(&icon_widget);
            h.append(&col);
            row_btn.set_child(Some(&h));

            let p_r = self.clone();
            row_btn.connect_clicked(move |_| {
                p_r.selected_idx.set(i);
                p_r.activate_selected();
            });
            self.results_box.append(&row_btn);
            self.row_widgets.borrow_mut().push(row_btn);
        }
    }

    pub fn activate_selected(&self) {
        let q = self.entry.text().to_string();
        let expr_q = strip_math_prefix(&q);
        if let Some(conv) = eval_conversion(expr_q) {
            copy_text(&conv.display);
            (self.on_close)();
            (self.on_copied)();
            return;
        }
        if let Some(calc) = eval_calculator(expr_q) {
            copy_text(&calc.display);
            (self.on_close)();
            (self.on_copied)();
            return;
        }
        if self.search_mode.get() != SearchMode::Normal {
            return;
        }

        let item = self
            .current_results
            .borrow()
            .get(self.selected_idx.get())
            .cloned();
        let Some(item) = item else {
            return;
        };

        match item {
            LauncherResult::App(app) => {
                (self.on_close)();
                if let Err(err) = launcher_backend::launch_app(&app, &self.terminal_cmd) {
                    (self.on_toast)(&err, true);
                }
            }
            LauncherResult::Calc(c) => {
                copy_text(&c.display);
                (self.on_close)();
                (self.on_copied)();
            }
            LauncherResult::Conversion(c) => {
                copy_text(&c.display);
                (self.on_close)();
                (self.on_copied)();
            }
            LauncherResult::Command(cmd) => match cmd.action {
                CommandAction::PowerMenu => {
                    self.set_power_selected(0);
                    self.stack.set_visible_child_name("power");
                }
                CommandAction::Timer => {
                    self.stack.set_visible_child_name("timer");
                    self.refresh_timer_view();
                }
                CommandAction::Weather => {
                    self.stack.set_visible_child_name("weather");
                    if !self.weather_loaded.get() {
                        self.fetch_weather();
                    }
                }
                CommandAction::Calculator => self.enter_math_mode(SearchMode::Calc),
                CommandAction::Convert => self.enter_math_mode(SearchMode::Convert),
                CommandAction::Lock => {
                    (self.on_close)();
                    let _ = system::spawn_power_action("lock");
                }
                CommandAction::CoffeeToggle => (self.on_open_action_subpage)("coffee"),
                CommandAction::DndToggle => {
                    (self.on_toggle_dnd)();
                    (self.on_close)();
                }
                CommandAction::NightLightToggle => {
                    (self.on_toggle_night_light)();
                    (self.on_close)();
                }
                CommandAction::RecordFull => {
                    (self.on_close)();
                    (self.on_record)(false);
                }
                CommandAction::RecordRegion => {
                    (self.on_close)();
                    (self.on_record)(true);
                }
                CommandAction::ClipboardText => (self.on_open_room)("clipboard_text"),
                CommandAction::ClipboardImage => (self.on_open_room)("clipboard_image"),
                CommandAction::DropTray => (self.on_open_room)("drop_tray"),
                CommandAction::Wifi => (self.on_open_action_subpage)("wifi"),
                CommandAction::Bluetooth => (self.on_open_action_subpage)("bt"),
                CommandAction::Sound => (self.on_open_action_subpage)("sound"),
                CommandAction::Display => (self.on_open_action_subpage)("display"),
                CommandAction::Calendar => (self.on_open_room)("calendar"),
                CommandAction::ThemePicker => {
                    (self.on_toast)("Theme picker lands in Stage 5!", false);
                }
            },
        }
    }

    fn refresh_battery(&self) {
        if let Some(bat) = pill_data::read_battery() {
            self.bat_pct_lbl
                .set_label(&format!("Battery {}%", bat.capacity));
        }
        let p = self.clone();
        let (tx, rx) = async_channel::bounded::<PowerProfile>(1);
        std::thread::spawn(move || {
            let snap = system::probe_snapshot();
            let _ = tx.send_blocking(snap.power_profile);
        });
        glib::spawn_future_local(async move {
            if let Ok(prof) = rx.recv().await {
                p.highlight_power_profile(prof);
            }
        });
    }

    fn highlight_power_profile(&self, prof: PowerProfile) {
        for (p, btn) in &self.bat_btns {
            if *p == prof {
                btn.add_css_class("active");
            } else {
                btn.remove_css_class("active");
            }
        }
    }

    fn fetch_weather(&self) {
        while let Some(c) = self.weather_content.first_child() {
            self.weather_content.remove(&c);
        }
        self.weather_content.append(&empty_state(
            "󰖐",
            "Loading weather…",
            "Fetching current conditions",
        ));

        let (tx, rx) =
            async_channel::bounded::<Result<(String, String, String, String), String>>(1);
        std::thread::spawn(move || {
            let out = std::process::Command::new("curl")
                .args([
                    "-s",
                    "--max-time",
                    "6",
                    "https://wttr.in/?format=%t|%C|%h|%w",
                ])
                .output()
                .map_err(|e| format!("curl failed: {e}"));
            let res = out.and_then(|o| {
                if !o.status.success() {
                    return Err("Couldn't reach weather service".into());
                }
                let txt = String::from_utf8_lossy(&o.stdout).trim().to_string();
                let mut parts = txt.split('|');
                let temp = parts.next().unwrap_or("--").trim().to_string();
                let cond = parts.next().unwrap_or("Unknown").trim().to_string();
                let hum = parts.next().unwrap_or("--").trim().to_string();
                let wind = parts.next().unwrap_or("--").trim().to_string();
                Ok((temp, cond, hum, wind))
            });
            let _ = tx.send_blocking(res);
        });

        let p = self.clone();
        glib::spawn_future_local(async move {
            let Ok(res) = rx.recv().await else { return };
            while let Some(c) = p.weather_content.first_child() {
                p.weather_content.remove(&c);
            }
            match res {
                Ok((temp, cond, hum, wind)) => {
                    p.weather_loaded.set(true);
                    let hero = GtkBox::new(Orientation::Vertical, 4);
                    hero.add_css_class("iv2-weather-hero");
                    let t = Label::new(Some(&temp));
                    t.add_css_class("iv2-weather-temp");
                    t.set_halign(Align::Start);
                    let c = Label::new(Some(&cond));
                    c.add_css_class("iv2-tile-title");
                    c.set_halign(Align::Start);
                    hero.append(&t);
                    hero.append(&c);
                    let meta = GtkBox::new(Orientation::Horizontal, 16);
                    meta.set_halign(Align::Center);
                    let h_l = Label::new(Some(&format!("Humidity {hum}")));
                    h_l.add_css_class("iv2-sub");
                    let w_l = Label::new(Some(&format!("Wind {wind}")));
                    w_l.add_css_class("iv2-sub");
                    meta.append(&h_l);
                    meta.append(&w_l);
                    p.weather_content.append(&hero);
                    p.weather_content.append(&meta);
                }
                Err(err) => {
                    p.weather_content
                        .append(&empty_state("󰖪", "Weather unavailable", &err));
                }
            }
        });
    }
}

fn strip_math_prefix(q: &str) -> &str {
    let trimmed = q.trim();
    if let Some(rest) = trimmed.strip_prefix('>') {
        let rest = rest.trim();
        for pfx in ["calc ", "convert "] {
            if rest.len() >= pfx.len() && rest[..pfx.len()].eq_ignore_ascii_case(pfx) {
                return rest[pfx.len()..].trim();
            }
        }
        rest
    } else {
        trimmed
    }
}

fn copy_text(text: &str) {
    let mut child = match std::process::Command::new("wl-copy")
        .stdin(std::process::Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return,
    };
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        let _ = stdin.write_all(text.as_bytes());
    }
    let _ = child.wait();
}
