//! Sun Shell —— 跨平台原生 SSH 客户端（纯 Rust / egui）。
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod app;
mod control;
mod icons;
mod profile_editor;
mod sftp_panel;
mod terminal_view;
mod theme;

use eframe::egui;

fn main() -> eframe::Result {
    #[allow(unused_mut)]
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Sun Shell")
        .with_inner_size([1280.0, 820.0])
        .with_min_inner_size([980.0, 640.0]);

    // macOS：隐藏标题栏、内容延伸到窗口顶部（原生红绿灯浮在自绘顶栏上）。
    #[cfg(target_os = "macos")]
    {
        viewport = viewport
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false)
            .with_movable_by_background(false);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "Sun Shell",
        options,
        Box::new(|cc| Ok(Box::new(app::SunApp::new(cc)))),
    )
}
