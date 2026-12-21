//! Remplissage des triangles d'egui. Un pixel est couvert quand son centre l'est, ce qui
//! laisse deux triangles voisins se toucher sans trou ni recouvrement.

use egui::epaint::{ColorImage, Mesh, Vertex, WHITE_UV};
use egui::{Color32, Pos2};

use crate::pixels::{Area, mix, over, pack, tinted};

pub struct Texture {
    pixels: Vec<u32>,
    width: usize,
    height: usize,
    smooth: bool,
    opaque: bool,
}

impl Texture {
    pub fn new(image: &ColorImage, smooth: bool) -> Self {
        let pixels: Vec<u32> = image.pixels().iter().map(|&c| pack(c)).collect();
        let opaque = pixels.iter().all(|p| p >> 24 == 255);
        Self { pixels, width: image.resolution()[0], height: image.resolution()[1], smooth, opaque }
    }

    pub fn patch(&mut self, [x, y]: [usize; 2], image: &ColorImage) {
        let [width, height] = image.resolution();
        if width == 0 || x + width > self.width || y + height > self.height {
            return;
        }
        for (i, row) in image.pixels().chunks_exact(width).enumerate() {
            let start = (y + i) * self.width + x;
            for (to, from) in self.pixels[start..start + width].iter_mut().zip(row) {
                *to = pack(*from);
            }
        }
        self.opaque &= image.pixels().iter().all(|c| c.is_opaque());
    }

    fn row(&self, y: i32) -> &[u32] {
        let y = y.clamp(0, self.height as i32 - 1) as usize;
        &self.pixels[y * self.width..(y + 1) * self.width]
    }

    /// Couleur au point `(u, v)`, en pixels de l'image.
    fn sample(&self, u: f32, v: f32) -> u32 {
        let last = self.width as i32 - 1;
        if !self.smooth {
            return self.row(v.floor() as i32)[(u.floor() as i32).clamp(0, last) as usize];
        }
        let ((x, fx), (y, fy)) = (split(u), split(v));
        let (left, right) = (x.clamp(0, last) as usize, (x + 1).clamp(0, last) as usize);
        let (above, below) = (self.row(y), self.row(y + 1));
        mix(mix(above[left], above[right], fx), mix(below[left], below[right], fx), fy)
    }
}

/// Premier des deux pixels à mélanger, et part du second sur 256.
#[inline(always)]
fn split(at: f32) -> (i32, u32) {
    let fixed = ((at - 0.5) * 256.0).round() as i32;
    (fixed >> 8, (fixed & 0xFF) as u32)
}

/// Premier pixel dont le centre est à droite de `x`, ou dessus.
#[inline(always)]
fn first(x: f32) -> i32 {
    (x - 0.5).ceil() as i32
}

/// Bande de l'image confiée à un fil.
pub struct Band<'a> {
    pub pixels: &'a mut [u32],
    pub width: usize,
    /// Numéro de la première ligne de `pixels`.
    pub first: i32,
    pub area: Area,
}

impl Band<'_> {
    fn span(&mut self, y: i32, left: i32, right: i32) -> &mut [u32] {
        let start = (y - self.first) as usize * self.width;
        &mut self.pixels[start + left as usize..start + right as usize]
    }

    pub fn clear(&mut self, color: u32) {
        for y in self.area.top..self.area.bottom {
            self.span(y, self.area.left, self.area.right).fill(color);
        }
    }

    pub fn mesh(&mut self, mesh: &Mesh, texture: &Texture, clip: Area, scale: f32) {
        if texture.width == 0 || texture.height == 0 {
            return;
        }
        let mut rest = mesh.indices.as_slice();
        while rest.len() >= 3 {
            if let Some((min, max)) = as_rect(mesh, rest) {
                self.rect(min, max, texture, clip, scale);
                rest = &rest[6..];
            } else {
                let corners = [0, 1, 2].map(|i| mesh.vertices[rest[i] as usize]);
                self.triangle(corners, texture, clip, scale);
                rest = &rest[3..];
            }
        }
    }

    fn fill(&mut self, area: Area, color: u32) {
        for y in area.top..area.bottom {
            fill_span(self.span(y, area.left, area.right), color);
        }
    }

    /// Rectangle d'une seule teinte : fonds, lettres et images.
    fn rect(&mut self, min: Vertex, max: Vertex, texture: &Texture, clip: Area, scale: f32) {
        let (from, to) = (min.pos * scale, max.pos * scale);
        let area = Area { left: first(from.x), top: first(from.y), right: first(to.x), bottom: first(to.y) }.and(clip);
        let color = pack(min.color);
        if area.is_empty() || color == 0 {
            return;
        }
        if min.uv == WHITE_UV && max.uv == WHITE_UV {
            self.fill(area, color);
            return;
        }
        let (tw, th) = (texture.width as f32, texture.height as f32);
        let step_u = (max.uv.x - min.uv.x) * tw / (to.x - from.x);
        let step_v = (max.uv.y - min.uv.y) * th / (to.y - from.y);
        let u = |x: i32| min.uv.x * tw + (x as f32 + 0.5 - from.x) * step_u;
        let v = |y: i32| min.uv.y * th + (y as f32 + 0.5 - from.y) * step_v;
        let plain = color == u32::MAX;
        let solid = plain && texture.opaque;

        // Lettres, et pages rendues à la taille de l'écran : un pixel d'image par pixel.
        let ((x0, fx0), (x1, fx1)) = (split(u(area.left)), split(u(area.right - 1)));
        let ((y0, fy0), (y1, fy1)) = (split(v(area.top)), split(v(area.bottom - 1)));
        let (columns, rows) = (area.right - area.left, area.bottom - area.top);
        let aligned = [fx0, fx1, fy0, fy1] == [0; 4]
            && (x1 - x0, y1 - y0) == (columns - 1, rows - 1)
            && x0 >= 0
            && y0 >= 0
            && x1 < texture.width as i32
            && y1 < texture.height as i32;
        if aligned {
            for y in area.top..area.bottom {
                let source = &texture.row(y0 + y - area.top)[x0 as usize..=x1 as usize];
                let span = self.span(y, area.left, area.right);
                if solid {
                    span.copy_from_slice(source);
                    continue;
                }
                for (pixel, &texel) in span.iter_mut().zip(source) {
                    if texel != 0 {
                        *pixel = over(if plain { texel } else { tinted(texel, color) }, *pixel);
                    }
                }
            }
            return;
        }

        if !texture.smooth {
            for y in area.top..area.bottom {
                for (x, pixel) in (area.left..).zip(self.span(y, area.left, area.right)) {
                    *pixel = over(tinted(texture.sample(u(x), v(y)), color), *pixel);
                }
            }
            return;
        }
        let last = texture.width as i32 - 1;
        let columns: Vec<(u32, u32, u32)> = (area.left..area.right)
            .map(|x| {
                let (x, part) = split(u(x));
                (x.clamp(0, last) as u32, (x + 1).clamp(0, last) as u32, part)
            })
            .collect();
        for y in area.top..area.bottom {
            let (line, fy) = split(v(y));
            let (above, below) = (texture.row(line), texture.row(line + 1));
            for (pixel, &(left, right, fx)) in self.span(y, area.left, area.right).iter_mut().zip(&columns) {
                let (left, right) = (left as usize, right as usize);
                let texel = mix(mix(above[left], above[right], fx), mix(below[left], below[right], fx), fy);
                *pixel = match (solid, plain) {
                    (true, _) => texel,
                    (_, true) => over(texel, *pixel),
                    _ => over(tinted(texel, color), *pixel),
                };
            }
        }
    }

    fn triangle(&mut self, corners: [Vertex; 3], texture: &Texture, clip: Area, scale: f32) {
        if corners.iter().all(|c| c.color == Color32::TRANSPARENT) {
            return;
        }
        let [a, b, c] = corners.map(|c| c.pos * scale);
        let top = first(a.y.min(b.y).min(c.y)).max(clip.top);
        let bottom = first(a.y.max(b.y).max(c.y)).min(clip.bottom);
        if top >= bottom {
            return;
        }
        let area = (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y);
        if area == 0.0 || !area.is_finite() {
            return;
        }
        let white = corners.iter().all(|c| c.uv == WHITE_UV);
        let flat = corners.iter().all(|c| c.color == corners[0].color);
        let shade = Shade::new(corners, [a, b, c], area, texture);
        for y in top..bottom {
            let Some((left, right)) = crossing([a, b, c], y as f32 + 0.5) else { continue };
            let (left, right) = (first(left).max(clip.left), first(right).min(clip.right));
            if left >= right {
                continue;
            }
            let span = self.span(y, left, right);
            if white && flat {
                fill_span(span, pack(corners[0].color));
                continue;
            }
            for (x, pixel) in (left..).zip(span) {
                let (color, u, v) = shade.at(x as f32 + 0.5, y as f32 + 0.5);
                let color = if white { color } else { tinted(texture.sample(u, v), color) };
                *pixel = over(color, *pixel);
            }
        }
    }
}

fn fill_span(span: &mut [u32], color: u32) {
    if color >> 24 == 255 {
        span.fill(color);
    } else {
        span.iter_mut().for_each(|pixel| *pixel = over(color, *pixel));
    }
}

/// Reconnaît les deux triangles que `Mesh::add_rect_with_uv` produit, en une seule teinte.
fn as_rect(mesh: &Mesh, indices: &[u32]) -> Option<(Vertex, Vertex)> {
    let &[a, b, c, c2, b2, d, ..] = indices else { return None };
    if b != a + 1 || c != a + 2 || d != a + 3 || c2 != c || b2 != b {
        return None;
    }
    let [a, b, c, d] = mesh.vertices.get(a as usize..=d as usize)?.try_into().ok()?;
    let square = |a: Pos2, b: Pos2, c: Pos2, d: Pos2| a.y == b.y && c.y == d.y && a.x == c.x && b.x == d.x;
    let straight = square(a.pos, b.pos, c.pos, d.pos)
        && a.pos.x < b.pos.x
        && a.pos.y < c.pos.y
        && square(a.uv, b.uv, c.uv, d.uv)
        && a.color == b.color
        && a.color == c.color
        && a.color == d.color;
    straight.then_some((a, d))
}

/// Où la ligne `y` entre dans le triangle et en sort. Chaque côté est toujours calculé dans
/// le même sens : deux triangles qui le partagent trouvent exactement la même valeur.
fn crossing(corners: [Pos2; 3], y: f32) -> Option<(f32, f32)> {
    let (mut left, mut right) = (f32::INFINITY, f32::NEG_INFINITY);
    for i in 0..3 {
        let (mut a, mut b) = (corners[i], corners[(i + 1) % 3]);
        if a.y > b.y {
            std::mem::swap(&mut a, &mut b);
        }
        if a.y <= y && y < b.y {
            let x = a.x + (y - a.y) * (b.x - a.x) / (b.y - a.y);
            left = left.min(x);
            right = right.max(x);
        }
    }
    (left < right).then_some((left, right))
}

/// Couleur et position dans l'image, qui varient régulièrement sur le triangle.
struct Shade {
    from: Pos2,
    /// Rouge, vert, bleu, opacité, u, v : valeur au premier coin, puis pente en x et en y.
    base: [f32; 6],
    dx: [f32; 6],
    dy: [f32; 6],
    low: [f32; 6],
    high: [f32; 6],
}

impl Shade {
    fn new(corners: [Vertex; 3], [a, b, c]: [Pos2; 3], area: f32, texture: &Texture) -> Self {
        let values = corners.map(|corner| {
            let [r, g, b, a] = corner.color.to_array().map(f32::from);
            [r, g, b, a, corner.uv.x * texture.width as f32, corner.uv.y * texture.height as f32]
        });
        let per_value = |f: &dyn Fn(f32, f32, f32) -> f32| {
            std::array::from_fn(|i| f(values[0][i], values[1][i], values[2][i]))
        };
        Self {
            from: a,
            base: values[0],
            dx: per_value(&|p, q, r| ((q - p) * (c.y - a.y) - (r - p) * (b.y - a.y)) / area),
            dy: per_value(&|p, q, r| ((r - p) * (b.x - a.x) - (q - p) * (c.x - a.x)) / area),
            low: per_value(&|p, q, r| p.min(q).min(r)),
            high: per_value(&|p, q, r| p.max(q).max(r)),
        }
    }

    #[inline(always)]
    fn at(&self, x: f32, y: f32) -> (u32, f32, f32) {
        let (x, y) = (x - self.from.x, y - self.from.y);
        // Les triangles très fins amplifient les erreurs d'arrondi : on reste entre les coins.
        let value =
            |i: usize| (self.base[i] + x * self.dx[i] + y * self.dy[i]).max(self.low[i]).min(self.high[i]);
        let byte = |i: usize| (value(i) + 0.5) as u32;
        (byte(3) << 24 | byte(0) << 16 | byte(1) << 8 | byte(2), value(4), value(5))
    }
}
