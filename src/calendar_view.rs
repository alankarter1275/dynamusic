//! Island v2 Hover Peek (`01-hover-peek.png`) and Calendar (`04-calendar.png`).
//!
//! Two separate clean cards inside a Stack:
//! - `"peek"` (`430x140`): big 26px clock + clickable 5-day strip
//! - `"calendar"` (`430x334`): `<` Month Year `>` + S..S + month grid
//! Clicking the date strip on `"peek"` expands smoothly to `"calendar"`.

use crate::island_widgets::round_btn;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Button, Grid, Label, Orientation, Stack, StackTransitionType};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalCell {
    pub year: i32,
    pub month: i32,
    pub day: i32,
    pub in_month: bool,
    pub is_today: bool,
}

pub fn days_in_month(year: i32, month: i32) -> i32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

/// Day of week where `0 = Sunday .. 6 = Saturday` (Tomohiko Sakamoto algorithm).
pub fn day_of_week_sun0(year: i32, month: i32, day: i32) -> i32 {
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if month < 3 { year - 1 } else { year };
    ((y + y / 4 - y / 100 + y / 400 + T[(month - 1).clamp(0, 11) as usize] + day) % 7 + 7) % 7
}

pub fn month_name(month: i32) -> &'static str {
    match month {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        12 => "December",
        _ => "",
    }
}

pub fn step_month(year: i32, month: i32, delta: i32) -> (i32, i32) {
    let total = year * 12 + (month - 1) + delta;
    let new_y = total.div_euclid(12);
    let new_m = total.rem_euclid(12) + 1;
    (new_y, new_m)
}

/// Builds a 35- or 42-cell Sunday-first calendar matrix matching `04-calendar.png`.
pub fn build_month_grid(year: i32, month: i32, today: (i32, i32, i32)) -> Vec<CalCell> {
    let first_dow = day_of_week_sun0(year, month, 1);
    let cur_days = days_in_month(year, month);
    let (prev_y, prev_m) = step_month(year, month, -1);
    let prev_days = days_in_month(prev_y, prev_m);
    let (next_y, next_m) = step_month(year, month, 1);

    let total_cells = if first_dow + cur_days > 35 { 42 } else { 35 };
    let mut cells = Vec::with_capacity(total_cells as usize);

    for idx in 0..total_cells {
        let (y, m, d, in_month) = if idx < first_dow {
            let day = prev_days - (first_dow - 1 - idx);
            (prev_y, prev_m, day, false)
        } else if idx < first_dow + cur_days {
            (year, month, idx - first_dow + 1, true)
        } else {
            (next_y, next_m, idx - first_dow - cur_days + 1, false)
        };
        let is_today = (y, m, d) == today;
        cells.push(CalCell {
            year: y,
            month: m,
            day: d,
            in_month,
            is_today,
        });
    }
    cells
}

pub fn today_local() -> (i32, i32, i32) {
    if let Ok(dt) = glib::DateTime::now_local() {
        (dt.year(), dt.month(), dt.day_of_month())
    } else {
        (2026, 12, 26)
    }
}

#[derive(Clone)]
pub struct CalendarPanel {
    pub container: GtkBox,
    stack: Stack,
    title_lbl: Label,
    grid: Grid,
    cur_year: Rc<Cell<i32>>,
    cur_month: Rc<Cell<i32>>,
    peek_clock: Label,
    peek_days_box: GtkBox,
    on_mode_change: Rc<RefCell<Option<Rc<dyn Fn(bool)>>>>,
}

impl CalendarPanel {
    pub fn new() -> Self {
        let (ty, tm, _td) = today_local();
        let cur_year = Rc::new(Cell::new(ty));
        let cur_month = Rc::new(Cell::new(tm));
        let on_mode_change: Rc<RefCell<Option<Rc<dyn Fn(bool)>>>> = Rc::new(RefCell::new(None));

        let container = GtkBox::new(Orientation::Vertical, 0);
        container.add_css_class("iv2-panel-root");
        container.set_hexpand(true);
        container.set_vexpand(true);

        let stack = Stack::new();
        stack.set_transition_type(StackTransitionType::Crossfade);
        stack.set_transition_duration(crate::state::STACK_CROSSFADE_MS);
        stack.set_hhomogeneous(true);
        stack.set_vhomogeneous(false);
        container.append(&stack);

        // ------------------------------------------------------------------
        // Page 1: HOVER PEEK (01-hover-peek.png — 430x140)
        // ------------------------------------------------------------------
        let peek_page = GtkBox::new(Orientation::Vertical, 10);
        peek_page.add_css_class("iv2-panel");
        peek_page.set_valign(Align::Start);

        let peek_clock = Label::new(Some("00:00"));
        peek_clock.add_css_class("iv2-peek-clock");
        peek_clock.set_halign(Align::Center);

        let peek_days_box = GtkBox::new(Orientation::Horizontal, 0);
        peek_days_box.set_homogeneous(true);
        peek_days_box.set_hexpand(true);

        let date_btn = Button::new();
        date_btn.add_css_class("iv2-peek-date-btn");
        date_btn.set_can_focus(false);
        date_btn.set_tooltip_text(Some("Click to open Calendar"));
        date_btn.set_child(Some(&peek_days_box));

        peek_page.append(&peek_clock);
        peek_page.append(&date_btn);
        stack.add_named(&peek_page, Some("peek"));

        // ------------------------------------------------------------------
        // Page 2: FULL CALENDAR (04-calendar.png — 430x334)
        // ------------------------------------------------------------------
        let cal_page = GtkBox::new(Orientation::Vertical, 12);
        cal_page.add_css_class("iv2-panel");

        let hdr = GtkBox::new(Orientation::Horizontal, 10);
        hdr.set_valign(Align::Center);
        let prev_btn = round_btn("󰅁", "Previous month");
        let title_lbl = Label::new(Some(""));
        title_lbl.add_css_class("iv2-cal-title");
        title_lbl.set_hexpand(true);
        title_lbl.set_halign(Align::Center);
        let next_btn = round_btn("󰅂", "Next month");
        hdr.append(&prev_btn);
        hdr.append(&title_lbl);
        hdr.append(&next_btn);
        cal_page.append(&hdr);

        let dow_row = Grid::new();
        dow_row.set_column_homogeneous(true);
        dow_row.set_column_spacing(4);
        for (i, d) in ["S", "M", "T", "W", "T", "F", "S"].iter().enumerate() {
            let lbl = Label::new(Some(d));
            lbl.add_css_class("iv2-sub");
            lbl.set_halign(Align::Center);
            dow_row.attach(&lbl, i as i32, 0, 1, 1);
        }
        cal_page.append(&dow_row);

        let grid = Grid::new();
        grid.set_column_homogeneous(true);
        grid.set_row_homogeneous(true);
        grid.set_column_spacing(4);
        grid.set_row_spacing(4);
        cal_page.append(&grid);

        stack.add_named(&cal_page, Some("calendar"));
        stack.set_visible_child_name("peek");

        let panel = Self {
            container,
            stack,
            title_lbl,
            grid,
            cur_year,
            cur_month,
            peek_clock,
            peek_days_box,
            on_mode_change,
        };

        {
            let p = panel.clone();
            date_btn.connect_clicked(move |_| p.show_calendar());
        }
        {
            let p = panel.clone();
            prev_btn.connect_clicked(move |_| p.shift_month(-1));
        }
        {
            let p = panel.clone();
            next_btn.connect_clicked(move |_| p.shift_month(1));
        }

        panel.refresh();
        panel
    }

    /// Callback receives `true` when showing the full calendar, `false` for peek.
    pub fn set_on_mode_change(&self, cb: impl Fn(bool) + 'static) {
        *self.on_mode_change.borrow_mut() = Some(Rc::new(cb));
    }

    pub fn is_calendar_open(&self) -> bool {
        self.stack.visible_child_name().as_deref() == Some("calendar")
    }

    pub fn show_peek(&self) {
        self.show_peek_with_snap(false);
    }

    pub fn show_peek_instant(&self) {
        self.show_peek_with_snap(true);
    }

    fn show_peek_with_snap(&self, instant: bool) {
        self.refresh();
        if instant {
            crate::state::snap_stack(&self.stack, "peek");
        } else {
            self.stack.set_visible_child_name("peek");
        }
        if let Some(cb) = self.on_mode_change.borrow().as_ref() {
            cb(false);
        }
    }

    pub fn show_calendar(&self) {
        self.refresh();
        self.stack.set_visible_child_name("calendar");
        if let Some(cb) = self.on_mode_change.borrow().as_ref() {
            cb(true);
        }
    }

    pub fn refresh(&self) {
        let today = today_local();
        self.cur_year.set(today.0);
        self.cur_month.set(today.1);
        if let Ok(dt) = glib::DateTime::now_local() {
            if let Ok(s) = dt.format("%H:%M") {
                self.peek_clock.set_label(&s);
            }
            self.rebuild_peek(&dt);
        }
        self.render_month();
    }

    fn shift_month(&self, delta: i32) {
        let (ny, nm) = step_month(self.cur_year.get(), self.cur_month.get(), delta);
        self.cur_year.set(ny);
        self.cur_month.set(nm);
        self.render_month();
    }

    fn rebuild_peek(&self, now: &glib::DateTime) {
        while let Some(c) = self.peek_days_box.first_child() {
            self.peek_days_box.remove(&c);
        }
        for offset in -2..=2 {
            let Ok(day) = now.add_days(offset) else {
                continue;
            };
            let col = GtkBox::new(Orientation::Vertical, 1);
            col.set_halign(Align::Center);
            col.set_valign(Align::Center);
            let dow = day.day_of_week();
            let short = if offset == 0 {
                match dow {
                    1 => "MON",
                    2 => "TUE",
                    3 => "WED",
                    4 => "THU",
                    5 => "FRI",
                    6 => "SAT",
                    _ => "SUN",
                }
            } else {
                match dow {
                    1 => "M",
                    2 => "T",
                    3 => "W",
                    4 => "T",
                    5 => "F",
                    6 => "S",
                    _ => "S",
                }
            };
            let dow_lbl = Label::new(Some(short));
            let num_lbl = Label::new(Some(&format!("{}", day.day_of_month())));
            if offset == 0 {
                dow_lbl.add_css_class("iv2-peek-today");
                num_lbl.add_css_class("iv2-peek-today-num");
            } else if dow == 7 {
                dow_lbl.add_css_class("iv2-peek-sun");
                num_lbl.add_css_class("iv2-peek-sun");
            } else if offset == -2 {
                dow_lbl.add_css_class("iv2-peek-faint");
                num_lbl.add_css_class("iv2-peek-faint");
            } else {
                dow_lbl.add_css_class("iv2-sub");
                num_lbl.add_css_class("iv2-peek-dim-num");
            }
            col.append(&dow_lbl);
            col.append(&num_lbl);
            self.peek_days_box.append(&col);
        }
    }

    fn render_month(&self) {
        while let Some(c) = self.grid.first_child() {
            self.grid.remove(&c);
        }
        let y = self.cur_year.get();
        let m = self.cur_month.get();
        self.title_lbl.set_label(&format!("{} {y}", month_name(m)));
        let today = today_local();
        let cells = build_month_grid(y, m, today);
        for (idx, cell) in cells.into_iter().enumerate() {
            let lbl = Label::new(Some(&format!("{}", cell.day)));
            lbl.add_css_class("iv2-cal-day");
            lbl.set_size_request(44, 34);
            lbl.set_halign(Align::Center);
            lbl.set_valign(Align::Center);
            if cell.is_today {
                lbl.add_css_class("today");
            } else if !cell.in_month {
                lbl.add_css_class("out");
            }
            self.grid
                .attach(&lbl, (idx % 7) as i32, (idx / 7) as i32, 1, 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_december_2026_matches_mockup() {
        assert_eq!(day_of_week_sun0(2026, 12, 1), 2);
        let grid = build_month_grid(2026, 12, (2026, 12, 25));
        assert_eq!(grid.len(), 35);
        assert_eq!((grid[0].day, grid[0].in_month), (29, false));
        assert_eq!((grid[1].day, grid[1].in_month), (30, false));
        assert_eq!((grid[2].day, grid[2].in_month), (1, true));
        assert_eq!(grid[26].day, 25);
        assert!(grid[26].is_today);
        assert_eq!((grid[33].day, grid[33].in_month), (1, false));
        assert_eq!((grid[34].day, grid[34].in_month), (2, false));
    }

    #[test]
    fn test_step_month_wrap() {
        assert_eq!(step_month(2026, 1, -1), (2025, 12));
        assert_eq!(step_month(2026, 12, 1), (2027, 1));
    }
}
