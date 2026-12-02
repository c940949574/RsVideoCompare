#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod decoder;
mod gui;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("VideoCompare - A/B 视频对比")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([800.0, 500.0]),
        ..Default::default()
    };
    eframe::run_native(
        "VideoCompare",
        options,
        Box::new(|cc| Ok(Box::new(gui::CompareApp::new(cc)))),
    )
}
