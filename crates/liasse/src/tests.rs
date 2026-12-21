//! Parcours complets dans l'interface, sans écran. Demande `LIASSE_PDFIUM_DIR`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{Context, Event, Key, Modifiers, Pos2, RawInput, Rect, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use liasse_core::pages;
use liasse_paint::{Painter, Target};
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
        let settings = Settings { roots: vec![Root { path: docs.clone(), color: 0 }], ..Default::default() };
        settings.save(&data).unwrap();
        let ui = Harness::builder().with_size(vec2(1200.0, 800.0)).build_ui_state(
            move |ui, app: &mut Option<App>| {
                let app = app.get_or_insert_with(|| {
                    crate::theme::install(ui.ctx());
                    App::new(ui.ctx(), data.clone()).unwrap()
                });
                app.logic(ui.ctx());
                app.ui(ui);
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
        self.until("document ouvert", |s| s.app().viewer.as_ref().is_some_and(|v| v.ready()));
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
    s.app_mut().viewer.as_mut().unwrap().tool = Tool::Highlight;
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
    s.until("beta ouvert", |s| s.app().viewer.as_ref().is_some_and(|v| v.ready() && v.path == beta));
    // Toujours sur le même onglet, d'où l'on revient au document précédent.
    s.click("Objet précédent");
    let alpha = s.docs.join("alpha.pdf");
    s.until("alpha ouvert", |s| s.app().viewer.as_ref().is_some_and(|v| v.ready() && v.path == alpha));
    s.click("Afficher le bureau");
    assert!(s.app().viewer.is_none());
}

/// Une fenêtre sans écran, dessinée par `liasse-paint` comme la vraie.
struct Offscreen {
    ctx: Context,
    app: App,
    partial: (Painter, Vec<u32>),
    whole: (Painter, Vec<u32>),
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
        Settings { roots: vec![Root { path: docs, color: 0 }], ..Default::default() }.save(dir.path()).unwrap();
        let ctx = Context::default();
        crate::theme::install(&ctx);
        let app = App::new(&ctx, dir.path().into()).unwrap();
        let screen = || (Painter::default(), vec![0; SIZE.0 * SIZE.1]);
        Self { ctx, app, partial: screen(), whole: screen(), time: 0.0, _dir: dir }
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
        let times = [(&mut self.partial, true), (&mut self.whole, false)].map(|((painter, pixels), kept)| {
            let start = Instant::now();
            let target = Target { pixels, width: SIZE.0, height: SIZE.1, kept };
            painter.paint(target, output.shapes.clone(), &output.textures_delta, scale, |shapes| {
                self.ctx.tessellate(shapes, scale)
            });
            interface + start.elapsed()
        });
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
