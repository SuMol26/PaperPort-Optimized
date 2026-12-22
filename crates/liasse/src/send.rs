//! « Envoyer vers » : courriel, Word, Excel, Paint et les programmes ajoutés par la personne.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use egui::{ColorImage, FontId, Sense, TextureHandle, TextureOptions, Ui, pos2, vec2};
use egui_phosphor::regular as ph;
use liasse_core::export::{self, Export, Format};
use liasse_core::library::{self, Kind, Stamp};
use liasse_devices::{Mail, mail, preview, shell};
use serde::{Deserialize, Serialize};

use crate::command::Command;
use crate::app::{App, Done, Post};
use crate::desktop::Dragged;
use crate::dialog::Dialog;
use crate::theme;
use crate::widgets::paint_icon;

/// Personne à qui la personne écrit souvent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Recipient {
    pub name: String,
    pub address: String,
}

impl Recipient {
    pub fn label(&self) -> &str {
        if self.name.trim().is_empty() { &self.address } else { &self.name }
    }

    pub fn valid(&self) -> bool {
        let address = self.address.trim();
        address.split_once('@').is_some_and(|(user, host)| !user.is_empty() && host.contains('.'))
            && !address.contains(|c: char| c.is_whitespace() || c.is_control() || ",;<>".contains(c))
    }
}

/// Là où un document peut être envoyé.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    Mail,
    Word,
    Excel,
    Paint,
    Notepad,
    Program(PathBuf),
}

impl Target {
    /// Celles de départ, dans l'ordre de la barre.
    const USUAL: [Self; 5] = [Self::Mail, Self::Word, Self::Excel, Self::Paint, Self::Notepad];

    fn label(&self) -> String {
        match self {
            Self::Mail => "Courriel".into(),
            Self::Word => "Word".into(),
            Self::Excel => "Excel".into(),
            Self::Paint => "Paint".into(),
            Self::Notepad => "Bloc-notes".into(),
            Self::Program(path) => path.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
        }
    }

    fn hint(&self) -> String {
        match self {
            Self::Mail => "Préparer un courriel avec ces documents en pièces jointes".into(),
            Self::Word => "En faire un document Word, posé à côté de l'original, et l'ouvrir".into(),
            Self::Excel => "En faire un tableau Excel, posé à côté de l'original, et l'ouvrir".into(),
            Self::Paint => "Ouvrir l'image dans Paint. La page d'un PDF devient d'abord une image".into(),
            Self::Notepad => "Ouvrir le texte du document dans le Bloc-notes".into(),
            Self::Program(path) => format!("Ouvrir avec {}", path.display()),
        }
    }

    /// Commande dont l'icône sert tant que celle du programme n'est pas là.
    fn icon(&self) -> Command {
        match self {
            Self::Mail => Command::Email,
            Self::Word => Command::ToWord,
            Self::Excel => Command::ToExcel,
            Self::Paint => Command::Colors,
            Self::Notepad => Command::FolderNotes,
            Self::Program(_) => Command::OpenWith,
        }
    }

    fn program(&self) -> Option<PathBuf> {
        match self {
            Self::Mail => None,
            Self::Word => mail::program("winword.exe"),
            Self::Excel => mail::program("excel.exe"),
            Self::Paint => mail::program("mspaint.exe"),
            Self::Notepad => mail::program("notepad.exe"),
            Self::Program(path) => Some(path.clone()),
        }
    }
}

/// Icônes des programmes, demandées à Windows une seule fois.
#[derive(Default)]
pub struct Icons {
    asked: bool,
    shown: HashMap<Target, TextureHandle>,
}

impl Icons {
    pub fn receive(&mut self, ctx: &egui::Context, found: Vec<(Target, ColorImage)>) {
        for (target, image) in found {
            self.shown.insert(target, ctx.load_texture("programme", image, TextureOptions::LINEAR));
        }
    }

    pub fn ask_again(&mut self) {
        self.asked = false;
    }
}

fn look_for_icons(targets: Vec<Target>, post: Post) {
    std::thread::spawn(move || {
        let found = targets
            .into_iter()
            .filter_map(|target| {
                let icon = preview::icon(&target.program()?, 48).ok()?.into_rgba8();
                let size = [icon.width() as usize, icon.height() as usize];
                Some((target, ColorImage::from_rgba_unmultiplied(size, &icon)))
            })
            .collect::<Vec<_>>();
        if !found.is_empty() {
            post.icons(found);
        }
    });
}

/// Adresse « mailto: » d'un message sans pièce jointe.
fn mailto(mail: &Mail) -> String {
    use std::fmt::Write;
    let encode = |text: &str| {
        let mut out = String::new();
        for byte in text.bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~@".contains(&byte) {
                out.push(byte as char);
            } else {
                let _ = write!(out, "%{byte:02X}");
            }
        }
        out
    };
    format!("mailto:{}?subject={}", encode(&mail.to), encode(&mail.subject))
}

/// Premier nom libre à côté du document.
fn beside(path: &Path, stem: &str, extension: &str) -> PathBuf {
    let folder = path.parent().unwrap_or(Path::new("."));
    let name = |n: usize| if n == 1 { format!("{stem}.{extension}") } else { format!("{stem} ({n}).{extension}") };
    (1..).map(|n| folder.join(name(n))).find(|p| !p.exists()).unwrap()
}

impl App {
    fn send_targets(&self) -> Vec<Target> {
        let own = self.settings.programs.iter().cloned().map(Target::Program);
        Target::USUAL.into_iter().chain(own).collect()
    }

    /// Barre du bas, comme celle de PaperPort : un clic, ou des documents déposés dessus.
    pub fn send_bar(&mut self, ui: &mut Ui) {
        let targets = self.send_targets();
        if !std::mem::replace(&mut self.icons.asked, true) {
            look_for_icons(targets.clone(), self.post.clone());
        }
        let p = theme::palette(ui.ctx());
        let paths = self.targets();
        let mut chosen = None;
        let mut remove = None;
        egui::ScrollArea::horizontal().id_salt("envoyer").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(egui::RichText::new("Envoyer\nvers").color(p.muted));
                for target in targets {
                    let label = target.label();
                    let enabled = self.busy.is_none() && !paths.is_empty();
                    let color = if enabled { p.text } else { p.muted };
                    let galley = ui.painter().layout_no_wrap(label.clone(), FontId::proportional(14.0), color);
                    let size = vec2((galley.size().x + 14.0).max(66.0), 50.0);
                    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                    let over = response.dnd_hover_payload::<Dragged>().is_some();
                    if over || (enabled && response.hovered()) {
                        ui.painter().rect_filled(rect, 6.0, p.accent_soft);
                    }
                    let middle = pos2(rect.center().x, rect.top() + 17.0);
                    match self.icons.shown.get(&target) {
                        Some(icon) => {
                            let place = egui::Rect::from_center_size(middle, vec2(28.0, 28.0));
                            let tint = if enabled || over { egui::Color32::WHITE } else { egui::Color32::from_white_alpha(90) };
                            let all = egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                            ui.painter().image(icon.id(), place, all, tint);
                        }
                        None => paint_icon(ui.painter(), middle, 28.0, target.icon(), enabled || over),
                    }
                    ui.painter().galley(pos2(rect.center().x - galley.size().x / 2.0, rect.bottom() - 17.0), galley, color);
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, enabled, format!("Envoyer vers {label}"))
                    });
                    if let Some(dragged) = response.dnd_release_payload::<Dragged>() {
                        chosen = Some((target.clone(), dragged.0.clone()));
                    } else if response.clicked() && enabled {
                        chosen = Some((target.clone(), paths.clone()));
                    }
                    if let Target::Program(path) = &target {
                        response.context_menu(|ui| {
                            if ui.button("Retirer de la barre").clicked() {
                                remove = Some(path.clone());
                                ui.close();
                            }
                        });
                    }
                    response.on_hover_text(if paths.is_empty() { format!("{}. Choisissez d'abord un document.", target.hint()) } else { target.hint() });
                }
                ui.separator();
                if ui.button(format!("{}  Destinataires", ph::ADDRESS_BOOK)).on_hover_text("Écrire en un clic aux personnes que vous choisissez").clicked() {
                    self.dialog = Some(Dialog::Recipients { paths: paths.clone(), new: Recipient::default() });
                }
                if ui.button(ph::PLUS).on_hover_text("Ajouter un programme à cette barre").clicked() {
                    self.add_program();
                }
            });
        });
        if let Some(path) = remove {
            self.settings.programs.retain(|p| *p != path);
        }
        if let Some((target, paths)) = chosen {
            self.send_to(target, paths);
        }
    }

    pub fn send_to(&mut self, target: Target, paths: Vec<PathBuf>) {
        match target {
            Target::Mail => self.email(paths, String::new()),
            Target::Word => self.convert(paths, Format::Word),
            Target::Excel => self.convert(paths, Format::Excel),
            Target::Notepad => self.convert(paths, Format::Text),
            Target::Paint => {
                let page = self.viewer.as_ref().map_or(0, |v| v.current);
                self.paint(paths, page);
            }
            Target::Program(program) => {
                if let Err(e) = std::process::Command::new(&program).args(&paths).spawn() {
                    self.toast(format!("Impossible d'ouvrir ce programme : {e}"), true);
                }
            }
        }
    }

    /// Message prêt à envoyer. Quand la messagerie ne prend pas de pièce jointe d'un autre
    /// programme, le document est copié : il reste à le coller.
    pub fn email(&mut self, paths: Vec<PathBuf>, to: String) {
        let subject = match paths.as_slice() {
            [only] => only.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
            _ => format!("{} documents", paths.len()),
        };
        let mail = Mail { to, subject, body: String::new() };
        if mail::ready() {
            let post = self.post.clone();
            std::thread::spawn(move || {
                if mail::compose(&mail, &paths).is_err() {
                    post.mail_failed(mail, paths);
                }
            });
        } else {
            self.email_by_hand(&mail, &paths);
        }
    }

    pub fn email_by_hand(&mut self, mail: &Mail, paths: &[PathBuf]) {
        if let Err(e) = shell::copy_files(paths, false, self.handle) {
            self.toast(format!("{e:#}"), true);
            return;
        }
        self.open_link(&mailto(mail));
        let what = if paths.len() > 1 { "Les documents sont copiés" } else { "Le document est copié" };
        self.toast(format!("{what} : dans le message, appuyez sur Ctrl+V pour le joindre."), false);
    }

    /// Un fichier Word, Excel ou texte à côté de chaque document, puis ouvert.
    pub fn convert(&mut self, paths: Vec<PathBuf>, format: Format) {
        // Ce qui n'est ni un PDF ni une image s'ouvre tel quel.
        let (pages, others): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| Kind::of(p).viewable());
        for path in others {
            self.open_external(&path);
        }
        if pages.is_empty() {
            return;
        }
        let engine = self.engine.clone();
        self.run("Conversion", vec![], move |history| {
            let mut files: Vec<(PathBuf, Vec<u8>)> = Vec::new();
            for path in &pages {
                let bytes = export::export_text(&engine.sheets(path, Stamp::of(path)?)?, format)?;
                let to = beside(path, &path.file_stem().unwrap_or_default().to_string_lossy(), format.extension());
                // Écrit aussitôt : le nom suivant en tient compte.
                files.push((to, bytes));
                history.write("Convertir", &files[files.len() - 1..])?;
            }
            Ok(sent(files))
        });
    }

    fn paint(&mut self, paths: Vec<PathBuf>, page: usize) {
        let engine = self.engine.clone();
        self.run("Conversion", vec![], move |history| {
            let mut open = Vec::new();
            let mut files = Vec::new();
            for path in &paths {
                if Kind::of(path) != Kind::Pdf {
                    open.push(path.clone());
                    continue;
                }
                let stamp = Stamp::of(path)?;
                let sizes = engine.sizes(path, stamp)?;
                let page = page.min(sizes.len().saturating_sub(1));
                let settings = Export { format: Format::Png, ..Default::default() };
                let width = (sizes[page][0] / 72.0 * settings.resolution as f32).round() as u32;
                let image = export::export(1, settings, |_| engine.render(path, stamp, page, width))?.remove(0);
                let stem = format!("{} - page {}", path.file_stem().unwrap_or_default().to_string_lossy(), page + 1);
                let file = (beside(path, &stem, "png"), image);
                history.write("Convertir", std::slice::from_ref(&file))?;
                files.push(file);
            }
            let mut done = if files.is_empty() { Done::default() } else { sent(files) };
            done.open.extend(open);
            done.program = Target::Paint.program();
            Ok(done)
        });
    }
}

fn sent(files: Vec<(PathBuf, Vec<u8>)>) -> Done {
    let open: Vec<PathBuf> = files.into_iter().map(|(path, _)| path).collect();
    let message = match open.as_slice() {
        [only] => format!("Créé à côté de l'original : {}", library::name_of(only)),
        _ => format!("{} fichiers créés à côté des originaux.", open.len()),
    };
    Done { select: open.clone(), message: Some(message), open, ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_links_are_well_formed() {
        let to = |address: &str| Recipient { name: String::new(), address: address.into() };
        assert!(to("a.b@exemple.fr").valid() && to(" a@b.fr ").valid());
        for wrong in ["", "a", "a@", "@b.fr", "a@b", "a b@c.fr", "a@b.fr,c@d.fr", "a@b.fr\nBcc:x@y.fr"] {
            assert!(!to(wrong).valid(), "{wrong}");
        }
        let mail = Mail { to: "a@b.fr".into(), subject: "Reçu & facture".into(), body: String::new() };
        assert_eq!(mailto(&mail), "mailto:a@b.fr?subject=Re%C3%A7u%20%26%20facture");
    }
}
