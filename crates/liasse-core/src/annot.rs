//! Annotations PDF standard : lisibles et modifiables dans les autres lecteurs.
//!
//! Chaque annotation porte son apparence, pour s'afficher partout de la même façon.

use std::fmt::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary, text_string};
use serde::{Deserialize, Serialize};

use crate::geom::Rect;
use crate::{forms, images, pages};

pub type Color = [f32; 3];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Font {
    #[default]
    Helvetica,
    Times,
    Courier,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Style {
    /// De 0 à 1.
    pub opacity: f32,
    pub font: Font,
    pub bold: bool,
    pub italic: bool,
    pub align: Align,
    /// Le texte prend la couleur choisie, sans cadre ni fond.
    pub bare: bool,
    pub dashed: bool,
    /// Une pointe de flèche à chaque bout.
    pub double: bool,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            opacity: 1.0,
            font: Font::default(),
            bold: false,
            italic: false,
            align: Align::default(),
            bare: false,
            dashed: false,
            double: false,
        }
    }
}

impl Style {
    pub(crate) fn base_font(&self) -> &'static str {
        match (self.font, self.bold, self.italic) {
            (Font::Helvetica, false, false) => "Helvetica",
            (Font::Helvetica, true, false) => "Helvetica-Bold",
            (Font::Helvetica, false, true) => "Helvetica-Oblique",
            (Font::Helvetica, true, true) => "Helvetica-BoldOblique",
            (Font::Times, false, false) => "Times-Roman",
            (Font::Times, true, false) => "Times-Bold",
            (Font::Times, false, true) => "Times-Italic",
            (Font::Times, true, true) => "Times-BoldItalic",
            (Font::Courier, false, false) => "Courier",
            (Font::Courier, true, false) => "Courier-Bold",
            (Font::Courier, false, true) => "Courier-Oblique",
            (Font::Courier, true, true) => "Courier-BoldOblique",
        }
    }

    pub(crate) fn width(&self, text: &str, size: f32) -> f32 {
        match self.font {
            Font::Helvetica => text_width(text, size, self.bold),
            // Le Times est plus étroit d'environ 10 %.
            Font::Times => text_width(text, size, self.bold) * 0.9,
            Font::Courier => text.chars().count() as f32 * size * 0.6,
        }
    }
}

/// Changement d'échelle puis décalage, axe par axe.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Map {
    pub scale: [f32; 2],
    pub shift: [f32; 2],
}

impl Map {
    pub fn shift(by: [f32; 2]) -> Self {
        Self { scale: [1.0; 2], shift: by }
    }

    /// Celui qui amène un rectangle sur un autre.
    pub fn between(from: Rect, to: Rect) -> Self {
        let scale = [to.width() / from.width().max(0.01), to.height() / from.height().max(0.01)];
        Self { scale, shift: [to.x0 - from.x0 * scale[0], to.y0 - from.y0 * scale[1]] }
    }

    fn axis(&self, axis: usize, v: f32) -> f32 {
        v * self.scale[axis] + self.shift[axis]
    }

    fn point(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        [self.axis(0, x), self.axis(1, y)]
    }

    fn rect(&self, r: Rect) -> Rect {
        Rect::from_points(self.point([r.x0, r.y0]), self.point([r.x1, r.y1]))
    }
}

/// Les coordonnées sont en points PDF, dans l'espace de la page non tournée.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Shape {
    Highlight(Rect),
    Rectangle { rect: Rect, width: f32 },
    Ink { strokes: Vec<Vec<[f32; 2]>>, width: f32 },
    Line { from: [f32; 2], to: [f32; 2], width: f32, arrow: bool },
    TextBox { rect: Rect, text: String, size: f32 },
    Note { at: [f32; 2], text: String },
    Stamp { rect: Rect, text: String },
    /// Fichier d'image posé comme un tampon.
    Picture { rect: Rect, file: PathBuf },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Annotation {
    pub shape: Shape,
    pub color: Color,
    pub style: Style,
}

impl Annotation {
    pub fn map(&mut self, map: Map) {
        match &mut self.shape {
            Shape::Highlight(rect)
            | Shape::Rectangle { rect, .. }
            | Shape::TextBox { rect, .. }
            | Shape::Stamp { rect, .. }
            | Shape::Picture { rect, .. } => *rect = map.rect(*rect),
            Shape::Ink { strokes, .. } => {
                for p in strokes.iter_mut().flatten() {
                    *p = map.point(*p);
                }
            }
            Shape::Line { from, to, .. } => (*from, *to) = (map.point(*from), map.point(*to)),
            Shape::Note { at, .. } => *at = map.point(*at),
        }
    }

    pub fn text_mut(&mut self) -> Option<&mut String> {
        match &mut self.shape {
            Shape::TextBox { text, .. } | Shape::Note { text, .. } | Shape::Stamp { text, .. } => Some(text),
            _ => None,
        }
    }
}

/// Annotation déjà présente dans une page.
#[derive(Clone, Debug, PartialEq)]
pub struct Existing {
    /// Position dans la liste des annotations de la page.
    pub index: usize,
    pub rect: Rect,
    pub contents: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    Add(Annotation),
    Delete(usize),
    /// Déplacer ou redimensionner.
    Map { index: usize, map: Map },
    /// Remplacer par une autre, au même rang.
    Change { index: usize, annotation: Annotation },
    /// Remplir un champ de formulaire.
    Fill { index: usize, value: forms::Value },
}

/// Applique des modifications, chacune à une page (à partir de 0).
pub fn apply(path: &Path, edits: &[(usize, Edit)]) -> Result<Vec<u8>> {
    let mut doc = pages::open(path)?;
    for (page, edit) in edits {
        apply_one(&mut doc, *page, edit)?;
    }
    if edits.iter().any(|(_, e)| matches!(e, Edit::Fill { .. })) {
        forms::finish(&mut doc)?;
    }
    pages::to_bytes(&mut doc)
}

/// Page et liste de ses annotations.
fn annotations(doc: &Document, page: usize) -> Result<(ObjectId, Vec<Object>)> {
    let id = doc.page_iter().nth(page).with_context(|| format!("la page {} n'existe pas", page + 1))?;
    let list = doc.get_dictionary(id)?.get_deref(b"Annots", doc).and_then(Object::as_array);
    Ok((id, list.cloned().unwrap_or_default()))
}

fn entry(doc: &Document, list: &[Object], index: usize) -> Result<Dictionary> {
    let object = list.get(index).context("cette annotation n'existe plus")?;
    Ok(doc.dereference(object)?.1.as_dict()?.clone())
}

/// Description gardée dans nos annotations, pour les modifier ensuite. Un autre programme a pu
/// changer l'annotation depuis : la description n'est crue que si le cadre n'a pas bougé.
const OWN: &[u8] = b"LiasseData";

fn own(dict: &Dictionary) -> Option<Annotation> {
    let (rect, annotation): (Rect, Annotation) =
        serde_json::from_str(&lopdf::decode_text_string(dict.get(OWN).ok()?).ok()?).ok()?;
    let now = read_rect(dict)?;
    let same = [(rect.x0, now.x0), (rect.y0, now.y0), (rect.x1, now.x1), (rect.y1, now.y1)];
    same.iter().all(|(a, b)| (a - b).abs() < 0.5).then_some(annotation)
}

pub(crate) fn read_rect(dict: &Dictionary) -> Option<Rect> {
    let values: Vec<f32> = dict.get(b"Rect").ok()?.as_array().ok()?.iter().filter_map(|v| v.as_float().ok()).collect();
    let [a, b, c, d] = values[..] else { return None };
    Some(Rect::from_points([a, b], [c, d]))
}

/// Relit une annotation, même faite par un autre programme, pour la modifier.
pub fn read(path: &Path, page: usize, index: usize) -> Result<Annotation> {
    let doc = pages::open(path)?;
    let dict = entry(&doc, &annotations(&doc, page)?.1, index)?;
    if let Some(own) = own(&dict) {
        return Ok(own);
    }
    let floats = |key: &[u8]| -> Vec<f32> {
        let list = dict.get_deref(key, &doc).and_then(Object::as_array);
        list.map(|l| l.iter().filter_map(|v| v.as_float().ok()).collect()).unwrap_or_default()
    };
    let rect = read_rect(&dict).context("annotation sans cadre")?;
    let text = dict.get(b"Contents").ok().and_then(|t| lopdf::decode_text_string(t).ok()).unwrap_or_default();
    let width = dict.get_deref(b"BS", &doc).and_then(Object::as_dict).and_then(|b| b.get(b"W")).and_then(Object::as_float);
    let width = width.unwrap_or(1.0);
    let shape = match dict.get(b"Subtype").and_then(Object::as_name)? {
        b"Highlight" => Shape::Highlight(rect),
        b"Square" => Shape::Rectangle { rect, width },
        b"FreeText" => {
            let look = dict.get(b"DA").and_then(Object::as_str).map(|s| String::from_utf8_lossy(s).into_owned()).unwrap_or_default();
            let words: Vec<&str> = look.split_whitespace().collect();
            let size = words.iter().position(|w| *w == "Tf").and_then(|i| words.get(i.checked_sub(1)?)?.parse().ok());
            Shape::TextBox { rect, text, size: size.filter(|s| *s > 1.0).unwrap_or(12.0) }
        }
        b"Text" => Shape::Note { at: [(rect.x0 + rect.x1) / 2.0, (rect.y0 + rect.y1) / 2.0], text },
        b"Line" => match floats(b"L")[..] {
            [a, b, c, d] => Shape::Line { from: [a, b], to: [c, d], width, arrow: dict.has(b"LE") },
            _ => anyhow::bail!("Ce trait n'est pas lisible."),
        },
        b"Ink" => {
            let list = dict.get_deref(b"InkList", &doc).and_then(Object::as_array)?;
            let strokes = list.iter().filter_map(|s| {
                let values: Vec<f32> = doc.dereference(s).ok()?.1.as_array().ok()?.iter().filter_map(|v| v.as_float().ok()).collect();
                Some(values.chunks_exact(2).map(|p| [p[0], p[1]]).collect())
            });
            Shape::Ink { strokes: strokes.collect(), width }
        }
        _ => anyhow::bail!("Cette annotation vient d'un autre programme : elle se déplace et s'efface, mais ne se modifie pas."),
    };
    let color = match floats(b"C")[..] {
        [r, g, b] => [r, g, b],
        [v] => [v; 3],
        _ => [0.0; 3],
    };
    let opacity = dict.get(b"CA").and_then(Object::as_float).unwrap_or(1.0);
    Ok(Annotation { shape, color, style: Style { opacity, ..Style::default() } })
}

/// Déplace ou redimensionne. Les nôtres sont refaites, pour que l'épaisseur d'un trait et la
/// taille d'un texte ne changent pas ; les autres sont étirées.
fn mapped(doc: &mut Document, mut dict: Dictionary, map: Map, page: ObjectId) -> Result<Dictionary> {
    if let Some(mut annotation) = own(&dict) {
        annotation.map(map);
        if !matches!(annotation.shape, Shape::Picture { .. }) {
            let rotation = rotation(doc, page);
            return build(doc, &annotation, rotation, page);
        }
        transform(doc, &mut dict, map);
        remember(&mut dict, &annotation);
        return Ok(dict);
    }
    transform(doc, &mut dict, map);
    Ok(dict)
}

fn remember(dict: &mut Dictionary, annotation: &Annotation) {
    if let Some(rect) = read_rect(dict)
        && let Ok(text) = serde_json::to_string(&(rect, annotation))
    {
        dict.set(OWN, text_string(&text));
    }
}

fn put(doc: &mut Document, list: &mut [Object], index: usize, dict: Dictionary) -> Result<()> {
    let place = list.get_mut(index).context("cette annotation n'existe plus")?;
    match place {
        Object::Reference(id) => drop(doc.objects.insert(*id, Object::Dictionary(dict))),
        place => *place = Object::Dictionary(dict),
    }
    Ok(())
}

fn apply_one(doc: &mut Document, page: usize, edit: &Edit) -> Result<()> {
    let (id, mut list) = annotations(doc, page)?;
    match edit {
        Edit::Fill { index, value } => return forms::fill(doc, id, *index, value),
        Edit::Add(annotation) => {
            let rotation = rotation(doc, id);
            let dict = build(doc, annotation, rotation, id)?;
            list.push(doc.add_object(dict).into());
        }
        Edit::Delete(index) => {
            anyhow::ensure!(*index < list.len(), "cette annotation n'existe plus");
            let removed = list.remove(*index);
            // La fenêtre associée à une note part avec elle.
            if let Ok(removed) = removed.as_reference() {
                list.retain(|o| {
                    let parent = doc
                        .dereference(o)
                        .and_then(|(_, o)| o.as_dict())
                        .and_then(|d| d.get(b"Parent"))
                        .and_then(Object::as_reference);
                    parent.ok() != Some(removed)
                });
            }
        }
        Edit::Map { index, map } => {
            let dict = entry(doc, &list, *index)?;
            let dict = mapped(doc, dict, *map, id)?;
            put(doc, &mut list, *index, dict)?;
        }
        Edit::Change { index, annotation } => {
            let rotation = rotation(doc, id);
            let dict = build(doc, annotation, rotation, id)?;
            put(doc, &mut list, *index, dict)?;
        }
    }
    doc.get_dictionary_mut(id)?.set("Annots", list);
    Ok(())
}

fn rotation(doc: &Document, page: ObjectId) -> i64 {
    let mut node = Some(page);
    for _ in 0..64 {
        let Some(dict) = node.and_then(|id| doc.get_dictionary(id).ok()) else { break };
        if let Ok(value) = dict.get_deref(b"Rotate", doc).and_then(Object::as_float) {
            return (value as i64).rem_euclid(360);
        }
        node = dict.get(b"Parent").and_then(Object::as_reference).ok();
    }
    0
}

/// Change toutes les coordonnées. L'apparence suit d'elle-même le rectangle.
fn transform(doc: &Document, dict: &mut Dictionary, map: Map) {
    fn change(doc: &Document, object: &Object, map: Map) -> Object {
        let Ok((_, Object::Array(values))) = doc.dereference(object) else {
            return object.clone();
        };
        let nested = values.iter().any(|v| matches!(v, Object::Array(_) | Object::Reference(_)));
        let moved = values.iter().enumerate().map(|(i, v)| {
            if nested {
                change(doc, v, map)
            } else {
                v.as_float().map_or_else(|_| v.clone(), |f| map.axis(i % 2, f).into())
            }
        });
        Object::Array(moved.collect())
    }
    for key in [&b"Rect"[..], b"QuadPoints", b"L", b"Vertices", b"InkList", b"CL"] {
        if let Ok(value) = dict.get(key) {
            let moved = change(doc, value, map);
            dict.set(key, moved);
        }
    }
}

const NOTE_SIZE: f32 = 20.0;
const PADDING: f32 = 4.0;

fn build(doc: &mut Document, a: &Annotation, rotation: i64, page: ObjectId) -> Result<Dictionary> {
    let [r, g, b] = a.color;
    let style = &a.style;
    let mut out = String::from("/S gs ");
    let mut state = dictionary! { "CA" => style.opacity, "ca" => style.opacity };
    if matches!(a.shape, Shape::Highlight(_)) {
        state.set("BM", "Multiply");
    }
    let dash = |width: f32| if style.dashed { format!("[{} {}] 0 d ", width * 3.0 + 2.0, width * 2.0 + 2.0) } else { String::new() };
    let border = |width: f32| {
        let mut border = dictionary! { "W" => width };
        if style.dashed {
            border.set("S", "D");
            border.set("D", numbers(&[width * 3.0 + 2.0, width * 2.0 + 2.0]));
        }
        border
    };
    let mut resources = Dictionary::new();
    let mut extra = Dictionary::new();
    let (subtype, rect, contents);
    // Le texte est composé dans le sens de lecture, puis tourné avec la page.
    let mut upright = false;
    match &a.shape {
        Shape::Highlight(area) => {
            (subtype, rect, contents) = ("Highlight", *area, "");
            let _ = write!(
                out,
                "{r} {g} {b} rg {} {} {} {} re f",
                rect.x0, rect.y0, rect.width(), rect.height()
            );
            let Rect { x0, y0, x1, y1 } = rect;
            extra.set("QuadPoints", numbers(&[x0, y1, x1, y1, x0, y0, x1, y0]));
        }
        Shape::Rectangle { rect: area, width } => {
            (subtype, rect, contents) = ("Square", *area, "");
            let _ = write!(
                out,
                "{r} {g} {b} RG {width} w {}{} {} {} {} re S",
                dash(*width),
                rect.x0 + width / 2.0,
                rect.y0 + width / 2.0,
                (rect.width() - width).max(0.0),
                (rect.height() - width).max(0.0)
            );
            extra.set("BS", border(*width));
        }
        Shape::Ink { strokes, width } => {
            let points = strokes.iter().flatten().copied();
            (subtype, rect, contents) = ("Ink", bounds(points).expand(*width), "");
            let _ = write!(out, "{r} {g} {b} RG {width} w 1 J 1 j {}", dash(*width));
            for stroke in strokes {
                for (i, p) in stroke.iter().enumerate() {
                    let _ = write!(out, "{} {} {} ", p[0], p[1], if i == 0 { 'm' } else { 'l' });
                }
                if let [p] = stroke[..] {
                    let _ = write!(out, "{} {} l ", p[0], p[1]);
                }
                out.push_str("S ");
            }
            let list = strokes.iter().map(|s| numbers(s.as_flattened())).collect::<Vec<_>>();
            extra.set("InkList", list);
            extra.set("BS", border(*width));
        }
        Shape::Line { from, to, width, arrow } => {
            let head = if *arrow { arrow_head(*from, *to, *width) } else { [*to, *to] };
            let tail = if *arrow && style.double { arrow_head(*to, *from, *width) } else { [*from, *from] };
            let all = [*from, *to, head[0], head[1], tail[0], tail[1]];
            (subtype, rect, contents) = ("Line", bounds(all).expand(*width), "");
            let _ = write!(
                out,
                "{r} {g} {b} RG {width} w 1 J 1 j {}{} {} m {} {} l S [] 0 d",
                dash(*width),
                from[0], from[1], to[0], to[1]
            );
            if *arrow {
                for (tip, head) in [(to, head), (from, tail)].into_iter().take(if style.double { 2 } else { 1 }) {
                    let _ = write!(
                        out,
                        " {} {} m {} {} l {} {} l S",
                        head[0][0], head[0][1], tip[0], tip[1], head[1][0], head[1][1]
                    );
                }
                let start = if style.double { "OpenArrow" } else { "None" };
                extra.set("LE", vec![start.into(), "OpenArrow".into()]);
            }
            extra.set("L", numbers(&[from[0], from[1], to[0], to[1]]));
            extra.set("BS", border(*width));
        }
        Shape::TextBox { rect: area, text, size } => {
            (subtype, rect, contents) = ("FreeText", *area, text.as_str());
            upright = true;
            let (w, h) = upright_size(rect, rotation);
            if !style.bare {
                let _ = write!(
                    out,
                    "1 1 1 rg {r} {g} {b} RG 1 w 0.5 0.5 {} {} re B ",
                    (w - 1.0).max(0.0),
                    (h - 1.0).max(0.0)
                );
            }
            let ink = if style.bare { a.color } else { [0.0; 3] };
            let _ = write!(out, "0 0 {w} {h} re W n BT {} {} {} rg /F0 {size} Tf ", ink[0], ink[1], ink[2]);
            let room = w - 2.0 * PADDING;
            for (i, line) in wrap(text, *size, room, style).into_iter().enumerate() {
                let free = (room - style.width(&line, *size)).max(0.0);
                let x = PADDING
                    + match style.align {
                        Align::Left => 0.0,
                        Align::Center => free / 2.0,
                        Align::Right => free,
                    };
                let y = h - PADDING - size * 0.8 - i as f32 * size * 1.2;
                let _ = write!(out, "1 0 0 1 {x} {y} Tm ({}) Tj ", escape(&line));
            }
            out.push_str("ET");
            resources.set("Font", dictionary! { "F0" => font(style.base_font()) });
            extra.set("DA", Object::string_literal(format!("/Helv {size} Tf {} {} {} rg", ink[0], ink[1], ink[2])));
            extra.set("Q", style.align as i64);
        }
        Shape::Stamp { rect: area, text } => {
            (subtype, rect, contents) = ("Stamp", *area, text.as_str());
            upright = true;
            let (w, h) = upright_size(rect, rotation);
            let unit = text_width(text, 1.0, true).max(0.1);
            let size = ((w - 16.0) / unit).min(h * 0.6).max(1.0);
            let _ = write!(
                out,
                "{r} {g} {b} RG {r} {g} {b} rg 2 w 1.5 1.5 {} {} re S \
                 BT /F0 {size} Tf {} {} Td ({}) Tj ET",
                (w - 3.0).max(0.0),
                (h - 3.0).max(0.0),
                (w - unit * size) / 2.0,
                h / 2.0 - size * 0.36,
                escape(text)
            );
            resources.set("Font", dictionary! { "F0" => font("Helvetica-Bold") });
        }
        Shape::Picture { rect: area, file } => {
            (subtype, rect, contents) = ("Stamp", *area, "");
            upright = true;
            let (w, h) = upright_size(rect, rotation);
            let image = images::load(file, 0).context("L'image du tampon n'est plus lisible.")?;
            let image = pages::encode(doc, images::shrink(image, 1600))?;
            let image = doc.add_object(image);
            resources.set("XObject", dictionary! { "I" => image });
            let _ = write!(out, "q {w} 0 0 {h} 0 0 cm /I Do Q");
        }
        Shape::Note { at, text } => {
            let area = Rect {
                x0: at[0] - NOTE_SIZE / 2.0,
                y0: at[1] - NOTE_SIZE / 2.0,
                x1: at[0] + NOTE_SIZE / 2.0,
                y1: at[1] + NOTE_SIZE / 2.0,
            };
            (subtype, rect, contents) = ("Text", area, text.as_str());
            upright = true;
            let _ = write!(
                out,
                "{r} {g} {b} rg 0.25 0.25 0.25 RG 1 w 1 5 18 14 re B 5 5 m 5 1 l 10 5 l B \
                 4.5 15 m 15.5 15 l 4.5 12 m 15.5 12 l 4.5 9 m 11 9 l S"
            );
            extra.set("Name", "Comment");
        }
    }

    resources.set("ExtGState", dictionary! { "S" => state });
    let mut form = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Form",
        "Resources" => resources,
    };
    if upright {
        let (w, h) = upright_size(rect, rotation);
        form.set("BBox", numbers(&[0.0, 0.0, w, h]));
        form.set("Matrix", numbers(&turned(rotation)));
    } else {
        form.set("BBox", numbers(&[rect.x0, rect.y0, rect.x1, rect.y1]));
    }
    let appearance = doc.add_object(Stream::new(form, cp1252(&out)));

    let mut dict = dictionary! {
        "Type" => "Annot",
        "Subtype" => subtype,
        "Rect" => numbers(&[rect.x0, rect.y0, rect.x1, rect.y1]),
        "C" => numbers(&a.color),
        // 4 : l'annotation est imprimée.
        "F" => 4,
        "CA" => style.opacity,
        "P" => page,
        "AP" => dictionary! { "N" => appearance },
    };
    if !contents.is_empty() {
        dict.set("Contents", text_string(contents));
    }
    dict.extend(&extra);
    remember(&mut dict, a);
    Ok(dict)
}

pub(crate) fn turned(rotation: i64) -> [f32; 6] {
    match rotation {
        90 => [0.0, 1.0, -1.0, 0.0, 0.0, 0.0],
        180 => [-1.0, 0.0, 0.0, -1.0, 0.0, 0.0],
        270 => [0.0, -1.0, 1.0, 0.0, 0.0, 0.0],
        _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
    }
}

pub(crate) fn numbers(values: &[f32]) -> Object {
    Object::Array(values.iter().map(|&v| v.into()).collect())
}

pub(crate) fn font(name: &str) -> Dictionary {
    dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => name,
        "Encoding" => "WinAnsiEncoding",
    }
}

pub(crate) fn upright_size(rect: Rect, rotation: i64) -> (f32, f32) {
    if rotation % 180 == 90 { (rect.height(), rect.width()) } else { (rect.width(), rect.height()) }
}

fn bounds(points: impl IntoIterator<Item = [f32; 2]>) -> Rect {
    points
        .into_iter()
        .map(|p| Rect::from_points(p, p))
        .reduce(|a, b| Rect {
            x0: a.x0.min(b.x0),
            y0: a.y0.min(b.y0),
            x1: a.x1.max(b.x1),
            y1: a.y1.max(b.y1),
        })
        .unwrap_or(Rect { x0: 0.0, y0: 0.0, x1: 0.0, y1: 0.0 })
}

/// Extrémités des deux traits d'une pointe de flèche placée en `to`.
pub fn arrow_head(from: [f32; 2], to: [f32; 2], width: f32) -> [[f32; 2]; 2] {
    let angle = (to[1] - from[1]).atan2(to[0] - from[0]);
    let length = 6.0 + 3.0 * width;
    [0.45f32, -0.45].map(|d| {
        let a = angle + std::f32::consts::PI + d;
        [to[0] + length * a.cos(), to[1] + length * a.sin()]
    })
}

pub(crate) fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('(', "\\(").replace(')', "\\)")
}

/// Les polices standard d'un PDF ne connaissent que ce jeu de caractères.
pub(crate) fn cp1252(text: &str) -> Vec<u8> {
    const HIGH: &str = "€\u{81}‚ƒ„…†‡ˆ‰Š‹Œ\u{8d}Ž\u{8f}\u{90}‘’“”•–—˜™š›œ\u{9d}žŸ";
    text.chars()
        .map(|c| match c as u32 {
            0..=0x7F | 0xA0..=0xFF => c as u8,
            0x202F | 0x2009 => 0xA0,
            _ => HIGH.chars().position(|h| h == c).map_or(b'?', |i| 0x80 + i as u8),
        })
        .collect()
}

/// Largeurs d'Helvetica pour les caractères 32 à 126, en millièmes de corps.
#[rustfmt::skip]
const HELVETICA: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278,
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556,
    1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778,
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556,
    333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556,
    556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];

pub fn text_width(text: &str, size: f32, bold: bool) -> f32 {
    let units: u32 = text
        .chars()
        .map(|c| {
            let base = match c {
                ' '..='~' => c,
                'À'..='Å' => 'A',
                'È'..='Ë' => 'E',
                'Ì'..='Ï' => 'I',
                'Ù'..='Ü' => 'U',
                'Ò'..='Ö' => 'O',
                'Ç' => 'C',
                'ç' => 'c',
                'ì'..='ï' => 'i',
                '’' | '‘' => 'i',
                'Œ' | 'Æ' | 'œ' | 'æ' | '…' | '—' => 'M',
                _ => 'e',
            };
            HELVETICA[base as usize - 32] as u32
        })
        .sum();
    // Le gras est plus large d'environ 7 %.
    units as f32 / 1000.0 * size * if bold { 1.07 } else { 1.0 }
}

/// Coupe un texte en lignes, aux espaces quand c'est possible.
pub(crate) fn wrap(text: &str, size: f32, width: f32, style: &Style) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        for word in paragraph.split(' ') {
            let candidate = if line.is_empty() { word.to_owned() } else { format!("{line} {word}") };
            if style.width(&candidate, size) <= width {
                line = candidate;
                continue;
            }
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            for c in word.chars() {
                line.push(c);
                if line.chars().count() > 1 && style.width(&line, size) > width {
                    line.pop();
                    lines.push(std::mem::replace(&mut line, c.to_string()));
                }
            }
        }
        lines.push(line);
    }
    lines
}

/// Hauteur nécessaire pour un texte dans une zone de cette largeur.
pub fn text_box_height(text: &str, size: f32, width: f32, style: &Style) -> f32 {
    wrap(text, size, width - 2.0 * PADDING, style).len().max(1) as f32 * size * 1.2 + 2.0 * PADDING
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_on_spaces_and_splits_long_words() {
        let lines = wrap("un deux trois\n\nanticonstitutionnellement", 10.0, 40.0, &Style::default());
        assert_eq!(lines[0], "un deux");
        assert_eq!(lines[1], "trois");
        assert_eq!(lines[2], "");
        assert!(lines.len() > 4);
        assert!(lines.iter().all(|l| text_width(l, 10.0, false) <= 40.0));
        assert_eq!(lines[3..].concat(), "anticonstitutionnellement");
    }

    #[test]
    fn french_text_fits_the_standard_encoding() {
        assert_eq!(cp1252("é€œ’"), [0xE9, 0x80, 0x9C, 0x92]);
        assert_eq!(cp1252("漢"), b"?");
    }
}
