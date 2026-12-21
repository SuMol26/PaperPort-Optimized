//! Réglages, gardés dans un fichier JSON lisible.

use std::path::{Path, PathBuf};

use liasse_core::library;
use serde::{Deserialize, Serialize};

use crate::command::Command;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ViewMode {
    #[default]
    Thumbnails,
    Details,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortBy {
    #[default]
    Name,
    Date,
    Size,
    Kind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Root {
    pub path: PathBuf,
    /// Position dans la palette des dossiers.
    pub color: u8,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub roots: Vec<Root>,
    pub theme: ThemeChoice,
    pub view: ViewMode,
    pub sort: SortBy,
    pub descending: bool,
    pub thumb_size: f32,
    pub show_folders: bool,
    /// Agrandissement de toute l'interface.
    pub interface_scale: f32,
    /// Barre d'accès rapide.
    pub quick: Vec<Command>,
    pub annotation_color: [u8; 3],
    pub line_width: f32,
    pub text_size: f32,
    pub stamp: String,
}

/// Accès rapide de PaperPort, dans le même ordre.
const QUICK: [Command; 3] = [Command::Import, Command::ManageFolders, Command::Undo];

impl Default for Settings {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            theme: ThemeChoice::System,
            view: ViewMode::Thumbnails,
            sort: SortBy::Name,
            descending: false,
            thumb_size: 168.0,
            show_folders: true,
            interface_scale: 1.0,
            quick: QUICK.to_vec(),
            annotation_color: [0xFF, 0xD5, 0x3D],
            line_width: 2.0,
            text_size: 12.0,
            stamp: "PAYÉ".into(),
        }
    }
}

impl Settings {
    pub fn load(data: &Path) -> Self {
        let file = data.join("reglages.json");
        let Ok(text) = std::fs::read_to_string(&file) else {
            return Self::default();
        };
        let mut settings: Self = serde_json::from_str(&text).unwrap_or_else(|_| {
            // Fichier d'une autre version ou abîmé : on le garde de côté plutôt que de l'écraser.
            let _ = std::fs::rename(&file, data.join("reglages.ancien.json"));
            Self::default()
        });
        if settings.quick == [Command::Import, Command::Undo] {
            // Le choix d'origine des versions 0.1 et 0.2.
            settings.quick = QUICK.to_vec();
        }
        settings
    }

    pub fn save(&self, data: &Path) -> anyhow::Result<()> {
        library::write_atomic(&data.join("reglages.json"), &serde_json::to_vec_pretty(self)?)
    }

    pub fn root_paths(&self) -> Vec<PathBuf> {
        self.roots.iter().map(|r| r.path.clone()).collect()
    }
}

/// `LIASSE_DATA_DIR` permet une installation portable, et des essais à part.
pub fn data_folder() -> PathBuf {
    std::env::var_os("LIASSE_DATA_DIR").map(PathBuf::from).unwrap_or_else(|| {
        dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("Liasse")
    })
}

/// Dossier de documents d'un PaperPort déjà installé, s'il existe.
pub fn paperport_folder() -> Option<PathBuf> {
    let documents = dirs::document_dir()?;
    ["My PaperPort Documents", "Mes documents PaperPort"]
        .iter()
        .map(|name| documents.join(name))
        .find(|p| p.is_dir())
}
