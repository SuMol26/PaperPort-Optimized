//! Aide intégrée : quelques gestes expliqués, et toutes les commandes avec leur place.

use egui::{RichText, Ui, vec2};
use liasse_core::naming::fold;

use crate::app::App;
use crate::command::{Command, DESKTOP_TABS, Entry, MAIN_MENU, Tab, TabSpec, VIEWER_MENU, VIEWER_TABS};
use crate::dialog::Outcome;
use crate::theme;
use crate::widgets::{paint_icon, shortcut_text};

const TOPICS: [(&str, &str); 14] = [
    ("Numériser un document", "Posez la feuille dans le scanner, puis cliquez sur « Numériser maintenant ». Liasse redresse la page, propose un nom et un dossier, et demande s'il y a d'autres pages. « Paramètres de numérisation », à côté, change la couleur, la finesse et l'utilisation du chargeur."),
    ("Ouvrir un document", "Double-cliquez dessus. Il s'ouvre dans sa propre fenêtre : la croix ferme ce document, pas Liasse."),
    ("Réunir plusieurs documents en un seul", "Choisissez le premier, puis les suivants en gardant la touche Ctrl enfoncée. Un numéro montre l'ordre. Cliquez sur « Combiner les objets » dans l'onglet Objet. Vous pouvez aussi glisser un document sur un autre."),
    ("Séparer les pages d'un document", "Choisissez-le, puis « Défaire la pile » dans l'onglet Objet : chaque page devient un document."),
    ("Déplacer une page dans un document", "Ouvrez le document. Dans le volet de gauche, glissez la page à sa nouvelle place."),
    ("Retrouver un document", "Tapez un mot dans le champ de recherche, en haut à droite : un nom, un montant, un mot écrit dans le document. Les scans sont cherchés aussi, une fois leur texte lu."),
    ("Annuler une erreur", "Cliquez sur la flèche « Annuler », ou Ctrl+Z. Un document supprimé est aussi dans la corbeille de Windows."),
    ("Imprimer", "Choisissez un ou plusieurs documents, puis le bouton de l'imprimante en haut."),
    ("Envoyer par courriel", "Choisissez les documents, puis « Courriel » en bas. Si votre messagerie ne prend pas les fichiers toute seule, Liasse les a copiés : appuyez sur Ctrl+V dans le message."),
    ("Écrire sur une page", "Ouvrez le document, puis l'onglet Annotation : note, texte, surligneur, tampon. Un double clic sur une annotation la modifie."),
    ("Remplir un formulaire", "Ouvrez-le : les champs à remplir sont en bleu. Cliquez dedans et écrivez. La touche Tab passe au champ suivant."),
    ("Protéger un document", "« Mot de passe », dans l'onglet Outils. Notez bien le mot de passe : sans lui, le document est perdu."),
    ("Ne pas oublier une facture", "Liasse lit les dates « à payer avant le » et prévient une semaine avant. La liste est dans l'onglet Outils, « Échéances ». « Rappel » pose une date à la main."),
    ("Voir plus grand", "« Texte plus grand » agrandit tous les boutons et tous les textes. « Mode simplifié » ne garde que quelques très gros boutons."),
];

/// Toutes les commandes d'une fenêtre, avec leur onglet. Une seule fois chacune.
fn commands(tabs: &'static [TabSpec]) -> Vec<(&'static TabSpec, Command)> {
    let mut found: Vec<(&TabSpec, Command)> = Vec::new();
    for spec in tabs {
        for entry in spec.groups.iter().flat_map(|g| g.iter()) {
            let commands = match entry {
                Entry::One(command) => std::slice::from_ref(command),
                Entry::Menu(_, commands) => commands,
            };
            for &command in commands {
                if !found.iter().any(|(_, c)| *c == command) {
                    found.push((spec, command));
                }
            }
        }
    }
    found
}

/// Tous les mots cherchés sont-ils là ?
fn matches(ask: &str, text: &str) -> bool {
    let text = fold(text);
    fold(ask).split_whitespace().all(|word| text.contains(word))
}

impl App {
    /// Où est chaque commande. L'onglet n'est donné que s'il est dans cette fenêtre.
    fn places(&self) -> Vec<(String, Option<Tab>, Command)> {
        let (here, there, other, menu) = match self.viewer {
            Some(_) => (VIEWER_TABS, DESKTOP_TABS, "du bureau", VIEWER_MENU),
            None => (DESKTOP_TABS, VIEWER_TABS, "d'un document ouvert", MAIN_MENU),
        };
        let mut found: Vec<_> =
            commands(here).into_iter().map(|(spec, c)| (format!("Onglet {}", spec.name), Some(spec.tab), c)).collect();
        for &command in menu.iter().flat_map(|g| g.iter()) {
            if !found.iter().any(|(.., c)| *c == command) {
                found.push(("Menu en haut à gauche".into(), None, command));
            }
        }
        found.extend(commands(there).into_iter().map(|(spec, c)| (format!("Onglet {} {other}", spec.name), None, c)));
        found
    }

    pub fn help(&mut self, ui: &mut Ui, ask: &mut String) -> Outcome {
        ui.heading("Aide");
        let edit = ui.add(egui::TextEdit::singleline(ask).hint_text("Que cherchez-vous ? Par exemple : imprimer").desired_width(f32::INFINITY));
        edit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Chercher dans l'aide"));
        if ui.memory(|m| m.focused().is_none()) {
            edit.request_focus();
        }
        ui.add_space(4.0);
        let muted = theme::palette(ui.ctx()).muted;
        let mut show: Option<Tab> = None;
        egui::ScrollArea::vertical().max_height(430.0).auto_shrink([false, true]).show(ui, |ui| {
            let mut empty = true;
            for (title, text) in TOPICS.iter().filter(|(title, text)| matches(ask, &format!("{title} {text}"))) {
                empty = false;
                egui::CollapsingHeader::new(RichText::new(*title).size(17.0)).open((!ask.trim().is_empty()).then_some(true)).show(ui, |ui| ui.label(*text));
            }
            // Sans question, la liste entière des boutons serait trop longue.
            let asked = !ask.trim().is_empty();
            for (place, tab, command) in self.places().into_iter().filter(|_| asked) {
                let words = command.spec();
                if !matches(ask, &format!("{} {}", words.label, words.hint)) {
                    continue;
                }
                empty = false;
                ui.separator();
                ui.horizontal(|ui| {
                    let (icon, _) = ui.allocate_exact_size(vec2(34.0, 34.0), egui::Sense::hover());
                    paint_icon(ui.painter(), icon.center(), 28.0, command, true);
                    ui.vertical(|ui| {
                        ui.label(RichText::new(words.label).strong());
                        ui.label(words.hint);
                        ui.horizontal(|ui| {
                            match tab.filter(|_| !self.settings.simple) {
                                Some(tab) if ui.link(&place).on_hover_text("Montrer cet onglet").clicked() => show = Some(tab),
                                Some(_) => {}
                                None => drop(ui.label(RichText::new(place).color(muted))),
                            }
                            if let Some(shortcut) = words.shortcut {
                                ui.label(RichText::new(shortcut_text(ui.ctx(), &shortcut)).color(muted));
                            }
                        });
                    });
                });
            }
            if empty {
                ui.label("Rien trouvé. Essayez un autre mot, plus court.");
            }
        });
        if let Some(tab) = show {
            self.tab = tab;
            return Outcome::Cancel;
        }
        ui.add_space(4.0);
        if ui.button("Fermer").clicked() { Outcome::Cancel } else { Outcome::Stay }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_ignores_accents_and_names_buttons_that_exist() {
        assert!(matches("numeriser page", "Numériser une PAGE"));
        assert!(!matches("numeriser fax", "Numériser une page"));
        let all: Vec<String> = commands(DESKTOP_TABS)
            .into_iter()
            .chain(commands(VIEWER_TABS))
            .map(|(_, c)| fold(c.spec().label))
            .chain(DESKTOP_TABS.iter().chain(VIEWER_TABS).map(|t| fold(t.name)))
            .collect();
        // Un bouton cité entre guillemets doit exister sous ce nom.
        for (title, text) in TOPICS {
            for name in text.split('«').skip(1).filter_map(|t| t.split('»').next()) {
                let name = fold(name.trim());
                assert!(name == "a payer avant le" || all.contains(&name), "{title} : {name}");
            }
        }
    }
}
