//! Fenêtres de saisie.

use std::path::PathBuf;
use std::sync::OnceLock;

use egui::{Id, Key, Modal, RichText, TextureHandle};
use egui_phosphor::regular as ph;
use image::RgbImage;
use liasse_core::annot::{Annotation, Edit, Shape};
use liasse_core::compose::{A4, Corner, Numbering};
use liasse_core::export::{Export, Format, Ink};
use liasse_core::engine::Twins;
use liasse_core::library;
use liasse_core::naming::Day;
use liasse_core::pages::Info;
use liasse_core::protect::Protection;
use liasse_core::retouch::{self, Adjust, Op};

use crate::app::{App, SCALES, text_style};
use crate::command::Command;
use crate::settings::{Profile, ThemeChoice};
use crate::reminders::date_fields;
use crate::send::Recipient;
use crate::theme;
use crate::viewer::Zoom;

/// Langues que Windows sait lire, demandées une seule fois.
static LANGUAGES: OnceLock<Vec<(String, String)>> = OnceLock::new();

pub enum Dialog {
    NewFolder { parent: PathBuf, name: String },
    Rename { path: PathBuf, name: String },
    Properties { path: PathBuf, info: Option<Info>, custom: Option<Vec<(String, String)>> },
    /// Nom affiché d'un dossier principal. Le dossier du disque garde le sien.
    RenameRoot { path: PathBuf, name: String },
    FolderNotes { folder: PathBuf, info: Info },
    DeleteFolder { path: PathBuf },
    /// Réglages de numérisation à garder.
    SaveProfile { name: String },
    SaveAs { paths: Vec<PathBuf>, export: Export },
    /// Personnes à qui écrire en un clic, et celle en cours d'ajout.
    Recipients { paths: Vec<PathBuf>, new: Recipient },
    /// Texte d'une note ou d'un cadre, avant de le poser.
    AnnotationText { target: TextTarget, text: String },
    EditAnnotation { page: usize, index: usize, annotation: Annotation },
    About,
    Dues,
    Remind { path: PathBuf, day: Day },
    /// Absents le temps de comparer.
    Duplicates { found: Option<Vec<Twins>> },
    Help { ask: String },
    /// Gestionnaire de dossiers.
    Folders,
    PageNumber { number: String },
    Options,
    /// Assistant de capture.
    Capture,
    Resize { paths: Vec<PathBuf>, percent: f32 },
    Adjust(Box<Adjusting>),
    Number { path: PathBuf, pages: Vec<usize>, numbering: Numbering },
    /// `locked` est inconnu le temps de lire le fichier.
    Password { path: PathBuf, locked: Option<bool>, new: Protection, again: String, current: String, limits: bool },
    BlankPdf { folder: PathBuf, name: String, size: usize, turned: bool, count: usize },
}

const SIZES: [(&str, [f32; 2]); 4] =
    [("A4", A4), ("A5", [420.0, 595.0]), ("A3", [842.0, 1191.0]), ("Lettre", [612.0, 792.0])];

/// Réglages d'une page, avec leur aperçu.
pub struct Adjusting {
    path: PathBuf,
    pages: Vec<usize>,
    /// Toutes les pages, et pas seulement celles choisies.
    all: bool,
    values: Adjust,
    angle: f32,
    /// Page réduite. Absente le temps de la dessiner.
    pub sample: Option<RgbImage>,
    shown: Option<(Adjust, f32, TextureHandle)>,
}

impl Adjusting {
    pub fn new(path: PathBuf, pages: Vec<usize>) -> Self {
        Self { path, pages, all: false, values: Adjust::default(), angle: 0.0, sample: None, shown: None }
    }

    fn ops(&self) -> Vec<Op> {
        let mut ops = Vec::new();
        if self.angle != 0.0 {
            ops.push(Op::Turn(self.angle));
        }
        if self.values != Adjust::default() {
            ops.push(Op::Adjust(self.values));
        }
        ops
    }

    fn show(&mut self, ui: &mut egui::Ui) -> Outcome {
        ui.heading("Réglages");
        let side = egui::vec2(300.0, 400.0);
        ui.horizontal_top(|ui| {
            let (frame, _) = ui.allocate_exact_size(side, egui::Sense::hover());
            if let Some(sample) = &self.sample {
                if self.shown.as_ref().is_none_or(|(v, a, _)| (*v, *a) != (self.values, self.angle)) {
                    let image = self.ops().into_iter().fold(sample.clone(), retouch::apply);
                    let size = [image.width() as usize, image.height() as usize];
                    let image = egui::ColorImage::from_rgb(size, &image);
                    let texture = ui.ctx().load_texture("réglages", image, egui::TextureOptions::LINEAR);
                    self.shown = Some((self.values, self.angle, texture));
                }
                if let Some((.., texture)) = &self.shown {
                    let size = texture.resolution_vec2();
                    let area = egui::Rect::from_center_size(frame.center(), size * (side / size).min_elem());
                    egui::Image::new(texture).paint_at(ui, area);
                }
            } else {
                ui.painter().text(frame.center(), egui::Align2::CENTER_CENTER, "Aperçu…", egui::FontId::proportional(15.0), ui.visuals().text_color());
            }
            ui.add_space(10.0);
            ui.vertical(|ui| {
                ui.spacing_mut().slider_width = 210.0;
                let v = &mut self.values;
                for (label, value) in [
                    ("Luminosité", &mut v.brightness),
                    ("Contraste", &mut v.contrast),
                    ("Tons moyens", &mut v.gamma),
                    ("Couleur", &mut v.saturation),
                ] {
                    slider(ui, label, egui::Slider::new(value, -100.0..=100.0).fixed_decimals(0));
                }
                slider(ui, "Plus de noir", egui::Slider::new(&mut v.black, 0..=150));
                slider(ui, "Plus de blanc", egui::Slider::new(&mut v.white, 0..=150));
                slider(ui, "Inclinaison (degrés)", egui::Slider::new(&mut self.angle, -10.0..=10.0).fixed_decimals(1));
                ui.checkbox(&mut self.all, "Toutes les pages");
                if ui.button("Remettre à zéro").clicked() {
                    (self.values, self.angle) = (Adjust::default(), 0.0);
                }
            });
        });
        buttons(ui, "Appliquer", !self.ops().is_empty())
    }
}

fn slider(ui: &mut egui::Ui, label: &str, slider: egui::Slider) {
    ui.label(label);
    let slider = ui.add(slider);
    slider.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, label));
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
            let width = match dialog {
                Dialog::Adjust(_) => 610.0,
                Dialog::Help { .. } | Dialog::Dues | Dialog::Duplicates { .. } => 560.0,
                _ => 380.0,
            };
            // En grand, l'interface laisse moins de place dans la même fenêtre.
            ui.set_width(f32::min(width, ctx.content_rect().width() - 60.0));
            match dialog {
                Dialog::Folders => self.folder_manager(ui),
                Dialog::Options => self.options(ui),
                Dialog::Dues => self.dues(ui),
                Dialog::Duplicates { ref mut found } => self.duplicates(ui, found),
                Dialog::Help { ref mut ask } => self.help(ui, ask),
                Dialog::Capture => self.capture_assistant(ui),
                Dialog::Recipients { ref paths, ref mut new } => self.recipients(ui, paths, new),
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
        let (mut up, mut remove, mut rename) = (None, None, None);
        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            for (i, root) in self.settings.roots.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Retirer").clicked() {
                            remove = Some(i);
                        }
                        if ui.button("Renommer").clicked() {
                            rename = Some(Dialog::RenameRoot { path: root.path.clone(), name: root.label() });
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
        if rename.is_some() {
            self.dialog = rename;
            return Outcome::Cancel;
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

    fn recipients(&mut self, ui: &mut egui::Ui, paths: &[PathBuf], new: &mut Recipient) -> Outcome {
        ui.heading("Destinataires");
        ui.label(if paths.is_empty() { "Choisissez un document, puis revenez ici pour l'envoyer en un clic." } else { "À qui envoyer ?" });
        ui.add_space(4.0);
        let (mut to, mut remove) = (None, None);
        egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
            for (i, person) in self.settings.recipients.iter().enumerate() {
                ui.horizontal(|ui| {
                    let text = egui::RichText::new(format!("{}  {}", ph::ENVELOPE_SIMPLE, person.label())).size(18.0);
                    let button = egui::Button::new(text).min_size(egui::vec2(300.0, 40.0)).truncate();
                    if ui.add_enabled(!paths.is_empty(), button).on_hover_text(&person.address).clicked() {
                        to = Some(person.address.clone());
                    }
                    if ui.button(ph::X).on_hover_text("Retirer de cette liste").clicked() {
                        remove = Some(i);
                    }
                });
            }
        });
        if let Some(i) = remove {
            self.settings.recipients.remove(i);
        }
        ui.add_space(6.0);
        ui.label("Ajouter une personne");
        ui.horizontal(|ui| {
            let name = ui.add(egui::TextEdit::singleline(&mut new.name).hint_text("Nom").desired_width(110.0));
            name.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Nom de la personne"));
            let address = ui.add(egui::TextEdit::singleline(&mut new.address).hint_text("adresse@exemple.fr").desired_width(180.0));
            address.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Adresse de courriel"));
            if ui.add_enabled(new.valid(), egui::Button::new("Ajouter")).clicked() {
                let mut added = std::mem::take(new);
                added.address = added.address.trim().to_owned();
                self.settings.recipients.push(added);
            }
        });
        if let Some(to) = to {
            self.email(paths.to_vec(), to);
            return Outcome::Cancel;
        }
        ui.add_space(6.0);
        if ui.button("Fermer").clicked() { Outcome::Cancel } else { Outcome::Stay }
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
        ui.label("Taille des pages à l'ouverture d'un document");
        ui.horizontal(|ui| {
            for (zoom, name) in [
                (Zoom::Width, "Largeur"),
                (Zoom::Page, "Page entière"),
                (Zoom::Factor(1.0), "100 %"),
                (Zoom::Factor(1.5), "150 %"),
                (Zoom::Factor(2.0), "200 %"),
            ] {
                ui.selectable_value(&mut self.settings.first_zoom, zoom, name);
            }
        });
        ui.add_space(6.0);
        ui.checkbox(&mut self.settings.scan_assistant, "Après une numérisation, demander un nom et d'autres pages");
        ui.checkbox(&mut self.settings.keep_originals, "Garder les originaux après avoir combiné ou séparé des documents");
        ui.checkbox(&mut self.settings.date_imports, "Ajouter la date du jour au nom des documents importés");
        let languages = LANGUAGES.get_or_init(liasse_devices::ocr::languages);
        if languages.len() > 1 {
            let chosen = languages.iter().find(|(tag, _)| *tag == self.settings.ocr_language);
            ui.horizontal(|ui| {
                let label = ui.label("Langue des scans");
                let list = egui::ComboBox::from_id_salt("langue").selected_text(chosen.map_or("Celle de Windows", |(_, name)| name));
                list.show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.settings.ocr_language, String::new(), "Celle de Windows");
                    for (tag, name) in languages {
                        ui.selectable_value(&mut self.settings.ocr_language, tag.clone(), name);
                    }
                })
                .response
                .labelled_by(label.id)
                .on_hover_text("Pour la recherche, au prochain lancement de Liasse.");
            });
            liasse_devices::set_ocr_language(&self.settings.ocr_language);
        }
        ui.checkbox(&mut self.settings.look_for_updates, "À chaque lancement, chercher une nouvelle version sur GitHub");
        ui.add_space(6.0);
        if ui.button("Fermer").clicked() { Outcome::Cancel } else { Outcome::Stay }
    }

    fn accept(&mut self, dialog: Dialog) {
        match dialog {
            Dialog::NewFolder { parent, name } => self.create_folder(parent, name),
            Dialog::Rename { path, name } => self.rename(path, name),
            Dialog::Properties { path, info: Some(info), custom } => self.set_properties(path, Info { custom, ..info }),
            Dialog::RenameRoot { path, name } => {
                if let Some(root) = self.settings.roots.iter_mut().find(|r| r.path == path) {
                    root.name = name.trim().to_owned();
                }
            }
            Dialog::FolderNotes { folder, info } => self.settings.set_notes(folder, info),
            Dialog::DeleteFolder { path } => self.delete_folder(path),
            Dialog::SaveProfile { name } => {
                let settings = &mut self.settings;
                let profile = Profile { name: name.trim().to_owned(), scan: settings.scan, finish: settings.finish };
                settings.profiles.retain(|p| p.name != profile.name);
                settings.profiles.push(profile);
            }
            Dialog::SaveAs { paths, export } => self.choose_place(paths, export),
            Dialog::EditAnnotation { page, index, annotation } => {
                if let Some(viewer) = &mut self.viewer {
                    viewer.edits.push((page, Edit::Change { index, annotation }));
                }
            }
            Dialog::AnnotationText { target, text } => self.add_text_annotation(target, text),
            Dialog::Resize { paths, percent } => {
                let pages = self.viewer.as_ref().map(|v| v.chosen_pages());
                self.retouch(paths, pages, "Redimensionner", vec![Op::Resize(percent / 100.0)]);
            }
            Dialog::Adjust(adjusting) => {
                let ops = adjusting.ops();
                let pages = (!adjusting.all).then_some(adjusting.pages);
                self.retouch(vec![adjusting.path], pages, "Régler", ops);
            }
            Dialog::Number { path, pages, numbering } => self.number_pages(path, pages, numbering),
            Dialog::BlankPdf { folder, name, size, turned, count } => {
                let [w, h] = SIZES[size].1;
                self.blank_pdf(folder, name, if turned { [h, w] } else { [w, h] }, count);
            }
            Dialog::Password { path, locked: Some(true), current, .. } => self.unprotect(path, current),
            Dialog::Password { path, new, limits, .. } => self.protect(path, if limits { new } else { Protection { open: new.open, ..Default::default() } }),
            Dialog::PageNumber { number } => {
                if let (Some(viewer), Ok(number)) = (&mut self.viewer, number.trim().parse::<usize>()) {
                    viewer.go_to_page(number.saturating_sub(1));
                }
            }
            Dialog::Remind { path, day } => {
                self.decide(path, day, false);
                self.toast("Rappel posé. Il est dans l'onglet Outils, « Échéances ».", false);
            }
            Dialog::Properties { .. } | Dialog::About | Dialog::Dues | Dialog::Duplicates { .. } | Dialog::Help { .. } | Dialog::Folders | Dialog::Options | Dialog::Capture | Dialog::Recipients { .. } => {}
        }
    }
}

fn body(ui: &mut egui::Ui, dialog: &mut Dialog, graphics: &str, redraws: Option<&[f64]>) -> Outcome {
    match dialog {
        Dialog::NewFolder { name, .. } => one_line(ui, "Nouveau dossier", "Nom du dossier", name, "Créer"),
        Dialog::Rename { name, .. } => one_line(ui, "Renommer", "Nouveau nom", name, "Renommer"),
        Dialog::Properties { info, custom, .. } => {
            ui.heading("Propriétés");
            let Some(info) = info else {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Lecture du document");
                });
                return if ui.button("Fermer").clicked() { Outcome::Cancel } else { Outcome::Stay };
            };
            info_fields(ui, info);
            if let Some(custom) = custom {
                let mut removed = None;
                for (i, (name, value)) in custom.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        let edit = ui.add(egui::TextEdit::singleline(name).hint_text("Nom").desired_width(100.0));
                        edit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Nom de la propriété"));
                        let edit = ui.add(egui::TextEdit::singleline(value).hint_text("Valeur").desired_width(200.0));
                        edit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Valeur de la propriété"));
                        if ui.button(ph::X).on_hover_text("Retirer cette propriété").clicked() {
                            removed = Some(i);
                        }
                    });
                }
                if let Some(i) = removed {
                    custom.remove(i);
                }
                if ui.button("Ajouter une propriété").clicked() {
                    custom.push(Default::default());
                }
            }
            buttons(ui, "Enregistrer", true)
        }
        Dialog::RenameRoot { name, .. } => one_line(ui, "Renommer le dossier affiché", "Nom affiché ici. Le dossier du disque garde le sien.", name, "Renommer"),
        Dialog::SaveProfile { name } => one_line(ui, "Garder ce profil", "Nom du profil", name, "Garder"),
        Dialog::FolderNotes { folder, info } => {
            ui.heading(format!("Notes de « {} »", library::name_of(folder)));
            ui.label("Données à chaque PDF importé ou numérisé dans ce dossier, sauf s'il a déjà les siennes.");
            info_fields(ui, info);
            buttons(ui, "Enregistrer", true)
        }
        Dialog::DeleteFolder { path } => {
            ui.heading("Supprimer le dossier");
            ui.label(format!("« {} » et tout ce qu'il contient iront à la corbeille de Windows.", library::name_of(path)));
            buttons(ui, "Supprimer", true)
        }
        Dialog::SaveAs { paths, export } => {
            ui.heading(if paths.len() > 1 { format!("Enregistrer {} documents sous", paths.len()) } else { "Enregistrer sous".into() });
            ui.label("Format");
            ui.horizontal(|ui| {
                for (format, name) in [(Format::Pdf, "PDF"), (Format::Jpeg, "JPEG"), (Format::Png, "PNG"), (Format::Tiff, "TIFF"), (Format::Bmp, "BMP")] {
                    ui.selectable_value(&mut export.format, format, name);
                }
            });
            ui.horizontal(|ui| {
                for (format, name) in [(Format::Word, "Word"), (Format::Excel, "Excel"), (Format::Text, "Texte"), (Format::Csv, "CSV")] {
                    ui.selectable_value(&mut export.format, format, name);
                }
            });
            if export.format.is_text() {
                ui.label("Le texte et les tableaux sont repris, pas la mise en page exacte. Un scan est d'abord lu.");
                return buttons(ui, "Choisir l'emplacement…", true);
            }
            ui.label("Couleurs");
            ui.horizontal(|ui| {
                for (ink, name) in [(Ink::Same, "Sans changement"), (Ink::Gray, "Niveaux de gris"), (Ink::BlackAndWhite, "Noir et blanc")] {
                    ui.selectable_value(&mut export.ink, ink, name);
                }
            });
            if export.format != Format::Pdf || export.ink != Ink::Same {
                ui.label("Points par pouce, pour les PDF");
                ui.horizontal(|ui| {
                    for resolution in [100, 150, 200, 300, 600] {
                        ui.selectable_value(&mut export.resolution, resolution, resolution.to_string());
                    }
                });
            }
            if export.format == Format::Jpeg {
                slider(ui, "Qualité", egui::Slider::new(&mut export.quality, 30..=100));
            }
            if !export.format.holds_pages() {
                ui.label("Un document de plusieurs pages donne un fichier par page.");
            } else if export.format == Format::Pdf && export.ink != Ink::Same {
                ui.label("Chaque page deviendra une image : son texte ne pourra plus être copié.");
            }
            buttons(ui, "Choisir l'emplacement…", true)
        }
        Dialog::EditAnnotation { annotation, .. } => {
            ui.heading("Modifier l'annotation");
            if let Some(text) = annotation.text_mut() {
                let edit = ui.add(egui::TextEdit::multiline(text).desired_rows(3).desired_width(f32::INFINITY));
                edit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Texte de l'annotation"));
            }
            let Annotation { shape, color, style } = annotation;
            let picture = matches!(shape, Shape::Picture { .. });
            ui.horizontal(|ui| {
                if !picture {
                    let mut shown = color.map(|c| (c * 255.0).round() as u8);
                    ui.label("Couleur");
                    if ui.color_edit_button_srgb(&mut shown).changed() {
                        *color = shown.map(|c| c as f32 / 255.0);
                    }
                }
                match shape {
                    Shape::Rectangle { width, .. } | Shape::Ink { width, .. } | Shape::Line { width, .. } => {
                        ui.label("Épaisseur");
                        ui.add(egui::DragValue::new(width).range(0.5..=20.0).speed(0.1).suffix(" pt"));
                        ui.checkbox(&mut style.dashed, "Pointillés");
                    }
                    Shape::TextBox { size, .. } => {
                        ui.label("Taille");
                        ui.add(egui::DragValue::new(size).range(5.0..=72.0).speed(0.25).suffix(" pt"));
                    }
                    _ => {}
                }
            });
            match shape {
                Shape::TextBox { .. } => drop(ui.horizontal_wrapped(|ui| text_style(ui, style))),
                Shape::Line { arrow, .. } => {
                    ui.checkbox(arrow, "Pointe de flèche");
                    ui.add_enabled(*arrow, egui::Checkbox::new(&mut style.double, "Deux pointes"));
                }
                _ => {}
            }
            let mut opacity = style.opacity * 100.0;
            slider(ui, "Opacité", egui::Slider::new(&mut opacity, 10.0..=100.0).suffix(" %").fixed_decimals(0));
            style.opacity = opacity / 100.0;
            let empty = annotation.text_mut().is_some_and(|t| t.trim().is_empty());
            buttons(ui, "Enregistrer", !empty)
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
        Dialog::Resize { percent, .. } => {
            ui.heading("Redimensionner");
            ui.label("Une image plus petite prend moins de place. À 50 %, le fichier est environ quatre fois plus léger, mais le texte est moins net.");
            slider(ui, "Taille", egui::Slider::new(percent, 10.0..=200.0).suffix(" %").fixed_decimals(0));
            buttons(ui, "Appliquer", (*percent - 100.0).abs() > 0.5)
        }
        Dialog::Adjust(adjusting) => adjusting.show(ui),
        Dialog::Number { pages, numbering, .. } => {
            ui.heading(if pages.len() > 1 { format!("Numéroter {} pages", pages.len()) } else { "Numéroter la page".into() });
            ui.label("Place du numéro");
            for row in [
                [(Corner::TopLeft, "En haut à gauche"), (Corner::TopCenter, "En haut"), (Corner::TopRight, "En haut à droite")],
                [(Corner::BottomLeft, "En bas à gauche"), (Corner::BottomCenter, "En bas"), (Corner::BottomRight, "En bas à droite")],
            ] {
                ui.horizontal(|ui| {
                    for (corner, name) in row {
                        ui.selectable_value(&mut numbering.corner, corner, name);
                    }
                });
            }
            ui.horizontal(|ui| {
                let label = ui.label("Premier numéro");
                ui.add(egui::DragValue::new(&mut numbering.first).range(0..=99_999)).labelled_by(label.id);
            });
            ui.horizontal(|ui| {
                let label = ui.label("Texte avant le numéro");
                ui.add(egui::TextEdit::singleline(&mut numbering.before).hint_text("ex. : Page ").desired_width(140.0)).labelled_by(label.id);
            });
            slider(ui, "Taille", egui::Slider::new(&mut numbering.size, 7.0..=30.0).fixed_decimals(0));
            ui.checkbox(&mut numbering.total, "Ajouter le nombre de pages (3 / 12)");
            buttons(ui, "Numéroter", true)
        }
        Dialog::Password { locked: None, .. } => {
            ui.heading("Mot de passe");
            ui.spinner();
            if ui.button("Annuler").clicked() { Outcome::Cancel } else { Outcome::Stay }
        }
        Dialog::Password { locked: Some(true), current, .. } => {
            ui.heading("Retirer le mot de passe");
            ui.label("Ce document est protégé. Donnez son mot de passe : il s'ouvrira ensuite librement, et pourra être modifié.");
            let enter = secret(ui, "Mot de passe actuel", current);
            if enter && !current.is_empty() { Outcome::Accept } else { buttons(ui, "Retirer", !current.is_empty()) }
        }
        Dialog::Password { new, again, limits, .. } => {
            ui.heading("Protéger par un mot de passe");
            secret(ui, "Mot de passe pour ouvrir le document", &mut new.open);
            secret(ui, "Le même, encore une fois", again);
            ui.label("Notez-le bien : sans lui, plus personne ne pourra ouvrir ce document, pas même Liasse.");
            ui.add_space(4.0);
            ui.checkbox(limits, "Limiter aussi ce qui est permis");
            if *limits {
                ui.checkbox(&mut new.print, "Imprimer");
                ui.checkbox(&mut new.copy, "Copier le texte et les images");
                ui.checkbox(&mut new.change, "Modifier, annoter et remplir");
                secret(ui, "Second mot de passe, pour lever ces limites", &mut new.master);
                ui.label("Avec des limites seules, laissez vide le mot de passe d'ouverture.");
            }
            let wanted = if *limits { new.clone() } else { Protection { open: new.open.clone(), ..Default::default() } };
            let problem = if new.open != *again { Some("Les deux mots de passe ne sont pas les mêmes.") } else { wanted.problem() };
            if let Some(problem) = problem.filter(|_| !(new.open.is_empty() && again.is_empty() && !*limits)) {
                ui.colored_label(theme::palette(ui.ctx()).error, problem);
            }
            buttons(ui, "Protéger", problem.is_none())
        }
        Dialog::BlankPdf { name, size, turned, count, .. } => {
            ui.heading("PDF vide");
            let label = ui.label("Nom du document");
            ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY)).labelled_by(label.id);
            ui.label("Format");
            ui.horizontal(|ui| {
                for (i, (label, _)) in SIZES.iter().enumerate() {
                    ui.selectable_value(size, i, *label);
                }
            });
            ui.checkbox(turned, "En largeur");
            ui.horizontal(|ui| {
                let label = ui.label("Nombre de pages");
                ui.add(egui::DragValue::new(count).range(1..=500)).labelled_by(label.id);
            });
            buttons(ui, "Créer", !name.trim().is_empty())
        }
        // Traités par `App`, qui agit tout de suite.
        Dialog::Dues | Dialog::Duplicates { .. } | Dialog::Help { .. } | Dialog::Folders | Dialog::Options | Dialog::Capture | Dialog::Recipients { .. } => Outcome::Cancel,
        Dialog::Remind { path, day } => {
            ui.heading("Rappel");
            ui.label(format!("À ne pas oublier : {}", library::name_of(path)));
            let real = date_fields(ui, day);
            buttons(ui, "Garder", real)
        }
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

/// Champ dont le texte reste caché. Rend vrai quand Entrée le termine.
fn secret(ui: &mut egui::Ui, label: &str, value: &mut String) -> bool {
    let label = ui.label(label);
    let edit = ui.add(egui::TextEdit::singleline(value).password(true).desired_width(f32::INFINITY)).labelled_by(label.id);
    edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
}

fn info_fields(ui: &mut egui::Ui, info: &mut Info) {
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
