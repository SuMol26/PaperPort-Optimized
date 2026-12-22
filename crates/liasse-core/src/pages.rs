//! Modification de la structure des PDF : empiler, séparer, tourner, déplacer, supprimer.
//!
//! Chaque fonction rend un nouveau document ; l'écriture sur disque est l'affaire de
//! [`crate::library::History`].

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use image::{DynamicImage, ImageDecoder, RgbImage};
use lopdf::{Dictionary, Document, Object, ObjectId, SaveOptions, Stream, dictionary, text_string};

use crate::geom::{PageGeom, Rect};
use crate::library::Kind;
use crate::retouch::{self, Op};
use crate::images;

/// Ouvre un PDF pour le modifier.
pub fn open(path: &Path) -> Result<Document> {
    let doc = Document::load(path).with_context(|| format!("lecture de {}", path.display()))?;
    // Réécrire un document protégé lui ferait perdre son mot de passe sans le dire.
    if doc.is_encrypted() || doc.was_encrypted() {
        bail!("Ce PDF est protégé : il peut être lu, mais pas modifié.");
    }
    ensure!(doc.page_iter().next().is_some(), "Ce PDF ne contient aucune page lisible.");
    Ok(doc)
}

/// La fin du fichier mène-t-elle bien à la table de ses objets ? Un fichier coupé s'ouvre
/// parfois quand même, après une longue recherche, mais pas dans tous les programmes.
pub fn intact(bytes: &[u8]) -> bool {
    let find = |part: &[u8], text: &[u8]| part.windows(text.len()).rposition(|w| w == text);
    let Some(start) = bytes.windows(5).take(1024).position(|w| w == b"%PDF-") else { return false };
    let tail = &bytes[bytes.len().saturating_sub(1024)..];
    let Some(at) = find(tail, b"startxref") else { return false };
    let place = String::from_utf8_lossy(&tail[at + 9..]);
    let Some(place) = place.split_whitespace().next().and_then(|n| n.parse::<usize>().ok()) else { return false };
    // Selon les programmes, compté depuis le début du fichier ou depuis l'en-tête.
    find(tail, b"%%EOF").is_some()
        && [place, place.saturating_add(start)].iter().any(|&place| {
            let there = bytes.get(place..).unwrap_or_default().trim_ascii_start();
            there.starts_with(b"xref") || there.first().is_some_and(u8::is_ascii_digit)
        })
}

pub fn to_bytes(doc: &mut Document) -> Result<Vec<u8>> {
    doc.prune_objects();
    let mut bytes = Vec::new();
    let options = SaveOptions::builder()
        .use_object_streams(true)
        .use_xref_streams(true)
        .compression_level(6)
        .build();
    doc.save_with_options(&mut bytes, options)?;
    Ok(bytes)
}

/// Ramène l'arbre des pages à une seule liste. Les attributs hérités sont recopiés
/// sur chaque page : on peut ensuite la déplacer sans rien perdre.
pub(crate) fn flatten(doc: &mut Document) -> Result<Vec<ObjectId>> {
    const INHERITED: [&[u8]; 4] = [b"Resources", b"MediaBox", b"CropBox", b"Rotate"];
    let root = doc.catalog()?.get(b"Pages")?.as_reference()?;
    let mut seen = HashSet::new();
    let mut pages = Vec::new();
    for id in doc.page_iter().collect::<Vec<_>>() {
        let mut page = doc.get_dictionary(id)?.clone();
        let mut parent = page.get(b"Parent").and_then(Object::as_reference).ok();
        for _ in 0..64 {
            let Some(node) = parent.and_then(|p| doc.get_dictionary(p).ok()) else { break };
            for key in INHERITED {
                if !page.has(key)
                    && let Ok(value) = node.get(key)
                {
                    page.set(key, value.clone());
                }
            }
            parent = node.get(b"Parent").and_then(Object::as_reference).ok();
        }
        page.set("Parent", root);
        if seen.insert(id) {
            doc.objects.insert(id, Object::Dictionary(page));
            pages.push(id);
        } else {
            // La même page citée deux fois : il en faut deux exemplaires.
            pages.push(doc.add_object(page));
        }
    }
    set_pages(doc, &pages)?;
    Ok(pages)
}

fn set_pages(doc: &mut Document, pages: &[ObjectId]) -> Result<()> {
    let root = doc.catalog()?.get(b"Pages")?.as_reference()?;
    let tree = dictionary! {
        "Type" => "Pages",
        "Count" => pages.len() as i64,
        "Kids" => pages.iter().map(|&id| Object::Reference(id)).collect::<Vec<_>>(),
    };
    doc.objects.insert(root, Object::Dictionary(tree));
    Ok(())
}

/// Ne garde que `keep`, dans cet ordre. Les autres pages sont vraiment retirées du fichier,
/// même si un signet ou un lien les cite encore.
fn retain(doc: &mut Document, all: &[ObjectId], keep: &[ObjectId]) -> Result<()> {
    ensure!(!keep.is_empty(), "Un document doit garder au moins une page.");
    let kept: HashSet<_> = keep.iter().copied().collect();
    let kept_annots: HashSet<_> = keep.iter().flat_map(|&id| annot_ids(doc, id)).collect();
    for id in all.iter().filter(|id| !kept.contains(id)) {
        for annot in annot_ids(doc, *id) {
            if !kept_annots.contains(&annot) {
                doc.objects.remove(&annot);
            }
        }
        doc.objects.remove(id);
    }
    set_pages(doc, keep)?;
    if keep.len() < all.len() {
        // L'arbre de structure décrit aussi les pages retirées.
        doc.catalog_mut()?.remove(b"StructTreeRoot");
        drop_dangling_fields(doc);
    }
    Ok(())
}

fn annot_ids(doc: &Document, page: ObjectId) -> Vec<ObjectId> {
    let annots = doc
        .get_dictionary(page)
        .and_then(|p| p.get_deref(b"Annots", doc))
        .and_then(Object::as_array);
    annots
        .map(|a| a.iter().filter_map(|o| o.as_reference().ok()).collect())
        .unwrap_or_default()
}

fn drop_dangling_fields(doc: &mut Document) {
    let Some((mut form, id)) = acro_form(doc) else { return };
    if let Ok(fields) = form.get_deref(b"Fields", doc).and_then(Object::as_array) {
        let alive: Vec<_> = fields
            .iter()
            .filter(|f| f.as_reference().map_or(true, |id| doc.has_object(id)))
            .cloned()
            .collect();
        form.set("Fields", alive);
        store_form(doc, form, id);
    }
}

fn acro_form(doc: &Document) -> Option<(Dictionary, Option<ObjectId>)> {
    let value = doc.catalog().ok()?.get(b"AcroForm").ok()?;
    let (id, object) = doc.dereference(value).ok()?;
    Some((object.as_dict().ok()?.clone(), id))
}

fn store_form(doc: &mut Document, form: Dictionary, id: Option<ObjectId>) {
    if let Some(id) = id {
        doc.objects.insert(id, Object::Dictionary(form));
    } else if let Ok(catalog) = doc.catalog_mut() {
        catalog.set("AcroForm", form);
    }
}

/// Ajoute les pages de `other` à `doc`, à partir de la position `at`.
fn insert(doc: &mut Document, mut other: Document, at: usize) -> Result<()> {
    other.renumber_objects_with(doc.max_id + 1);
    let mut pages = flatten(doc)?;
    let added = flatten(&mut other)?;
    let root = doc.catalog()?.get(b"Pages")?.as_reference()?;
    for &id in &added {
        other.get_dictionary_mut(id)?.set("Parent", root);
    }
    let added_form = acro_form(&other);
    let added_fields = added_form.as_ref().and_then(|(f, _)| {
        f.get_deref(b"Fields", &other).and_then(Object::as_array).ok().cloned()
    });
    doc.max_id = doc.max_id.max(other.max_id);
    doc.objects.append(&mut other.objects);
    if let (Some((added_form, _)), Some(fields)) = (added_form, added_fields) {
        match acro_form(doc) {
            Some((mut form, id)) => {
                let mut all = form
                    .get_deref(b"Fields", doc)
                    .and_then(Object::as_array)
                    .cloned()
                    .unwrap_or_default();
                all.extend(fields);
                form.set("Fields", all);
                store_form(doc, form, id);
            }
            None => doc.catalog_mut()?.set("AcroForm", added_form),
        }
    }
    let at = at.min(pages.len());
    pages.splice(at..at, added);
    set_pages(doc, &pages)
}

/// Ouvre un PDF, ou transforme une image en PDF.
pub fn open_any(path: &Path) -> Result<Document> {
    match Kind::of(path) {
        Kind::Pdf => open(path),
        Kind::Image => from_image(path),
        Kind::Other => bail!("« {} » ne peut pas être empilé.", path.display()),
    }
}

/// Empile des documents, dans l'ordre donné.
pub fn stack(paths: &[impl AsRef<Path>]) -> Result<Vec<u8>> {
    let (first, rest) = paths.split_first().context("rien à empiler")?;
    let mut doc = open_any(first.as_ref())?;
    for path in rest {
        insert(&mut doc, open_any(path.as_ref())?, usize::MAX)?;
    }
    to_bytes(&mut doc)
}

/// Insère un document dans un autre, avant la page `at` (à partir de 0).
pub fn insert_file(path: &Path, other: &Path, at: usize) -> Result<Vec<u8>> {
    let mut doc = open(path)?;
    insert(&mut doc, open_any(other)?, at)?;
    to_bytes(&mut doc)
}

/// Insère des pages copiées, avant la page `at`.
pub fn insert_pages(path: &Path, copied: &[u8], at: usize) -> Result<Vec<u8>> {
    let mut doc = open(path)?;
    insert(&mut doc, Document::load_mem(copied)?, at)?;
    to_bytes(&mut doc)
}

/// Sépare un document : un PDF par page.
pub fn unstack(path: &Path) -> Result<Vec<Vec<u8>>> {
    let mut doc = open(path)?;
    let pages = flatten(&mut doc)?;
    pages.iter().map(|&page| extract_ids(&doc, &pages, &[page])).collect()
}

fn extract_ids(doc: &Document, all: &[ObjectId], keep: &[ObjectId]) -> Result<Vec<u8>> {
    let mut part = doc.clone();
    retain(&mut part, all, keep)?;
    if let Ok(catalog) = part.catalog_mut() {
        for key in [&b"Outlines"[..], b"PageLabels", b"OpenAction", b"Dests"] {
            catalog.remove(key);
        }
    }
    to_bytes(&mut part)
}

/// Copie des pages (à partir de 0) dans un nouveau document.
pub fn extract(path: &Path, pages: &[usize]) -> Result<Vec<u8>> {
    let mut doc = open(path)?;
    let all = flatten(&mut doc)?;
    let keep = pick(&all, pages)?;
    extract_ids(&doc, &all, &keep)
}

pub(crate) fn pick(all: &[ObjectId], pages: &[usize]) -> Result<Vec<ObjectId>> {
    pages
        .iter()
        .map(|&i| all.get(i).copied().with_context(|| format!("la page {} n'existe pas", i + 1)))
        .collect()
}

pub fn delete(path: &Path, pages: &[usize]) -> Result<Vec<u8>> {
    let mut doc = open(path)?;
    let all = flatten(&mut doc)?;
    let gone: HashSet<_> = pick(&all, pages)?.into_iter().collect();
    let keep: Vec<_> = all.iter().copied().filter(|id| !gone.contains(id)).collect();
    retain(&mut doc, &all, &keep)?;
    to_bytes(&mut doc)
}

/// Réordonne les pages : `order[i]` est l'ancienne position de la nouvelle page `i`.
pub fn reorder(path: &Path, order: &[usize]) -> Result<Vec<u8>> {
    let mut doc = open(path)?;
    let all = flatten(&mut doc)?;
    let distinct: HashSet<_> = order.iter().collect();
    ensure!(
        order.len() == all.len() && distinct.len() == all.len(),
        "L'ordre des pages est incomplet."
    );
    let pages = pick(&all, order)?;
    set_pages(&mut doc, &pages)?;
    to_bytes(&mut doc)
}

/// Ordre obtenu en déplaçant `moved` juste avant la position `before`.
pub fn move_order(count: usize, moved: &[usize], before: usize) -> Vec<usize> {
    let set: HashSet<_> = moved.iter().copied().collect();
    let mut order: Vec<_> = (0..before.min(count)).filter(|i| !set.contains(i)).collect();
    order.extend((0..count).filter(|i| set.contains(i)));
    order.extend((before.min(count)..count).filter(|i| !set.contains(i)));
    order
}

/// Tourne des pages de `degrees` (multiple de 90, sens horaire).
pub fn rotate(path: &Path, pages: &[usize], degrees: i64) -> Result<Vec<u8>> {
    ensure!(degrees % 90 == 0, "rotation non prise en charge");
    let mut doc = open(path)?;
    let all = flatten(&mut doc)?;
    for id in pick(&all, pages)? {
        let page = doc.get_dictionary(id)?;
        let now = page
            .get_deref(b"Rotate", &doc)
            .and_then(Object::as_float)
            .unwrap_or(0.0) as i64;
        doc.get_dictionary_mut(id)?.set("Rotate", (now + degrees).rem_euclid(360));
    }
    to_bytes(&mut doc)
}

/// Propriétés d'un document, au sens des « notes » d'un élément.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Info {
    pub title: String,
    pub author: String,
    pub subject: String,
    pub keywords: String,
    /// Propriétés ajoutées par la personne. `None` : pas lues, à laisser telles quelles.
    #[serde(skip)]
    pub custom: Option<Vec<(String, String)>>,
}

/// Clés qui ont un sens pour les programmes.
const STANDARD: [&[u8]; 9] =
    [b"Title", b"Author", b"Subject", b"Keywords", b"Creator", b"Producer", b"CreationDate", b"ModDate", b"Trapped"];

pub fn custom_info(path: &Path) -> Result<Vec<(String, String)>> {
    let doc = open(path)?;
    let Ok(info) = doc.trailer.get_deref(b"Info", &doc).and_then(Object::as_dict) else { return Ok(Vec::new()) };
    Ok(info
        .iter()
        .filter(|(key, _)| !STANDARD.contains(&key.as_slice()))
        .filter_map(|(key, value)| {
            let text = lopdf::decode_text_string(doc.dereference(value).ok()?.1).ok()?;
            Some((String::from_utf8_lossy(key).into_owned(), text))
        })
        .collect())
}

pub fn set_info(path: &Path, info: &Info) -> Result<Vec<u8>> {
    write_info(open(path)?, info)
}

/// Donne à un PDF les propriétés qui lui manquent. Les siennes ne changent pas.
pub fn complete_info(bytes: &[u8], info: &Info) -> Result<Vec<u8>> {
    let doc = Document::load_mem(bytes)?;
    ensure!(!doc.is_encrypted() && !doc.was_encrypted(), "Ce PDF est protégé.");
    let own = doc.trailer.get_deref(b"Info", &doc).and_then(Object::as_dict).cloned().unwrap_or_default();
    let pick = |key: &[u8], new: &str| {
        let own = own.get(key).ok().and_then(|v| lopdf::decode_text_string(doc.dereference(v).ok()?.1).ok());
        own.filter(|own| !own.trim().is_empty()).unwrap_or_else(|| new.to_owned())
    };
    let info = Info {
        title: pick(b"Title", &info.title),
        author: pick(b"Author", &info.author),
        subject: pick(b"Subject", &info.subject),
        keywords: pick(b"Keywords", &info.keywords),
        custom: None,
    };
    write_info(doc, &info)
}

fn write_info(mut doc: Document, info: &Info) -> Result<Vec<u8>> {
    let existing = doc.trailer.get(b"Info").ok().cloned();
    let (id, mut dict) = match &existing {
        Some(object) => {
            let (id, object) = doc.dereference(object)?;
            (id, object.as_dict().cloned().unwrap_or_default())
        }
        None => (None, Dictionary::new()),
    };
    for (key, value) in [
        ("Title", &info.title),
        ("Author", &info.author),
        ("Subject", &info.subject),
        ("Keywords", &info.keywords),
    ] {
        if value.is_empty() {
            dict.remove(key.as_bytes());
        } else {
            dict.set(key, text_string(value));
        }
    }
    if let Some(custom) = &info.custom {
        let known: Vec<Vec<u8>> = dict.iter().map(|(k, _)| k.clone()).filter(|k| !STANDARD.contains(&k.as_slice())).collect();
        for key in known {
            dict.remove(&key);
        }
        for (key, value) in custom {
            let key = key.trim();
            if !key.is_empty() && !STANDARD.contains(&key.as_bytes()) {
                dict.set(key, text_string(value));
            }
        }
    }
    let id = id.unwrap_or_else(|| doc.new_object_id());
    doc.objects.insert(id, Object::Dictionary(dict));
    doc.trailer.set("Info", id);
    // Des métadonnées XMP périmées primeraient sur celles-ci dans certains lecteurs.
    doc.catalog_mut()?.remove(b"Metadata");
    to_bytes(&mut doc)
}

/// Résolution supposée quand une image n'en indique pas : une page A4 à cette
/// résolution garde sa taille ; une image plus grande est ramenée à la hauteur d'une A4.
const DEFAULT_DPI: f32 = 150.0;
const A4_HEIGHT: f32 = 842.0;

/// Transforme une image en PDF. Un JPEG est repris tel quel, sans perte ni recompression.
pub fn from_image(path: &Path) -> Result<Document> {
    let mut doc = Document::with_version("1.5");
    let mut pages = Vec::new();
    for index in 0..images::page_count(path)? {
        let (stream, width, height, rotation) = match jpeg_as_is(path)? {
            Some(found) => found,
            None => {
                let image = images::load(path, index)?;
                let (w, h) = (image.width(), image.height());
                (encode(&mut doc, image)?, w, h, 0)
            }
        };
        let mut scale = 72.0 / DEFAULT_DPI;
        scale = scale.min(A4_HEIGHT / (width.max(height) as f32));
        pages.push(image_page(&mut doc, stream, [width as f32 * scale, height as f32 * scale], rotation));
    }
    finish(&mut doc, &pages)?;
    Ok(doc)
}

/// Retouche des pages. `render` dessine une page à l'endroit, sans ses annotations, à la
/// largeur demandée. Un recadrage ne fait que réduire la partie visible.
pub fn retouch(
    path: &Path,
    pages: Option<&[usize]>,
    ops: &[Op],
    mut render: impl FnMut(usize, u32) -> Result<RgbImage>,
) -> Result<Vec<u8>> {
    let mut doc = open(path)?;
    let all = flatten(&mut doc)?;
    let pages: Vec<usize> = pages.map_or_else(|| (0..all.len()).collect(), <[_]>::to_vec);
    let ids = pick(&all, &pages)?;
    let only_cut = ops.iter().all(|op| matches!(op, Op::Crop(_) | Op::TrimMargins));
    let mut changed = 0;
    for (&number, id) in pages.iter().zip(ids) {
        let geom = geometry(&doc, id);
        let [width, _] = geom.display_size();
        let scan = scan_resolution(&doc, id, &geom);
        if scan.is_none() && !only_cut {
            continue;
        }
        changed += 1;
        let sharp = scan.unwrap_or(72.0).clamp(72.0, 600.0);
        let mut area = Rect { x0: 0.0, y0: 0.0, x1: 1.0, y1: 1.0 };
        let mut image: Option<RgbImage> = None;
        for &op in ops {
            if let Op::Crop(cut) = op {
                area = within(area, cut);
                continue;
            }
            let current = match image.take() {
                Some(image) => image,
                None => render(number, (width * sharp / 72.0).round().max(1.0) as u32)?,
            };
            image = Some(if op == Op::TrimMargins {
                area = retouch::margins(&current).map_or(area, |cut| within(area, cut));
                current
            } else {
                retouch::apply(current, op)
            });
        }
        if let Some(image) = image.filter(|_| !only_cut) {
            replace_image(&mut doc, id, &geom, image)?;
        }
        let r = geom.rect_to_pdf(area);
        ensure!(r.width() >= 10.0 && r.height() >= 10.0, "La zone à garder est trop petite.");
        doc.get_dictionary_mut(id)?.set("CropBox", vec![r.x0.into(), r.y0.into(), r.x1.into(), r.y1.into()]);
    }
    ensure!(changed > 0, "Seules les pages numérisées se retouchent. Celle-ci contient du texte ou un dessin.");
    to_bytes(&mut doc)
}

/// `cut` est donnée dans `area`, qui est elle-même une partie de la page.
fn within(area: Rect, cut: Rect) -> Rect {
    let x = |v: f32| area.x0 + v.clamp(0.0, 1.0) * area.width();
    let y = |v: f32| area.y0 + v.clamp(0.0, 1.0) * area.height();
    Rect { x0: x(cut.x0), y0: y(cut.y0), x1: x(cut.x1), y1: y(cut.y1) }
}

/// Partie visible d'une page dont les attributs hérités ont été recopiés par `flatten`.
pub(crate) fn geometry(doc: &Document, page: ObjectId) -> PageGeom {
    let page = doc.get_dictionary(page).ok();
    let area = |key: &[u8]| -> Option<Rect> {
        let values = page?.get_deref(key, doc).and_then(Object::as_array).ok()?;
        let v: Vec<f32> = values.iter().filter_map(|v| doc.dereference(v).ok()?.1.as_float().ok()).collect();
        let [a, b, c, d] = v[..] else { return None };
        Some(Rect::from_points([a, b], [c, d])).filter(|r| r.width() > 0.0 && r.height() > 0.0)
    };
    let media = area(b"MediaBox").unwrap_or(Rect { x0: 0.0, y0: 0.0, x1: 612.0, y1: 792.0 });
    let bounds = area(b"CropBox").map_or(media, |crop| Rect {
        x0: crop.x0.max(media.x0),
        y0: crop.y0.max(media.y0),
        x1: crop.x1.min(media.x1),
        y1: crop.y1.min(media.y1),
    });
    let bounds = if bounds.width() > 0.0 && bounds.height() > 0.0 { bounds } else { media };
    let turn = page.and_then(|p| p.get_deref(b"Rotate", doc).and_then(Object::as_float).ok()).unwrap_or(0.0);
    PageGeom { bounds, rotation: (turn as i64).rem_euclid(360) as u16 }
}

/// Points par pouce de l'image qui couvre la page. Rien pour une page de texte ou de dessin.
fn scan_resolution(doc: &Document, page: ObjectId, geom: &PageGeom) -> Option<f32> {
    let resources = doc.get_dictionary(page).ok()?.get_deref(b"Resources", doc).and_then(Object::as_dict).ok()?;
    let objects = resources.get_deref(b"XObject", doc).and_then(Object::as_dict).ok()?;
    let [short, long] = sorted([geom.bounds.width(), geom.bounds.height()]);
    objects
        .iter()
        .filter_map(|(_, object)| {
            let dict = &doc.dereference(object).ok()?.1.as_stream().ok()?.dict;
            let side = |key: &[u8]| dict.get_deref(key, doc).and_then(Object::as_float).ok();
            let [w, h] = sorted([side(b"Width")?, side(b"Height")?]);
            Some((w * 72.0 / short).min(h * 72.0 / long))
        })
        .filter(|&dpi| dpi >= 60.0)
        .max_by(f32::total_cmp)
}

fn sorted([a, b]: [f32; 2]) -> [f32; 2] {
    if a > b { [b, a] } else { [a, b] }
}

/// Le contenu de la page devient cette image. Ses annotations restent où elles sont.
fn replace_image(doc: &mut Document, page: ObjectId, geom: &PageGeom, image: RgbImage) -> Result<()> {
    let image = match geom.rotation {
        90 => image::imageops::rotate270(&image),
        180 => image::imageops::rotate180(&image),
        270 => image::imageops::rotate90(&image),
        _ => image,
    };
    let stream = scan_stream(doc, image.into())?;
    let image = doc.add_object(stream);
    let Rect { x0, y0, .. } = geom.bounds;
    let content = format!("q {:.3} 0 0 {:.3} {x0:.3} {y0:.3} cm /Im0 Do Q", geom.bounds.width(), geom.bounds.height());
    let content = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
    let page = doc.get_dictionary_mut(page)?;
    page.set("Contents", content);
    page.set("Resources", dictionary! { "XObject" => dictionary! { "Im0" => image } });
    Ok(())
}

/// Retouche un fichier d'image, et le rend dans le même format.
pub fn retouch_image(path: &Path, ops: &[Op]) -> Result<Vec<u8>> {
    ensure!(images::page_count(path)? == 1, "Convertissez d'abord cette image de plusieurs pages en PDF.");
    let format = image::ImageFormat::from_path(path)?;
    let mut image = images::load(path, 0)?.into_rgb8();
    for &op in ops {
        image = retouch::apply(image, op);
    }
    images::to_format(image.into(), format)
}

/// Page numérisée, à sa taille réelle.
pub fn scanned_page(image: DynamicImage, resolution: u32) -> Result<Vec<u8>> {
    let mut doc = Document::with_version("1.5");
    let (width, height) = (image.width(), image.height());
    let stream = scan_stream(&mut doc, image)?;
    let scale = 72.0 / resolution.max(1) as f32;
    let page = image_page(&mut doc, stream, [width as f32 * scale, height as f32 * scale], 0);
    finish(&mut doc, &[page])?;
    to_bytes(&mut doc)
}

/// Une couleur ou un gris est gardé en JPEG, un noir et blanc sans perte.
fn scan_stream(doc: &mut Document, image: DynamicImage) -> Result<Stream> {
    let (width, height) = (image.width(), image.height());
    // Une image en couleur peut ne contenir que des gris.
    let gray = !image.color().has_color() || image.to_rgb8().pixels().all(|p| p.0[0] == p.0[1] && p.0[1] == p.0[2]);
    let image = if gray { image.into_luma8().into() } else { image };
    let bilevel = !image.color().has_color() && image.to_luma8().iter().all(|&v| v == 0 || v == 255);
    Ok(if bilevel {
        encode(doc, image)?
    } else {
        let color = if image.color().has_color() { "DeviceRGB" } else { "DeviceGray" };
        let image = match image.color().has_color() {
            true => DynamicImage::from(image.into_rgb8()),
            false => image.into_luma8().into(),
        };
        let mut bytes = Vec::new();
        image.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 85))?;
        let mut dict = image_dict(width, height, color.into(), 8);
        dict.set("Filter", "DCTDecode");
        Stream::new(dict, bytes).with_compression(false)
    })
}

/// Réunit des PDF déjà en mémoire, dans l'ordre.
pub fn load(bytes: &[u8]) -> Result<Document> {
    Ok(Document::load_mem(bytes)?)
}

pub fn join(parts: &[Vec<u8>]) -> Result<Vec<u8>> {
    let (first, rest) = parts.split_first().context("aucune page")?;
    let mut doc = Document::load_mem(first)?;
    for part in rest {
        insert(&mut doc, Document::load_mem(part)?, usize::MAX)?;
    }
    to_bytes(&mut doc)
}

/// Une page occupée tout entière par une image, de taille donnée en points.
fn image_page(doc: &mut Document, stream: Stream, [w, h]: [f32; 2], rotation: i64) -> ObjectId {
    let image = doc.add_object(stream);
    let content = format!("q {w:.3} 0 0 {h:.3} 0 0 cm /Im0 Do Q");
    let content = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
    doc.add_object(dictionary! {
        "Type" => "Page",
        "MediaBox" => vec![0.into(), 0.into(), w.into(), h.into()],
        "Rotate" => rotation,
        "Contents" => content,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => image } },
    })
}

/// Relie des pages à un document neuf.
pub(crate) fn finish(doc: &mut Document, pages: &[ObjectId]) -> Result<()> {
    let root = doc.new_object_id();
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root });
    doc.trailer.set("Root", catalog);
    set_pages(doc, pages)
}

pub fn image_to_pdf(path: &Path) -> Result<Vec<u8>> {
    to_bytes(&mut from_image(path)?)
}

fn image_dict(w: u32, h: u32, color: Object, bits: i64) -> Dictionary {
    dictionary! {
        "Type" => "XObject",
        "Subtype" => "Image",
        "Width" => w as i64,
        "Height" => h as i64,
        "ColorSpace" => color,
        "BitsPerComponent" => bits,
    }
}

fn jpeg_as_is(path: &Path) -> Result<Option<(Stream, u32, u32, i64)>> {
    use image::metadata::Orientation::*;
    let bytes = std::fs::read(path)?;
    if !bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Ok(None);
    }
    let mut decoder = image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(&bytes))?;
    let (w, h) = decoder.dimensions();
    let rotation = match decoder.orientation()? {
        NoTransforms => 0,
        Rotate90 => 90,
        Rotate180 => 180,
        Rotate270 => 270,
        // Une image en miroir ne s'exprime pas par une rotation : on la recode.
        _ => return Ok(None),
    };
    let color = match decoder.original_color_type() {
        image::ExtendedColorType::L8 => "DeviceGray",
        image::ExtendedColorType::Rgb8 => "DeviceRGB",
        _ => return Ok(None),
    };
    let mut dict = image_dict(w, h, color.into(), 8);
    dict.set("Filter", "DCTDecode");
    Ok(Some((Stream::new(dict, bytes).with_compression(false), w, h, rotation)))
}

pub(crate) fn encode(doc: &mut Document, image: DynamicImage) -> Result<Stream> {
    let (w, h) = (image.width(), image.height());
    let alpha = image.color().has_alpha().then(|| {
        image.to_rgba8().pixels().map(|p| p[3]).collect::<Vec<u8>>()
    });
    let mut stream = if image.color().has_color() {
        Stream::new(image_dict(w, h, "DeviceRGB".into(), 8), image.into_rgb8().into_raw())
    } else {
        let gray = image.into_luma8().into_raw();
        if gray.iter().all(|&v| v == 0 || v == 255) {
            // Noir et blanc pur : un bit par point suffit.
            let packed = gray
                .chunks(w as usize)
                .flat_map(|row| row.chunks(8))
                .map(|c| c.iter().enumerate().fold(0u8, |b, (i, &v)| b | ((v >> 7) << (7 - i))))
                .collect();
            Stream::new(image_dict(w, h, "DeviceGray".into(), 1), packed)
        } else {
            Stream::new(image_dict(w, h, "DeviceGray".into(), 8), gray)
        }
    };
    stream.compress()?;
    if let Some(alpha) = alpha.filter(|a| a.iter().any(|&v| v != 255)) {
        let mut mask = Stream::new(image_dict(w, h, "DeviceGray".into(), 8), alpha);
        mask.compress()?;
        stream.dict.set("SMask", doc.add_object(mask));
    }
    Ok(stream)
}

/// Nom de fichier de chaque page séparée : « Contrat - page 03 ».
pub fn unstacked_names(stem: &str, count: usize) -> Vec<String> {
    let digits = count.to_string().len();
    (1..=count).map(|i| format!("{stem} - page {i:0digits$}")).collect()
}

/// Nom du document d'origine quand toutes ces pages viennent d'une même séparation.
pub fn original_name(stems: &[String]) -> Option<&str> {
    let origin = |stem: &str| -> Option<usize> {
        let (name, number) = stem.rsplit_once(" - page ")?;
        (!name.is_empty() && !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())).then_some(name.len())
    };
    let first = stems.first()?;
    let name = &first[..origin(first)?];
    stems.iter().all(|s| origin(s).is_some_and(|n| &s[..n] == name)).then_some(name)
}

/// Nombre d'objets de chaque type, pour les tests.
#[doc(hidden)]
pub fn census(doc: &Document) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for object in doc.objects.values() {
        if let Ok(kind) = object.as_dict().and_then(|d| d.get_type()) {
            *counts.entry(String::from_utf8_lossy(kind).into_owned()).or_default() += 1;
        }
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::{move_order, original_name, unstacked_names};

    #[test]
    fn separated_pages_know_their_origin() {
        let mut stems = unstacked_names("Bail - page 2", 12);
        assert_eq!(original_name(&stems), Some("Bail - page 2"));
        stems.push("Facture".into());
        assert_eq!(original_name(&stems), None);
        assert_eq!(original_name(&["Bail - page 1".into(), "Loyer - page 2".into()]), None);
    }

    #[test]
    fn moving_pages() {
        assert_eq!(move_order(5, &[3], 0), [3, 0, 1, 2, 4]);
        assert_eq!(move_order(5, &[0, 1], 5), [2, 3, 4, 0, 1]);
        assert_eq!(move_order(5, &[1, 3], 2), [0, 1, 3, 2, 4]);
        assert_eq!(move_order(3, &[1], 1), [0, 1, 2]);
    }
}
