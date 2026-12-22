//! Parcours complets dans l'interface, sans écran. Demande `LIASSE_PDFIUM_DIR`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{Context, Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, Pos2, RawInput, Rect, TouchPhase, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use liasse_core::annot::{Annotation, Edit, Shape};
use liasse_core::pages;
use liasse_paint::{Painter, Target, Textures};
use lopdf::{Document, Object, Stream, dictionary};

use crate::app::App;
use crate::settings::{PageLayout, Root, Settings};
use crate::viewer::{Tool, Viewer};

fn sample(path: &Path, texts: &[&str]) {
    let mut doc = Document::with_version("1.5");
    let root = doc.new_object_id();
    let font = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
    let kids: Vec<Object> = texts
        .iter()
        .map(|text| {
            let content = format!("BT /F1 12 Tf 20 250 Td ({text}) Tj ET").into_bytes();
            let content = doc.add_object(Stream::new(dictionary! {}, content));
            doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => root, "Contents" => content,
                "MediaBox" => vec![0.into(), 0.into(), 200.into(), 300.into()],
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
            })
            .into()
        })
        .collect();
    let tree = dictionary! { "Type" => "Pages", "Count" => kids.len() as i64, "Kids" => kids };
    doc.objects.insert(root, Object::Dictionary(tree));
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root });
    doc.trailer.set("Root", catalog);
    doc.save(path).unwrap();
}

struct Session {
    ui: Harness<'static, Option<App>>,
    docs: PathBuf,
    _dir: tempfile::TempDir,
}

impl Session {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (docs, data) = (dir.path().join("docs"), dir.path().join("data"));
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        sample(&docs.join("alpha.pdf"), &["facture electricite", "page deux", "page trois"]);
        sample(&docs.join("beta.pdf"), &["loyer mars"]);
        let settings = Settings { roots: vec![Root { path: docs.clone(), ..Default::default() }], ..Default::default() };
        settings.save(&data).unwrap();
        let ui = Harness::builder().with_size(vec2(1200.0, 800.0)).build_ui_state(
            move |ui, app: &mut Option<App>| {
                let app = app.get_or_insert_with(|| {
                    crate::theme::install(ui.ctx());
                    App::new(ui.ctx(), data.clone()).unwrap()
                });
                app.logic(ui.ctx());
                // Une seule fenêtre ici : celle du dernier document ouvert, sinon le bureau.
                match app.windows.last().map(|w| w.id) {
                    Some(id) => app.window_ui(ui, id),
                    None => app.ui(ui),
                }
            },
            None,
        );
        let mut session = Self { ui, docs, _dir: dir };
        session.until("les éléments", |s| s.ui.query_by_label("alpha").is_some());
        session
    }

    fn app(&self) -> &App {
        self.ui.state().as_ref().unwrap()
    }

    fn viewer(&self) -> Option<&Viewer> {
        self.app().windows.last()?.viewer.as_ref()
    }

    /// La croix de la fenêtre du document.
    fn close(&mut self) {
        let id = self.app().windows.last().unwrap().id;
        self.app_mut().close_window(id);
        self.ui.run_steps(3);
    }

    fn app_mut(&mut self) -> &mut App {
        self.ui.state_mut().as_mut().unwrap()
    }

    /// Fait tourner l'interface jusqu'à ce que la condition soit vraie.
    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        while !done(self) {
            assert!(start.elapsed() < Duration::from_secs(20), "toujours pas : {what}");
            self.ui.step();
            std::thread::sleep(Duration::from_millis(5));
        }
        self.ui.run_steps(3);
    }

    fn idle(&mut self) {
        self.until("fin de l'opération", |s| s.app().busy.is_none());
    }

    fn click(&mut self, label: &str) {
        self.ui.get_by_label(label).click();
        self.ui.run_steps(3);
    }

    fn drag(&mut self, from: Pos2, to: Pos2) {
        self.ui.hover_at(from);
        self.ui.step();
        self.ui.drag_at(from);
        self.ui.step();
        for t in [0.3, 0.7, 1.0] {
            self.ui.hover_at(from.lerp(to, t));
            self.ui.step();
        }
        self.ui.drop_at(to);
        self.ui.run_steps(3);
    }

    fn open(&mut self, label: &str) {
        self.click(label);
        self.ui.key_press(Key::Enter);
        self.until("document ouvert", |s| s.viewer().is_some_and(|v| v.ready()));
    }

    /// Fichier dont le nom commence ainsi, dès qu'il existe.
    fn until_file(&mut self, start: &str) -> PathBuf {
        let find = |s: &Self| {
            let mut paths = std::fs::read_dir(&s.docs).unwrap().map(|e| e.unwrap().path());
            paths.find(|p| p.file_name().unwrap().to_string_lossy().starts_with(start))
        };
        self.until(start, |s| find(s).is_some());
        find(self).unwrap()
    }

    fn page_count(&self, name: &str) -> usize {
        pages::open(&self.docs.join(name)).unwrap().page_iter().count()
    }

    fn annotations(&self, name: &str) -> usize {
        let doc = pages::open(&self.docs.join(name)).unwrap();
        let page = doc.page_iter().next().unwrap();
        doc.get_page_annotations(page).map_or(0, |a| a.len())
    }
}

#[test]
fn searching_keeps_the_focus_and_finds_text_without_accents() {
    let mut s = Session::start();
    s.ui.key_press_modifiers(Modifiers::COMMAND, Key::F);
    s.ui.run_steps(3);
    // Lettre par lettre, comme au clavier.
    for c in "électricité fact".chars() {
        s.ui.event(Event::Text(c.to_string()));
        s.ui.run_steps(2);
    }
    assert_eq!(s.app().search.text, "électricité fact");
    // L'indexation se fait en parallèle : la même recherche est relancée jusqu'à la réponse.
    s.until("le résultat", |s| s.ui.query_by_label("Résultat alpha.pdf").is_some());
    assert!(s.ui.query_by_label("Résultat beta.pdf").is_none());
}

#[test]
fn pages_are_read_one_by_one_or_two_by_two() {
    let mut s = Session::start();
    s.open("alpha");
    s.click("Affichage");
    let turn = |s: &mut Session, key| {
        s.ui.key_press(key);
        s.ui.run_steps(4);
        s.viewer().unwrap().current
    };
    s.click("Disposition");
    s.ui.get_by_label_contains("Deux pages").click();
    s.ui.run_steps(3);
    assert_eq!(s.app().settings.page_layout, PageLayout::Double);
    assert_eq!([turn(&mut s, Key::PageDown), turn(&mut s, Key::PageDown), turn(&mut s, Key::PageUp)], [2, 2, 0]);
    s.click("Disposition");
    s.ui.get_by_label_contains("Une page").click();
    s.ui.run_steps(3);
    s.click("Fenêtre");
    assert_eq!([turn(&mut s, Key::PageDown), turn(&mut s, Key::PageDown), turn(&mut s, Key::PageUp)], [1, 2, 1]);
    // La page tient dans la fenêtre : un cran de molette suffit, et ne tourne qu'une page.
    s.ui.hover_at(pos2(600.0, 500.0));
    s.ui.run_steps(30);
    let delta = vec2(0.0, -120.0);
    s.ui.event(Event::MouseWheel { unit: MouseWheelUnit::Point, delta, phase: TouchPhase::Move, source: MouseWheelSource::Wheel, modifiers: Modifiers::NONE });
    s.ui.run_steps(12);
    assert_eq!(s.viewer().unwrap().current, 2);
}

#[test]
fn dropping_a_document_on_another_stacks_them_and_undo_splits_them() {
    let mut s = Session::start();
    let (a, b) = (s.ui.get_by_label("alpha").rect().center(), s.ui.get_by_label("beta").rect().center());
    s.drag(b, a);
    s.idle();
    assert_eq!(s.page_count("alpha.pdf"), 4);
    assert!(!s.docs.join("beta.pdf").exists());
    s.ui.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    s.ui.run_steps(2);
    s.idle();
    assert_eq!((s.page_count("alpha.pdf"), s.page_count("beta.pdf")), (3, 1));
}

#[test]
fn documents_are_stacked_in_the_order_they_were_chosen() {
    let mut s = Session::start();
    s.click("alpha");
    s.click("Objet");
    s.click("Défaire la pile");
    s.idle();
    s.until("trois pages", |s| s.ui.query_by_label("alpha - page 3").is_some());
    assert!(!s.docs.join("alpha.pdf").exists());
    // Page 3, puis 1, puis 2.
    s.click("alpha - page 3");
    for page in ["alpha - page 1", "alpha - page 2"] {
        s.ui.get_by_label(page).click_modifiers(Modifiers::COMMAND);
        s.ui.run_steps(3);
    }
    s.click("Combiner les objets");
    s.idle();
    // Les pages séparées redonnent un document du même nom.
    let doc = pages::open(&s.docs.join("alpha.pdf")).unwrap();
    let texts: Vec<_> =
        doc.page_iter().map(|p| String::from_utf8_lossy(&doc.get_page_content(p)).into_owned()).collect();
    for (text, expected) in texts.iter().zip(["page trois", "facture", "page deux"]) {
        assert!(text.contains(expected), "{text}");
    }
    assert_eq!((texts.len(), s.docs.join("alpha - page 1.pdf").exists()), (3, false));
}

#[test]
fn highlighting_is_written_to_the_file_and_can_be_undone() {
    let mut s = Session::start();
    s.open("alpha");
    s.app_mut().windows[0].viewer.as_mut().unwrap().tool = Tool::Highlight;
    // Les outils attendent le premier rendu de la page.
    let written = |s: &Session| s.annotations("alpha.pdf") == 1;
    for _ in 0..40 {
        s.drag(Pos2::new(500.0, 300.0), Pos2::new(800.0, 340.0));
        s.idle();
        if written(&s) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(written(&s));
    // Suppr sans annotation choisie ne doit surtout pas supprimer le document.
    s.ui.key_press(Key::Delete);
    s.ui.run_steps(5);
    s.idle();
    assert!(s.docs.join("alpha.pdf").exists());
    s.ui.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    s.ui.run_steps(2);
    s.idle();
    assert_eq!(s.annotations("alpha.pdf"), 0);
}

#[test]
fn pages_are_moved_and_deleted_from_the_side_panel() {
    let mut s = Session::start();
    s.open("alpha");
    s.click("Page 3");
    s.click("Supprimer la page");
    s.idle();
    assert_eq!(s.page_count("alpha.pdf"), 2);
    s.until("deux pages", |s| s.ui.query_by_label("Page 3").is_none());
    let (one, two) = (s.ui.get_by_label("Page 1").rect(), s.ui.get_by_label("Page 2").rect());
    s.drag(one.center(), two.center_bottom() - vec2(0.0, 10.0));
    s.idle();
    let doc = pages::open(&s.docs.join("alpha.pdf")).unwrap();
    let first = doc.page_iter().next().unwrap();
    assert!(String::from_utf8_lossy(&doc.get_page_content(first)).contains("page deux"));
}

#[test]
fn documents_are_cut_and_pasted_into_another_folder() {
    let mut s = Session::start();
    std::fs::create_dir(s.docs.join("archives")).unwrap();
    s.click("alpha");
    s.click("Édition");
    s.click("Couper");
    let archives = s.docs.join("archives");
    s.app_mut().go_to(archives.clone());
    s.ui.run_steps(3);
    s.click("Coller");
    s.idle();
    assert!(archives.join("alpha.pdf").exists() && !s.docs.join("alpha.pdf").exists());
    s.click("Bureau");
    s.click("Précédent");
    assert_eq!(s.app().desktop.folder.as_ref(), Some(&s.docs));
    s.click("Édition");
    s.click("Annuler");
    s.idle();
    assert!(s.docs.join("alpha.pdf").exists());
}

#[test]
fn the_next_document_opens_without_going_back_to_the_desktop() {
    let mut s = Session::start();
    s.open("alpha");
    s.click("Affichage");
    s.click("Objet suivant");
    let beta = s.docs.join("beta.pdf");
    s.until("beta ouvert", |s| s.viewer().is_some_and(|v| v.ready() && v.path == beta));
    // Toujours sur le même onglet, d'où l'on revient au document précédent.
    s.click("Objet précédent");
    let alpha = s.docs.join("alpha.pdf");
    s.until("alpha ouvert", |s| s.viewer().is_some_and(|v| v.ready() && v.path == alpha));
    s.close();
    assert!(s.app().windows.is_empty() && s.ui.query_by_label("alpha").is_some());
}

#[test]
fn closing_a_document_keeps_the_desktop_and_writes_the_last_annotation() {
    let mut s = Session::start();
    s.open("alpha");
    let note = Annotation { shape: Shape::Note { at: [0.5, 0.5], text: "relire".into() }, color: [1.0, 0.8, 0.2], style: Default::default() };
    s.app_mut().windows[0].viewer.as_mut().unwrap().edits.push((0, Edit::Add(note)));
    s.close();
    s.idle();
    assert_eq!(s.annotations("alpha.pdf"), 1);
    s.until("le bureau", |s| s.app().windows.is_empty() && s.ui.query_by_label("beta").is_some());
}

#[test]
fn a_form_is_filled_with_the_keyboard_and_the_mouse() {
    let mut s = Session::start();
    let path = s.docs.join("alpha.pdf");
    let mut doc = Document::load(&path).unwrap();
    let page = doc.page_iter().next().unwrap();
    let mut fields = Vec::new();
    for (i, name) in ["nom", "ville", "accord"].into_iter().enumerate() {
        let y = 270 - 25 * i as i64;
        let kind = if name == "accord" { "Btn" } else { "Tx" };
        let field = dictionary! {
            "Type" => "Annot", "Subtype" => "Widget", "FT" => kind, "T" => lopdf::text_string(name),
            "Rect" => vec![20.into(), y.into(), if kind == "Btn" { 40 } else { 160 }.into(), (y + 20).into()],
        };
        fields.push(Object::from(doc.add_object(field)));
    }
    doc.get_dictionary_mut(page).unwrap().set("Annots", fields.clone());
    doc.catalog_mut().unwrap().set("AcroForm", dictionary! { "Fields" => fields });
    doc.save(&path).unwrap();

    s.open("alpha");
    s.until("le champ", |s| s.ui.query_by_label("nom").is_some());
    s.click("nom");
    s.ui.event(Event::Text("Zoé".into()));
    s.ui.run_steps(2);
    // Tab garde ce qui est écrit et passe au champ suivant.
    s.ui.key_press(Key::Tab);
    s.ui.run_steps(4);
    s.ui.event(Event::Text("Liège".into()));
    s.ui.run_steps(2);
    s.click("accord");
    let filled = |s: &Session| {
        let fields = liasse_core::forms::fields(&s.docs.join("alpha.pdf")).unwrap_or_default();
        fields.iter().map(|f| (f.value.clone(), f.on)).collect::<Vec<_>>()
    };
    s.until("les valeurs", |s| s.app().busy.is_none() && filled(s).len() == 3 && filled(s)[2].1);
    assert_eq!(filled(&s)[..2], [("Zoé".into(), false), ("Liège".into(), false)]);
}

#[test]
fn a_password_is_set_and_removed_from_the_window() {
    let mut s = Session::start();
    let path = s.docs.join("alpha.pdf");
    s.open("alpha");
    let fields = |s: &mut Session, labels: &[&str], text: &str| {
        for label in labels {
            s.click(label);
            s.ui.event(Event::Text(text.into()));
            s.ui.run_steps(2);
        }
    };
    s.click("Édition");
    s.click("Mot de passe");
    s.until("la fenêtre", |s| s.ui.query_by_label("Protéger").is_some());
    fields(&mut s, &["Mot de passe pour ouvrir le document", "Le même, encore une fois"], "été 26");
    s.click("Protéger");
    s.idle();
    assert!(liasse_core::protect::is_protected(&path).unwrap());
    // Le document reste ouvert, sans redemander ce qui vient d'être choisi.
    s.until("les pages", |s| s.viewer().is_some_and(Viewer::ready));

    s.click("Mot de passe");
    s.until("la fenêtre", |s| s.ui.query_by_label("Retirer").is_some());
    fields(&mut s, &["Mot de passe actuel"], "été 26");
    s.click("Retirer");
    s.idle();
    assert!(!liasse_core::protect::is_protected(&path).unwrap());
}

#[test]
fn the_simple_mode_keeps_a_few_big_buttons() {
    let mut s = Session::start();
    s.click("Aide");
    s.click("Mode simplifié");
    assert!(s.ui.query_by_label("Outils").is_none());
    s.click("alpha");
    s.click("Ouvrir");
    s.until("document ouvert", |s| s.viewer().is_some_and(Viewer::ready));
    s.click("Après");
    s.until("la page suivante", |s| s.viewer().unwrap().current == 1);
    // Tous les boutons tiennent dans la fenêtre, même en très grand.
    s.app_mut().set_scale(1.5);
    s.ui.run_steps(4);
    let back = s.ui.get_by_label("Tout voir").rect();
    assert!(back.right() <= 800.0 && back.width() > 60.0, "{back:?}");
    s.click("Tout voir");
    assert!(s.ui.query_by_label("Annotation").is_some());
}

#[test]
fn dates_to_pay_are_announced_then_settled() {
    let mut s = Session::start();
    let day = chrono::Local::now().date_naive() + chrono::Days::new(3);
    sample(&s.docs.join("eau.pdf"), &[&format!("A payer avant le {}", day.format("%d/%m/%Y"))]);
    s.click("Actualiser");
    s.until("le bandeau", |s| s.ui.query_by_label("Plus tard").is_some());
    s.click("Voir");
    s.click("C'est fait");
    assert!(s.app().settings.reminders[0].done);
    assert!(s.ui.query_by_label("C'est fait").is_none());
    s.click("Fermer");

    s.click("beta");
    s.click("Outils");
    s.click("Rappel");
    s.click("Garder");
    let reminder = &s.app().settings.reminders[1];
    assert_eq!((reminder.path.file_name().unwrap().to_str(), reminder.done), (Some("beta.pdf"), false));
}

#[test]
fn a_copy_is_found_and_deleted_but_never_the_last_one() {
    let mut s = Session::start();
    let copy = s.docs.join("copie.pdf");
    std::fs::copy(s.docs.join("alpha.pdf"), &copy).unwrap();
    s.click("Actualiser");
    s.until("la copie", |s| s.ui.query_by_label("copie").is_some() && s.app().indexing == 0);
    s.click("Outils");
    s.until("les deux copies", |s| s.app().engine.twins(std::slice::from_ref(&s.docs)).unwrap().len() == 1);
    s.click("Doublons");
    s.until("la liste", |s| s.ui.query_by_label("Copies exactes").is_some());
    s.ui.query_all_by_label("Supprimer").last().unwrap().click();
    s.ui.run_steps(3);
    s.idle();
    assert_eq!([copy.exists(), s.docs.join("alpha.pdf").exists()], [false, true]);
    assert!(s.ui.query_by_label("Copies exactes").is_none());
}

#[test]
fn help_finds_a_button_and_shows_its_tab() {
    let mut s = Session::start();
    s.ui.key_press(Key::F1);
    s.ui.run_steps(3);
    s.ui.event(Event::Text("réparer".into()));
    s.ui.run_steps(3);
    s.click("Onglet Outils");
    assert!(s.ui.query_by_label("Réparer un PDF").is_some());
}

#[test]
fn a_document_already_open_is_not_opened_twice() {
    let mut s = Session::start();
    let (alpha, beta) = (s.docs.join("alpha.pdf"), s.docs.join("beta.pdf"));
    for path in [&alpha, &beta, &alpha] {
        s.app_mut().open(path.clone());
        s.ui.run_steps(2);
    }
    assert_eq!(s.app().windows.len(), 2);
    // Supprimé depuis le bureau, un document ferme sa fenêtre ; l'autre reste.
    s.app_mut().delete(vec![beta]);
    s.idle();
    s.until("une seule fenêtre", |s| s.app().windows.len() == 1);
    assert_eq!(s.viewer().unwrap().path, alpha);
}

#[test]
fn a_renamed_document_stays_open() {
    let mut s = Session::start();
    s.open("alpha");
    let path = s.docs.join("alpha.pdf");
    s.app_mut().rename(path, "gamma".into());
    s.idle();
    assert_eq!(s.viewer().unwrap().path, s.docs.join("gamma.pdf"));
}

#[test]
fn scanned_pages_become_one_document_in_the_current_folder() {
    let mut s = Session::start();
    for shade in [0, 120] {
        let image = image::GrayImage::from_pixel(827, 1169, image::Luma([shade]));
        let page = pages::scanned_page(image.into(), 100).unwrap();
        s.app_mut().receive_page(page);
    }
    s.ui.run_steps(3);
    assert!(s.ui.query_by_label("2 pages numérisées.").is_some());
    s.click("Terminé : enregistrer");
    s.idle();
    let made = s.until_file("Numérisation");
    let doc = pages::open(&made).unwrap();
    assert_eq!(doc.page_iter().count(), 2);
    // Une feuille A4, à un point près.
    let page = doc.get_dictionary(doc.page_iter().next().unwrap()).unwrap();
    let height = page.get(b"MediaBox").unwrap().as_array().unwrap()[3].as_float().unwrap();
    assert!((height - 842.0).abs() < 1.0, "{height}");
    assert!(s.ui.query_by_label("Assistant de capture").is_none());
}

#[test]
fn a_scan_takes_the_name_and_folder_found_in_its_text() {
    use crate::devices::News;
    let mut s = Session::start();
    let folder = s.docs.join("Maison");
    std::fs::create_dir(&folder).unwrap();
    let page = |shade| pages::scanned_page(image::GrayImage::from_pixel(83, 117, image::Luma([shade])).into(), 10).unwrap();
    s.app_mut().receive_page(page(0));
    s.app_mut().device_news(News::Named { name: Some("Facture EDF, mars 2026".into()), folder: Some(folder.clone()) });
    s.ui.run_steps(3);
    assert!(s.ui.query_by_label("Ranger dans « Maison » d'après le contenu").is_some());
    // Un nom choisi à la main décide seul, mais le dossier reconnu reste proposé.
    s.app_mut().name_capture("voiture");
    s.ui.run_steps(3);
    assert!(s.ui.query_by_label("Ranger dans « Voiture » d'après le nom").is_some());
    assert!(s.ui.query_by_label("Ranger plutôt dans « Maison »").is_some());
    s.app_mut().name_capture("Facture EDF, mars 2026");
    s.ui.run_steps(3);
    s.click("Terminé : enregistrer");
    s.idle();
    assert!(folder.join("Facture EDF, mars 2026.pdf").exists());
}

#[test]
fn a_scan_goes_to_the_folder_of_its_name_and_undo_removes_it() {
    let mut s = Session::start();
    let page = || pages::scanned_page(image::GrayImage::from_pixel(83, 117, image::Luma([0])).into(), 10).unwrap();
    for (name, by_name) in [("adanev 12 25", true), ("adanev 01 26", true), ("adanev 02 26", false)] {
        s.app_mut().receive_page(page());
        s.app_mut().name_capture(name);
        s.ui.run_steps(3);
        if !by_name {
            s.click("Ranger dans « Adanev » d'après le nom");
        }
        s.click("Terminé : enregistrer");
        s.idle();
        let folder = if by_name { s.docs.join("Adanev") } else { s.docs.clone() };
        assert!(folder.join(format!("{name}.pdf")).exists(), "{name}");
    }
    for _ in 0..3 {
        let ctx = s.ui.ctx.clone();
        s.app_mut().execute(&ctx, crate::command::Command::Undo);
        s.idle();
    }
    assert!(!s.docs.join("Adanev").exists());
}

#[test]
fn a_refused_scan_offers_the_scanner_window_and_the_details() {
    use crate::devices::News;
    let mut s = Session::start();
    let page = pages::scanned_page(image::GrayImage::from_pixel(83, 117, image::Luma([0])).into(), 10).unwrap();
    s.app_mut().receive_page(page);
    assert!(s.ui.query_by_label("Copier les détails de l'erreur").is_none());
    s.app_mut().device_news(News::Scanned(Err("Le scanner a refusé.".into())));
    s.ui.run_steps(3);
    assert!(s.ui.query_by_label("Essayer avec la fenêtre du scanner").is_some());
    s.click("Copier les détails de l'erreur");
    s.ui.run_steps(3);
    // Les pages déjà reçues restent là.
    assert!(s.ui.query_by_label("1 page numérisée.").is_some());
}

/// Une fenêtre sans écran, dessinée par `liasse-paint` comme la vraie.
struct Offscreen {
    ctx: Context,
    app: App,
    partial: (Painter, Vec<u32>),
    whole: (Painter, Vec<u32>),
    textures: Textures,
    time: f64,
    _dir: tempfile::TempDir,
}

const SIZE: (usize, usize) = (1920, 1080);

impl Offscreen {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let docs = dir.path().join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        for i in 0..80 {
            sample(&docs.join(format!("document {i}.pdf")), &["facture", "suite"]);
        }
        Settings { roots: vec![Root { path: docs, ..Default::default() }], ..Default::default() }.save(dir.path()).unwrap();
        let ctx = Context::default();
        crate::theme::install(&ctx);
        let app = App::new(&ctx, dir.path().into()).unwrap();
        let screen = || (Painter::default(), vec![0; SIZE.0 * SIZE.1]);
        Self { ctx, app, partial: screen(), whole: screen(), textures: Textures::default(), time: 0.0, _dir: dir }
    }

    /// Dessine une image des deux façons ; rend le temps de chacune, calculs compris.
    fn frame(&mut self, events: Vec<Event>) -> [Duration; 2] {
        self.time += 0.016;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(SIZE.0 as f32, SIZE.1 as f32))),
            time: Some(self.time),
            events,
            max_texture_side: Some(16_384),
            ..Default::default()
        };
        let start = Instant::now();
        let app = &mut self.app;
        let mut output = self.ctx.run_ui(input, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        let interface = start.elapsed();
        let scale = output.pixels_per_point;
        self.textures.update(&output.textures_delta);
        let times = [(&mut self.partial, true), (&mut self.whole, false)].map(|((painter, pixels), kept)| {
            let start = Instant::now();
            let target = Target { pixels, width: SIZE.0, height: SIZE.1, kept };
            painter.paint(target, output.shapes.clone(), &self.textures, scale, |shapes| {
                self.ctx.tessellate(shapes, scale)
            });
            interface + start.elapsed()
        });
        self.textures.free(&output.textures_delta);
        output.textures_delta.clear();
        times
    }

    fn check(&self, what: &str) {
        let wrong = self.partial.1.iter().zip(&self.whole.1).position(|(a, b)| a != b);
        assert_eq!(wrong.map(|i| (i % SIZE.0, i / SIZE.0)), None, "{what}");
    }
}

/// Ne redessiner que ce qui change doit donner la même image que tout redessiner.
#[test]
fn partial_painting_gives_the_same_picture() {
    let mut s = Offscreen::start();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(4) {
        s.frame(vec![]);
        s.check("chargement");
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut hover = [Vec::new(), Vec::new()];
    for i in 0..240 {
        let t = i as f32 / 240.0;
        let at = Pos2::new(t * 1500.0, 60.0 + (t * 25.0).sin().abs() * 700.0);
        for (all, time) in hover.iter_mut().zip(s.frame(vec![Event::PointerMoved(at)])) {
            all.push(time);
        }
        s.check(&format!("souris en {at}"));
    }
    let mut scroll = [Vec::new(), Vec::new()];
    s.frame(vec![Event::PointerMoved(Pos2::new(900.0, 600.0))]);
    for i in 0..60 {
        let delta = vec2(0.0, if i < 30 { -40.0 } else { 40.0 });
        let wheel = Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            source: egui::MouseWheelSource::Unknown,
            delta,
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        };
        for (all, time) in scroll.iter_mut().zip(s.frame(vec![wheel])) {
            all.push(time);
        }
        s.check("défilement");
    }
    s.app.toast("Un message", true);
    for key in [Key::A, Key::F9, Key::F2, Key::Escape] {
        let modifiers = if key == Key::A { Modifiers::COMMAND } else { Modifiers::NONE };
        let event = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
        s.frame(vec![event(true)]);
        s.check(key.name());
        s.frame(vec![event(false)]);
        s.check(key.name());
    }
    for (name, times) in [("souris", hover), ("défilement", scroll)] {
        for (kind, mut times) in ["zones changées", "image entière"].into_iter().zip(times) {
            times.sort();
            let ms = |t: Duration| t.as_secs_f64() * 1000.0;
            println!("{name}, {kind} : {:.2} ms, au pire {:.2}", ms(times[times.len() / 2]), ms(times[times.len() - 1]));
        }
    }
    if let Some(path) = std::env::var_os("LIASSE_IMAGE") {
        let pixels = s.partial.1.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
        image::RgbImage::from_raw(SIZE.0 as u32, SIZE.1 as u32, pixels).unwrap().save(path).unwrap();
    }
}

#[test]
fn a_scan_is_retouched_from_its_window_and_undone() {
    let mut s = Session::start();
    let path = s.docs.join("scan.png");
    image::RgbImage::from_pixel(600, 800, image::Rgb([200, 190, 170])).save(&path).unwrap();
    s.app_mut().execute(&Context::default(), crate::command::Command::Refresh);
    s.until("le scan", |s| s.ui.query_by_label("scan").is_some());
    s.open("scan");
    let color = |path: &Path| image::open(path).unwrap().into_rgb8().get_pixel(300, 400).0;
    s.click("Retouche");
    s.click("Améliorer");
    s.idle();
    assert_eq!(color(&path), [255; 3]);
    s.click("Réglages");
    s.click("Annuler");
    s.click("Édition");
    s.click("Annuler");
    s.idle();
    assert_eq!(color(&path), [200, 190, 170]);
}

#[test]
fn a_new_version_is_offered_and_can_wait() {
    let mut s = Session::start();
    let answer = r#"{"tag_name":"v99.0.0","assets":[{"name":"Liasse-windows.zip","digest":"sha256:00",
        "browser_download_url":"https://github.com/SuMol26/PaperPort-Optimized/releases/download/v99.0.0/Liasse-windows.zip"}]}"#;
    let release = liasse_core::update::newer(answer.as_bytes(), env!("CARGO_PKG_VERSION"));
    s.app_mut().update_news(crate::update::News::Looked(release));
    s.ui.run_steps(3);
    // Rien n'a été demandé : aucune proposition.
    assert!(s.ui.query_by_label_contains("disponible").is_none());
    let release = liasse_core::update::newer(answer.as_bytes(), env!("CARGO_PKG_VERSION")).unwrap().unwrap();
    s.app_mut().update = crate::update::State::Offered(release);
    s.ui.run_steps(3);
    assert!(s.ui.query_by_label("La version 99.0.0 de Liasse est disponible.").is_some());
    s.click("Plus tard");
    assert!(s.ui.query_by_label_contains("disponible").is_none());
}

#[test]
fn originals_can_be_kept_and_pages_copied_between_documents() {
    let mut s = Session::start();
    s.app_mut().settings.keep_originals = true;
    let paths = vec![s.docs.join("alpha.pdf"), s.docs.join("beta.pdf")];
    s.app_mut().stack(paths);
    s.idle();
    assert_eq!((s.page_count("alpha - pile.pdf"), s.page_count("alpha.pdf"), s.page_count("beta.pdf")), (4, 3, 1));

    let context = s.app().ctx.clone();
    let run = |s: &mut Session, command| {
        // Les commandes visent la fenêtre du document, prêtée le temps d'une image.
        let app = s.app_mut();
        app.active = app.windows.last().unwrap().id;
        app.viewer = app.windows.last_mut().and_then(|w| w.viewer.take());
        app.execute(&context, command);
        let viewer = app.viewer.take();
        app.windows.last_mut().unwrap().viewer = viewer;
        s.ui.run_steps(3);
        s.idle();
    };
    s.open("beta");
    run(&mut s, crate::command::Command::CopyPages);
    s.until("pages copiées", |s| s.ui.query_by_label_contains("Pages copiées").is_some());
    run(&mut s, crate::command::Command::PastePages);
    assert_eq!(s.page_count("beta.pdf"), 2);
}

#[test]
fn a_rectangle_drawn_around_documents_chooses_them() {
    let mut s = Session::start();
    let area = s.ui.get_by_label("alpha").rect().union(s.ui.get_by_label("beta").rect());
    s.drag(area.right_bottom() + vec2(60.0, 40.0), area.left_top() + vec2(20.0, 20.0));
    assert_eq!(s.app().desktop.selected_in_order().len(), 2);
    s.drag(area.right_bottom() + vec2(60.0, 40.0), area.right_top() + vec2(-20.0, 20.0));
    assert_eq!(s.app().desktop.selected_in_order(), [s.docs.join("beta.pdf")]);
    s.ui.hover_at(area.right_bottom() + vec2(60.0, 40.0));
    s.ui.drag_at(area.right_bottom() + vec2(60.0, 40.0));
    s.ui.drop_at(area.right_bottom() + vec2(60.0, 40.0));
    s.ui.run_steps(3);
    assert!(s.app().desktop.selected_in_order().is_empty());
}

#[test]
fn folder_notes_are_given_to_new_documents_and_the_undone_is_redone() {
    let mut s = Session::start();
    let other = s.docs.parent().unwrap().join("recu.pdf");
    sample(&other, &["reçu"]);
    s.click("Outils");
    s.click("Notes du dossier");
    s.ui.get_by_label("Auteur").focus();
    s.ui.get_by_label("Auteur").type_text("Camille");
    s.ui.run_steps(3);
    s.click("Enregistrer");
    let docs = s.docs.clone();
    s.app_mut().import(vec![other], docs);
    s.idle();
    let added = s.docs.join("recu.pdf");
    let author = |path: &Path| {
        let doc = Document::load(path).unwrap();
        let info = doc.trailer.get_deref(b"Info", &doc).and_then(Object::as_dict).cloned();
        info.ok().and_then(|info| lopdf::decode_text_string(info.get(b"Author").ok()?).ok())
    };
    assert_eq!(author(&added).as_deref(), Some("Camille"));
    assert_eq!(author(&s.docs.join("alpha.pdf")), None);
    s.click("Édition");
    s.click("Annuler");
    s.idle();
    assert!(!added.exists());
    s.click("Rétablir");
    s.idle();
    assert_eq!(author(&added).as_deref(), Some("Camille"));
}

#[test]
fn documents_are_saved_in_other_formats() {
    use liasse_core::export::{Export, Format, Ink};
    let mut s = Session::start();
    let alpha = s.docs.join("alpha.pdf");
    let export = Export { format: Format::Jpeg, resolution: 72, ..Default::default() };
    let place = s.docs.join("image.jpg");
    s.app_mut().save_as(vec![alpha.clone()], export, place);
    s.idle();
    let pages = [1, 2, 3].map(|n| s.docs.join(format!("image - page {n}.jpg")));
    for page in &pages {
        assert_eq!(image::open(page).unwrap().width(), 200);
    }
    let tiff = s.docs.join("tout.tif");
    let export = Export { format: Format::Tiff, ink: Ink::BlackAndWhite, resolution: 144, ..Default::default() };
    s.app_mut().save_as(vec![alpha.clone()], export, tiff.clone());
    s.idle();
    assert_eq!(liasse_core::images::page_count(&tiff).unwrap(), 3);
    let docs = s.docs.clone();
    s.app_mut().save_as(vec![pages[0].clone(), alpha.clone()], Export::default(), docs);
    s.idle();
    // « alpha.pdf » existe déjà : jamais remplacé sans l'avoir demandé.
    assert!(s.docs.join("alpha (2).pdf").exists() && s.docs.join("image - page 1.pdf").exists());
}

#[test]
fn a_damaged_document_is_repaired() {
    let mut s = Session::start();
    let (alpha, broken) = (s.docs.join("alpha.pdf"), s.docs.join("casse.pdf"));
    // La table des objets manque, comme après une copie interrompue.
    let bytes = std::fs::read(&alpha).unwrap();
    let cut = bytes.windows(4).rposition(|w| w == b"xref").unwrap();
    let cut = bytes[..cut].windows(4).rposition(|w| w == b"xref").unwrap_or(cut);
    std::fs::write(&broken, &bytes[..cut]).unwrap();
    assert!(!pages::intact(&bytes[..cut]));
    s.until("le document abîmé", |s| s.ui.query_by_label("casse").is_some());
    s.click("casse");
    s.click("Outils");
    s.click("Réparer un PDF");
    s.idle();
    assert_eq!(pages::open(&broken).unwrap().page_iter().count(), 3);
    let repaired = std::fs::read(&broken).unwrap();
    assert!(pages::intact(&repaired));
    s.click("Réparer un PDF");
    s.idle();
    assert_eq!(std::fs::read(&broken).unwrap(), repaired);
}

#[test]
fn an_annotation_is_changed_copied_and_hidden() {
    let mut s = Session::start();
    s.open("alpha");
    let alpha = s.docs.join("alpha.pdf");
    let place = liasse_core::geom::Rect { x0: 40.0, y0: 100.0, x1: 160.0, y1: 160.0 };
    let shape = Shape::TextBox { rect: place, text: "à payer".into(), size: 12.0 };
    let note = Annotation { shape, color: [1.0, 0.0, 0.0], style: Default::default() };
    let window = s.app_mut().windows.last_mut().unwrap();
    window.viewer.as_mut().unwrap().edits.push((0, Edit::Add(note)));
    s.until("l'annotation écrite", |s| liasse_core::annot::read(&s.docs.join("alpha.pdf"), 0, 0).is_ok());
    s.idle();
    let window = s.app_mut().windows.last_mut().unwrap();
    window.viewer.as_mut().unwrap().selected_annotation = Some((0, 0));
    s.click("Annotation");
    s.click("Modifier");
    s.ui.get_by_label("Texte de l'annotation").focus();
    s.ui.get_by_label("Texte de l'annotation").type_text(" vite");
    s.ui.run_steps(3);
    s.click("Enregistrer");
    let text = |n: usize| liasse_core::annot::read(&alpha, 0, n).ok().and_then(|mut a| a.text_mut().cloned());
    s.until("le texte changé", |_| text(0).is_some_and(|t| t.contains("vite")));
    s.idle();
    let window = s.app_mut().windows.last_mut().unwrap();
    window.viewer.as_mut().unwrap().selected_annotation = Some((0, 0));
    s.ui.run_steps(2);
    s.click("Copier");
    s.click("Coller");
    s.until("la copie", |_| text(1).is_some());
    s.click("Masquer");
    assert!(s.viewer().unwrap().hide_notes);
}

#[test]
fn a_document_is_sent_to_word_and_undone() {
    let mut s = Session::start();
    std::fs::write(s.docs.join("alpha.docx"), b"deja la").unwrap();
    s.click("alpha");
    s.click("Objet");
    s.click("Convertir en Word");
    s.idle();
    // Le nom est pris : ce fichier-là n'est pas touché.
    let word = s.until_file("alpha (2).docx");
    assert!(std::fs::metadata(&word).unwrap().len() > 1000);
    assert_eq!(std::fs::read(s.docs.join("alpha.docx")).unwrap(), b"deja la");
    s.click("beta");
    s.click("Envoyer vers Excel");
    s.idle();
    let excel = s.until_file("beta.xlsx");
    s.ui.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    s.ui.run_steps(2);
    s.idle();
    assert!(word.exists() && !excel.exists());
}
