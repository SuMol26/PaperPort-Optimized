//! Réglages, gardés dans un fichier JSON lisible.

use std::path::{Path, PathBuf};

use liasse_core::annot::Style;
use liasse_core::library;
use liasse_core::pages::Info;
use liasse_devices::ScanSettings;
use serde::{Deserialize, Serialize};

use crate::command::Command;
use crate::reminders::Reminder;
use crate::send::Recipient;
use crate::viewer::Zoom;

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

/// Façon de poser les pages d'un document ouvert.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PageLayout {
    #[default]
    Continuous,
    Single,
    Double,
}

/// Volet à gauche du bureau.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pane {
    None,
    #[default]
    Folders,
    Scan,
    Pages,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Root {
    pub path: PathBuf,
    /// Position dans la palette des dossiers.
    pub color: u8,
    /// Nom choisi ici ou dans PaperPort ; vide, c'est celui du dossier.
    pub name: String,
}

impl Root {
    pub fn label(&self) -> String {
        if self.name.is_empty() { library::name_of(&self.path) } else { self.name.clone() }
    }
}

/// Fenêtre d'un document, telle que la personne l'a laissée.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowSize {
    pub size: [f32; 2],
    pub maximized: bool,
}

/// Scanner choisi, gardé d'une fois à l'autre.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChosenScanner {
    pub id: String,
    pub name: String,
}

/// Ce qui est fait des pages qui sortent du scanner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Finish {
    pub straighten: bool,
    pub edges: bool,
    pub holes: bool,
    pub specks: bool,
    pub enhance: bool,
    pub drop_blank: bool,
    /// Une page blanche sépare deux documents.
    pub split_on_blank: bool,
    pub one_per_file: bool,
    /// Écrire le texte lu dans le PDF.
    pub searchable: bool,
    /// Quarts de tour vers la droite.
    pub turn: u8,
}

impl Default for Finish {
    fn default() -> Self {
        Self {
            straighten: true,
            edges: true,
            holes: false,
            specks: false,
            enhance: false,
            drop_blank: false,
            split_on_blank: false,
            one_per_file: false,
            searchable: false,
            turn: 0,
        }
    }
}

/// Réglages de numérisation gardés sous un nom.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    pub scan: ScanSettings,
    pub finish: Finish,
}

/// Nom donné à un document numérisé.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScanName {
    pub before: String,
    pub date: bool,
    pub time: bool,
    /// Le remplacer par un nom tiré du texte lu : « Facture EDF, mars 2026 ».
    pub from_content: bool,
}

impl Default for ScanName {
    fn default() -> Self {
        Self { before: "Numérisation".into(), date: true, time: true, from_content: true }
    }
}

impl ScanName {
    pub fn now(&self) -> String {
        let now = chrono::Local::now();
        let mut parts = vec![self.before.trim().to_owned()];
        if self.date {
            parts.push(now.format("%Y-%m-%d").to_string());
        }
        if self.time {
            parts.push(now.format("%Hh%M").to_string());
        }
        parts.retain(|p| !p.is_empty());
        if parts.is_empty() { "Numérisation".into() } else { parts.join(" ") }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub roots: Vec<Root>,
    /// Dossiers de PaperPort que la personne ne veut pas voir ici.
    pub dismissed: Vec<PathBuf>,
    pub theme: ThemeChoice,
    pub view: ViewMode,
    pub sort: SortBy,
    pub descending: bool,
    pub thumb_size: f32,
    /// Quelques très gros boutons à la place du ruban.
    pub simple: bool,
    pub reminders: Vec<Reminder>,
    /// Prévenir au lancement des échéances proches.
    pub announce_dues: bool,
    pub pane: Pane,
    pub document_window: WindowSize,
    /// Barre « Envoyer vers », en bas.
    pub send_bar: bool,
    pub programs: Vec<PathBuf>,
    pub recipients: Vec<Recipient>,
    pub page_layout: PageLayout,
    /// Zoom d'un document qui s'ouvre.
    pub first_zoom: Zoom,
    pub scanner: Option<ChosenScanner>,
    pub scan: ScanSettings,
    pub finish: Finish,
    pub profiles: Vec<Profile>,
    pub scan_name: ScanName,
    /// Ajouter la date du jour au nom des documents importés.
    pub date_imports: bool,
    /// Langue des scans. Vide, c'est celle de Windows.
    pub ocr_language: String,
    /// Montrer la fenêtre du fabricant au lieu de nos réglages.
    pub scan_dialog: bool,
    /// Demander le nom et d'autres pages après chaque numérisation.
    pub scan_assistant: bool,
    /// Ranger chaque numérisation dans un dossier choisi d'après son nom.
    pub scan_by_name: bool,
    /// Empiler et séparer créent de nouveaux documents, sans toucher aux originaux.
    pub keep_originals: bool,
    /// Chercher une nouvelle version à chaque lancement.
    pub look_for_updates: bool,
    /// Dossier montré au lancement. Sinon, le premier.
    pub start_folder: Option<PathBuf>,
    /// Propriétés données à ce qui arrive dans ces dossiers.
    pub notes: Vec<(PathBuf, Info)>,
    /// Agrandissement de toute l'interface.
    pub interface_scale: f32,
    /// Barre d'accès rapide.
    pub quick: Vec<Command>,
    pub annotation_color: [u8; 3],
    pub line_width: f32,
    pub text_size: f32,
    pub stamp: String,
    pub stamp_date: bool,
    /// Image du tampon choisi. Sans elle, c'est son texte.
    pub stamp_picture: Option<PathBuf>,
    pub stamp_pictures: Vec<PathBuf>,
    pub annotation_style: Style,
}

/// Accès rapide de PaperPort, dans le même ordre.
pub const QUICK: [Command; 4] = [Command::ScanNow, Command::ManageFolders, Command::Print, Command::Undo];

impl Default for Settings {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            dismissed: Vec::new(),
            theme: ThemeChoice::System,
            view: ViewMode::Thumbnails,
            sort: SortBy::Name,
            descending: false,
            thumb_size: 168.0,
            simple: false,
            reminders: Vec::new(),
            announce_dues: true,
            pane: Pane::Folders,
            document_window: WindowSize { size: [1000.0, 780.0], maximized: false },
            send_bar: true,
            programs: Vec::new(),
            recipients: Vec::new(),
            page_layout: PageLayout::Continuous,
            first_zoom: Zoom::Width,
            scanner: None,
            scan: ScanSettings::default(),
            finish: Finish::default(),
            profiles: Vec::new(),
            scan_name: ScanName::default(),
            date_imports: false,
            ocr_language: String::new(),
            scan_dialog: false,
            scan_assistant: true,
            scan_by_name: true,
            keep_originals: false,
            look_for_updates: true,
            start_folder: None,
            notes: Vec::new(),
            interface_scale: 1.0,
            quick: QUICK.to_vec(),
            annotation_color: [0xFF, 0xD5, 0x3D],
            line_width: 2.0,
            text_size: 12.0,
            stamp: "PAYÉ".into(),
            stamp_date: false,
            stamp_picture: None,
            stamp_pictures: Vec::new(),
            annotation_style: Style::default(),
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
        let original = [&[Command::Import, Command::Undo][..], &[Command::Import, Command::ManageFolders, Command::Undo]];
        if original.contains(&settings.quick.as_slice()) {
            // Le choix d'origine des versions 0.1 à 0.3.
            settings.quick = QUICK.to_vec();
        }
        settings
    }

    pub fn save(&self, data: &Path) -> anyhow::Result<()> {
        library::write_atomic(&data.join("reglages.json"), &serde_json::to_vec_pretty(self)?)
    }

    /// Notes du dossier, s'il en a.
    pub fn notes_for(&self, folder: &Path) -> Option<&Info> {
        self.notes.iter().find(|(path, _)| path == folder).map(|(_, info)| info)
    }

    pub fn set_notes(&mut self, folder: PathBuf, info: Info) {
        self.notes.retain(|(path, _)| *path != folder);
        if info != Info::default() {
            self.notes.push((folder, info));
        }
    }

    /// Taille des vignettes à l'écran.
    pub fn thumb(&self) -> f32 {
        if self.simple { self.thumb_size.max(230.0) } else { self.thumb_size }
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

/// Dossier créé par PaperPort à son installation, s'il existe.
pub fn paperport_folder() -> Option<PathBuf> {
    let documents = dirs::document_dir()?;
    ["My PaperPort Documents", "Mes documents PaperPort"]
        .iter()
        .map(|name| documents.join(name))
        .find(|p| p.is_dir())
}
