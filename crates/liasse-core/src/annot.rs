//! Annotations PDF standard : lisibles et modifiables dans les autres lecteurs.
//!
//! Chaque annotation porte son apparence, pour s'afficher partout de la même façon.

use std::fmt::Write;
use std::path::Path;

use anyhow::{Context, Result};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary, text_string};

use crate::geom::Rect;
use crate::pages;

pub type Color = [f32; 3];

/// Les coordonnées sont en points PDF, dans l'espace de la page non tournée.
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Highlight(Rect),
    Rectangle { rect: Rect, width: f32 },
    Ink { strokes: Vec<Vec<[f32; 2]>>, width: f32 },
    Line { from: [f32; 2], to: [f32; 2], width: f32, arrow: bool },
    TextBox { rect: Rect, text: String, size: f32 },
    Note { at: [f32; 2], text: String },
    Stamp { rect: Rect, text: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Annotation {
    pub shape: Shape,
    pub color: Color,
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
    Move { index: usize, by: [f32; 2] },
}

/// Applique des modifications, chacune à une page (à partir de 0).
pub fn apply(path: &Path, edits: &[(usize, Edit)]) -> Result<Vec<u8>> {
    let mut doc = pages::open(path)?;
    for (page, edit) in edits {
        apply_one(&mut doc, *page, edit)?;
    }
    pages::to_bytes(&mut doc)
}

fn apply_one(doc: &mut Document, page: usize, edit: &Edit) -> Result<()> {
    let id = doc.page_iter().nth(page).with_context(|| format!("la page {} n'existe pas", page + 1))?;
    let mut list = doc
        .get_dictionary(id)?
        .get_deref(b"Annots", doc)
        .and_then(Object::as_array)
        .cloned()
        .unwrap_or_default();
    match edit {
        Edit::Add(annotation) => {
            let rotation = rotation(doc, id);
            let dict = build(doc, annotation, rotation, id);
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
        Edit::Move { index, by } => {
            let entry = list.get_mut(*index).context("cette annotation n'existe plus")?;
            match entry {
                Object::Reference(id) => {
                    let id = *id;
                    let mut dict = doc.get_dictionary(id)?.clone();
                    translate(doc, &mut dict, *by);
                    doc.objects.insert(id, Object::Dictionary(dict));
                }
                Object::Dictionary(dict) => {
                    let mut moved = dict.clone();
                    translate(doc, &mut moved, *by);
                    *dict = moved;
                }
                _ => {}
            }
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

/// Décale toutes les coordonnées. L'apparence suit d'elle-même le rectangle.
fn translate(doc: &Document, dict: &mut Dictionary, by: [f32; 2]) {
    fn shift(doc: &Document, object: &Object, by: [f32; 2]) -> Object {
        let Ok((_, Object::Array(values))) = doc.dereference(object) else {
            return object.clone();
        };
        let nested = values.iter().any(|v| matches!(v, Object::Array(_) | Object::Reference(_)));
        let moved = values.iter().enumerate().map(|(i, v)| {
            if nested {
                shift(doc, v, by)
            } else {
                v.as_float().map_or_else(|_| v.clone(), |f| (f + by[i % 2]).into())
            }
        });
        Object::Array(moved.collect())
    }
    for key in [&b"Rect"[..], b"QuadPoints", b"L", b"Vertices", b"InkList", b"CL"] {
        if let Ok(value) = dict.get(key) {
            let moved = shift(doc, value, by);
            dict.set(key, moved);
        }
    }
}

const NOTE_SIZE: f32 = 20.0;
const PADDING: f32 = 4.0;

fn build(doc: &mut Document, a: &Annotation, rotation: i64, page: ObjectId) -> Dictionary {
    let [r, g, b] = a.color;
    let mut out = String::new();
    let mut resources = Dictionary::new();
    let mut extra = Dictionary::new();
    let (subtype, rect, contents);
    // Le texte est composé dans le sens de lecture, puis tourné avec la page.
    let mut upright = false;
    match &a.shape {
        Shape::Highlight(area) => {
            (subtype, rect, contents) = ("Highlight", *area, "");
            resources.set(
                "ExtGState",
                dictionary! { "M" => dictionary! { "BM" => "Multiply" } },
            );
            let _ = write!(
                out,
                "/M gs {r} {g} {b} rg {} {} {} {} re f",
                rect.x0, rect.y0, rect.width(), rect.height()
            );
            let Rect { x0, y0, x1, y1 } = rect;
            extra.set("QuadPoints", numbers(&[x0, y1, x1, y1, x0, y0, x1, y0]));
        }
        Shape::Rectangle { rect: area, width } => {
            (subtype, rect, contents) = ("Square", *area, "");
            let _ = write!(
                out,
                "{r} {g} {b} RG {width} w {} {} {} {} re S",
                rect.x0 + width / 2.0,
                rect.y0 + width / 2.0,
                (rect.width() - width).max(0.0),
                (rect.height() - width).max(0.0)
            );
            extra.set("BS", dictionary! { "W" => *width });
        }
        Shape::Ink { strokes, width } => {
            let points = strokes.iter().flatten().copied();
            (subtype, rect, contents) = ("Ink", bounds(points).expand(*width), "");
            let _ = write!(out, "{r} {g} {b} RG {width} w 1 J 1 j ");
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
            extra.set("BS", dictionary! { "W" => *width });
        }
        Shape::Line { from, to, width, arrow } => {
            let head = if *arrow { arrow_head(*from, *to, *width) } else { [*to, *to] };
            let all = [*from, *to, head[0], head[1]];
            (subtype, rect, contents) = ("Line", bounds(all).expand(*width), "");
            let _ = write!(
                out,
                "{r} {g} {b} RG {width} w 1 J 1 j {} {} m {} {} l S",
                from[0], from[1], to[0], to[1]
            );
            if *arrow {
                let _ = write!(
                    out,
                    " {} {} m {} {} l {} {} l S",
                    head[0][0], head[0][1], to[0], to[1], head[1][0], head[1][1]
                );
                extra.set("LE", vec!["None".into(), "OpenArrow".into()]);
            }
            extra.set("L", numbers(&[from[0], from[1], to[0], to[1]]));
            extra.set("BS", dictionary! { "W" => *width });
        }
        Shape::TextBox { rect: area, text, size } => {
            (subtype, rect, contents) = ("FreeText", *area, text.as_str());
            upright = true;
            let (w, h) = upright_size(rect, rotation);
            let _ = write!(
                out,
                "1 1 1 rg {r} {g} {b} RG 1 w 0.5 0.5 {} {} re B ",
                (w - 1.0).max(0.0),
                (h - 1.0).max(0.0)
            );
            let _ = write!(
                out,
                "0 0 {w} {h} re W n BT 0 0 0 rg /F0 {size} Tf {} TL {PADDING} {} Td ",
                size * 1.2,
                h - PADDING - size * 0.8
            );
            for line in wrap(text, *size, w - 2.0 * PADDING) {
                let _ = write!(out, "({}) Tj T* ", escape(&line));
            }
            out.push_str("ET");
            resources.set("Font", dictionary! { "F0" => font("Helvetica") });
            extra.set("DA", Object::string_literal(format!("/Helv {size} Tf 0 g")));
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

    let mut form = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Form",
        "Resources" => resources,
    };
    if upright {
        let (w, h) = upright_size(rect, rotation);
        form.set("BBox", numbers(&[0.0, 0.0, w, h]));
        let turn: [f32; 6] = match rotation {
            90 => [0.0, 1.0, -1.0, 0.0, 0.0, 0.0],
            180 => [-1.0, 0.0, 0.0, -1.0, 0.0, 0.0],
            270 => [0.0, -1.0, 1.0, 0.0, 0.0, 0.0],
            _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        };
        form.set("Matrix", numbers(&turn));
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
        "P" => page,
        "AP" => dictionary! { "N" => appearance },
    };
    if !contents.is_empty() {
        dict.set("Contents", text_string(contents));
    }
    dict.extend(&extra);
    dict
}

fn numbers(values: &[f32]) -> Object {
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

fn upright_size(rect: Rect, rotation: i64) -> (f32, f32) {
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

fn escape(text: &str) -> String {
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
pub(crate) fn wrap(text: &str, size: f32, width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        for word in paragraph.split(' ') {
            let candidate = if line.is_empty() { word.to_owned() } else { format!("{line} {word}") };
            if text_width(&candidate, size, false) <= width {
                line = candidate;
                continue;
            }
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            for c in word.chars() {
                line.push(c);
                if line.chars().count() > 1 && text_width(&line, size, false) > width {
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
pub fn text_box_height(text: &str, size: f32, width: f32) -> f32 {
    wrap(text, size, width - 2.0 * PADDING).len().max(1) as f32 * size * 1.2 + 2.0 * PADDING
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_on_spaces_and_splits_long_words() {
        let lines = wrap("un deux trois\n\nanticonstitutionnellement", 10.0, 40.0);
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
