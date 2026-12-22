//! Fenêtres de saisie.

use std::path::PathBuf;

use egui::{Id, Key, Modal, RichText};
use egui_phosphor::regular as ph;
use liasse_core::pages::Info;

use crate::app::{App, SCALES};
use crate::command::Command;
use crate::settings::ThemeChoice;
use crate::theme;

pub enum Dialog {
    NewFolder { parent: PathBuf, name: String },
    Rename { path: PathBuf, name: String },
    Properties { path: PathBuf, info: Option<Info> },
    /// Texte d'une note ou d'un cadre, avant de le poser.
    AnnotationText { target: TextTarget, text: String },
    About,
    /// Gestionnaire de dossiers.
    Folders,
    PageNumber { number: String },
    Options,
    /// Assistant de capture.
    Capture,
}

/// Images entières chronométrées par « À propos ».
pub const REDRAWS: usize = 30;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TextTarget {
    Note { page: usize, at: [f32; 2] },
    Box { page: usize, rect: liasse_core::geom::Rect },
}

pub enum Outcome {
    Stay,
    Cancel,
    Accept,
}

impl App {
    pub fn show_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.dialog.take() else { return };
        let response = Modal::new(Id::unique("dialogue"));
        let frame = egui::Frame::window(&ctx.global_style()).inner_margin(18);
        let response = response.frame(frame).show(ctx, |ui| {
            ui.set_width(380.0);
            match dialog {
                Dialog::Folders => self.folder_manager(ui),
                Dialog::Options => self.options(ui),
                Dialog::Capture => self.capture_assistant(ui),
                _ => body(ui, &mut dialog, &self.graphics, self.redraws.as_ref().map(|(_, times)| times.as_slice())),
            }
        });
        // Un clic à côté ne doit pas faire perdre des pages numérisées.
        let leaving = response.should_close() && !matches!(dialog, Dialog::Capture);
        let outcome = if leaving { Outcome::Cancel } else { response.inner };
        match outcome {
            Outcome::Stay => self.dialog = Some(dialog),
            Outcome::Cancel => {}
            Outcome::Accept => self.accept(dialog),
        }
    }

    fn folder_manager(&mut self, ui: &mut egui::Ui) -> Outcome {
        ui.heading("Gestionnaire de dossiers");
        ui.label("Retirer un dossier de cette liste ne supprime rien du disque.");
        ui.add_space(6.0);
        let last = self.settings.roots.len().saturating_sub(1);
        let (mut up, mut remove) = (None, None);
        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            for (i, root) in self.settings.roots.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Retirer").clicked() {
                            remove = Some(i);
                        }
                        if ui.add_enabled(i < last, egui::Button::new(ph::CARET_DOWN)).on_hover_text("Vers le bas").clicked() {
                            up = Some(i + 1);
                        }
                        if ui.add_enabled(i > 0, egui::Button::new(ph::CARET_UP)).on_hover_text("Vers le haut").clicked() {
                            up = Some(i);
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let name = egui::Label::new(root.label()).truncate();
                            ui.add(name).on_hover_text(root.path.display().to_string());
                        });
                    });
                });
            }
        });
        if let Some(i) = up {
            self.settings.roots.swap(i - 1, i);
        }
        if let Some(i) = remove {
            self.remove_root(i);
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Ajouter un dossier…").clicked() {
                self.execute(ui.ctx(), Command::AddRoot);
            }
            if ui.button("Fermer").clicked() { Outcome::Cancel } else { Outcome::Stay }
        })
        .inner
    }

    fn options(&mut self, ui: &mut egui::Ui) -> Outcome {
        ui.heading("Options du bureau");
        ui.add_space(4.0);
        ui.label("Taille des boutons et des textes");
        ui.horizontal(|ui| {
            for scale in SCALES {
                let chosen = (self.settings.interface_scale - scale).abs() < 0.01;
                if ui.selectable_label(chosen, format!("{:.0} %", scale * 100.0)).clicked() {
                    self.set_scale(scale);
                }
            }
        });
        ui.add_space(6.0);
        ui.label("Couleurs");
        ui.horizontal(|ui| {
            for (theme, name) in [
                (ThemeChoice::System, "Comme Windows"),
                (ThemeChoice::Light, "Clair"),
                (ThemeChoice::Dark, "Sombre"),
            ] {
                if ui.selectable_label(self.settings.theme == theme, name).clicked() {
                    self.settings.theme = theme;
                    self.apply_theme(&self.ctx);
                }
            }
        });
        ui.add_space(6.0);
        ui.label("Taille des vignettes");
        ui.spacing_mut().slider_width = 260.0;
        ui.add(egui::Slider::new(&mut self.settings.thumb_size, 90.0..=320.0).show_value(false));
        ui.add_space(6.0);
        ui.checkbox(&mut self.settings.scan_assistant, "Après une numérisation, demander un nom et d'autres pages");
        ui.add_space(6.0);
        if ui.button("Fermer").clicked() { Outcome::Cancel } else { Outcome::Stay }
    }

    fn accept(&mut self, dialog: Dialog) {
        match dialog {
            Dialog::NewFolder { parent, name } => self.create_folder(parent, name),
            Dialog::Rename { path, name } => self.rename(path, name),
            Dialog::Properties { path, info: Some(info) } => self.set_properties(path, info),
            Dialog::AnnotationText { target, text } => self.add_text_annotation(target, text),
            Dialog::PageNumber { number } => {
                if let (Some(viewer), Ok(number)) = (&mut self.viewer, number.trim().parse::<usize>()) {
                    viewer.go_to_page(number.saturating_sub(1));
                }
            }
            Dialog::Properties { .. } | Dialog::About | Dialog::Folders | Dialog::Options | Dialog::Capture => {}
        }
    }
}

fn body(ui: &mut egui::Ui, dialog: &mut Dialog, graphics: &str, redraws: Option<&[f64]>) -> Outcome {
    match dialog {
        Dialog::NewFolder { name, .. } => one_line(ui, "Nouveau dossier", "Nom du dossier", name, "Créer"),
        Dialog::Rename { name, .. } => one_line(ui, "Renommer", "Nouveau nom", name, "Renommer"),
        Dialog::Properties { info, .. } => {
            ui.heading("Propriétés");
            let Some(info) = info else {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Lecture du document");
                });
                return if ui.button("Fermer").clicked() { Outcome::Cancel } else { Outcome::Stay };
            };
            egui::Grid::new("proprietes").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                for (label, value) in [
                    ("Titre", &mut info.title),
                    ("Auteur", &mut info.author),
                    ("Sujet", &mut info.subject),
                    ("Mots-clés", &mut info.keywords),
                ] {
                    let label = ui.label(label);
                    ui.add(egui::TextEdit::singleline(value).desired_width(280.0)).labelled_by(label.id);
                    ui.end_row();
                }
            });
            buttons(ui, "Enregistrer", true)
        }
        Dialog::AnnotationText { target, text } => {
            ui.heading(match target {
                TextTarget::Note { .. } => "Note",
                TextTarget::Box { .. } => "Texte",
            });
            let edit = ui.add(egui::TextEdit::multiline(text).desired_rows(4).desired_width(f32::INFINITY));
            if ui.memory(|m| m.focused().is_none()) {
                edit.request_focus();
            }
            buttons(ui, "Poser", !text.trim().is_empty())
        }
        Dialog::PageNumber { number } => one_line(ui, "Aller à la page", "Numéro de la page", number, "Afficher"),
        // Traités par `App`, qui agit tout de suite.
        Dialog::Folders | Dialog::Options | Dialog::Capture => Outcome::Cancel,
        Dialog::About => {
            ui.heading("Liasse");
            ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
            ui.label("Gestion de documents numérisés, pour Windows.");
            ui.label(
                RichText::new(
                    "Projet indépendant, sans lien avec Tungsten Automation ni PaperPort. \
                     Rendu des PDF : PDFium (BSD, Apache 2.0). Icônes : Phosphor (MIT).",
                )
                .color(theme::palette(ui.ctx()).muted),
            );
            ui.add_space(6.0);
            ui.label(format!("Affichage : {graphics}"));
            ui.label(match redraws {
                Some(times) if times.len() >= REDRAWS => {
                    let average = times.iter().sum::<f64>() / times.len() as f64;
                    format!("Fenêtre entière redessinée en {average:.1} ms").replace('.', ",")
                }
                _ => {
                    ui.ctx().request_repaint();
                    "Mesure de la fluidité…".into()
                }
            });
            if ui.button("Fermer").clicked() { Outcome::Cancel } else { Outcome::Stay }
        }
    }
}

fn one_line(ui: &mut egui::Ui, title: &str, label: &str, value: &mut String, action: &str) -> Outcome {
    ui.heading(title);
    let label = ui.label(label);
    let edit = ui.add(egui::TextEdit::singleline(value).desired_width(f32::INFINITY)).labelled_by(label.id);
    if ui.memory(|m| m.focused().is_none()) && !edit.lost_focus() {
        edit.request_focus();
    }
    let ready = !value.trim().is_empty();
    if edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && ready {
        return Outcome::Accept;
    }
    buttons(ui, action, ready)
}

fn buttons(ui: &mut egui::Ui, action: &str, ready: bool) -> Outcome {
    ui.add_space(4.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if ui.add_enabled(ready, egui::Button::new(action)).clicked() {
            Outcome::Accept
        } else if ui.button("Annuler").clicked() {
            Outcome::Cancel
        } else {
            Outcome::Stay
        }
    })
    .inner
}
