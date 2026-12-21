//! Couleurs et polices.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke,
    TextStyle, Theme, Visuals,
};

/// Police des icônes pleines, posées sous leur contour pour les colorer.
pub const SOLID: &str = "icones-pleines";

pub struct Palette {
    pub desk: Color32,
    pub panel: Color32,
    pub raised: Color32,
    pub line: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub error: Color32,
}

const LIGHT: Palette = Palette {
    desk: Color32::from_rgb(0xE6, 0xEB, 0xEF),
    panel: Color32::from_rgb(0xF7, 0xF9, 0xFA),
    raised: Color32::WHITE,
    line: Color32::from_rgb(0xD0, 0xD8, 0xDE),
    text: Color32::from_rgb(0x1C, 0x27, 0x30),
    muted: Color32::from_rgb(0x55, 0x65, 0x72),
    accent: Color32::from_rgb(0x0B, 0x68, 0x7F),
    accent_soft: Color32::from_rgb(0xCB, 0xE5, 0xEC),
    error: Color32::from_rgb(0xB3, 0x26, 0x1E),
};

const DARK: Palette = Palette {
    desk: Color32::from_rgb(0x14, 0x19, 0x1D),
    panel: Color32::from_rgb(0x1D, 0x24, 0x2A),
    raised: Color32::from_rgb(0x29, 0x32, 0x39),
    line: Color32::from_rgb(0x38, 0x43, 0x4C),
    text: Color32::from_rgb(0xE4, 0xEA, 0xEE),
    muted: Color32::from_rgb(0x9C, 0xAA, 0xB5),
    accent: Color32::from_rgb(0x5C, 0xC0, 0xD8),
    accent_soft: Color32::from_rgb(0x1B, 0x48, 0x55),
    error: Color32::from_rgb(0xFF, 0x9A, 0x8F),
};

/// Couleurs proposées pour les dossiers.
pub const FOLDERS: [Color32; 6] = [
    Color32::from_rgb(0x2B, 0x8A, 0xA3),
    Color32::from_rgb(0xD9, 0x8E, 0x1F),
    Color32::from_rgb(0x4E, 0x96, 0x52),
    Color32::from_rgb(0xC4, 0x53, 0x5B),
    Color32::from_rgb(0x80, 0x67, 0xB7),
    Color32::from_rgb(0x74, 0x82, 0x8E),
];

pub fn palette(ctx: &Context) -> &'static Palette {
    match ctx.theme() {
        Theme::Light => &LIGHT,
        Theme::Dark => &DARK,
    }
}

pub fn install(ctx: &Context) {
    ctx.set_fonts(fonts());
    for (theme, p, base) in [
        (Theme::Light, &LIGHT, Visuals::light()),
        (Theme::Dark, &DARK, Visuals::dark()),
    ] {
        ctx.set_visuals_of(theme, visuals(p, base));
        ctx.style_mut_of(theme, |style| {
            style.text_styles = [
                (TextStyle::Small, 13.0),
                (TextStyle::Body, 15.0),
                (TextStyle::Button, 15.0),
                (TextStyle::Heading, 21.0),
            ]
            .map(|(s, size)| (s, FontId::proportional(size)))
            .into_iter()
            .chain([(TextStyle::Monospace, FontId::monospace(13.0))])
            .collect();
            style.spacing.item_spacing = egui::vec2(8.0, 6.0);
            style.spacing.button_padding = egui::vec2(10.0, 5.0);
            style.interaction.selectable_labels = false;
            // Un fondu redessine la fenêtre des dizaines de fois à chaque bouton survolé.
            if std::env::var_os("LIASSE_FONDUS").is_none() {
                style.animation_time = 0.0;
            }
        });
    }
    // Ctrl + et Ctrl − servent au zoom des pages, pas à celui de l'interface.
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
}

fn visuals(p: &Palette, mut v: Visuals) -> Visuals {
    v.panel_fill = p.panel;
    v.window_fill = p.panel;
    v.window_stroke = Stroke::new(1.0, p.line);
    v.extreme_bg_color = p.raised;
    v.faint_bg_color = p.desk;
    v.hyperlink_color = p.accent;
    v.error_fg_color = p.error;
    v.selection.bg_fill = p.accent_soft;
    v.selection.stroke = Stroke::new(1.0, p.text);
    let radius = CornerRadius::same(5);
    for (w, fill, line) in [
        (&mut v.widgets.noninteractive, p.panel, p.line),
        (&mut v.widgets.inactive, p.raised, p.line),
        (&mut v.widgets.hovered, p.raised, p.accent),
        (&mut v.widgets.active, p.accent_soft, p.accent),
        (&mut v.widgets.open, p.raised, p.accent),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::new(1.0, line);
        w.fg_stroke = Stroke::new(1.0, p.text);
        w.corner_radius = radius;
        w.expansion = 0.0;
    }
    // Rail des curseurs et fond des cases à cocher.
    v.widgets.inactive.bg_fill = p.line;
    v
}

fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    // La police du système, lue sur place : rien à embarquer, et l'aspect est familier.
    let system = std::env::var_os("WINDIR")
        .map(|w| std::path::PathBuf::from(w).join("Fonts").join("segoeui.ttf"))
        .and_then(|path| std::fs::read(path).ok());
    if let Some(bytes) = system {
        fonts.font_data.insert("systeme".into(), Arc::new(FontData::from_owned(bytes)));
        if let Some(family) = fonts.families.get_mut(&FontFamily::Proportional) {
            family.insert(0, "systeme".into());
        }
    }
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    let solid = egui_phosphor::Variant::Fill.font_bytes();
    egui_phosphor::add_font_bytes_as_family(&mut fonts, SOLID, solid);
    fonts
}
