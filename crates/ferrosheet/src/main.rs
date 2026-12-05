// No console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod grid;
mod loader;
mod recent;
#[cfg(windows)]
mod register;
#[cfg(target_os = "linux")]
#[path = "register_linux.rs"]
mod register;
mod rows;
mod settings;
mod text;
mod update;

use eframe::egui;

fn main() -> eframe::Result {
    let (restore, args) = update::take_restore(std::env::args_os().skip(1).collect());
    let arg = args.first().cloned();
    // Also used by the updater to start a downloaded exe once, without a window.
    if arg.as_deref() == Some(std::ffi::OsStr::new("--version")) {
        println!("ferrosheet {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    #[cfg(any(windows, target_os = "linux"))]
    if let Some(flag) = arg.as_ref().and_then(|a| a.to_str()) {
        let action = match flag {
            "--register" => Some(register::Action::Register),
            "--unregister" => Some(register::Action::Unregister),
            _ => None,
        };
        if let Some(action) = action {
            // `--quiet` (used by the Windows installer): no dialog, exit code only.
            if args.get(1).is_some_and(|a| a == "--quiet") {
                std::process::exit(i32::from(register::run_quiet(action).is_err()));
            }
            register::run(action);
            return Ok(());
        }
    }
    // Moved the exe after registering: point the association at the new place.
    #[cfg(any(windows, target_os = "linux"))]
    register::refresh_if_moved();
    // An update downloaded last time: swap it in and start that instead.
    if restore.is_none() && update::apply_pending(&args) {
        return Ok(());
    }
    update::clean_up();
    let new_doc = arg.as_deref() == Some(std::ffi::OsStr::new("--new"));
    let path = (!new_doc)
        .then_some(arg)
        .flatten()
        .map(std::path::PathBuf::from);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(text::APP)
        .with_inner_size(restore.map_or([1200.0, 800.0], |r| r.size))
        .with_min_inner_size([400.0, 300.0])
        .with_drag_and_drop(true)
        .with_icon(egui::IconData {
            rgba: include_bytes!("../assets/icon-64.rgba").to_vec(),
            width: 64,
            height: 64,
        });
    // After an update restart: same place, same size, same sheet.
    if let Some(r) = restore {
        viewport = viewport.with_position(r.pos).with_maximized(r.maximized);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let result = eframe::run_native(
        text::APP,
        options,
        Box::new(move |cc| {
            let mut app = app::App::new(&cc.egui_ctx, path);
            if new_doc {
                app.new_doc(&cc.egui_ctx);
            }
            if let Some(r) = restore {
                app.restore_sheet(r.sheet);
            }
            Ok(Box::new(app))
        }),
    );
    // After an update restart: stay (windowless) until the new version has started.
    update::finish();
    result
}
