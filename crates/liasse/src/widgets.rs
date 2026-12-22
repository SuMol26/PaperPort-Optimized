//! Petits éléments d'interface partagés.

use std::collections::HashMap;
use std::path::Path;

use egui::{
    Align2, Color32, ColorImage, Context, CornerRadius, FontId, IconData, Painter, Rect,
    Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, pos2, vec2,
};
use egui_phosphor::regular as ph;
use liasse_core::engine::ThumbKey;
use liasse_core::library::Kind;

use crate::command::Command;
use crate::theme;

/// Vignettes en mémoire vidéo. Les plus anciennes sont oubliées : le cache disque les rend vite.
#[derive(Default)]
pub struct ThumbStore {
    entries: HashMap<ThumbKey, Thumb>,
    wanted: Vec<ThumbKey>,
    frame: u64,
}

pub struct Thumb {
    pub texture: Result<TextureHandle, String>,
    pub pages: u32,
    used: u64,
}

const MAX_THUMBS: usize = 300;

impl ThumbStore {
    pub fn begin_frame(&mut self) {
        self.frame += 1;
        self.wanted.clear();
        if self.entries.len() > MAX_THUMBS {
            let mut ages: Vec<_> = self.entries.values().map(|t| t.used).collect();
            ages.sort_unstable();
            let oldest = ages[self.entries.len() - MAX_THUMBS * 3 / 4];
            let frame = self.frame;
            self.entries.retain(|_, t| t.used > oldest || t.used + 1 >= frame);
        }
    }

    /// Demande une vignette ; rend celle qui est prête.
    pub fn get(&mut self, key: &ThumbKey) -> Option<&Thumb> {
        match self.entries.get_mut(key) {
            Some(thumb) => {
                thumb.used = self.frame;
                Some(thumb)
            }
            None => {
                self.wanted.push(key.clone());
                None
            }
        }
    }

    pub fn put(&mut self, ctx: &Context, key: ThumbKey, image: Result<image::RgbImage, String>, pages: u32) {
        let texture = image.map(|image| {
            let size = [image.width() as usize, image.height() as usize];
            ctx.load_texture("vignette", ColorImage::from_rgb(size, &image), TextureOptions::LINEAR)
        });
        self.entries.insert(key, Thumb { texture, pages, used: self.frame });
    }

    pub fn wanted(&self) -> Vec<ThumbKey> {
        self.wanted.clone()
    }
}

/// Place une feuille de proportions `size` au centre de `area`.
pub fn fit(size: egui::Vec2, area: Rect) -> Rect {
    let scale = (area.width() / size.x).min(area.height() / size.y);
    Rect::from_center_size(area.center(), size * scale)
}

/// Dessine un document : une feuille, ou une petite pile quand il a plusieurs pages.
pub fn paint_document(painter: &Painter, area: Rect, thumb: Option<&Thumb>, path: &Path, selected: bool) {
    let p = theme::palette(painter.ctx());
    let texture = thumb.and_then(|t| t.texture.as_ref().ok());
    let pages = thumb.map_or(1, |t| t.pages);
    let layers = if area.width() > 60.0 { pages.saturating_sub(1).min(2) as f32 } else { 0.0 };
    let room = area.shrink(layers * 2.5);
    let size = texture.map_or(vec2(0.77, 1.0), |t| t.resolution_vec2());
    let sheet = fit(size, room);
    let line = Stroke::new(1.0, if selected { p.accent } else { p.line });
    for i in (1..=layers as u32).rev() {
        let back = sheet.translate(vec2(3.0, 3.0) * i as f32);
        painter.rect_filled(back, 1.0, p.raised);
        painter.rect_stroke(back, 1.0, line, StrokeKind::Inside);
    }
    match texture {
        Some(texture) => {
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            painter.image(texture.id(), sheet, uv, Color32::WHITE);
        }
        None => {
            painter.rect_filled(sheet, 1.0, p.raised);
            let failed = thumb.is_some_and(|t| t.texture.is_err());
            let icon = match Kind::of(path) {
                Kind::Other => ph::FILE_TEXT,
                _ if failed => ph::FILE_LOCK,
                _ => "",
            };
            let size = (sheet.height() * 0.3).clamp(14.0, 48.0);
            painter.text(sheet.center(), Align2::CENTER_CENTER, icon, FontId::proportional(size), p.muted);
        }
    }
    painter.rect_stroke(sheet, 1.0, line, StrokeKind::Outside);
    // Un document qui s'ouvre dans un autre programme dit lequel : « DOCX », « XLSX »…
    if Kind::of(path) == Kind::Other
        && area.width() > 60.0
        && let Some(extension) = path.extension().and_then(|e| e.to_str()).filter(|e| e.len() <= 5)
    {
        let text = painter.layout_no_wrap(extension.to_uppercase(), FontId::proportional(12.5), Color32::WHITE);
        let size = text.size() + vec2(12.0, 5.0);
        let badge = Rect::from_min_size(sheet.left_bottom() + vec2(6.0, -size.y - 6.0), size);
        painter.rect_filled(badge, 4.0, program_color(extension));
        painter.galley(badge.min + vec2(6.0, 2.5), text, Color32::WHITE);
    }
    if pages > 1 && area.width() > 60.0 {
        let text = painter.layout_no_wrap(pages.to_string(), FontId::proportional(11.5), p.panel);
        let badge = Rect::from_min_size(
            sheet.right_top() + vec2(-text.size().x - 14.0, 5.0),
            text.size() + vec2(10.0, 3.0),
        );
        painter.rect_filled(badge, 8.0, p.text);
        painter.galley(badge.min + vec2(5.0, 1.5), text, p.panel);
    }
}

/// Bleu pour un texte, vert pour un tableau, orange pour une présentation.
fn program_color(extension: &str) -> Color32 {
    let extension = extension.to_ascii_lowercase();
    let starts = |all: &[&str]| all.iter().any(|start| extension.starts_with(start));
    if starts(&["doc", "dot", "odt", "rtf"]) {
        Color32::from_rgb(0x2B, 0x57, 0x9A)
    } else if starts(&["xls", "xlt", "ods", "csv"]) {
        Color32::from_rgb(0x1E, 0x6B, 0x41)
    } else if starts(&["ppt", "pps", "pot", "odp"]) {
        Color32::from_rgb(0xB0, 0x41, 0x20)
    } else {
        Color32::from_rgb(0x52, 0x5F, 0x6B)
    }
}

/// Icône en deux tons : la forme pleine en couleur, son contour par-dessus.
pub fn paint_icon(painter: &Painter, center: egui::Pos2, size: f32, command: Command, enabled: bool) {
    let p = theme::palette(painter.ctx());
    let (fill, line) = match enabled {
        true if command.line_icon() => (Color32::TRANSPARENT, command.tint().lerp_to_gamma(p.text, 0.35)),
        true => (command.tint(), p.text),
        false => (p.line, p.muted.gamma_multiply(0.6)),
    };
    let icon = command.spec().icon;
    let solid = FontId::new(size, egui::FontFamily::Name(theme::SOLID.into()));
    painter.text(center, Align2::CENTER_CENTER, icon, solid, fill);
    painter.text(center, Align2::CENTER_CENTER, icon, FontId::proportional(size), line);
}

/// Fond d'un bouton : l'arrivée de la souris doit se voir d'un coup d'œil.
pub fn button_background(ui: &Ui, rect: Rect, response: &egui::Response, enabled: bool, active: bool) {
    let p = theme::palette(ui.ctx());
    if enabled && (active || response.hovered()) {
        ui.painter().rect_filled(rect, 6.0, p.accent_soft);
    }
    if enabled && (response.hovered() || response.has_focus()) {
        ui.painter().rect_stroke(rect, 6.0, Stroke::new(1.5, p.accent), StrokeKind::Inside);
    }
}

/// Coupe un nom long en deux lignes aussi égales que possible.
fn two_lines(label: &str) -> String {
    let middle = label.len() / 2;
    match label.match_indices(' ').min_by_key(|(i, _)| i.abs_diff(middle)) {
        Some((i, _)) if label.chars().count() > 10 => format!("{}\n{}", &label[..i], &label[i + 1..]),
        _ => label.to_owned(),
    }
}

/// Bouton du ruban qui déroule un menu, signalé par une petite flèche.
pub fn ribbon_menu(ui: &mut Ui, command: Command, enabled: bool, content: impl FnOnce(&mut Ui)) {
    let response = ribbon_button(ui, command, enabled, false);
    let p = theme::palette(ui.ctx());
    let color = if enabled { p.text } else { p.muted.gamma_multiply(0.75) };
    let at = response.rect.right_top() + vec2(-9.0, 25.0);
    ui.painter().text(at, Align2::CENTER_CENTER, ph::CARET_DOWN, FontId::proportional(12.0), color);
    egui::Popup::menu(&response).show(content);
}

/// Bouton en haut à gauche, à la place du bouton rond de PaperPort.
pub fn main_menu_button(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    let p = theme::palette(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(vec2(44.0, 34.0), Sense::click());
    let fill = if response.hovered() { p.accent.lerp_to_gamma(p.text, 0.25) } else { p.accent };
    ui.painter().rect_filled(rect, 6.0, fill);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, ph::LIST, FontId::proportional(25.0), p.panel);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Menu principal"));
    let response = response.on_hover_text("Menu principal");
    egui::Popup::menu(&response).show(content);
}

/// Bouton du ruban : une grande icône au-dessus de son nom.
pub fn ribbon_button(ui: &mut Ui, command: Command, enabled: bool, active: bool) -> egui::Response {
    let p = theme::palette(ui.ctx());
    let spec = command.spec();
    let color = if enabled { p.text } else { p.muted.gamma_multiply(0.75) };
    let mut job = egui::text::LayoutJob::simple(two_lines(spec.label), FontId::proportional(13.0), color, f32::INFINITY);
    job.halign = egui::Align::Center;
    let label = ui.painter().layout_job(job);
    let size = vec2(label.size().x.max(44.0) + 12.0, 80.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    button_background(ui, rect, &response, enabled, active);
    paint_icon(ui.painter(), rect.center_top() + vec2(0.0, 24.0), 34.0, command, enabled);
    ui.painter().galley(pos2(rect.center().x, rect.top() + 43.0), label, color);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, spec.label));
    response.on_hover_ui(|ui| {
        ui.label(spec.hint);
        if let Some(shortcut) = spec.shortcut {
            ui.weak(shortcut_text(ui.ctx(), &shortcut));
        }
    })
}

/// Bouton de la barre d'accès rapide : l'icône seule.
pub fn quick_button(ui: &mut Ui, command: Command, enabled: bool) -> egui::Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(38.0, 34.0), sense);
    button_background(ui, rect, &response, enabled, false);
    paint_icon(ui.painter(), rect.center(), 25.0, command, enabled);
    let label = command.spec().label;
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, format!("Accès rapide : {label}")));
    response.on_hover_text(label)
}

/// Rang d'un document dans la pile à venir.
pub fn paint_rank(painter: &Painter, center: egui::Pos2, radius: f32, rank: usize) {
    let p = theme::palette(painter.ctx());
    painter.circle(center, radius, p.accent, Stroke::new(1.5, p.raised));
    let size = if rank < 100 { radius * 1.15 } else { radius * 0.85 };
    painter.text(center, Align2::CENTER_CENTER, rank, FontId::proportional(size), p.panel);
}

pub fn shortcut_text(ctx: &Context, shortcut: &egui::KeyboardShortcut) -> String {
    ctx.format_shortcut(shortcut).replace("Shift", "Maj").replace("Delete", "Suppr").replace("Left", "Gauche")
}

/// Commande dans un menu contextuel.
pub fn menu_item(ui: &mut Ui, command: Command, enabled: bool) -> bool {
    menu_choice(ui, command, enabled, false)
}

/// Commande dans un menu, marquée quand c'est le choix en cours.
pub fn menu_choice(ui: &mut Ui, command: Command, enabled: bool, active: bool) -> bool {
    let spec = command.spec();
    let icon = egui::RichText::new(spec.icon).size(20.0);
    let mut button = egui::Button::new((icon, spec.label)).selected(active).frame_when_inactive(active);
    if let Some(shortcut) = spec.shortcut {
        button = button.shortcut_text(shortcut_text(ui.ctx(), &shortcut));
    }
    let clicked = ui.add_enabled(enabled, button).clicked();
    if clicked {
        ui.close();
    }
    clicked
}

/// Icône de l'application, dessinée par le code : trois feuilles décalées.
pub fn app_icon() -> IconData {
    const N: u32 = 64;
    let sheets: [([u32; 4], [u8; 3]); 3] = [
        ([24, 6, 56, 46], [0x5C, 0xC0, 0xD8]),
        ([16, 12, 48, 52], [0xF2, 0xB1, 0x3C]),
        ([8, 18, 40, 58], [0x0B, 0x68, 0x7F]),
    ];
    let mut rgba = vec![0u8; (N * N * 4) as usize];
    for ([x0, y0, x1, y1], [r, g, b]) in sheets {
        for y in y0..y1 {
            for x in x0..x1 {
                let i = ((y * N + x) * 4) as usize;
                rgba[i..i + 4].copy_from_slice(&[r, g, b, 255]);
            }
        }
    }
    for y in [28, 36, 44] {
        for x in 14..34 {
            for dy in 0..3 {
                let i = (((y + dy) * N + x) * 4) as usize;
                rgba[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
    }
    IconData { rgba, width: N, height: N }
}

pub fn rounded(radius: u8) -> CornerRadius {
    CornerRadius::same(radius)
}

pub fn file_size(bytes: u64) -> String {
    match bytes {
        0..1_000 => format!("{bytes} o"),
        1_000..1_000_000 => format!("{:.0} Ko", bytes as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} Mo", bytes as f64 / 1e6).replace('.', ","),
        _ => format!("{:.1} Go", bytes as f64 / 1e9).replace('.', ","),
    }
}

pub fn date(mtime: i64) -> String {
    chrono::DateTime::from_timestamp_nanos(mtime)
        .with_timezone(&chrono::Local)
        .format("%d/%m/%Y %H:%M")
        .to_string()
}
