//! Hors de Windows : rien à trouver, rien à commander.

pub mod mail {
    use std::path::PathBuf;

    use anyhow::{Result, bail};

    use crate::Mail;

    pub fn ready() -> bool {
        false
    }

    pub fn compose(_mail: &Mail, _files: &[PathBuf]) -> Result<()> {
        bail!("Le courriel demande Windows.")
    }

    pub fn program(_name: &str) -> Option<PathBuf> {
        None
    }
}

pub mod net {
    use anyhow::{Result, bail};

    pub fn get(_url: &str) -> Result<Vec<u8>> {
        bail!("La mise à jour demande Windows.")
    }
}

pub mod ocr {
    use anyhow::{Result, bail};
    use image::RgbImage;

    use crate::Word;

    pub struct Reader;

    pub fn languages() -> Vec<(String, String)> {
        Vec::new()
    }

    impl Reader {
        pub fn open() -> Result<Self> {
            bail!("La lecture du texte demande Windows.")
        }

        pub fn language(&self) -> Result<String> {
            Ok(String::new())
        }

        pub fn read(&self, _image: &RgbImage) -> Result<Vec<Word>> {
            Ok(Vec::new())
        }
    }
}

pub mod paperport {
    use crate::PaperPortFolder;

    pub fn folders() -> Vec<PaperPortFolder> {
        Vec::new()
    }
}

pub mod preview {
    use std::path::Path;

    use anyhow::{Result, bail};
    use image::DynamicImage;

    pub fn thumbnail(_path: &Path, _side: u32) -> Result<DynamicImage> {
        bail!("Aucun aperçu.")
    }

    pub fn icon(_path: &Path, _side: u32) -> Result<DynamicImage> {
        bail!("Aucune icône.")
    }
}

pub mod print {
    use std::path::Path;

    use anyhow::{Result, bail};
    use image::RgbImage;

    pub struct Printer;

    pub struct Choice {
        pub printer: Printer,
        /// Première et dernière page, à partir de 1.
        pub range: Option<(u32, u32)>,
    }

    pub fn choose(_owner: isize, _pages: u32) -> Result<Option<Choice>> {
        bail!("L'impression demande Windows.")
    }

    impl Printer {
        pub fn open(_name: &str) -> Result<Self> {
            bail!("L'impression demande Windows.")
        }

        pub fn area(&self) -> [u32; 2] {
            [1, 1]
        }

        pub fn start(&mut self, _title: &str, _file: Option<&Path>) -> Result<()> {
            Ok(())
        }

        pub fn page(&mut self, _image: &RgbImage) -> Result<()> {
            Ok(())
        }

        pub fn finish(self) -> Result<()> {
            Ok(())
        }
    }
}

pub mod scan {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicBool;

    use anyhow::{Result, bail};

    use crate::{ScanSettings, ScannedPage, Scanner};

    pub fn scanners() -> Result<Vec<Scanner>> {
        Ok(Vec::new())
    }

    pub fn scan(
        _id: &str,
        _settings: ScanSettings,
        _cancel: &AtomicBool,
        _page: &mut (dyn FnMut(ScannedPage) -> Result<()> + Send),
    ) -> Result<()> {
        bail!("La numérisation demande Windows.")
    }

    pub fn link_button(_id: &str, _command: &str) -> Result<()> {
        bail!("La numérisation demande Windows.")
    }

    pub fn scan_with_dialog(_id: &str, _owner: isize, _folder: &Path) -> Result<Vec<PathBuf>> {
        bail!("La numérisation demande Windows.")
    }
}

/// Presse-papiers propre à l'application, pour les essais.
pub mod shell {
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use anyhow::{Context, Result, bail};

    static COPIED: Mutex<Option<(Vec<PathBuf>, bool)>> = Mutex::new(None);

    fn copied() -> MutexGuard<'static, Option<(Vec<PathBuf>, bool)>> {
        COPIED.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn shortcut(_link: &Path, _program: &Path, _arguments: &str) -> Result<()> {
        bail!("Les raccourcis demandent Windows.")
    }

    pub fn properties(_path: &Path) -> Result<()> {
        bail!("Les propriétés demandent Windows.")
    }

    pub fn copy_files(paths: &[PathBuf], cut: bool, _owner: isize) -> Result<()> {
        *copied() = Some((paths.to_vec(), cut));
        Ok(())
    }

    pub fn has_files() -> bool {
        copied().is_some()
    }

    pub fn files(_owner: isize) -> Result<(Vec<PathBuf>, bool)> {
        copied().clone().context("Aucun fichier copié.")
    }

    pub fn clear(_owner: isize) -> Result<()> {
        *copied() = None;
        Ok(())
    }
}
