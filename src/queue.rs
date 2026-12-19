use crate::backend::BackendCommand;
use gtk4::prelude::*;
use gtk4::{
    Align, Box, Button, Entry, Label, ListBox, ListBoxRow, Orientation, Overlay, ScrolledWindow,
    SelectionMode, Stack,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[allow(dead_code)]
#[derive(Clone)]
pub struct TrackData {
    pub title: String,
    pub artist: String,
    pub duration: String,
    pub file_uri: String,
    pub is_playing: bool,
    pub queue_pos: Option<u32>,
    pub track_count: Option<usize>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
}

pub struct QueuePanel {
    pub container: Overlay,
    pub scrolled_window: ScrolledWindow,
    pub btn_back: Button,
    pub btn_rmpc: Button,
    pub search_bar: Entry,
    pub current_scope: Rc<RefCell<String>>,
    pub list_box: ListBox,
    pub current_playback_index: Rc<RefCell<u32>>,
    pub body_stack: Stack,
    pub total_queue_len: Rc<Cell<usize>>,
    pub save_count_lbl: Label,
    pub save_entry: Entry,
    view_stack: Stack,
    cmd_tx: async_channel::Sender<BackendCommand>,
}

impl QueuePanel {
    pub fn new(view_stack: Stack, cmd_tx: async_channel::Sender<BackendCommand>) -> Self {
        let container = Overlay::new();

        let main_vbox = Box::new(Orientation::Vertical, 16);
        main_vbox.set_margin_top(12);
        main_vbox.set_margin_bottom(12);
        main_vbox.set_margin_start(12);
        main_vbox.set_margin_end(12);

        let current_scope = Rc::new(RefCell::new("any".to_string()));
        let total_queue_len = Rc::new(Cell::new(0));

        // --- HEADER ---
        let header = Box::new(Orientation::Horizontal, 0);

        let btn_back = Button::with_label("󰁍 Back");
        btn_back.add_css_class("queue-btn");
        btn_back.set_can_focus(false);
        btn_back.set_tooltip_text(Some("Back to Player"));

        let search_wrapper = Box::new(Orientation::Horizontal, 4);
        search_wrapper.add_css_class("queue-search-wrapper");
        search_wrapper.set_hexpand(true);
        search_wrapper.set_valign(Align::Center);

        let search_bar = Entry::builder()
            .placeholder_text("Search... (type / for filters)")
            .css_classes(["queue-search-input"])
            .hexpand(true)
            .valign(Align::Center)
            .build();

        let scope_pill = Button::with_label("");
        scope_pill.add_css_class("queue-scope-pill");
        scope_pill.set_visible(false);
        scope_pill.set_can_focus(false);
        scope_pill.set_valign(Align::Center);

        search_wrapper.append(&search_bar);
        search_wrapper.append(&scope_pill);

        let search_overlay = Overlay::new();
        search_overlay.set_child(Some(&search_wrapper));
        search_overlay.set_margin_start(12);
        search_overlay.set_margin_end(12);
        search_overlay.set_hexpand(true);

        let btn_rmpc = Button::with_label("󰎆 rmpc");
        btn_rmpc.add_css_class("queue-btn");
        btn_rmpc.set_can_focus(false);
        btn_rmpc.set_tooltip_text(Some("Open rmpc Terminal Client"));

        header.append(&btn_back);
        header.append(&search_overlay);
        header.append(&btn_rmpc);

        // --- INLINE FILTER GRID (COMMAND PALETTE) ---
        let filter_wrapper = Box::new(Orientation::Vertical, 0);
        filter_wrapper.set_valign(Align::Start);
        filter_wrapper.set_margin_top(12);
        filter_wrapper.set_halign(Align::Center);

        let filter_grid = gtk4::Grid::builder()
            .row_spacing(16)
            .column_spacing(16)
            .build();

        let filters = [
            ("1", "Playlist", "playlist"),
            ("2", "Artist", "artist"),
            ("3", "Album", "album"),
            ("4", "Title", "title"),
        ];

        let scope_list_clone = current_scope.clone();
        let pill_list_clone = scope_pill.clone();
        let bar_list_clone = search_bar.clone();

        for (i, (num, label, tag)) in filters.iter().enumerate() {
            let btn = Button::new();
            btn.add_css_class("inline-filter-btn");
            btn.set_can_focus(false);

            let hbox = Box::new(Orientation::Horizontal, 0);
            hbox.set_halign(Align::Center);

            let num_lbl = Label::new(Some(*num));
            num_lbl.add_css_class("filter-num");

            let text_lbl = Label::new(Some(*label));
            text_lbl.add_css_class("filter-text");

            hbox.append(&num_lbl);
            hbox.append(&text_lbl);
            btn.set_child(Some(&hbox));

            let tag_str = tag.to_string();
            let scope_click = scope_list_clone.clone();
            let pill_click = pill_list_clone.clone();
            let bar_click = bar_list_clone.clone();

            btn.connect_clicked(move |_| {
                *scope_click.borrow_mut() = tag_str.clone();
                pill_click.set_label(&tag_str);
                pill_click.set_visible(true);
                bar_click.set_text(" ");
                bar_click.set_text("");
                bar_click.grab_focus();
            });

            let col = (i % 2) as i32;
            let row = (i / 2) as i32;
            filter_grid.attach(&btn, col, row, 1, 1);
        }
        filter_wrapper.append(&filter_grid);

        // --- MAIN BODY STACK (Crossfade Integration) ---
        let body_stack = Stack::new();
        body_stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
        body_stack.set_transition_duration(150);

        let scrolled_window = ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .hexpand(true)
            .vexpand(true)
            .build();

        // --- LIST BODY (Queue) ---
        let list_box = ListBox::new();
        list_box.set_selection_mode(SelectionMode::Single);
        list_box.add_css_class("queue-list");
        scrolled_window.set_child(Some(&list_box));

        // --- SAVE PLAYLIST UI ---
        let save_wrapper = Box::new(Orientation::Vertical, 8);
        save_wrapper.set_valign(Align::Start);
        save_wrapper.set_margin_top(12);
        save_wrapper.set_margin_start(12);
        save_wrapper.set_margin_end(12);

        let save_title = Label::new(Some("Save as Playlist"));
        save_title.add_css_class("save-title");
        save_title.set_halign(Align::Start);

        let save_count_lbl = Label::new(Some("Saving 0 tracks"));
        save_count_lbl.add_css_class("save-track-count");
        save_count_lbl.set_halign(Align::Start);

        let input_row = Box::new(Orientation::Horizontal, 8);
        input_row.set_valign(Align::Center);

        let save_entry = Entry::builder()
            .placeholder_text("Name your playlist...")
            .css_classes(["save-entry"])
            .hexpand(true)
            .build();

        let btn_cancel_save = Button::with_label("Cancel");
        btn_cancel_save.add_css_class("save-action-btn");
        btn_cancel_save.add_css_class("cancel");

        let btn_confirm_save = Button::with_label("Save");
        btn_confirm_save.add_css_class("save-action-btn");
        btn_confirm_save.add_css_class("confirm");

        input_row.append(&save_entry);
        input_row.append(&btn_cancel_save);
        input_row.append(&btn_confirm_save);

        save_wrapper.append(&save_title);
        save_wrapper.append(&save_count_lbl);
        save_wrapper.append(&input_row);

        // Actions for Save UI
        let bs_save_close = body_stack.clone();
        btn_cancel_save.connect_clicked(move |_| {
            bs_save_close.set_visible_child_name("queue");
        });

        let bs_save_confirm = body_stack.clone();
        let cmd_tx_save = cmd_tx.clone();
        let save_entry_clone = save_entry.clone();
        btn_confirm_save.connect_clicked(move |_| {
            let name = save_entry_clone.text().to_string();
            if !name.trim().is_empty() {
                let _ = cmd_tx_save.send_blocking(BackendCommand::SaveQueue(name));
            }
            bs_save_confirm.set_visible_child_name("queue");
        });

        body_stack.add_named(&scrolled_window, Some("queue"));
        body_stack.add_named(&filter_wrapper, Some("filters"));
        body_stack.add_named(&save_wrapper, Some("save"));

        // --- VIM NAVIGATION BINDINGS (j / k / Enter / Arrows) ---
        let list_key_ctrl = gtk4::EventControllerKey::new();
        let lb_vim_clone = list_box.clone();
        list_key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
            let idx = lb_vim_clone.selected_row().map(|r| r.index()).unwrap_or(-1);
            // FIX: Added Down arrow key mapping alongside j
            if keyval == gtk4::gdk::Key::j || keyval == gtk4::gdk::Key::Down {
                if let Some(row) = lb_vim_clone.row_at_index(idx + 1) {
                    lb_vim_clone.select_row(Some(&row));
                    row.grab_focus();
                }
                return gtk4::glib::Propagation::Stop;
            // FIX: Added Up arrow key mapping alongside k
            } else if keyval == gtk4::gdk::Key::k || keyval == gtk4::gdk::Key::Up {
                if idx > 0 {
                    if let Some(row) = lb_vim_clone.row_at_index(idx - 1) {
                        lb_vim_clone.select_row(Some(&row));
                        row.grab_focus();
                    }
                }
                return gtk4::glib::Propagation::Stop;
            } else if keyval == gtk4::gdk::Key::Return {
                if let Some(row) = lb_vim_clone.selected_row() {
                    row.activate();
                }
                return gtk4::glib::Propagation::Stop;
            }
            gtk4::glib::Propagation::Proceed
        });
        list_box.add_controller(list_key_ctrl);

        // --- LOGIC: TEXT CHANGES & COMMAND PARSING ---
        let bs_changed = body_stack.clone();
        search_bar.connect_changed(move |entry| {
            let text = entry.text();
            if text.starts_with('/') {
                bs_changed.set_visible_child_name("filters");
            } else {
                bs_changed.set_visible_child_name("queue");
            }
        });

        let scope_act = current_scope.clone();
        let pill_act = scope_pill.clone();

        search_bar.connect_activate(move |entry| {
            let text = entry.text().to_string();
            if text.starts_with('/') {
                let tag = match text.as_str() {
                    "/1" => Some("playlist"),
                    "/2" => Some("artist"),
                    "/3" => Some("album"),
                    "/4" => Some("title"),
                    _ => None,
                };
                if let Some(t) = tag {
                    *scope_act.borrow_mut() = t.to_string();
                    pill_act.set_label(t);
                    pill_act.set_visible(true);

                    entry.set_text(" ");
                    entry.set_text("");
                }
            }
        });

        let scope_backspace = current_scope.clone();
        let pill_backspace = scope_pill.clone();
        let bar_key_clone = search_bar.clone();
        let lb_clone_for_esc = list_box.clone();
        let key_ctrl = gtk4::EventControllerKey::new();

        key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
            if keyval == gtk4::gdk::Key::Escape {
                *scope_backspace.borrow_mut() = "any".to_string();
                pill_backspace.set_visible(false);
                bar_key_clone.set_text(" ");
                bar_key_clone.set_text("");
                lb_clone_for_esc.grab_focus();
                return gtk4::glib::Propagation::Stop;
            }

            if keyval == gtk4::gdk::Key::BackSpace
                && bar_key_clone.text().is_empty()
                && pill_backspace.is_visible()
            {
                *scope_backspace.borrow_mut() = "any".to_string();
                pill_backspace.set_visible(false);
                bar_key_clone.set_text(" ");
                bar_key_clone.set_text("");
                return gtk4::glib::Propagation::Stop;
            }
            gtk4::glib::Propagation::Proceed
        });
        search_bar.add_controller(key_ctrl);

        let scope_pill_click = current_scope.clone();
        let bar_pill_click = search_bar.clone();
        scope_pill.connect_clicked(move |btn| {
            *scope_pill_click.borrow_mut() = "any".to_string();
            btn.set_visible(false);

            bar_pill_click.set_text(" ");
            bar_pill_click.set_text("");

            bar_pill_click.grab_focus();
        });

        // --- DRAG AND DROP ---
        let drop_target =
            gtk4::DropTarget::new(gtk4::glib::Type::STRING, gtk4::gdk::DragAction::MOVE);
        let lb_motion = list_box.clone();
        drop_target.connect_motion(move |_, _, y| {
            let mut i = 0;
            while let Some(r) = lb_motion.row_at_index(i) {
                r.remove_css_class("drag-hover");
                i += 1;
            }
            if let Some(row) = lb_motion.row_at_y(y as i32) {
                row.add_css_class("drag-hover");
            }
            gtk4::gdk::DragAction::MOVE
        });

        let lb_leave = list_box.clone();
        drop_target.connect_leave(move |_| {
            let mut i = 0;
            while let Some(r) = lb_leave.row_at_index(i) {
                r.remove_css_class("drag-hover");
                i += 1;
            }
        });

        let lb_drop = list_box.clone();
        let cmd_tx_drop = cmd_tx.clone();
        drop_target.connect_drop(move |_, value, _, y| {
            let mut i = 0;
            while let Some(r) = lb_drop.row_at_index(i) {
                r.remove_css_class("drag-hover");
                i += 1;
            }
            if let Ok(from_pos_str) = value.get::<String>() {
                if let Ok(from_pos) = from_pos_str.parse::<u32>() {
                    if let Some(target_row) = lb_drop.row_at_y(y as i32) {
                        if let Ok(to_pos) = target_row.widget_name().to_string().parse::<u32>() {
                            let _ = cmd_tx_drop
                                .send_blocking(BackendCommand::MoveQueue(from_pos, to_pos));
                            return true;
                        }
                    }
                }
            }
            false
        });
        list_box.add_controller(drop_target);

        scrolled_window.set_child(Some(&list_box));

        main_vbox.append(&header);
        main_vbox.append(&body_stack);
        container.set_child(Some(&main_vbox));

        Self {
            container,
            scrolled_window,
            btn_back,
            btn_rmpc,
            search_bar,
            current_scope,
            list_box,
            current_playback_index: Rc::new(RefCell::new(0)),
            body_stack,
            total_queue_len,
            save_count_lbl,
            save_entry,
            view_stack,
            cmd_tx,
        }
    }

    pub fn show_save_ui(&self) {
        self.save_entry.set_text("");
        let count = self.total_queue_len.get();
        self.save_count_lbl.set_label(&format!(
            "Saving {} track{}",
            count,
            if count == 1 { "" } else { "s" }
        ));
        self.body_stack.set_visible_child_name("save");
        self.save_entry.grab_focus();
    }

    pub fn update(&self, tracks: Vec<TrackData>, is_search: bool, total_len: usize) {
        let adj = self.scrolled_window.vadjustment();
        let current_scroll = adj.value();

        while let Some(child) = self.list_box.first_child() {
            self.list_box.remove(&child);
        }

        let curr_idx = *self.current_playback_index.borrow();
        let scope_str = self.current_scope.borrow().clone();

        if !is_search {
            self.total_queue_len.set(total_len);
        }

        for track in tracks {
            self.add_row(track, is_search, curr_idx, &scope_str);
        }

        if current_scroll > 0.0 && !is_search {
            let adj_clone = adj.clone();
            gtk4::glib::timeout_add_local_once(std::time::Duration::from_millis(10), move || {
                adj_clone.set_value(current_scroll)
            });
        }
    }

    fn add_row(&self, track: TrackData, is_search: bool, current_playing_idx: u32, scope: &str) {
        let is_album_scope = is_search && scope == "album";
        let is_playlist_scope = is_search && scope == "playlist";

        let row = ListBoxRow::new();
        row.add_css_class("queue-row");
        if track.is_playing {
            row.add_css_class("playing-row");
        }

        if let Some(pos) = track.queue_pos {
            row.set_widget_name(&pos.to_string());
            let drag_source = gtk4::DragSource::new();
            drag_source.set_actions(gtk4::gdk::DragAction::MOVE);
            drag_source.connect_prepare(move |_, _, _| {
                Some(gtk4::gdk::ContentProvider::for_value(
                    &pos.to_string().to_value(),
                ))
            });
            row.add_controller(drag_source);
        }

        let hbox = Box::new(Orientation::Horizontal, 12);
        hbox.set_margin_start(8);
        hbox.set_margin_end(8);
        hbox.set_margin_top(6);
        hbox.set_margin_bottom(6);

        let pill = Box::new(Orientation::Vertical, 0);
        pill.set_size_request(4, 14);
        pill.set_valign(Align::Center);
        pill.add_css_class("queue-pill");
        if track.is_playing {
            pill.add_css_class("active");
        }

        let text_vbox = Box::new(Orientation::Vertical, 0);
        text_vbox.set_valign(Align::Center);
        text_vbox.set_hexpand(true);

        let title_lbl = Label::new(Some(&track.title));
        title_lbl.add_css_class("queue-title");
        title_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        title_lbl.set_halign(Align::Start);

        let artist_lbl = Label::new(Some(&track.artist));
        artist_lbl.add_css_class("queue-artist");
        artist_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        artist_lbl.set_halign(Align::Start);

        text_vbox.append(&title_lbl);
        text_vbox.append(&artist_lbl);

        let action_box = Box::new(Orientation::Horizontal, 8);
        action_box.add_css_class("row-actions");

        let cmd_tx_clone = self.cmd_tx.clone();

        let tx_activate = cmd_tx_clone.clone();
        let vs_activate = self.view_stack.clone();
        let a_name_activate = match &track.album {
            Some(a) if !a.is_empty() => a.clone(),
            _ => track.title.clone(),
        };
        let uri_activate = track.file_uri.clone();
        let pl_activate = track.title.clone();
        let pos_activate = track.queue_pos;

        row.connect_activate(move |_| {
            if is_search {
                if is_album_scope {
                    let _ = tx_activate
                        .send_blocking(BackendCommand::ClearAndPlayAlbum(a_name_activate.clone()));
                } else if is_playlist_scope {
                    if uri_activate == "master" {
                        let _ = tx_activate.send_blocking(BackendCommand::CropAndLoadMaster);
                    } else {
                        let _ = tx_activate.send_blocking(BackendCommand::CropAndLoadPlaylist(
                            pl_activate.clone(),
                        ));
                    }
                } else {
                    let _ =
                        tx_activate.send_blocking(BackendCommand::PlayNext(uri_activate.clone()));
                }
            } else {
                if let Some(pos) = pos_activate {
                    let _ = tx_activate.send_blocking(BackendCommand::PlayQueue(pos));
                }
            }
            vs_activate.set_visible_child_name("player_page");
        });

        let click_gesture = gtk4::GestureClick::new();
        click_gesture.connect_released(move |gesture, _, _, _| {
            if let Some(widget) = gesture.widget() {
                if let Ok(r) = widget.downcast::<ListBoxRow>() {
                    r.activate();
                }
            }
        });
        row.add_controller(click_gesture);

        if is_search {
            if is_album_scope {
                let btn_next = Button::with_label("");
                btn_next.add_css_class("row-action-btn");
                btn_next.set_can_focus(false);
                let tx_next = cmd_tx_clone.clone();
                let a_name_next = match &track.album {
                    Some(a) if !a.is_empty() => a.clone(),
                    _ => track.title.clone(),
                };
                btn_next.connect_clicked(move |_| {
                    let _ =
                        tx_next.send_blocking(BackendCommand::InsertAlbumNext(a_name_next.clone()));
                });

                let btn_add = Button::with_label("󰐒");
                btn_add.add_css_class("row-action-btn");
                btn_add.add_css_class("add-btn");
                btn_add.set_can_focus(false);
                let tx_add = cmd_tx_clone.clone();
                let a_name_add = match &track.album {
                    Some(a) if !a.is_empty() => a.clone(),
                    _ => track.title.clone(),
                };
                btn_add.connect_clicked(move |_| {
                    let _ =
                        tx_add.send_blocking(BackendCommand::AppendAlbumEnd(a_name_add.clone()));
                });

                action_box.append(&btn_next);
                action_box.append(&btn_add);
            } else if !is_playlist_scope {
                let btn_next = Button::with_label("");
                btn_next.add_css_class("row-action-btn");
                btn_next.set_can_focus(false);
                let u_next = track.file_uri.clone();
                let tx_next = cmd_tx_clone.clone();
                btn_next.connect_clicked(move |_| {
                    let _ = tx_next.send_blocking(BackendCommand::SmartInsert(
                        u_next.clone(),
                        current_playing_idx + 1,
                    ));
                });

                let btn_add = Button::with_label("󰐒");
                btn_add.add_css_class("row-action-btn");
                btn_add.add_css_class("add-btn");
                btn_add.set_can_focus(false);
                let u2 = track.file_uri.clone();
                let tx2 = cmd_tx_clone.clone();
                btn_add.connect_clicked(move |_| {
                    let _ = tx2.send_blocking(BackendCommand::SmartInsert(
                        u2.clone(),
                        current_playing_idx + 26,
                    ));
                });

                action_box.append(&btn_next);
                action_box.append(&btn_add);
            }
        } else {
            let btn_next = Button::with_label("");
            btn_next.add_css_class("row-action-btn");
            btn_next.set_can_focus(false);
            let tx_n = cmd_tx_clone.clone();
            if let Some(pos) = track.queue_pos {
                btn_next.connect_clicked(move |_| {
                    let mut target = current_playing_idx + 1;
                    if pos < current_playing_idx {
                        target = current_playing_idx;
                    }
                    let _ = tx_n.send_blocking(BackendCommand::MoveQueue(pos, target));
                });
            }

            let btn_trash = Button::with_label("󰧧");
            btn_trash.add_css_class("row-action-btn");
            btn_trash.add_css_class("trash-btn");
            btn_trash.set_can_focus(false);
            let tx_d = cmd_tx_clone.clone();
            if let Some(pos) = track.queue_pos {
                btn_trash.connect_clicked(move |_| {
                    let _ = tx_d.send_blocking(BackendCommand::DeleteQueue(pos));
                });
            }
            action_box.append(&btn_next);
            action_box.append(&btn_trash);
        }

        let duration_str = if is_album_scope {
            format!("{} Tracks", track.track_count.unwrap_or(0))
        } else {
            track.duration.clone()
        };
        let duration_lbl = Label::new(Some(&duration_str));
        duration_lbl.add_css_class("queue-duration");

        hbox.append(&pill);
        hbox.append(&text_vbox);
        hbox.append(&action_box);
        hbox.append(&duration_lbl);
        row.set_child(Some(&hbox));

        self.list_box.append(&row);
    }
}
