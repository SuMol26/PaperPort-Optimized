//! Compare deux images successives, forme par forme, pour trouver les zones à redessiner.

use std::sync::Arc;

use egui::Shape;
use egui::epaint::ClippedShape;

use crate::pixels::Area;

/// Débord possible autour d'une forme : bords adoucis, lettres qui dépassent un peu.
const MARGIN: f32 = 3.0;
/// Jusqu'où chercher, dans l'autre image, une forme qui a changé de rang.
const REACH: usize = 64;
const MOST: usize = 6;

/// Pixels qu'une forme peut toucher.
pub fn bounds(shape: &ClippedShape, scale: f32, whole: Area) -> Area {
    let rect = shape.transform_after_tessellation * shape.shape.visual_bounding_rect();
    if !(rect.min.x <= rect.max.x && rect.min.y <= rect.max.y) {
        return Area { left: 0, top: 0, right: 0, bottom: 0 };
    }
    let around = Area {
        left: (rect.min.x * scale - MARGIN).floor() as i32,
        top: (rect.min.y * scale - MARGIN).floor() as i32,
        right: (rect.max.x * scale + MARGIN).ceil() as i32,
        bottom: (rect.max.y * scale + MARGIN).ceil() as i32,
    };
    around.and(Area::rounded(shape.clip_rect, scale)).and(whole)
}

fn same_shape(a: &Shape, b: &Shape) -> bool {
    match (a, b) {
        // Les textes sont gardés d'une image à l'autre : inutile d'en comparer les lettres.
        (Shape::Text(a), Shape::Text(b)) if Arc::ptr_eq(&a.galley, &b.galley) => {
            a.pos == b.pos
                && a.underline == b.underline
                && a.fallback_color == b.fallback_color
                && a.override_text_color == b.override_text_color
                && a.opacity_factor == b.opacity_factor
                && a.angle == b.angle
        }
        (Shape::Mesh(a), Shape::Mesh(b)) if Arc::ptr_eq(a, b) => true,
        (Shape::Vec(a), Shape::Vec(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_shape(a, b)),
        _ => a == b,
    }
}

fn same(a: &ClippedShape, b: &ClippedShape) -> bool {
    a.clip_rect == b.clip_rect
        && a.transform_after_tessellation == b.transform_after_tessellation
        && same_shape(&a.shape, &b.shape)
}

/// Apparie les formes identiques en gardant leur ordre ; tout le reste est à redessiner.
pub fn changed_areas(old: &[ClippedShape], new: &[ClippedShape], scale: f32, whole: Area) -> Vec<Area> {
    let mut areas = Vec::new();
    let mut mark = |shapes: &[ClippedShape]| {
        areas.extend(shapes.iter().map(|s| bounds(s, scale, whole)).filter(|a| !a.is_empty()));
    };
    let (mut i, mut j) = (0, 0);
    while i < old.len() && j < new.len() {
        if same(&old[i], &new[j]) {
            (i, j) = (i + 1, j + 1);
            continue;
        }
        let added = new[j..].iter().take(REACH).position(|s| same(&old[i], s));
        let removed = old[i..].iter().take(REACH).position(|s| same(s, &new[j]));
        let (skip_old, skip_new) = match (added, removed) {
            (Some(a), Some(r)) if a <= r => (0, a),
            (Some(a), None) => (0, a),
            (_, Some(r)) => (r, 0),
            (None, None) => (1, 1),
        };
        mark(&old[i..i + skip_old]);
        mark(&new[j..j + skip_new]);
        (i, j) = (i + skip_old, j + skip_new);
    }
    mark(&old[i..]);
    mark(&new[j..]);
    merge(areas, whole)
}

/// Peu de zones, qui ne se recouvrent jamais : une même forme y serait dessinée deux fois.
fn merge(areas: Vec<Area>, whole: Area) -> Vec<Area> {
    let mut merged: Vec<Area> = Vec::new();
    for mut area in areas {
        while let Some(i) = merged.iter().position(|m| m.touches(area)) {
            area = area.or(merged.swap_remove(i));
        }
        merged.push(area);
        while merged.len() > MOST {
            let last = merged.pop().unwrap_or(whole);
            let nearest = (0..merged.len())
                .min_by_key(|&i| merged[i].or(last).size() - merged[i].size())
                .unwrap_or(0);
            let mut joined = merged.swap_remove(nearest).or(last);
            while let Some(i) = merged.iter().position(|m| m.touches(joined)) {
                joined = joined.or(merged.swap_remove(i));
            }
            merged.push(joined);
        }
    }
    if merged.iter().map(|a| a.size()).sum::<i64>() * 4 > whole.size() * 3 { vec![whole] } else { merged }
}
