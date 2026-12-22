//! Retouche d'une page numérisée : redresser, nettoyer, éclaircir, recadrer.
//!
//! Tout se calcule sur les pixels, sans connaître la résolution : les tailles sont
//! données en part de la largeur, qu'on suppose celle d'une feuille.

use image::imageops::{self, FilterType};
use image::{GrayImage, Rgb, RgbImage};

use crate::geom::Rect;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    /// Remet le texte à l'horizontale.
    Straighten,
    /// Tourne de quelques degrés, sens horaire.
    Turn(f32),
    /// Quarts de tour, sens horaire. Pour une image : un PDF note sa rotation à part.
    Quarter(u8),
    /// Blanchit le noir laissé au bord par le scanner.
    CleanEdges,
    /// Rebouche les trous de perforation.
    FillHoles,
    /// Retire les points isolés.
    Despeckle,
    /// Retire les marges vides.
    TrimMargins,
    /// Fond blanc et texte noir, sans rien régler.
    Enhance,
    Adjust(Adjust),
    Sharpen,
    Gray,
    BlackAndWhite,
    Invert,
    /// Zones de 0 à 1, à l'endroit.
    Crop(Rect),
    EraseInside(Rect),
    EraseOutside(Rect),
    /// Part de la taille d'origine.
    Resize(f32),
}

/// Chaque réglage va de -100 à 100 ; 0 ne change rien.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Adjust {
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub gamma: f32,
    /// Ce qui est plus sombre devient noir, de 0 à 255.
    pub black: u8,
    /// Ce qui est plus clair devient blanc, compté depuis 255.
    pub white: u8,
}

const WHITE: Rgb<u8> = Rgb([255; 3]);
/// Plus grande inclinaison corrigée. Au-delà, la feuille est de travers exprès.
const MAX_SKEW: f32 = 7.0;

pub fn apply(image: RgbImage, op: Op) -> RgbImage {
    match op {
        Op::Straighten => {
            let angle = skew(&image);
            if angle.abs() < 0.1 { image } else { turn(&image, -angle) }
        }
        Op::Turn(degrees) => turn(&image, degrees),
        Op::Quarter(turns) => match turns % 4 {
            1 => imageops::rotate90(&image),
            2 => imageops::rotate180(&image),
            3 => imageops::rotate270(&image),
            _ => image,
        },
        Op::CleanEdges => clean_edges(image),
        Op::FillHoles => fill_holes(image),
        Op::Despeckle => despeckle(image),
        Op::TrimMargins => match margins(&image) {
            Some(area) => apply(image, Op::Crop(area)),
            None => image,
        },
        Op::Enhance => enhance(image),
        Op::Adjust(adjust) => adjusted(image, adjust),
        Op::Sharpen => imageops::unsharpen(&image, 1.2, 2),
        Op::Gray => map(image, |p| [luma(p); 3]),
        Op::BlackAndWhite => {
            let level = otsu(&imageops::grayscale(&image));
            map(image, |p| [if luma(p) > level { 255 } else { 0 }; 3])
        }
        Op::Invert => map(image, |p| p.map(|v| 255 - v)),
        Op::Crop(area) => {
            let [x, y, w, h] = pixels(&image, area);
            imageops::crop_imm(&image, x, y, w, h).to_image()
        }
        Op::EraseInside(area) => erase(image, area, true),
        Op::EraseOutside(area) => erase(image, area, false),
        Op::Resize(factor) => {
            let side = |v: u32| ((v as f32 * factor).round() as u32).clamp(1, 20_000);
            imageops::resize(&image, side(image.width()), side(image.height()), FilterType::Triangle)
        }
    }
}

/// Une page sans rien d'écrit. Les bords ne comptent pas : le scanner y laisse des traces.
pub fn is_blank(image: &RgbImage) -> bool {
    let small = reduced(image, 600);
    let (w, h) = small.dimensions();
    let (mx, my) = (w / 25, h / 25);
    let inside = || small.enumerate_pixels().filter(move |(x, y, _)| *x >= mx && *x < w - mx && *y >= my && *y < h - my);
    let mut counts = [0u32; 256];
    inside().for_each(|(_, _, p)| counts[p.0[0] as usize] += 1);
    let total: u32 = counts.iter().sum();
    if total == 0 {
        return true;
    }
    let paper = percentile(&counts, 0.5);
    let ink = inside().filter(|(_, _, p)| (p.0[0] as i32) < paper as i32 - 40).count();
    // Le verso d'une feuille imprimée se devine à travers le papier : jamais aussi foncé.
    ink as f32 / (total as f32) < 0.000_4
}

fn luma([r, g, b]: [u8; 3]) -> u8 {
    ((r as u32 * 299 + g as u32 * 587 + b as u32 * 114 + 500) / 1000) as u8
}

fn map(mut image: RgbImage, change: impl Fn([u8; 3]) -> [u8; 3]) -> RgbImage {
    for p in image.pixels_mut() {
        p.0 = change(p.0);
    }
    image
}

fn reduced(image: &RgbImage, width: u32) -> GrayImage {
    let gray = imageops::grayscale(image);
    if gray.width() <= width {
        return gray;
    }
    let height = (gray.height() as u64 * width as u64 / gray.width() as u64).max(1) as u32;
    imageops::thumbnail(&gray, width, height)
}

fn pixels(image: &RgbImage, area: Rect) -> [u32; 4] {
    let (w, h) = (image.width() as f32, image.height() as f32);
    let at = |v: f32, side: f32| (v.clamp(0.0, 1.0) * side).round() as u32;
    let (x0, y0) = (at(area.x0, w).min(image.width() - 1), at(area.y0, h).min(image.height() - 1));
    [x0, y0, at(area.x1, w).saturating_sub(x0).max(1), at(area.y1, h).saturating_sub(y0).max(1)]
}

fn erase(mut image: RgbImage, area: Rect, inside: bool) -> RgbImage {
    let [x0, y0, w, h] = pixels(&image, area);
    let paper = paper(&image);
    for (x, y, p) in image.enumerate_pixels_mut() {
        if ((x0..x0 + w).contains(&x) && (y0..y0 + h).contains(&y)) == inside {
            *p = paper;
        }
    }
    image
}

/// Couleur la plus courante parmi les claires : celle du papier.
fn paper(image: &RgbImage) -> Rgb<u8> {
    let mut counts = [[0u32; 256]; 3];
    for p in image.pixels().step_by(7).filter(|p| luma(p.0) > 150) {
        for (count, v) in counts.iter_mut().zip(p.0) {
            count[v as usize] += 1;
        }
    }
    if counts[0].iter().all(|&n| n == 0) {
        return WHITE;
    }
    Rgb(counts.map(|c| percentile(&c, 0.5)))
}

fn percentile(counts: &[u32; 256], part: f32) -> u8 {
    let target = (counts.iter().map(|&n| n as u64).sum::<u64>() as f64 * part as f64) as u64;
    let mut sum = 0;
    counts.iter().position(|&n| (sum += n as u64, sum > target).1).unwrap_or(255) as u8
}

/// Seuil qui sépare au mieux l'encre du papier (méthode d'Otsu).
fn otsu(gray: &GrayImage) -> u8 {
    let mut counts = [0f64; 256];
    gray.pixels().for_each(|p| counts[p.0[0] as usize] += 1.0);
    let total: f64 = counts.iter().sum();
    let sum: f64 = counts.iter().enumerate().map(|(v, n)| v as f64 * n).sum();
    let (mut below, mut sum_below, mut best, mut level) = (0.0, 0.0, 0.0, 128);
    for (v, n) in counts.iter().enumerate() {
        below += n;
        sum_below += v as f64 * n;
        if below == 0.0 || below == total {
            continue;
        }
        let gap = sum_below / below - (sum - sum_below) / (total - below);
        let score = below * (total - below) * gap * gap;
        if score > best {
            (best, level) = (score, v as u8);
        }
    }
    level
}

/// Inclinaison du texte, en degrés, sens horaire. Au bon angle, les lignes d'encre et les
/// interlignes se distinguent le mieux.
pub fn skew(image: &RgbImage) -> f32 {
    let small = reduced(image, 900);
    let (w, h) = small.dimensions();
    let level = otsu(&small).min(200);
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    let (mx, my) = (w / 20, h / 20);
    let ink: Vec<[f32; 2]> = small
        .enumerate_pixels()
        .filter(|(x, y, p)| p.0[0] <= level && *x > mx && *x < w - mx && *y > my && *y < h - my)
        .map(|(x, y, _)| [x as f32 - cx, y as f32 - cy])
        .collect();
    // Une photo, ou presque rien d'écrit : aucune ligne à suivre.
    if ink.len() < 200 || ink.len() > (w * h / 3) as usize {
        return 0.0;
    }
    let mut rows = vec![0f32; (w + h) as usize * 2];
    let middle = (w + h) as f32;
    let mut score = |degrees: f32| {
        rows.fill(0.0);
        let (sin, cos) = degrees.to_radians().sin_cos();
        for [x, y] in &ink {
            rows[(y * cos - x * sin + middle) as usize] += 1.0;
        }
        rows.windows(2).map(|r| (r[1] - r[0]) * (r[1] - r[0])).sum::<f32>()
    };
    let flat = score(0.0);
    let mut best = (flat, 0.0);
    for (around, reach, step) in [(None, MAX_SKEW, 0.5), (Some(()), 0.5, 0.1)] {
        let center = around.map_or(0.0, |()| best.1);
        let count = (reach / step) as i32;
        for i in -count..=count {
            let angle = center + i as f32 * step;
            let value = score(angle);
            if value > best.0 {
                best = (value, angle);
            }
        }
    }
    // Un gain léger peut venir du hasard : ne pas incliner une page droite.
    if best.0 > flat * 1.1 { best.1 } else { 0.0 }
}

/// Tourne en gardant la taille de la feuille.
fn turn(image: &RgbImage, degrees: f32) -> RgbImage {
    let (w, h) = image.dimensions();
    let (sin, cos) = degrees.to_radians().sin_cos();
    let (cx, cy) = ((w as f32 - 1.0) / 2.0, (h as f32 - 1.0) / 2.0);
    let fill = paper(image);
    RgbImage::from_fn(w, h, |x, y| {
        let (dx, dy) = (x as f32 - cx, y as f32 - cy);
        let (sx, sy) = (dx * cos + dy * sin + cx, dy * cos - dx * sin + cy);
        imageops::interpolate_bilinear(image, sx, sy).unwrap_or(fill)
    })
}

/// Groupes de points d'encre qui se touchent : liste des points de chacun.
fn blobs(ink: &[bool], width: usize, mut start: impl FnMut(usize) -> bool, mut each: impl FnMut(&[usize])) {
    let mut seen = vec![false; ink.len()];
    let mut group = Vec::new();
    for first in 0..ink.len() {
        if !ink[first] || seen[first] || !start(first) {
            continue;
        }
        seen[first] = true;
        group.clear();
        group.push(first);
        let mut next = 0;
        while next < group.len() {
            let at = group[next];
            next += 1;
            let x = at % width;
            let sides = [
                (x > 0).then(|| at - 1),
                (x + 1 < width).then_some(at + 1),
                at.checked_sub(width),
                Some(at + width).filter(|&i| i < ink.len()),
            ];
            for i in sides.into_iter().flatten() {
                if ink[i] && !seen[i] {
                    seen[i] = true;
                    group.push(i);
                }
            }
        }
        each(&group);
    }
}

/// Points du bord, et tout le noir qui les touche, sans dépasser un dixième de la page.
fn clean_edges(mut image: RgbImage) -> RgbImage {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let (reach_x, reach_y) = (w / 10, h / 10);
    let fill = paper(&image);
    let ink: Vec<bool> = image
        .pixels()
        .enumerate()
        .map(|(i, p)| {
            let (x, y) = (i % w, i / w);
            let near = x < reach_x || x >= w - reach_x || y < reach_y || y >= h - reach_y;
            near && luma(p.0) < 110
        })
        .collect();
    let mut gone = Vec::new();
    let border = |i: usize| {
        let (x, y) = (i % w, i / w);
        x == 0 || y == 0 || x == w - 1 || y == h - 1
    };
    blobs(&ink, w, border, |group| gone.extend_from_slice(group));
    // Le liseré gris autour du noir part avec lui.
    let around = (w / 500).max(1) as i64;
    for i in gone {
        let (x, y) = ((i % w) as i64, (i / w) as i64);
        for (dx, dy) in [(0, 0), (around, 0), (-around, 0), (0, around), (0, -around)] {
            let (x, y) = (x + dx, y + dy);
            if (0..w as i64).contains(&x) && (0..h as i64).contains(&y) {
                image.put_pixel(x as u32, y as u32, fill);
            }
        }
    }
    image
}

/// Un trou mesure de 4 à 9 mm sur une feuille de 210 mm, près d'un bord, rond et sombre.
fn fill_holes(mut image: RgbImage) -> RgbImage {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let sheet = w.min(h) as f32 / 210.0;
    let margin = (sheet * 22.0) as usize;
    let fill = paper(&image);
    let ink: Vec<bool> = image
        .pixels()
        .enumerate()
        .map(|(i, p)| {
            let (x, y) = (i % w, i / w);
            (x < margin || x >= w - margin || y < margin || y >= h - margin) && luma(p.0) < 130
        })
        .collect();
    let mut holes = Vec::new();
    blobs(&ink, w, |_| true, |group| {
        let (mut x0, mut x1, mut y0, mut y1) = (w, 0, h, 0);
        for i in group {
            let (x, y) = (i % w, i / w);
            (x0, x1, y0, y1) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y));
        }
        let (bw, bh) = ((x1 - x0 + 1) as f32, (y1 - y0 + 1) as f32);
        let size = 4.0 * sheet..9.0 * sheet;
        // Un disque remplit 79 % de son carré ; une lettre ou un cadre, bien moins.
        let full = group.len() as f32 / (bw * bh);
        if size.contains(&bw) && size.contains(&bh) && (bw / bh - 1.0).abs() < 0.2 && (0.7..0.88).contains(&full) {
            holes.push([x0, y0, x1, y1]);
        }
    });
    let ring = sheet.ceil() as usize;
    for [x0, y0, x1, y1] in holes {
        for y in y0.saturating_sub(ring)..=(y1 + ring).min(h - 1) {
            for x in x0.saturating_sub(ring)..=(x1 + ring).min(w - 1) {
                image.put_pixel(x as u32, y as u32, fill);
            }
        }
    }
    image
}

/// Un point plus petit qu'un tiers de millimètre et loin de tout n'est pas de l'écriture :
/// celui d'un i ou la virgule ont toujours une lettre à côté.
fn despeckle(mut image: RgbImage) -> RgbImage {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let unit = (w.min(h) as f32 / 210.0).max(1.0);
    let largest = (unit * unit * 0.12).max(1.0) as usize;
    let gray = imageops::grayscale(&image);
    let fill = paper(&image);
    let level = (luma(fill.0) as i32 - 60).clamp(60, 200) as u8;
    let ink: Vec<bool> = gray.pixels().map(|p| p.0[0] < level).collect();
    let mut specks = Vec::new();
    blobs(&ink, w, |_| true, |group| {
        if group.len() <= largest {
            specks.push(group.to_vec());
        }
    });
    let around = (unit * 1.2) as usize + 1;
    for speck in specks {
        let own: std::collections::HashSet<usize> = speck.iter().copied().collect();
        let (x, y) = (speck[0] % w, speck[0] / w);
        let mut rows = y.saturating_sub(around)..=(y + around).min(h - 1);
        let near = rows.any(|y| {
            (x.saturating_sub(around)..=(x + around).min(w - 1)).any(|x| ink[y * w + x] && !own.contains(&(y * w + x)))
        });
        if near {
            continue;
        }
        for i in speck {
            let (x, y) = ((i % w) as u32, (i / w) as u32);
            for y in y.saturating_sub(1)..=(y + 1).min(h as u32 - 1) {
                for x in x.saturating_sub(1)..=(x + 1).min(w as u32 - 1) {
                    image.put_pixel(x, y, fill);
                }
            }
        }
    }
    image
}

/// Partie de la page qui n'est pas une marge vide.
pub fn margins(image: &RgbImage) -> Option<Rect> {
    let small = reduced(image, 800);
    let (w, h) = small.dimensions();
    let level = luma(paper(image).0) as i32 - 40;
    let (mut x0, mut x1, mut y0, mut y1) = (w, 0, h, 0);
    for (x, y, p) in small.enumerate_pixels() {
        if (p.0[0] as i32) < level {
            (x0, x1, y0, y1) = (x0.min(x), x1.max(x + 1), y0.min(y), y1.max(y + 1));
        }
    }
    if x0 >= x1 {
        return None;
    }
    let margin = (w / 40) as f32;
    let (w, h) = (w as f32, h as f32);
    Some(Rect {
        x0: (x0 as f32 - margin).max(0.0) / w,
        y0: (y0 as f32 - margin).max(0.0) / h,
        x1: (x1 as f32 + margin).min(w) / w,
        y1: (y1 as f32 + margin).min(h) / h,
    })
}

/// Amène la couleur du papier au blanc et la plus foncée au noir, canal par canal : un
/// papier jauni redevient blanc.
fn enhance(image: RgbImage) -> RgbImage {
    let mut counts = [[0u32; 256]; 3];
    for p in image.pixels() {
        for (count, v) in counts.iter_mut().zip(p.0) {
            count[v as usize] += 1;
        }
    }
    let paper = paper(&image).0;
    let tables: Vec<[u8; 256]> = counts
        .iter()
        .zip(paper)
        .map(|(count, paper)| {
            let high = (paper as f32 - 8.0).max(40.0);
            // Sur une page presque vide, le plus foncé est encore du papier.
            let low = (percentile(count, 0.004) as f32).min(high * 0.6);
            std::array::from_fn(|v| ((v as f32 - low) / (high - low) * 255.0).clamp(0.0, 255.0) as u8)
        })
        .collect();
    map(image, |[r, g, b]| [tables[0][r as usize], tables[1][g as usize], tables[2][b as usize]])
}

fn adjusted(image: RgbImage, a: Adjust) -> RgbImage {
    let (low, high) = (a.black as f32, (255.0 - a.white as f32).max(a.black as f32 + 1.0));
    // De 1/3 à 3 : la même marge des deux côtés du milieu.
    let factor = |v: f32| 3f32.powf(v.clamp(-100.0, 100.0) / 100.0);
    let (contrast, gamma) = (factor(a.contrast), factor(-a.gamma));
    let table: [u8; 256] = std::array::from_fn(|v| {
        let v = ((v as f32 - low) / (high - low)).clamp(0.0, 1.0).powf(gamma);
        let v = (v - 0.5) * contrast + 0.5 + a.brightness / 200.0;
        (v * 255.0).round().clamp(0.0, 255.0) as u8
    });
    let color = 1.0 + a.saturation.clamp(-100.0, 100.0) / 100.0;
    map(image, |p| {
        let p = p.map(|v| table[v as usize]);
        if color == 1.0 {
            return p;
        }
        let gray = luma(p) as f32;
        p.map(|v| (gray + (v as f32 - gray) * color).round().clamp(0.0, 255.0) as u8)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feuille de 840 × 1188 points avec des lignes de « mots ».
    fn page() -> RgbImage {
        let mut page = RgbImage::from_pixel(840, 1188, Rgb([250, 248, 240]));
        for line in 0..28 {
            for word in 0..9 {
                let (x, y) = (110 + word * 70, 150 + line * 32);
                block(&mut page, x, y, 40 + (word * line) % 20, 9, 30);
            }
        }
        page
    }

    fn block(image: &mut RgbImage, x: u32, y: u32, w: u32, h: u32, color: u8) {
        for y in y..y + h {
            for x in x..x + w {
                image.put_pixel(x, y, Rgb([color; 3]));
            }
        }
    }

    fn dark(image: &RgbImage) -> usize {
        image.pixels().filter(|p| luma(p.0) < 110).count()
    }

    #[test]
    fn a_tilted_page_is_straightened() {
        assert_eq!(skew(&page()), 0.0);
        for angle in [-4.0, -1.3, 0.6, 5.5] {
            let tilted = turn(&page(), angle);
            assert!((skew(&tilted) - angle).abs() < 0.16, "{angle} : {}", skew(&tilted));
            assert!(skew(&apply(tilted, Op::Straighten)).abs() < 0.2);
        }
    }

    #[test]
    fn scanner_marks_go_and_the_text_stays() {
        let clean = page();
        let mut dirty = page();
        block(&mut dirty, 0, 0, 25, 1188, 5);
        block(&mut dirty, 0, 1170, 840, 18, 5);
        assert_eq!(dark(&apply(dirty, Op::CleanEdges)), dark(&clean));

        let mut holes = page();
        for cy in [430i32, 750] {
            for (x, y, p) in holes.enumerate_pixels_mut() {
                if (x as i32 - 45).pow(2) + (y as i32 - cy).pow(2) <= 12 * 12 {
                    *p = Rgb([20; 3]);
                }
            }
        }
        assert_eq!(dark(&apply(holes, Op::FillHoles)), dark(&clean));

        let mut dusty = page();
        for i in 0..40 {
            dusty.put_pixel(20 + i * 20, 60 + (i * 7) % 30, Rgb([40; 3]));
        }
        // Le point d'un i, tout près d'une lettre, reste.
        dusty.put_pixel(120, 146, Rgb([40; 3]));
        assert_eq!(dark(&apply(dusty, Op::Despeckle)), dark(&clean) + 1);
    }

    #[test]
    fn blank_pages_are_recognized() {
        let paper = RgbImage::from_fn(840, 1188, |x, y| Rgb([236 + ((x * 7 + y * 13) % 11) as u8; 3]));
        assert!(is_blank(&paper));
        assert!(!is_blank(&page()));
        // Une seule ligne courte suffit à garder la page.
        let mut signed = paper.clone();
        block(&mut signed, 500, 900, 60, 8, 40);
        assert!(!is_blank(&signed));
        // Traces du scanner au bord.
        let mut edge = paper;
        block(&mut edge, 0, 0, 12, 1188, 10);
        assert!(is_blank(&edge));
    }

    #[test]
    fn colors_change_as_asked() {
        let white = apply(page(), Op::Enhance);
        assert_eq!(white.get_pixel(5, 5), &WHITE);
        assert!(white.get_pixel(115, 154).0[0] < 10);
        assert_eq!(apply(page(), Op::Adjust(Adjust::default())), page());
        let two = apply(page(), Op::BlackAndWhite);
        assert!(two.pixels().all(|p| p.0 == [0; 3] || p.0 == [255; 3]));
        assert_eq!(dark(&two), dark(&page()));
        let lighter = apply(page(), Op::Adjust(Adjust { brightness: 40.0, ..Default::default() }));
        assert_eq!(lighter.get_pixel(115, 154).0[0], 81);
    }

    #[test]
    fn areas_are_cut_and_erased() {
        let half = Rect { x0: 0.0, y0: 0.0, x1: 0.5, y1: 1.0 };
        assert_eq!(apply(page(), Op::Crop(half)).dimensions(), (420, 1188));
        let (inside, outside) = (apply(page(), Op::EraseInside(half)), apply(page(), Op::EraseOutside(half)));
        assert_eq!(dark(&inside) + dark(&outside), dark(&page()));
        assert_eq!(apply(page(), Op::Resize(0.5)).dimensions(), (420, 594));
        let trimmed = apply(page(), Op::TrimMargins);
        assert!(trimmed.width() < 680 && trimmed.height() < 960);
        assert_eq!(dark(&trimmed), dark(&page()));
    }
}
