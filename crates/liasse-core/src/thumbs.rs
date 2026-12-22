//! Cache des vignettes sur disque : une vignette déjà vue ne redemande aucun rendu.

use std::path::Path;

use anyhow::Result;
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, RgbImage};
use rusqlite::{Connection, OptionalExtension, params};

use crate::library::Stamp;

/// Côté le plus long d'une vignette, en pixels.
pub const SIZE: u32 = 384;

pub struct ThumbCache {
    db: Connection,
}

impl ThumbCache {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        // Un cache perdu se reconstruit : inutile de forcer l'écriture physique.
        db.pragma_update(None, "synchronous", "OFF")?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS thumb(
                path TEXT NOT NULL, page INTEGER NOT NULL,
                mtime INTEGER NOT NULL, size INTEGER NOT NULL,
                pages INTEGER NOT NULL, jpeg BLOB NOT NULL,
                PRIMARY KEY(path, page));",
        )?;
        Ok(Self { db })
    }

    /// Vignette et nombre de pages du document.
    pub fn get(&self, path: &Path, page: u32, stamp: Stamp) -> Result<Option<(RgbImage, u32)>> {
        let found = self
            .db
            .prepare_cached(
                "SELECT jpeg, pages FROM thumb WHERE path=?1 AND page=?2 AND mtime=?3 AND size=?4",
            )?
            .query_row(
                params![path.to_string_lossy(), page, stamp.mtime, stamp.size as i64],
                |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(match found {
            Some((jpeg, pages)) => Some((
                image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg)?.into_rgb8(),
                pages,
            )),
            None => None,
        })
    }

    pub fn forget(&self, path: &Path) -> Result<()> {
        self.db.execute("DELETE FROM thumb WHERE path = ?1", [path.to_string_lossy()])?;
        Ok(())
    }

    pub fn put(&self, path: &Path, page: u32, stamp: Stamp, image: &RgbImage, pages: u32) -> Result<()> {
        let mut jpeg = Vec::new();
        JpegEncoder::new_with_quality(&mut jpeg, 85).encode(
            image,
            image.width(),
            image.height(),
            ExtendedColorType::Rgb8,
        )?;
        self.db
            .prepare_cached("INSERT OR REPLACE INTO thumb VALUES(?1,?2,?3,?4,?5,?6)")?
            .execute(params![
                path.to_string_lossy(),
                page,
                stamp.mtime,
                stamp.size as i64,
                pages,
                jpeg
            ])?;
        Ok(())
    }
}
