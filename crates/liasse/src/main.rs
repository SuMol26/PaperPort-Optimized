#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod command;
mod desktop;
mod devices;
mod dialog;
mod duplicates;
mod help;
mod reminders;
mod scan;
mod send;
mod settings;
mod simple;
mod theme;
mod update;
mod viewer;
mod widgets;
mod window;

#[cfg(test)]
mod tests;

/// Option de la ligne de commande : numériser sans montrer le bureau.
pub const SCAN: &str = "--numeriser";

fn main() -> anyhow::Result<()> {
    let quick = std::env::args().any(|a| a == SCAN);
    let options = egui::ViewportBuilder::default()
        .with_title("Liasse")
        .with_app_id("liasse")
        .with_inner_size(if quick { [470.0, 640.0] } else { [1280.0, 800.0] })
        .with_min_inner_size(if quick { [420.0, 480.0] } else { [760.0, 480.0] })
        .with_icon(widgets::app_icon());
    update::clean();
    window::run(options, move |ctx| {
        theme::install(ctx);
        let app = app::App::new(ctx, settings::data_folder())?;
        if quick {
            return Ok(app.scan_only());
        }
        // Un document passé en argument (« Ouvrir avec ») s'ouvre directement.
        Ok(app.with_document(std::env::args_os().nth(1)))
    })?;
    update::restart();
    Ok(())
}
