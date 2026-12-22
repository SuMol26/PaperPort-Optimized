//! Catalogue des commandes. Ajouter une option à l'application, c'est ajouter une ligne
//! ici et son action dans `App::execute` : ruban, menus et raccourcis en découlent.

use std::collections::HashSet;

use egui::{Color32, Key, KeyboardShortcut, Modifiers};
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
    Quit,
    View,
    Arrange,
    SortName,
    SortSize,
    SortKind,
    SortDate,
    FolderBack,
    ManageFolders,
    Explorer,
    Copy,
    Cut,
    Paste,
    SelectNone,
    CopyTo,
    MoveTo,
    Rotate180,
    FitHeight,
    GoToPage,
    FirstPage,
    LastPage,
    PageNumber,
    PreviousItem,
    NextItem,
    ScanNow,
    ScanSettings,
    ShowPages,
    Print,
    OpenWith,
    Options,
    Close,
    Retouch,
    Enhance,
    Straighten,
    CleanEdges,
    FillHoles,
    Despeckle,
    TrimMargins,
    ToolCrop,
    ToolErase,
    ToolKeep,
    Adjust,
    Colors,
    Grayscale,
    BlackWhite,
    InvertColors,
    Sharpen,
    Resize,
    Update,
    NumberPages,
    CopyPages,
    PastePages,
    ChoosePages,
    ChooseAll,
    ChooseOdd,
    ChooseEven,
    FourUp,
    ContactSheet,
    BlankPdf,
    Compose,
    Redo,
    SaveAs,
    Repair,
    Password,
    Dues,
    Remind,
    Duplicates,
    Simple,
    Help,
    WindowsProperties,
    FolderNotes,
    Searchable,
    EditAnnotation,
    CopyAnnotation,
    PasteAnnotation,
    HideAnnotations,
    Layout,
    LayoutContinuous,
    LayoutSingle,
    LayoutDouble,
    Marks,
    Email,
    EmailTo,
    ToWord,
    ToExcel,
    SendBar,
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
            Redo => ("Rétablir", ph::ARROW_CLOCKWISE, "Refaire l'opération annulée", Some((CTRL, Key::Y))),
            SaveAs => ("Enregistrer sous…", ph::FLOPPY_DISK, "Enregistrer en PDF, JPEG, PNG, TIFF ou BMP, avec le choix des couleurs et de la résolution", Some((Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::S))),
            Password => ("Mot de passe", ph::LOCK_KEY, "Protéger ce PDF par un mot de passe, ou le retirer", None),
            Dues => ("Échéances", ph::CALENDAR_CHECK, "Ce qui est à payer ou à renvoyer, et vos rappels", None),
            Remind => ("Rappel", ph::BELL, "Poser une date à ne pas oublier sur ce document", None),
            Duplicates => ("Doublons", ph::CARDS, "Trouver les documents présents plusieurs fois", None),
            Simple => ("Mode simplifié", ph::HAND_TAP, "Ne garder que quelques très gros boutons", None),
            Help => ("Aide", ph::QUESTION, "Expliquer les gestes courants, et trouver un bouton", Some((NONE, Key::F1))),
            Repair => ("Réparer un PDF", ph::WRENCH, "Réécrire un PDF abîmé avec tout ce qui peut y être retrouvé", None),
            WindowsProperties => ("Propriétés Windows", ph::WINDOWS_LOGO, "Taille, dates, partage et droits, dans la fenêtre de Windows", None),
            FolderNotes => ("Notes du dossier", ph::NOTEPAD, "Titre, auteur, sujet et mots-clés donnés à tout ce qui arrive dans ce dossier", None),
            Searchable => ("Écrire le texte lu", ph::TEXT_ALIGN_LEFT, "Rendre un PDF numérisé cherchable dans tous les programmes", None),
            EditAnnotation => ("Modifier", ph::PENCIL_LINE, "Changer le texte, la couleur ou l'épaisseur de l'annotation choisie. Un double clic dessus fait pareil", None),
            CopyAnnotation => ("Copier", ph::COPY, "Copier l'annotation choisie (Ctrl+C)", None),
            PasteAnnotation => ("Coller", ph::CLIPBOARD, "Coller l'annotation copiée sur la page affichée (Ctrl+V)", None),
            HideAnnotations => ("Masquer", ph::EYE_SLASH, "Masquer ou montrer les annotations, sans les effacer", None),
            Layout => ("Disposition", ph::COLUMNS, "Pages à la suite, une seule page ou deux côte à côte", None),
            LayoutContinuous => ("Pages à la suite", ph::ROWS, "Faire défiler toutes les pages", None),
            LayoutSingle => ("Une page", ph::FILE, "Une seule page à la fois ; la molette passe à la suivante", None),
            LayoutDouble => ("Deux pages", ph::BOOK_OPEN, "Deux pages côte à côte, comme un livre", None),
            Email => ("Courriel", ph::ENVELOPE_SIMPLE, "Préparer un courriel avec ces documents en pièces jointes", Some((Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::M))),
            EmailTo => ("Destinataires", ph::ADDRESS_BOOK, "Écrire en un clic aux personnes que vous choisissez", None),
            ToWord => ("Convertir en Word", ph::FILE_DOC, "Créer un document Word modifiable, à côté de l'original", None),
            ToExcel => ("Convertir en Excel", ph::FILE_XLS, "Créer un tableau Excel, à côté de l'original", None),
            SendBar => ("Envoyer vers", ph::PAPER_PLANE_TILT, "Montrer ou cacher la barre « Envoyer vers », en bas de la fenêtre", None),
            Marks => ("Signets", ph::BOOKMARK_SIMPLE, "Montrer la table des signets à la place des pages, s'il y en a une", None),
            Refresh => ("Actualiser", ph::ARROWS_CLOCKWISE, "Relire les dossiers et mettre l'index à jour", Some((NONE, Key::F5))),
            ViewThumbnails => ("En vignettes", ph::SQUARES_FOUR, "Afficher les vignettes", None),
            ViewDetails => ("En liste détaillée", ph::LIST_BULLETS, "Afficher la liste détaillée", None),
            ToggleFolders => ("Dossiers", ph::SIDEBAR_SIMPLE, "Afficher ou masquer le volet des dossiers", Some((NONE, Key::F9))),
            ToggleTheme => ("Clair / sombre", ph::CIRCLE_HALF, "Changer de thème", None),
            Enlarge => ("Texte plus grand", ph::TEXT_AA, "Agrandir tout : boutons, icônes et textes. Après 150 %, revient à la taille normale", None),
            About => ("À propos", ph::INFO, "Version et licences", None),
            Open => ("Ouvrir", ph::EYE, "Ouvrir dans une nouvelle fenêtre", None),
            OpenExternal => ("Ouvrir ailleurs", ph::ARROW_SQUARE_OUT, "Ouvrir avec le programme associé", Some((CTRL, Key::Enter))),
            Reveal => ("Emplacement", ph::FOLDER_SIMPLE, "Montrer le fichier dans l'Explorateur", None),
            Rename => ("Renommer", ph::TEXTBOX, "Renommer l'élément", Some((NONE, Key::F2))),
            Properties => ("Propriétés", ph::TAG, "Titre, auteur, sujet et mots-clés", Some((Modifiers::ALT, Key::Enter))),
            Duplicate => ("Reproduire", ph::FILES, "Faire une copie dans le même dossier", Some((CTRL, Key::D))),
            Stack => ("Combiner les objets", ph::STACK, "Réunir la sélection en un seul PDF", Some((CTRL, Key::E))),
            Unstack => ("Défaire la pile", ph::STACK_MINUS, "Faire un PDF de chaque page", Some((Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::E))),
            ToPdf => ("Convertir en PDF", ph::FILE_PDF, "Créer un PDF à partir de l'image", None),
            Delete => ("Supprimer", ph::TRASH, "Mettre à la corbeille", Some((NONE, Key::Delete))),
            SelectAll => ("Sélectionner tout", ph::SELECTION_ALL, "Sélectionner tous les éléments", Some((CTRL, Key::A))),
            Back => ("Afficher le bureau", ph::HOUSE, "Revenir au bureau, sans fermer ce document", None),
            PreviousPage => ("Page précédente", ph::CARET_UP, "Page précédente", Some((NONE, Key::PageUp))),
            NextPage => ("Page suivante", ph::CARET_DOWN, "Page suivante", Some((NONE, Key::PageDown))),
            RotateLeft => ("Vers la gauche", ph::ARROW_ARC_LEFT, "Tourner de 90° vers la gauche", Some((CTRL, Key::L))),
            RotateRight => ("Vers la droite", ph::ARROW_ARC_RIGHT, "Tourner de 90° vers la droite", Some((CTRL, Key::R))),
            MovePageUp => ("Monter la page", ph::ARROW_LINE_UP, "Placer la page avant la précédente", None),
            MovePageDown => ("Descendre la page", ph::ARROW_LINE_DOWN, "Placer la page après la suivante", None),
            InsertPages => ("Insérer", ph::FILE_PLUS, "Insérer un PDF ou une image après la page affichée", None),
            ExtractPages => ("Extraire", ph::FILE_ARROW_UP, "Copier les pages choisies dans un nouveau PDF", None),
            DeletePages => ("Supprimer la page", ph::FILE_MINUS, "Supprimer les pages choisies", None),
            CopyText => ("Copier le texte", ph::CLIPBOARD_TEXT, "Copier tout le texte de la page", Some((Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::C))),
            Find => ("Rechercher", ph::MAGNIFYING_GLASS, "Rechercher", Some((CTRL, Key::F))),
            ZoomIn => ("Zoom avant", ph::MAGNIFYING_GLASS_PLUS, "Agrandir", Some((CTRL, Key::Plus))),
            ZoomOut => ("Zoom arrière", ph::MAGNIFYING_GLASS_MINUS, "Réduire", Some((CTRL, Key::Minus))),
            FitWidth => ("Largeur", ph::ARROWS_HORIZONTAL, "Ajuster à la largeur", Some((CTRL, Key::Num2))),
            FitPage => ("Fenêtre", ph::FRAME_CORNERS, "Afficher la page entière", Some((CTRL, Key::Num0))),
            ActualSize => ("Taille réelle", ph::NUMBER_SQUARE_ONE, "Afficher à 100 %", Some((CTRL, Key::Num1))),
            ToolHand => ("Sélectionner", ph::HAND, "Se déplacer ; déplacer une annotation", None),
            ToolText => ("Copier une zone", ph::CURSOR_TEXT, "Copier le texte de la zone tracée", None),
            ToolHighlight => ("Surlignage", ph::HIGHLIGHTER, "Surligner une zone", None),
            ToolPencil => ("Main levée", ph::PENCIL_SIMPLE, "Dessiner à main levée", None),
            ToolLine => ("Trait", ph::LINE_SEGMENT, "Tracer un trait", None),
            ToolArrow => ("Flèche", ph::ARROW_UP_RIGHT, "Tracer une flèche", None),
            ToolRectangle => ("Cadre", ph::RECTANGLE, "Tracer un cadre", None),
            ToolTextBox => ("Texte", ph::TEXT_T, "Écrire dans un cadre", None),
            ToolNote => ("Note", ph::NOTE, "Poser une note", None),
            ToolStamp => ("Tampon", ph::STAMP, "Poser un tampon", None),
            DeleteAnnotation => ("Effacer", ph::ERASER, "Supprimer l'annotation choisie", None),
            Quit => ("Quitter", ph::POWER, "Fermer Liasse", None),
            View => ("Affichage", ph::SQUARES_FOUR, "Changer de mode d'affichage", None),
            Arrange => ("Ranger", ph::SORT_ASCENDING, "Choisir l'ordre des documents", None),
            SortName => ("Par nom", ph::TEXT_AA, "Ranger par nom", None),
            SortSize => ("Par taille", ph::HARD_DRIVE, "Ranger par taille", None),
            SortKind => ("Par type", ph::FILE_TEXT, "Ranger par type", None),
            SortDate => ("Par date", ph::CALENDAR, "Ranger par date de modification", None),
            FolderBack => ("Précédent", ph::ARROW_LEFT, "Revenir au dossier précédent", Some((Modifiers::ALT, Key::ArrowLeft))),
            ManageFolders => ("Gestionnaire de dossiers", ph::FOLDERS, "Ajouter, retirer ou ranger les dossiers affichés", None),
            Explorer => ("Explorateur Windows", ph::FOLDER_SIMPLE, "Ouvrir ce dossier dans l'Explorateur", None),
            // Ctrl+C, X et V arrivent d'une autre façon : voir `App::clipboard_keys`.
            Copy => ("Copier", ph::COPY, "Copier, pour coller dans un autre dossier (Ctrl+C)", None),
            Cut => ("Couper", ph::SCISSORS, "Déplacer, en collant dans un autre dossier (Ctrl+X)", None),
            Paste => ("Coller", ph::CLIPBOARD, "Coller ici les documents copiés ou coupés (Ctrl+V)", None),
            SelectNone => ("Désélectionner tout", ph::SELECTION, "Ne plus rien sélectionner", None),
            CopyTo => ("Copier dans un dossier", ph::FOLDER_SIMPLE_PLUS, "Copier la sélection dans un dossier à choisir", None),
            MoveTo => ("Déplacer vers un dossier", ph::FOLDER_NOTCH_OPEN, "Déplacer la sélection dans un dossier à choisir", None),
            Rotate180 => ("Retourner", ph::ARROW_U_DOWN_LEFT, "Tourner de 180°", None),
            FitHeight => ("Hauteur", ph::ARROWS_VERTICAL, "Ajuster à la hauteur", None),
            GoToPage => ("Aller à la page", ph::BOOK_OPEN, "Choisir la page à afficher", None),
            FirstPage => ("Première", ph::CARET_DOUBLE_UP, "Première page", None),
            LastPage => ("Dernière", ph::CARET_DOUBLE_DOWN, "Dernière page", None),
            PageNumber => ("Numéro…", ph::HASH, "Aller à une page par son numéro", Some((CTRL, Key::G))),
            PreviousItem => ("Objet précédent", ph::SKIP_BACK, "Document précédent du bureau", None),
            NextItem => ("Objet suivant", ph::SKIP_FORWARD, "Document suivant du bureau", None),
            ScanNow => ("Numériser maintenant", ph::SCAN, "Numériser avec les derniers réglages", Some((NONE, Key::F8))),
            ScanSettings => ("Paramètres de numérisation", ph::SLIDERS_HORIZONTAL, "Choisir le scanner, la couleur, la résolution…", None),
            ShowPages => ("Vignettes", ph::IMAGES, "Montrer toutes les pages du document choisi", None),
            Print => ("Imprimer", ph::PRINTER, "Imprimer le document, ou la sélection", Some((CTRL, Key::P))),
            OpenWith => ("Ouvrir avec…", ph::APP_WINDOW, "Choisir le programme qui ouvrira ce document", None),
            Options => ("Options du bureau", ph::GEAR_SIX, "Taille du texte, couleurs, numérisation", None),
            Close => ("Fermer", ph::X_SQUARE, "Fermer ce document. La croix de la fenêtre fait pareil", Some((CTRL, Key::W))),
            Update => ("Mettre à jour", ph::CLOUD_ARROW_DOWN, "Installer la dernière version de Liasse, puis la rouvrir", None),
            NumberPages => ("Numéroter", ph::LIST_NUMBERS, "Écrire un numéro sur chaque page", None),
            CopyPages => ("Copier la page", ph::COPY_SIMPLE, "Copier les pages choisies, pour les coller dans un autre document (Ctrl+C)", None),
            PastePages => ("Coller la page", ph::CLIPBOARD_TEXT, "Coller les pages copiées après la page affichée (Ctrl+V)", None),
            ChoosePages => ("Choisir", ph::CHECKS, "Choisir plusieurs pages à la fois", None),
            ChooseAll => ("Toutes les pages", ph::CHECKS, "Choisir toutes les pages", None),
            ChooseOdd => ("Pages impaires", ph::NUMBER_CIRCLE_ONE, "Choisir les pages 1, 3, 5…", None),
            ChooseEven => ("Pages paires", ph::NUMBER_CIRCLE_TWO, "Choisir les pages 2, 4, 6…", None),
            FourUp => ("Quatre pages en une", ph::GRID_FOUR, "Créer un PDF avec quatre pages par feuille", None),
            ContactSheet => ("Planche de vignettes", ph::GRID_NINE, "Créer un PDF qui montre toutes les pages en petit", None),
            BlankPdf => ("PDF vide", ph::FILE_PLUS, "Créer un document vide dans ce dossier", None),
            Compose => ("Mettre en page", ph::LAYOUT, "Quatre pages en une, ou planche de vignettes", None),
            Retouch => ("Retoucher", ph::MAGIC_WAND, "Améliorer et nettoyer des pages numérisées", None),
            Enhance => ("Améliorer", ph::SPARKLE, "Fond blanc et texte bien noir, sans rien régler", None),
            Straighten => ("Redresser", ph::PARALLELOGRAM, "Remettre le texte à l'horizontale", None),
            CleanEdges => ("Bords noirs", ph::FRAME_CORNERS, "Effacer le noir laissé au bord par le scanner", None),
            FillHoles => ("Perforations", ph::CIRCLES_THREE_PLUS, "Effacer les trous de perforation", None),
            Despeckle => ("Taches", ph::DROP_HALF_BOTTOM, "Effacer les points isolés", None),
            TrimMargins => ("Marges", ph::ARROWS_IN, "Retirer les marges vides", None),
            ToolCrop => ("Recadrer", ph::CROP, "Tracer la partie de la page à garder", None),
            ToolErase => ("Gomme", ph::ERASER, "Effacer la zone tracée", None),
            ToolKeep => ("Effacer autour", ph::SELECTION_INVERSE, "Effacer tout ce qui est hors de la zone tracée", None),
            Adjust => ("Réglages", ph::SLIDERS, "Luminosité, contraste, couleurs et inclinaison, avec un aperçu", None),
            Colors => ("Couleurs", ph::PALETTE, "Changer les couleurs de la page", None),
            Grayscale => ("Niveaux de gris", ph::GRADIENT, "Retirer les couleurs", None),
            BlackWhite => ("Noir et blanc", ph::CIRCLE_HALF_TILT, "Noir et blanc pur : le fichier le plus léger", None),
            InvertColors => ("Inverser", ph::SWAP, "Le noir devient blanc, et le blanc noir", None),
            Sharpen => ("Netteté", ph::TRIANGLE, "Rendre les contours plus nets", None),
            Resize => ("Taille", ph::RESIZE, "Réduire la résolution, pour un fichier plus léger", None),
        };
        Spec { label, icon, hint, shortcut: shortcut.map(|(m, k)| KeyboardShortcut::new(m, k)) }
    }

    /// Couleur de l'icône : une par famille d'actions, pour les reconnaître sans lire.
    pub fn tint(self) -> Color32 {
        use Command::*;
        let [r, g, b] = match self {
            Dues | Remind | NewFolder | AddRoot | Reveal | ToggleFolders | ManageFolders | Explorer | CopyTo | MoveTo | ToolHighlight | ToolNote => [0xFF, 0xC4, 0x3D],
            Quit | Close | ToolErase | ToolKeep | CleanEdges | Delete | DeletePages | DeleteAnnotation | ToPdf => [0xF0, 0x6A, 0x62],
            Import | InsertPages | NextPage | PreviousPage | FolderBack | MovePageUp | MovePageDown | Paste | FirstPage | LastPage | PreviousItem | NextItem | ScanNow | Update | PastePages | BlankPdf | ToExcel => [0x4F, 0xB8, 0x6B],
            ToolCrop | TrimMargins | FillHoles | Despeckle | Stack | Unstack | NumberPages | CopyPages | FourUp | ContactSheet | Compose | Duplicate | ExtractPages => [0x3D, 0xB5, 0xC9],
            Straighten | Undo | Redo | RotateLeft | RotateRight | Rotate180 | Refresh | Cut | ToolPencil | ToolArrow | ToolLine => [0xFF, 0x96, 0x3B],
            Retouch | Repair | Password | Duplicates | Searchable | FolderNotes | Enhance | Colors | Adjust | ScanSettings | Options | Rename | Properties | ToolStamp | ToolText | ToolTextBox | Enlarge | CopyText => [0xA9, 0x86, 0xE0],
            _ => [0x6F, 0xAE, 0xF0],
        };
        Color32::from_rgb(r, g, b)
    }

    /// Icône faite de seuls traits : c'est le trait qui porte la couleur.
    pub fn line_icon(self) -> bool {
        use Command::*;
        matches!(
            self,
            ScanNow | ScanSettings | Undo | Redo | Refresh | RotateLeft | RotateRight | Rotate180 | FolderBack | FitHeight | Arrange | FirstPage | LastPage | MovePageUp | MovePageDown | PreviousPage | NextPage
                | FitWidth | ToolArrow | ToolLine
        )
    }

    /// Essayées dans cet ordre : les combinaisons les plus longues d'abord, sinon
    /// Ctrl+Maj+E déclencherait aussi Ctrl+E.
    pub fn with_shortcuts() -> impl Iterator<Item = (Command, KeyboardShortcut)> {
        let menu = MAIN_MENU.iter().flat_map(|g| g.iter());
        let buttons = DESKTOP_TABS.iter().chain(VIEWER_TABS).flat_map(|t| t.groups).flat_map(|g| g.iter());
        let mut all: Vec<_> = buttons
            .flat_map(|entry| match entry {
                Entry::One(command) => std::slice::from_ref(command),
                Entry::Menu(_, commands) => commands,
            })
            .chain(menu)
            .filter_map(|&c| Some((c, c.spec().shortcut?)))
            .collect();
        all.sort_by_key(|(_, s)| !s.modifiers.shift);
        // Une commande peut figurer dans plusieurs onglets.
        let mut seen = HashSet::new();
        all.retain(|(command, _)| seen.insert(*command));
        all.into_iter()
    }
}

/// Les onglets de PaperPort 14 : cinq au bureau, cinq autres devant un document ouvert.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Desktop,
    Edit,
    Item,
    Tools,
    Help,
    Page,
    PageEdit,
    PageView,
    Annotation,
    Retouch,
    PageHelp,
}

/// Un bouton, ou un bouton qui déroule plusieurs commandes.
pub enum Entry {
    One(Command),
    Menu(Command, &'static [Command]),
}

pub struct TabSpec {
    pub tab: Tab,
    pub name: &'static str,
    /// Les groupes sont séparés par un trait.
    pub groups: &'static [&'static [Entry]],
}

/// Menu du bouton rond de PaperPort, en haut à gauche.
pub const MAIN_MENU: &[&[Command]] = {
    use Command::*;
    &[&[NewFolder, Open, Import, SaveAs], &[Print, Email], &[Simple, Enlarge, ToggleTheme, Options], &[Help, About], &[Quit]]
};

/// Le même, dans la fenêtre d'un document. Rien n'y ferme toute l'application.
pub const VIEWER_MENU: &[&[Command]] = {
    use Command::*;
    &[&[Back, OpenExternal, OpenWith, SaveAs], &[Print, Email], &[Simple, Enlarge, ToggleTheme], &[Help, About], &[Close]]
};

/// Accès rapide de la fenêtre d'image de PaperPort.
pub const VIEWER_QUICK: [Command; 3] = [Command::Back, Command::Print, Command::Undo];

/// Ce qui se fait sans montrer la page : pour plusieurs documents à la fois.
pub const RETOUCH: &[Command] = {
    use Command::*;
    &[Enhance, Straighten, CleanEdges, FillHoles, Despeckle, TrimMargins, Sharpen, Grayscale, BlackWhite, Resize]
};

pub const ARRANGE: &[Command] =
    &[Command::SortName, Command::SortSize, Command::SortKind, Command::SortDate];

/// Mêmes onglets et même ordre que dans PaperPort 14, pour s'y retrouver sans rien
/// réapprendre. Une option encore absente laisse les autres dans le même ordre.
pub const DESKTOP_TABS: &[TabSpec] = {
    use Command::*;
    use Entry::*;
    &[
        TabSpec {
            tab: Tab::Desktop,
            name: "Bureau",
            groups: &[
                &[One(ScanNow)],
                &[One(ToggleFolders), One(ScanSettings), One(ShowPages), One(Find), One(Properties)],
                &[Menu(View, &[ViewThumbnails, ViewDetails]), Menu(Arrange, ARRANGE)],
                &[One(FolderBack), One(Refresh), One(SendBar)],
                &[One(Open), One(OpenExternal), One(OpenWith)],
                &[One(Options), One(Enlarge)],
            ],
        },
        TabSpec {
            tab: Tab::Edit,
            name: "Édition",
            groups: &[
                &[One(Paste), One(Cut), One(Copy), One(Delete)],
                &[One(Undo), One(Redo)],
                &[One(SelectAll), One(SelectNone)],
            ],
        },
        TabSpec {
            tab: Tab::Item,
            name: "Objet",
            groups: &[
                &[One(Rename)],
                &[One(CopyTo), One(MoveTo), One(Duplicate)],
                &[One(Stack), One(Unstack), Menu(Compose, &[FourUp, ContactSheet])],
                &[One(RotateLeft), One(RotateRight), One(Rotate180)],
                &[One(ToPdf), One(ToWord), One(ToExcel)],
                &[One(Email), One(EmailTo)],
                &[Menu(Retouch, RETOUCH)],
            ],
        },
        TabSpec {
            tab: Tab::Tools,
            name: "Outils",
            groups: &[&[One(ManageFolders), One(NewFolder), One(FolderNotes)], &[One(BlankPdf), One(Searchable), One(Repair), One(Password)], &[One(Dues), One(Remind), One(Duplicates)], &[One(Explorer), One(Reveal), One(WindowsProperties)]],
        },
        TabSpec { tab: Tab::Help, name: "Aide", groups: &[&[One(Help), One(Simple)], &[One(Update), One(About)]] },
    ]
};

/// Onglets de la fenêtre d'image de PaperPort 14.
pub const VIEWER_TABS: &[TabSpec] = {
    use Command::*;
    use Entry::*;
    &[
        TabSpec {
            tab: Tab::Page,
            name: "Page",
            groups: &[
                &[One(RotateLeft), One(RotateRight), One(Rotate180)],
                &[One(MovePageUp), One(MovePageDown), One(InsertPages), One(ExtractPages), One(DeletePages)],
                &[Menu(ChoosePages, &[ChooseAll, ChooseOdd, ChooseEven]), One(CopyPages), One(PastePages), One(NumberPages)],
            ],
        },
        TabSpec {
            tab: Tab::PageEdit,
            name: "Édition",
            groups: &[&[One(Undo), One(Redo)], &[One(CopyText), One(ToolText), One(Searchable), One(Password)], &[One(ToWord), One(ToExcel), One(Email)], &[One(Find)]],
        },
        TabSpec {
            tab: Tab::PageView,
            name: "Affichage",
            groups: &[
                &[One(Back), One(Close)],
                &[One(ZoomIn), One(ZoomOut), One(FitWidth), One(FitHeight), One(FitPage), One(ActualSize)],
                &[Menu(Layout, &[LayoutContinuous, LayoutSingle, LayoutDouble]), One(Marks)],
                &[One(PreviousPage), One(NextPage), Menu(GoToPage, &[FirstPage, NextPage, PreviousPage, LastPage, PageNumber])],
                &[One(PreviousItem), One(NextItem)],
                &[One(Enlarge)],
            ],
        },
        TabSpec {
            tab: Tab::Annotation,
            name: "Annotation",
            groups: &[
                &[One(ToolHand)],
                &[
                    One(ToolNote),
                    One(ToolTextBox),
                    One(ToolHighlight),
                    One(ToolPencil),
                    One(ToolLine),
                    One(ToolArrow),
                    One(ToolRectangle),
                    One(ToolStamp),
                ],
                &[One(EditAnnotation), One(CopyAnnotation), One(PasteAnnotation), One(DeleteAnnotation)],
                &[One(HideAnnotations)],
            ],
        },
        TabSpec {
            tab: Tab::Retouch,
            name: "Retouche",
            groups: &[
                &[One(Enhance), One(Straighten), One(CleanEdges), One(FillHoles), One(Despeckle)],
                &[One(ToolHand), One(ToolCrop), One(TrimMargins), One(ToolErase), One(ToolKeep)],
                &[One(Adjust), One(Sharpen), Menu(Colors, &[Grayscale, BlackWhite, InvertColors]), One(Resize)],
            ],
        },
        TabSpec { tab: Tab::PageHelp, name: "Aide", groups: &[&[One(Help), One(Simple)], &[One(About)]] },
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
