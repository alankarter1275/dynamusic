#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod backend;
#[allow(dead_code)]
mod config;
mod engine;
#[allow(dead_code)]
mod ipc;
#[allow(dead_code)]
mod mpd_client;
#[allow(dead_code)]
mod player_view;
mod queue;
#[allow(dead_code)]
mod search;
#[allow(dead_code)]
mod state;
#[allow(dead_code)]
mod toast;
mod ui;
mod visualizer;

use gtk4::prelude::*;
use gtk4::Application;
use std::rc::Rc;

fn main() {
    backend::cleanup_album_art_cache();

    if std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GSK_RENDERER", "cairo");
    }

    let app = Application::builder()
        .application_id("com.kunalsingh.dynamicisland")
        .build();

    app.connect_activate(|app| {
        // 1. Build the raw UI widgets (Skeleton)
        let widgets = ui::build(app);

        // 2. Set up the bounded communication channels
        let (cmd_tx, cmd_rx) = async_channel::bounded::<backend::BackendCommand>(20);
        backend::start_worker(cmd_rx);

        // 3. Build the Queue Panel
        let q_panel_rc = Rc::new(queue::QueuePanel::new(
            widgets.view_stack.clone(),
            cmd_tx.clone(),
        ));
        widgets
            .view_stack
            .add_named(&q_panel_rc.container, Some("queue_page"));

        // 4. Attach all logic, physics, and state (Brain)
        engine::start(widgets.clone(), q_panel_rc, cmd_tx);

        // 5. Sway Input Region Fix
        let initial_window = widgets.window.clone();
        gtk4::glib::timeout_add_local_once(std::time::Duration::from_millis(300), move || {
            initial_window.present();
        });
    });

    app.run();
}
