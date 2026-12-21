use egui::epaint::{ImageDelta, Mesh, WHITE_UV};
use egui::{Color32, ColorImage, Pos2, Rect, Shape, TextureOptions, pos2, vec2};

use super::*;

const SIDE: usize = 64;

/// Dessine des maillages tels quels, sans passer par egui.
fn draw(painter: &mut Painter, meshes: Vec<Mesh>, textures: &TexturesDelta) -> Vec<u32> {
    let clip_rect = Rect::from_min_size(Pos2::ZERO, vec2(SIDE as f32, SIDE as f32));
    let shapes = meshes.iter().map(|m| ClippedShape::new(clip_rect, Shape::mesh(m.clone()))).collect();
    let mut pixels = vec![0; SIDE * SIDE];
    let target = Target { pixels: &mut pixels, width: SIDE, height: SIDE, kept: false };
    painter.paint(target, shapes, textures, 1.0, |_| {
        let primitive = |mesh| ClippedPrimitive { clip_rect, primitive: Primitive::Mesh(mesh) };
        meshes.into_iter().map(primitive).collect()
    });
    pixels
}

fn texture(image: ColorImage) -> TexturesDelta {
    let mut delta = TexturesDelta::default();
    delta.push(TextureId::default(), ImageDelta::full(image, TextureOptions::LINEAR));
    delta
}

#[test]
fn neighbouring_triangles_leave_no_gap_and_no_overlap() {
    let mut fan = Mesh::default();
    let color = Color32::from_rgba_premultiplied(100, 0, 0, 128);
    fan.colored_vertex(pos2(31.3, 30.7), color);
    // Un tour complet autour d'un point : chaque côté est partagé par deux triangles.
    for i in 0..=17 {
        let angle = i as f32 / 17.0 * std::f32::consts::TAU;
        fan.colored_vertex(pos2(31.3 + 25.0 * angle.cos(), 30.7 + 25.0 * angle.sin()), color);
    }
    for i in 1..=17 {
        fan.add_triangle(0, i, i + 1);
    }
    let mut delta = texture(ColorImage::filled([1, 1], Color32::WHITE));
    let pixels = draw(&mut Painter::default(), vec![fan], &delta);
    delta.clear();
    assert!(pixels.iter().all(|&p| p & 0xFF_FFFF == 0 || p & 0xFF_FFFF == 100 << 16));
    for y in 20..42 {
        for x in 20..42 {
            assert_eq!(pixels[y * SIDE + x] & 0xFF_FFFF, 100 << 16, "{x}, {y}");
        }
    }
}

#[test]
fn an_image_at_its_own_size_is_copied_exactly() {
    let colors: Vec<_> = (0..SIDE * SIDE).map(|i| Color32::from_rgb(i as u8, (i / 7) as u8, (i / 31) as u8)).collect();
    let mut delta = texture(ColorImage::new([SIDE, SIDE], colors.clone()));
    let mut mesh = Mesh::default();
    let whole = Rect::from_min_size(Pos2::ZERO, vec2(SIDE as f32, SIDE as f32));
    mesh.add_rect_with_uv(whole, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    let pixels = draw(&mut Painter::default(), vec![mesh], &delta);
    delta.clear();
    for (pixel, color) in pixels.iter().zip(colors) {
        assert_eq!(pixel & 0xFF_FFFF, crate::pixels::pack(color) & 0xFF_FFFF);
    }
}

#[test]
fn transparent_colors_blend_with_what_is_below() {
    let rect = Rect::from_min_size(Pos2::ZERO, vec2(8.0, 8.0));
    let mesh = |color| {
        let mut mesh = Mesh::default();
        mesh.add_rect_with_uv(rect, Rect::from_min_max(WHITE_UV, WHITE_UV), color);
        mesh
    };
    let mut delta = texture(ColorImage::filled([1, 1], Color32::WHITE));
    let layers = vec![mesh(Color32::from_rgb(200, 100, 0)), mesh(Color32::from_black_alpha(127))];
    let pixels = draw(&mut Painter::default(), layers, &delta);
    delta.clear();
    assert_eq!(pixels[0] & 0xFF_FFFF, 0x64_3200);
    assert_eq!(pixels[9], 0);
}
