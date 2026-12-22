//! Décodage des images, y compris les TIFF de plusieurs pages.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use anyhow::{Context, Result, bail};
use image::{DynamicImage, GrayImage, ImageDecoder, ImageReader, Luma, RgbImage, RgbaImage};
use tiff::ColorType;
use tiff::decoder::{Decoder, DecodingResult, Limits};
use tiff::tags::Tag;

fn is_tiff(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("tif") || e.eq_ignore_ascii_case("tiff"))
}

fn tiff_decoder(path: &Path) -> Result<Decoder<BufReader<File>>> {
    let file = File::open(path).with_context(|| format!("ouverture de {}", path.display()))?;
    let mut limits = Limits::default();
    limits.decoding_buffer_size = 1 << 30;
    Ok(Decoder::new(BufReader::new(file))?.with_limits(limits))
}

pub fn page_count(path: &Path) -> Result<usize> {
    if !is_tiff(path) {
        return Ok(1);
    }
    let mut decoder = tiff_decoder(path)?;
    let mut count = 1;
    while decoder.more_images() {
        decoder.next_image()?;
        count += 1;
    }
    Ok(count)
}

/// Taille affichée de chaque page, en pixels.
pub fn page_sizes(path: &Path) -> Result<Vec<[f32; 2]>> {
    if is_tiff(path) {
        let mut decoder = tiff_decoder(path)?;
        let mut sizes = Vec::new();
        loop {
            let (w, h) = decoder.dimensions()?;
            sizes.push([w as f32, h as f32]);
            if !decoder.more_images() {
                return Ok(sizes);
            }
            decoder.next_image()?;
        }
    }
    let mut decoder = ImageReader::open(path)?.with_guessed_format()?.into_decoder()?;
    let (w, h) = decoder.dimensions();
    let turned = matches!(
        decoder.orientation()?,
        image::metadata::Orientation::Rotate90
            | image::metadata::Orientation::Rotate270
            | image::metadata::Orientation::Rotate90FlipH
            | image::metadata::Orientation::Rotate270FlipH
    );
    Ok(vec![if turned { [h as f32, w as f32] } else { [w as f32, h as f32] }])
}

/// Encode une image, aux réglages habituels de chaque format.
pub fn to_format(image: DynamicImage, format: image::ImageFormat) -> Result<Vec<u8>> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    match format {
        image::ImageFormat::Jpeg => {
            image.into_rgb8().write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 92))?;
        }
        _ => image.write_to(&mut bytes, format)?,
    }
    Ok(bytes.into_inner())
}

/// Décode une page, orientation EXIF appliquée.
pub fn load(path: &Path, page: usize) -> Result<DynamicImage> {
    if is_tiff(path) {
        return load_tiff(path, page);
    }
    let mut decoder = ImageReader::open(path)?.with_guessed_format()?.into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

fn load_tiff(path: &Path, page: usize) -> Result<DynamicImage> {
    let mut decoder = tiff_decoder(path)?;
    decoder.seek_to_image(page)?;
    let (w, h) = decoder.dimensions()?;
    let color = decoder.colortype()?;
    let data = match decoder.read_image()? {
        DecodingResult::U8(data) => data,
        DecodingResult::U16(data) => data.into_iter().map(|v| (v >> 8) as u8).collect(),
        _ => bail!("format d'échantillon TIFF non pris en charge"),
    };
    let short = || anyhow::anyhow!("données TIFF incomplètes");
    let image = match color {
        ColorType::Gray(1) => {
            let stride = w.div_ceil(8) as usize;
            if data.len() < stride * h as usize {
                return Err(short());
            }
            DynamicImage::ImageLuma8(GrayImage::from_fn(w, h, |x, y| {
                let byte = data[y as usize * stride + (x / 8) as usize];
                Luma([if byte >> (7 - x % 8) & 1 == 1 { 255 } else { 0 }])
            }))
        }
        ColorType::Gray(8 | 16) => {
            DynamicImage::ImageLuma8(GrayImage::from_raw(w, h, data).ok_or_else(short)?)
        }
        ColorType::GrayA(8 | 16) => DynamicImage::ImageLumaA8(
            image::GrayAlphaImage::from_raw(w, h, data).ok_or_else(short)?,
        ),
        ColorType::RGB(8 | 16) | ColorType::YCbCr(8) => {
            DynamicImage::ImageRgb8(RgbImage::from_raw(w, h, data).ok_or_else(short)?)
        }
        ColorType::RGBA(8 | 16) => {
            DynamicImage::ImageRgba8(RgbaImage::from_raw(w, h, data).ok_or_else(short)?)
        }
        ColorType::Palette(8) => {
            let map = decoder.get_tag_u16_vec(Tag::ColorMap)?;
            let n = map.len() / 3;
            let rgb: Vec<u8> = data
                .iter()
                .flat_map(|&i| {
                    let i = (i as usize).min(n.saturating_sub(1));
                    [map[i], map[n + i], map[2 * n + i]].map(|v| (v >> 8) as u8)
                })
                .collect();
            DynamicImage::ImageRgb8(RgbImage::from_raw(w, h, rgb).ok_or_else(short)?)
        }
        ColorType::CMYK(8) => {
            let rgb: Vec<u8> = data
                .chunks_exact(4)
                .flat_map(|c| {
                    [c[0], c[1], c[2]]
                        .map(|v| ((255 - v as u32) * (255 - c[3] as u32) / 255) as u8)
                })
                .collect();
            DynamicImage::ImageRgb8(RgbImage::from_raw(w, h, rgb).ok_or_else(short)?)
        }
        other => bail!("couleurs TIFF non prises en charge : {other:?}"),
    };
    Ok(image)
}

/// Réduit une image pour qu'elle tienne dans `max` pixels de côté.
pub fn shrink(image: DynamicImage, max: u32) -> DynamicImage {
    if image.width() <= max && image.height() <= max {
        image
    } else {
        image.thumbnail(max, max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiff::encoder::{TiffEncoder, colortype};

    #[test]
    fn reads_every_page_of_a_tiff() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fax.tif");
        let mut encoder = TiffEncoder::new(File::create(&path).unwrap()).unwrap();
        for shade in [10u8, 200] {
            encoder
                .write_image::<colortype::Gray8>(4, 2, &[shade; 8])
                .unwrap();
        }
        assert_eq!(page_count(&path).unwrap(), 2);
        assert_eq!(page_sizes(&path).unwrap(), vec![[4.0, 2.0]; 2]);
        assert_eq!(load(&path, 0).unwrap().to_luma8().get_pixel(0, 0)[0], 10);
        assert_eq!(load(&path, 1).unwrap().to_luma8().get_pixel(3, 1)[0], 200);
    }
}
