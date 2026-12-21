//! Index plein texte (SQLite FTS5), insensible à la casse et aux accents.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use rusqlite::{Connection, params};

use crate::library::{Item, Stamp, name_of};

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
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub path: PathBuf,
    pub stamp: Stamp,
    pub pages: u32,
    /// Extrait autour du texte trouvé. Le passage trouvé est entre `\u{1}` et `\u{2}`.
    pub snippet: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Matching {
    /// Tous les mots, dans n'importe quel ordre, à partir de leur début.
    #[default]
    Words,
    /// La phrase telle quelle.
    Phrase,
}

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
                tokenize=\"unicode61 remove_diacritics 2\", prefix='2 3');",
        )?;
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
        tx.execute("DELETE FROM fts WHERE rowid=?1", [id])?;
        tx.execute(
            "INSERT INTO fts(rowid,name,title,author,subject,keywords,notes,body)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![id, name_of(path), r.title, r.author, r.subject, r.keywords, r.notes, r.body],
        )?;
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
                tx.execute("DELETE FROM fts WHERE rowid=?1", [id])?;
                tx.execute("DELETE FROM item WHERE id=?1", [id])?;
            }
            tx.commit()?;
        }
        Ok(stale)
    }

    pub fn len(&self) -> Result<usize> {
        Ok(self.db.query_row("SELECT count(*) FROM item", [], |r| r.get::<_, i64>(0))? as usize)
    }

    pub fn is_empty(&self) -> Result<bool> {
        Ok(self.len()? == 0)
    }

    /// Cherche dans les dossiers donnés et leurs sous-dossiers ; les plus pertinents d'abord.
    pub fn search(&self, query: &str, scope: &[PathBuf], matching: Matching, limit: usize) -> Result<Vec<Hit>> {
        let expression = fts_expression(query, matching);
        if expression.is_empty() || scope.is_empty() {
            return Ok(Vec::new());
        }
        let filter = vec!["substr(item.path,1,length(?))=?"; scope.len()].join(" OR ");
        let sql = format!(
            "SELECT item.path, item.pages, snippet(fts, -1, char(1), char(2), '…', 16),
                    item.mtime, item.size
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
        values.push((limit as i64).into());
        let hits = self
            .db
            .prepare_cached(&sql)?
            .query_map(rusqlite::params_from_iter(values), |r| {
                Ok(Hit {
                    path: PathBuf::from(r.get::<_, String>(0)?),
                    pages: r.get(1)?,
                    snippet: r.get(2)?,
                    stamp: Stamp { mtime: r.get(3)?, size: r.get::<_, i64>(4)? as u64 },
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(hits)
    }
}

fn folder_prefix(folder: &Path) -> String {
    let mut prefix = folder.to_string_lossy().into_owned();
    if !prefix.ends_with(std::path::MAIN_SEPARATOR) {
        prefix.push(std::path::MAIN_SEPARATOR);
    }
    prefix
}

/// Traduit la saisie en expression FTS5. Aucun caractère saisi n'est interprété comme opérateur.
fn fts_expression(query: &str, matching: Matching) -> String {
    let words: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect();
    match matching {
        Matching::Words => words.iter().map(|w| format!("\"{w}\"*")).collect::<Vec<_>>().join(" "),
        Matching::Phrase if words.is_empty() => String::new(),
        Matching::Phrase => format!("\"{}\"", words.join(" ")),
    }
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
        let find = |q: &str, scope: &Path, m| {
            index
                .search(q, &[scope.to_path_buf()], m, 10)
                .unwrap()
                .into_iter()
                .map(|h| h.path)
                .collect::<Vec<_>>()
        };
        assert_eq!(find("recu habit", &root, Matching::Words), std::slice::from_ref(&a));
        assert_eq!(find("REÇU", &root, Matching::Words).len(), 2);
        // « ab » n'est pas dans « a ».
        assert_eq!(find("recu", &root.join("a"), Matching::Words), std::slice::from_ref(&a));
        assert_eq!(find("taxe d'habitation", &root, Matching::Phrase), [a]);
        assert!(find("habitation taxe", &root, Matching::Phrase).is_empty());
    }

    #[test]
    fn operators_are_plain_text() {
        let (_dir, mut index, root) = setup();
        index.put(&root.join("x.pdf"), Stamp::default(), &record("a NOT b")).unwrap();
        for q in ["\"", "NOT", "a* OR (", "body:x", "--", "'"] {
            index.search(q, std::slice::from_ref(&root), Matching::Words, 10).unwrap();
            index.search(q, std::slice::from_ref(&root), Matching::Phrase, 10).unwrap();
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
