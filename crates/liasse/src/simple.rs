//! Mode simplifié : quelques très gros boutons à la place du ruban.

use egui::{FontId, Sense, Ui, pos2, vec2};

use crate::app::App;
use crate::command::Command;
use crate::theme;
use crate::widgets::{button_background, paint_icon};

const DESKTOP: [Command; 7] =
    [Command::ScanNow, Command::Open, Command::Print, Command::Email, Command::Delete, Command::Undo, Command::Simple];
const VIEWER: [Command; 9] = [
    Command::Back,
    Command::PreviousPage,
    Command::NextPage,
    Command::ZoomIn,
    Command::ZoomOut,
    Command::Print,
    Command::Email,
    Command::Undo,
    Command::Simple,
];

fn label(command: Command) -> &'static str {
    match command {
        Command::Simple => "Tout voir",
        Command::ScanNow => "Numériser",
        Command::Back => "Retour",
        Command::PreviousPage => "Avant",
        Command::NextPage => "Après",
        Command::ZoomIn => "Plus grand",
        Command::ZoomOut => "Plus petit",
        command => command.spec().label,
    }
}

fn big_button(ui: &mut Ui, command: Command, enabled: bool, width: f32) -> bool {
    let p = theme::palette(ui.ctx());
    let color = if enabled { p.text } else { p.muted.gamma_multiply(0.75) };
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(width, 112.0), sense);
    ui.painter().rect_filled(rect, 8.0, p.raised);
    button_background(ui, rect, &response, enabled, false);
    paint_icon(ui.painter(), rect.center_top() + vec2(0.0, 42.0), 56.0, command, enabled);
    let font = |size| ui.painter().layout_no_wrap(label(command).into(), FontId::proportional(size), color);
    let mut text = font(20.0);
    if text.size().x > width - 8.0 {
        text = font(20.0 * (width - 8.0) / text.size().x);
    }
    ui.painter().galley(pos2(rect.center().x - text.size().x / 2.0, rect.bottom() - 34.0), text, color);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label(command)));
    let hint = if command == Command::Simple { "Revenir à tous les boutons" } else { command.spec().hint };
    response.on_hover_text(hint).clicked()
}

impl App {
    pub fn big_buttons(&mut self, ui: &mut Ui) {
        let commands: &[Command] = if self.viewer.is_some() { &VIEWER } else { &DESKTOP };
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        // Toute la largeur, sans défilement : aucun bouton ne doit être caché.
        let count = commands.len() as f32;
        let width = ((ui.available_width() - 8.0 * (count - 1.0) - 1.0) / count).floor().clamp(84.0, 150.0);
        let mut run = None;
        ui.horizontal_wrapped(|ui| {
            for &command in commands {
                if big_button(ui, command, self.enabled(command), width) {
                    run = Some(command);
                }
            }
        });
        if self.viewer.is_none() {
            ui.horizontal(|ui| {
                ui.spacing_mut().interact_size.y = 34.0;
                self.search_field(ui);
            });
        }
        if let Some(command) = run {
            self.execute(ui.ctx(), command);
        }
    }
}
