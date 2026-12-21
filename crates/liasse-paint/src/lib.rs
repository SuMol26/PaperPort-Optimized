//! Dessine l'interface avec le processeur seul, sans carte graphique ni pilote.
//!
//! Deux idées suffisent à rester fluide : ne redessiner que les zones qui ont changé
//! depuis l'image précédente, et partager les grandes zones entre plusieurs fils.

mod changes;
mod pixels;
mod raster;

use std::collections::HashMap;

use egui::epaint::{ClippedPrimitive, ClippedShape, ImageData, Primitive};
use egui::{TextureFilter, TextureId, TexturesDelta};

use crate::changes::changed_areas;
pub use crate::pixels::Area;
use crate::raster::{Band, Texture};

/// Au-delà, le partage entre fils rapporte plus qu'il ne coûte.
const SHARED: usize = 200_000;
/// Couleur sous l'interface, si rien ne la recouvre.
const BACKGROUND: u32 = 0;

/// Image à remplir : une valeur `0x00RRGGBB` par pixel, ligne par ligne.
pub struct Target<'a> {
    pub pixels: &'a mut [u32],
    pub width: usize,
    pub height: usize,
    /// `pixels` contient encore l'image précédente.
    pub kept: bool,
}

pub struct Painter {
    textures: HashMap<TextureId, Texture>,
    shapes: Vec<ClippedShape>,
    /// Largeur, hauteur et échelle de l'image précédente.
    last: (usize, usize, f32),
    threads: usize,
}

impl Default for Painter {
    fn default() -> Self {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
        Self { textures: HashMap::new(), shapes: Vec::new(), last: (0, 0, 0.0), threads }
    }
}

impl Painter {
    pub fn threads(&self) -> usize {
        self.threads
    }

    /// Met `target` à jour et rend les zones modifiées.
    ///
    /// `tessellate` découpe des formes en triangles, comme `egui::Context::tessellate`.
    pub fn paint(
        &mut self,
        target: Target<'_>,
        shapes: Vec<ClippedShape>,
        textures: &TexturesDelta,
        scale: f32,
        tessellate: impl FnOnce(Vec<ClippedShape>) -> Vec<ClippedPrimitive>,
    ) -> Vec<Area> {
        let Target { pixels, width, height, kept } = target;
        assert_eq!(pixels.len(), width * height);
        let replaced = self.update_textures(textures);
        let whole = Area { left: 0, top: 0, right: width as i32, bottom: height as i32 };
        let now = (width, height, scale);
        let areas = if kept && !replaced && self.last == now {
            changed_areas(&self.shapes, &shapes, scale, whole)
        } else {
            vec![whole]
        };
        self.last = now;
        if width > 0 && !areas.is_empty() {
            let visible = shapes.iter().filter(|s| {
                let bounds = changes::bounds(s, scale, whole);
                areas.iter().any(|a| a.touches(bounds))
            });
            let primitives = tessellate(visible.cloned().collect());
            for area in &areas {
                self.fill(pixels, width, *area, &primitives, scale);
            }
        }
        self.shapes = shapes;
        for id in &textures.free {
            self.textures.remove(id);
        }
        areas
    }

    /// Rend vrai si une image déjà affichée a pu changer sans que les formes changent.
    fn update_textures(&mut self, delta: &TexturesDelta) -> bool {
        let mut replaced = false;
        for (id, deltas) in &delta.set {
            for delta in deltas {
                let ImageData::Color(image) = &delta.image;
                match delta.pos {
                    None => {
                        let smooth = delta.options.magnification == TextureFilter::Linear;
                        replaced |= self.textures.insert(*id, Texture::new(image, smooth)).is_some();
                    }
                    Some(at) => {
                        // L'atlas des lettres s'agrandit sans toucher aux lettres présentes.
                        replaced |= *id != TextureId::default();
                        if let Some(texture) = self.textures.get_mut(id) {
                            texture.patch(at, image);
                        }
                    }
                }
            }
        }
        replaced
    }

    fn fill(&self, pixels: &mut [u32], width: usize, area: Area, primitives: &[ClippedPrimitive], scale: f32) {
        let rows = (area.bottom - area.top) as usize;
        let size = rows * (area.right - area.left) as usize;
        let count = if size < SHARED { 1 } else { self.threads.min(rows) };
        let used = &mut pixels[area.top as usize * width..area.bottom as usize * width];
        let step = rows.div_ceil(count);
        let bands = used.chunks_mut(step * width).enumerate().map(|(i, pixels)| {
            let top = area.top + (i * step) as i32;
            let bottom = top + (pixels.len() / width) as i32;
            Band { pixels, width, first: top, area: Area { top, bottom, ..area } }
        });
        if count == 1 {
            bands.for_each(|band| self.fill_band(band, primitives, scale));
        } else {
            std::thread::scope(|scope| {
                for band in bands {
                    scope.spawn(|| self.fill_band(band, primitives, scale));
                }
            });
        }
    }

    fn fill_band(&self, mut band: Band<'_>, primitives: &[ClippedPrimitive], scale: f32) {
        band.clear(BACKGROUND);
        for ClippedPrimitive { clip_rect, primitive } in primitives {
            let clip = Area::rounded(*clip_rect, scale).and(band.area);
            if clip.is_empty() {
                continue;
            }
            if let Primitive::Mesh(mesh) = primitive
                && let Some(texture) = self.textures.get(&mesh.texture_id)
            {
                band.mesh(mesh, texture, clip, scale);
            }
        }
    }
}

#[cfg(test)]
mod tests;
