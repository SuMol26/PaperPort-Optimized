//! Première page approchée d'un document de bureautique, quand rien ne fournit d'aperçu.
//!
//! Le texte, les tableaux et les images sont remis en page simplement dans un petit PDF, que
//! PDFium dessine comme les autres. Assez pour reconnaître un document, pas pour l'imprimer.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use image::DynamicImage;
use lopdf::{Document, Stream, dictionary};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use zip::ZipArchive;

use crate::annot::{Style, cp1252, font, text_width, wrap};
use crate::pages;

type Archive = ZipArchive<BufReader<File>>;

/// Une page n'a pas besoin de plus ; un fichier piégé pourrait en déclarer des gigaoctets.
const MAX_PART: u64 = 32 << 20;
const PORTRAIT: [f32; 2] = [595.0, 842.0];
const LANDSCAPE: [f32; 2] = [960.0, 540.0];
const MARGIN: f32 = 56.0;

/// Documents faits d'une archive de fichiers XML : Word, Excel, PowerPoint, LibreOffice.
pub fn is_office(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    [
        "docx", "docm", "dotx", "dotm", "xlsx", "xlsm", "xltx", "xltm", "pptx", "pptm", "ppsx", "potx", "odt", "ods",
        "odp", "odg",
    ]
    .contains(&ext.as_str())
}

/// Aperçu enregistré dans le document par le programme qui l'a écrit.
pub fn embedded(path: &Path) -> Option<DynamicImage> {
    let mut archive = open(path).ok()?;
    ["docProps/thumbnail.jpeg", "docProps/thumbnail.jpg", "docProps/thumbnail.png", "Thumbnails/thumbnail.png"]
        .iter()
        .find_map(|name| image::load_from_memory(&part(&mut archive, name).ok()?).ok())
        .filter(|image| image.width().max(image.height()) >= 100 && !blank(image))
}

/// Les modèles vides laissent souvent leur aperçu blanc dans les documents qu'on en tire.
pub fn blank(image: &DynamicImage) -> bool {
    let gray = image.to_luma8();
    let first = gray.get_pixel(0, 0).0[0];
    gray.pixels().all(|p| p.0[0].abs_diff(first) < 12)
}

/// Première page remise en page, en PDF.
pub fn first_page(path: &Path) -> Result<Vec<u8>> {
    let mut archive = open(path)?;
    if let Ok(xml) = part(&mut archive, "word/document.xml") {
        let blocks = blocks(&xml, false, 11.0)?;
        return lay_out(&mut archive, &blocks, PORTRAIT);
    }
    if archive.index_for_name("xl/workbook.xml").is_some() {
        return workbook(&mut archive);
    }
    if let Ok(xml) = part(&mut archive, "ppt/slides/slide1.xml") {
        let mut blocks = blocks(&xml, false, 20.0)?;
        // Le premier texte d'une diapositive est presque toujours son titre.
        if let Some(Block::Text { size, bold, .. }) = blocks.first_mut() {
            (*size, *bold) = (40.0, true);
        }
        return lay_out(&mut archive, &blocks, LANDSCAPE);
    }
    let blocks = blocks(&part(&mut archive, "content.xml")?, true, 11.0)?;
    lay_out(&mut archive, &blocks, PORTRAIT)
}

fn open(path: &Path) -> Result<Archive> {
    Ok(ZipArchive::new(BufReader::new(File::open(path)?))?)
}

fn part(archive: &mut Archive, name: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    archive.by_name(name)?.take(MAX_PART).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[derive(Debug, PartialEq)]
enum Block {
    Text { text: String, size: f32, bold: bool, centered: bool },
    Row(Vec<String>),
    /// Identifiant de l'image dans le document, et sa taille en points.
    Picture { id: String, size: [f32; 2] },
}

fn attribute(tag: &BytesStart, name: &str) -> Option<String> {
    let found = tag.attributes().flatten().find(|a| a.key.local_name().as_ref() == name.as_bytes())?;
    Some(String::from_utf8_lossy(&found.value).into_owned())
}

/// Texte d'une référence comme `&amp;` ou `&#233;`.
fn reference(name: &str) -> String {
    let code = name.strip_prefix('#').and_then(|n| match n.strip_prefix(['x', 'X']) {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None => n.parse().ok(),
    });
    match (name, code.and_then(char::from_u32)) {
        (_, Some(c)) => c.to_string(),
        ("amp", _) => "&".into(),
        ("lt", _) => "<".into(),
        ("gt", _) => ">".into(),
        ("quot", _) => "\"".into(),
        ("apos", _) => "'".into(),
        _ => String::new(),
    }
}

/// Paragraphes, lignes de tableau et images, dans l'ordre. Word, PowerPoint et LibreOffice
/// emploient les mêmes noms à peu de choses près. `loose` : le texte est directement dans le
/// paragraphe, sans balise à lui. `normal` : taille quand rien ne la précise.
fn blocks(xml: &[u8], loose: bool, normal: f32) -> Result<Vec<Block>> {
    /// Largement de quoi remplir une page.
    const ENOUGH: usize = 120;
    let mut reader = Reader::from_reader(xml);
    let mut blocks = Vec::new();
    let (mut text, mut size, mut bold, mut centered, mut list) = (String::new(), normal, false, false, false);
    let (mut inside, mut in_text, mut depth, mut row) = (0usize, false, 0usize, Vec::<String>::new());
    let (mut picture, mut rows) = ([200.0f32, 150.0], 0usize);
    while blocks.len() < ENOUGH {
        let event = reader.read_event()?;
        let start = matches!(event, Event::Start(_));
        match &event {
            Event::Eof => break,
            Event::Start(tag) | Event::Empty(tag) => match tag.local_name().as_ref() {
                b"p" | b"h" if start => {
                    inside += 1;
                    if inside == 1 {
                        text.clear();
                        (size, bold, centered, list) = (normal, false, false, false);
                        if tag.local_name().as_ref() == b"h" {
                            (size, bold) = (16.0, true);
                        }
                    }
                }
                b"pStyle" => {
                    let style = attribute(tag, "val").unwrap_or_default().to_lowercase();
                    if ["title", "titre"].contains(&style.as_str()) {
                        (size, bold) = (24.0, true);
                    } else if style.starts_with("heading") || style.starts_with("titre") {
                        (size, bold) = (if style.ends_with('1') { 17.0 } else { 14.0 }, true);
                    }
                }
                b"jc" => centered = attribute(tag, "val").as_deref() == Some("center"),
                b"numPr" => list = true,
                b"b" if inside > 0 => bold |= !matches!(attribute(tag, "val").as_deref(), Some("0" | "false")),
                // En demi-points.
                b"sz" if inside > 0 => {
                    if let Some(half) = attribute(tag, "val").and_then(|v| v.parse::<f32>().ok()) {
                        size = (half / 2.0).clamp(6.0, 60.0);
                    }
                }
                b"t" => in_text = start,
                b"tab" | b"s" if inside > 0 => text.push_str("  "),
                b"br" | b"line-break" if inside > 0 => {
                    if attribute(tag, "type").as_deref() == Some("page") && !blocks.is_empty() {
                        break;
                    }
                    text.push('\n');
                }
                // Le titre d'une image, en unités de 1/12700 de point.
                b"extent" => {
                    let side = |name| attribute(tag, name).and_then(|v| v.parse::<f32>().ok()).map(|v| v / 12700.0);
                    if let (Some(w), Some(h)) = (side("cx"), side("cy")) {
                        picture = [w.max(1.0), h.max(1.0)];
                    }
                }
                b"blip" => {
                    if let Some(id) = attribute(tag, "embed") {
                        blocks.push(Block::Picture { id, size: picture });
                    }
                }
                b"tbl" | b"table" if start => depth += 1,
                b"tr" | b"table-row" if depth == 1 => {
                    row.clear();
                    rows += 1;
                }
                b"tc" | b"table-cell" if depth == 1 => row.push(String::new()),
                _ => {}
            },
            Event::Text(content) if in_text || (loose && inside > 0) => {
                text.push_str(&String::from_utf8_lossy(content));
            }
            Event::GeneralRef(name) if in_text || (loose && inside > 0) => {
                text.push_str(&reference(&String::from_utf8_lossy(name)));
            }
            Event::End(tag) => match tag.local_name().as_ref() {
                b"t" => in_text = false,
                b"p" | b"h" => {
                    inside = inside.saturating_sub(1);
                    if inside > 0 {
                        continue;
                    }
                    let text = std::mem::take(&mut text);
                    match row.last_mut() {
                        Some(cell) if depth > 0 => {
                            if !cell.is_empty() {
                                cell.push(' ');
                            }
                            cell.push_str(text.trim());
                        }
                        _ => {
                            let text = if list { format!("•  {text}") } else { text };
                            blocks.push(Block::Text { text, size, bold, centered });
                        }
                    }
                }
                b"tr" | b"table-row" if depth == 1 => blocks.push(Block::Row(std::mem::take(&mut row))),
                b"tbl" | b"table" => depth = depth.saturating_sub(1),
                _ => {}
            },
            _ => {}
        }
    }
    let written = |b: &Block| match b {
        Block::Text { text, .. } => !text.trim().is_empty(),
        Block::Row(cells) => cells.iter().any(|c| !c.is_empty()),
        Block::Picture { .. } => true,
    };
    ensure!(blocks.iter().any(written), "document sans texte ({rows} lignes de tableau)");
    Ok(blocks)
}

/// Une feuille qui se remplit de haut en bas.
struct Sheet {
    doc: Document,
    content: Vec<u8>,
    images: lopdf::Dictionary,
    size: [f32; 2],
    y: f32,
}

impl Sheet {
    fn new(size: [f32; 2], margin: f32) -> Self {
        Self {
            doc: Document::with_version("1.5"),
            content: Vec::new(),
            images: lopdf::Dictionary::new(),
            size,
            y: size[1] - margin,
        }
    }

    fn full(&self) -> bool {
        self.y < 20.0
    }

    fn write(&mut self, text: &str, x: f32, y: f32, size: f32, bold: bool) {
        let name = if bold { "B" } else { "R" };
        self.content.extend(format!("BT /{name} {size:.1} Tf {x:.1} {y:.1} Td <").bytes());
        for byte in cp1252(text) {
            self.content.extend(format!("{byte:02X}").bytes());
        }
        self.content.extend(b"> Tj ET\n");
    }

    fn frame(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.content.extend(format!("0.6 G 0.5 w {x:.1} {y:.1} {w:.1} {h:.1} re S\n").bytes());
    }

    fn picture(&mut self, image: DynamicImage, x: f32, y: f32, w: f32, h: f32) -> Result<()> {
        let stream = pages::encode(&mut self.doc, image)?;
        let id = self.doc.add_object(stream);
        let name = format!("I{}", self.images.len());
        self.images.set(name.as_bytes().to_vec(), id);
        self.content.extend(format!("q {w:.1} 0 0 {h:.1} {x:.1} {y:.1} cm /{name} Do Q\n").bytes());
        Ok(())
    }

    fn finish(mut self) -> Result<Vec<u8>> {
        let content = self.doc.add_object(Stream::new(dictionary! {}, self.content));
        let page = self.doc.add_object(dictionary! {
            "Type" => "Page",
            "MediaBox" => vec![0.into(), 0.into(), self.size[0].into(), self.size[1].into()],
            "Contents" => content,
            "Resources" => dictionary! {
                "Font" => dictionary! { "R" => font("Helvetica"), "B" => font("Helvetica-Bold") },
                "XObject" => self.images,
            },
        });
        pages::finish(&mut self.doc, &[page])?;
        pages::to_bytes(&mut self.doc)
    }
}

fn lay_out(archive: &mut Archive, blocks: &[Block], paper: [f32; 2]) -> Result<Vec<u8>> {
    let mut sheet = Sheet::new(paper, MARGIN);
    let width = paper[0] - 2.0 * MARGIN;
    for block in blocks {
        if sheet.full() {
            break;
        }
        match block {
            Block::Text { text, size, bold, centered } => {
                let line = size * 1.3;
                for text in wrap(text, *size, width, &Style::default()) {
                    sheet.y -= line;
                    let free = (width - text_width(&text, *size, *bold)).max(0.0);
                    let x = MARGIN + if *centered { free / 2.0 } else { 0.0 };
                    sheet.write(&text, x, sheet.y, *size, *bold);
                }
                if text.is_empty() {
                    sheet.y -= line;
                }
                sheet.y -= size * 0.4;
            }
            Block::Row(cells) => {
                const SIZE: f32 = 10.0;
                let column = width / cells.len().max(1) as f32;
                let cells: Vec<_> = cells.iter().map(|c| wrap(c, SIZE, column - 8.0, &Style::default())).collect();
                let lines = cells.iter().map(Vec::len).max().unwrap_or(1).clamp(1, 12);
                let height = lines as f32 * SIZE * 1.3 + 6.0;
                let top = sheet.y;
                for (i, cell) in cells.iter().enumerate() {
                    let x = MARGIN + i as f32 * column;
                    sheet.frame(x, top - height, column, height);
                    for (n, text) in cell.iter().take(lines).enumerate() {
                        sheet.write(text, x + 4.0, top - (n + 1) as f32 * SIZE * 1.3, SIZE, false);
                    }
                }
                sheet.y -= height;
            }
            Block::Picture { id, size } => {
                // Un format inconnu de nous, comme EMF, laisse simplement sa place vide.
                let scale = (width / size[0]).min(1.0);
                let [w, h] = size.map(|side| side * scale);
                sheet.y -= h;
                if let Ok(image) = picture(archive, id) {
                    sheet.picture(image, MARGIN, sheet.y, w, h)?;
                }
                sheet.y -= 6.0;
            }
        }
    }
    sheet.finish()
}

fn picture(archive: &mut Archive, id: &str) -> Result<DynamicImage> {
    let relations = part(archive, "word/_rels/document.xml.rels")?;
    let mut reader = Reader::from_reader(relations.as_slice());
    loop {
        match reader.read_event()? {
            Event::Eof => bail!("image absente"),
            Event::Start(tag) | Event::Empty(tag) if attribute(&tag, "Id").as_deref() == Some(id) => {
                let target = attribute(&tag, "Target").context("image sans adresse")?;
                let bytes = part(archive, &format!("word/{target}"))?;
                // L'aperçu est petit : inutile d'emporter une photo entière.
                return Ok(image::load_from_memory(&bytes)?.thumbnail(800, 800));
            }
            _ => {}
        }
    }
}

const ROWS: usize = 48;
const COLUMNS: usize = 10;

/// Haut de la première feuille d'un classeur Excel.
fn workbook(archive: &mut Archive) -> Result<Vec<u8>> {
    let shared = part(archive, "xl/sharedStrings.xml").map(|xml| strings(&xml)).unwrap_or(Ok(Vec::new()))?;
    let dates = part(archive, "xl/styles.xml").map(|xml| date_styles(&xml)).unwrap_or(Ok(Vec::new()))?;
    let first = "xl/worksheets/sheet1.xml".to_owned();
    let name = match archive.index_for_name(&first) {
        Some(_) => first,
        None => {
            let mut names: Vec<_> = archive.file_names().filter(|n| n.starts_with("xl/worksheets/sheet")).collect();
            names.sort_unstable();
            names.first().context("classeur sans feuille")?.to_string()
        }
    };
    let cells = cells(&part(archive, &name)?, &shared, &dates)?;
    ensure!(cells.iter().flatten().any(|c| !c.is_empty()), "feuille vide");

    const SIZE: f32 = 9.0;
    const HEIGHT: f32 = 15.0;
    let margin = 24.0;
    let mut sheet = Sheet::new(PORTRAIT, margin);
    let widths: Vec<f32> = (0..COLUMNS)
        .map(|c| cells.iter().map(|row| text_width(&row[c], SIZE, false)).fold(40.0, f32::max).min(170.0) + 8.0)
        .collect();
    for row in &cells {
        sheet.y -= HEIGHT;
        let mut x = margin;
        for (text, width) in row.iter().zip(&widths) {
            if x + 20.0 > PORTRAIT[0] - margin {
                break;
            }
            let width = width.min(PORTRAIT[0] - margin - x);
            sheet.frame(x, sheet.y, width, HEIGHT);
            let line = wrap(text, SIZE, width - 6.0, &Style::default()).into_iter().next().unwrap_or_default();
            // Les nombres s'alignent à droite, comme dans Excel.
            let number = text.parse::<f64>().is_ok();
            let shift = if number { width - 7.0 - text_width(&line, SIZE, false) } else { 0.0 };
            sheet.write(&line, x + 3.0 + shift.max(0.0), sheet.y + 4.0, SIZE, false);
            x += width;
        }
    }
    sheet.finish()
}

fn strings(xml: &[u8]) -> Result<Vec<String>> {
    let mut reader = Reader::from_reader(xml);
    let (mut all, mut text, mut inside) = (Vec::new(), String::new(), false);
    loop {
        match reader.read_event()? {
            Event::Eof => return Ok(all),
            Event::Start(tag) if tag.local_name().as_ref() == b"t" => inside = true,
            Event::Text(content) if inside => text.push_str(&String::from_utf8_lossy(&content)),
            Event::GeneralRef(name) if inside => text.push_str(&reference(&String::from_utf8_lossy(&name))),
            Event::Empty(tag) if tag.local_name().as_ref() == b"si" => all.push(String::new()),
            Event::End(tag) => match tag.local_name().as_ref() {
                b"t" => inside = false,
                b"si" => all.push(std::mem::take(&mut text)),
                _ => {}
            },
            _ => {}
        }
    }
}

/// Pour chaque style de cellule : montre-t-il une date ?
fn date_styles(xml: &[u8]) -> Result<Vec<bool>> {
    let mut reader = Reader::from_reader(xml);
    let (mut styles, mut inside, mut custom) = (Vec::new(), false, Vec::new());
    loop {
        match reader.read_event()? {
            Event::Eof => return Ok(styles),
            Event::Start(tag) | Event::Empty(tag) => match tag.local_name().as_ref() {
                b"cellXfs" => inside = true,
                b"numFmt" => {
                    let code = attribute(&tag, "formatCode").unwrap_or_default().to_lowercase();
                    if code.contains("yy") {
                        custom.push(attribute(&tag, "numFmtId").unwrap_or_default());
                    }
                }
                b"xf" if inside => {
                    let format = attribute(&tag, "numFmtId").unwrap_or_default();
                    styles.push(matches!(format.as_str(), "14" | "15" | "16" | "17" | "22") || custom.contains(&format));
                }
                _ => {}
            },
            Event::End(tag) if tag.local_name().as_ref() == b"cellXfs" => inside = false,
            _ => {}
        }
    }
}

fn cells(xml: &[u8], shared: &[String], dates: &[bool]) -> Result<Vec<[String; COLUMNS]>> {
    let mut reader = Reader::from_reader(xml);
    let mut rows: Vec<[String; COLUMNS]> = Vec::new();
    let (mut at, mut kind, mut style, mut value, mut inside) = ((0, 0), String::new(), 0usize, String::new(), false);
    loop {
        match reader.read_event()? {
            Event::Eof => return Ok(rows),
            Event::Start(tag) => match tag.local_name().as_ref() {
                b"c" => {
                    let place = attribute(&tag, "r").unwrap_or_default();
                    at = position(&place).unwrap_or((at.0, at.1 + 1));
                    if at.0 >= ROWS {
                        return Ok(rows);
                    }
                    kind = attribute(&tag, "t").unwrap_or_default();
                    style = attribute(&tag, "s").and_then(|s| s.parse().ok()).unwrap_or(0);
                    value.clear();
                }
                b"v" | b"t" => inside = true,
                _ => {}
            },
            Event::Text(content) if inside => value.push_str(&String::from_utf8_lossy(&content)),
            Event::GeneralRef(name) if inside => value.push_str(&reference(&String::from_utf8_lossy(&name))),
            Event::End(tag) => match tag.local_name().as_ref() {
                b"v" | b"t" => inside = false,
                b"c" if at.1 < COLUMNS => {
                    if rows.len() <= at.0 {
                        rows.resize_with(at.0 + 1, Default::default);
                    }
                    let date = dates.get(style).copied().unwrap_or(false);
                    rows[at.0][at.1] = match kind.as_str() {
                        "s" => value.parse().ok().and_then(|i: usize| shared.get(i)).cloned().unwrap_or_default(),
                        "" | "n" => number(&value, date),
                        _ => value.clone(),
                    };
                }
                _ => {}
            },
            _ => {}
        }
    }
}

/// « B3 » : ligne 2, colonne 1, en partant de zéro.
fn position(place: &str) -> Option<(usize, usize)> {
    let digits = place.find(|c: char| c.is_ascii_digit())?;
    let column = place[..digits].bytes().try_fold(0usize, |n, c| {
        let letter = c.to_ascii_uppercase().checked_sub(b'A').filter(|l| *l < 26)?;
        n.checked_mul(26)?.checked_add(letter as usize + 1)
    })?;
    Some((place[digits..].parse::<usize>().ok()?.checked_sub(1)?, column.checked_sub(1)?))
}

fn number(value: &str, date: bool) -> String {
    let Ok(number) = value.parse::<f64>() else { return value.to_owned() };
    if date && (1.0..2_958_466.0).contains(&number) {
        // Jours depuis le 30 décembre 1899, convertis en date du calendrier grégorien.
        let z = number as i64 - 25_569 + 719_468;
        let era = z.div_euclid(146_097);
        let day = z.rem_euclid(146_097);
        let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
        let day = day - (365 * year + year / 4 - year / 100);
        let month = (5 * day + 2) / 153;
        let (d, m) = (day - (153 * month + 2) / 5 + 1, if month < 10 { month + 3 } else { month - 9 });
        return format!("{d:02}/{m:02}/{}", year + era * 400 + i64::from(m <= 2));
    }
    // 0,1 + 0,2 s'écrit 0.30000000000000004 dans le fichier.
    let rounded = (number * 100.0).round() / 100.0;
    rounded.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paragraphs_tables_and_entities_are_read_in_order() {
        let xml = r#"<w:document><w:body>
            <w:p><w:pPr><w:pStyle w:val="Titre1"/><w:jc w:val="center"/></w:pPr><w:r><w:t>Bail &amp; loyer</w:t></w:r></w:p>
            <w:p><w:r><w:rPr><w:sz w:val="28"/></w:rPr><w:t>R&#233;sum</w:t></w:r><w:r><w:t>é</w:t></w:r></w:p>
            <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Mars</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>650</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
            </w:body></w:document>"#;
        let text = |text: &str, size, bold, centered| Block::Text { text: text.into(), size, bold, centered };
        assert_eq!(
            blocks(xml.as_bytes(), false, 11.0).unwrap(),
            [
                text("Bail & loyer", 17.0, true, true),
                text("Résumé", 14.0, false, false),
                Block::Row(vec!["Mars".into(), "650".into()])
            ]
        );
    }

    #[test]
    fn spreadsheet_cells_keep_their_place_and_dates() {
        assert_eq!(position("B3"), Some((2, 1)));
        assert_eq!(position("AA10"), Some((9, 26)));
        assert_eq!(position("3"), None);
        assert_eq!(number("0.30000000000000004", false), "0.3");
        assert_eq!(number("46378", true), "22/12/2026");
        assert_eq!(number("45351", true), "29/02/2024");
        let xml = r#"<sheetData><row><c r="A1" t="s"><v>1</v></c><c r="C2"><v>12.5</v></c></row></sheetData>"#;
        let rows = cells(xml.as_bytes(), &["x".into(), "Loyer".into()], &[]).unwrap();
        assert_eq!((rows[0][0].as_str(), rows[1][2].as_str()), ("Loyer", "12.5"));
    }
}
