//! Catalogue des commandes. Ajouter une option à l'application, c'est ajouter une ligne
//! ici et son action dans `App::execute` : ruban, menus et raccourcis en découlent.

use std::collections::HashSet;

use eframe::egui::{Color32, Key, KeyboardShortcut, Modifiers};
use egui_phosphor::regular as ph;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Command {
    Import,
    NewFolder,
    AddRoot,
    Undo,
    Refresh,
    ViewThumbnails,
    ViewDetails,
    ToggleFolders,
    ToggleTheme,
    Enlarge,
    About,
    Open,
    OpenExternal,
    Reveal,
    Rename,
    Properties,
    Duplicate,
    Stack,
    Unstack,
    ToPdf,
    Delete,
    SelectAll,
    Back,
    PreviousPage,
    NextPage,
    RotateLeft,
    RotateRight,
    MovePageUp,
    MovePageDown,
    InsertPages,
    ExtractPages,
    DeletePages,
    CopyText,
    Find,
    ZoomIn,
    ZoomOut,
    FitWidth,
    FitPage,
    ActualSize,
    ToolHand,
    ToolText,
    ToolHighlight,
    ToolPencil,
    ToolLine,
    ToolArrow,
    ToolRectangle,
    ToolTextBox,
    ToolNote,
    ToolStamp,
    DeleteAnnotation,
}

pub struct Spec {
    pub label: &'static str,
    pub icon: &'static str,
    pub hint: &'static str,
    pub shortcut: Option<KeyboardShortcut>,
}

const NONE: Modifiers = Modifiers::NONE;
const CTRL: Modifiers = Modifiers::COMMAND;

impl Command {
    pub fn spec(self) -> Spec {
        use Command::*;
        let (label, icon, hint, shortcut): (_, _, _, Option<(Modifiers, Key)>) = match self {
            Import => ("Importer", ph::FILE_ARROW_DOWN, "Copier des documents dans ce dossier", Some((CTRL, Key::I))),
            NewFolder => ("Nouveau dossier", ph::FOLDER_PLUS, "Créer un dossier ici", Some((Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::N))),
            AddRoot => ("Ajouter un dossier", ph::FOLDER_OPEN, "Afficher un dossier existant, sans rien déplacer", None),
            Undo => ("Annuler", ph::ARROW_COUNTER_CLOCKWISE, "Annuler la dernière opération sur les fichiers", Some((CTRL, Key::Z))),
            Refresh => ("Actualiser", ph::ARROWS_CLOCKWISE, "Relire les dossiers et mettre l'index à jour", Some((NONE, Key::F5))),
            ViewThumbnails => ("Vignettes", ph::SQUARES_FOUR, "Afficher les vignettes", None),
            ViewDetails => ("Détails", ph::LIST_BULLETS, "Afficher la liste détaillée", None),
            ToggleFolders => ("Dossiers", ph::SIDEBAR_SIMPLE, "Afficher ou masquer le volet des dossiers", Some((NONE, Key::F9))),
            ToggleTheme => ("Clair / sombre", ph::CIRCLE_HALF, "Changer de thème", None),
            Enlarge => ("Texte plus grand", ph::TEXT_AA, "Agrandir tout : boutons, icônes et textes. Après 150 %, revient à la taille normale", None),
            About => ("À propos", ph::INFO, "Version et licences", None),
            Open => ("Ouvrir", ph::EYE, "Ouvrir dans la visionneuse", None),
            OpenExternal => ("Ouvrir ailleurs", ph::ARROW_SQUARE_OUT, "Ouvrir avec le programme associé", Some((CTRL, Key::Enter))),
            Reveal => ("Emplacement", ph::FOLDER_SIMPLE, "Montrer le fichier dans l'Explorateur", None),
            Rename => ("Renommer", ph::TEXTBOX, "Renommer l'élément", Some((NONE, Key::F2))),
            Properties => ("Propriétés", ph::TAG, "Titre, auteur, sujet et mots-clés", Some((Modifiers::ALT, Key::Enter))),
            Duplicate => ("Dupliquer", ph::COPY, "Faire une copie dans le même dossier", Some((CTRL, Key::D))),
            Stack => ("Empiler", ph::STACK, "Réunir la sélection en un seul PDF", Some((CTRL, Key::E))),
            Unstack => ("Séparer", ph::STACK_MINUS, "Faire un PDF de chaque page", Some((Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::E))),
            ToPdf => ("Convertir en PDF", ph::FILE_PDF, "Créer un PDF à partir de l'image", None),
            Delete => ("Supprimer", ph::TRASH, "Mettre à la corbeille", Some((NONE, Key::Delete))),
            SelectAll => ("Tout sélectionner", ph::SELECTION_ALL, "Sélectionner tous les éléments", Some((CTRL, Key::A))),
            Back => ("Bureau", ph::ARROW_LEFT, "Revenir au bureau", None),
            PreviousPage => ("Précédente", ph::CARET_UP, "Page précédente", Some((NONE, Key::PageUp))),
            NextPage => ("Suivante", ph::CARET_DOWN, "Page suivante", Some((NONE, Key::PageDown))),
            RotateLeft => ("Vers la gauche", ph::ARROW_ARC_LEFT, "Tourner de 90° vers la gauche", Some((CTRL, Key::L))),
            RotateRight => ("Vers la droite", ph::ARROW_ARC_RIGHT, "Tourner de 90° vers la droite", Some((CTRL, Key::R))),
            MovePageUp => ("Monter", ph::ARROW_LINE_UP, "Placer la page avant la précédente", None),
            MovePageDown => ("Descendre", ph::ARROW_LINE_DOWN, "Placer la page après la suivante", None),
            InsertPages => ("Insérer", ph::FILE_PLUS, "Insérer un PDF ou une image après la page affichée", None),
            ExtractPages => ("Extraire", ph::FILE_ARROW_UP, "Copier les pages choisies dans un nouveau PDF", None),
            DeletePages => ("Supprimer", ph::FILE_MINUS, "Supprimer les pages choisies", None),
            CopyText => ("Copier le texte", ph::CLIPBOARD_TEXT, "Copier tout le texte de la page", Some((Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::C))),
            Find => ("Rechercher", ph::MAGNIFYING_GLASS, "Rechercher", Some((CTRL, Key::F))),
            ZoomIn => ("Agrandir", ph::MAGNIFYING_GLASS_PLUS, "Agrandir", Some((CTRL, Key::Plus))),
            ZoomOut => ("Réduire", ph::MAGNIFYING_GLASS_MINUS, "Réduire", Some((CTRL, Key::Minus))),
            FitWidth => ("Largeur", ph::ARROWS_HORIZONTAL, "Ajuster à la largeur", Some((CTRL, Key::Num2))),
            FitPage => ("Page entière", ph::FRAME_CORNERS, "Afficher la page entière", Some((CTRL, Key::Num0))),
            ActualSize => ("Taille réelle", ph::NUMBER_SQUARE_ONE, "Afficher à 100 %", Some((CTRL, Key::Num1))),
            ToolHand => ("Main", ph::HAND, "Se déplacer ; déplacer une annotation", None),
            ToolText => ("Copier une zone", ph::CURSOR_TEXT, "Copier le texte de la zone tracée", None),
            ToolHighlight => ("Surligner", ph::HIGHLIGHTER, "Surligner une zone", None),
            ToolPencil => ("Crayon", ph::PENCIL_SIMPLE, "Dessiner à main levée", None),
            ToolLine => ("Trait", ph::LINE_SEGMENT, "Tracer un trait", None),
            ToolArrow => ("Flèche", ph::ARROW_UP_RIGHT, "Tracer une flèche", None),
            ToolRectangle => ("Cadre", ph::RECTANGLE, "Tracer un cadre", None),
            ToolTextBox => ("Texte", ph::TEXT_T, "Écrire dans un cadre", None),
            ToolNote => ("Note", ph::NOTE, "Poser une note", None),
            ToolStamp => ("Tampon", ph::STAMP, "Poser un tampon", None),
            DeleteAnnotation => ("Effacer", ph::ERASER, "Supprimer l'annotation choisie", None),
        };
        Spec { label, icon, hint, shortcut: shortcut.map(|(m, k)| KeyboardShortcut::new(m, k)) }
    }

    /// Couleur de l'icône : une par famille d'actions, pour les reconnaître sans lire.
    pub fn tint(self) -> Color32 {
        use Command::*;
        let [r, g, b] = match self {
            NewFolder | AddRoot | Reveal | ToggleFolders | ToolHighlight | ToolNote => [0xFF, 0xC4, 0x3D],
            Delete | DeletePages | DeleteAnnotation | ToPdf => [0xF0, 0x6A, 0x62],
            Import | InsertPages | NextPage | PreviousPage | Back | MovePageUp | MovePageDown => [0x4F, 0xB8, 0x6B],
            Stack | Unstack | Duplicate | ExtractPages => [0x3D, 0xB5, 0xC9],
            Undo | RotateLeft | RotateRight | Refresh | ToolPencil | ToolArrow | ToolLine => [0xFF, 0x96, 0x3B],
            Rename | Properties | ToolStamp | ToolText | ToolTextBox | Enlarge | CopyText => [0xA9, 0x86, 0xE0],
            _ => [0x6F, 0xAE, 0xF0],
        };
        Color32::from_rgb(r, g, b)
    }

    /// Icône faite de seuls traits : c'est le trait qui porte la couleur.
    pub fn line_icon(self) -> bool {
        use Command::*;
        matches!(
            self,
            Undo | Refresh | RotateLeft | RotateRight | MovePageUp | MovePageDown | PreviousPage | NextPage | Back
                | FitWidth | ToolArrow | ToolLine
        )
    }

    /// Essayées dans cet ordre : les combinaisons les plus longues d'abord, sinon
    /// Ctrl+Maj+E déclencherait aussi Ctrl+E.
    pub fn with_shortcuts() -> impl Iterator<Item = (Command, KeyboardShortcut)> {
        let mut all: Vec<_> = TABS
            .iter()
            .flat_map(|t| t.groups)
            .flat_map(|g| g.iter())
            .filter_map(|&c| Some((c, c.spec().shortcut?)))
            .collect();
        all.sort_by_key(|(_, s)| !s.modifiers.shift);
        // Une commande peut figurer dans plusieurs onglets.
        let mut seen = HashSet::new();
        all.retain(|(command, _)| seen.insert(*command));
        all.into_iter()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Desktop,
    Item,
    Page,
    Annotation,
}

pub struct TabSpec {
    pub tab: Tab,
    pub name: &'static str,
    /// Les groupes sont séparés par un trait.
    pub groups: &'static [&'static [Command]],
}

pub const TABS: &[TabSpec] = {
    use Command::*;
    &[
        TabSpec {
            tab: Tab::Desktop,
            name: "Bureau",
            groups: &[
                &[Import, NewFolder, AddRoot],
                &[Open, Stack, Unstack, Delete],
                &[ViewThumbnails, ViewDetails, ToggleFolders, Enlarge, ToggleTheme],
                &[Undo, Refresh, SelectAll, About],
            ],
        },
        TabSpec {
            tab: Tab::Item,
            name: "Élément",
            groups: &[
                &[Open, OpenExternal, Reveal],
                &[Stack, Unstack, ToPdf],
                &[Rename, Properties, Duplicate, Delete],
            ],
        },
        TabSpec {
            tab: Tab::Page,
            name: "Page",
            groups: &[
                &[Back, PreviousPage, NextPage, Find],
                &[ZoomOut, ZoomIn, FitWidth, FitPage, ActualSize],
                &[RotateLeft, RotateRight],
                &[MovePageUp, MovePageDown, InsertPages, ExtractPages, DeletePages, CopyText],
            ],
        },
        TabSpec {
            tab: Tab::Annotation,
            name: "Annotation",
            groups: &[
                &[ToolHand, ToolText],
                &[ToolHighlight, ToolPencil, ToolLine, ToolArrow, ToolRectangle],
                &[ToolTextBox, ToolNote, ToolStamp],
                &[DeleteAnnotation],
            ],
        },
    ]
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn shortcuts_are_unique() {
        let mut seen: HashMap<String, Command> = HashMap::new();
        for (command, shortcut) in Command::with_shortcuts() {
            if let Some(other) = seen.insert(format!("{shortcut:?}"), command) {
                panic!("{command:?} et {other:?} ont le même raccourci");
            }
        }
    }
}
