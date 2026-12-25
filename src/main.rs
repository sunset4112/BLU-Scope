#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod app;
mod capture;
mod chart;
mod device;
mod files;
mod firmware;
mod signal;
mod space;
mod trace;
mod ui;

use eframe::egui;
use std::path::PathBuf;
const VERSION_LABEL: &str = concat!("v", env!("CARGO_PKG_VERSION"));
fn main() {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    let dark_preview = first.as_deref() == Some(std::ffi::OsStr::new("--preview-dark"));
    let preview = dark_preview || first.as_deref() == Some(std::ffi::OsStr::new("--preview"));
    let picture = preview.then(|| args.next().map(PathBuf::from)).flatten();
    let opening = if preview {
        args.next().map(PathBuf::from)
    } else {
        first.map(PathBuf::from)
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(format!("BLU Scope {VERSION_LABEL}  |  电流与功耗分析"))
            .with_inner_size([1280., 824.])
            .with_min_inner_size([1000., 650.])
            .with_icon(ui::icon()),
        ..Default::default()
    };
    let result = eframe::run_native(
        "BLU Scope",
        options,
        Box::new(move |cc| {
            let app = app::App::new(&cc.egui_ctx, picture, opening);
            if dark_preview {
                ui::apply_theme(&cc.egui_ctx, egui::Theme::Dark);
            }
            Ok(Box::new(app))
        }),
    );
    if let Err(e) = result {
        if preview {
            eprintln!("{e:?}");
        } else {
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title("BLU Scope 启动失败")
                .set_description(e.to_string())
                .show();
        }
        std::process::exit(1);
    }
}
