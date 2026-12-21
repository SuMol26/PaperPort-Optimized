//! Chargement de la bibliothèque PDFium.

use std::path::PathBuf;
use std::sync::OnceLock;

use anyhow::{Result, anyhow};
use pdfium_render::prelude::Pdfium;

/// Ouvre PDFium une seule fois. Cherche dans `LIASSE_PDFIUM_DIR`, puis à côté de l'exécutable.
///
/// Le dossier courant et le PATH ne sont pas consultés, pour ne jamais charger
/// une DLL déposée dans un dossier de documents.
pub fn get() -> Result<&'static Pdfium> {
    static PDFIUM: OnceLock<Result<Pdfium, String>> = OnceLock::new();
    PDFIUM
        .get_or_init(|| {
            let mut folders: Vec<PathBuf> = Vec::new();
            folders.extend(std::env::var_os("LIASSE_PDFIUM_DIR").map(PathBuf::from));
            if let Ok(exe) = std::env::current_exe() {
                folders.extend(exe.parent().map(PathBuf::from));
            }
            let mut last = String::from("aucun dossier à examiner");
            for folder in folders {
                let library = Pdfium::pdfium_platform_library_name_at_path(&folder);
                match Pdfium::bind_to_library(&library) {
                    Ok(bindings) => return Ok(Pdfium::new(bindings)),
                    Err(e) => last = format!("{} : {e}", library.display()),
                }
            }
            Err(last)
        })
        .as_ref()
        .map_err(|e| anyhow!("PDFium est introuvable ({e})"))
}
