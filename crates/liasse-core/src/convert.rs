//! Un document en fichier Word, Excel ou texte : ses lignes, ses paragraphes et ses tableaux
//! sont retrouvés d'après la place des mots.

use std::fmt::Write as _;
use std::io::{Cursor, Write as _};

use anyhow::Result;
use liasse_devices::Word;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use crate::geom::Rect;

/// Mot à sa place, en points depuis le coin en haut à gauche de la page affichée.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub text: String,
    pub area: Rect,
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Sheet {
    pub size: [f32; 2],
    pub words: Vec<Placed>,
    /// Image de la page, en JPEG, quand elle n'a pas de texte.
    pub picture: Option<Vec<u8>>,
}

/// Mots lus sur une page numérisée. La hauteur d'une ligne donne la taille de ses lettres.
pub fn placed(words: &[Word], size: [f32; 2]) -> Vec<Placed> {
    let height = |w: &Word| (w.area[3] - w.area[1]) * size[1];
    words
        .iter()
        .map(|word| {
            let tallest = words.iter().filter(|w| w.line == word.line).map(height).fold(0.0, f32::max);
            let [x0, y0, x1, y1] = word.area;
            Placed {
                text: word.text.clone(),
                area: Rect { x0: x0 * size[0], y0: y0 * size[1], x1: x1 * size[0], y1: y1 * size[1] },
                // Des hauts et des bas de lettres : un peu moins que la taille d'une police.
                size: (tallest * 1.05).round().clamp(6.0, 60.0),
                bold: false,
                italic: false,
            }
        })
        .collect()
}

/// Mots qui se suivent sans grand vide.
type Cell = Vec<Placed>;

struct Line {
    cells: Vec<Cell>,
    area: Rect,
    size: f32,
}

enum Block {
    Paragraph(Vec<Line>),
    Table { rows: Vec<Vec<Cell>>, widths: Vec<f32>, top: f32 },
}

fn around(words: &[Placed]) -> Rect {
    let mut area = words[0].area;
    for word in words {
        area.x0 = area.x0.min(word.area.x0);
        area.y0 = area.y0.min(word.area.y0);
        area.x1 = area.x1.max(word.area.x1);
        area.y1 = area.y1.max(word.area.y1);
    }
    area
}

fn text(cell: &[Placed]) -> String {
    let mut text = String::new();
    for word in cell {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&word.text);
    }
    text
}

fn lines(sheet: &Sheet) -> Vec<Line> {
    let mut words: Vec<Placed> = sheet.words.iter().filter(|w| !w.text.trim().is_empty()).cloned().collect();
    let middle = |r: Rect| (r.y0 + r.y1) / 2.0;
    words.sort_by(|a, b| middle(a.area).total_cmp(&middle(b.area)));
    let mut rows: Vec<Vec<Placed>> = Vec::new();
    for word in words {
        let same = rows.last().is_some_and(|row| {
            let r = around(row);
            let shared = r.y1.min(word.area.y1) - r.y0.max(word.area.y0);
            shared > 0.5 * r.height().min(word.area.height())
        });
        if same { rows.last_mut().unwrap().push(word) } else { rows.push(vec![word]) }
    }
    rows.into_iter()
        .map(|mut row| {
            row.sort_by(|a, b| a.area.x0.total_cmp(&b.area.x0));
            let (area, size) = (around(&row), row.iter().map(|w| w.size).fold(0.0, f32::max));
            let mut cells: Vec<Cell> = Vec::new();
            for word in row {
                let end = cells.last().and_then(|c| c.last()).map(|w| w.area.x1);
                match end {
                    Some(end) if word.area.x0 - end < 1.5 * size => cells.last_mut().unwrap().push(word),
                    _ => cells.push(vec![word]),
                }
            }
            Line { cells, area, size }
        })
        .collect()
}

fn blocks(sheet: &Sheet) -> Vec<Block> {
    let lines = lines(sheet);
    let right = lines.iter().map(|l| l.area.x1).fold(0.0, f32::max);
    let mut blocks = Vec::new();
    let mut rest = lines.into_iter().peekable();
    while let Some(line) = rest.next() {
        let mut group = vec![line];
        if group[0].cells.len() > 1 {
            // Des lignes en colonnes qui se suivent font un tableau.
            while let Some(next) = rest.next_if(|next| {
                let last = group.last().unwrap();
                next.area.y0 - last.area.y1 < 2.5 * last.size
                    && (next.cells.len() > 1 || (next.area.y0 - last.area.y1 < 0.8 * last.size && next.area.width() < 0.4 * sheet.size[0]))
            }) {
                group.push(next);
            }
            let columns = columns(&group);
            if group.len() > 1 && columns.len() > 1 {
                blocks.push(table(group, &columns));
                continue;
            }
            blocks.extend(group.into_iter().map(|line| Block::Paragraph(vec![line])));
            continue;
        }
        while let Some(next) = rest.next_if(|next| {
            let last = group.last().unwrap();
            let bold = |l: &Line| l.cells[0][0].bold;
            next.cells.len() == 1
                && (next.size - last.size).abs() < 0.7
                && bold(next) == bold(last)
                && next.area.y0 - last.area.y1 < 0.7 * last.size
                && (next.area.x0 - last.area.x0).abs() < if group.len() == 1 { 3.0 } else { 0.8 } * last.size
                // Une ligne qui s'arrête tôt finit son paragraphe : le mot suivant y aurait tenu.
                && last.area.x1 + next.cells[0][0].area.width() + 0.3 * last.size > right - 0.03 * sheet.size[0]
        }) {
            group.push(next);
        }
        blocks.push(Block::Paragraph(group));
    }
    blocks
}

/// Bandes verticales occupées par les cellules, de gauche à droite.
fn columns(lines: &[Line]) -> Vec<[f32; 2]> {
    let mut spans: Vec<[f32; 2]> = lines
        .iter()
        .filter(|l| l.cells.len() > 1)
        .flat_map(|l| &l.cells)
        .map(|cell| around(cell))
        .map(|r| [r.x0, r.x1])
        .collect();
    spans.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut columns: Vec<[f32; 2]> = Vec::new();
    for span in spans {
        match columns.last_mut() {
            Some(last) if span[0] < last[1] => last[1] = last[1].max(span[1]),
            _ => columns.push(span),
        }
    }
    columns
}

fn table(lines: Vec<Line>, columns: &[[f32; 2]]) -> Block {
    let top = lines[0].area.y0;
    let rows = lines
        .into_iter()
        .map(|line| {
            let mut row = vec![Cell::new(); columns.len()];
            for cell in line.cells {
                let r = around(&cell);
                let shared = |c: &[f32; 2]| r.x1.min(c[1]) - r.x0.max(c[0]);
                let best = (0..columns.len()).max_by(|&a, &b| shared(&columns[a]).total_cmp(&shared(&columns[b])));
                row[best.unwrap_or(0)].extend(cell);
            }
            row
        })
        .collect();
    let widths = (0..columns.len())
        .map(|i| match columns.get(i + 1) {
            Some(next) => next[0] - columns[i][0],
            None => columns[i][1] - columns[i][0] + 24.0,
        })
        .collect();
    Block::Table { rows, widths, top }
}

/// Une ligne de cellules par ligne du document. Une ligne vide sépare les blocs éloignés.
fn grid(sheet: &Sheet) -> Vec<Vec<Cell>> {
    let mut rows = Vec::new();
    for block in blocks(sheet) {
        match block {
            Block::Paragraph(lines) => rows.extend(lines.into_iter().map(|l| l.cells)),
            Block::Table { rows: table, .. } => rows.extend(table),
        }
    }
    rows
}

/// Texte seul : tabulations entre les colonnes, saut de page entre les pages.
pub fn plain(sheets: &[Sheet]) -> Vec<u8> {
    let mut out = String::from("\u{feff}");
    for (i, sheet) in sheets.iter().enumerate() {
        if i > 0 {
            out.push('\u{c}');
        }
        for row in grid(sheet) {
            let row: Vec<String> = row.iter().map(|c| text(c)).collect();
            out += row.join("\t").trim_end();
            out += "\r\n";
        }
    }
    out.into_bytes()
}

/// Tableau à points-virgules, celui que lit un Excel français.
pub fn csv(sheets: &[Sheet]) -> Vec<u8> {
    let mut out = String::from("\u{feff}");
    for row in sheets.iter().flat_map(grid) {
        let cells: Vec<String> = row
            .iter()
            .map(|cell| {
                let mut text = text(cell);
                // Un tableur exécuterait une cellule qui commence ainsi.
                if text.starts_with(['=', '@']) {
                    text.insert(0, '\'');
                }
                if text.contains([';', '"', '\n']) { format!("\"{}\"", text.replace('"', "\"\"")) } else { text }
            })
            .collect();
        out += &cells.join(";");
        out += "\r\n";
    }
    out.into_bytes()
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out += "&amp;",
            '<' => out += "&lt;",
            '>' => out += "&gt;",
            '"' => out += "&quot;",
            // Interdits dans un fichier XML.
            c if (c < ' ' && c != '\t') || matches!(c, '\u{fffe}' | '\u{ffff}') => {}
            c => out.push(c),
        }
    }
    out
}

fn archive(parts: &[(String, Vec<u8>)]) -> Result<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in parts {
        zip.start_file(name.as_str(), SimpleFileOptions::default())?;
        zip.write_all(bytes)?;
    }
    Ok(zip.finish()?.into_inner())
}

const HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
const OFFICE: &str = "http://schemas.openxmlformats.org/officeDocument/2006";
const PACKAGE: &str = "http://schemas.openxmlformats.org/package/2006";

fn relations(list: &[(String, &str, String)]) -> String {
    let mut xml = format!(r#"{HEAD}<Relationships xmlns="{PACKAGE}/relationships">"#);
    for (id, kind, target) in list {
        let _ = write!(xml, r#"<Relationship Id="{id}" Type="{OFFICE}/relationships/{kind}" Target="{target}"/>"#);
    }
    xml + "</Relationships>"
}

/// En vingtièmes de point, l'unité de Word.
fn twips(points: f32) -> i32 {
    (points * 20.0).round() as i32
}

fn run(text: &str, word: &Placed) -> String {
    let (bold, italic) = (if word.bold { "<w:b/>" } else { "" }, if word.italic { "<w:i/>" } else { "" });
    let size = (word.size * 2.0).round().max(2.0);
    let text = escape(text);
    format!(r#"<w:r><w:rPr>{bold}{italic}<w:sz w:val="{size}"/><w:szCs w:val="{size}"/></w:rPr><w:t xml:space="preserve">{text}</w:t></w:r>"#)
}

/// Mots à la suite, réunis tant que leur style ne change pas.
fn runs<'a>(words: impl Iterator<Item = &'a Placed>) -> String {
    let mut xml = String::new();
    let mut open: Option<(String, &Placed)> = None;
    for word in words {
        match &mut open {
            Some((text, style)) if (style.bold, style.italic) == (word.bold, word.italic) && (style.size - word.size).abs() < 0.7 => {
                text.push(' ');
                *text += &word.text;
            }
            _ => {
                if let Some((text, style)) = open.take() {
                    xml += &run(&(text + " "), style);
                }
                open = Some((word.text.clone(), word));
            }
        }
    }
    if let Some((text, style)) = open {
        xml += &run(&text, style);
    }
    xml
}

pub fn docx(sheets: &[Sheet]) -> Result<Vec<u8>> {
    let page = sheets.first().map_or([595.0, 842.0], |s| s.size);
    let areas = || sheets.iter().flat_map(|s| s.words.iter().map(|w| w.area));
    let left = areas().map(|a| a.x0).fold(f32::MAX, f32::min).clamp(28.0, 85.0);
    let top = areas().map(|a| a.y0).fold(f32::MAX, f32::min).clamp(28.0, 85.0);
    let right = (page[0] - areas().map(|a| a.x1).fold(0.0, f32::max)).clamp(28.0, 85.0);
    let mut body = String::new();
    let mut parts = Vec::new();
    let mut links = Vec::new();
    for (index, sheet) in sheets.iter().enumerate() {
        let new_page = if index > 0 { "<w:pageBreakBefore/>" } else { "" };
        if let Some(picture) = &sheet.picture {
            let id = format!("image{}", index + 1);
            // L'image tient dans la page, marges comprises. 12 700 unités par point.
            let scale = ((page[0] - left - right) / sheet.size[0]).min((page[1] - 2.0 * top - 20.0) / sheet.size[1]).min(1.0);
            let [w, h] = sheet.size.map(|v| (v * scale * 12_700.0) as i64);
            let _ = write!(
                body,
                r#"<w:p><w:pPr>{new_page}</w:pPr><w:r><w:drawing><wp:inline><wp:extent cx="{w}" cy="{h}"/><wp:docPr id="{0}" name="Page {0}"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{0}" name="Page {0}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{id}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{w}" cy="{h}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#,
                index + 1
            );
            links.push((id.clone(), "image", format!("media/{id}.jpeg")));
            parts.push((format!("word/media/{id}.jpeg"), picture.clone()));
            continue;
        }
        let mut new_page = new_page;
        let mut last = top;
        for block in blocks(sheet) {
            match block {
                Block::Paragraph(lines) => {
                    let (first, end) = (&lines[0], lines.last().unwrap());
                    let mut style = std::mem::take(&mut new_page).to_owned();
                    let area = first.area;
                    let (before, after) = (area.x0 - left, page[0] - right - area.x1);
                    let single = lines.len() == 1 && first.cells.len() == 1;
                    if first.cells.len() > 1 {
                        style += "<w:tabs>";
                        for cell in &first.cells[1..] {
                            let _ = write!(style, r#"<w:tab w:val="left" w:pos="{}"/>"#, twips(around(cell).x0 - left).max(1));
                        }
                        style += "</w:tabs>";
                    }
                    // Un scan donne le haut des lettres, un PDF celui de la ligne.
                    let inner = if area.height() > 1.1 * first.size { 0.0 } else { 0.25 * first.size };
                    let space = (area.y0 - last - inner).clamp(0.0, 200.0);
                    let _ = write!(style, r#"<w:spacing w:before="{}" w:after="0"/>"#, twips(space));
                    if single && before > 0.08 * page[0] && (before - after).abs() < 0.03 * page[0] {
                        style += r#"<w:jc w:val="center"/>"#;
                    } else if single && before > 0.4 * page[0] && after < 0.03 * page[0] {
                        style += r#"<w:jc w:val="right"/>"#;
                    } else if before > 0.5 * first.size {
                        let rest = lines.get(1).map_or(before, |l| (l.area.x0 - left).max(0.0));
                        let _ = write!(style, r#"<w:ind w:left="{}" w:firstLine="{}"/>"#, twips(rest), twips((before - rest).max(0.0)));
                    }
                    last = end.area.y1;
                    let _ = write!(body, "<w:p><w:pPr>{style}</w:pPr>");
                    if first.cells.len() > 1 {
                        for (i, cell) in first.cells.iter().enumerate() {
                            body += if i > 0 { "<w:r><w:tab/></w:r>" } else { "" };
                            body += &runs(cell.iter());
                        }
                    } else {
                        body += &runs(lines.iter().flat_map(|l| &l.cells[0]));
                    }
                    body += "</w:p>";
                }
                Block::Table { rows, widths, top } => {
                    // Deux tableaux qui se touchent n'en feraient qu'un.
                    let space = twips((top - last).clamp(1.0, 200.0));
                    let _ = write!(body, r#"<w:p><w:pPr>{}<w:spacing w:before="0" w:after="0" w:line="{space}" w:lineRule="exact"/></w:pPr></w:p>"#, std::mem::take(&mut new_page));
                    let edges = ["top", "left", "bottom", "right", "insideH", "insideV"]
                        .map(|e| format!(r#"<w:{e} w:val="single" w:sz="4" w:space="0" w:color="BFBFBF"/>"#))
                        .concat();
                    let _ = write!(body, r#"<w:tbl><w:tblPr><w:tblW w:w="0" w:type="auto"/><w:tblBorders>{edges}</w:tblBorders><w:tblLayout w:type="fixed"/></w:tblPr><w:tblGrid>"#);
                    for width in &widths {
                        let _ = write!(body, r#"<w:gridCol w:w="{}"/>"#, twips(*width));
                    }
                    body += "</w:tblGrid>";
                    for row in &rows {
                        body += "<w:tr>";
                        for (cell, width) in row.iter().zip(&widths) {
                            let amount = !cell.is_empty() && number(&text(cell)).is_some();
                            let align = if amount { r#"<w:jc w:val="right"/>"# } else { "" };
                            let _ = write!(
                                body,
                                r#"<w:tc><w:tcPr><w:tcW w:w="{}" w:type="dxa"/></w:tcPr><w:p><w:pPr>{align}</w:pPr>{}</w:p></w:tc>"#,
                                twips(*width),
                                // Un montant ne se coupe pas en deux lignes.
                                if amount { run(&text(cell).replace(' ', "\u{a0}"), &cell[0]) } else { runs(cell.iter()) }
                            );
                        }
                        body += "</w:tr>";
                        last = row.iter().flatten().map(|w| w.area.y1).fold(last, f32::max);
                    }
                    body += "</w:tbl>";
                }
            }
        }
        if !new_page.is_empty() {
            let _ = write!(body, "<w:p><w:pPr>{new_page}</w:pPr></w:p>");
        }
    }
    // Word veut un paragraphe après un tableau final.
    let turned = if page[0] > page[1] { r#" w:orient="landscape""# } else { "" };
    let [left, right, top] = [left, right, top].map(twips);
    let _ = write!(
        body,
        r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="20" w:lineRule="exact"/></w:pPr></w:p><w:sectPr><w:pgSz w:w="{}" w:h="{}"{turned}/><w:pgMar w:top="{top}" w:right="{right}" w:bottom="560" w:left="{left}" w:header="400" w:footer="400" w:gutter="0"/></w:sectPr>"#,
        twips(page[0]),
        twips(page[1])
    );
    let main = "application/vnd.openxmlformats-officedocument.wordprocessingml";
    let mut all = vec![
        ("[Content_Types].xml".into(), format!(r#"{HEAD}<Types xmlns="{PACKAGE}/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="jpeg" ContentType="image/jpeg"/><Override PartName="/word/document.xml" ContentType="{main}.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="{main}.styles+xml"/></Types>"#).into_bytes()),
        ("_rels/.rels".into(), relations(&[("rId1".into(), "officeDocument", "word/document.xml".into())]).into_bytes()),
        ("word/document.xml".into(), format!(r#"{HEAD}<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="{OFFICE}/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><w:body>{body}</w:body></w:document>"#).into_bytes()),
        ("word/styles.xml".into(), format!(r#"{HEAD}<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Arial" w:hAnsi="Arial" w:cs="Arial" w:eastAsia="Arial"/><w:sz w:val="22"/><w:lang w:val="fr-FR"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="0" w:line="240" w:lineRule="auto"/></w:pPr></w:pPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style></w:styles>"#).into_bytes()),
    ];
    links.push(("styles".into(), "styles", "styles.xml".into()));
    all.push(("word/_rels/document.xml.rels".into(), relations(&links).into_bytes()));
    all.extend(parts);
    archive(&all)
}

/// Façon de montrer un nombre : sa place dans les styles du classeur.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Shown {
    General = 0,
    Cents = 1,
    Euros = 2,
    Dollars = 3,
    Percent = 4,
    Date = 5,
}

/// Nombre, montant, pourcentage ou date, écrit à la française ou à l'anglaise.
fn number(text: &str) -> Option<(f64, Shown)> {
    let text = text.trim();
    if let Some(day) = date(text) {
        return Some((day, Shown::Date));
    }
    let mut kind = Shown::General;
    let mut rest = text;
    for (mark, found) in [("€", Shown::Euros), ("EUR", Shown::Euros), ("$", Shown::Dollars), ("%", Shown::Percent)] {
        if let Some(inner) = rest.strip_suffix(mark).or_else(|| rest.strip_prefix(mark)) {
            (rest, kind) = (inner.trim(), found);
            break;
        }
    }
    let (negative, rest) = match rest.strip_prefix(['-', '−']) {
        Some(inner) => (true, inner.trim_start()),
        None => (false, rest.strip_prefix('+').unwrap_or(rest)),
    };
    let space = |c: char| matches!(c, ' ' | '\u{a0}' | '\u{202f}');
    if rest.is_empty() || !rest.chars().all(|c| c.is_ascii_digit() || space(c) || c == ',' || c == '.') {
        return None;
    }
    // Le dernier signe sépare les décimales, sauf s'il revient : il sépare alors les milliers.
    let mark = rest.rfind([',', '.']).filter(|&at| rest.matches(&rest[at..=at]).count() == 1);
    let (whole, cents) = mark.map_or((rest, ""), |at| (&rest[..at], &rest[at + 1..]));
    let groups: Vec<&str> = whole.split(|c| space(c) || c == ',' || c == '.').collect();
    if groups.len() > 1 && (groups[0].len() > 3 || groups[1..].iter().any(|g| g.len() != 3)) {
        return None;
    }
    let digits = groups.concat();
    // Un numéro de téléphone, de compte ou de client reste un texte.
    let code = digits.len() > 1 && digits.starts_with('0') || digits.len() + cents.len() > 15;
    if digits.is_empty() || code || !cents.chars().all(|c| c.is_ascii_digit()) || (mark.is_some() && cents.is_empty()) {
        return None;
    }
    let mut value: f64 = format!("{digits}.{cents}0").parse().ok()?;
    if negative {
        value = -value;
    }
    if kind == Shown::Percent {
        value /= 100.0;
    } else if kind == Shown::General && cents.len() == 2 {
        kind = Shown::Cents;
    }
    Some((value, kind))
}

/// Jour écrit « 12/03/2026 », en jours comptés comme Excel.
fn date(text: &str) -> Option<f64> {
    let parts: Vec<&str> = text.split(['/', '.', '-']).collect();
    let [day, month, year] = parts[..] else { return None };
    if day.len() > 2 || month.len() > 2 || year.len() != 4 {
        return None;
    }
    let (d, m, y): (i64, i64, i64) = (day.parse().ok()?, month.parse().ok()?, year.parse().ok()?);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let long = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if !(1901..=2199).contains(&y) || d < 1 || d > *long.get(usize::try_from(m - 1).ok()?)? {
        return None;
    }
    let before: i64 = long[..m as usize - 1].iter().sum();
    let years = y - 1;
    let total = years * 365 + years / 4 - years / 100 + years / 400 + before + d;
    // Le 30 décembre 1899 est le jour zéro.
    Some((total - 693_594) as f64)
}

/// « A », « B »… « Z », « AA ».
fn letters(mut column: usize) -> String {
    let mut name = String::new();
    loop {
        name.insert(0, (b'A' + (column % 26) as u8) as char);
        if column < 26 {
            return name;
        }
        column = column / 26 - 1;
    }
}

/// Une feuille par page. Les nombres et les dates en sont vraiment : ils se calculent.
pub fn xlsx(sheets: &[Sheet]) -> Result<Vec<u8>> {
    let kind = "application/vnd.openxmlformats-officedocument.spreadsheetml";
    let space = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let (mut types, mut names, mut links, mut parts) = (String::new(), String::new(), Vec::new(), Vec::new());
    for (i, sheet) in sheets.iter().enumerate() {
        let n = i + 1;
        let mut widths: Vec<f32> = Vec::new();
        let mut data = String::new();
        for (r, row) in grid(sheet).iter().enumerate() {
            let _ = write!(data, r#"<row r="{}">"#, r + 1);
            for (c, cell) in row.iter().enumerate().filter(|(_, cell)| !cell.is_empty()) {
                let (at, text) = (format!("{}{}", letters(c), r + 1), text(cell));
                if widths.len() <= c {
                    widths.resize(c + 1, 9.0);
                }
                // Un titre peut déborder sur les cases vides à sa droite.
                if row.len() > 1 {
                    widths[c] = widths[c].max(text.chars().count() as f32 * 1.1 + 2.0).min(60.0);
                }
                let _ = match number(&text) {
                    Some((value, shown)) => write!(data, r#"<c r="{at}" s="{}"><v>{value}</v></c>"#, shown as u8),
                    None => {
                        let style = if cell.iter().all(|w| w.bold) { r#" s="6""# } else { "" };
                        write!(data, r#"<c r="{at}"{style} t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#, escape(&text))
                    }
                };
            }
            data += "</row>";
        }
        let mut columns = String::new();
        for (c, width) in widths.iter().enumerate() {
            let _ = write!(columns, r#"<col min="{0}" max="{0}" width="{width:.1}" customWidth="1"/>"#, c + 1);
        }
        if !columns.is_empty() {
            columns = format!("<cols>{columns}</cols>");
        }
        let _ = write!(types, r#"<Override PartName="/xl/worksheets/sheet{n}.xml" ContentType="{kind}.worksheet+xml"/>"#);
        let _ = write!(names, r#"<sheet name="Page {n}" sheetId="{n}" r:id="rId{n}"/>"#);
        links.push((format!("rId{n}"), "worksheet", format!("worksheets/sheet{n}.xml")));
        parts.push((format!("xl/worksheets/sheet{n}.xml"), format!(r#"{HEAD}<worksheet xmlns="{space}">{columns}<sheetData>{data}</sheetData></worksheet>"#).into_bytes()));
    }
    links.push(("styles".into(), "styles", "styles.xml".into()));
    let formats = [(0, 0), (4, 0), (164, 0), (165, 0), (10, 0), (14, 0), (0, 1)]
        .map(|(format, font)| format!(r#"<xf numFmtId="{format}" fontId="{font}" fillId="0" borderId="0" xfId="0" applyNumberFormat="1" applyFont="1"/>"#))
        .concat();
    let font = |bold: &str| format!(r#"<font>{bold}<sz val="11"/><name val="Calibri"/></font>"#);
    let styles = format!(
        r##"{HEAD}<styleSheet xmlns="{space}"><numFmts count="2"><numFmt numFmtId="164" formatCode="#,##0.00\ &quot;€&quot;"/><numFmt numFmtId="165" formatCode="&quot;$&quot;#,##0.00"/></numFmts><fonts count="2">{}{}</fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="7">{formats}</cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>"##,
        font(""),
        font("<b/>")
    );
    let mut all = vec![
        ("[Content_Types].xml".into(), format!(r#"{HEAD}<Types xmlns="{PACKAGE}/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/xl/workbook.xml" ContentType="{kind}.sheet.main+xml"/><Override PartName="/xl/styles.xml" ContentType="{kind}.styles+xml"/>{types}</Types>"#).into_bytes()),
        ("_rels/.rels".into(), relations(&[("rId1".into(), "officeDocument", "xl/workbook.xml".into())]).into_bytes()),
        ("xl/workbook.xml".into(), format!(r#"{HEAD}<workbook xmlns="{space}" xmlns:r="{OFFICE}/relationships"><sheets>{names}</sheets></workbook>"#).into_bytes()),
        ("xl/_rels/workbook.xml.rels".into(), relations(&links).into_bytes()),
        ("xl/styles.xml".into(), styles.into_bytes()),
    ];
    all.extend(parts);
    archive(&all)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Une ligne de cellules : place et texte. Chaque lettre fait 5 points de large.
    fn line(y: f32, cells: &[(f32, &str)]) -> Vec<Placed> {
        let mut words = Vec::new();
        for (x, text) in cells {
            let mut x = *x;
            for word in text.split(' ') {
                let width = word.chars().count() as f32 * 5.0;
                words.push(Placed {
                    text: word.into(),
                    area: Rect { x0: x, y0: y, x1: x + width, y1: y + 10.0 },
                    size: 10.0,
                    bold: y < 100.0,
                    italic: false,
                });
                x += width + 3.0;
            }
        }
        words
    }

    fn invoice() -> Sheet {
        let words = [
            line(60.0, &[(250.0, "Facture & cie")]),
            line(120.0, &[(50.0, "Voici le détail de ce que vous nous devez pour les travaux faits chez vous au mois de mars, merci")]),
            line(133.0, &[(50.0, "de le régler.")]),
            line(170.0, &[(50.0, "Objet"), (300.0, "Date"), (400.0, "Prix")]),
            line(185.0, &[(50.0, "Robinet <neuf>"), (300.0, "12/03/2026"), (400.0, "1 234,50 €")]),
            line(200.0, &[(50.0, "Joint"), (400.0, "3,5")]),
            line(260.0, &[(50.0, "Appelez le 0612345678")]),
        ];
        Sheet { size: [595.0, 842.0], words: words.concat(), picture: None }
    }

    #[test]
    fn paragraphs_and_tables_are_found() {
        let blocks = blocks(&invoice());
        let shape: Vec<String> = blocks
            .iter()
            .map(|b| match b {
                Block::Paragraph(lines) => format!("p{}", lines.len()),
                Block::Table { rows, widths, .. } => format!("t{}x{}", rows.len(), widths.len()),
            })
            .collect();
        assert_eq!(shape, ["p1", "p2", "t3x3", "p1"]);
        let plain = String::from_utf8(plain(&[invoice()])).unwrap();
        assert!(plain.contains("Joint\t\t3,5\r\n"), "{plain}");
        let csv = String::from_utf8(csv(&[invoice()])).unwrap();
        assert!(csv.contains("Objet;Date;Prix\r\nRobinet <neuf>;12/03/2026;1 234,50 €\r\n"), "{csv}");
    }

    #[test]
    fn numbers_are_told_from_codes() {
        for (text, value, shown) in [
            ("1 234,56 €", 1234.56, Shown::Euros),
            ("1.234,56", 1234.56, Shown::Cents),
            ("1,234.56", 1234.56, Shown::Cents),
            ("$12", 12.0, Shown::Dollars),
            ("-3,5", -3.5, Shown::General),
            ("20 %", 0.2, Shown::Percent),
            ("1.234.567", 1_234_567.0, Shown::General),
            ("0,5", 0.5, Shown::General),
            ("01/01/1901", 367.0, Shown::Date),
            ("29/02/2024", 45351.0, Shown::Date),
        ] {
            assert_eq!(number(text), Some((value, shown)), "{text}");
        }
        for text in ["", "06 12 34 56 78", "0612", "12 34", "1234567890123456", "30/02/2024", "12-A", "€", "3.", "1 2345", "FR76"] {
            assert_eq!(number(text), None, "{text}");
        }
        assert_eq!(["A", "Z", "AA", "AZ", "BA"], [0, 25, 26, 51, 52].map(letters).each_ref().map(|s| s.as_str()));
    }

    /// `LIASSE_ESSAIS=dossier` garde les fichiers, pour les ouvrir dans un vrai programme.
    #[test]
    fn office_files_hold_the_text() {
        let picture = {
            let mut bytes = Vec::new();
            image::DynamicImage::new_rgb8(60, 80).write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Jpeg).unwrap();
            Sheet { size: [595.0, 842.0], words: Vec::new(), picture: Some(bytes) }
        };
        let sheets = [invoice(), picture, invoice()];
        let (word, excel) = (docx(&sheets).unwrap(), xlsx(&sheets).unwrap());
        if let Some(folder) = std::env::var_os("LIASSE_ESSAIS") {
            std::fs::write(std::path::Path::new(&folder).join("essai.docx"), &word).unwrap();
            std::fs::write(std::path::Path::new(&folder).join("essai.xlsx"), &excel).unwrap();
        }
        let part = |bytes: &[u8], name: &str| {
            let mut zip = zip::ZipArchive::new(Cursor::new(bytes.to_vec())).unwrap();
            std::io::read_to_string(zip.by_name(name).unwrap()).unwrap()
        };
        let document = part(&word, "word/document.xml");
        assert!(document.contains("merci de le régler.") && document.contains("Facture &amp; cie"));
        assert_eq!(document.matches("<w:tbl>").count(), 2);
        let sheet = part(&excel, "xl/worksheets/sheet1.xml");
        assert!(sheet.contains(r#"<c r="C5" s="2"><v>1234.5</v></c>"#), "{sheet}");
        assert!(sheet.contains(r#"<c r="B5" s="5"><v>46093</v></c>"#), "{sheet}");
    }
}
