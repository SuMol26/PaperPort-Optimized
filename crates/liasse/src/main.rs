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
    // Direct3D d'abord sous Windows, OpenGL si le premier n'est pas disponible.
    #[cfg(windows)]
    if start(eframe::Renderer::Wgpu).is_ok() {
        return Ok(());
    }
    start(eframe::Renderer::Glow)
}

fn start(renderer: eframe::Renderer) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Liasse")
            .with_app_id("liasse")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([760.0, 480.0])
            .with_icon(widgets::app_icon()),
        renderer,
        #[cfg(windows)]
        wgpu_options: graphics(),
        ..Default::default()
    };
    eframe::run_native(
        "Liasse",
        options,
        Box::new(|cc| {
            theme::install(&cc.egui_ctx);
            #[cfg(windows)]
            if let Some(state) = &cc.wgpu_render_state {
                eprintln!("CARTE {:?}", state.adapter.get_info());
            }
            let app = app::App::new(&cc.egui_ctx, settings::data_folder())?;
            // Un document passé en argument (« Ouvrir avec ») s'ouvre directement.
            Ok(Box::new(app.with_document(std::env::args_os().nth(1))))
        }),
    )
}

/// Les réglages d'origine visent les jeux : deux images d'avance et la carte la plus
/// puissante. Une image d'avance se voit, sous la souris comme en déplaçant la fenêtre.
#[cfg(windows)]
fn graphics() -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{SurfaceConfig, WgpuConfiguration, WgpuSetup};
    // Provisoire : départage les modes d'affichage sur la machine de test.
    let mode = std::env::var("LIASSE_PRESENTATION").unwrap_or_default();
    if mode == "avant" {
        return WgpuConfiguration::default();
    }
    let mut options = WgpuConfiguration {
        surface: SurfaceConfig {
            present_mode: match mode.as_str() {
                "attente" => wgpu::PresentMode::Fifo,
                "remplace" => wgpu::PresentMode::Mailbox,
                _ => wgpu::PresentMode::Immediate,
            },
            desired_maximum_frame_latency: Some(1),
        },
        ..Default::default()
    };
    if let WgpuSetup::CreateNew(setup) = &mut options.wgpu_setup {
        // La puce graphique qui pilote l'écran : pas de copie d'une carte à l'autre.
        setup.power_preference = wgpu::PowerPreference::LowPower;
    }
    options
}
