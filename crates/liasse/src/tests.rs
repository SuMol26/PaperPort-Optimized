//! Parcours complets dans l'interface, sans écran. Demande `LIASSE_PDFIUM_DIR`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{Key, Modifiers, Pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use liasse_core::pages;
use lopdf::{Document, Object, Stream, dictionary};

use crate::app::App;
use crate::settings::{Root, Settings};
use crate::viewer::Tool;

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
    ui: Harness<'static, App>,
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
        let settings = Settings { roots: vec![Root { path: docs.clone(), color: 0 }], ..Default::default() };
        settings.save(&data).unwrap();
        let ui = Harness::builder().with_size(vec2(1200.0, 800.0)).build_eframe(|cc| {
            crate::theme::install(&cc.egui_ctx);
            App::new(&cc.egui_ctx, data).unwrap()
        });
        let mut session = Self { ui, docs, _dir: dir };
        session.until("les éléments", |s| s.ui.query_by_label("alpha").is_some());
        session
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
        self.until("fin de l'opération", |s| s.ui.state().busy.is_none());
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
        self.until("document ouvert", |s| s.ui.state().viewer.as_ref().is_some_and(|v| v.ready()));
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
        s.ui.event(eframe::egui::Event::Text(c.to_string()));
        s.ui.run_steps(2);
    }
    assert_eq!(s.ui.state().search.text, "électricité fact");
    // L'indexation se fait en parallèle : la même recherche est relancée jusqu'à la réponse.
    s.until("le résultat", |s| s.ui.query_by_label("Résultat alpha.pdf").is_some());
    assert!(s.ui.query_by_label("Résultat beta.pdf").is_none());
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
    s.click("Séparer");
    s.idle();
    s.until("trois pages", |s| s.ui.query_by_label("alpha - page 3").is_some());
    assert!(!s.docs.join("alpha.pdf").exists());
    // Page 3, puis 1, puis 2.
    s.click("alpha - page 3");
    for page in ["alpha - page 1", "alpha - page 2"] {
        s.ui.get_by_label(page).click_modifiers(Modifiers::COMMAND);
        s.ui.run_steps(3);
    }
    s.click("Empiler");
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
    s.ui.state_mut().viewer.as_mut().unwrap().tool = Tool::Highlight;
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
    s.click("Supprimer");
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
