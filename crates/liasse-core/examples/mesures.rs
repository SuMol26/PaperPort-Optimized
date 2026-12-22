//! Mesure les opérations courantes sur des documents fabriqués pour l'occasion.
//!
//! `cargo run --release --example mesures -- <dossier>` : les documents restent dans
//! `<dossier>/documents`, pour essayer ensuite l'application avec le même contenu.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use liasse_core::engine::{Engine, Event, PageKey, SearchQuery, ThumbKey};
use liasse_core::index::Rules;
use liasse_core::library::{self, Change, History, NewFile, Stamp};
use liasse_core::pages;
use lopdf::{Document, Object, Stream, dictionary};

const WORDS: [&str; 16] = [
    "facture", "contrat", "loyer", "banque", "garantie", "montant", "total", "client", "adresse",
    "service", "date", "paiement", "assurance", "releve", "abonnement", "consommation",
];

fn write_pdf(path: &Path, title: &str, pages: usize, seed: usize) {
    let mut doc = Document::with_version("1.5");
    let root = doc.new_object_id();
    let font = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
    let mut state = seed as u32 + 1;
    let mut random = |n: u32| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 16) % n
    };
    let mut kids: Vec<Object> = Vec::new();
    for page in 0..pages {
        let tint = [0.2 + random(60) as f32 / 100.0, 0.3 + random(50) as f32 / 100.0, 0.4];
        let mut text = format!(
            "{} {} {} rg 60 700 475 34 re f 0 g BT /F1 20 Tf 60 770 Td ({title}) Tj \
             /F1 10 Tf 0 -20 Td (Page {} sur {pages}) Tj 0 -80 Td 15 TL ",
            tint[0], tint[1], tint[2], page + 1
        );
        for _ in 0..38 {
            let line: Vec<_> = (0..12).map(|_| WORDS[random(16) as usize]).collect();
            text += &format!("({}) Tj T* ", line.join(" "));
        }
        text += "ET";
        let content = doc.add_object(Stream::new(dictionary! {}, text.into_bytes()));
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => root, "Contents" => content,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        });
        kids.push(page.into());
    }
    let tree = dictionary! { "Type" => "Pages", "Count" => pages as i64, "Kids" => kids };
    doc.objects.insert(root, Object::Dictionary(tree));
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root });
    doc.trailer.set("Root", catalog);
    doc.compress();
    doc.save(path).expect("écriture du document");
}

/// Des pages A4 à 300 points par pouce, en niveaux de gris, comme un numériseur en produit.
fn write_scan(path: &Path, pages: usize) {
    let folder = path.with_extension("pages");
    std::fs::create_dir_all(&folder).expect("dossier des pages");
    let files: Vec<_> = (0..pages)
        .map(|n| {
            let mut state = n as u32 + 1;
            let image = image::GrayImage::from_fn(2480, 3508, |x, y| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let ink = y % 60 < 26 && (x / 14 + y / 60 * 7) % 5 < 3;
                image::Luma([if ink { 40 } else { 235 } + (state >> 28) as u8])
            });
            let file = folder.join(format!("{n}.jpg"));
            image.save(&file).expect("écriture de l'image");
            file
        })
        .collect();
    let bytes = pages::stack(&files).expect("création de la pile");
    std::fs::write(path, bytes).expect("écriture de la pile");
}

fn wait(engine: &Engine, mut done: impl FnMut(Event) -> bool) {
    loop {
        let event = engine.wait(Duration::from_secs(120)).expect("aucune réponse");
        if done(event) {
            return;
        }
    }
}

fn report(what: &str, took: Duration) {
    println!("| {what} | {:.1} ms |", took.as_secs_f64() * 1e3);
}

fn timed<T>(what: &str, work: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = work();
    report(what, start.elapsed());
    result
}

fn main() -> anyhow::Result<()> {
    let base = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "target/mesures".into()));
    let (docs, data) = (base.join("documents"), base.join("donnees"));
    std::fs::create_dir_all(&docs)?;
    if data.exists() {
        std::fs::remove_dir_all(&data)?;
    }
    for i in 1..=1000 {
        let path = docs.join(format!("Document {i:04}.pdf"));
        if !path.exists() {
            write_pdf(&path, &format!("Document {i}"), 2, i);
        }
    }
    let big = base.join("mille-pages.pdf");
    if !big.exists() {
        write_pdf(&big, "Mille pages", 1000, 7);
    }

    println!("| Opération | Durée |\n|---|---|");
    let items = timed("Lister un dossier de 1 000 documents", || library::list_items(&docs))?;
    let visible: Vec<_> = items
        .iter()
        .take(40)
        .map(|i| ThumbKey { path: i.path.clone(), page: 0, stamp: i.stamp })
        .collect();
    let thumbs = |engine: &Engine| {
        engine.want(visible.clone(), vec![]);
        let mut left = visible.len();
        wait(engine, |e| {
            left -= matches!(e, Event::Thumb { image: Ok(_), .. }) as usize;
            left == 0
        });
    };
    {
        let engine = Engine::start(&data, || {})?;
        timed("40 vignettes de PDF, première fois", || thumbs(&engine));
    }
    let engine = Engine::start(&data, || {})?;
    timed("40 vignettes de PDF, depuis le cache", || thumbs(&engine));

    let stamp = Stamp::of(&big)?;
    timed("Ouvrir un PDF de 1 000 pages et afficher la première", || {
        engine.open(big.clone(), stamp, None);
        let page = |page| PageKey { path: big.clone(), stamp, page, width: 1200, notes: true };
        engine.want(vec![], vec![page(0)]);
        wait(&engine, |e| matches!(e, Event::Page { image: Ok(_), .. }));
    });
    timed("Afficher la page 700 de ce PDF", || {
        engine.want(vec![], vec![PageKey { path: big.clone(), stamp, page: 700, width: 1200, notes: true }]);
        wait(&engine, |e| matches!(e, Event::Page { image: Ok(_), .. }));
    });
    engine.want(vec![], vec![]);

    timed("Indexer 1 000 documents (2 000 pages de texte)", || {
        engine.sync(vec![docs.clone()]);
        let mut started = false;
        wait(&engine, |e| match e {
            Event::Indexing { left } => {
                started |= left > 0;
                started && left == 0
            }
            _ => false,
        });
    });
    // Le dernier document est annoncé au moment où il commence : on laisse finir.
    std::thread::sleep(Duration::from_millis(500));
    for text in ["loyer garantie", "Document 777"] {
        timed(&format!("Chercher « {text} » dans 1 000 documents"), || {
            engine.search(SearchQuery { text: text.into(), scope: vec![docs.clone()], rules: Rules::default() });
            wait(&engine, |e| matches!(e, Event::Search { hits: Ok(h), .. } if !h.is_empty()));
        });
    }
    let ten: Vec<_> = items.iter().take(10).map(|i| i.path.clone()).collect();
    timed("Empiler 10 documents en un PDF", || pages::stack(&ten))?;

    // Le trajet complet d'une pile de trois pages, écriture et corbeille comprises.
    let desk = base.join("pile");
    std::fs::create_dir_all(&desk)?;
    let pile = desk.join("Pile.pdf");
    write_scan(&pile, 3);
    let mut history = History::new(base.join("annulation"))?;
    if !cfg!(windows) {
        history = history.without_trash();
    }
    let parts = timed("Séparer un document numérisé de 3 pages", || {
        let create = pages::unstack(&pile)?
            .into_iter()
            .enumerate()
            .map(|(i, bytes)| NewFile { folder: &desk, stem: format!("Pile {}", i + 1), bytes })
            .collect();
        history.change("Séparer", Change { create, discard: std::slice::from_ref(&pile), ..Default::default() })
    })?;
    timed("Recomposer ces 3 pages", || {
        let bytes = pages::stack(&parts)?;
        history.change(
            "Empiler",
            Change { replace: Some((&parts[0], &bytes)), discard: &parts[1..], ..Default::default() },
        )
    })?;

    timed("Tourner une page dans un PDF de 1 000 pages", || pages::rotate(&big, &[10], 90))?;
    Ok(())
}
