//! Ce qui passe par Windows : scanners, imprimantes, et dossiers d'un PaperPort installé.
//!
//! Tout se fait hors du fil de l'interface : ces appels peuvent durer plusieurs secondes.
//! Ailleurs que sous Windows, les mêmes fonctions existent et répondent qu'il n'y a rien.

use std::path::PathBuf;
use std::sync::{Mutex, PoisonError, RwLock};

use image::DynamicImage;
use serde::{Deserialize, Serialize};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use crate::windows::{mail, net, ocr, paperport, preview, print, scan, shell};

#[cfg(not(windows))]
mod absent;
#[cfg(not(windows))]
pub use absent::{mail, net, ocr, paperport, preview, print, scan, shell};

/// Dossier affiché par PaperPort.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaperPortFolder {
    /// Nom affiché. Vide quand PaperPort montre celui du dossier.
    pub name: String,
    pub path: PathBuf,
}

static OCR_LANGUAGE: RwLock<String> = RwLock::new(String::new());

/// Langue des prochains lecteurs de texte. Vide, c'est celle de Windows.
pub fn set_ocr_language(tag: &str) {
    *OCR_LANGUAGE.write().unwrap_or_else(PoisonError::into_inner) = tag.to_owned();
}

static REPORT: Mutex<String> = Mutex::new(String::new());

/// Déroulement de la dernière numérisation, pour comprendre un refus. Rien de son contenu.
pub fn scan_report() -> String {
    REPORT.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

#[cfg(windows)]
fn clear_report() {
    REPORT.lock().unwrap_or_else(PoisonError::into_inner).clear();
}

#[cfg(windows)]
fn note(line: impl AsRef<str>) {
    let mut report = REPORT.lock().unwrap_or_else(PoisonError::into_inner);
    report.push_str(line.as_ref());
    report.push('\n');
}

#[cfg(windows)]
fn ocr_language() -> String {
    OCR_LANGUAGE.read().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Lit une image à part, sur un fil créé pour elle.
pub fn read_image(image: image::RgbImage) -> anyhow::Result<Vec<Word>> {
    let work = std::thread::spawn(move || ocr::Reader::open()?.read(&image));
    work.join().unwrap_or_else(|_| anyhow::bail!("La lecture du texte a échoué."))
}

/// Courriel à préparer. Sans destinataire, la personne le choisira.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mail {
    pub to: String,
    pub subject: String,
    pub body: String,
}

/// Mot lu sur une image.
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    /// Gauche, haut, droite et bas, de 0 à 1.
    pub area: [f32; 4],
    /// Numéro de la ligne de texte dans la page.
    pub line: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scanner {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Color {
    BlackAndWhite,
    Gray,
    #[default]
    Color,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    /// Le chargeur s'il contient du papier, sinon la vitre.
    #[default]
    Auto,
    Glass,
    Feeder,
    FeederBothSides,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Paper {
    #[default]
    A4,
    A5,
    B5,
    Letter,
    Legal,
    Photo,
    /// Toute la surface du scanner.
    Whole,
}

impl Paper {
    /// Largeur et hauteur, en millièmes de pouce.
    pub fn size(self) -> Option<[u32; 2]> {
        Some(match self {
            Self::A4 => [8268, 11693],
            Self::A5 => [5827, 8268],
            Self::B5 => [7165, 10118],
            Self::Letter => [8500, 11000],
            Self::Legal => [8500, 14000],
            Self::Photo => [3937, 5906],
            Self::Whole => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScanSettings {
    pub color: Color,
    pub source: Source,
    pub paper: Paper,
    /// Points par pouce.
    pub resolution: u32,
    /// De -100 à 100 ; 0 laisse le réglage du scanner.
    pub brightness: i32,
    pub contrast: i32,
}

impl Default for ScanSettings {
    fn default() -> Self {
        Self {
            color: Color::default(),
            source: Source::default(),
            paper: Paper::default(),
            resolution: 300,
            brightness: 0,
            contrast: 0,
        }
    }
}

pub struct ScannedPage {
    pub image: DynamicImage,
    pub resolution: u32,
}
