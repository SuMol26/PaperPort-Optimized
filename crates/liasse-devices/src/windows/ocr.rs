//! Lecture du texte d'une image par la reconnaissance optique fournie avec Windows.
//!
//! Tout reste sur l'ordinateur : aucune page n'est envoyée ailleurs.

use anyhow::{Context, Result, ensure};
use image::RgbImage;
use image::imageops::{FilterType, resize};
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};

use crate::Word;

pub struct Reader {
    // Libéré avant `_runtime`, dans l'ordre de déclaration.
    engine: OcrEngine,
    largest: u32,
    _runtime: Runtime,
}

struct Runtime;

impl Runtime {
    fn start() -> Result<Self> {
        // SAFETY : chaque initialisation réussie est suivie d'une libération, dans `drop`.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }?;
        Ok(Self)
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // SAFETY : répond à l'initialisation réussie de `start`, sur le même fil.
        unsafe { RoUninitialize() };
    }
}

impl Reader {
    /// Dans la langue de Windows. À garder sur le fil qui l'a ouvert.
    pub fn open() -> Result<Self> {
        let runtime = Runtime::start()?;
        let engine = OcrEngine::TryCreateFromUserProfileLanguages()
            .context("Windows n'a pas la reconnaissance de texte pour votre langue.")?;
        Ok(Self { engine, largest: OcrEngine::MaxImageDimension()?, _runtime: runtime })
    }

    pub fn language(&self) -> Result<String> {
        Ok(self.engine.RecognizerLanguage()?.LanguageTag()?.to_string())
    }

    pub fn read(&self, image: &RgbImage) -> Result<Vec<Word>> {
        let side = image.width().max(image.height());
        ensure!(side > 0, "image vide");
        let smaller;
        let image = if side > self.largest {
            let fit = |v: u32| (v as u64 * self.largest as u64 / side as u64).max(1) as u32;
            smaller = resize(image, fit(image.width()), fit(image.height()), FilterType::Triangle);
            &smaller
        } else {
            image
        };
        let (width, height) = image.dimensions();
        let bytes: Vec<u8> = image.pixels().flat_map(|p| [p.0[2], p.0[1], p.0[0], 255]).collect();
        let writer = DataWriter::new()?;
        writer.WriteBytes(&bytes)?;
        let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
            &writer.DetachBuffer()?,
            BitmapPixelFormat::Bgra8,
            width as i32,
            height as i32,
            BitmapAlphaMode::Premultiplied,
        )?;
        let result = self.engine.RecognizeAsync(&bitmap)?.join()?;
        let mut words = Vec::new();
        for (line, found) in result.Lines()?.into_iter().enumerate() {
            for word in found.Words()? {
                let r = word.BoundingRect()?;
                let (x, y) = (r.X / width as f32, r.Y / height as f32);
                words.push(Word {
                    text: word.Text()?.to_string(),
                    area: [x, y, x + r.Width / width as f32, y + r.Height / height as f32],
                    line: line as u32,
                });
            }
        }
        Ok(words)
    }
}
