//! Échéances : dates lues dans les documents, et rappels posés par la personne.

use std::path::{Path, PathBuf};

use chrono::{Datelike, Days, Local, NaiveDate};
use egui::{Align, Layout, RichText, Ui};
use egui_phosphor::regular as ph;
use liasse_core::library::name_of;
use liasse_core::naming::Day;
use serde::{Deserialize, Serialize};

use crate::app::{App, Picked};
use crate::command::Command;
use crate::dialog::{Dialog, Outcome};
use crate::theme;

/// Une échéance lue reste montrée ce temps-là avant et après sa date, en jours.
const AHEAD: u64 = 45;
const LATE: u64 = 30;
/// Annoncée au lancement à partir de ce nombre de jours avant.
const SOON: i64 = 7;

/// Ce que la personne a décidé pour un document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reminder {
    pub path: PathBuf,
    pub day: Day,
    /// Payé, renvoyé ou sans suite.
    pub done: bool,
}

#[derive(Default)]
pub struct Reminders {
    /// Dates lues dans les documents.
    found: Vec<(PathBuf, Day)>,
    /// Le bandeau a été fermé jusqu'au prochain lancement.
    hidden: bool,
}

fn date(day: Day) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(day.year, day.month, day.day)
}

fn day(date: NaiveDate) -> Day {
    Day { year: date.year(), month: date.month(), day: date.day() }
}

fn today() -> NaiveDate {
    Local::now().date_naive()
}

fn left(to: Day, today: NaiveDate) -> i64 {
    date(to).map_or(i64::MAX, |d| (d - today).num_days())
}

fn when(left: i64) -> String {
    match left {
        0 => "aujourd'hui".into(),
        1 => "demain".into(),
        -1 => "hier".into(),
        2.. => format!("dans {left} jours"),
        _ => format!("il y a {} jours", -left),
    }
}

/// Ce qui reste à faire : la décision de la personne passe avant la date lue.
fn waiting(found: &[(PathBuf, Day)], decided: &[Reminder]) -> Vec<(PathBuf, Day)> {
    let mut all: Vec<_> = decided.iter().filter(|r| !r.done).map(|r| (r.path.clone(), r.day)).collect();
    all.extend(found.iter().filter(|(path, _)| !decided.iter().any(|r| r.path == *path)).cloned());
    all.sort_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)));
    all
}

impl App {
    /// Relit les dates dans l'index, hors du fil d'affichage.
    pub fn look_for_dues(&self) {
        let (engine, roots, today) = (self.engine.clone(), self.settings.root_paths(), today());
        self.pick(move || {
            let from = day(today.checked_sub_days(Days::new(LATE))?);
            let to = day(today.checked_add_days(Days::new(AHEAD))?);
            Some(Picked::Dues(engine.dues(&roots, from, to).ok()?))
        });
    }

    pub fn receive_dues(&mut self, found: Vec<(PathBuf, Day)>) {
        self.reminders.found = found;
    }

    fn waiting(&self) -> Vec<(PathBuf, Day)> {
        waiting(&self.reminders.found, &self.settings.reminders)
    }

    pub fn open_reminder(&mut self, path: PathBuf) {
        let known = self.waiting().into_iter().find(|(p, _)| *p == path).map(|(_, day)| day);
        self.dialog = Some(Dialog::Remind { path, day: known.unwrap_or_else(|| day(today() + Days::new(SOON as u64))) });
    }

    pub fn decide(&mut self, path: PathBuf, day: Day, done: bool) {
        self.settings.reminders.retain(|r| r.path != path);
        self.settings.reminders.push(Reminder { path, day, done });
    }

    /// Bandeau du lancement. Rien s'il n'y a rien de pressé.
    pub fn urgent(&self) -> Option<String> {
        if self.reminders.hidden || !self.settings.announce_dues {
            return None;
        }
        let today = today();
        let near: Vec<_> = self.waiting().into_iter().filter(|(_, day)| left(*day, today) <= SOON).collect();
        match &near[..] {
            [] => None,
            [(path, day)] => Some(format!("Échéance {} : {}", when(left(*day, today)), name_of(path))),
            [(_, first), ..] => Some(format!("{} échéances à voir, la première {}", near.len(), when(left(*first, today)))),
        }
    }

    pub fn dues_bar(&mut self, ui: &mut Ui, text: String) {
        ui.spacing_mut().interact_size.y = 32.0;
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{}  {text}", ph::BELL)).size(16.0));
            if ui.button(RichText::new("Voir").size(16.0).strong()).clicked() {
                self.reminders.hidden = true;
                self.execute(ui.ctx(), Command::Dues);
            }
            if ui.button(RichText::new("Plus tard").size(16.0)).clicked() {
                self.reminders.hidden = true;
            }
        });
    }

    pub fn dues(&mut self, ui: &mut Ui) -> Outcome {
        ui.heading("Échéances");
        ui.label("Dates lues dans vos documents (« à payer avant le… ») et rappels que vous avez posés. Une date mal lue se corrige avec « Changer ».");
        ui.add_space(6.0);
        let (error, muted) = (theme::palette(ui.ctx()).error, theme::palette(ui.ctx()).muted);
        let (waiting, today) = (self.waiting(), today());
        if waiting.is_empty() {
            ui.label("Rien à payer ni à renvoyer pour l'instant.");
        }
        let (mut open, mut change) = (None, None);
        egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
            for (path, day) in &waiting {
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("C'est fait").clicked() {
                            self.decide(path.clone(), *day, true);
                        }
                        if ui.button("Changer").clicked() {
                            change = Some(path.clone());
                        }
                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                            let name = egui::Button::new(RichText::new(name_of(path)).size(17.0)).truncate();
                            if ui.add(name).on_hover_text("Ouvrir ce document").clicked() {
                                open = Some(path.clone());
                            }
                            let left = left(*day, today);
                            let text = RichText::new(format!("{day}, {}", when(left)));
                            ui.label(text.color(if left < 0 { error } else { muted }));
                        });
                    });
                });
                ui.separator();
            }
        });
        ui.checkbox(&mut self.settings.announce_dues, "Prévenir au lancement, une semaine avant");
        if let Some(path) = change {
            self.open_reminder(path);
            return Outcome::Cancel;
        }
        if let Some(path) = open {
            self.show_file(&path);
            return Outcome::Cancel;
        }
        if ui.button("Fermer").clicked() { Outcome::Cancel } else { Outcome::Stay }
    }

    /// Ouvre un document ici, ou dans son programme si Liasse ne sait pas le montrer.
    pub fn show_file(&mut self, path: &Path) {
        if liasse_core::library::Kind::of(path).viewable() {
            self.open(path.to_path_buf());
        } else {
            self.open_external(path);
        }
    }
}

/// Choix d'une date. Rend vrai si elle existe.
pub fn date_fields(ui: &mut Ui, day: &mut Day) -> bool {
    ui.horizontal(|ui| {
        let mut month = day.month as usize;
        let label = ui.label("Jour");
        ui.add(egui::DragValue::new(&mut day.day).range(1..=31)).labelled_by(label.id);
        let list = egui::ComboBox::from_id_salt("mois").selected_text(liasse_core::naming::MONTHS[month.clamp(1, 12) - 1]);
        list.height(400.0).show_ui(ui, |ui| {
            for (i, name) in liasse_core::naming::MONTHS.iter().enumerate() {
                ui.selectable_value(&mut month, i + 1, *name);
            }
        });
        day.month = month as u32;
        let label = ui.label("Année");
        ui.add(egui::DragValue::new(&mut day.year).range(2000..=2100)).labelled_by(label.id);
    });
    match date(*day) {
        Some(_) => {
            ui.label(format!("Soit {}.", when(left(*day, today()))));
            true
        }
        None => {
            ui.colored_label(theme::palette(ui.ctx()).error, "Cette date n'existe pas.");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decision_replaces_the_date_that_was_read() {
        let on = |day| Day { year: 2027, month: 1, day };
        let found = ["a", "b", "c"].map(|p| (PathBuf::from(p), on(5)));
        let decided = [
            Reminder { path: "a".into(), day: on(5), done: true },
            Reminder { path: "b".into(), day: on(3), done: false },
            Reminder { path: "d".into(), day: on(9), done: false },
        ];
        let left: Vec<_> = waiting(&found, &decided).into_iter().map(|(p, d)| (p.display().to_string(), d.day)).collect();
        assert_eq!(left, [("b".into(), 3), ("c".into(), 5), ("d".into(), 9)]);
        assert_eq!([when(0), when(-2), when(9)], ["aujourd'hui", "il y a 2 jours", "dans 9 jours"]);
        assert_eq!(on(1).to_string(), "1er janvier 2027");
    }
}
