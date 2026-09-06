#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod backend;
mod engine;
mod queue;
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
    if std::env::var_os("MALLOC_ARENA_MAX").is_none() {
        std::env::set_var("MALLOC_ARENA_MAX", "1");
    }
    if std::env::var_os("MALLOC_TRIM_THRESHOLD_").is_none() {
        std::env::set_var("MALLOC_TRIM_THRESHOLD_", "65536");
    }
    if std::env::var_os("MALLOC_MMAP_THRESHOLD_").is_none() {
        std::env::set_var("MALLOC_MMAP_THRESHOLD_", "65536");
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

        // 6. Periodic Memory Purge: aggressively returns freed heap pages to OS
        gtk4::glib::timeout_add_seconds_local(45, || {
            extern "C" {
                fn malloc_trim(pad: usize) -> i32;
            }
            unsafe {
                malloc_trim(0);
            }
            gtk4::glib::ControlFlow::Continue
        });
    });

    app.run();
}
