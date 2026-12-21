//! Petits éléments d'interface partagés.

use std::collections::HashMap;
use std::path::Path;

use eframe::egui::{
    self, Align2, Color32, ColorImage, Context, CornerRadius, FontId, IconData, Painter, Rect,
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

/// Bouton du ruban : l'icône au-dessus de son nom.
pub fn ribbon_button(ui: &mut Ui, command: Command, enabled: bool, active: bool) -> egui::Response {
    let p = theme::palette(ui.ctx());
    let spec = command.spec();
    let color = if enabled { p.text } else { p.muted.gamma_multiply(0.55) };
    let label = ui.painter().layout_no_wrap(spec.label.into(), FontId::proportional(11.5), color);
    let size = vec2(label.size().x.max(34.0) + 12.0, 50.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    if enabled && (active || response.hovered()) {
        let fill = if active { p.accent_soft } else { p.raised };
        ui.painter().rect_filled(rect, 5.0, fill);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(rect, 5.0, Stroke::new(1.5, p.accent), StrokeKind::Inside);
    }
    let icon_color = if enabled { p.accent } else { color };
    ui.painter().text(
        rect.center_top() + vec2(0.0, 17.0),
        Align2::CENTER_CENTER,
        spec.icon,
        FontId::proportional(21.0),
        icon_color,
    );
    let at = pos2(rect.center().x - label.size().x / 2.0, rect.bottom() - 18.0);
    ui.painter().galley(at, label, color);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, spec.label));
    response.on_hover_ui(|ui| {
        ui.label(spec.hint);
        if let Some(shortcut) = spec.shortcut {
            ui.weak(shortcut_text(ui.ctx(), &shortcut));
        }
    })
}

pub fn shortcut_text(ctx: &Context, shortcut: &egui::KeyboardShortcut) -> String {
    ctx.format_shortcut(shortcut).replace("Shift", "Maj").replace("Delete", "Suppr")
}

/// Commande dans un menu contextuel.
pub fn menu_item(ui: &mut Ui, command: Command, enabled: bool) -> bool {
    let spec = command.spec();
    let mut button = egui::Button::new(format!("{}  {}", spec.icon, spec.label)).frame_when_inactive(false);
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
