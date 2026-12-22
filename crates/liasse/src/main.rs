#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod command;
mod desktop;
mod devices;
mod dialog;
mod scan;
mod settings;
mod theme;
mod update;
mod viewer;
mod widgets;
mod window;

#[cfg(test)]
mod tests;

fn main() -> anyhow::Result<()> {
    let options = egui::ViewportBuilder::default()
        .with_title("Liasse")
        .with_app_id("liasse")
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([760.0, 480.0])
        .with_icon(widgets::app_icon());
    update::clean();
    window::run(options, |ctx| {
        theme::install(ctx);
        let app = app::App::new(ctx, settings::data_folder())?;
        // Un document passé en argument (« Ouvrir avec ») s'ouvre directement.
        Ok(app.with_document(std::env::args_os().nth(1)))
    })?;
    update::restart();
    Ok(())
}
