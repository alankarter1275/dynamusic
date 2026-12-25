//! Island v2 Launcher, `>` Command Mode, Calculator, Converter, Battery/Power
//! profile switcher, Power Menu + Confirm, Timer Setup, and on-demand Weather
//! (`12`, `17`, `18`, `19`, `20`, `21`, `07`, `37`, `38`, `41`, `43`).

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
    Align, Box as GtkBox, Button, Entry, Grid, Label, Orientation, ScrolledWindow, Stack,
    StackTransitionType,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone)]
pub struct LauncherPanel {
    pub container: GtkBox,
    stack: Stack,
    entry: Entry,
    results_box: GtkBox,
    calc_expr_lbl: Label,
    calc_val_lbl: Label,
    conv_expr_lbl: Label,
    conv_val_lbl: Label,
    bat_pct_lbl: Label,
    bat_btns: Vec<(PowerProfile, Button)>,
    confirm_title: Label,
    confirm_go_btn: Button,
    pending_power: Rc<RefCell<Option<String>>>,
    timer_big_lbl: Label,
    timer_selected_secs: Rc<Cell<u64>>,
    timer_preset_btns: Vec<(u64, Button)>,
    weather_content: GtkBox,
    weather_loaded: Rc<Cell<bool>>,

    apps: Rc<RefCell<Vec<DesktopApp>>>,
    apps_loaded: Rc<Cell<bool>>,
    current_results: Rc<RefCell<Vec<LauncherResult>>>,
    selected_idx: Rc<Cell<usize>>,
    row_widgets: Rc<RefCell<Vec<Button>>>,
    terminal_cmd: String,

    on_close: Rc<dyn Fn()>,
    on_toast: Rc<dyn Fn(&str, bool)>,
    on_open_room: Rc<dyn Fn(&'static str)>,
    on_start_timer: Rc<dyn Fn(u64)>,
    on_toggle_coffee: Rc<dyn Fn()>,
    on_toggle_dnd: Rc<dyn Fn()>,
    on_record: Rc<dyn Fn(bool)>,
    on_copied: Rc<dyn Fn()>,
}

impl LauncherPanel {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        commands: CommandsConfig,
        on_close: Rc<dyn Fn()>,
        on_toast: Rc<dyn Fn(&str, bool)>,
        on_open_room: Rc<dyn Fn(&'static str)>,
        on_start_timer: Rc<dyn Fn(u64)>,
        on_toggle_coffee: Rc<dyn Fn()>,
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
        stack.set_hhomogeneous(true);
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
        scroll.set_max_content_height(300);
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
        let calc_hint = Label::new(Some("↵ to copy"));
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
        let conv_hint = Label::new(Some("↵ to copy"));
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
        let power_page = GtkBox::new(Orientation::Vertical, 12);
        power_page.add_css_class("iv2-panel");
        let power_grid = Grid::new();
        power_grid.set_column_homogeneous(true);
        power_grid.set_column_spacing(8);

        let pending_power: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let confirm_title = Label::new(Some("Power off?"));
        confirm_title.add_css_class("iv2-card-title");
        confirm_title.set_halign(Align::Start);
        let confirm_go_btn = action_btn("Power off", ActionStyle::Danger);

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
            b.set_can_focus(false);
            let col = GtkBox::new(Orientation::Vertical, 8);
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
        // Page 5: Timer Setup (38-timer-set.png)
        // ====================================================================
        let timer_page = GtkBox::new(Orientation::Vertical, 12);
        timer_page.add_css_class("iv2-panel");
        let st_tb = stack.clone();
        let (t_hdr, _) = panel_header(
            "Timer",
            move || st_tb.set_visible_child_name("search"),
            false,
        );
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

        timer_page.append(&t_hdr);
        timer_page.append(&timer_big_lbl);
        timer_page.append(&preset_row);
        timer_page.append(&start_timer_btn);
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
            results_box,
            calc_expr_lbl,
            calc_val_lbl,
            conv_expr_lbl,
            conv_val_lbl,
            bat_pct_lbl,
            bat_btns,
            confirm_title,
            confirm_go_btn,
            pending_power,
            timer_big_lbl,
            timer_selected_secs,
            timer_preset_btns,
            weather_content,
            weather_loaded: Rc::new(Cell::new(false)),
            apps: Rc::new(RefCell::new(Vec::new())),
            apps_loaded: Rc::new(Cell::new(false)),
            current_results: Rc::new(RefCell::new(Vec::new())),
            selected_idx: Rc::new(Cell::new(0)),
            row_widgets: Rc::new(RefCell::new(Vec::new())),
            terminal_cmd: commands.terminal,
            on_close,
            on_toast,
            on_open_room,
            on_start_timer,
            on_toggle_coffee,
            on_toggle_dnd,
            on_record,
            on_copied,
        };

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

        // Wire search entry typing + Enter + arrows
        {
            let p = panel.clone();
            let cc = calc_card;
            let cv = conv_card;
            panel.entry.connect_changed(move |ent| {
                let q = ent.text().to_string();
                let trimmed = q.trim();
                // Support both "> 24*7" and plain "24*7"
                let expr_q = trimmed.strip_prefix('>').map(str::trim).unwrap_or(trimmed);
                if let Some(conv) = eval_conversion(expr_q) {
                    p.conv_expr_lbl.set_label(expr_q);
                    p.conv_val_lbl.set_label(&conv.display);
                    cv.set_visible(true);
                    cc.set_visible(false);
                } else if let Some(calc) = eval_calculator(expr_q) {
                    p.calc_expr_lbl.set_label(&calc.expression);
                    p.calc_val_lbl.set_label(&calc.display);
                    cc.set_visible(true);
                    cv.set_visible(false);
                } else {
                    cc.set_visible(false);
                    cv.set_visible(false);
                }
                p.update_results(&q);
            });
        }
        {
            let p = panel.clone();
            panel.entry.connect_activate(move |_| p.activate_selected());
        }

        panel
    }

    pub fn open_mode(&self, mode: &str) {
        self.ensure_apps_loaded();
        match mode {
            "power" => self.stack.set_visible_child_name("power"),
            "timer" => self.stack.set_visible_child_name("timer"),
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
                self.stack.set_visible_child_name("search");
                self.entry.set_text("");
                self.update_results("");
                let ent = self.entry.clone();
                glib::idle_add_local_once(move || {
                    ent.grab_focus();
                });
            }
        }
    }

    pub fn move_selection(&self, delta: isize) {
        if self.stack.visible_child_name().as_deref() != Some("search") {
            return;
        }
        let rows = self.row_widgets.borrow();
        if rows.is_empty() {
            return;
        }
        let cur = self.selected_idx.get() as isize;
        let next = (cur + delta).clamp(0, rows.len() as isize - 1) as usize;
        if let Some(old) = rows.get(cur as usize) {
            old.remove_css_class("selected");
        }
        if let Some(new_w) = rows.get(next) {
            new_w.add_css_class("selected");
        }
        self.selected_idx.set(next);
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
                if p.stack.visible_child_name().as_deref() == Some("search") {
                    let q = p.entry.text().to_string();
                    p.update_results(&q);
                }
            }
        });
    }

    fn update_results(&self, query: &str) {
        while let Some(c) = self.results_box.first_child() {
            self.results_box.remove(&c);
        }
        self.row_widgets.borrow_mut().clear();

        let apps = self.apps.borrow();
        let results = launcher_backend::search_launcher(query, &apps);
        drop(apps);

        let visible: Vec<LauncherResult> = results.into_iter().take(12).collect();
        *self.current_results.borrow_mut() = visible.clone();
        self.selected_idx.set(0);

        if visible.is_empty() {
            self.results_box.append(&empty_state(
                "󰍉",
                "No results",
                "Try another app name, math, or > command",
            ));
            return;
        }

        for (i, item) in visible.iter().enumerate() {
            let (badge, title, sub) = match item {
                LauncherResult::Command(c) => (c.icon.to_string(), c.title.to_string(), c.subtitle.to_string()),
                LauncherResult::Calc(c) => ("=".to_string(), c.display.clone(), format!("{} · Enter to copy", c.expression)),
                LauncherResult::Conversion(c) => ("⇄".to_string(), c.display.clone(), "Conversion · Enter to copy".to_string()),
                LauncherResult::App(a) => {
                    let ch = a.name.chars().next().unwrap_or('A').to_uppercase().to_string();
                    (ch, a.name.clone(), a.generic_name.clone().or_else(|| a.comment.clone()).unwrap_or_default())
                }
            };

            let row_btn = Button::new();
            row_btn.add_css_class("iv2-list-row");
            if i == 0 {
                row_btn.add_css_class("selected");
            }
            row_btn.set_can_focus(false);
            let h = GtkBox::new(Orientation::Horizontal, 12);
            let ico = Label::new(Some(&badge));
            ico.add_css_class("iv2-list-badge");
            ico.set_size_request(36, 36);
            let col = GtkBox::new(Orientation::Vertical, 1);
            col.set_hexpand(true);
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
            h.append(&ico);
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

    fn activate_selected(&self) {
        let q = self.entry.text().to_string();
        let trimmed = q.trim();
        let expr_q = trimmed.strip_prefix('>').map(str::trim).unwrap_or(trimmed);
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
                CommandAction::PowerMenu => self.stack.set_visible_child_name("power"),
                CommandAction::Timer => self.stack.set_visible_child_name("timer"),
                CommandAction::Calculator => self.entry.set_text("> "),
                CommandAction::Convert => self.entry.set_text("> "),
                CommandAction::Lock => {
                    (self.on_close)();
                    let _ = system::spawn_power_action("lock");
                }
                CommandAction::CoffeeToggle => {
                    (self.on_toggle_coffee)();
                    (self.on_close)();
                }
                CommandAction::DndToggle => {
                    (self.on_toggle_dnd)();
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
                CommandAction::Wifi | CommandAction::Bluetooth | CommandAction::Sound | CommandAction::Display | CommandAction::NightLightToggle => {
                    (self.on_open_room)("action_center")
                }
                CommandAction::Calendar => (self.on_open_room)("calendar"),
                CommandAction::ThemePicker => {
                    (self.on_toast)("Theme picker lands in Stage 5!", false);
                }
            },
        }
    }

    fn refresh_battery(&self) {
        if let Some(bat) = pill_data::read_battery() {
            self.bat_pct_lbl.set_label(&format!("Battery {}%", bat.capacity));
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
        self.weather_content.append(&empty_state("󰖐", "Loading weather…", "Fetching current conditions"));

        let (tx, rx) = async_channel::bounded::<Result<(String, String, String, String), String>>(1);
        std::thread::spawn(move || {
            let out = std::process::Command::new("curl")
                .args(["-s", "--max-time", "6", "https://wttr.in/?format=%t|%C|%h|%w"])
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
                    p.weather_content.append(&empty_state("󰖪", "Weather unavailable", &err));
                }
            }
        });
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
