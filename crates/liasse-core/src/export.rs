//! Enregistrer un document sous un autre format, une autre couleur ou une autre résolution.

use std::io::Cursor;

use anyhow::{Context, Result};
use image::{DynamicImage, GrayImage, ImageFormat, RgbImage};
use tiff::encoder::colortype::{Gray8, RGB8};
use tiff::encoder::{Compression, Rational, TiffEncoder};
use tiff::tags::ResolutionUnit;

use crate::retouch::{self, Op};
use crate::{images, pages};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    #[default]
    Pdf,
    Jpeg,
    Png,
    Tiff,
    Bmp,
}

impl Format {
    /// Celui de ce fichier, s'il en fait partie.
    pub fn of(path: &std::path::Path) -> Self {
        let extension = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        match extension.as_str() {
            "jpg" | "jpeg" => Self::Jpeg,
            "png" => Self::Png,
            "tif" | "tiff" => Self::Tiff,
            "bmp" => Self::Bmp,
            _ => Self::Pdf,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Jpeg => "jpg",
            Self::Png => "png",
            Self::Tiff => "tif",
            Self::Bmp => "bmp",
        }
    }

    /// Un seul fichier contient toutes les pages.
    pub fn holds_pages(self) -> bool {
        matches!(self, Self::Pdf | Self::Tiff)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ink {
    #[default]
    Same,
    Gray,
    BlackAndWhite,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Export {
    pub format: Format,
    pub ink: Ink,
    pub resolution: u32,
    /// De 1 à 100, pour le JPEG.
    pub quality: u8,
}

impl Default for Export {
    fn default() -> Self {
        Self { format: Format::default(), ink: Ink::default(), resolution: 200, quality: 88 }
    }
}

/// Contenu de chaque fichier à écrire. `render` dessine une page par son numéro.
pub fn export(count: usize, export: Export, mut render: impl FnMut(usize) -> Result<RgbImage>) -> Result<Vec<Vec<u8>>> {
    let mut page = |n: usize| -> Result<DynamicImage> {
        let image = render(n)?;
        Ok(match export.ink {
            Ink::Same => image.into(),
            Ink::Gray => image::imageops::grayscale(&image).into(),
            Ink::BlackAndWhite => image::imageops::grayscale(&retouch::apply(image, Op::BlackAndWhite)).into(),
        })
    };
    match export.format {
        Format::Pdf => {
            let parts = (0..count).map(|n| pages::scanned_page(page(n)?, export.resolution)).collect::<Result<Vec<_>>>()?;
            Ok(vec![pages::join(&parts)?])
        }
        Format::Tiff => {
            let mut file = Cursor::new(Vec::new());
            let mut encoder = TiffEncoder::new(&mut file)?.with_compression(Compression::Lzw);
            for n in 0..count {
                write_tiff(&mut encoder, page(n)?, export.resolution)?;
            }
            Ok(vec![file.into_inner()])
        }
        Format::Jpeg => (0..count)
            .map(|n| {
                let mut bytes = Vec::new();
                let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, export.quality.clamp(1, 100));
                page(n)?.write_with_encoder(encoder)?;
                Ok(bytes)
            })
            .collect(),
        Format::Png => (0..count).map(|n| images::to_format(page(n)?, ImageFormat::Png)).collect(),
        Format::Bmp => (0..count).map(|n| images::to_format(page(n)?, ImageFormat::Bmp)).collect(),
    }
}

fn write_tiff(encoder: &mut TiffEncoder<&mut Cursor<Vec<u8>>>, page: DynamicImage, resolution: u32) -> Result<()> {
    let dpi = || Rational { n: resolution, d: 1 };
    let (w, h) = (page.width(), page.height());
    if page.color().has_color() {
        let mut image = encoder.new_image::<RGB8>(w, h)?;
        image.resolution(ResolutionUnit::Inch, dpi());
        image.write_data(&page.into_rgb8())?;
    } else {
        let gray: GrayImage = page.into_luma8();
        let mut image = encoder.new_image::<Gray8>(w, h)?;
        image.resolution(ResolutionUnit::Inch, dpi());
        image.write_data(&gray).context("écriture du TIFF")?;
    }
    Ok(())
}
