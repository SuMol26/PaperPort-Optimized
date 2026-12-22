//! Mots lus sur une page numérisée, avec leur place : pour les surligner et les copier.

use liasse_devices::Word;

use crate::geom::Rect;
use crate::index::Rules;

/// Texte des mots dont le centre est dans la zone, ou de toute la page.
pub fn text(words: &[Word], area: Option<Rect>) -> String {
    let mut text = String::new();
    let mut line = None;
    for word in words {
        let r = rect(word);
        let center = [(r.x0 + r.x1) / 2.0, (r.y0 + r.y1) / 2.0];
        if area.is_some_and(|area| !area.contains(center)) {
            continue;
        }
        match line {
            Some(last) if last == word.line => text.push(' '),
            Some(_) => text.push('\n'),
            None => {}
        }
        text.push_str(&word.text);
        line = Some(word.line);
    }
    text
}

/// Passages qui contiennent la saisie, un passage à cheval sur deux lignes donne deux
/// zones.
pub fn find(words: &[Word], query: &str, rules: Rules) -> Vec<Rect> {
    let form = |text: &str| if rules.case { text.to_owned() } else { text.to_lowercase() };
    // La lecture ne sépare ni la ponctuation ni « d'électricité », qui contient un mot entier.
    let parts = |text: &str| text.split(|c: char| !c.is_alphanumeric()).filter(|p| !p.is_empty()).map(str::to_owned).collect::<Vec<_>>();
    let whole = |text: &str, wanted: &str| {
        let wanted = parts(wanted);
        !rules.whole || wanted.is_empty() || parts(text).windows(wanted.len()).any(|w| w == wanted)
    };
    let query: Vec<String> = query.split_whitespace().map(form).collect();
    let [first, .., last] = &query[..] else {
        let Some(only) = query.first() else { return Vec::new() };
        return words
            .iter()
            .filter(|w| {
                let text = form(&w.text);
                text.contains(only.as_str()) && whole(&text, only)
            })
            .map(rect)
            .collect();
    };
    let lower: Vec<String> = words.iter().map(|w| form(&w.text)).collect();
    let mut found: Vec<Rect> = Vec::new();
    for (start, window) in lower.windows(query.len()).enumerate() {
        let end = window.len() - 1;
        if !window[0].ends_with(first.as_str())
            || !window[end].starts_with(last.as_str())
            || window[1..end] != query[1..end]
            || !whole(&window[0], first)
            || !whole(&window[end], last)
        {
            continue;
        }
        let mut line = None;
        for word in &words[start..=start + end] {
            let r = rect(word);
            match found.last_mut().filter(|_| line == Some(word.line)) {
                Some(whole) => {
                    *whole = Rect {
                        x0: whole.x0.min(r.x0),
                        y0: whole.y0.min(r.y0),
                        x1: whole.x1.max(r.x1),
                        y1: whole.y1.max(r.y1),
                    };
                }
                None => found.push(r),
            }
            line = Some(word.line);
        }
    }
    found
}

fn rect(word: &Word) -> Rect {
    let [x0, y0, x1, y1] = word.area;
    Rect { x0, y0, x1, y1 }
}

/// Une ligne par mot : place en dix-millièmes de la page, numéro de ligne, texte.
pub fn encode(words: &[Word]) -> String {
    use std::fmt::Write;
    let mut data = String::new();
    for word in words {
        for v in word.area {
            let _ = write!(data, "{} ", (v * 10_000.0).round() as i32);
        }
        let _ = writeln!(data, "{} {}", word.line, word.text.replace(['\n', '\r'], " "));
    }
    data
}

pub fn decode(data: &str) -> Vec<Word> {
    data.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(6, ' ');
            let mut area = [0.0; 4];
            for v in &mut area {
                *v = parts.next()?.parse::<i32>().ok()? as f32 / 10_000.0;
            }
            Some(Word { area, line: parts.next()?.parse().ok()?, text: parts.next()?.to_owned() })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> Vec<Word> {
        let word = |text: &str, x: f32, line: u32| Word {
            text: text.into(),
            area: [x, line as f32 * 0.1, x + 0.1, line as f32 * 0.1 + 0.05],
            line,
        };
        vec![word("Facture", 0.1, 0), word("d'électricité", 0.3, 0), word("à", 0.1, 1), word("payer", 0.3, 1)]
    }

    #[test]
    fn words_survive_storage() {
        assert_eq!(decode(&encode(&page())), page());
        assert_eq!(text(&page(), None), "Facture d'électricité\nà payer");
        assert_eq!(text(&page(), Some(Rect { x0: 0.25, y0: 0.0, x1: 1.0, y1: 0.09 })), "d'électricité");
    }

    #[test]
    fn passages_are_found_across_words_and_lines() {
        assert_eq!(find(&page(), "ÉLECTRI", Rules::default()).len(), 1);
        let [one] = find(&page(), "facture d'élec", Rules::default())[..] else { panic!() };
        assert!(one.x0 < 0.11 && one.x1 > 0.39);
        assert_eq!(find(&page(), "d'électricité à payer", Rules::default()).len(), 2);
        assert!(find(&page(), "facture payer", Rules::default()).is_empty());
        let whole = Rules { whole: true, ..Default::default() };
        assert!(find(&page(), "électri", whole).is_empty());
        assert_eq!(find(&page(), "électricité", whole).len(), 1);
        assert!(find(&page(), "FACTURE", Rules { case: true, ..Default::default() }).is_empty());
        assert!(find(&page(), "  ", Rules::default()).is_empty());
    }
}
