//! Vérifie les documents produits en les relisant avec PDFium, un autre moteur que
//! celui qui les écrit. Demande `LIASSE_PDFIUM_DIR` (voir le README).

use std::path::{Path, PathBuf};
use std::time::Duration;

use liasse_core::annot::{self, Align, Annotation, Edit, Map, Shape, Style};
use liasse_core::engine::{Engine, Event, OpenError, PageKey, SearchQuery, Target, ThumbKey};
use liasse_core::export::{Format, export_text};
use liasse_core::forms::{self, Field, FieldKind, Value};
use liasse_core::geom::Rect;
use liasse_core::index::Rules;
use liasse_core::library::{History, Stamp};
use liasse_core::pages::{self, Info};
use liasse_core::compose::{self, Corner, Numbering};
use liasse_core::pdfium;
use liasse_core::protect::{self, Protection};
use liasse_core::retouch::{Adjust, Op};
use liasse_devices::Word;
use lopdf::{Document, Object, Stream, dictionary};

/// PDF dont les pages (200 × 300 points) portent chacune un texte. Les attributs
/// communs sont sur le nœud parent, comme dans beaucoup de vrais fichiers.
fn sample(path: &Path, texts: &[&str]) {
    let mut doc = Document::with_version("1.5");
    let root = doc.new_object_id();
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        "Encoding" => "WinAnsiEncoding",
    });
    let kids: Vec<Object> = texts
        .iter()
        .map(|text| {
            let content = format!("BT /F1 12 Tf 20 250 Td ({text}) Tj ET");
            let content = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
            doc.add_object(dictionary! { "Type" => "Page", "Parent" => root, "Contents" => content })
                .into()
        })
        .collect();
    doc.objects.insert(
        root,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Count" => kids.len() as i64, "Kids" => kids,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 300.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        }),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root });
    doc.trailer.set("Root", catalog);
    doc.save(path).unwrap();
}

fn texts(bytes: &[u8]) -> Vec<String> {
    let doc = pdfium::get().unwrap().load_pdf_from_byte_slice(bytes, None).unwrap();
    doc.pages().iter().map(|p| p.text().unwrap().all().trim().to_owned()).collect()
}

fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a.pdf"), dir.path().join("b.pdf"));
    sample(&a, &["un", "deux", "trois"]);
    sample(&b, &["quatre", "cinq"]);
    (dir, a, b)
}

#[test]
fn stack_then_unstack_gives_the_pages_back() {
    let (dir, a, b) = setup();
    let stacked = pages::stack(&[&a, &b]).unwrap();
    assert_eq!(texts(&stacked), ["un", "deux", "trois", "quatre", "cinq"]);
    let path = dir.path().join("pile.pdf");
    std::fs::write(&path, &stacked).unwrap();
    let parts = pages::unstack(&path).unwrap();
    let parts: Vec<_> = parts.iter().map(|p| texts(p).join("|")).collect();
    assert_eq!(parts, ["un", "deux", "trois", "quatre", "cinq"]);
}

#[test]
fn delete_reorder_extract_insert() {
    let (_dir, a, b) = setup();
    assert_eq!(texts(&pages::delete(&a, &[1]).unwrap()), ["un", "trois"]);
    assert!(pages::delete(&a, &[0, 1, 2]).is_err());
    assert_eq!(texts(&pages::reorder(&a, &[2, 0, 1]).unwrap()), ["trois", "un", "deux"]);
    assert!(pages::reorder(&a, &[0, 0, 1]).is_err());
    assert_eq!(texts(&pages::extract(&a, &[2, 0]).unwrap()), ["trois", "un"]);
    assert_eq!(
        texts(&pages::insert_file(&a, &b, 1).unwrap()),
        ["un", "quatre", "cinq", "deux", "trois"]
    );
}

#[test]
fn deleted_pages_really_leave_the_file() {
    let (_dir, a, _) = setup();
    let doc = Document::load_mem(&pages::delete(&a, &[1]).unwrap()).unwrap();
    let left = doc.objects.values().any(|o| {
        o.as_stream()
            .and_then(|s| s.get_plain_content())
            .is_ok_and(|c| c.windows(6).any(|w| w == b"(deux)"))
    });
    assert!(!left);
}

#[test]
fn rotation_adds_up_and_survives_a_move() {
    let (_dir, a, _) = setup();
    let bytes = pages::rotate(&a, &[1], 90).unwrap();
    std::fs::write(&a, bytes).unwrap();
    std::fs::write(&a, pages::rotate(&a, &[1], 180).unwrap()).unwrap();
    std::fs::write(&a, pages::reorder(&a, &[1, 0, 2]).unwrap()).unwrap();
    let doc = pdfium::get().unwrap().load_pdf_from_file(&a, None).unwrap();
    let widths: Vec<_> = doc.pages().iter().map(|p| p.width().value).collect();
    assert_eq!(widths, [300.0, 200.0, 200.0]);
}

#[test]
fn properties_keep_accents() {
    let (_dir, a, _) = setup();
    let info = Info { title: "Été".into(), author: "Zoé 漢".into(), ..Default::default() };
    let bytes = pages::set_info(&a, &info).unwrap();
    let doc = pdfium::get().unwrap().load_pdf_from_byte_slice(&bytes, None).unwrap();
    use pdfium_render::prelude::PdfDocumentMetadataTagType as Tag;
    assert_eq!(doc.metadata().get(Tag::Title).unwrap().value(), "Été");
    assert_eq!(doc.metadata().get(Tag::Author).unwrap().value(), "Zoé 漢");
}

#[test]
fn a_jpeg_goes_into_the_pdf_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("photo.jpg");
    image::RgbImage::from_pixel(40, 20, image::Rgb([200, 30, 30])).save(&path).unwrap();
    let original = std::fs::read(&path).unwrap();
    let bytes = pages::image_to_pdf(&path).unwrap();
    assert!(bytes.windows(original.len()).any(|w| w == original));
    let doc = pdfium::get().unwrap().load_pdf_from_byte_slice(&bytes, None).unwrap();
    let page = doc.pages().get(0).unwrap();
    assert!((page.width().value / page.height().value - 2.0).abs() < 0.01);
}

#[test]
fn black_and_white_images_keep_their_pixels() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fax.png");
    let image = image::GrayImage::from_fn(21, 9, |x, _| image::Luma([if x < 10 { 0 } else { 255 }]));
    image.save(&path).unwrap();
    std::fs::write(dir.path().join("fax.pdf"), pages::image_to_pdf(&path).unwrap()).unwrap();
    let (page, _) = render(&dir.path().join("fax.pdf"), 0, 210);
    assert!(page.get_pixel(50, 45)[0] < 10 && page.get_pixel(160, 45)[0] > 245);
}

fn engine() -> (tempfile::TempDir, Engine) {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::start(dir.path(), || {}).unwrap();
    (dir, engine)
}

fn wait<T>(engine: &Engine, mut pick: impl FnMut(Event) -> Option<T>) -> T {
    loop {
        let event = engine.wait(Duration::from_secs(20)).expect("aucun résultat");
        if let Some(found) = pick(event) {
            return found;
        }
    }
}

fn render(path: &Path, page: usize, width: u32) -> (image::RgbaImage, liasse_core::engine::PageData) {
    let (_dir, engine) = engine();
    let key = PageKey { path: path.into(), stamp: Stamp::of(path).unwrap(), page, width, notes: true };
    engine.want(vec![], vec![key]);
    wait(&engine, |e| match e {
        Event::Page { image, data, .. } => Some((image.unwrap(), data.unwrap())),
        _ => None,
    })
}

#[test]
fn annotations_show_where_they_were_drawn_on_rotated_pages() {
    for turn in [0, 90, 180, 270] {
        let (_dir, a, _) = setup();
        std::fs::write(&a, pages::rotate(&a, &[0], turn).unwrap()).unwrap();
        let (_, data) = render(&a, 0, 100);
        let area = Rect { x0: 0.5, y0: 0.6, x1: 0.8, y1: 0.8 };
        let edit = Edit::Add(Annotation {
            shape: Shape::Highlight(data.geom.rect_to_pdf(area)),
            color: [1.0, 1.0, 0.0],
            style: Style::default(),
        });
        std::fs::write(&a, annot::apply(&a, &[(0, edit.clone())]).unwrap()).unwrap();
        let (image, data) = render(&a, 0, 400);
        let at = |x: f32, y: f32| {
            image.get_pixel((x * image.width() as f32) as u32, (y * image.height() as f32) as u32).0
        };
        assert_eq!(at(0.65, 0.7), [255, 255, 0, 255], "rotation {turn}");
        assert_eq!(at(0.45, 0.7), [255, 255, 255, 255], "rotation {turn}");
        assert_eq!(data.annotations.len(), 1);
        let seen = data.geom.rect_to_view(data.annotations[0].rect);
        assert!((seen.x0 - area.x0).abs() < 0.01 && (seen.y1 - area.y1).abs() < 0.01);
    }
}

#[test]
fn every_annotation_can_be_added_moved_and_deleted() {
    let (_dir, a, _) = setup();
    let rect = Rect { x0: 30.0, y0: 100.0, x1: 130.0, y1: 150.0 };
    let shapes = [
        Shape::Highlight(rect),
        Shape::Rectangle { rect, width: 2.0 },
        Shape::Ink { strokes: vec![vec![[30.0, 100.0], [60.0, 140.0], [90.0, 100.0]]], width: 2.0 },
        Shape::Line { from: [30.0, 100.0], to: [130.0, 150.0], width: 2.0, arrow: true },
        Shape::TextBox { rect, text: "Payé (été) \\ 20 €".into(), size: 11.0 },
        Shape::Note { at: [100.0, 200.0], text: "à vérifier".into() },
        Shape::Stamp { rect, text: "APPROUVÉ".into() },
    ];
    let count = shapes.len();
    let (blank, _) = render(&a, 1, 400);
    for shape in shapes {
        let edit = Edit::Add(Annotation { shape, color: [0.8, 0.1, 0.1], style: Style::default() });
        std::fs::write(&a, annot::apply(&a, &[(1, edit.clone())]).unwrap()).unwrap();
        let (now, _) = render(&a, 1, 400);
        assert_ne!(now, blank, "{edit:?} ne se voit pas");
    }
    let (_, before) = render(&a, 1, 100);
    assert_eq!(before.annotations.len(), count);
    assert_eq!(before.annotations[4].contents, "Payé (été) \\ 20 €");
    for index in 0..count {
        let edit = Edit::Map { index, map: Map::shift([10.0, -5.0]) };
        std::fs::write(&a, annot::apply(&a, &[(1, edit.clone())]).unwrap()).unwrap();
    }
    let (_, after) = render(&a, 1, 100);
    for (b, a) in before.annotations.iter().zip(&after.annotations) {
        assert!((a.rect.x0 - b.rect.x0 - 10.0).abs() < 0.01 && (a.rect.y0 - b.rect.y0 + 5.0).abs() < 0.01);
    }
    for _ in 0..count {
        std::fs::write(&a, annot::apply(&a, &[(1, Edit::Delete(0))]).unwrap()).unwrap();
    }
    assert_eq!(render(&a, 1, 400).0, blank);
}

#[test]
fn an_annotation_is_read_again_changed_and_resized() {
    let (dir, a, _) = setup();
    let rect = Rect { x0: 30.0, y0: 100.0, x1: 130.0, y1: 150.0 };
    let save = |edit: Edit| std::fs::write(&a, annot::apply(&a, &[(1, edit)]).unwrap()).unwrap();
    let style = Style { opacity: 0.5, bold: true, align: Align::Right, bare: true, ..Style::default() };
    let shape = Shape::TextBox { rect, text: "à payer".into(), size: 14.0 };
    let mut note = Annotation { shape, color: [0.0, 0.0, 1.0], style };
    save(Edit::Add(note.clone()));
    assert_eq!(annot::read(&a, 1, 0).unwrap(), note);
    *note.text_mut().unwrap() = "payé".into();
    save(Edit::Change { index: 0, annotation: note.clone() });
    let larger = Rect { x1: 180.0, y0: 80.0, ..rect };
    save(Edit::Map { index: 0, map: Map::between(rect, larger) });
    note.shape = Shape::TextBox { rect: larger, text: "payé".into(), size: 14.0 };
    let Shape::TextBox { rect: now, text, size } = annot::read(&a, 1, 0).unwrap().shape else { panic!() };
    assert_eq!((text.as_str(), size), ("payé", 14.0));
    assert!((now.x1 - 180.0).abs() < 0.1 && (now.y0 - 80.0).abs() < 0.1);

    // Une image posée comme tampon, étirée sans être relue.
    let file = dir.path().join("signature.png");
    image::RgbaImage::from_fn(40, 20, |x, _| image::Rgba([200, 0, 0, if x < 20 { 255 } else { 0 }])).save(&file).unwrap();
    let picture = Shape::Picture { rect: Rect { x0: 20.0, y0: 200.0, x1: 60.0, y1: 220.0 }, file: file.clone() };
    save(Edit::Add(Annotation { shape: picture, color: [0.0; 3], style: Style::default() }));
    std::fs::remove_file(file).unwrap();
    save(Edit::Map { index: 1, map: Map { scale: [2.0, 2.0], shift: [0.0, -200.0] } });
    let (image, data) = render(&a, 1, 400);
    let r = data.geom.rect_to_view(data.annotations[1].rect);
    let at = |x: f32| {
        let y = (r.y0 + r.y1) / 2.0;
        image.get_pixel((x * image.width() as f32) as u32, (y * image.height() as f32) as u32).0
    };
    assert_eq!(at(r.x0 + (r.x1 - r.x0) * 0.25), [200, 0, 0, 255]);
    assert_eq!(at(r.x0 + (r.x1 - r.x0) * 0.75), [255, 255, 255, 255]);
}

#[test]
fn protected_documents_open_with_their_password_and_refuse_edits() {
    let (_dir, a, _) = setup();
    let mut doc = Document::load(&a).unwrap();
    let id = Object::string_literal("0123456789abcdef");
    doc.trailer.set("ID", vec![id.clone(), id]);
    let state = lopdf::EncryptionState::try_from(lopdf::EncryptionVersion::V2 {
        document: &doc,
        owner_password: "maître",
        user_password: "secret",
        key_length: 128,
        permissions: lopdf::Permissions::all(),
    })
    .unwrap();
    doc.encrypt(&state).unwrap();
    doc.save(&a).unwrap();

    let (_dir2, engine) = engine();
    let stamp = Stamp::of(&a).unwrap();
    let opened = |password: Option<&str>| {
        engine.open(a.clone(), stamp, password.map(str::to_owned));
        wait(&engine, |e| match e {
            Event::Opened { result, .. } => Some(result),
            _ => None,
        })
    };
    assert!(matches!(opened(None), Err(OpenError::Password)));
    assert!(matches!(opened(Some("faux")), Err(OpenError::Password)));
    assert_eq!(opened(Some("secret")).unwrap().sizes.len(), 3);
    assert!(pages::rotate(&a, &[0], 90).is_err());
}

#[test]
fn a_password_is_set_then_removed() {
    let (_dir, a, _) = setup();
    let opened = |password: Option<&str>| {
        let doc = pdfium::get().unwrap().load_pdf_from_file(&a, password).ok()?;
        let state = Document::load_with_options(&a, lopdf::LoadOptions::with_password(password.unwrap_or_default())).unwrap();
        let printable = state.encryption_state.is_none_or(|s| s.permissions().contains(lopdf::Permissions::PRINTABLE));
        Some((doc.pages().iter().map(|p| p.text().unwrap().all().trim().to_owned()).collect::<Vec<_>>(), printable))
    };
    let pages = ["un", "deux", "trois"].map(String::from).to_vec();
    pages::set_info(&a, &Info { title: "Été".into(), ..Default::default() }).and_then(|b| Ok(std::fs::write(&a, b)?)).unwrap();

    let lock = |protection: &Protection| std::fs::write(&a, protect::protect(&a, protection).unwrap()).unwrap();
    lock(&Protection { open: "clé d'été".into(), ..Default::default() });
    assert!(protect::is_protected(&a).unwrap());
    assert!(pages::intact(&std::fs::read(&a).unwrap()));
    assert_eq!(opened(None), None);
    assert_eq!(opened(Some("clé d'ete")), None);
    assert_eq!(opened(Some("clé d'été")), Some((pages.clone(), true)));
    assert!(protect::protect(&a, &Protection { open: "autre".into(), ..Default::default() }).is_err());
    assert!(protect::unprotect(&a, "faux").is_err());
    std::fs::write(&a, protect::unprotect(&a, "clé d'été").unwrap()).unwrap();
    assert!(!protect::is_protected(&a).unwrap());
    assert_eq!(opened(None), Some((pages.clone(), true)));
    let doc = pages::open(&a).unwrap();
    let info = doc.trailer.get_deref(b"Info", &doc).unwrap().as_dict().unwrap();
    assert_eq!(lopdf::decode_text_string(info.get(b"Title").unwrap()).unwrap(), "Été");

    // Libre à la lecture, mais pas à l'impression.
    let limited = Protection { print: false, ..Default::default() };
    assert!(protect::protect(&a, &limited).is_err());
    assert!(protect::protect(&a, &Protection { open: "x".into(), master: "x".into(), ..limited.clone() }).is_err());
    lock(&Protection { master: "maître".into(), ..limited });
    assert_eq!(opened(None), Some((pages, false)));
    for wrong in ["", "faux"] {
        assert!(protect::unprotect(&a, wrong).is_err());
    }
    let free = protect::unprotect(&a, "maître").unwrap();
    assert_eq!(texts(&free).len(), 3);
}

/// Formulaire : nom, prix, port et total calculé, case, deux choix liés, liste.
fn form(path: &Path) {
    sample(path, &["Formulaire"]);
    let mut doc = Document::load(path).unwrap();
    let page = doc.page_iter().next().unwrap();
    let mut widgets: Vec<Object> = Vec::new();
    let mut place = |doc: &mut Document, y: i64, mut dict: lopdf::Dictionary| {
        dict.set("Type", "Annot");
        dict.set("Subtype", "Widget");
        dict.set("Rect", vec![80.into(), y.into(), if dict.has(b"Small") { 95 } else { 180 }.into(), (y + 15).into()]);
        dict.remove(b"Small");
        dict.set("MK", dictionary! { "BC" => vec![0.into()] });
        let id = doc.add_object(dict);
        widgets.push(id.into());
        id
    };
    let text = |t: &str| lopdf::text_string(t);
    let name = place(&mut doc, 220, dictionary! { "FT" => "Tx", "T" => text("nom"), "TU" => text("Prénom et nom") });
    let js = |code: &str| dictionary! { "S" => "JavaScript", "JS" => text(code) };
    let format = js("AFNumber_Format(2, 3, 0, 0, \" €\", false);");
    let price = place(&mut doc, 200, dictionary! { "FT" => "Tx", "T" => text("prix"), "AA" => dictionary! { "F" => format.clone() } });
    let carriage = place(&mut doc, 180, dictionary! { "FT" => "Tx", "T" => text("port") });
    let sum = js("AFSimple_Calculate(\"SUM\", new Array (\"prix\", \"port\"));");
    let total = place(&mut doc, 160, dictionary! { "FT" => "Tx", "Ff" => 1, "T" => text("total"), "AA" => dictionary! { "F" => format, "C" => sum } });
    let agree = place(&mut doc, 140, dictionary! { "Small" => true, "FT" => "Btn", "T" => text("accord") });
    let group = doc.new_object_id();
    let choices = [120, 100].map(|y| place(&mut doc, y, dictionary! { "Small" => true, "Parent" => group }));
    doc.objects.insert(group, Object::Dictionary(dictionary! {
        "FT" => "Btn", "Ff" => 1 << 15, "T" => text("civilité"), "Kids" => choices.map(Object::from).to_vec(),
    }));
    let options = vec![Object::Array(vec![text("FR"), text("France")]), Object::Array(vec![text("BE"), text("Belgique")])];
    let country = place(&mut doc, 80, dictionary! { "FT" => "Ch", "Ff" => 1 << 17, "T" => text("pays"), "Opt" => options });
    doc.get_dictionary_mut(page).unwrap().set("Annots", widgets);
    let fields = [name, price, carriage, total, agree, group, country].map(Object::from).to_vec();
    let form = dictionary! { "Fields" => fields, "DA" => Object::string_literal("/Helv 0 Tf 0 0 1 rg"), "CO" => vec![total.into()], "XFA" => text("ancien") };
    let form = doc.add_object(form);
    doc.catalog_mut().unwrap().set("AcroForm", form);
    doc.save(path).unwrap();
}

#[test]
fn a_form_is_filled_and_its_total_follows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("formulaire.pdf");
    form(&path);
    let before = forms::fields(&path).unwrap();
    assert_eq!(before.len(), 8);
    assert_eq!((before[0].label.as_str(), before[3].locked), ("Prénom et nom", true));
    assert!(matches!(&before[7].kind, FieldKind::List { options, free: false } if options[1] == ["BE", "Belgique"]));

    let text = |t: &str| Value::Text(t.into());
    let fill = |edits: Vec<(usize, Value)>| -> Vec<Field> {
        let edits: Vec<_> = edits.into_iter().map(|(index, value)| (0, Edit::Fill { index, value })).collect();
        std::fs::write(&path, annot::apply(&path, &edits).unwrap()).unwrap();
        forms::fields(&path).unwrap()
    };
    let after = fill(vec![
        (0, text("Zoé (Œuvres)")),
        (1, text("1 234,50")),
        (2, text("0,25")),
        (4, Value::On(true)),
        (5, Value::On(true)),
        (7, text("Belgique")),
    ]);
    let values: Vec<&str> = after.iter().map(|f| f.value.as_str()).collect();
    assert_eq!(values[..4], ["Zoé (Œuvres)", "1 234,50", "0,25", "1234.75"]);
    assert_eq!(values[7], "BE");
    assert_eq!(after.iter().map(|f| f.on).collect::<Vec<_>>(), [false, false, false, false, true, true, false, false]);
    // L'autre choix efface le premier ; une case se décoche.
    let after = fill(vec![(6, Value::On(true)), (4, Value::On(false))]);
    assert_eq!(after.iter().map(|f| f.on).collect::<Vec<_>>(), [false, false, false, false, false, false, true, false]);
    assert!(annot::apply(&path, &[(0, Edit::Fill { index: 3, value: text("7") })]).is_err());

    // PDFium montre chaque valeur à sa place, et rien dans la case décochée.
    let (filled, data) = render(&path, 0, 400);
    for (i, field) in after.iter().enumerate() {
        // Sans le contour.
        let r = data.geom.rect_to_view(field.rect.expand(-2.0));
        let [w, h] = [filled.width() as f32, filled.height() as f32];
        let ink = filled.enumerate_pixels().filter(|(x, y, p)| r.contains([*x as f32 / w, *y as f32 / h]) && p.0 != [255; 4]);
        assert_eq!(ink.count() > 4, field.on || !matches!(field.kind, FieldKind::Check | FieldKind::Radio), "champ {i}");
    }
    assert!(!pages::open(&path).unwrap().objects.values().any(|o| o.as_dict().is_ok_and(|d| d.has(b"XFA"))));
}

#[test]
fn library_is_indexed_searched_and_kept_up_to_date() {
    let (_data, engine) = engine();
    let docs = tempfile::tempdir().unwrap();
    let path = docs.path().join("facture.pdf");
    sample(&path, &["Electricite de mars", "Total"]);
    std::fs::write(docs.path().join("abime.pdf"), b"%PDF-1.4 rien").unwrap();
    let root = docs.path().to_path_buf();
    let search = |text: &str| {
        engine.search(SearchQuery { text: text.into(), scope: vec![root.clone()], rules: Rules::default() });
        wait(&engine, |e| match e {
            Event::Search { hits, .. } => Some(hits.unwrap()),
            _ => None,
        })
    };
    let settle = || {
        engine.sync(vec![root.clone()]);
        wait(&engine, |e| matches!(e, Event::Indexing { left: 0 }).then_some(()));
    };
    settle();
    std::thread::sleep(Duration::from_millis(300));
    let hits = search("électricité total");
    assert_eq!((hits.len(), hits[0].pages), (1, 2));
    assert!(hits[0].snippet.contains('\u{1}'));
    assert_eq!(search("abime").len(), 1);
    std::fs::remove_file(&path).unwrap();
    settle();
    assert!(search("electricite").is_empty());
}

#[test]
fn an_open_document_can_be_replaced_and_deleted() {
    let (dir, a, _) = setup();
    let (_data, engine) = engine();
    let mut history = History::new(dir.path().join("undo")).unwrap().without_trash();
    engine.open(a.clone(), Stamp::of(&a).unwrap(), None);
    wait(&engine, |e| matches!(e, Event::Opened { result: Ok(_), .. }).then_some(()));
    let bytes = pages::delete(&a, &[0]).unwrap();
    engine.release(&a);
    history.replace("Supprimer", &a, &bytes).unwrap();
    assert_eq!(texts(&std::fs::read(&a).unwrap()), ["deux", "trois"]);
    history.undo().unwrap();
    assert_eq!(texts(&std::fs::read(&a).unwrap()), ["un", "deux", "trois"]);
    engine.open(a.clone(), Stamp::of(&a).unwrap(), None);
    wait(&engine, |e| matches!(e, Event::Opened { result: Ok(_), .. }).then_some(()));
    engine.release(&a);
    history.delete(std::slice::from_ref(&a)).unwrap();
    assert!(!a.exists());
}

#[test]
fn thumbnails_come_back_from_the_cache() {
    let (_dir, a, _) = setup();
    let data = tempfile::tempdir().unwrap();
    let stamp = Stamp::of(&a).unwrap();
    let key = ThumbKey { path: a.clone(), page: 0, stamp };
    let fetch = || {
        let engine = Engine::start(data.path(), || {}).unwrap();
        engine.want(vec![key.clone()], vec![]);
        wait(&engine, |e| match e {
            Event::Thumb { image, pages, .. } => Some((image.unwrap(), pages)),
            _ => None,
        })
    };
    let (first, pages) = fetch();
    assert_eq!((first.width(), first.height(), pages), (256, 384, 3));
    // Le fichier n'est plus lisible : seule la version en cache peut répondre.
    std::fs::write(&a, b"").unwrap();
    assert_eq!(fetch().1, 3);
}

#[test]
fn find_reports_positions_on_the_right_page() {
    let (_dir, a, _) = setup();
    let (_data, engine) = engine();
    let stamp = Stamp::of(&a).unwrap();
    engine.find(a.clone(), stamp, "TROIS".into(), Rules::default(), 0, 3);
    let (page, rects) = wait(&engine, |e| match e {
        Event::Found { page, rects, .. } => Some((page, rects)),
        _ => None,
    });
    assert_eq!((page, rects.len()), (2, 1));
    // Le texte est à 20 points du bord gauche et 250 du bas, sur 200 × 300.
    assert!((rects[0].x0 - 0.1).abs() < 0.02 && rects[0].y1 > 0.12 && rects[0].y1 < 0.2);
}

#[test]
fn bookmarks_and_links_lead_somewhere() {
    let (_dir, a, _) = setup();
    let mut doc = Document::load(&a).unwrap();
    let kids: Vec<_> = doc.get_pages().into_values().collect();
    let go = |page: usize| Object::Array(vec![kids[page].into(), "Fit".into()]);
    let (root, one, inside, two) = (doc.new_object_id(), doc.new_object_id(), doc.new_object_id(), doc.new_object_id());
    let title = |t: &str| lopdf::text_string(t);
    doc.set_object(root, dictionary! { "First" => one, "Last" => two, "Count" => 3 });
    doc.set_object(one, dictionary! {
        "Title" => title("Début"), "Parent" => root, "Next" => two, "First" => inside, "Last" => inside, "Count" => 1,
        "Dest" => go(0),
    });
    doc.set_object(inside, dictionary! {
        "Title" => title("Milieu"), "Parent" => one,
        "A" => dictionary! { "S" => "GoTo", "D" => go(1) },
    });
    // Revient au premier : la lecture ne doit pas tourner sans fin.
    doc.set_object(two, dictionary! { "Title" => title("Fin"), "Parent" => root, "Prev" => one, "Next" => one });
    let link = |action: lopdf::Dictionary, x: i64| {
        Object::Dictionary(dictionary! {
            "Type" => "Annot", "Subtype" => "Link", "A" => action,
            "Rect" => vec![x.into(), 10.into(), (x + 20).into(), 30.into()],
        })
    };
    let links = vec![
        link(dictionary! { "S" => "URI", "URI" => title("https://example.org/a") }, 10),
        link(dictionary! { "S" => "GoTo", "D" => go(2) }, 40),
        link(dictionary! { "S" => "URI", "URI" => title("file:///c:/windows/notepad.exe") }, 70),
        link(dictionary! { "S" => "Launch", "F" => title("notepad.exe") }, 100),
    ];
    doc.get_object_mut(kids[0]).unwrap().as_dict_mut().unwrap().set("Annots", links);
    doc.catalog_mut().unwrap().set("Outlines", root);
    doc.save(&a).unwrap();

    let (_data, engine) = engine();
    let stamp = Stamp::of(&a).unwrap();
    engine.open(a.clone(), stamp, None);
    let marks = wait(&engine, |e| match e {
        Event::Opened { result, .. } => Some(result.unwrap().marks),
        _ => None,
    });
    let first: Vec<_> = marks.iter().take(3).map(|m| (m.title.as_str(), m.depth, m.page)).collect();
    assert_eq!(first, [("Début", 0, Some(0)), ("Milieu", 1, Some(1)), ("Fin", 0, None)]);
    assert!(marks.len() <= 5000);
    engine.want(vec![], vec![PageKey { path: a.clone(), stamp, page: 0, width: 200, notes: true }]);
    let data = wait(&engine, |e| match e {
        Event::Page { data, .. } => data,
        _ => None,
    });
    let targets: Vec<_> = data.links.iter().map(|l| (l.rect.x0, l.target.clone())).collect();
    assert_eq!(targets, [(10.0, Target::Web("https://example.org/a".into())), (40.0, Target::Page(2))]);
}

#[test]
fn pages_are_measured_and_rendered_for_the_printer() {
    let (dir, a, _) = setup();
    let (_data, engine) = engine();
    let stamp = Stamp::of(&a).unwrap();
    let sizes = engine.sizes(&a, stamp).unwrap();
    assert_eq!(sizes[0], [200.0, 300.0]);
    let page = engine.render(&a, stamp, sizes.len() - 1, 400).unwrap();
    assert_eq!(page.dimensions(), (400, 600));
    assert!(page.pixels().any(|p| p.0[0] < 100) && page.pixels().any(|p| p.0 == [255; 3]));
    let photo = dir.path().join("photo.png");
    image::RgbImage::from_pixel(300, 100, image::Rgb([10, 20, 30])).save(&photo).unwrap();
    let stamp = Stamp::of(&photo).unwrap();
    assert_eq!(engine.sizes(&photo, stamp).unwrap(), [[300.0, 100.0]]);
    assert_eq!(engine.render(&photo, stamp, 0, 150).unwrap().dimensions(), (150, 50));
}

#[test]
fn a_word_document_gets_a_preview_of_its_first_page() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bail.docx");
    let mut archive = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    archive.start_file("word/document.xml", zip::write::SimpleFileOptions::default()).unwrap();
    let text = "<w:p><w:r><w:t>Le loyer est payable le premier du mois.</w:t></w:r></w:p>".repeat(8);
    write!(archive, "<w:document><w:body>{text}</w:body></w:document>").unwrap();
    // Un aperçu tout blanc ne vaut pas mieux que rien.
    let mut blank = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(200, 280, image::Rgb([255; 3])).write_to(&mut blank, image::ImageFormat::Png).unwrap();
    archive.start_file("docProps/thumbnail.png", zip::write::SimpleFileOptions::default()).unwrap();
    archive.write_all(blank.get_ref()).unwrap();
    archive.finish().unwrap();

    let (_data, engine) = engine();
    let key = ThumbKey { stamp: Stamp::of(&path).unwrap(), path, page: 0 };
    engine.want(vec![key], vec![]);
    let image = wait(&engine, |e| match e {
        Event::Thumb { image, .. } => Some(image.unwrap()),
        _ => None,
    });
    assert_eq!(image.height(), 384);
    let ink = image.pixels().filter(|p| p.0[0] < 160).count();
    assert!(ink > 200, "{ink} pixels foncés");
}

/// Image et PDF d'une page numérisée : le même texte, en pixels seulement.
fn scanned(folder: &Path) -> [PathBuf; 2] {
    let source = folder.join("source.pdf");
    sample(&source, &["Facture numero 2026"]);
    let (image, _) = render(&source, 0, 1600);
    std::fs::remove_file(&source).unwrap();
    let picture = folder.join("photo.png");
    image::DynamicImage::from(image).into_rgb8().save(&picture).unwrap();
    let pdf = folder.join("scan.pdf");
    std::fs::write(&pdf, pages::image_to_pdf(&picture).unwrap()).unwrap();
    [picture, pdf]
}

fn scans_are_read(engine: &Engine, root: &Path, scans: &[PathBuf; 2]) {
    engine.sync(vec![root.to_path_buf()]);
    wait(engine, |e| match e {
        Event::Reading { left: 0, ready: true } => Some(()),
        Event::Reading { ready: false, .. } => panic!("aucun lecteur de texte"),
        _ => None,
    });
    engine.search(SearchQuery { text: "facture 2026".into(), scope: vec![root.into()], rules: Rules::default() });
    let mut hits = wait(engine, |e| match e {
        Event::Search { hits, .. } => Some(hits.unwrap().into_iter().map(|h| h.path).collect::<Vec<_>>()),
        _ => None,
    });
    hits.sort();
    assert_eq!(hits, scans);
    for path in scans {
        let stamp = Stamp::of(path).unwrap();
        engine.find(path.clone(), stamp, "facture".into(), Rules::default(), 0, 1);
        let rects = wait(engine, |e| match e {
            Event::Found { rects, .. } => Some(rects),
            Event::FindDone { .. } => panic!("introuvable dans {}", path.display()),
            _ => None,
        });
        // Le texte commence à 20 points du bord, sur une page de 200 × 300.
        assert_eq!(rects.len(), 1);
        assert!((rects[0].x0 - 0.1).abs() < 0.03 && (rects[0].y1 - 0.167).abs() < 0.03, "{:?}", rects[0]);
        engine.text(path.clone(), stamp, 0, Some(Rect { x0: 0.0, y0: 0.1, x1: 1.0, y1: 0.2 }));
        let text = wait(engine, |e| match e {
            Event::Text { text } => Some(text),
            _ => None,
        });
        assert_eq!(text.trim(), "Facture numero 2026");
    }
}

#[test]
fn scanned_pages_are_read_then_found() {
    let (data, docs) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let scans = scanned(docs.path());
    let engine = Engine::start_with(data.path(), || {}, || {
        Ok(Box::new(|image| {
            assert!(image.pixels().any(|p| p.0[0] < 90), "page blanche");
            let word = |text: &str, x: f32| Word { text: text.into(), area: [x, 0.13, x + 0.15, 0.17], line: 0 };
            Ok(vec![word("Facture", 0.1), word("numero", 0.3), word("2026", 0.5)])
        }))
    });
    scans_are_read(&engine.unwrap(), docs.path(), &scans);
}

/// Avec la vraie reconnaissance de texte de Windows.
#[cfg(windows)]
#[test]
fn windows_reads_scanned_pages() {
    let docs = tempfile::tempdir().unwrap();
    let scans = scanned(docs.path());
    let (_data, engine) = engine();
    let start = std::time::Instant::now();
    scans_are_read(&engine, docs.path(), &scans);
    let language = liasse_devices::ocr::Reader::open().unwrap().language().unwrap();
    println!("LECTURE DU TEXTE : langue {language}, deux pages en {} ms", start.elapsed().as_millis());
}

#[test]
fn retouching_a_scan_keeps_its_size_turn_and_annotations() {
    let docs = tempfile::tempdir().unwrap();
    let [_, scan] = scanned(docs.path());
    for turn in [0, 90, 180, 270] {
        let path = docs.path().join(format!("{turn}.pdf"));
        std::fs::write(&path, pages::rotate(&scan, &[0], turn).unwrap()).unwrap();
        let (before, data) = render(&path, 0, 400);
        let note = data.geom.rect_to_pdf(Rect { x0: 0.6, y0: 0.6, x1: 0.8, y1: 0.7 });
        let edit = Edit::Add(Annotation { shape: Shape::Rectangle { rect: note, width: 4.0 }, color: [1.0, 0.0, 0.0], style: Style::default() });
        std::fs::write(&path, annot::apply(&path, &[(0, edit)]).unwrap()).unwrap();

        let retouch = |ops: &[Op]| {
            let (_data, engine) = engine();
            let stamp = Stamp::of(&path).unwrap();
            pages::retouch(&path, None, ops, |page, width| engine.render_bare(&path, stamp, page, width)).unwrap()
        };
        let darker = retouch(&[Op::Adjust(Adjust { brightness: -40.0, ..Default::default() })]);
        let cut = retouch(&[Op::Crop(Rect { x0: 0.5, y0: 0.5, x1: 1.0, y1: 1.0 })]);
        std::fs::write(&path, darker).unwrap();
        let (after, data) = render(&path, 0, 400);
        assert_eq!(after.dimensions(), before.dimensions());
        assert_eq!(data.annotations.len(), 1);
        // Le papier fonce ; le texte reste à sa place ; le cadre rouge n'est dessiné qu'une fois.
        assert!((after.get_pixel(5, 5).0[0] as i32 - 204).abs() < 4, "{turn} : {:?}", after.get_pixel(5, 5));
        let ink = |image: &image::RgbaImage| {
            let dark = image.enumerate_pixels().filter(|(.., p)| p.0[0] < 90).map(|(x, y, _)| [x, y]);
            dark.fold([u32::MAX, u32::MAX, 0, 0], |[a, b, c, d], [x, y]| [a.min(x), b.min(y), c.max(x), d.max(y)])
        };
        let (a, b) = (ink(&before), ink(&after));
        assert!(a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 3), "{turn} : {a:?} {b:?}");

        std::fs::write(&path, cut).unwrap();
        let (cut, _) = render(&path, 0, 400);
        let ratio = |i: &image::RgbaImage| i.width() as f32 / i.height() as f32;
        assert!((ratio(&cut) - ratio(&before)).abs() < 0.02);
        // À l'endroit, le texte est tout en haut : hors de la partie gardée.
        assert!(turn != 0 || ink(&cut)[0] == u32::MAX);
        let red = |p: &image::Rgba<u8>| p.0[0] > 180 && p.0[1] < 90;
        assert!(cut.pixels().any(red));
    }
}

#[test]
fn a_page_of_real_text_is_cut_but_never_turned_into_an_image() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("texte.pdf");
    sample(&path, &["Bonjour"]);
    let blank = |_, width| Ok(image::RgbImage::from_pixel(width, width, image::Rgb([255; 3])));
    assert!(pages::retouch(&path, None, &[Op::Enhance], blank).is_err());
    let top = Op::Crop(Rect { x0: 0.0, y0: 0.0, x1: 1.0, y1: 0.5 });
    std::fs::write(&path, pages::retouch(&path, None, &[top], blank).unwrap()).unwrap();
    let (_data, engine) = engine();
    engine.text(path.clone(), Stamp::of(&path).unwrap(), 0, None);
    let text = wait(&engine, |e| match e {
        Event::Text { text } => Some(text),
        _ => None,
    });
    assert_eq!(text.trim(), "Bonjour");
    let size = render(&path, 0, 400).0.dimensions();
    assert_eq!(size, (400, 300));
}

#[test]
fn page_numbers_are_upright_and_in_the_chosen_corner() {
    let dir = tempfile::tempdir().unwrap();
    for turn in [0, 90, 180, 270] {
        let path = dir.path().join(format!("{turn}.pdf"));
        sample(&path, &["Un", "Deux", "Trois"]);
        std::fs::write(&path, pages::rotate(&path, &[0, 1, 2], turn).unwrap()).unwrap();
        let numbering = Numbering { corner: Corner::BottomRight, first: 7, total: true, before: "Pièce ".into(), size: 11.0 };
        std::fs::write(&path, compose::number(&path, &[0, 1, 2], &numbering).unwrap()).unwrap();
        if turn == 0 {
            assert!(texts(&std::fs::read(&path).unwrap())[1].contains("Pièce 8 / 9"));
        }
        let (_data, engine) = engine();
        let stamp = Stamp::of(&path).unwrap();
        engine.find(path.clone(), stamp, "Pièce 7 / 9".into(), Rules::default(), 0, 1);
        let [r] = wait(&engine, |e| match e {
            Event::Found { rects, .. } => Some(rects),
            Event::FindDone { .. } => panic!("numéro introuvable à {turn}"),
            _ => None,
        })[..] else { panic!() };
        // À droite, en bas, et plus large que haut : dans le sens de lecture.
        assert!(r.x1 > 0.8 && r.y0 > 0.8 && r.x1 < 1.0 && r.y1 < 1.0, "{turn} : {r:?}");
        let [w, h] = if turn % 180 == 90 { [300.0, 200.0] } else { [200.0, 300.0] };
        assert!(r.width() * w > 3.0 * r.height() * h, "{turn} : {r:?}");
    }
}

#[test]
fn several_pages_fit_on_a_sheet() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cinq.pdf");
    sample(&path, &["Un", "Deux", "Trois", "Quatre", "Cinq"]);
    std::fs::write(&path, pages::rotate(&path, &[1], 180).unwrap()).unwrap();
    let four = compose::impose(&path, [2, 2], false).unwrap();
    let words = texts(&four);
    assert_eq!(words.len(), 2);
    assert!(["Un", "Deux", "Trois", "Quatre"].iter().all(|w| words[0].contains(w)) && words[1].contains("Cinq"));
    let out = dir.path().join("quatre.pdf");
    std::fs::write(&out, four).unwrap();
    let (image, _) = render(&out, 0, 800);
    let ink = |x: std::ops::Range<u32>, y: std::ops::Range<u32>| {
        image.enumerate_pixels().filter(|(a, b, p)| x.contains(a) && y.contains(b) && p.0[0] < 90).count()
    };
    // « Un » en haut de la première case ; « Deux », retourné, en bas de la deuxième.
    let half = image.height() / 2;
    assert!(ink(0..400, 0..half / 2) > 20 && ink(0..400, half / 2..half) == 0);
    assert!(ink(400..800, 0..half / 2) == 0 && ink(400..800, half / 2..half) > 20);

    let sheet = texts(&compose::impose(&path, [4, 5], true).unwrap());
    assert!(sheet.len() == 1 && sheet[0].contains("Cinq") && sheet[0].contains('5'));
    assert_eq!(texts(&compose::blank(compose::A4, 3).unwrap()), ["", "", ""]);
}

#[test]
fn copied_pages_are_pasted_into_another_document() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a.pdf"), dir.path().join("b.pdf"));
    sample(&a, &["Un", "Deux", "Trois"]);
    sample(&b, &["Alpha", "Beta"]);
    let copied = pages::extract(&a, &[0, 2]).unwrap();
    assert_eq!(texts(&pages::insert_pages(&b, &copied, 1).unwrap()), ["Alpha", "Un", "Trois", "Beta"]);
}

#[test]
fn words_read_on_a_scan_are_written_invisibly_in_their_place() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scan.pdf");
    let page = liasse_core::pages::scanned_page(image::RgbImage::from_pixel(827, 1169, image::Rgb([255; 3])).into(), 100).unwrap();
    let word = |text: &str, x: f32| liasse_devices::Word { text: text.into(), area: [x, 0.1, x + 0.2, 0.12], line: 0 };
    let words = vec![word("Facture", 0.1), word("d'électricité", 0.32)];
    let bytes = liasse_core::compose::write_words(liasse_core::pages::load(&page).unwrap(), &[(0, words)]).unwrap();
    std::fs::write(&path, bytes).unwrap();
    let engine = Engine::start(dir.path(), || {}).unwrap();
    let stamp = Stamp::of(&path).unwrap();
    engine.text(path.clone(), stamp, 0, None);
    let text = loop {
        if let Some(Event::Text { text, .. }) = engine.poll() {
            break text;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    assert_eq!(text.trim(), "Facture d'électricité");
    // Rien ne se voit.
    assert!(engine.render(&path, stamp, 0, 400).unwrap().pixels().all(|p| p.0 == [255; 3]));
}

#[test]
fn a_document_becomes_word_excel_and_text() {
    let (dir, a, _) = setup();
    sample(&a, &["Total 1 234,50", "deux"]);
    let (_data, engine) = engine();
    let sheets = engine.sheets(&a, Stamp::of(&a).unwrap()).unwrap();
    let words: Vec<_> = sheets[0].words.iter().map(|w| w.text.as_str()).collect();
    assert_eq!((words, sheets.len()), (vec!["Total", "1", "234,50"], 2));
    let first = &sheets[0].words[0];
    assert!((first.area.x0 - 20.0).abs() < 1.5 && (first.size - 12.0).abs() < 0.1, "{first:?}");
    assert_eq!(export_text(&sheets, Format::Text).unwrap(), "\u{feff}Total 1 234,50\r\n\u{c}deux\r\n".as_bytes());
    for format in [Format::Word, Format::Excel, Format::Csv] {
        assert!(!export_text(&sheets, format).unwrap().is_empty());
    }
    // Une photo sans texte : une image dans Word, rien à mettre dans un tableur.
    let photo = dir.path().join("photo.png");
    image::RgbImage::from_pixel(300, 200, image::Rgb([90, 120, 30])).save(&photo).unwrap();
    let sheets = engine.sheets(&photo, Stamp::of(&photo).unwrap()).unwrap();
    assert!(sheets[0].picture.is_some() && export_text(&sheets, Format::Word).is_ok());
    assert!(export_text(&sheets, Format::Excel).is_err());
}

#[test]
fn a_new_scan_joins_the_documents_it_resembles() {
    use liasse_core::index::{Index, Record};
    use liasse_core::naming::Day;
    let (data, engine) = engine();
    let docs = data.path().join("docs");
    let away = docs.join("Travail");
    std::fs::create_dir_all(&away).unwrap();
    let sheet = |place: &str| format!(
        "Feuille de route salarié nombre kilomètres heure début heure fin signature responsable véhicule observations {place}\nle 01/12/2026"
    );
    let mut index = Index::open(&data.path().join("index.db")).unwrap();
    let mut put = |path: std::path::PathBuf, body: &str| {
        index.put(&path, Stamp::default(), &Record { body: body.into(), pages: 1, ..Default::default() }).unwrap();
    };
    put(docs.join("banque.pdf"), "Votre demande de financement est acceptée, contrat de prêt joint à cette lettre");
    put(docs.join("adanev 10.pdf"), &sheet("Crest"));
    put(docs.join("adanev 11.pdf"), &sheet("Livron"));
    let today = Day { year: 2026, month: 12, day: 22 };
    let roots = [docs.clone()];
    // Tous en vrac dans le dossier affiché : le nom habituel, et pas de dossier.
    let (found, folder) = engine.recognise(&sheet("Romans"), &roots, today);
    assert_eq!((found.name().as_deref(), folder), (Some("Adanev, décembre 2026"), None));
    // Rangés ensemble : même dossier, quel que soit son nom.
    for n in 1..5 {
        put(away.join(format!("adanev {n}.pdf")), &sheet("Valence"));
    }
    assert_eq!(engine.recognise(&sheet("Romans"), &roots, today).1, Some(away));
    let (found, folder) = engine.recognise("Recette de la tarte aux pommes de grand-mère, four chaud", &roots, today);
    assert_eq!((found.name(), folder), (None, None));
}
