//! La bibliothèque est faite de vrais dossiers : rien n'est enfermé dans une base.
//! Chaque opération qui modifie des fichiers passe par [`History`] et peut être annulée.

use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Pdf,
    Image,
    /// Tout autre document : affiché, et ouvert par son programme.
    Other,
}

impl Kind {
    pub fn of(path: &Path) -> Self {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        match ext.as_str() {
            "pdf" => Self::Pdf,
            "jpg" | "jpeg" | "jfif" | "png" | "tif" | "tiff" | "bmp" | "gif" | "webp" => Self::Image,
            _ => Self::Other,
        }
    }

    pub fn viewable(self) -> bool {
        self != Self::Other
    }
}

/// Identifie une version d'un fichier : change dès que le contenu change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Stamp {
    pub mtime: i64,
    pub size: u64,
}

impl Stamp {
    pub fn of(path: &Path) -> std::io::Result<Self> {
        Ok(Self::from_meta(&fs::metadata(path)?))
    }

    fn from_meta(meta: &fs::Metadata) -> Self {
        let mtime = meta
            .modified()
            .unwrap_or(UNIX_EPOCH)
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as i64)
            .unwrap_or(0);
        Self { mtime, size: meta.len() }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub path: PathBuf,
    /// Nom sans extension.
    pub name: String,
    pub kind: Kind,
    pub stamp: Stamp,
}

impl Item {
    fn new(path: PathBuf, meta: &fs::Metadata) -> Self {
        Self {
            name: path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            kind: Kind::of(&path),
            stamp: Stamp::from_meta(meta),
            path,
        }
    }
}

fn hidden(name: &str) -> bool {
    name.starts_with('.')
        || name.starts_with("~$")
        || name.eq_ignore_ascii_case("desktop.ini")
        || name.eq_ignore_ascii_case("thumbs.db")
        // Fichiers de service de PaperPort : couleur, position des vignettes, cache.
        || ["maxdesk.ini", "maxdesk.ini2", "pp11thumbs.ptn", "pp11thumbs.ptn2"]
            .iter()
            .any(|service| name.eq_ignore_ascii_case(service))
}

/// Caché ou réservé à Windows : l'Explorateur ne le montre pas non plus.
#[cfg(windows)]
fn concealed(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    meta.file_attributes() & (HIDDEN | SYSTEM) != 0
}

#[cfg(not(windows))]
fn concealed(_: &fs::Metadata) -> bool {
    false
}

/// Fichier resté dans un espace en ligne : le lire le téléchargerait.
#[cfg(windows)]
fn online_only(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x4_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    meta.file_attributes() & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
}

#[cfg(not(windows))]
fn online_only(_: &fs::Metadata) -> bool {
    false
}

/// Lire ce fichier ne télécharge rien.
/// Empreinte du contenu d'un fichier.
pub fn fingerprint(path: &Path) -> io::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    let mut file = io::BufReader::with_capacity(1 << 16, fs::File::open(path)?);
    loop {
        let bytes = file.fill_buf()?;
        if bytes.is_empty() {
            break;
        }
        hash.update(bytes);
        let read = bytes.len();
        file.consume(read);
    }
    Ok(hash.finalize().into())
}

pub fn on_disk(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| !online_only(&meta))
}

/// Couleur que PaperPort a donnée à un dossier, gardée dans un fichier caché du dossier.
pub fn paperport_color(folder: &Path) -> Option<[u8; 3]> {
    let bytes = fs::read(folder.join("MaxDesk.ini")).ok().filter(|b| b.len() < 4096)?;
    let text = match bytes.strip_prefix(&[0xFF, 0xFE]) {
        Some(wide) => {
            let units: Vec<u16> = wide.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            String::from_utf16_lossy(&units)
        }
        None => String::from_utf8_lossy(&bytes).into_owned(),
    };
    let value = text.lines().find_map(|line| line.trim().strip_prefix("Color=0x"))?;
    // Ordre de Windows : bleu, vert, rouge.
    let [_, b, g, r] = u32::from_str_radix(value.trim(), 16).ok()?.to_be_bytes();
    Some([r, g, b])
}

/// Fichiers d'un dossier, sans descendre dans les sous-dossiers.
pub fn list_items(folder: &Path) -> Result<Vec<Item>> {
    list(folder, |_| true)
}

fn list(folder: &Path, keep: impl Fn(&fs::Metadata) -> bool) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    for entry in fs::read_dir(folder).with_context(|| format!("lecture de {}", folder.display()))? {
        let Ok(entry) = entry else { continue };
        if hidden(&entry.file_name().to_string_lossy()) {
            continue;
        }
        // Sous Windows, ces métadonnées viennent de l'énumération : aucun accès disque de plus.
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_file() && !concealed(&meta) && keep(&meta) {
            items.push(Item::new(entry.path(), &meta));
        }
    }
    Ok(items)
}

pub fn list_folders(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut folders: Vec<_> = entries
        .flatten()
        .filter(|e| !hidden(&e.file_name().to_string_lossy()))
        .filter(|e| e.metadata().is_ok_and(|m| m.is_dir() && !concealed(&m)))
        .map(|e| e.path())
        .collect();
    folders.sort_by_cached_key(|p| sort_key(&name_of(p)));
    folders
}

/// Tous les fichiers d'une arborescence, sauf ceux restés en ligne. Les liens ne sont pas suivis.
/// Renvoie `false` si un dossier n'a pas pu être lu : la liste est alors partielle.
pub fn walk(root: &Path) -> (Vec<Item>, bool) {
    let (mut items, mut complete) = (Vec::new(), true);
    let mut stack = vec![root.to_path_buf()];
    while let Some(folder) = stack.pop() {
        match list(&folder, |meta| !online_only(meta)) {
            Ok(found) => items.extend(found),
            Err(_) => complete = false,
        }
        stack.extend(list_folders(&folder));
    }
    (items, complete)
}

pub fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Clé de tri naturelle : « page 2 » avant « page 10 », sans tenir compte de la casse.
pub fn sort_key(name: &str) -> String {
    let mut key = String::with_capacity(name.len() + 8);
    let mut digits = String::new();
    let flush = |digits: &mut String, key: &mut String| {
        if !digits.is_empty() {
            let trimmed = digits.trim_start_matches('0');
            key.push_str(&format!("{trimmed:0>12}"));
            digits.clear();
        }
    };
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_digit() {
            digits.push(c);
        } else {
            flush(&mut digits, &mut key);
            key.push(c);
        }
    }
    flush(&mut digits, &mut key);
    key
}

/// Refuse les noms que Windows n'accepte pas, quel que soit le système.
pub fn check_name(name: &str) -> Result<()> {
    let base = name.split('.').next().unwrap_or_default().trim();
    let reserved = ["CON", "PRN", "AUX", "NUL"]
        .iter()
        .any(|r| base.eq_ignore_ascii_case(r))
        || (base.len() == 4
            && base.is_char_boundary(3)
            && (base[..3].eq_ignore_ascii_case("COM") || base[..3].eq_ignore_ascii_case("LPT"))
            && base.ends_with(|c: char| c.is_ascii_digit()));
    if name.trim().is_empty() {
        bail!("Le nom est vide.");
    }
    if reserved || name.ends_with(['.', ' ']) {
        bail!("Windows n'accepte pas ce nom.");
    }
    if name.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*']) || name.contains(char::is_control) {
        bail!("Un nom ne peut pas contenir < > : \" / \\ | ? *");
    }
    Ok(())
}

/// Premier chemin libre : « nom.pdf », « nom (2).pdf », etc.
pub fn free_path(folder: &Path, stem: &str, ext: &str) -> PathBuf {
    let make = |n: usize| {
        let mut name = if n == 1 { stem.to_owned() } else { format!("{stem} ({n})") };
        if !ext.is_empty() {
            name.push('.');
            name.push_str(ext);
        }
        folder.join(name)
    };
    (1..).map(make).find(|p| p.symlink_metadata().is_err()).unwrap()
}

fn free_path_like(folder: &Path, source: &Path) -> PathBuf {
    let part = |s: Option<&std::ffi::OsStr>| s.map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    free_path(folder, &part(source.file_stem()), &part(source.extension()))
}

/// Écrit à côté puis renomme : une coupure ne laisse jamais un fichier à moitié écrit.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let folder = path.parent().context("chemin sans dossier")?;
    let temp = folder.join(format!(
        ".liasse-{}-{:x}.tmp",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    ));
    let result = (|| -> Result<()> {
        let mut file = fs::File::create_new(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.with_context(|| format!("écriture de {}", path.display()))
}

/// Un fichier rétabli retrouve sa date : c'est la même version, pour les vignettes et l'index.
fn copy_date(from: &Path, to: &Path) {
    if let Ok(date) = fs::metadata(from).and_then(|m| m.modified())
        && let Ok(file) = fs::File::options().write(true).open(to)
    {
        let _ = file.set_modified(date);
    }
}

fn move_file(from: &Path, to: &Path) -> Result<()> {
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    // Autre volume : copier, puis supprimer l'original seulement si la copie est entière.
    if from.is_dir() {
        copy_tree(from, to)?;
        return fs::remove_dir_all(from).with_context(|| format!("suppression de {}", from.display()));
    }
    fs::copy(from, to).with_context(|| format!("copie vers {}", to.display()))?;
    fs::remove_file(from).with_context(|| format!("suppression de {}", from.display()))
}

/// Copie un dossier et tout ce qu'il contient. Une copie incomplète est retirée.
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    fn copy(from: &Path, to: &Path) -> Result<()> {
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            let target = to.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                copy(&entry.path(), &target)?;
            } else {
                fs::copy(entry.path(), target).with_context(|| format!("copie de {}", entry.path().display()))?;
            }
        }
        Ok(())
    }
    if to.starts_with(from) {
        bail!("Un dossier ne peut pas être copié dans lui-même.");
    }
    copy(from, to).inspect_err(|_| {
        let _ = fs::remove_dir_all(to);
    })
}

enum Undo {
    /// Remettre la sauvegarde à cet emplacement.
    Restore { path: PathBuf, backup: PathBuf },
    /// Le fichier a été créé par l'opération, avec cette empreinte.
    Remove { path: PathBuf, stamp: Stamp },
    RemoveFolder(PathBuf),
    CreateFolder(PathBuf),
    /// Dossier copié en entier par l'opération.
    RemoveTree(PathBuf),
    MoveBack { from: PathBuf, to: PathBuf },
}

struct Entry {
    label: String,
    steps: Vec<Undo>,
}

/// Opérations sur les fichiers, avec annulation.
pub struct History {
    backups: PathBuf,
    entries: Vec<Entry>,
    undone: Vec<Entry>,
    counter: u64,
    use_trash: bool,
}

const MAX_ENTRIES: usize = 50;

impl History {
    /// `backups` ne contient que des sauvegardes de cette session : il est vidé au départ.
    pub fn new(backups: PathBuf) -> Result<Self> {
        if backups.exists() {
            let _ = fs::remove_dir_all(&backups);
        }
        fs::create_dir_all(&backups)?;
        Ok(Self { backups, entries: Vec::new(), undone: Vec::new(), counter: 0, use_trash: true })
    }

    /// Supprime sans corbeille. Pour les tests et les systèmes qui n'en ont pas.
    pub fn without_trash(mut self) -> Self {
        self.use_trash = false;
        self
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.entries.last().map(|e| e.label.as_str())
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.undone.last().map(|e| e.label.as_str())
    }

    fn push(&mut self, label: impl Into<String>, steps: Vec<Undo>) {
        if steps.is_empty() {
            return;
        }
        self.drop_undone();
        self.entries.push(Entry { label: label.into(), steps });
        if self.entries.len() > MAX_ENTRIES {
            for step in self.entries.remove(0).steps {
                if let Undo::Restore { backup, .. } = step {
                    let _ = fs::remove_file(backup);
                }
            }
        }
    }

    /// Une nouvelle opération rend impossible de refaire celles qui étaient annulées.
    fn drop_undone(&mut self) {
        for step in std::mem::take(&mut self.undone).into_iter().flat_map(|e| e.steps) {
            if let Undo::Restore { backup, .. } = step {
                let _ = fs::remove_file(backup);
            }
        }
    }

    fn backup(&mut self, path: &Path) -> Result<Undo> {
        self.counter += 1;
        let backup = self.backups.join(format!("{:06}", self.counter));
        fs::copy(path, &backup).with_context(|| format!("sauvegarde de {}", path.display()))?;
        copy_date(path, &backup);
        Ok(Undo::Restore { path: path.to_path_buf(), backup })
    }

    fn discard(&self, path: &Path) -> Result<()> {
        if self.use_trash {
            trash::delete(path).with_context(|| format!("mise à la corbeille de {}", path.display()))
        } else {
            fs::remove_file(path).with_context(|| format!("suppression de {}", path.display()))
        }
    }

    /// Sauvegarde puis met à la corbeille, en un seul appel au système : sous Windows, chaque
    /// appel à la corbeille coûte bien plus que les fichiers qu'il contient.
    fn discard_all(&mut self, paths: &[PathBuf], steps: &mut Vec<Undo>) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let first = steps.len();
        for path in paths {
            steps.push(self.backup(path)?);
        }
        let result = if self.use_trash {
            trash::delete_all(paths).context("mise à la corbeille")
        } else {
            paths.iter().try_for_each(|path| self.discard(path))
        };
        if result.is_err() {
            // Ce qui n'a pas été supprimé n'a pas à être rétabli.
            let kept = steps.split_off(first);
            steps.extend(kept.into_iter().filter(|s| matches!(s, Undo::Restore { path, .. } if !path.exists())));
        }
        result
    }

    /// Annule la dernière opération et renvoie son nom.
    pub fn undo(&mut self) -> Result<Option<String>> {
        let Some(entry) = self.entries.pop() else { return Ok(None) };
        let label = entry.label.clone();
        let back = self.revert(entry)?;
        self.undone.push(back);
        Ok(Some(label))
    }

    /// Refait la dernière opération annulée.
    pub fn redo(&mut self) -> Result<Option<String>> {
        let Some(entry) = self.undone.pop() else { return Ok(None) };
        let label = entry.label.clone();
        let back = self.revert(entry)?;
        self.entries.push(back);
        Ok(Some(label))
    }

    /// Défait chaque étape, de la dernière à la première. Rend de quoi faire l'inverse.
    fn revert(&mut self, entry: Entry) -> Result<Entry> {
        let mut steps = Vec::new();
        for step in entry.steps.into_iter().rev() {
            match step {
                Undo::Restore { path, backup } => {
                    let present = if path.exists() { Some(self.backup(&path)?) } else { None };
                    write_atomic(&path, &fs::read(&backup)?)?;
                    copy_date(&backup, &path);
                    let _ = fs::remove_file(backup);
                    steps.push(match present {
                        Some(present) => present,
                        None => Undo::Remove { stamp: Stamp::of(&path)?, path },
                    });
                }
                Undo::Remove { path, stamp } => {
                    // Modifié depuis par un autre programme : on n'y touche pas.
                    if Stamp::of(&path).is_ok_and(|now| now == stamp) {
                        let backup = self.backup(&path)?;
                        self.discard(&path)?;
                        steps.push(backup);
                    }
                }
                Undo::RemoveFolder(path) => {
                    // Échoue si le dossier n'est plus vide, et c'est voulu.
                    if fs::remove_dir(&path).is_ok() {
                        steps.push(Undo::CreateFolder(path));
                    }
                }
                Undo::CreateFolder(path) => {
                    fs::create_dir(&path)?;
                    steps.push(Undo::RemoveFolder(path));
                }
                Undo::RemoveTree(path) => {
                    if self.use_trash { trash::delete(&path)? } else { fs::remove_dir_all(&path)? }
                }
                Undo::MoveBack { from, to } => {
                    if to.symlink_metadata().is_ok() {
                        bail!("« {} » existe de nouveau : annulation impossible.", name_of(&to));
                    }
                    move_file(&from, &to)?;
                    steps.push(Undo::MoveBack { from: to, to: from });
                }
            }
        }
        Ok(Entry { label: entry.label, steps })
    }

    pub fn create_folder(&mut self, parent: &Path, name: &str) -> Result<PathBuf> {
        check_name(name)?;
        let path = parent.join(name);
        if path.symlink_metadata().is_ok() {
            bail!("« {name} » existe déjà.");
        }
        fs::create_dir(&path)?;
        self.push(format!("Créer « {name} »"), vec![Undo::RemoveFolder(path.clone())]);
        Ok(path)
    }

    /// Renomme un fichier (l'extension est conservée) ou un dossier.
    pub fn rename(&mut self, path: &Path, name: &str) -> Result<PathBuf> {
        check_name(name)?;
        let mut file_name = name.to_owned();
        if path.is_file()
            && let Some(ext) = path.extension()
        {
            file_name.push('.');
            file_name.push_str(&ext.to_string_lossy());
        }
        let target = path.with_file_name(&file_name);
        if target == path {
            return Ok(target);
        }
        let only_case = name_of(path).to_lowercase() == file_name.to_lowercase();
        if target.symlink_metadata().is_ok() && !only_case {
            bail!("« {file_name} » existe déjà.");
        }
        fs::rename(path, &target)?;
        self.push(
            format!("Renommer « {} »", name_of(path)),
            vec![Undo::MoveBack { from: target.clone(), to: path.to_path_buf() }],
        );
        Ok(target)
    }

    pub fn move_to(&mut self, paths: &[PathBuf], folder: &Path) -> Result<Vec<PathBuf>> {
        let (mut steps, mut targets, mut failure) = (Vec::new(), Vec::new(), None);
        for path in paths {
            if path.parent() == Some(folder) {
                continue;
            }
            if folder.starts_with(path) {
                failure = Some(anyhow::anyhow!("Un dossier ne peut pas être déplacé dans lui-même."));
                break;
            }
            let target = free_path_like(folder, path);
            if let Err(e) = move_file(path, &target) {
                failure = Some(e);
                break;
            }
            steps.push(Undo::MoveBack { from: target.clone(), to: path.clone() });
            targets.push(target);
        }
        self.push(plural("Déplacer", steps.len()), steps);
        failure.map_or(Ok(targets), Err)
    }

    /// Copie des fichiers venus d'ailleurs ; les originaux ne bougent pas.
    pub fn import(&mut self, paths: &[PathBuf], folder: &Path) -> Result<Vec<PathBuf>> {
        self.import_with(paths, folder, |_| None, |name| name.to_owned())
    }

    /// `prepare` donne le contenu à écrire quand il diffère de l'original, et `rename` le nom,
    /// sans extension, de chaque fichier.
    pub fn import_with(
        &mut self,
        paths: &[PathBuf],
        folder: &Path,
        prepare: impl Fn(&Path) -> Option<Vec<u8>>,
        rename: impl Fn(&str) -> String,
    ) -> Result<Vec<PathBuf>> {
        let (mut steps, mut targets, mut failure) = (Vec::new(), Vec::new(), None);
        for path in paths {
            let target = if path.is_dir() {
                free_path_like(folder, path)
            } else {
                let part = |s: Option<&std::ffi::OsStr>| s.unwrap_or_default().to_string_lossy().into_owned();
                free_path(folder, &rename(&part(path.file_stem())), &part(path.extension()))
            };
            if path.is_dir() {
                if let Err(e) = copy_tree(path, &target) {
                    failure = Some(e);
                    break;
                }
                steps.push(Undo::RemoveTree(target.clone()));
                targets.push(target);
                continue;
            }
            let copied = match prepare(path) {
                Some(bytes) => write_atomic(&target, &bytes),
                None => fs::copy(path, &target).map(drop).map_err(Into::into),
            };
            if let Err(e) = copied {
                failure = Some(e.context(format!("copie de {}", path.display())));
                break;
            }
            steps.push(Undo::Remove { stamp: Stamp::of(&target)?, path: target.clone() });
            targets.push(target);
        }
        self.push(plural("Importer", steps.len()), steps);
        failure.map_or(Ok(targets), Err)
    }

    pub fn delete(&mut self, paths: &[PathBuf]) -> Result<()> {
        let mut steps = Vec::new();
        let result = self.discard_all(paths, &mut steps);
        self.push(plural("Supprimer", steps.len()), steps);
        result
    }

    /// Met un dossier entier à la corbeille. Il se retrouve par la corbeille de Windows, pas
    /// par « Annuler » : le garder ici en double pourrait remplir le disque.
    pub fn delete_folder(&mut self, path: &Path) -> Result<()> {
        if self.use_trash {
            trash::delete(path).with_context(|| format!("mise à la corbeille de {}", path.display()))
        } else {
            Ok(fs::remove_dir_all(path)?)
        }
    }

    /// Écrit des fichiers à ces emplacements, choisis par la personne.
    pub fn write(&mut self, label: &str, files: &[(PathBuf, Vec<u8>)]) -> Result<()> {
        let mut steps = Vec::new();
        let result = files.iter().try_for_each(|(path, bytes)| {
            let old = if path.exists() { Some(self.backup(path)?) } else { None };
            write_atomic(path, bytes)?;
            steps.push(match old {
                Some(old) => old,
                None => Undo::Remove { path: path.clone(), stamp: Stamp::of(path)? },
            });
            Ok(())
        });
        self.push(label, steps);
        result
    }

    /// Remplace le contenu d'un fichier.
    pub fn replace(&mut self, label: &str, path: &Path, bytes: &[u8]) -> Result<()> {
        self.change(label, Change { replace: Some((path, bytes)), ..Default::default() }).map(drop)
    }

    /// Remplace le contenu de plusieurs fichiers, en une seule opération à annuler.
    pub fn replace_all(&mut self, label: &str, files: &[(&Path, Vec<u8>)]) -> Result<()> {
        let mut steps = Vec::new();
        let result = files.iter().try_for_each(|(path, bytes)| {
            let undo = self.backup(path)?;
            write_atomic(path, bytes)?;
            steps.push(undo);
            Ok(())
        });
        self.push(label, steps);
        result
    }

    /// Écrit tout d'abord, puis met à la corbeille ce qui a été remplacé : si une écriture
    /// échoue, rien n'a été supprimé. Renvoie les fichiers créés.
    pub fn change(&mut self, label: &str, change: Change) -> Result<Vec<PathBuf>> {
        let (mut steps, mut created) = (Vec::new(), Vec::new());
        let result = (|| -> Result<()> {
            if let Some((path, bytes)) = change.replace {
                let undo = self.backup(path)?;
                write_atomic(path, bytes)?;
                steps.push(undo);
            }
            if let Some(folder) = change.new_folder.filter(|f| !f.exists()) {
                fs::create_dir(folder).with_context(|| format!("création de {}", folder.display()))?;
                steps.push(Undo::RemoveFolder(folder.to_path_buf()));
            }
            for file in change.create {
                let target = free_path(file.folder, &file.stem, "pdf");
                write_atomic(&target, &file.bytes)?;
                steps.push(Undo::Remove { stamp: Stamp::of(&target)?, path: target.clone() });
                created.push(target);
            }
            self.discard_all(change.discard, &mut steps)
        })();
        self.push(label, steps);
        result.map(|()| created)
    }
}

/// PDF à créer, sous un nom libre.
pub struct NewFile<'a> {
    pub folder: &'a Path,
    pub stem: String,
    pub bytes: Vec<u8>,
}

#[derive(Default)]
pub struct Change<'a> {
    /// Dossier à créer d'abord, s'il manque.
    pub new_folder: Option<&'a Path>,
    pub replace: Option<(&'a Path, &'a [u8])>,
    pub create: Vec<NewFile<'a>>,
    pub discard: &'a [PathBuf],
}

fn plural(verb: &str, n: usize) -> String {
    format!("{verb} {n} élément{}", if n > 1 { "s" } else { "" })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, History) {
        let dir = tempfile::tempdir().unwrap();
        let history = History::new(dir.path().join("undo")).unwrap().without_trash();
        (dir, history)
    }

    #[test]
    fn natural_order() {
        let mut names = ["Page 10", "page 2", "Page 1", "annexe"];
        names.sort_by_cached_key(|n| sort_key(n));
        assert_eq!(names, ["annexe", "Page 1", "page 2", "Page 10"]);
    }

    #[test]
    fn windows_names() {
        for bad in ["", " ", "a/b", "a:b", "con", "COM1", "nul.txt", "fin.", "a\u{7}"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        for good in ["Reçu été 2026", "console", "COMx", "aéé1"] {
            assert!(check_name(good).is_ok(), "{good:?}");
        }
    }

    #[test]
    fn delete_and_undo_restores_content() {
        let (dir, mut h) = setup();
        let file = dir.path().join("a.pdf");
        fs::write(&file, b"contenu").unwrap();
        h.delete(std::slice::from_ref(&file)).unwrap();
        assert!(!file.exists());
        assert_eq!(h.undo().unwrap().unwrap(), "Supprimer 1 élément");
        assert_eq!(fs::read(&file).unwrap(), b"contenu");
        assert!(h.undo().unwrap().is_none());
    }

    #[test]
    fn import_never_overwrites() {
        let (dir, mut h) = setup();
        let (from, to) = (dir.path().join("src"), dir.path().join("dst"));
        fs::create_dir_all(&from).unwrap();
        fs::create_dir_all(&to).unwrap();
        fs::write(from.join("a.pdf"), b"neuf").unwrap();
        fs::write(to.join("a.pdf"), b"ancien").unwrap();
        let made = h.import(&[from.join("a.pdf")], &to).unwrap();
        assert_eq!(made, [to.join("a (2).pdf")]);
        assert_eq!(fs::read(to.join("a.pdf")).unwrap(), b"ancien");
        h.undo().unwrap();
        assert!(!made[0].exists() && from.join("a.pdf").exists());
    }

    #[test]
    fn undo_of_a_creation_keeps_a_file_edited_since() {
        let (dir, mut h) = setup();
        let source = dir.path().join("a.txt");
        fs::write(&source, b"1").unwrap();
        let to = dir.path().join("dst");
        fs::create_dir(&to).unwrap();
        let made = h.import(&[source], &to).unwrap();
        fs::write(&made[0], b"travail de l'utilisateur").unwrap();
        h.undo().unwrap();
        assert!(made[0].exists());
    }

    #[test]
    fn a_failed_write_deletes_nothing() {
        let (dir, mut h) = setup();
        let file = dir.path().join("a.pdf");
        fs::write(&file, b"x").unwrap();
        let missing = dir.path().join("absent");
        let create = vec![NewFile { folder: &missing, stem: "b".into(), bytes: vec![1] }];
        let discard = std::slice::from_ref(&file);
        assert!(h.change("Séparer", Change { create, discard, ..Default::default() }).is_err());
        assert!(file.exists());
    }

    #[test]
    fn move_and_rename_can_be_undone() {
        let (dir, mut h) = setup();
        let file = dir.path().join("a.pdf");
        fs::write(&file, b"x").unwrap();
        let folder = h.create_folder(dir.path(), "Reçus").unwrap();
        let moved = h.move_to(std::slice::from_ref(&file), &folder).unwrap();
        let renamed = h.rename(&moved[0], "b").unwrap();
        assert_eq!(renamed, folder.join("b.pdf"));
        for _ in 0..3 {
            h.undo().unwrap();
        }
        assert!(file.exists() && !folder.exists());
    }

    #[test]
    fn folder_colors_are_read_from_paperport() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(paperport_color(dir.path()), None);
        let text = "\u{FEFF}\r\n[Folder]\r\nColor=0x0096ffc8";
        let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        fs::write(dir.path().join("MaxDesk.ini"), bytes).unwrap();
        assert_eq!(paperport_color(dir.path()), Some([200, 255, 150]));
        // Ses fichiers de service ne sont pas des documents.
        assert!(list_items(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn what_was_undone_can_be_done_again() {
        let (dir, mut history) = setup();
        let (a, sub) = (dir.path().join("a.pdf"), dir.path().join("sous"));
        fs::write(&a, "1").unwrap();
        history.replace("Tourner", &a, b"2").unwrap();
        history.create_folder(dir.path(), "sous").unwrap();
        let moved = history.move_to(std::slice::from_ref(&a), &sub).unwrap().remove(0);
        history.delete(std::slice::from_ref(&moved)).unwrap();
        for _ in 0..2 {
            for _ in 0..4 {
                history.undo().unwrap().unwrap();
            }
            assert_eq!((fs::read_to_string(&a).unwrap().as_str(), sub.exists()), ("1", false));
            assert_eq!(history.redo_label(), Some("Tourner"));
            for _ in 0..3 {
                history.redo().unwrap().unwrap();
            }
            assert_eq!(fs::read_to_string(&moved).unwrap(), "2");
            history.redo().unwrap().unwrap();
            assert!(!moved.exists() && history.redo().unwrap().is_none());
        }
        history.undo().unwrap();
        history.replace("Tourner", &moved, b"3").unwrap();
        assert_eq!(history.redo_label(), None);
    }

    #[test]
    fn whole_folders_are_copied_and_moved() {
        let (dir, mut history) = setup();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        fs::create_dir_all(a.join("profond")).unwrap();
        fs::create_dir(&b).unwrap();
        fs::write(a.join("profond/x.pdf"), "x").unwrap();
        history.import(std::slice::from_ref(&a), &b).unwrap();
        assert!(b.join("a/profond/x.pdf").exists() && a.exists());
        history.undo().unwrap();
        assert!(!b.join("a").exists());
        assert!(history.move_to(std::slice::from_ref(&a), &a.join("profond")).is_err());
        assert!(history.import(std::slice::from_ref(&a), &a.join("profond")).is_err());
        history.move_to(std::slice::from_ref(&a), &b).unwrap();
        assert!(!a.exists() && b.join("a/profond/x.pdf").exists());
        history.undo().unwrap();
        history.delete_folder(&a).unwrap();
        assert!(!a.exists());
    }
}
