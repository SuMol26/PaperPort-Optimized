//! Index plein texte (SQLite FTS5), insensible à la casse et aux accents.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use liasse_devices::Word;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

use crate::library::{Item, Stamp, name_of};
use crate::naming::Day;
use crate::{naming, words};

/// Ce qu'on retient d'un document.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Record {
    pub title: String,
    pub author: String,
    pub subject: String,
    pub keywords: String,
    pub notes: String,
    pub body: String,
    pub pages: u32,
    /// Pages sans texte, à lire comme des images.
    pub scans: Vec<u32>,
}

/// Page numérisée dont le texte reste à lire.
#[derive(Clone, Debug, PartialEq)]
pub struct Unread {
    pub path: PathBuf,
    pub stamp: Stamp,
    pub page: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub path: PathBuf,
    pub stamp: Stamp,
    pub pages: u32,
    /// Extrait autour du texte trouvé. Le passage trouvé est entre `\u{1}` et `\u{2}`.
    pub snippet: String,
}

/// Ce qui est cherché dans un document : colonne de l'index, et son nom à l'écran.
pub const FIELDS: [(&str, &str); 7] = [
    ("name", "Nom"),
    ("body", "Contenu"),
    ("title", "Titre"),
    ("author", "Auteur"),
    ("subject", "Sujet"),
    ("keywords", "Mots-clés"),
    ("notes", "Notes"),
];

/// Façon de chercher. Par défaut : tous les mots, dans n'importe quel ordre, à partir de
/// leur début, partout dans le document.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rules {
    /// Les mots à la suite, tels quels.
    pub phrase: bool,
    pub whole: bool,
    pub case: bool,
    /// Accepter une faute de frappe ou de lecture. Sans effet sur une phrase.
    pub near: bool,
    /// Un bit par ligne de `FIELDS`. Aucun : tous.
    pub fields: u8,
}

impl Rules {
    fn columns(self) -> Vec<&'static str> {
        let chosen = |i: usize| self.fields == 0 || self.fields & (1 << i) != 0;
        FIELDS.iter().enumerate().filter(|(i, _)| chosen(*i)).map(|(_, f)| f.0).collect()
    }
}

/// Groupes de documents qui se ressemblent.
#[derive(Debug, Default, PartialEq)]
pub struct Alike {
    pub sizes: Vec<Vec<PathBuf>>,
    pub texts: Vec<Vec<PathBuf>>,
}

/// Ressemblance à partir de laquelle deux documents sont du même genre : même modèle de
/// feuille ou de lettre, rempli autrement.
const SAME_KIND: f64 = 0.5;
/// Début d'un document, qui suffit à reconnaître son genre.
const START: usize = 6000;

/// Lettres et chiffres qu'il faut pour comparer deux textes.
const SAME_TEXT: usize = 200;

pub struct Index {
    db: Connection,
}

impl Index {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS item(
                id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE,
                mtime INTEGER NOT NULL, size INTEGER NOT NULL, pages INTEGER NOT NULL);
             CREATE VIRTUAL TABLE IF NOT EXISTS fts USING fts5(
                name, title, author, subject, keywords, notes, body,
                tokenize=\"unicode61 remove_diacritics 2\", prefix='2 3');
             CREATE TABLE IF NOT EXISTS unread(
                item INTEGER NOT NULL, page INTEGER NOT NULL, PRIMARY KEY(item, page)) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS words(
                item INTEGER NOT NULL, page INTEGER NOT NULL, data TEXT NOT NULL, PRIMARY KEY(item, page));
             CREATE TABLE IF NOT EXISTS due(item INTEGER PRIMARY KEY, year INTEGER, month INTEGER, day INTEGER);
             CREATE VIRTUAL TABLE temp.vocabulary USING fts5vocab(main, fts, row);",
        )?;
        // Un index d'avant la lecture des scans ne sait pas quelles pages sont à lire : tout relire.
        if db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? < 1 {
            db.execute_batch("BEGIN; UPDATE item SET mtime=-1; PRAGMA user_version=1; COMMIT;")?;
        }
        if db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? < 2 {
            // Les échéances des documents déjà lus.
            let tx = db.unchecked_transaction()?;
            {
                let mut texts = tx.prepare("SELECT rowid, body FROM fts")?;
                let mut texts = texts.query([])?;
                while let Some(row) = texts.next()? {
                    remember_due(&tx, row.get(0)?, &row.get::<_, String>(1)?)?;
                }
            }
            tx.pragma_update(None, "user_version", 2)?;
            tx.commit()?;
        }
        Ok(Self { db })
    }

    pub fn put(&mut self, path: &Path, stamp: Stamp, r: &Record) -> Result<()> {
        let tx = self.db.transaction()?;
        let key = path.to_string_lossy();
        let id: i64 = tx.query_row(
            "INSERT INTO item(path, mtime, size, pages) VALUES(?1,?2,?3,?4)
             ON CONFLICT(path) DO UPDATE SET mtime=?2, size=?3, pages=?4 RETURNING id",
            params![key, stamp.mtime, stamp.size as i64, r.pages],
            |row| row.get(0),
        )?;
        forget(&tx, id)?;
        for page in &r.scans {
            tx.execute("INSERT OR IGNORE INTO unread(item, page) VALUES(?1,?2)", [id, *page as i64])?;
        }
        tx.execute(
            "INSERT INTO fts(rowid,name,title,author,subject,keywords,notes,body)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![id, name_of(path), r.title, r.author, r.subject, r.keywords, r.notes, r.body],
        )?;
        remember_due(&tx, id, &r.body)?;
        tx.commit()?;
        Ok(())
    }

    /// Compare l'index au disque : retire ce qui a disparu, renvoie ce qu'il faut relire.
    ///
    /// `purge` doit être faux si le dossier n'a pas pu être lu en entier : un disque
    /// réseau débranché ne doit pas vider l'index.
    pub fn sync(&mut self, root: &Path, items: &[Item], purge: bool) -> Result<Vec<(PathBuf, Stamp)>> {
        let mut known: HashMap<String, (i64, Stamp)> = self
            .db
            .prepare_cached("SELECT path, id, mtime, size FROM item WHERE substr(path,1,length(?1))=?1")?
            .query_map([folder_prefix(root)], |r| {
                let stamp = Stamp { mtime: r.get(2)?, size: r.get::<_, i64>(3)? as u64 };
                Ok((r.get(0)?, (r.get(1)?, stamp)))
            })?
            .collect::<Result<_, _>>()?;
        let stale = items
            .iter()
            .filter(|item| {
                known
                    .remove(item.path.to_string_lossy().as_ref())
                    .is_none_or(|(_, stamp)| stamp != item.stamp)
            })
            .map(|item| (item.path.clone(), item.stamp))
            .collect();
        if purge && !known.is_empty() {
            let tx = self.db.transaction()?;
            for (id, _) in known.values() {
                forget(&tx, *id)?;
                tx.execute("DELETE FROM item WHERE id=?1", [id])?;
            }
            tx.commit()?;
        }
        Ok(stale)
    }

    /// Pages à lire, les documents les plus récents d'abord.
    pub fn unread(&self) -> Result<Vec<Unread>> {
        let pages = self
            .db
            .prepare_cached(
                "SELECT item.path, item.mtime, item.size, unread.page FROM unread JOIN item ON item.id=unread.item
                 ORDER BY item.mtime DESC, item.id, unread.page",
            )?
            .query_map([], |r| {
                Ok(Unread {
                    path: PathBuf::from(r.get::<_, String>(0)?),
                    stamp: Stamp { mtime: r.get(1)?, size: r.get::<_, i64>(2)? as u64 },
                    page: r.get::<_, i64>(3)? as usize,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(pages)
    }

    /// Ajoute les mots lus sur une page. Sans effet si le document a changé entre-temps.
    pub fn read(&mut self, page: &Unread, found: &[Word]) -> Result<()> {
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some(id) = item(&tx, &page.path, page.stamp)? else { return Ok(()) };
        let number = page.page as i64;
        if tx.execute("DELETE FROM unread WHERE item=?1 AND page=?2", [id, number])? == 1 && !found.is_empty() {
            tx.execute(
                "INSERT OR REPLACE INTO words(item, page, data) VALUES(?1,?2,?3)",
                params![id, number, words::encode(found)],
            )?;
            let text = words::text(found, None);
            tx.execute("UPDATE fts SET body = body || char(10) || ?2 WHERE rowid=?1", params![id, text])?;
            remember_due(&tx, id, &text)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Mots lus sur une page numérisée. Vide si elle n'en a pas, ou n'est pas encore lue.
    pub fn words(&self, path: &Path, stamp: Stamp, page: usize) -> Result<Vec<Word>> {
        let Some(id) = item(&self.db, path, stamp)? else { return Ok(Vec::new()) };
        let data: Option<String> = self
            .db
            .prepare_cached("SELECT data FROM words WHERE item=?1 AND page=?2")?
            .query_row([id, page as i64], |r| r.get(0))
            .optional()?;
        Ok(data.map(|data| words::decode(&data)).unwrap_or_default())
    }

    /// Toutes les pages lues d'un document.
    pub fn all_words(&self, path: &Path, stamp: Stamp) -> Result<Vec<(usize, Vec<Word>)>> {
        let Some(item) = item(&self.db, path, stamp)? else { return Ok(Vec::new()) };
        let mut rows = self.db.prepare_cached("SELECT page, data FROM words WHERE item=?1 ORDER BY page")?;
        let rows = rows.query_map([item], |r| Ok((r.get::<_, i64>(0)? as usize, r.get::<_, String>(1)?)))?;
        rows.map(|row| row.map(|(page, data)| (page, words::decode(&data))).map_err(Into::into)).collect()
    }

    /// Documents à payer ou à renvoyer entre deux dates, les plus pressés d'abord.
    pub fn dues(&self, scope: &[PathBuf], from: Day, to: Day) -> Result<Vec<(PathBuf, Day)>> {
        let mut rows = self.db.prepare("SELECT path, year, month, day FROM due JOIN item ON item.id=due.item")?;
        let rows = rows.query_map([], |r| {
            Ok((PathBuf::from(r.get::<_, String>(0)?), Day { year: r.get(1)?, month: r.get(2)?, day: r.get(3)? }))
        })?;
        let mut found: Vec<_> = rows.collect::<Result<_, _>>()?;
        found.retain(|(path, day)| (from..=to).contains(day) && scope.iter().any(|root| path.starts_with(root)));
        found.sort_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)));
        Ok(found)
    }

    /// Documents de même taille, et documents qui disent la même chose. Le reste est à vérifier
    /// sur les fichiers.
    pub fn alike(&self, scope: &[PathBuf]) -> Result<Alike> {
        let mut rows = self.db.prepare("SELECT path, size, body FROM item JOIN fts ON fts.rowid=item.id ORDER BY path")?;
        let mut rows = rows.query([])?;
        let (mut sizes, mut texts) = (HashMap::<i64, Vec<PathBuf>>::new(), HashMap::<_, Vec<PathBuf>>::new());
        while let Some(row) = rows.next()? {
            let path = PathBuf::from(row.get::<_, String>(0)?);
            if !scope.iter().any(|root| path.starts_with(root)) {
                continue;
            }
            let body: String = row.get(2)?;
            // Trop court, un texte se répète sans que les documents soient les mêmes.
            let letters: String = body.chars().filter(|c| c.is_alphanumeric()).collect();
            if letters.len() >= SAME_TEXT {
                texts.entry(Sha256::digest(&letters)).or_default().push(path.clone());
            }
            sizes.entry(row.get(1)?).or_default().push(path);
        }
        let several = |groups: Vec<Vec<PathBuf>>| groups.into_iter().filter(|g| g.len() > 1).collect();
        Ok(Alike { sizes: several(sizes.into_values().collect()), texts: several(texts.into_values().collect()) })
    }

    /// Documents du même genre que ce texte, et leur ressemblance de 0 à 1 ; les plus proches
    /// d'abord. Un mot compte d'autant plus qu'il est rare dans l'ensemble des documents.
    pub fn same_kind(&self, text: &str, scope: &[PathBuf]) -> Result<Vec<(PathBuf, f64)>> {
        let mut counts = HashMap::new();
        let mut terms = self.db.prepare_cached("SELECT term, doc FROM temp.vocabulary")?;
        let mut rows = terms.query([])?;
        while let Some(row) = rows.next()? {
            counts.insert(row.get::<_, String>(0)?, row.get::<_, i64>(1)? as f64);
        }
        let all = self.len()? as f64;
        // Un mot jamais vu annonce un autre sujet, ou n'est qu'une faute de lecture : demi-poids.
        let weigh = |text: &str| -> HashMap<String, f64> {
            let words = split(text).filter(|w| w.chars().count() >= 4 && w.chars().all(char::is_alphabetic));
            let weight = |word: &String| counts.get(word).map_or((all + 1.0).ln() / 2.0, |n| ((all + 1.0) / n).ln());
            words.map(naming::fold).map(|word| (word.clone(), weight(&word))).collect()
        };
        let wanted = weigh(text);
        if wanted.len() < 5 {
            return Ok(Vec::new());
        }
        let mut rare: Vec<_> = wanted.iter().collect();
        rare.sort_by(|a, b| b.1.total_cmp(a.1).then_with(|| a.0.cmp(b.0)));
        // Des mots courants aussi : un modèle rempli souvent n'en a pas de rares.
        let step = rare.len().div_ceil(40);
        let query: Vec<_> = rare.iter().step_by(step).map(|(word, _)| format!("\"{word}\"")).collect();
        let mut near = self.db.prepare_cached(
            "SELECT item.path, substr(body, 1, ?2) FROM fts JOIN item ON item.id=fts.rowid
             WHERE fts MATCH ?1 ORDER BY bm25(fts) LIMIT 200",
        )?;
        let mut rows = near.query(params![format!("body : ({})", query.join(" OR ")), START as i64])?;
        let size = |words: &HashMap<String, f64>| words.values().map(|w| w * w).sum::<f64>().sqrt();
        let mut found = Vec::new();
        while let Some(row) = rows.next()? {
            let path = PathBuf::from(row.get::<_, String>(0)?);
            if !scope.iter().any(|root| path.starts_with(root)) {
                continue;
            }
            let words = weigh(&row.get::<_, String>(1)?);
            let shared: f64 = words.iter().filter(|(word, _)| wanted.contains_key(*word)).map(|(_, w)| w * w).sum();
            let near = shared / (size(&words) * size(&wanted)).max(f64::EPSILON);
            if near >= SAME_KIND {
                found.push((path, near));
            }
        }
        found.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        found.truncate(20);
        Ok(found)
    }

    pub fn len(&self) -> Result<usize> {
        Ok(self.db.query_row("SELECT count(*) FROM item", [], |r| r.get::<_, i64>(0))? as usize)
    }

    pub fn is_empty(&self) -> Result<bool> {
        Ok(self.len()? == 0)
    }

    /// Cherche dans les dossiers donnés et leurs sous-dossiers ; les plus pertinents d'abord.
    pub fn search(&self, query: &str, scope: &[PathBuf], rules: Rules, limit: usize) -> Result<Vec<Hit>> {
        let expression = self.expression(query, rules)?;
        if expression.is_empty() || scope.is_empty() {
            return Ok(Vec::new());
        }
        let filter = vec!["substr(item.path,1,length(?))=?"; scope.len()].join(" OR ");
        // L'index ignore les majuscules : elles se vérifient sur le texte lui-même.
        let texts = if rules.case { rules.columns().join(" || char(10) || ") } else { "''".into() };
        let sql = format!(
            "SELECT item.path, item.pages, snippet(fts, -1, char(1), char(2), '…', 16),
                    item.mtime, item.size, {texts}
             FROM fts JOIN item ON item.id=fts.rowid
             WHERE fts MATCH ? AND ({filter})
             ORDER BY bm25(fts, 10, 8, 4, 4, 6, 3, 1) LIMIT ?"
        );
        let mut values: Vec<rusqlite::types::Value> = vec![expression.into()];
        for folder in scope {
            let prefix = folder_prefix(folder);
            values.push(prefix.clone().into());
            values.push(prefix.into());
        }
        values.push(if rules.case { -1 } else { limit as i64 }.into());
        let mut found = self.db.prepare_cached(&sql)?;
        let found = found.query_map(rusqlite::params_from_iter(values), |r| {
            let hit = Hit {
                path: PathBuf::from(r.get::<_, String>(0)?),
                pages: r.get(1)?,
                snippet: r.get(2)?,
                stamp: Stamp { mtime: r.get(3)?, size: r.get::<_, i64>(4)? as u64 },
            };
            Ok((!rules.case || same_case(&r.get::<_, String>(5)?, query, rules)).then_some(hit))
        })?;
        Ok(found.filter_map(Result::transpose).take(limit).collect::<Result<_, _>>()?)
    }

    /// Traduit la saisie en expression FTS5. Aucun caractère saisi n'est interprété comme
    /// opérateur.
    fn expression(&self, query: &str, rules: Rules) -> Result<String> {
        let words: Vec<&str> = split(query).collect();
        if words.is_empty() {
            return Ok(String::new());
        }
        let expression = if rules.phrase {
            format!("\"{}\"", words.join(" "))
        } else {
            let star = if rules.whole { "" } else { "*" };
            let mut all = Vec::new();
            for word in words {
                let mut either = vec![format!("\"{word}\"{star}")];
                if rules.near && !rules.case {
                    either.extend(self.neighbours(word)?.into_iter().map(|w| format!("\"{w}\"")));
                }
                all.push(format!("({})", either.join(" OR ")));
            }
            all.join(" AND ")
        };
        Ok(format!("{{{}}} : ({expression})", rules.columns().join(" ")))
    }

    /// Mots de l'index à une faute de celui-ci, ou à deux s'il est long.
    fn neighbours(&self, word: &str) -> Result<Vec<String>> {
        let word: Vec<char> = naming::fold(word).chars().collect();
        let limit = match word.len() {
            // Un autre montant n'est pas une faute de frappe.
            _ if word.iter().all(char::is_ascii_digit) => 0,
            0..=3 => 0,
            4..=7 => 1,
            _ => 2,
        };
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut terms = self.db.prepare_cached("SELECT term, doc FROM temp.vocabulary")?;
        let mut rows = terms.query([])?;
        let mut near = Vec::new();
        while let Some(row) = rows.next()? {
            let term = row.get_ref(0)?.as_str()?;
            // Le nombre d'octets suffit à écarter presque tout, sans rien calculer.
            if term.len() + limit < word.len() || term.len() > 4 * (word.len() + limit) {
                continue;
            }
            let letters: Vec<char> = term.chars().collect();
            let distance = if letters.len() > word.len() + limit { continue } else { distance(&word, &letters) };
            if (1..=limit).contains(&distance) {
                near.push((distance, -row.get::<_, i64>(1)?, term.to_owned()));
            }
        }
        near.sort();
        near.truncate(40);
        Ok(near.into_iter().map(|(.., term)| term).collect())
    }
}

fn item(db: &Connection, path: &Path, stamp: Stamp) -> Result<Option<i64>> {
    Ok(db
        .prepare_cached("SELECT id FROM item WHERE path=?1 AND mtime=?2 AND size=?3")?
        .query_row(params![path.to_string_lossy(), stamp.mtime, stamp.size as i64], |r| r.get(0))
        .optional()?)
}

fn forget(db: &Connection, id: i64) -> Result<()> {
    db.execute("DELETE FROM fts WHERE rowid=?1", [id])?;
    db.execute("DELETE FROM unread WHERE item=?1", [id])?;
    db.execute("DELETE FROM words WHERE item=?1", [id])?;
    db.execute("DELETE FROM due WHERE item=?1", [id])?;
    Ok(())
}

/// Garde l'échéance écrite dans un texte. La première trouvée dans un document compte.
fn remember_due(db: &Connection, id: i64, text: &str) -> Result<()> {
    if let Some(day) = naming::due(text) {
        db.execute("INSERT OR IGNORE INTO due VALUES(?1,?2,?3,?4)", params![id, day.year, day.month, day.day])?;
    }
    Ok(())
}

fn folder_prefix(folder: &Path) -> String {
    let mut prefix = folder.to_string_lossy().into_owned();
    if !prefix.ends_with(std::path::MAIN_SEPARATOR) {
        prefix.push(std::path::MAIN_SEPARATOR);
    }
    prefix
}

fn split(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty())
}

/// Les mots cherchés sont là avec les mêmes majuscules. Les accents ne comptent pas.
fn same_case(text: &str, query: &str, rules: Rules) -> bool {
    let (text, query) = (naming::unaccented(text), naming::unaccented(query));
    let (text, query): (Vec<&str>, Vec<&str>) = (split(&text).collect(), split(&query).collect());
    if rules.phrase {
        return text.windows(query.len()).any(|w| w == query);
    }
    query.iter().all(|q| text.iter().any(|t| if rules.whole { t == q } else { t.starts_with(q) }))
}

/// Lettres à ajouter, retirer, changer ou échanger avec leur voisine.
fn distance(a: &[char], b: &[char]) -> usize {
    let mut before = Vec::new();
    let mut last: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let mut best = (last[j - 1] + usize::from(a[i - 1] != b[j - 1])).min(last[j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(before[j - 2] + 1);
            }
            row.push(best);
        }
        before = std::mem::replace(&mut last, row);
    }
    last[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Kind;

    fn item(path: PathBuf, mtime: i64) -> Item {
        Item { name: name_of(&path), path, kind: Kind::Pdf, stamp: Stamp { mtime, size: 1 } }
    }

    fn setup() -> (tempfile::TempDir, Index, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let index = Index::open(&dir.path().join("index.db")).unwrap();
        let root = dir.path().join("docs");
        (dir, index, root)
    }

    fn record(body: &str) -> Record {
        Record { body: body.into(), pages: 1, ..Default::default() }
    }

    #[test]
    fn accents_prefixes_and_scope() {
        let (_dir, mut index, root) = setup();
        let a = root.join("a").join("impots.pdf");
        let b = root.join("ab").join("autre.pdf");
        index.put(&a, Stamp::default(), &record("Reçu de la taxe d'habitation été 2026")).unwrap();
        index.put(&b, Stamp::default(), &record("Recu de caisse")).unwrap();
        let phrase = Rules { phrase: true, ..Default::default() };
        let find = |q: &str, scope: &Path, m| {
            index
                .search(q, &[scope.to_path_buf()], m, 10)
                .unwrap()
                .into_iter()
                .map(|h| h.path)
                .collect::<Vec<_>>()
        };
        assert_eq!(find("recu habit", &root, Rules::default()), std::slice::from_ref(&a));
        assert_eq!(find("REÇU", &root, Rules::default()).len(), 2);
        // « ab » n'est pas dans « a ».
        assert_eq!(find("recu", &root.join("a"), Rules::default()), std::slice::from_ref(&a));
        assert_eq!(find("taxe d'habitation", &root, phrase), [a]);
        assert!(find("habitation taxe", &root, phrase).is_empty());
    }

    #[test]
    fn case_whole_words_neighbours_and_fields() {
        let (_dir, mut index, root) = setup();
        let texts = [("Orange.pdf", "Votre Électricité de mars, 120 euros"), ("fruit.pdf", "une orange et une électricienne, 130")];
        for (name, body) in texts {
            let record = Record { author: "Mairie".into(), ..record(body) };
            index.put(&root.join(name), Stamp::default(), &record).unwrap();
        }
        let find = |q: &str, rules| {
            let hits = index.search(q, std::slice::from_ref(&root), rules, 10).unwrap();
            let mut names: Vec<_> = hits.iter().map(|h| name_of(&h.path)).collect();
            names.sort();
            names.join(" ")
        };
        let all = Rules::default();
        assert_eq!(find("electric", all), "Orange.pdf fruit.pdf");
        assert_eq!(find("electric", Rules { whole: true, ..all }), "");
        assert_eq!(find("Electric", Rules { case: true, ..all }), "Orange.pdf");
        assert_eq!(find("de mars", Rules { case: true, phrase: true, ..all }), "Orange.pdf");
        assert_eq!(find("De mars", Rules { case: true, phrase: true, ..all }), "");
        assert_eq!(find("orange", Rules { fields: 1, ..all }), "Orange.pdf");
        assert_eq!(find("mairie", Rules { fields: 0b11, ..all }), "");
        assert_eq!(find("mairie", Rules { fields: 0b1000, ..all }), "Orange.pdf fruit.pdf");
        // Lettre oubliée, lettres échangées ; un nombre reste exact.
        let near = Rules { near: true, ..all };
        assert_eq!(find("eletricite", all), "");
        assert_eq!(find("eletricite", near), "Orange.pdf");
        assert_eq!(find("ornage", near), "Orange.pdf fruit.pdf");
        assert_eq!(find("1201", near), "");
    }

    #[test]
    fn dates_to_pay_are_kept_and_twins_are_grouped() {
        let (_dir, mut index, root) = setup();
        let long = "Facture d'électricité, à payer avant le 15 janvier 2027. ".repeat(6);
        let stamp = |size| Stamp { mtime: 1, size };
        index.put(&root.join("a.pdf"), stamp(10), &record(&long)).unwrap();
        index.put(&root.join("b.pdf"), stamp(12), &record(&long.replace("avant ", "avant\n"))).unwrap();
        index.put(&root.join("c.pdf"), stamp(10), &record("bonjour")).unwrap();
        let day = |year, month, day| Day { year, month, day };
        let scope = [root.clone()];
        let dues = |from, to| index.dues(&scope, from, to).unwrap().len();
        assert_eq!(dues(day(2027, 1, 1), day(2027, 1, 15)), 2);
        assert_eq!(dues(day(2027, 1, 16), day(2027, 2, 1)), 0);
        let alike = index.alike(&scope).unwrap();
        assert_eq!(alike.sizes, [[root.join("a.pdf"), root.join("c.pdf")]]);
        assert_eq!(alike.texts, [[root.join("a.pdf"), root.join("b.pdf")]]);
        // Un document qui change perd son ancienne échéance.
        index.put(&root.join("a.pdf"), stamp(11), &record("payé")).unwrap();
        assert_eq!(index.dues(&scope, day(2027, 1, 1), day(2027, 1, 15)).unwrap().len(), 1);
    }

    #[test]
    fn a_form_filled_again_is_recognised_among_other_letters() {
        let (_dir, mut index, root) = setup();
        let sheet = |who: &str, month: &str, days: &str| format!(
            "Adanev feuille de route salarié {who} mois de {month} nombre de kilomètres heure de début heure de fin \
             signature du salarié signature du responsable total des heures observations véhicule {days}"
        );
        let letter = |about: &str| format!("Monsieur Untel, 12 rue des Lilas 26000 Valence. Objet : {about}. Nous restons à votre disposition. Cordialement, service client");
        for (name, body) in [
            ("adanev 11 26.pdf", sheet("Untel", "novembre", "lundi Valence mardi Crest")),
            ("adanev 12 26.pdf", sheet("Untel", "décembre", "jeudi Romans vendredi Livron")),
            ("banque.pdf", letter("votre demande de financement est acceptée, le contrat de prêt suit")),
            ("assurance.pdf", letter("résiliation du contrat habitation et remboursement de la cotisation")),
            ("mutuelle.pdf", letter("remboursement de vos soins, relevé de prestations du mois")),
        ] {
            index.put(&root.join(name), Stamp::default(), &record(&body)).unwrap();
        }
        let scope = [root.clone()];
        let names = |text: &str| -> Vec<String> {
            index.same_kind(text, &scope).unwrap().iter().map(|(path, _)| name_of(path)).collect()
        };
        let mut found = names(&sheet("Untel", "janvier", "samedi Montélimar dimanche Die"));
        found.sort();
        assert_eq!(found, ["adanev 11 26.pdf", "adanev 12 26.pdf"]);
        // Même adresse et mêmes politesses, mais un autre sujet.
        assert!(names(&letter("travaux de la toiture, devis du couvreur et date du chantier")).is_empty());
        assert!(names("Untel Valence").is_empty());
        assert!(index.same_kind(&sheet("Untel", "mai", ""), &[root.join("ailleurs")]).unwrap().is_empty());
    }

    #[test]
    fn scanned_pages_become_searchable() {
        let (_dir, mut index, root) = setup();
        let (path, stamp) = (root.join("scan.pdf"), Stamp { mtime: 5, size: 9 });
        let scan = Record { pages: 2, scans: vec![1], ..record("page une") };
        index.put(&path, stamp, &scan).unwrap();
        let [page] = &index.unread().unwrap()[..] else { panic!() };
        let words = [Word { text: "Électricité".into(), area: [0.1, 0.1, 0.4, 0.2], line: 0 }];
        // Une lecture faite sur l'ancienne version du fichier est ignorée.
        index.read(&Unread { stamp: Stamp { mtime: 4, size: 9 }, ..page.clone() }, &words).unwrap();
        assert_eq!(index.unread().unwrap().len(), 1);
        index.read(page, &words).unwrap();
        assert!(index.unread().unwrap().is_empty());
        assert_eq!(index.words(&path, stamp, 1).unwrap(), words);
        for q in ["electricite", "une"] {
            assert_eq!(index.search(q, std::slice::from_ref(&root), Rules::default(), 10).unwrap().len(), 1, "{q}");
        }
        index.sync(&root, &[], true).unwrap();
        index.put(&path, stamp, &record("")).unwrap();
        assert!(index.words(&path, stamp, 1).unwrap().is_empty());
    }

    #[test]
    fn operators_are_plain_text() {
        let (_dir, mut index, root) = setup();
        index.put(&root.join("x.pdf"), Stamp::default(), &record("a NOT b")).unwrap();
        for q in ["\"", "NOT", "a* OR (", "body:x", "--", "'"] {
            index.search(q, std::slice::from_ref(&root), Rules::default(), 10).unwrap();
            index.search(q, std::slice::from_ref(&root), Rules { phrase: true, ..Default::default() }, 10).unwrap();
        }
    }

    #[test]
    fn sync_reports_changes_and_purges_only_when_complete() {
        let (_dir, mut index, root) = setup();
        let (a, b) = (root.join("a.pdf"), root.join("b.pdf"));
        for p in [&a, &b] {
            index.put(p, Stamp { mtime: 1, size: 1 }, &record("mot")).unwrap();
        }
        let now = [item(a.clone(), 2)];
        assert_eq!(index.sync(&root, &now, false).unwrap().len(), 1);
        assert_eq!(index.len().unwrap(), 2);
        index.sync(&root, &now, true).unwrap();
        assert_eq!(index.len().unwrap(), 1);
    }
}
