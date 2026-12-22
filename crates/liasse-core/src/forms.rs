//! Formulaires PDF : lire les champs, les remplir, refaire les totaux.
//!
//! Chaque champ rempli reçoit sa nouvelle apparence, pour s'afficher partout de la même façon.

use std::collections::HashSet;
use std::fmt::Write;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary, text_string};

use crate::annot::{self, Align, Font, Style};
use crate::geom::Rect;
use crate::pages;

#[derive(Clone, Debug, PartialEq)]
pub enum FieldKind {
    Text { lines: bool, max: Option<usize>, secret: bool },
    Check,
    Radio,
    /// Choix : valeur gardée dans le fichier, puis texte affiché. `free` permet d'écrire autre chose.
    List { options: Vec<[String; 2]>, free: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub page: usize,
    /// Position dans la liste des annotations de la page.
    pub index: usize,
    pub rect: Rect,
    pub kind: FieldKind,
    /// Explication donnée par le formulaire, ou nom du champ.
    pub label: String,
    pub value: String,
    pub on: bool,
    pub locked: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Text(String),
    On(bool),
}

const READ_ONLY: i64 = 1;
const MULTILINE: i64 = 1 << 12;
const SECRET: i64 = 1 << 13;
const RADIO: i64 = 1 << 15;
const BUTTON: i64 = 1 << 16;
const COMBO: i64 = 1 << 17;
const FREE: i64 = 1 << 18;
const COMB: i64 = 1 << 24;

/// Les pages renvoient à leurs champs, et un champ à ses parents : une boucle dans un fichier
/// abîmé ne doit pas bloquer.
const DEPTH: usize = 32;

/// Champs d'un document, dans l'ordre des pages.
pub fn fields(path: &Path) -> Result<Vec<Field>> {
    let doc = pages::open(path)?;
    let signed = signed(&doc);
    let mut found = Vec::new();
    for (page, id) in doc.page_iter().enumerate() {
        for (index, widget) in widgets(&doc, id) {
            found.extend(widget.and_then(|w| read(&doc, w, page, index, signed)));
        }
    }
    Ok(found)
}

fn widgets(doc: &Document, page: ObjectId) -> Vec<(usize, Option<ObjectId>)> {
    let list = doc.get_dictionary(page).and_then(|p| p.get_deref(b"Annots", doc)).and_then(Object::as_array);
    list.map(|l| l.iter().map(|o| o.as_reference().ok()).enumerate().collect()).unwrap_or_default()
}

fn read(doc: &Document, id: ObjectId, page: usize, index: usize, signed: bool) -> Option<Field> {
    let dict = doc.get_dictionary(id).ok()?;
    // 2 : caché.
    let hidden = dict.get(b"F").and_then(Object::as_i64).is_ok_and(|f| f & 2 != 0);
    if hidden || dict.get(b"Subtype").and_then(Object::as_name).ok()? != b"Widget" {
        return None;
    }
    let flags = flags(doc, id);
    let kind = match inherited(doc, id, b"FT")?.as_name().ok()? {
        b"Tx" => FieldKind::Text {
            lines: flags & MULTILINE != 0,
            max: inherited(doc, id, b"MaxLen").and_then(|v| v.as_i64().ok()).and_then(|v| usize::try_from(v).ok()).filter(|v| *v > 0),
            secret: flags & SECRET != 0,
        },
        b"Btn" if flags & BUTTON != 0 => return None,
        b"Btn" if flags & RADIO != 0 => FieldKind::Radio,
        b"Btn" => FieldKind::Check,
        b"Ch" => FieldKind::List { options: options(doc, id), free: flags & COMBO != 0 && flags & FREE != 0 },
        _ => return None,
    };
    let label = inherited(doc, id, b"TU").and_then(|t| lopdf::decode_text_string(t).ok()).filter(|t| !t.trim().is_empty());
    let state = dict.get(b"AS").and_then(Object::as_name).ok();
    Some(Field {
        page,
        index,
        rect: annot::read_rect(dict)?,
        label: label.unwrap_or_else(|| name(doc, id)),
        value: value(doc, id),
        on: state.is_some_and(|s| s != b"Off"),
        locked: signed || flags & READ_ONLY != 0,
        kind,
    })
}

/// Remplir un document signé rendrait sa signature fausse.
fn signed(doc: &Document) -> bool {
    all_fields(doc).into_iter().any(|id| {
        inherited(doc, id, b"FT").and_then(|t| t.as_name().ok()) == Some(b"Sig") && inherited(doc, id, b"V").is_some()
    })
}

fn form(doc: &Document) -> Option<&Dictionary> {
    doc.catalog().ok()?.get_deref(b"AcroForm", doc).and_then(Object::as_dict).ok()
}

/// Champs qui portent une valeur : les plus bas à avoir un nom.
fn all_fields(doc: &Document) -> Vec<ObjectId> {
    let ids = |list: Option<&Object>| -> Vec<ObjectId> {
        let list = list.and_then(|l| l.as_array().ok());
        list.map(|l| l.iter().filter_map(|o| o.as_reference().ok()).collect()).unwrap_or_default()
    };
    let mut waiting = ids(form(doc).and_then(|f| f.get_deref(b"Fields", doc).ok()));
    waiting.reverse();
    let (mut seen, mut found) = (HashSet::new(), Vec::new());
    while let Some(id) = waiting.pop() {
        let Ok(dict) = doc.get_dictionary(id) else { continue };
        if !seen.insert(id) {
            continue;
        }
        let kids = ids(dict.get_deref(b"Kids", doc).ok());
        let mut named: Vec<ObjectId> =
            kids.into_iter().filter(|k| doc.get_dictionary(*k).is_ok_and(|d| d.has(b"T"))).collect();
        if named.is_empty() {
            found.push(id);
        } else {
            named.reverse();
            waiting.extend(named);
        }
    }
    found
}

fn ancestors(doc: &Document, id: ObjectId) -> impl Iterator<Item = (ObjectId, &Dictionary)> {
    let mut next = Some(id);
    std::iter::from_fn(move || {
        let id = next?;
        let dict = doc.get_dictionary(id).ok()?;
        next = dict.get(b"Parent").and_then(Object::as_reference).ok();
        Some((id, dict))
    })
    .take(DEPTH)
}

fn inherited<'a>(doc: &'a Document, id: ObjectId, key: &[u8]) -> Option<&'a Object> {
    ancestors(doc, id).find_map(|(_, dict)| dict.get_deref(key, doc).ok())
}

fn flags(doc: &Document, id: ObjectId) -> i64 {
    inherited(doc, id, b"Ff").and_then(|f| f.as_i64().ok()).unwrap_or(0)
}

fn name(doc: &Document, id: ObjectId) -> String {
    let mut parts: Vec<String> =
        ancestors(doc, id).filter_map(|(_, d)| lopdf::decode_text_string(d.get_deref(b"T", doc).ok()?).ok()).collect();
    parts.reverse();
    parts.join(".")
}

fn options(doc: &Document, id: ObjectId) -> Vec<[String; 2]> {
    let list = inherited(doc, id, b"Opt").and_then(|o| o.as_array().ok());
    let text = |o: &Object| doc.dereference(o).ok().and_then(|(_, o)| lopdf::decode_text_string(o).ok());
    let option = |o: &Object| match doc.dereference(o).ok()?.1 {
        Object::Array(pair) => Some([text(pair.first()?)?, text(pair.get(1)?)?]),
        _ => text(o).map(|t| [t.clone(), t]),
    };
    list.map(|l| l.iter().filter_map(option).collect()).unwrap_or_default()
}

fn value(doc: &Document, id: ObjectId) -> String {
    match inherited(doc, id, b"V") {
        Some(Object::Name(name)) => String::from_utf8_lossy(name).into_owned(),
        Some(Object::Array(list)) => list.first().and_then(|v| lopdf::decode_text_string(v).ok()).unwrap_or_default(),
        Some(Object::Stream(text)) => {
            let bytes = text.get_plain_content().unwrap_or_default();
            lopdf::decode_text_string(&Object::string_literal(bytes)).unwrap_or_default()
        }
        Some(value) => lopdf::decode_text_string(value).unwrap_or_default(),
        None => String::new(),
    }
}

/// Champ qui porte la valeur d'une case, et toutes ses cases : la même valeur peut se montrer
/// à plusieurs endroits.
fn owner(doc: &Document, widget: ObjectId) -> (ObjectId, Vec<ObjectId>) {
    let field = ancestors(doc, widget).find(|(_, d)| d.has(b"T")).map_or(widget, |(id, _)| id);
    let kids = doc.get_dictionary(field).and_then(|d| d.get_deref(b"Kids", doc)).and_then(Object::as_array);
    let kids: Vec<ObjectId> = kids.map(|l| l.iter().filter_map(|k| k.as_reference().ok()).collect()).unwrap_or_default();
    (field, if kids.is_empty() { vec![field] } else { kids })
}

/// Remplit un champ. Les totaux sont l'affaire de [`calculate`], une fois tous les champs remplis.
pub(crate) fn fill(doc: &mut Document, page: ObjectId, index: usize, new: &Value) -> Result<()> {
    let widget = widgets(doc, page).get(index).and_then(|(_, id)| *id).context("ce champ n'existe plus")?;
    let field = read(doc, widget, 0, index, signed(doc)).context("ce champ n'existe plus")?;
    ensure!(!field.locked, "Ce champ ne se remplit pas.");
    match (new, &field.kind) {
        (Value::Text(text), FieldKind::Text { .. } | FieldKind::List { .. }) => set_text(doc, widget, text),
        (Value::On(on), FieldKind::Check | FieldKind::Radio) => tick(doc, widget, *on),
        _ => bail!("Cette valeur ne va pas dans ce champ."),
    }
}

/// Un formulaire double garde ses valeurs une seconde fois, dans un format que presque aucun
/// programme ne lit plus. Il ne dirait plus la même chose que la page.
pub(crate) fn finish(doc: &mut Document) -> Result<()> {
    calculate(doc)?;
    let form = doc.catalog()?.get(b"AcroForm").and_then(Object::as_reference);
    match form {
        Ok(id) => drop(doc.get_dictionary_mut(id)?.remove(b"XFA")),
        Err(_) => {
            if let Ok(form) = doc.catalog_mut()?.get_mut(b"AcroForm").and_then(Object::as_dict_mut) {
                form.remove(b"XFA");
            }
        }
    }
    Ok(())
}

fn set_text(doc: &mut Document, widget: ObjectId, text: &str) -> Result<()> {
    let (field, widgets) = owner(doc, widget);
    let options = options(doc, field);
    let kept = options.iter().find(|o| o[0] == text || o[1] == text).map_or(text, |o| &o[0]).to_owned();
    let shown = options.iter().find(|o| o[0] == kept).map_or(text, |o| &o[1]).to_owned();
    let shown = script(doc, field, b"F").and_then(|js| formatted(&js, &shown)).unwrap_or(shown);
    let dict = doc.get_dictionary_mut(field)?;
    dict.set("V", text_string(&kept));
    // Rang du choix et texte enrichi : ils parleraient encore de l'ancienne valeur.
    dict.remove(b"I");
    dict.remove(b"RV");
    for id in widgets {
        let look = text_look(doc, id, &shown)?;
        let look = doc.add_object(look);
        doc.get_dictionary_mut(id)?.set("AP", dictionary! { "N" => look });
    }
    Ok(())
}

/// Nom que porte une case quand elle est cochée.
fn on_state(doc: &Document, widget: ObjectId) -> Option<Vec<u8>> {
    let looks = doc.get_dictionary(widget).ok()?.get_deref(b"AP", doc).ok()?.as_dict().ok()?;
    let looks = looks.get_deref(b"N", doc).ok()?.as_dict().ok()?;
    looks.iter().map(|(name, _)| name.clone()).find(|name| name != b"Off")
}

fn tick(doc: &mut Document, widget: ObjectId, on: bool) -> Result<()> {
    let (field, widgets) = owner(doc, widget);
    for (i, id) in widgets.iter().enumerate() {
        if on_state(doc, *id).is_none() {
            let radio = flags(doc, field) & RADIO != 0;
            let state = if radio { format!("Choix{}", i + 1) } else { "Oui".into() };
            let (ticked, empty) = (tick_look(doc, *id, radio, true)?, tick_look(doc, *id, radio, false)?);
            let mut looks = dictionary! { "Off" => doc.add_object(empty) };
            looks.set(state, doc.add_object(ticked));
            doc.get_dictionary_mut(*id)?.set("AP", dictionary! { "N" => looks });
        }
    }
    let chosen = if on { on_state(doc, widget).context("case sans apparence")? } else { b"Off".to_vec() };
    for id in widgets {
        let same = on && on_state(doc, id).as_ref() == Some(&chosen);
        let state = if same { chosen.clone() } else { b"Off".to_vec() };
        doc.get_dictionary_mut(id)?.set("AS", Object::Name(state));
    }
    doc.get_dictionary_mut(field)?.set("V", Object::Name(chosen));
    Ok(())
}

/// Cadre d'une case : taille droite, sens de lecture, fond et contour.
struct Frame {
    size: [f32; 2],
    turn: i64,
    border: f32,
    paint: String,
}

fn frame(doc: &Document, widget: ObjectId) -> Result<Frame> {
    let dict = doc.get_dictionary(widget)?;
    let rect = annot::read_rect(dict).context("champ sans cadre")?;
    let look = dict.get_deref(b"MK", doc).and_then(Object::as_dict).ok();
    let turn = look.and_then(|l| l.get_deref(b"R", doc).ok()?.as_i64().ok()).unwrap_or(0).rem_euclid(360);
    let (w, h) = annot::upright_size(rect, turn);
    let color = |key: &[u8], ops: [&str; 3]| {
        let values: Vec<f32> = look?.get_deref(key, doc).ok()?.as_array().ok()?.iter().filter_map(|v| v.as_float().ok()).collect();
        let op = match values.len() {
            1 => ops[0],
            3 => ops[1],
            4 => ops[2],
            _ => return None,
        };
        Some(values.iter().map(|v| format!("{v} ")).collect::<String>() + op)
    };
    let width = dict.get_deref(b"BS", doc).and_then(Object::as_dict).and_then(|b| b.get(b"W")).and_then(Object::as_float);
    let mut border = width.unwrap_or(1.0).clamp(0.0, 10.0);
    let mut paint = String::new();
    if let Some(fill) = color(b"BG", ["g", "rg", "k"]) {
        let _ = write!(paint, "{fill} 0 0 {w} {h} re f ");
    }
    match color(b"BC", ["G", "RG", "K"]).filter(|_| border > 0.0) {
        Some(stroke) => {
            let _ = write!(paint, "{stroke} {border} w {0} {0} {1} {2} re S ", border / 2.0, (w - border).max(0.0), (h - border).max(0.0));
        }
        None => border = 0.0,
    }
    Ok(Frame { size: [w, h], turn, border, paint })
}

fn stream(frame: &Frame, content: &str, font: Dictionary) -> Stream {
    let [w, h] = frame.size;
    let dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Form",
        "Resources" => dictionary! { "Font" => dictionary! { "F0" => font } },
        "BBox" => annot::numbers(&[0.0, 0.0, w, h]),
        "Matrix" => annot::numbers(&annot::turned(frame.turn)),
    };
    Stream::new(dict, annot::cp1252(content))
}

fn tick_look(doc: &Document, widget: ObjectId, radio: bool, on: bool) -> Result<Stream> {
    let frame = frame(doc, widget)?;
    let [w, h] = frame.size;
    let size = w.min(h) * 0.8;
    // Police de symboles : « 4 » est une coche, « l » un rond plein.
    let (sign, wide, up) = if radio { ("l", 0.79, 0.35) } else { ("4", 0.846, 0.35) };
    let mut content = frame.paint.clone();
    if on {
        let _ = write!(content, "BT 0 g /F0 {size} Tf {} {} Td ({sign}) Tj ET", (w - wide * size) / 2.0, h / 2.0 - up * size);
    }
    let font = dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "ZapfDingbats" };
    Ok(stream(&frame, &content, font))
}

/// Police, taille et couleur demandées par le formulaire, comme « /Helv 12 Tf 0 g ».
fn wanted(look: &str) -> (Style, f32, String) {
    let words: Vec<&str> = look.split_whitespace().collect();
    let at = |op: &str, before: usize| words.iter().rposition(|w| *w == op).and_then(|i| i.checked_sub(before));
    let font = at("Tf", 2).map_or("", |i| words[i]).to_lowercase();
    let size = at("Tf", 1).and_then(|i| words[i].parse().ok()).unwrap_or(0.0);
    let color = [("rg", 3), ("k", 4), ("g", 1)]
        .into_iter()
        .find_map(|(op, count)| Some(words[at(op, count)?..].get(..=count)?.join(" ")))
        .unwrap_or_else(|| "0 g".into());
    let style = Style {
        font: if font.contains("ti") {
            Font::Times
        } else if font.contains("co") {
            Font::Courier
        } else {
            Font::Helvetica
        },
        bold: font.contains("bold") || font.ends_with("bo"),
        ..Style::default()
    };
    (style, size, color)
}

fn text_look(doc: &Document, widget: ObjectId, text: &str) -> Result<Stream> {
    let frame = frame(doc, widget)?;
    let [w, h] = frame.size;
    let look = inherited(doc, widget, b"DA").or_else(|| form(doc)?.get_deref(b"DA", doc).ok());
    let look = look.and_then(|d| d.as_str().ok()).map(|d| String::from_utf8_lossy(d).into_owned()).unwrap_or_default();
    let (mut style, asked, color) = wanted(&look);
    style.align = match inherited(doc, widget, b"Q").and_then(|q| q.as_i64().ok()) {
        Some(1) => Align::Center,
        Some(2) => Align::Right,
        _ => Align::Left,
    };
    let flags = flags(doc, widget);
    let text = if flags & SECRET != 0 { "*".repeat(text.chars().count()) } else { text.to_owned() };
    let button = inherited(doc, widget, b"FT").and_then(|t| t.as_name().ok()) == Some(b"Ch");
    let pad = frame.border + 2.0;
    let room = (w - 2.0 * pad).max(1.0);
    let lines = flags & MULTILINE != 0 && !button;
    let comb = inherited(doc, widget, b"MaxLen").and_then(|m| m.as_i64().ok()).filter(|m| flags & COMB != 0 && *m > 0 && !lines);

    let mut content = frame.paint.clone();
    let _ = write!(content, "/Tx BMC q {0} {0} {1} {2} re W n BT {color} ", frame.border, (w - 2.0 * frame.border).max(0.0), (h - 2.0 * frame.border).max(0.0));
    if lines {
        let height = |size: f32| annot::wrap(&text, size, room, &style).len() as f32 * size * 1.15;
        let size = if asked > 0.0 {
            asked
        } else {
            // Taille laissée libre : la plus grande qui fait tout tenir.
            (4..=12).rev().map(|s| s as f32).find(|s| height(*s) <= h - 2.0 * pad).unwrap_or(4.0)
        };
        let _ = write!(content, "/F0 {size} Tf ");
        for (i, line) in annot::wrap(&text, size, room, &style).iter().enumerate() {
            let x = pad + shift(&style, line, size, room);
            let y = h - pad - size * 0.8 - i as f32 * size * 1.15;
            let _ = write!(content, "1 0 0 1 {x} {y} Tm ({}) Tj ", annot::escape(line));
        }
    } else {
        let text = text.replace(['\r', '\n'], " ");
        let size = if asked > 0.0 {
            asked
        } else {
            let fitting = room / style.width(&text, 1.0).max(0.01);
            ((h - 2.0 * frame.border) * 0.7).min(if comb.is_some() { f32::MAX } else { fitting }).clamp(4.0, 14.0)
        };
        let y = h / 2.0 - size * 0.35;
        let _ = write!(content, "/F0 {size} Tf ");
        match comb {
            Some(count) => {
                let cell = w / count as f32;
                for (i, c) in text.chars().take(count as usize).enumerate() {
                    let c = c.to_string();
                    let x = (i as f32 + 0.5) * cell - style.width(&c, size) / 2.0;
                    let _ = write!(content, "1 0 0 1 {x} {y} Tm ({}) Tj ", annot::escape(&c));
                }
            }
            None => {
                let x = pad + shift(&style, &text, size, room);
                let _ = write!(content, "1 0 0 1 {x} {y} Tm ({}) Tj ", annot::escape(&text));
            }
        }
    }
    content.push_str("ET Q EMC");
    Ok(stream(&frame, &content, annot::font(style.base_font())))
}

fn shift(style: &Style, line: &str, size: f32, room: f32) -> f32 {
    let free = (room - style.width(line, size)).max(0.0);
    match style.align {
        Align::Left => 0.0,
        Align::Center => free / 2.0,
        Align::Right => free,
    }
}

/// Petit programme attaché à un champ : « F » pour l'affichage, « C » pour le calcul.
fn script(doc: &Document, field: ObjectId, event: &[u8]) -> Option<String> {
    let action = inherited(doc, field, b"AA").or_else(|| {
        // Quand le champ et sa case sont séparés, l'un ou l'autre porte le programme.
        let kid = doc.get_dictionary(field).ok()?.get_deref(b"Kids", doc).ok()?.as_array().ok()?.first()?;
        doc.dereference(kid).ok()?.1.as_dict().ok()?.get_deref(b"AA", doc).ok()
    })?;
    match action.as_dict().ok()?.get_deref(event, doc).ok()?.as_dict().ok()?.get_deref(b"JS", doc).ok()? {
        Object::Stream(text) => Some(String::from_utf8_lossy(&text.get_plain_content().ok()?).into_owned()),
        text => lopdf::decode_text_string(text).ok(),
    }
}

/// Ce qui est entre les parenthèses d'un appel, découpé aux virgules hors des guillemets.
fn arguments(js: &str, function: &str) -> Option<Vec<String>> {
    let rest = js[js.find(function)? + function.len()..].trim_start().strip_prefix('(')?;
    let (mut depth, mut quote) = (0, None);
    let mut found = vec![String::new()];
    for c in rest.chars() {
        let last = found.last_mut()?;
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => last.push(c),
            (None, '"' | '\'') => quote = Some(c),
            (None, ')' | ']') if depth == 0 => return Some(found),
            (None, ')' | ']') => depth -= 1,
            // « new Array » n'est pas un nom de champ.
            (None, '(' | '[') => {
                last.clear();
                depth += 1;
            }
            (None, ',') => found.push(String::new()),
            (None, c) if c.is_whitespace() => {}
            _ => last.push(c),
        }
    }
    None
}

/// Nombre écrit à la française ou à l'anglaise.
fn number(text: &str) -> Option<f64> {
    let mut kept: String = text.chars().filter(|c| c.is_ascii_digit() || matches!(c, ',' | '.' | '-')).collect();
    if !kept.contains(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let decimal = kept.rfind([',', '.']).filter(|&at| {
        let sign = &kept[at..=at];
        // « 1.234.567 » : des milliers, pas des décimales.
        kept.matches(sign).count() == 1
    });
    if let Some(at) = decimal {
        let (whole, part) = (kept[..at].replace([',', '.'], ""), &kept[at + 1..]);
        kept = format!("{whole}.{part}");
    } else {
        kept = kept.replace([',', '.'], "");
    }
    kept.parse().ok()
}

/// `AFNumber_Format(décimales, séparateurs, négatifs, _, monnaie, devant)` et
/// `AFPercent_Format(décimales, séparateurs)`.
fn formatted(js: &str, text: &str) -> Option<String> {
    let (args, percent) = match arguments(js, "AFNumber_Format") {
        Some(args) => (args, false),
        None => (arguments(js, "AFPercent_Format")?, true),
    };
    let value = number(text)? * if percent { 100.0 } else { 1.0 };
    let whole = |i: usize| args.get(i).and_then(|a| a.parse::<usize>().ok()).unwrap_or(0);
    let (thousands, decimal) = match whole(1) {
        0 => (",", "."),
        1 => ("", "."),
        2 => (".", ","),
        3 => ("", ","),
        _ => ("'", "."),
    };
    let digits = format!("{:.*}", whole(0).min(10), value.abs());
    let (units, part) = digits.split_once('.').unwrap_or((&digits, ""));
    let mut out = String::new();
    for (i, c) in units.chars().enumerate() {
        if i > 0 && (units.len() - i).is_multiple_of(3) {
            out.push_str(thousands);
        }
        out.push(c);
    }
    if !part.is_empty() {
        out.push_str(decimal);
        out.push_str(part);
    }
    if percent {
        out.push('%');
    } else if let Some(money) = args.get(4) {
        out = if args.get(5).is_some_and(|a| a == "true") { format!("{money}{out}") } else { format!("{out}{money}") };
    }
    let zero = digits.chars().all(|c| matches!(c, '0' | '.'));
    Some(if value < 0.0 && !zero { format!("-{out}") } else { out })
}

/// Refait les totaux que le formulaire décrit de la façon courante : somme, produit, moyenne,
/// plus petit et plus grand. Les autres calculs sont des programmes, qui ne sont pas lancés.
fn calculate(doc: &mut Document) -> Result<()> {
    let Some(order) = form(doc).and_then(|f| f.get_deref(b"CO", doc).ok()?.as_array().ok()).cloned() else { return Ok(()) };
    let fields: Vec<(String, ObjectId)> = all_fields(doc).into_iter().map(|id| (name(doc, id), id)).collect();
    for id in order.iter().filter_map(|o| o.as_reference().ok()) {
        let Some(args) = script(doc, id, b"C").and_then(|js| arguments(&js, "AFSimple_Calculate")) else { continue };
        let Some((operation, names)) = args.split_first() else { continue };
        let values: Vec<f64> = names
            .iter()
            .flat_map(|n| n.split(','))
            .flat_map(|wanted| {
                let wanted = wanted.trim();
                let under = move |n: &str| n == wanted || n.strip_prefix(wanted).is_some_and(|rest| rest.starts_with('.'));
                fields.iter().filter(move |(n, _)| !wanted.is_empty() && under(n))
            })
            .filter_map(|(_, id)| number(&value(doc, *id)))
            .collect();
        let sum: f64 = values.iter().sum();
        let result = match operation.as_str() {
            _ if values.is_empty() => 0.0,
            "SUM" => sum,
            "PRD" => values.iter().product(),
            "AVG" => sum / values.len() as f64,
            "MIN" => values.iter().copied().fold(f64::INFINITY, f64::min),
            "MAX" => values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            _ => continue,
        };
        // Sans les poussières du calcul binaire : 0,1 + 0,2 fait 0,3.
        let result = ((result * 1e6).round() / 1e6).to_string();
        set_text(doc, id, &result)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_read_and_written_both_ways() {
        assert_eq!(number("1 234,50 €"), Some(1234.5));
        assert_eq!(number("1,234.50"), Some(1234.5));
        assert_eq!(number("1.234.567"), Some(1_234_567.0));
        assert_eq!(number("-12"), Some(-12.0));
        assert_eq!(number("néant"), None);
        assert_eq!(formatted(r#"AFNumber_Format(2, 2, 0, 0, " €", false);"#, "1234.5").unwrap(), "1.234,50 €");
        assert_eq!(formatted(r#"AFNumber_Format(0, 0, 0, 0, "$", true);"#, "-1234567").unwrap(), "-$1,234,567");
        assert_eq!(formatted("AFPercent_Format(1, 3);", "0,055").unwrap(), "5,5%");
        assert_eq!(formatted("AFDate_FormatEx(\"dd/mm/yyyy\")", "3"), None);
    }

    #[test]
    fn calls_are_split_outside_quotes() {
        let args = arguments(r#"AFSimple_Calculate("SUM", new Array ("prix, net", "port"));"#, "AFSimple_Calculate").unwrap();
        assert_eq!(args, ["SUM", "prix, net", "port"]);
    }
}
