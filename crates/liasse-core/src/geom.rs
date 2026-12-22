//! Passage entre l'espace d'une page PDF (origine en bas à gauche, non tournée)
//! et l'espace affiché (origine en haut à gauche, coordonnées de 0 à 1).

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Rect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Rect {
    pub fn from_points(a: [f32; 2], b: [f32; 2]) -> Self {
        Self {
            x0: a[0].min(b[0]),
            y0: a[1].min(b[1]),
            x1: a[0].max(b[0]),
            y1: a[1].max(b[1]),
        }
    }

    pub fn width(&self) -> f32 {
        self.x1 - self.x0
    }

    pub fn height(&self) -> f32 {
        self.y1 - self.y0
    }

    pub fn contains(&self, p: [f32; 2]) -> bool {
        p[0] >= self.x0 && p[0] <= self.x1 && p[1] >= self.y0 && p[1] <= self.y1
    }

    pub fn expand(&self, by: f32) -> Self {
        Self {
            x0: self.x0 - by,
            y0: self.y0 - by,
            x1: self.x1 + by,
            y1: self.y1 + by,
        }
    }
}

/// Zone visible d'une page (en points PDF) et rotation horaire à l'affichage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageGeom {
    pub bounds: Rect,
    /// 0, 90, 180 ou 270.
    pub rotation: u16,
}

impl PageGeom {
    /// Taille affichée, en points.
    pub fn display_size(&self) -> [f32; 2] {
        let (w, h) = (self.bounds.width(), self.bounds.height());
        if self.rotation % 180 == 90 { [h, w] } else { [w, h] }
    }

    pub fn to_view(&self, p: [f32; 2]) -> [f32; 2] {
        let x = (p[0] - self.bounds.x0) / self.bounds.width();
        let y = (p[1] - self.bounds.y0) / self.bounds.height();
        match self.rotation {
            90 => [y, x],
            180 => [1.0 - x, y],
            270 => [1.0 - y, 1.0 - x],
            _ => [x, 1.0 - y],
        }
    }

    pub fn to_pdf(&self, v: [f32; 2]) -> [f32; 2] {
        let (x, y) = match self.rotation {
            90 => (v[1], v[0]),
            180 => (1.0 - v[0], v[1]),
            270 => (1.0 - v[1], 1.0 - v[0]),
            _ => (v[0], 1.0 - v[1]),
        };
        [
            self.bounds.x0 + x * self.bounds.width(),
            self.bounds.y0 + y * self.bounds.height(),
        ]
    }

    pub fn rect_to_view(&self, r: Rect) -> Rect {
        Rect::from_points(self.to_view([r.x0, r.y0]), self.to_view([r.x1, r.y1]))
    }

    pub fn rect_to_pdf(&self, r: Rect) -> Rect {
        Rect::from_points(self.to_pdf([r.x0, r.y0]), self.to_pdf([r.x1, r.y1]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_and_pdf_are_inverse_for_every_rotation() {
        for rotation in [0, 90, 180, 270] {
            let g = PageGeom {
                bounds: Rect { x0: 10.0, y0: 20.0, x1: 210.0, y1: 320.0 },
                rotation,
            };
            for v in [[0.1, 0.2], [0.9, 0.4], [0.5, 1.0]] {
                let back = g.to_view(g.to_pdf(v));
                assert!((back[0] - v[0]).abs() < 1e-4 && (back[1] - v[1]).abs() < 1e-4);
            }
        }
    }

    #[test]
    fn rotation_is_clockwise() {
        // Tournée de 90° horaires, l'origine PDF (en bas à gauche) passe en haut à gauche.
        let g = PageGeom {
            bounds: Rect { x0: 0.0, y0: 0.0, x1: 200.0, y1: 300.0 },
            rotation: 90,
        };
        assert_eq!(g.to_view([0.0, 0.0]), [0.0, 0.0]);
        assert_eq!(g.display_size(), [300.0, 200.0]);
    }
}
