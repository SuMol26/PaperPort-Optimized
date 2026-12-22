//! Doublons : le même document à plusieurs endroits.

use std::path::PathBuf;

use egui::{Align, Layout, RichText, Ui};
use liasse_core::engine::Twins;
use liasse_core::library::name_of;

use crate::app::{App, Picked};
use crate::dialog::{Dialog, Outcome};
use crate::theme;

impl App {
    pub fn look_for_twins(&mut self) {
        self.dialog = Some(Dialog::Duplicates { found: None });
        let (engine, roots) = (self.engine.clone(), self.settings.root_paths());
        self.pick(move || Some(Picked::Twins(engine.twins(&roots).map_err(|e| format!("{e:#}")))));
    }

    pub fn duplicates(&mut self, ui: &mut Ui, found: &mut Option<Vec<Twins>>) -> Outcome {
        ui.heading("Doublons");
        let Some(found) = found else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Comparaison des documents");
            });
            return if ui.button("Fermer").clicked() { Outcome::Cancel } else { Outcome::Stay };
        };
        if self.busy.is_none() {
            // Ce qui vient de partir à la corbeille.
            for group in found.iter_mut() {
                group.paths.retain(|p| p.exists());
            }
            found.retain(|g| g.paths.len() > 1);
        }
        ui.label(match found.len() {
            0 => "Aucun document en double dans vos dossiers.".into(),
            1 => "1 document est présent plusieurs fois.".into(),
            n => format!("{n} documents sont présents plusieurs fois."),
        });
        if self.indexing > 0 {
            ui.label("Tous vos documents ne sont pas encore lus : revenez plus tard pour une liste complète.");
        }
        let muted = theme::palette(ui.ctx()).muted;
        let (mut open, mut delete): (Option<PathBuf>, Option<PathBuf>) = (None, None);
        egui::ScrollArea::vertical().max_height(400.0).show(ui, |ui| {
            for group in found.iter() {
                ui.separator();
                ui.label(RichText::new(if group.exact { "Copies exactes" } else { "Même texte, fichiers différents" }).strong());
                for path in &group.paths {
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add_enabled(self.busy.is_none(), egui::Button::new("Supprimer")).on_hover_text("Mettre à la corbeille").clicked() {
                                delete = Some(path.clone());
                            }
                            if ui.button("Ouvrir").clicked() {
                                open = Some(path.clone());
                            }
                            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                ui.add(egui::Label::new(name_of(path)).truncate());
                                let folder = path.parent().map(|f| f.display().to_string()).unwrap_or_default();
                                ui.add(egui::Label::new(RichText::new(folder).size(13.0).color(muted)).truncate());
                            });
                        });
                    });
                }
            }
        });
        if let Some(path) = delete {
            self.delete(vec![path]);
        }
        if let Some(path) = open {
            self.show_file(&path);
            return Outcome::Cancel;
        }
        ui.add_space(4.0);
        if ui.button("Fermer").clicked() { Outcome::Cancel } else { Outcome::Stay }
    }
}
