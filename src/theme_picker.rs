//! Island v2 full-width Theme Picker (`28-theme-picker.png`).
//!
//! Applies `@define-color` CSS overrides live via a higher-priority
//! `CssProvider` with zero app restart, persists the chosen theme id to
//! `~/.config/dynamusic/theme`, and supports extracting a matching dark theme
//! directly from `~/.config/sway/current_wallpaper`.

use crate::page_stack::{CascadeBox, SlideItem};
use crate::theme::{self, Theme, ThemeScheme};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, CssProvider, DrawingArea, Entry, EventControllerKey, Label,
    Orientation, Overlay, PolicyType, PropagationPhase, ScrolledWindow,
};
use gtk4::gdk::Key;
use gtk4::glib::Propagation;
use std::cell::{Cell, RefCell};
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

const WALLPAPER_ID: &str = "wallpaper";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SchemeFilter {
    All,
    Dark,
    Light,
}

#[derive(Clone)]
pub struct ThemePickerPanel {
    pub container: GtkBox,
    pub top_slot: SlideItem,
    search_entry: Entry,
    count_label: Label,
    pub cards_box: CascadeBox,
    scroll: ScrolledWindow,
    filter_btns: [(SchemeFilter, Button); 3],
    active_filter: Rc<Cell<SchemeFilter>>,
    all_themes: Rc<RefCell<Vec<Theme>>>,
    visible_themes: Rc<RefCell<Vec<Theme>>>,
    card_buttons: Rc<RefCell<Vec<Button>>>,
    card_css: gtk4::CssProvider,
    selected_idx: Rc<Cell<usize>>,
    active_id: Rc<RefCell<String>>,
    on_apply: Rc<dyn Fn(Theme)>,
    on_toast: Rc<dyn Fn(&str, bool)>,
    on_close: Rc<dyn Fn()>,
}

impl ThemePickerPanel {
    pub fn new(
        on_apply: Rc<dyn Fn(Theme)>,
        on_toast: Rc<dyn Fn(&str, bool)>,
        on_close: Rc<dyn Fn()>,
    ) -> Self {
        let container = GtkBox::new(Orientation::Vertical, 12);
        container.add_css_class("iv2-theme-panel");
        container.set_hexpand(true);
        container.set_valign(Align::Start);
        container.set_size_request(-1, 170);

        // Top row: search icon + borderless input + counter hint
        let top_row = GtkBox::new(Orientation::Horizontal, 10);
        top_row.set_valign(Align::Center);
        let search_ico = Label::new(Some("󰍉"));
        search_ico.add_css_class("iv2-sub");
        let search_entry = Entry::new();
        search_entry.add_css_class("iv2-theme-search");
        search_entry.set_placeholder_text(Some("Search themes…"));
        search_entry.set_hexpand(true);
        let count_label = Label::new(Some(""));
        count_label.add_css_class("iv2-meta");

        let filter_row = GtkBox::new(Orientation::Horizontal, 4);
        filter_row.set_valign(Align::Center);
        let make_filter_btn = |label: &str, active: bool| {
            let b = Button::with_label(label);
            b.add_css_class("iv2-theme-filter-btn");
            if active {
                b.add_css_class("active");
            }
            b.set_can_focus(false);
            b
        };
        let f_all = make_filter_btn("All", true);
        let f_dark = make_filter_btn("Dark", false);
        let f_light = make_filter_btn("Light", false);
        filter_row.append(&f_all);
        filter_row.append(&f_dark);
        filter_row.append(&f_light);

        top_row.append(&search_ico);
        top_row.append(&search_entry);
        top_row.append(&filter_row);
        top_row.append(&count_label);

        let top_slot = SlideItem::new(&top_row);

        // Horizontal strip of theme swatch cards
        let scroll = ScrolledWindow::new();
        scroll.set_policy(PolicyType::Automatic, PolicyType::Never);
        scroll.set_hexpand(true);
        let cards_box = CascadeBox::new_horizontal(10, false);
        cards_box.set_halign(Align::Start);
        cards_box.set_valign(Align::Center);
        scroll.set_child(Some(&cards_box));

        container.append(&top_slot);
        container.append(&scroll);

        let mut list = theme::builtin_themes();
        list.push(wallpaper_placeholder_theme());

        let active_id = Rc::new(RefCell::new(
            read_saved_theme_id().unwrap_or_else(|| "ariadne".to_string()),
        ));
        let active_filter = Rc::new(Cell::new(SchemeFilter::All));
        let filter_btns = [
            (SchemeFilter::All, f_all),
            (SchemeFilter::Dark, f_dark),
            (SchemeFilter::Light, f_light),
        ];

        let card_css = gtk4::CssProvider::new();
        if let Some(display) = gtk4::gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &card_css,
                gtk4::STYLE_PROVIDER_PRIORITY_USER + 106,
            );
        }

        let panel = Self {
            container,
            top_slot,
            search_entry,
            count_label,
            cards_box,
            scroll,
            filter_btns,
            active_filter,
            all_themes: Rc::new(RefCell::new(list)),
            visible_themes: Rc::new(RefCell::new(Vec::new())),
            card_buttons: Rc::new(RefCell::new(Vec::new())),
            card_css,
            selected_idx: Rc::new(Cell::new(0)),
            active_id,
            on_apply,
            on_toast,
            on_close,
        };

        for (mode, btn) in &panel.filter_btns {
            let p = panel.clone();
            let m = *mode;
            btn.connect_clicked(move |_| {
                p.set_filter(m);
            });
        }

        // Intercept Left/Right at capture phase so arrows move cards immediately
        // even while the search box holds keyboard focus for typing.
        {
            let key_ctrl = EventControllerKey::new();
            key_ctrl.set_propagation_phase(PropagationPhase::Capture);
            let p = panel.clone();
            key_ctrl.connect_key_pressed(move |_, keyval, _, mask| {
                if mask.intersects(
                    gtk4::gdk::ModifierType::CONTROL_MASK
                        | gtk4::gdk::ModifierType::ALT_MASK
                        | gtk4::gdk::ModifierType::SUPER_MASK,
                ) {
                    return Propagation::Proceed;
                }
                match keyval {
                    Key::Left => {
                        p.move_selection(-1);
                        Propagation::Stop
                    }
                    Key::Right => {
                        p.move_selection(1);
                        Propagation::Stop
                    }
                    _ => Propagation::Proceed,
                }
            });
            panel.search_entry.add_controller(key_ctrl);
        }

        {
            let p = panel.clone();
            panel.search_entry.connect_changed(move |ent| {
                p.rebuild_cards(&ent.text());
            });
        }
        {
            let p = panel.clone();
            panel.search_entry.connect_activate(move |_| {
                p.activate_selected();
            });
        }

        panel.rebuild_cards("");
        panel
    }

    pub fn open(&self) {
        let saved = read_saved_theme_id().unwrap_or_else(|| "ariadne".to_string());
        *self.active_id.borrow_mut() = saved.clone();
        self.search_entry.set_text("");
        self.rebuild_cards("");
        let found = self
            .visible_themes
            .borrow()
            .iter()
            .position(|t| t.id == saved);
        if let Some(idx) = found {
            self.set_selected(idx);
        }
        let ent = self.search_entry.clone();
        glib::idle_add_local_once(move || {
            ent.grab_focus();
        });
    }

    pub fn move_selection(&self, delta: isize) {
        let len = self.card_buttons.borrow().len();
        if len == 0 {
            return;
        }
        let cur = self.selected_idx.get() as isize;
        let next = (cur + delta).rem_euclid(len as isize) as usize;
        self.set_selected(next);
    }

    pub fn activate_selected(&self) {
        let Some(chosen) = self
            .visible_themes
            .borrow()
            .get(self.selected_idx.get())
            .cloned()
        else {
            return;
        };

        if chosen.id == WALLPAPER_ID {
            let wp_path = wallpaper_path();
            if !wp_path.exists() {
                (self.on_toast)("No current wallpaper found", true);
                return;
            }
            let scheme = match self.active_filter.get() {
                SchemeFilter::Light => ThemeScheme::Light,
                SchemeFilter::All | SchemeFilter::Dark => ThemeScheme::Dark,
            };
            save_wallpaper_scheme(scheme);
            match crate::system_theme::extract_theme_with_matugen(&wp_path, scheme) {
                Ok(t) => {
                    save_theme_id(WALLPAPER_ID);
                    *self.active_id.borrow_mut() = WALLPAPER_ID.to_string();
                    (self.on_apply)(t);
                    (self.on_close)();
                }
                Err(_) => match theme::extract_theme_from_wallpaper(&wp_path) {
                    Ok(t) => {
                        save_theme_id(WALLPAPER_ID);
                        *self.active_id.borrow_mut() = WALLPAPER_ID.to_string();
                        (self.on_toast)("Matugen not installed — using built-in extractor", false);
                        (self.on_apply)(t);
                        (self.on_close)();
                    }
                    Err(err) => (self.on_toast)(&err, true),
                },
            }
        } else {
            save_theme_id(&chosen.id);
            *self.active_id.borrow_mut() = chosen.id.clone();
            (self.on_apply)(chosen);
            (self.on_close)();
        }
    }

    fn set_filter(&self, filter: SchemeFilter) {
        self.active_filter.set(filter);
        for (m, b) in &self.filter_btns {
            if *m == filter {
                b.add_css_class("active");
            } else {
                b.remove_css_class("active");
            }
        }
        let query = self.search_entry.text().to_string();
        self.rebuild_cards(&query);
        self.scroll.hadjustment().set_value(0.0);
    }

    fn set_selected(&self, idx: usize) {
        let btns = self.card_buttons.borrow();
        let clamped = idx.min(btns.len().saturating_sub(1));
        for (i, b) in btns.iter().enumerate() {
            if i == clamped {
                b.add_css_class("selected");
            } else {
                b.remove_css_class("selected");
            }
        }
        self.selected_idx.set(clamped);
        let total = btns.len();
        let target_btn = btns.get(clamped).cloned();
        drop(btns);
        self.count_label
            .set_label(&format!("{}/{} · Enter to apply", clamped + 1, total));
        if let Some(btn) = target_btn {
            let scroll = self.scroll.clone();
            let cards = self.cards_box.clone();
            glib::idle_add_local_once(move || {
                let adj = scroll.hadjustment();
                let page = adj.page_size();
                if page <= 0.0 {
                    return;
                }
                if let Some(b) = btn.compute_bounds(&cards) {
                    let left = (b.x() as f64 - 6.0).max(0.0);
                    let right = b.x() as f64 + b.width() as f64 + 6.0;
                    let cur = adj.value();
                    let max_val = (adj.upper() - page).max(0.0);
                    if left < cur {
                        adj.set_value(left.clamp(0.0, max_val));
                    } else if right > cur + page {
                        adj.set_value((right - page).clamp(0.0, max_val));
                    }
                }
            });
        }
    }

    fn rebuild_cards(&self, query: &str) {
        self.cards_box.remove_all();
        self.card_buttons.borrow_mut().clear();

        let filter = self.active_filter.get();
        let filtered: Vec<Theme> = theme::search_themes(query, &self.all_themes.borrow())
            .into_iter()
            .filter(|t| {
                t.id == WALLPAPER_ID
                    || match filter {
                        SchemeFilter::All => true,
                        SchemeFilter::Dark => t.scheme == ThemeScheme::Dark,
                        SchemeFilter::Light => t.scheme == ThemeScheme::Light,
                    }
            })
            .collect();
        *self.visible_themes.borrow_mut() = filtered.clone();
        self.selected_idx.set(0);

        self.cards_box.set_halign(if filtered.len() <= 6 {
            Align::Center
        } else {
            Align::Start
        });

        if filtered.is_empty() {
            self.count_label.set_label("0/0");
            let empty = Label::new(Some("No matching themes"));
            empty.add_css_class("iv2-sub");
            self.cards_box.append(&empty);
            return;
        }

        let active = self.active_id.borrow().clone();
        let mut css_buf = String::with_capacity(filtered.len() * 240);
        for (i, th) in filtered.iter().enumerate() {
            let cls = format!("tp-card-{i}");
            let unsel_border = if th.scheme == ThemeScheme::Light {
                "transparent"
            } else {
                th.border.as_str()
            };
            css_buf.push_str(&format!(
                "button.iv2-theme-card.{cls} {{ background-color: {}; border-color: {unsel_border}; opacity: 0.82; }}\n\
                 button.iv2-theme-card.{cls}:hover {{ background-color: {}; opacity: 1.0; }}\n\
                 button.iv2-theme-card.{cls}.selected {{ border-color: transparent; outline: 2px solid @accent; outline-offset: 2px; opacity: 1.0; }}\n\
                 button.iv2-theme-card.{cls} .iv2-theme-name {{ color: {}; }}\n",
                th.bg_surface, th.bg_elevated, th.fg_main
            ));
            let btn = Button::new();
            btn.add_css_class("iv2-theme-card");
            btn.add_css_class(&cls);
            if i == 0 {
                btn.add_css_class("selected");
            }
            btn.set_can_focus(false);
            btn.set_size_request(138, 96);

            let overlay = Overlay::new();
            overlay.set_halign(Align::Fill);
            overlay.set_valign(Align::Fill);
            overlay.set_hexpand(true);
            overlay.set_vexpand(true);
            let col = GtkBox::new(Orientation::Vertical, 10);
            col.set_halign(Align::Center);
            col.set_valign(Align::Center);

            // 5 swatch dots floating directly on the theme-colored card
            let dots = DrawingArea::new();
            dots.set_content_width(94);
            dots.set_content_height(22);
            dots.set_halign(Align::Center);
            let sw_colors: [(f64, f64, f64); 5] = [
                hex_to_rgb(&th.swatches[0]),
                hex_to_rgb(&th.swatches[1]),
                hex_to_rgb(&th.swatches[2]),
                hex_to_rgb(&th.swatches[3]),
                hex_to_rgb(&th.swatches[4]),
            ];
            dots.set_draw_func(move |_, cr, w, h| {
                let wf = w as f64;
                let hf = h as f64;
                let cy = hf / 2.0;
                let step = 18.0;
                let start_x = (wf - step * 4.0) / 2.0;
                for (idx, &(cr_r, cr_g, cr_b)) in sw_colors.iter().enumerate() {
                    let cx = start_x + idx as f64 * step;
                    cr.set_source_rgb(cr_r, cr_g, cr_b);
                    cr.arc(cx, cy, 6.0, 0.0, std::f64::consts::TAU);
                    let _ = cr.fill();
                }
            });

            let label_txt = if th.id == WALLPAPER_ID {
                "from wallpaper".to_string()
            } else {
                th.name.clone()
            };
            let lbl = Label::new(Some(&label_txt));
            lbl.add_css_class("iv2-theme-name");
            lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            lbl.set_max_width_chars(18);

            col.append(&dots);
            col.append(&lbl);
            overlay.set_child(Some(&col));

            if th.id == active {
                let chk = Label::new(Some("✓"));
                chk.add_css_class("iv2-theme-check");
                chk.set_halign(Align::End);
                chk.set_valign(Align::Start);
                overlay.add_overlay(&chk);
            }

            btn.set_child(Some(&overlay));

            let p_r = self.clone();
            btn.connect_clicked(move |_| {
                p_r.set_selected(i);
                p_r.activate_selected();
            });
            self.cards_box.append(&btn);
            self.card_buttons.borrow_mut().push(btn);
        }

        self.card_css.load_from_data(&css_buf);
        self.set_selected(0);
    }
}

fn wallpaper_placeholder_theme() -> Theme {
    let mut t = theme::builtin_themes()
        .into_iter()
        .next()
        .expect("at least one builtin theme");
    t.id = WALLPAPER_ID.to_string();
    t.name = "From Wallpaper".to_string();
    t.swatches = [
        "#5EDBB8".into(),
        "#A2B8B0".into(),
        "#A8CBE2".into(),
        "#F2B8A0".into(),
        "#DDE4E0".into(),
    ];
    t
}

pub fn create_theme_provider() -> CssProvider {
    let provider = CssProvider::new();
    if let Some(display) = gtk4::gdk::Display::default() {
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_USER + 101,
        );
    }
    provider
}

pub fn load_saved_theme() -> Option<Theme> {
    let id = read_saved_theme_id()?;
    if id == WALLPAPER_ID {
        let wp = wallpaper_path();
        if wp.exists() {
            let scheme = read_wallpaper_scheme();
            return crate::system_theme::extract_theme_with_matugen(&wp, scheme)
                .or_else(|_| theme::extract_theme_from_wallpaper(&wp))
                .ok();
        }
        return None;
    }
    let builtins = theme::builtin_themes();
    theme::find_theme(&builtins, &id)
}

pub fn wallpaper_theme_scheme_path() -> Option<PathBuf> {
    std::env::var("HOME")
        .ok()
        .map(|h| PathBuf::from(h).join(".config/dynamusic/theme-scheme"))
}

pub fn save_wallpaper_scheme(scheme: ThemeScheme) {
    if let Some(p) = wallpaper_theme_scheme_path() {
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let val = match scheme {
            ThemeScheme::Dark => "dark\n",
            ThemeScheme::Light => "light\n",
        };
        let _ = fs::write(p, val);
    }
}

pub fn read_wallpaper_scheme() -> ThemeScheme {
    wallpaper_theme_scheme_path()
        .and_then(|p| fs::read_to_string(p).ok())
        .map(|s| {
            if s.trim().eq_ignore_ascii_case("light") {
                ThemeScheme::Light
            } else {
                ThemeScheme::Dark
            }
        })
        .unwrap_or(ThemeScheme::Dark)
}

pub fn is_wallpaper_theme_active() -> bool {
    read_saved_theme_id().as_deref() == Some(WALLPAPER_ID)
}

fn theme_state_path() -> Option<PathBuf> {
    std::env::var("HOME")
        .ok()
        .map(|h| PathBuf::from(h).join(".config/dynamusic/theme"))
}

fn wallpaper_path() -> PathBuf {
    std::env::var("HOME")
        .map(|h| PathBuf::from(h).join(".config/sway/current_wallpaper"))
        .unwrap_or_else(|_| PathBuf::from("/tmp/current_wallpaper"))
}

fn read_saved_theme_id() -> Option<String> {
    let p = theme_state_path()?;
    fs::read_to_string(p)
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
}

fn save_theme_id(id: &str) {
    if let Some(p) = theme_state_path() {
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(p, format!("{id}\n"));
    }
}

fn hex_to_rgb(hex: &str) -> (f64, f64, f64) {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() < 6 {
        return (0.37, 0.86, 0.72);
    }
    let r = u8::from_str_radix(&clean[0..2], 16).unwrap_or(94) as f64 / 255.0;
    let g = u8::from_str_radix(&clean[2..4], 16).unwrap_or(219) as f64 / 255.0;
    let b = u8::from_str_radix(&clean[4..6], 16).unwrap_or(184) as f64 / 255.0;
    (r, g, b)
}
