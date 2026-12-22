//! Nouvelles pages faites à partir d'autres : numéros, plusieurs pages par feuille, page vide.

use std::path::Path;

use anyhow::{Context, Result, ensure};
use liasse_devices::Word;
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary};

use crate::annot::{cp1252, font, text_width};
use crate::pages::{finish, flatten, geometry, open, open_any, pick, to_bytes};

pub const A4: [f32; 2] = [595.0, 842.0];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Corner {
    BottomLeft,
    #[default]
    BottomCenter,
    BottomRight,
    TopLeft,
    TopCenter,
    TopRight,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Numbering {
    pub corner: Corner,
    /// Numéro de la première page.
    pub first: u32,
    /// Écrire « 3 / 12 » au lieu de « 3 ».
    pub total: bool,
    pub before: String,
    pub size: f32,
}

impl Default for Numbering {
    fn default() -> Self {
        Self { corner: Corner::default(), first: 1, total: false, before: String::new(), size: 11.0 }
    }
}

/// Écrit un numéro sur les pages choisies, dans le sens de lecture de chacune.
pub fn number(path: &Path, pages: &[usize], numbering: &Numbering) -> Result<Vec<u8>> {
    let mut doc = open(path)?;
    let all = flatten(&mut doc)?;
    let ids = pick(&all, pages)?;
    let last = numbering.first as usize + ids.len() - 1;
    let font = doc.add_object(font("Helvetica"));
    for (i, id) in ids.into_iter().enumerate() {
        let number = numbering.first as usize + i;
        let mut text = format!("{}{number}", numbering.before);
        if numbering.total {
            text.push_str(&format!(" / {last}"));
        }
        let geom = geometry(&doc, id);
        let [width, height] = geom.display_size();
        let size = numbering.size;
        let (margin, wide) = (28.0, text_width(&text, size, false));
        let x = match numbering.corner {
            Corner::BottomLeft | Corner::TopLeft => margin,
            Corner::BottomCenter | Corner::TopCenter => (width - wide) / 2.0,
            Corner::BottomRight | Corner::TopRight => width - margin - wide,
        };
        let y = match numbering.corner {
            Corner::BottomLeft | Corner::BottomCenter | Corner::BottomRight => height - margin,
            _ => margin + size * 0.7,
        };
        let at = geom.to_pdf([x / width, y / height]);
        let (sin, cos) = (geom.rotation as f32).to_radians().sin_cos();
        let name = add_resource(&mut doc, id, b"Font", font)?;
        let hex: String = cp1252(&text).iter().map(|b| format!("{b:02X}")).collect();
        let draw = format!(
            "Q q BT /{name} {size} Tf 0 g {cos:.4} {sin:.4} {:.4} {cos:.4} {:.3} {:.3} Tm <{hex}> Tj ET Q",
            -sin, at[0], at[1]
        );
        draw_after(&mut doc, id, draw)?;
    }
    to_bytes(&mut doc)
}

/// Dessine par-dessus une page. L'état qu'elle laisse ne doit rien déplacer : `draw`
/// commence par « Q ».
fn draw_after(doc: &mut Document, page: ObjectId, draw: String) -> Result<()> {
    let start = doc.add_object(Stream::new(Dictionary::new(), b"q ".to_vec()));
    let end = doc.add_object(Stream::new(Dictionary::new(), draw.into_bytes()));
    let mut contents = vec![Object::Reference(start)];
    contents.extend(doc.get_page_contents(page).into_iter().map(Object::Reference));
    contents.push(end.into());
    doc.get_dictionary_mut(page)?.set("Contents", contents);
    Ok(())
}

/// Écrit les mots lus sur des pages numérisées, invisibles et à leur place : le document se
/// cherche et se copie alors dans tous les programmes.
pub fn write_words(mut doc: Document, pages: &[(usize, Vec<Word>)]) -> Result<Vec<u8>> {
    let all = flatten(&mut doc)?;
    let font = doc.add_object(font("Helvetica"));
    for (page, words) in pages {
        let id = *all.get(*page).context("page absente")?;
        let geom = geometry(&doc, id);
        let [width, height] = geom.display_size();
        let (sin, cos) = (geom.rotation as f32).to_radians().sin_cos();
        let name = add_resource(&mut doc, id, b"Font", font)?;
        // Mode 3 : ni rempli, ni tracé.
        let mut draw = String::from("Q q BT 3 Tr ");
        for word in words {
            let [x0, y0, x1, y1] = word.area;
            let size = ((y1 - y0) * height).max(1.0);
            let natural = text_width(&word.text, size, false).max(0.1);
            let stretch = ((x1 - x0) * width / natural * 100.0).clamp(10.0, 500.0);
            // La ligne d'écriture est un peu au-dessus du bas du mot.
            let at = geom.to_pdf([x0, y1 - (y1 - y0) * 0.2]);
            let hex: String = cp1252(&word.text).iter().chain(b" ").map(|b| format!("{b:02X}")).collect();
            draw += &format!(
                "/{name} {size:.2} Tf {stretch:.1} Tz {cos:.4} {sin:.4} {:.4} {cos:.4} {:.3} {:.3} Tm <{hex}> Tj ",
                -sin, at[0], at[1]
            );
        }
        draw += "ET Q";
        draw_after(&mut doc, id, draw)?;
    }
    to_bytes(&mut doc)
}

/// Ajoute une ressource à une page, sous un nom libre. Les ressources peuvent être partagées :
/// la page reçoit sa propre copie.
fn add_resource(doc: &mut Document, page: ObjectId, kind: &[u8], object: ObjectId) -> Result<String> {
    let dict = |d: &Dictionary, key: &[u8], doc: &Document| -> Dictionary {
        d.get_deref(key, doc).and_then(Object::as_dict).cloned().unwrap_or_default()
    };
    let mut resources = dict(doc.get_dictionary(page)?, b"Resources", doc);
    let mut group = dict(&resources, kind, doc);
    let name = (0..).map(|i| format!("Liasse{i}")).find(|n| !group.has(n.as_bytes())).context("ressources")?;
    group.set(name.as_bytes(), object);
    resources.set(kind, group);
    doc.get_dictionary_mut(page)?.set("Resources", resources);
    Ok(name)
}

/// Plusieurs pages par feuille A4. `captions` ajoute le numéro sous chacune.
pub fn impose(path: &Path, [columns, rows]: [usize; 2], captions: bool) -> Result<Vec<u8>> {
    ensure!(columns > 0 && rows > 0, "grille vide");
    let mut doc = open_any(path)?;
    let all = flatten(&mut doc)?;
    let sizes: Vec<_> = all.iter().map(|&id| geometry(&doc, id).display_size()).collect();
    // Des pages en largeur remplissent mieux une feuille couchée.
    let wide = sizes.iter().filter(|[w, h]| w > h).count() * 2 > sizes.len();
    let sheet = if wide { [A4[1], A4[0]] } else { A4 };
    let (margin, gap, caption) = (24.0, 12.0, if captions { 14.0 } else { 0.0 });
    let cell = [
        (sheet[0] - 2.0 * margin - gap * (columns - 1) as f32) / columns as f32,
        (sheet[1] - 2.0 * margin - gap * (rows - 1) as f32) / rows as f32,
    ];
    let font = doc.add_object(font("Helvetica"));
    let mut sheets = Vec::new();
    for (n, group) in all.chunks(columns * rows).enumerate() {
        let (mut content, mut forms) = (String::new(), Dictionary::new());
        for (i, &page) in group.iter().enumerate() {
            let number = n * columns * rows + i;
            let (geom, [w, h]) = (geometry(&doc, page), sizes[number]);
            let scale = (cell[0] / w).min((cell[1] - caption) / h);
            let left = margin + (i % columns) as f32 * (cell[0] + gap) + (cell[0] - w * scale) / 2.0;
            let top = sheet[1] - margin - (i / columns) as f32 * (cell[1] + gap);
            let bottom = top - (cell[1] - caption + h * scale) / 2.0;
            // Où vont l'origine de la page et ses deux axes, une fois tournée et réduite.
            let place = |p: [f32; 2]| {
                let v = geom.to_view(p);
                [left + v[0] * w * scale, bottom + (1.0 - v[1]) * h * scale]
            };
            let (o, x, y) = (place([0.0, 0.0]), place([1.0, 0.0]), place([0.0, 1.0]));
            let name = format!("P{i}");
            content.push_str(&format!(
                "q {:.5} {:.5} {:.5} {:.5} {:.3} {:.3} cm /{name} Do Q\n0.7 G 0.5 w {left:.2} {bottom:.2} {:.2} {:.2} re S\n",
                x[0] - o[0], x[1] - o[1], y[0] - o[0], y[1] - o[1], o[0], o[1], w * scale, h * scale
            ));
            if captions {
                let text = (number + 1).to_string();
                let x = left + (w * scale - text_width(&text, 9.0, false)) / 2.0;
                content.push_str(&format!("BT /F 9 Tf 0 g {x:.2} {:.2} Td ({text}) Tj ET\n", bottom - 11.0));
            }
            forms.set(name.as_bytes(), as_form(&mut doc, page)?);
        }
        let content = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
        sheets.push(doc.add_object(dictionary! {
            "Type" => "Page",
            "MediaBox" => vec![0.into(), 0.into(), sheet[0].into(), sheet[1].into()],
            "Contents" => content,
            "Resources" => dictionary! { "XObject" => forms, "Font" => dictionary! { "F" => font } },
        }));
    }
    // Un document neuf : signets, liens et formulaires visaient les anciennes pages.
    doc.trailer = Dictionary::new();
    finish(&mut doc, &sheets)?;
    doc.prune_objects();
    to_bytes(&mut doc)
}

/// Une page réutilisable comme un dessin.
fn as_form(doc: &mut Document, page: ObjectId) -> Result<ObjectId> {
    let bounds = geometry(doc, page).bounds;
    let resources = doc.get_dictionary(page)?.get(b"Resources").cloned().unwrap_or_else(|_| Dictionary::new().into());
    let mut form = Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => vec![bounds.x0.into(), bounds.y0.into(), bounds.x1.into(), bounds.y1.into()],
            "Resources" => resources,
        },
        doc.get_page_content(page),
    );
    form.compress()?;
    Ok(doc.add_object(form))
}

/// Document vide, de taille donnée en points.
pub fn blank([width, height]: [f32; 2], count: usize) -> Result<Vec<u8>> {
    let mut doc = Document::with_version("1.5");
    let pages: Vec<ObjectId> = (0..count.max(1))
        .map(|_| {
            let content = doc.add_object(Stream::new(Dictionary::new(), Vec::new()));
            doc.add_object(dictionary! {
                "Type" => "Page",
                "MediaBox" => vec![0.into(), 0.into(), width.into(), height.into()],
                "Contents" => content,
                "Resources" => Dictionary::new(),
            })
        })
        .collect();
    finish(&mut doc, &pages)?;
    to_bytes(&mut doc)
}
