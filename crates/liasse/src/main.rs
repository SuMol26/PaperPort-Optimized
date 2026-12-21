#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod command;
mod desktop;
mod dialog;
mod scan;
mod settings;
mod theme;
mod viewer;
mod widgets;

#[cfg(test)]
mod tests;

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Liasse")
            .with_app_id("liasse")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([760.0, 480.0])
            .with_icon(widgets::app_icon()),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "Liasse",
        options,
        Box::new(|cc| {
            theme::install(&cc.egui_ctx);
            let data = settings::data_folder();
            let app = app::App::new(&cc.egui_ctx, data)?;
            // Un document passé en argument (« Ouvrir avec ») s'ouvre directement.
            Ok(Box::new(app.with_document(std::env::args_os().nth(1))))
        }),
    )
}
