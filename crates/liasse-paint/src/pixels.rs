//! Zones de pixels et mélange des couleurs, sur des entiers `0xAARRGGBB` prémultipliés.

use egui::{Color32, Rect};

/// Rectangle de pixels ; `right` et `bottom` sont exclus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Area {
    pub fn is_empty(self) -> bool {
        self.left >= self.right || self.top >= self.bottom
    }

    pub fn and(self, other: Self) -> Self {
        Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }

    pub fn or(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    pub fn touches(self, other: Self) -> bool {
        !self.and(other).is_empty()
    }

    pub fn size(self) -> i64 {
        if self.is_empty() { 0 } else { (self.right - self.left) as i64 * (self.bottom - self.top) as i64 }
    }

    /// Même arrondi que les moteurs graphiques d'egui, pour les zones de découpe.
    pub fn rounded(rect: Rect, scale: f32) -> Self {
        let round = |v: f32| (v * scale).round() as i32;
        Self { left: round(rect.min.x), top: round(rect.min.y), right: round(rect.max.x), bottom: round(rect.max.y) }
    }
}

const LOW: u32 = 0x00FF_00FF;

pub fn pack(color: Color32) -> u32 {
    let [r, g, b, a] = color.to_array();
    u32::from_be_bytes([a, r, g, b])
}

/// Multiplie les quatre composantes par `factor / 255`.
#[inline(always)]
pub fn scale(color: u32, factor: u32) -> u32 {
    let one = |pair: u32| {
        let product = pair * factor + 0x0080_0080;
        product + ((product >> 8) & LOW)
    };
    ((one(color & LOW) >> 8) & LOW) | (one((color >> 8) & LOW) & !LOW)
}

/// Pose `source` sur `below`, sans dépasser le blanc.
#[inline(always)]
pub fn over(source: u32, below: u32) -> u32 {
    let below = scale(below, 255 - (source >> 24));
    let one = |a: u32, b: u32| {
        let sum = (a & LOW) + (b & LOW);
        let full = (sum >> 8) & 0x0001_0001;
        (sum | (full * 0xFF)) & LOW
    };
    one(source, below) | (one(source >> 8, below >> 8) << 8)
}

/// Produit de deux couleurs, composante par composante.
#[inline(always)]
pub fn tinted(color: u32, tint: u32) -> u32 {
    let one = |shift: u32| {
        let product = ((color >> shift) & 0xFF) * ((tint >> shift) & 0xFF) + 0x80;
        ((product + (product >> 8)) >> 8) << shift
    };
    one(0) | one(8) | one(16) | one(24)
}

/// Mélange deux couleurs ; `t` va de 0 à 256.
#[inline(always)]
pub fn mix(a: u32, b: u32, t: u32) -> u32 {
    let one = |a: u32, b: u32| (((a & LOW) * (256 - t) + (b & LOW) * t + 0x0080_0080) >> 8) & LOW;
    one(a, b) | (one(a >> 8, b >> 8) << 8)
}
