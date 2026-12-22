//! Ce que dit un document : sa nature, qui l'envoie, sa date et son échéance.
//!
//! Tout se devine ici, à partir de mots simples. Rien n'est envoyé ailleurs, et rien n'est
//! décidé sans la personne : ce ne sont que des propositions.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::library;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Day {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

impl std::fmt::Display for Day {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let first = if self.day == 1 { "er" } else { "" };
        write!(f, "{}{first} {} {}", self.day, MONTHS[(self.month as usize - 1) % 12], self.year)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub kind: Option<&'static str>,
    pub sender: Option<String>,
    pub date: Option<Day>,
    /// Mot que la personne donne déjà aux documents de ce genre.
    pub habit: Option<String>,
}

/// Mots cherchés sans accents, et nom donné au document. Les plus précis d'abord.
const KINDS: [(&str, &str); 30] = [
    ("quittance de loyer", "Quittance de loyer"),
    ("avis d'echeance", "Avis d'échéance"),
    ("avis d'impot", "Avis d'impôt"),
    ("avis d'imposition", "Avis d'impôt"),
    ("taxe fonciere", "Taxe foncière"),
    ("taxe d'habitation", "Taxe d'habitation"),
    ("releve de compte", "Relevé de compte"),
    ("releve bancaire", "Relevé de compte"),
    ("releve d'identite bancaire", "RIB"),
    ("releve de carriere", "Relevé de carrière"),
    ("bulletin de paie", "Bulletin de paie"),
    ("bulletin de salaire", "Bulletin de paie"),
    ("bon de commande", "Bon de commande"),
    ("bon de livraison", "Bon de livraison"),
    ("compte rendu", "Compte rendu"),
    ("proces-verbal", "Procès-verbal"),
    ("mise en demeure", "Mise en demeure"),
    ("carte grise", "Carte grise"),
    ("echeancier", "Échéancier"),
    ("facture", "Facture"),
    ("devis", "Devis"),
    ("ordonnance", "Ordonnance"),
    ("attestation", "Attestation"),
    ("certificat", "Certificat"),
    ("contrat", "Contrat"),
    ("quittance", "Quittance"),
    ("convocation", "Convocation"),
    ("garantie", "Garantie"),
    ("releve", "Relevé"),
    ("recu", "Reçu"),
];

/// Organismes fréquents en France.
const SENDERS: [&str; 72] = [
    "EDF", "Engie", "TotalEnergies", "Enedis", "GRDF", "Veolia", "Suez", "Saur", "Orange", "SFR",
    "Bouygues Telecom", "Free Mobile", "Free", "Sosh", "La Poste", "La Banque Postale", "BNP Paribas",
    "Société Générale", "Crédit Agricole", "Crédit Mutuel", "Crédit Lyonnais", "CIC", "LCL", "Caisse d'Épargne",
    "Banque Populaire", "BoursoBank", "Boursorama", "Fortuneo", "Hello bank", "MAIF", "MACIF", "MAAF", "MMA",
    "GMF", "AXA", "Allianz", "Groupama", "Matmut", "Generali", "Swiss Life", "AG2R La Mondiale", "Malakoff Humanis",
    "Harmonie Mutuelle", "MGEN", "Assurance Maladie", "CPAM", "CAF", "Carsat", "Agirc-Arrco", "Urssaf",
    "France Travail", "Pôle emploi", "MSA", "CNAV", "Amazon", "Darty", "Fnac", "Boulanger", "Ikea", "Leroy Merlin",
    "Castorama", "Conforama", "But", "Carrefour", "Leclerc", "Auchan", "Intermarché", "Decathlon", "SNCF", "Navigo",
    "Norauto", "Doctolib",
];

pub const MONTHS: [&str; 12] =
    ["janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre", "novembre", "décembre"];

fn bare(c: char) -> char {
    match c {
        'à' | 'â' | 'ä' | 'á' | 'ã' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'î' | 'ï' | 'í' => 'i',
        'ô' | 'ö' | 'ó' | 'õ' => 'o',
        'ù' | 'û' | 'ü' | 'ú' => 'u',
        'ç' => 'c',
        'ñ' => 'n',
        '’' | '`' | '´' => '\'',
        c => c,
    }
}

/// Sans accents, mais avec ses majuscules.
pub fn unaccented(text: &str) -> String {
    let one = |c: char| {
        let small = c.to_lowercase().next().unwrap_or(c);
        if small == c { bare(c) } else { bare(small).to_uppercase().next().unwrap_or(c) }
    };
    text.chars().map(one).collect()
}

/// Minuscules sans accents, apostrophes droites.
pub fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(bare)
        .collect()
}

/// Place d'une expression faite de mots entiers.
fn whole(text: &str, wanted: &str) -> Option<usize> {
    text.match_indices(wanted).map(|(at, _)| at).find(|&at| {
        let before = text[..at].chars().next_back();
        let after = text[at + wanted.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// Lit une première page. `today` écarte les dates impossibles.
pub fn read(text: &str, today: Day) -> Found {
    let folded = fold(text);
    // Un intitulé peut être au pluriel, mais le titre vient avant le détail.
    let kind = KINDS
        .iter()
        .filter_map(|(words, name)| Some((whole(&folded, words)?, *name)))
        // Au même endroit, « quittance de loyer » passe avant « quittance ».
        .min_by_key(|(at, _)| *at)
        .map(|(_, name)| name);
    let known = SENDERS.iter().filter_map(|name| {
        let folded_name = fold(name);
        // Des mots courants : seulement écrits comme un nom.
        let at = if matches!(*name, "But" | "Orange" | "Free" | "Boulanger" | "Suez") {
            whole(text, name).or_else(|| whole(text, &name.to_uppercase()))?
        } else {
            whole(&folded, &folded_name)?
        };
        Some((at, (*name).to_owned()))
    });
    let sender = known.min_by_key(|(at, _)| *at).map(|(_, name)| name).or_else(|| company(text));
    Found { kind, sender, date: date(&folded, today), habit: None }
}

/// Entreprise inconnue : une ligne du haut de la page qui porte sa forme juridique.
fn company(text: &str) -> Option<String> {
    const FORMS: [&str; 7] = ["SARL", "SAS", "SASU", "EURL", "SA", "SCI", "SELARL"];
    text.lines().take(12).find_map(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        let at = words.iter().position(|w| FORMS.contains(&w.trim_matches(|c: char| !c.is_alphanumeric())))?;
        let name = if at == 0 { words.get(1..4.min(words.len()))? } else { &words[at.saturating_sub(3)..at] };
        let name = name.iter().take_while(|w| w.chars().all(|c| c.is_alphabetic() || "-'&.".contains(c))).copied().collect::<Vec<_>>().join(" ");
        (name.chars().filter(|c| c.is_alphabetic()).count() >= 3).then_some(name)
    })
}

/// Dates d'une ligne sans accents : « 12/03/2026 », « 12 mars 2026 », « mars 2026 ».
fn days(line: &str) -> Vec<Day> {
    let words: Vec<&str> = line.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let year = |w: &str| -> Option<i32> {
        let year = w.parse::<i32>().ok()?;
        match w.len() {
            4 if (1990..2100).contains(&year) => Some(year),
            2 => Some(2000 + year),
            _ => None,
        }
    };
    let mut found = Vec::new();
    for (i, word) in words.iter().enumerate() {
        let month = MONTHS.iter().position(|m| fold(m) == *word).map(|m| m as u32 + 1);
        let next = words.get(i + 1).copied().unwrap_or_default();
        if let (Some(month), Some(year)) = (month, year(next).filter(|_| next.len() == 4)) {
            let day = i.checked_sub(1).and_then(|i| words[i].trim_end_matches("er").parse().ok()).filter(|d| (1..=31).contains(d));
            found.push(Day { year, month, day: day.unwrap_or(1) });
        }
        let number = |w: &str, most: u32| w.parse::<u32>().ok().filter(|n| w.len() <= 2 && (1..=most).contains(n));
        if let (Some(day), Some(month), Some(year)) =
            (number(word, 31), number(next, 12), words.get(i + 2).and_then(|w| year(w)))
            // Un numéro de téléphone a les mêmes groupes de deux chiffres.
            && separated(line, word, next)
        {
            found.push(Day { year, month, day });
        }
    }
    found
}

fn separated(line: &str, day: &str, month: &str) -> bool {
    ['/', '.', '-'].iter().any(|mark| line.contains(&format!("{day}{mark}{month}{mark}")))
}

const DUE: [&str; 8] =
    ["echeance", "avant le", "date limite", "a payer le", "a regler", "preleve le", "prelevement le", "au plus tard"];

fn date(folded: &str, today: Day) -> Option<Day> {
    let wrong = |line: &str| DUE.iter().chain(&["ne le", "nee le", "naissance", "depuis"]).any(|w| line.contains(w));
    let past = |d: &Day| *d <= today && d.year >= today.year - 40;
    let lines: Vec<&str> = folded.lines().collect();
    // « Date limite de paiement », puis la date sur la ligne suivante.
    let follows = |i: usize| i > 0 && wrong(lines[i - 1]) && days(lines[i - 1]).is_empty();
    let dated: Vec<(bool, Day)> = lines
        .iter()
        .enumerate()
        .filter(|(i, line)| !wrong(line) && !follows(*i))
        .map(|(_, line)| line)
        .flat_map(|line| {
            let clear = ["date", " du ", "le ", "emis", "periode"].iter().any(|w| line.contains(w));
            days(line).into_iter().filter(past).map(move |d| (clear, d))
        })
        .collect();
    dated.iter().find(|(clear, _)| *clear).or(dated.first()).map(|(_, day)| *day)
}

/// Date avant laquelle il faut payer ou répondre. Elle peut être écrite sur la ligne suivante.
pub fn due(text: &str) -> Option<Day> {
    let folded = fold(text);
    let lines: Vec<&str> = folded.lines().collect();
    lines.iter().enumerate().find_map(|(i, line)| {
        // « à payer avant » peut finir une ligne, et « le 15 mars » commencer la suivante.
        let both = format!("{line} {}", lines.get(i + 1).copied().unwrap_or_default());
        let at = DUE.iter().filter_map(|w| both.find(w)).min().filter(|at| *at < line.len())?;
        days(&both[at..]).first().copied()
    })
}

impl Found {
    /// « Facture EDF, mars 2026 ». Rien si la nature et l'expéditeur sont inconnus.
    pub fn name(&self) -> Option<String> {
        let said = |word: &str| {
            let known = [self.kind, self.sender.as_deref()];
            known.into_iter().flatten().flat_map(subjects).any(|w| same(w, word))
        };
        let mut name = match (self.kind, &self.sender) {
            _ if let Some(habit) = self.habit.as_ref().filter(|w| !said(w)) => titled(habit),
            // L'administration va de soi.
            (Some(kind @ ("Avis d'impôt" | "Taxe foncière" | "Taxe d'habitation")), _) => kind.to_owned(),
            (Some(kind), Some(sender)) => format!("{kind} {sender}"),
            (Some(kind), None) => kind.to_owned(),
            (None, Some(sender)) => format!("Courrier {sender}"),
            (None, None) => return None,
        };
        if let Some(day) = self.date {
            name += &format!(", {} {}", MONTHS[day.month as usize - 1], day.year);
        }
        Some(name.chars().filter(|c| !"\\/:*?\"<>|".contains(*c)).collect())
    }

    /// Dossier dont le nom correspond : celui de l'expéditeur, sinon celui de la nature.
    pub fn folder(&self, folders: &[PathBuf]) -> Option<PathBuf> {
        let named = |wanted: &str| {
            let wanted = fold(wanted);
            folders.iter().find(|f| {
                let name = fold(&library::name_of(f));
                // « Factures » pour « facture », « Impôts » pour « avis d'impôt ».
                whole(&name, &wanted).is_some() || whole(&name, &format!("{wanted}s")).is_some()
            })
        };
        let kind = self.kind.and_then(|kind| {
            let last = kind.rsplit([' ', '\'']).next().unwrap_or(kind);
            named(kind).or_else(|| named(kind.split(' ').next().unwrap_or(kind))).or_else(|| named(last))
        });
        self.habit.as_deref().and_then(named).or_else(|| self.sender.as_deref().and_then(named)).or(kind).cloned()
    }
}

/// Mot commun aux noms de la plupart de ces documents.
pub fn habit(names: &[String]) -> Option<String> {
    let first = names.iter().flat_map(|name| subjects(name)).map(|word| {
        let shared = names.iter().filter(|name| subjects(name).iter().any(|w| same(w, word))).count();
        (shared, word)
    });
    // À égalité, le premier mot du document le plus proche.
    let (shared, word) = first.reduce(|best, next| if next.0 > best.0 { next } else { best })?;
    most(shared, names.len()).then(|| word.to_owned())
}

/// Assez nombreux pour décider à leur place à tous.
pub fn most(count: usize, all: usize) -> bool {
    count * 5 >= all * 3
}

/// Dossier dont le nom est écrit en haut de la page.
pub fn mentioned(text: &str, folders: &[PathBuf]) -> Option<PathBuf> {
    let top = fold(&text.lines().take(15).collect::<Vec<_>>().join("\n"));
    let long = folders.iter().filter(|f| library::name_of(f).chars().count() >= 4);
    long.filter(|f| whole(&top, &fold(&library::name_of(f))).is_some()).max_by_key(|f| library::name_of(f).len()).cloned()
}

fn titled(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().into_iter().flat_map(char::to_uppercase).chain(letters).collect()
}

/// Mots d'un nom qui ne disent rien de son sujet.
const EMPTY: [&str; 32] = [
    "de", "du", "des", "la", "le", "les", "et", "ou", "un", "une", "en", "pour", "par", "sur", "avec", "au", "aux",
    "mon", "ma", "mes", "ce", "cette", "ne", "numero", "no", "scan", "numerisation", "document", "doc", "page", "pages",
    "copie",
];

/// Mots qui comptent dans un nom, tels qu'ils sont écrits : ni date, ni numéro, ni article.
fn subjects(name: &str) -> Vec<&str> {
    let all = name.split(|c: char| !c.is_alphanumeric());
    all.filter(|word| {
        let plain = fold(word);
        let letters = plain.chars().filter(|c| c.is_alphabetic()).count();
        letters >= 2
            && plain.starts_with(char::is_alphabetic)
            && !EMPTY.contains(&plain.as_str())
            && !MONTHS.iter().any(|month| fold(month) == plain)
    })
    .collect()
}

/// Même mot, au pluriel près.
fn same(a: &str, b: &str) -> bool {
    let (a, b) = (fold(a), fold(b));
    a.trim_end_matches('s') == b.trim_end_matches('s')
}

/// Dossier où ranger un document d'après le nom qu'on lui donne. `None` : il reste dans `current`.
///
/// Un dossier existant dont tous les mots sont dans le nom passe d'abord. Sinon, c'est un
/// nouveau dossier, au premier mot partagé avec les documents voisins, ou au premier mot du nom.
pub fn filing(name: &str, current: &Path, folders: &[PathBuf], neighbours: &[String]) -> Option<PathBuf> {
    let words = subjects(name);
    let place = |other: &str| words.iter().position(|word| same(word, other));
    // Rang du premier mot commun, si le dossier ne parle de rien d'autre.
    let fits = |folder: &Path| {
        let folder = library::name_of(folder);
        let wanted = subjects(&folder);
        let first = wanted.iter().map(|word| place(word)).collect::<Option<Vec<_>>>()?.into_iter().min()?;
        Some((std::cmp::Reverse(wanted.len()), first))
    };
    if fits(current).is_some() {
        return None;
    }
    if let Some((_, folder)) = folders.iter().filter_map(|f| Some((fits(f)?, f))).min() {
        return Some(folder.clone());
    }
    let shared = |word: &&&str| neighbours.iter().any(|other| subjects(other).iter().any(|w| same(w, word)));
    let word = words.iter().find(shared).or(words.first())?;
    let title = titled(word);
    library::check_name(&title).ok()?;
    Some(current.join(title))
}

/// Les dossiers affichés et leurs sous-dossiers, sur trois niveaux.
pub fn folders(roots: &[PathBuf]) -> Vec<PathBuf> {
    fn add(folder: &Path, depth: usize, all: &mut Vec<PathBuf>) {
        all.push(folder.to_path_buf());
        if depth > 0 && all.len() < 5000 {
            for child in library::list_folders(folder) {
                add(&child, depth - 1, all);
            }
        }
    }
    let mut all = Vec::new();
    for root in roots {
        add(root, 3, &mut all);
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    const TODAY: Day = Day { year: 2026, month: 12, day: 22 };

    fn name(text: &str) -> Option<String> {
        read(text, TODAY).name()
    }

    #[test]
    fn common_letters_are_named() {
        let bill = "EDF\nService Client 09 69 32 15 15\nVotre facture du 12 mars 2026\nMontant : 84,20 €\nPrélevé le 02/04/2026";
        assert_eq!(name(bill).as_deref(), Some("Facture EDF, mars 2026"));
        assert_eq!(due(bill), Some(Day { year: 2026, month: 4, day: 2 }));
        let rent = "QUITTANCE DE LOYER\nPériode : janvier 2026\nM. Untel, né le 03/05/1951";
        assert_eq!(name(rent).as_deref(), Some("Quittance de loyer, janvier 2026"));
        let bank = "CRÉDIT AGRICOLE\nRelevé de compte\nDate d’arrêté : 30/11/2026";
        assert_eq!(name(bank).as_deref(), Some("Relevé de compte Crédit Agricole, novembre 2026"));
        let tax = "Direction générale des finances publiques\nAVIS D'IMPÔT 2026\nDate limite de paiement\n15/09/2026";
        assert_eq!(name(tax).as_deref(), Some("Avis d'impôt"));
        assert_eq!(due(tax), Some(Day { year: 2026, month: 9, day: 15 }));
        assert_eq!(name("SARL Dupont Plomberie\nDEVIS n° 12\nle 1er août 2025").as_deref(), Some("Devis Dupont Plomberie, août 2025"));
    }

    #[test]
    fn ordinary_words_are_not_taken_for_names() {
        assert_eq!(name("Recette du gâteau à l'orange\nle but est de le réussir"), None);
        // Ni un téléphone, ni une date à venir, pour la date du document.
        assert_eq!(name("Contrat\nTél. 01 12 05 26 30\nFin le 01/01/2030").as_deref(), Some("Contrat"));
        assert_eq!(due("Merci de votre visite le 12/03/2026"), None);
    }

    #[test]
    fn a_scan_is_filed_by_its_name() {
        let folders = ["/d/Rapports", "/d/Impôts 2026", "/d/Factures EDF", "/d/Factures"].map(PathBuf::from);
        let near = ["adanev 12 25", "accord financement 03 07"].map(String::from);
        let place = |name: &str| filing(name, Path::new("/d"), &folders, &near).map(|p| library::name_of(&p));
        assert_eq!(place("rapport de mars").as_deref(), Some("Rapports"));
        assert_eq!(place("Mon rapport annuel").as_deref(), Some("Rapports"));
        assert_eq!(place("impots").as_deref(), Some("Impôts 2026"));
        // Le dossier le plus précis.
        assert_eq!(place("facture EDF, mars 2026").as_deref(), Some("Factures EDF"));
        assert_eq!(place("facture Orange").as_deref(), Some("Factures"));
        // Aucun dossier : un mot déjà porté par un voisin, sinon le premier.
        assert_eq!(place("feuille adanev 01 26").as_deref(), Some("Adanev"));
        assert_eq!(place("garantie du four").as_deref(), Some("Garantie"));
        assert_eq!(place("Numérisation 2026-12-22"), None);
        assert_eq!(place("con"), None);
        // Déjà au bon endroit.
        assert_eq!(filing("adanev 02 26", Path::new("/d/Adanev"), &folders, &near), None);
    }

    #[test]
    fn the_name_already_used_for_such_documents_is_kept() {
        let names = |all: &[&str]| all.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(habit(&names(&["feuille adanev 12", "adanev 11", "adanev 10"])).as_deref(), Some("adanev"));
        assert_eq!(habit(&names(&["maison", "voiture", "chat"])), None);
        let found = |text: &str, habit: &str| Found { habit: Some(habit.into()), ..read(text, TODAY) };
        assert_eq!(found("Feuille de route\nle 01/12/2026", "adanev").name().as_deref(), Some("Adanev, décembre 2026"));
        assert_eq!(found("Facture EDF du 12 mars 2026", "edf").name().as_deref(), Some("Facture EDF, mars 2026"));
        let folders = ["/d/Adanev", "/d/Factures"].map(PathBuf::from);
        assert_eq!(found("Facture", "adanev").folder(&folders), Some("/d/Adanev".into()));
        assert_eq!(mentioned("ADANEV\nFeuille", &folders), Some("/d/Adanev".into()));
        assert_eq!(mentioned("Bonjour", &folders), None);
    }

    #[test]
    fn a_folder_with_the_right_name_is_proposed() {
        let folders = ["/d", "/d/Factures", "/d/Impôts 2026", "/d/EDF"].map(PathBuf::from);
        let folder = |text: &str| read(text, TODAY).folder(&folders);
        assert_eq!(folder("Facture EDF"), Some("/d/EDF".into()));
        assert_eq!(folder("Facture Orange"), Some("/d/Factures".into()));
        assert_eq!(folder("Avis d'impôt"), Some("/d/Impôts 2026".into()));
        assert_eq!(folder("Contrat"), None);
    }
}
