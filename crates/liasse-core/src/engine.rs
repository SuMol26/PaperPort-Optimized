//! Travail en arrière-plan : l'interface n'attend jamais un disque ni un rendu.
//!
//! L'interface déclare à chaque image ce qui est *visible* ([`Engine::want`]). Ce qui
//! ne l'est plus est abandonné : faire défiler vite ne crée pas de file d'attente.
//!
//! PDFium n'accepte qu'un fil à la fois ; un fil dédié lui est réservé, avec cet ordre
//! de priorité : ouverture, pages visibles, recherche dans la page, vignettes, pages à lire, index.
//! Les images et les vignettes déjà en cache passent par un groupe de fils à part.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;

use anyhow::{Context, Result, anyhow, bail, ensure};
use crossbeam_channel::{Receiver, Sender, unbounded};
use image::{DynamicImage, RgbImage, RgbaImage};
use liasse_devices::{Word, ocr};
use pdfium_render::prelude::*;

use crate::annot::Existing;
use crate::forms::{self, Field};
use crate::convert::{self, Placed, Sheet};
use crate::geom::{PageGeom, Rect};
use crate::index::{Hit, Index, Record, Rules, Unread};
use crate::library::{Kind, Stamp, walk};
use crate::pages::Info;
use crate::thumbs::{self, ThumbCache};
use crate::{images, library, naming, pdfium, preview, words};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ThumbKey {
    pub path: PathBuf,
    pub page: u32,
    pub stamp: Stamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PageKey {
    pub path: PathBuf,
    pub stamp: Stamp,
    pub page: usize,
    /// Largeur de rendu, en pixels.
    pub width: u32,
    /// Avec ses annotations.
    pub notes: bool,
}

#[derive(Clone, Debug)]
pub struct DocInfo {
    /// Taille affichée de chaque page. En points pour un PDF, en pixels pour une image.
    pub sizes: Vec<[f32; 2]>,
    pub info: Info,
    pub marks: Vec<Mark>,
    pub fields: Vec<Field>,
}

/// Signet d'un PDF.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub title: String,
    pub depth: usize,
    pub page: Option<usize>,
}

/// Lien posé sur une page.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub rect: Rect,
    pub target: Target,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Page(usize),
    /// Page web ou adresse de courriel.
    Web(String),
}

#[derive(Clone, Debug)]
pub enum OpenError {
    /// Mot de passe absent ou faux.
    Password,
    Other(String),
}

/// Ce qu'il faut pour annoter une page. Absent pour une image.
#[derive(Clone, Debug)]
pub struct PageData {
    pub geom: PageGeom,
    pub annotations: Vec<Existing>,
    pub links: Vec<Link>,
}

pub enum Event {
    Thumb { key: ThumbKey, image: Result<RgbImage, String>, pages: u32 },
    Opened { path: PathBuf, stamp: Stamp, result: Result<DocInfo, OpenError> },
    Page { key: PageKey, image: Result<RgbaImage, String>, data: Option<PageData> },
    /// Passages trouvés dans une page, en coordonnées affichées (0 à 1).
    Found { path: PathBuf, query: String, page: usize, rects: Vec<Rect> },
    FindDone { path: PathBuf, query: String },
    Text { text: String },
    Search { query: String, hits: Result<Vec<Hit>, String> },
    /// Documents restant à indexer.
    Indexing { left: usize },
    /// Pages numérisées dont le texte reste à lire. `ready` est faux quand rien, sur cet
    /// ordinateur, ne sait les lire.
    Reading { left: usize, ready: bool },
}

/// Même document, à plusieurs endroits.
#[derive(Clone, Debug, PartialEq)]
pub struct Twins {
    /// Fichiers identiques, et pas seulement leur texte.
    pub exact: bool,
    pub paths: Vec<PathBuf>,
}

/// Lit le texte d'une image.
pub type ReadPage = Box<dyn FnMut(&RgbImage) -> Result<Vec<Word>>>;

#[derive(Clone, Debug, PartialEq)]
pub struct SearchQuery {
    pub text: String,
    pub scope: Vec<PathBuf>,
    pub rules: Rules,
}

enum Job {
    Open { path: PathBuf, stamp: Stamp, password: Option<String> },
    Forget { path: PathBuf },
    Text { path: PathBuf, stamp: Stamp, page: usize, area: Option<Rect> },
    Release { path: PathBuf, done: Sender<()> },
    /// Relit un PDF, et le réécrit au propre si `rewrite`.
    Check { path: PathBuf, rewrite: bool, reply: Sender<Result<Vec<u8>>> },
    /// Première page approchée d'un document de bureautique.
    Preview { key: ThumbKey, pdf: Vec<u8> },
    Sizes { path: PathBuf, stamp: Stamp, reply: Sender<Result<Vec<[f32; 2]>>> },
    /// Mots d'une page, avec leur place et leur style.
    Placed { path: PathBuf, stamp: Stamp, page: usize, reply: Sender<Result<Vec<Placed>>> },
    Render { path: PathBuf, stamp: Stamp, page: usize, width: u32, notes: bool, reply: Sender<Result<RgbaImage>> },
}

struct Find {
    path: PathBuf,
    stamp: Stamp,
    query: String,
    rules: Rules,
    order: VecDeque<usize>,
}

#[derive(Default)]
struct Queue {
    thumbs: Vec<ThumbKey>,
    pages: Vec<PageKey>,
    /// Vignettes de PDF absentes du cache, à calculer.
    pdf_thumbs: Vec<ThumbKey>,
    /// Aperçus des autres documents, absents du cache.
    other_thumbs: Vec<ThumbKey>,
    busy_thumbs: HashSet<ThumbKey>,
    busy_pages: HashSet<PageKey>,
    jobs: VecDeque<Job>,
    find: Option<Find>,
    index: VecDeque<(PathBuf, Stamp)>,
    /// Pages à dessiner pour en lire le texte : après tout ce qui est visible.
    scans: VecDeque<Scan>,
    stop: bool,
}

struct Scan {
    page: Unread,
    reply: Sender<Result<RgbImage>>,
}

struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
    events: Sender<Event>,
    notify: Box<dyn Fn() + Send + Sync>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        // Un fil mort ne laisse la file dans aucun état intermédiaire.
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn send(&self, event: Event) {
        let _ = self.events.send(event);
        (self.notify)();
    }

    fn next<T>(&self, mut pick: impl FnMut(&mut Queue) -> Option<T>) -> Option<T> {
        let mut queue = self.lock();
        loop {
            if queue.stop {
                return None;
            }
            if let Some(work) = pick(&mut queue) {
                return Some(work);
            }
            queue = self.wake.wait(queue).unwrap_or_else(|e| e.into_inner());
        }
    }
}

pub struct Engine {
    shared: Arc<Shared>,
    events: Receiver<Event>,
    search: Sender<SearchQuery>,
    sync: Sender<Vec<PathBuf>>,
    threads: Vec<thread::JoinHandle<()>>,
    index: PathBuf,
}

impl Engine {
    /// `data` reçoit le cache des vignettes et l'index. `notify` est appelé à chaque événement.
    pub fn start(data: &Path, notify: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        Self::start_with(data, notify, || {
            let reader = ocr::Reader::open()?;
            Ok(Box::new(move |image| reader.read(image)))
        })
    }

    /// Comme [`Engine::start`], avec un autre lecteur de texte. `reader` est appelé sur le fil
    /// qui s'en servira.
    pub fn start_with(
        data: &Path,
        notify: impl Fn() + Send + Sync + 'static,
        reader: impl FnOnce() -> Result<ReadPage> + Send + 'static,
    ) -> Result<Self> {
        std::fs::create_dir_all(data)?;
        let (thumbs_db, index_db) = (data.join("vignettes.db"), data.join("index.db"));
        // Première ouverture ici : les fils trouvent ensuite les tables en place.
        ThumbCache::open(&thumbs_db)?;
        Index::open(&index_db)?;

        let (events_tx, events) = unbounded();
        let shared = Arc::new(Shared {
            queue: Mutex::default(),
            wake: Condvar::new(),
            events: events_tx,
            notify: Box::new(notify),
        });
        let mut threads = Vec::new();
        let mut spawn = |name: &str, body: Box<dyn FnOnce() + Send>| -> Result<()> {
            let work = move || {
                yield_to_interface();
                body();
            };
            threads.push(thread::Builder::new().name(name.into()).spawn(work)?);
            Ok(())
        };

        let cores = thread::available_parallelism().map_or(2, |n| n.get());
        for _ in 0..cores.saturating_sub(1).clamp(1, 6) {
            let (shared, cache) = (shared.clone(), ThumbCache::open(&thumbs_db)?);
            spawn("images", Box::new(move || image_worker(&shared, &cache)))?;
        }
        let (s, cache, index) = (shared.clone(), ThumbCache::open(&thumbs_db)?, Index::open(&index_db)?);
        let (unread, news) = crossbeam_channel::bounded(1);
        // Des pages d'une séance précédente attendent peut-être.
        let _ = unread.try_send(());
        spawn("pdf", Box::new(move || PdfWorker::new(s, cache, index, unread).run()))?;

        let (s, index) = (shared.clone(), Index::open(&index_db)?);
        spawn("lecture", Box::new(move || reading_worker(&s, index, &news, reader)))?;

        // Un fil à part : l'aperçu d'une vidéo peut prendre plusieurs secondes.
        let (s, cache) = (shared.clone(), ThumbCache::open(&thumbs_db)?);
        spawn("aperçus", Box::new(move || preview_worker(&s, &cache)))?;

        let (search, queries) = unbounded::<SearchQuery>();
        let (s, index) = (shared.clone(), Index::open(&index_db)?);
        spawn("recherche", Box::new(move || {
            while let Ok(mut query) = queries.recv() {
                // Seule la dernière saisie compte.
                while let Ok(newer) = queries.try_recv() {
                    query = newer;
                }
                let hits = index
                    .search(&query.text, &query.scope, query.rules, 500)
                    .map_err(|e| e.to_string());
                s.send(Event::Search { query: query.text, hits });
            }
        }))?;

        let (sync, roots) = unbounded::<Vec<PathBuf>>();
        let (s, mut index) = (shared.clone(), Index::open(&index_db)?);
        spawn("parcours", Box::new(move || {
            let (mut folders, mut again) = (Vec::new(), false);
            loop {
                if !std::mem::take(&mut again) {
                    match roots.recv() {
                        Ok(wanted) => folders = wanted,
                        Err(_) => return,
                    }
                }
                while let Ok(newer) = roots.try_recv() {
                    folders = newer;
                }
                let start = std::time::Instant::now();
                let mut stale = Vec::new();
                // Un dossier affiché peut en contenir un autre : le lire une fois suffit.
                for root in folders.iter().filter(|r| !folders.iter().any(|f| f != *r && r.starts_with(f))) {
                    let (items, complete) = walk(root);
                    if let Ok(found) = index.sync(root, &items, complete) {
                        stale.extend(found);
                    }
                }
                let left = stale.len();
                // Annoncé avant de commencer : sinon « 0 à lire » pourrait arriver en premier.
                s.send(Event::Indexing { left });
                s.lock().index = stale.into();
                s.wake.notify_all();
                // Une très grande arborescence ne doit pas occuper le disque sans arrêt.
                let pause = std::time::Instant::now() + (start.elapsed() * 4).min(std::time::Duration::from_secs(60));
                if start.elapsed().as_millis() > 500 {
                    loop {
                        match roots.recv_deadline(pause) {
                            Ok(newer) => (folders, again) = (newer, true),
                            Err(e) if e.is_disconnected() => return,
                            Err(_) => break,
                        }
                    }
                }
            }
        }))?;

        Ok(Self { shared, events, search, sync, threads, index: index_db })
    }

    /// Remplace la liste de ce qui est visible, le plus urgent d'abord.
    pub fn want(&self, thumbs: Vec<ThumbKey>, pages: Vec<PageKey>) {
        let mut queue = self.shared.lock();
        let queue = &mut *queue;
        let wanted: HashSet<_> = thumbs.iter().collect();
        let busy = &mut queue.busy_thumbs;
        for waiting in [&mut queue.pdf_thumbs, &mut queue.other_thumbs] {
            waiting.retain(|key| {
                let keep = wanted.contains(key);
                if !keep {
                    busy.remove(key);
                }
                keep
            });
        }
        let news = thumbs.iter().any(|k| !busy.contains(k))
            || pages.iter().any(|k| !queue.busy_pages.contains(k));
        queue.thumbs = thumbs;
        queue.pages = pages;
        if news {
            self.shared.wake.notify_all();
        }
    }

    /// Prochain résultat prêt, sans attendre.
    pub fn poll(&self) -> Option<Event> {
        self.events.try_recv().ok().inspect(|e| self.settle(e))
    }

    /// Attend le prochain résultat. Pour les tests et les mesures.
    pub fn wait(&self, timeout: std::time::Duration) -> Option<Event> {
        self.events.recv_timeout(timeout).ok().inspect(|e| self.settle(e))
    }

    fn settle(&self, event: &Event) {
        // Un résultat reste « en cours » jusqu'à sa remise : il n'est jamais calculé deux fois.
        match event {
            Event::Thumb { key, .. } => {
                let mut queue = self.shared.lock();
                queue.busy_thumbs.remove(key);
                queue.thumbs.retain(|k| k != key);
            }
            Event::Page { key, .. } => {
                let mut queue = self.shared.lock();
                queue.busy_pages.remove(key);
                queue.pages.retain(|k| k != key);
            }
            _ => {}
        }
    }

    fn job(&self, job: Job) {
        self.shared.lock().jobs.push_back(job);
        self.shared.wake.notify_all();
    }

    /// Efface les images gardées d'un document, qui vient d'être protégé.
    pub fn forget(&self, path: PathBuf) {
        self.job(Job::Forget { path });
    }

    pub fn open(&self, path: PathBuf, stamp: Stamp, password: Option<String>) {
        self.job(Job::Open { path, stamp, password });
    }

    /// Taille de chaque page. Attend la réponse : à appeler hors du fil de l'interface.
    pub fn sizes(&self, path: &Path, stamp: Stamp) -> Result<Vec<[f32; 2]>> {
        if Kind::of(path) == Kind::Image {
            return guard(|| images::page_sizes(path));
        }
        let (reply, answer) = crossbeam_channel::bounded(1);
        self.job(Job::Sizes { path: path.into(), stamp, reply });
        answer.recv()?
    }

    /// Page prête à imprimer, large de `width` pixels au plus. Attend aussi la réponse.
    pub fn render(&self, path: &Path, stamp: Stamp, page: usize, width: u32) -> Result<RgbImage> {
        self.draw(path, stamp, page, width, true)
    }

    /// La même, sans ses annotations.
    pub fn render_bare(&self, path: &Path, stamp: Stamp, page: usize, width: u32) -> Result<RgbImage> {
        self.draw(path, stamp, page, width, false)
    }

    fn draw(&self, path: &Path, stamp: Stamp, page: usize, width: u32, notes: bool) -> Result<RgbImage> {
        if Kind::of(path) == Kind::Image {
            return guard(|| {
                let image = flatten_alpha(images::load(path, page)?);
                Ok(if image.width() > width {
                    let height = (image.height() as u64 * width as u64 / image.width() as u64).max(1) as u32;
                    image::imageops::thumbnail(&image, width, height)
                } else {
                    image
                })
            });
        }
        let (reply, answer) = crossbeam_channel::bounded(1);
        self.job(Job::Render { path: path.into(), stamp, page, width, notes, reply });
        Ok(DynamicImage::from(answer.recv()??).into_rgb8())
    }

    /// Contenu d'un document, pour en faire un fichier Word, Excel ou texte. Une page
    /// numérisée est lue à cet instant si elle ne l'a pas encore été.
    pub fn sheets(&self, path: &Path, stamp: Stamp) -> Result<Vec<Sheet>> {
        let known: HashMap<usize, Vec<Word>> = self.scanned_words(path, stamp)?.into_iter().collect();
        let image = Kind::of(path) == Kind::Image;
        let sizes = self.sizes(path, stamp)?;
        let mut sheets = Vec::new();
        for (page, &size) in sizes.iter().enumerate() {
            // Une photo n'a pas de taille à elle : celle d'une feuille.
            let size = if image { size.map(|v| v * 595.0 / size[0].min(size[1])) } else { size };
            let mut words = Vec::new();
            if !image {
                let (reply, answer) = crossbeam_channel::bounded(1);
                self.job(Job::Placed { path: path.into(), stamp, page, reply });
                words = answer.recv()??;
            }
            let mut picture = None;
            if words.is_empty() {
                let drawn = self.draw(path, stamp, page, (size[0] / 72.0 * 200.0) as u32, true)?;
                let read = match known.get(&page) {
                    Some(read) => read.clone(),
                    None => liasse_devices::read_image(drawn.clone()).unwrap_or_default(),
                };
                words = convert::placed(&read, size);
                if words.is_empty() {
                    picture = Some(images::to_format(drawn.into(), image::ImageFormat::Jpeg)?);
                }
            }
            sheets.push(Sheet { size, words, picture });
        }
        Ok(sheets)
    }

    /// Mots lus sur chaque page numérisée d'un document.
    pub fn scanned_words(&self, path: &Path, stamp: Stamp) -> Result<Vec<(usize, Vec<Word>)>> {
        Index::open(&self.index)?.all_words(path, stamp)
    }

    /// Reconnaît un document à son texte, d'après des mots connus et d'après les documents déjà
    /// là. Rend aussi son dossier : celui qui en porte le nom, sinon celui de ses semblables,
    /// sinon celui dont le nom est écrit en haut de la page.
    pub fn recognise(&self, text: &str, roots: &[PathBuf], today: naming::Day) -> (naming::Found, Option<PathBuf>) {
        let mut found = naming::read(text, today);
        let alike = Index::open(&self.index).and_then(|index| index.same_kind(text, roots)).unwrap_or_default();
        let alike: Vec<PathBuf> = alike.into_iter().map(|(path, _)| path).collect();
        let stems: Vec<_> = alike.iter().filter_map(|p| Some(p.file_stem()?.to_string_lossy().into_owned())).collect();
        found.habit = naming::habit(&stems);
        let folders: Vec<_> = naming::folders(roots).into_iter().filter(|f| !roots.contains(f)).collect();
        let mut count: HashMap<&Path, usize> = HashMap::new();
        for folder in alike.iter().filter_map(|path| path.parent()) {
            *count.entry(folder).or_default() += 1;
        }
        let place = count.into_iter().max_by_key(|(folder, n)| (*n, std::cmp::Reverse(*folder)));
        // Un dossier affiché mélange tout : y être ne dit rien.
        let place = place.filter(|(folder, n)| naming::most(*n, alike.len()) && !roots.iter().any(|r| r == folder));
        let folder = found.folder(&folders).or_else(|| place.map(|(folder, _)| folder.into()));
        let unknown = found.name().is_none();
        let folder = folder.or_else(|| naming::mentioned(text, &folders).filter(|_| unknown));
        (found, folder)
    }

    pub fn dues(&self, roots: &[PathBuf], from: naming::Day, to: naming::Day) -> Result<Vec<(PathBuf, naming::Day)>> {
        Index::open(&self.index)?.dues(roots, from, to)
    }

    /// Documents présents plusieurs fois : d'abord les copies exactes, puis ceux qui ont le même texte.
    pub fn twins(&self, roots: &[PathBuf]) -> Result<Vec<Twins>> {
        let alike = Index::open(&self.index)?.alike(roots)?;
        let mut found = Vec::new();
        for group in alike.sizes {
            let mut same: HashMap<_, Vec<PathBuf>> = HashMap::new();
            for path in group {
                // Un fichier resté en ligne serait téléchargé pour rien.
                if let Some(print) = library::on_disk(&path).then(|| library::fingerprint(&path).ok()).flatten() {
                    same.entry(print).or_default().push(path);
                }
            }
            found.extend(same.into_values().filter(|g| g.len() > 1).map(|paths| Twins { exact: true, paths }));
        }
        for mut paths in alike.texts {
            paths.retain(|p| p.exists());
            let known = |t: &Twins| paths.iter().all(|p| t.paths.contains(p));
            if paths.len() > 1 && !found.iter().any(known) {
                found.push(Twins { exact: false, paths });
            }
        }
        found.sort_by(|a, b| (!a.exact, &a.paths).cmp(&(!b.exact, &b.paths)));
        Ok(found)
    }

    /// Dit si un PDF s'ouvre et se dessine. Attend la réponse. Un PDF protégé est supposé bon.
    pub fn check(&self, path: &Path) -> Result<()> {
        self.checked(path, false).map(drop)
    }

    /// Réécrit un PDF abîmé, avec tout ce que PDFium a pu y retrouver.
    pub fn repaired(&self, path: &Path) -> Result<Vec<u8>> {
        self.checked(path, true)
    }

    fn checked(&self, path: &Path, rewrite: bool) -> Result<Vec<u8>> {
        let (reply, answer) = crossbeam_channel::bounded(1);
        self.job(Job::Check { path: path.into(), rewrite, reply });
        answer.recv()?
    }

    /// Texte d'une page, ou d'une zone en coordonnées affichées (0 à 1).
    pub fn text(&self, path: PathBuf, stamp: Stamp, page: usize, area: Option<Rect>) {
        self.job(Job::Text { path, stamp, page, area });
    }

    /// Cherche dans un document, en commençant par la page `from`. Remplace la recherche en cours.
    pub fn find(&self, path: PathBuf, stamp: Stamp, query: String, rules: Rules, from: usize, count: usize) {
        self.shared.lock().find = (!query.trim().is_empty()).then(|| Find {
            path,
            stamp,
            query,
            rules,
            order: (from..count).chain(0..from.min(count)).collect(),
        });
        self.shared.wake.notify_all();
    }

    pub fn search(&self, query: SearchQuery) {
        let _ = self.search.send(query);
    }

    /// Met l'index à jour avec le contenu de ces dossiers.
    pub fn sync(&self, roots: Vec<PathBuf>) {
        let _ = self.sync.send(roots);
    }

    /// Ferme un document avant de le modifier ou de le déplacer.
    pub fn release(&self, path: &Path) {
        let (done, ack) = crossbeam_channel::bounded(1);
        {
            let mut queue = self.shared.lock();
            if queue.find.as_ref().is_some_and(|f| f.path == path) {
                queue.find = None;
            }
            queue.jobs.push_front(Job::Release { path: path.to_path_buf(), done });
        }
        self.shared.wake.notify_all();
        let _ = ack.recv_timeout(std::time::Duration::from_secs(5));
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shared.lock().stop = true;
        self.shared.wake.notify_all();
        // Les canaux « recherche » et « parcours » se ferment avec leurs émetteurs.
        self.search = unbounded().0;
        self.sync = unbounded().0;
        for thread in self.threads.drain(..) {
            // Un parcours de disque réseau peut durer : il ne retient pas la fermeture.
            if thread.thread().name() != Some("parcours") {
                let _ = thread.join();
            }
        }
    }
}

/// Place ce fil derrière l'interface : même quand tous les cœurs travaillent, la souris et
/// la fenêtre répondent d'abord. Sous Linux, l'ordonnanceur s'en charge.
fn yield_to_interface() {
    #[cfg(windows)]
    // SAFETY : ne touche que le fil courant, dont le pseudo-identifiant est toujours valable.
    unsafe {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

enum ImageWork {
    Thumb(ThumbKey),
    Page(PageKey),
}

fn image_worker(shared: &Shared, cache: &ThumbCache) {
    let mut last: Option<(PathBuf, Stamp, usize, DynamicImage)> = None;
    while let Some(work) = shared.next(|q| {
        let page = q
            .pages
            .iter()
            .find(|k| Kind::of(&k.path) == Kind::Image && !q.busy_pages.contains(*k))
            .cloned();
        if let Some(key) = page {
            q.busy_pages.insert(key.clone());
            return Some(ImageWork::Page(key));
        }
        let key = q.thumbs.iter().find(|k| !q.busy_thumbs.contains(*k)).cloned()?;
        q.busy_thumbs.insert(key.clone());
        Some(ImageWork::Thumb(key))
    }) {
        match work {
            ImageWork::Thumb(key) => {
                if let Ok(Some((image, pages))) = cache.get(&key.path, key.page, key.stamp) {
                    shared.send(Event::Thumb { key, image: Ok(image), pages });
                } else if Kind::of(&key.path) == Kind::Pdf {
                    shared.lock().pdf_thumbs.push(key);
                    shared.wake.notify_all();
                } else if Kind::of(&key.path) == Kind::Other {
                    shared.lock().other_thumbs.push(key);
                    shared.wake.notify_all();
                } else {
                    let made = guard(|| {
                        let image = images::load(&key.path, key.page as usize)?;
                        let image = images::shrink(image, thumbs::SIZE);
                        Ok((flatten_alpha(image), images::page_count(&key.path)? as u32))
                    });
                    finish_thumb(shared, cache, key, made);
                }
            }
            ImageWork::Page(key) => {
                let image = guard(|| {
                    let known = last
                        .as_ref()
                        .is_some_and(|(p, s, n, _)| *p == key.path && *s == key.stamp && *n == key.page);
                    if !known {
                        last = None;
                        let image = images::load(&key.path, key.page)?;
                        last = Some((key.path.clone(), key.stamp, key.page, image));
                    }
                    let (.., image) = last.as_ref().context("image absente")?;
                    Ok(if image.width() > key.width {
                        let height = (image.height() as u64 * key.width as u64 / image.width() as u64).max(1);
                        image.thumbnail_exact(key.width, height as u32).into_rgba8()
                    } else {
                        image.to_rgba8()
                    })
                });
                shared.send(Event::Page { key, image: image.map_err(|e| e.to_string()), data: None });
            }
        }
    }
}

/// Documents que Liasse n'ouvre pas : aperçu de Windows, première page approchée, ou icône.
fn preview_worker(shared: &Shared, cache: &ThumbCache) {
    while let Some(key) = shared.next(|q| (!q.other_thumbs.is_empty()).then(|| q.other_thumbs.remove(0))) {
        let path = &key.path;
        let office = preview::is_office(path) && library::on_disk(path);
        let known = || {
            let own = office.then(|| preview::embedded(path)).flatten();
            let image = own.map_or_else(|| liasse_devices::preview::thumbnail(path, thumbs::SIZE), Ok)?;
            ensure!(!office || !preview::blank(&image), "aperçu vide");
            Ok(image)
        };
        if let Ok(image) = guard(known) {
            let image = flatten_alpha(images::shrink(image, thumbs::SIZE));
            finish_thumb(shared, cache, key, Ok((image, 1)));
            continue;
        }
        if office && let Ok(pdf) = guard(|| preview::first_page(path)) {
            // PDFium ne travaille que sur son propre fil.
            shared.lock().jobs.push_back(Job::Preview { key, pdf });
            shared.wake.notify_all();
            continue;
        }
        let made = guard(|| Ok((icon_sheet(liasse_devices::preview::icon(path, ICON)?), 1)));
        finish_thumb(shared, cache, key, made);
    }
}

const ICON: u32 = 144;

/// Icône au milieu d'une feuille blanche, aux proportions des autres documents.
fn icon_sheet(icon: DynamicImage) -> RgbImage {
    let mut sheet = RgbImage::from_pixel(thumbs::SIZE * 10 / 14, thumbs::SIZE, image::Rgb([255; 3]));
    let icon = flatten_alpha(images::shrink(icon, ICON));
    let (x, y) = ((sheet.width() - icon.width()) / 2, (sheet.height() - icon.height()) / 2);
    image::imageops::replace(&mut sheet, &icon, x.into(), y.into());
    sheet
}

fn finish_thumb(shared: &Shared, cache: &ThumbCache, key: ThumbKey, made: Result<(RgbImage, u32)>) {
    let (image, pages) = match made {
        Ok((image, pages)) => {
            let _ = cache.put(&key.path, key.page, key.stamp, &image, pages);
            (Ok(image), pages)
        }
        Err(e) => (Err(e.to_string()), 0),
    };
    shared.send(Event::Thumb { key, image, pages });
}

/// Un fichier abîmé peut faire paniquer un décodeur : l'erreur reste limitée à ce fichier.
fn guard<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
        .unwrap_or_else(|_| Err(anyhow!("fichier illisible")))
}

fn flatten_alpha(image: DynamicImage) -> RgbImage {
    if !image.color().has_alpha() {
        return image.into_rgb8();
    }
    let image = image.into_rgba8();
    RgbImage::from_fn(image.width(), image.height(), |x, y| {
        let [r, g, b, a] = image.get_pixel(x, y).0;
        let over = |c: u8| ((c as u32 * a as u32 + 255 * (255 - a as u32)) / 255) as u8;
        image::Rgb([over(r), over(g), over(b)])
    })
}

enum PdfWork {
    Job(Job),
    Scan(Scan),
    Page(PageKey),
    Thumb(ThumbKey),
    /// Page suivante de la recherche en cours.
    Find(PathBuf, Stamp, String, Rules, usize, bool),
    Index(PathBuf, Stamp, usize),
    IndexPage,
}

struct Indexing {
    path: PathBuf,
    stamp: Stamp,
    doc: PdfDocument<'static>,
    record: Record,
    next: usize,
    left: usize,
}

/// Côté le plus long d'une page dessinée pour être lue : 300 points par pouce en A4.
const SCAN_SIDE: f32 = 3508.0;
/// En dessous, une image est un logo ou une icône.
const SMALLEST_SCAN: f32 = 400.0;
/// Une page qui a moins de lettres que cela, et une image, est un scan.
const FEW_LETTERS: usize = 25;

fn reading_worker(
    shared: &Shared,
    mut index: Index,
    news: &Receiver<()>,
    reader: impl FnOnce() -> Result<ReadPage>,
) {
    let mut reader = Some(reader);
    let mut read: Option<ReadPage> = None;
    // Fichiers absents ou illisibles : pas deux fois dans la même séance.
    let mut skipped: HashSet<(PathBuf, Stamp, usize)> = HashSet::new();
    while news.recv().is_ok() {
        loop {
            let Ok(mut pages) = index.unread() else { break };
            pages.retain(|p| !skipped.contains(&(p.path.clone(), p.stamp, p.page)));
            if pages.is_empty() {
                break;
            }
            if let Some(reader) = reader.take() {
                read = reader().ok();
            }
            let Some(read) = &mut read else {
                shared.send(Event::Reading { left: pages.len(), ready: false });
                break;
            };
            let total = pages.len();
            for (done, page) in pages.into_iter().enumerate() {
                if done % 5 == 0 {
                    shared.send(Event::Reading { left: total - done, ready: true });
                }
                let start = std::time::Instant::now();
                let Some(image) = scan_image(shared, &page) else { return };
                let kept = image.and_then(|image| guard(|| read(&image))).and_then(|words| index.read(&page, &words));
                if kept.is_err() {
                    skipped.insert((page.path, page.stamp, page.page));
                }
                // Laisse souffler l'ordinateur, et passe d'abord aux documents tout juste arrivés.
                thread::sleep((start.elapsed() / 2).min(std::time::Duration::from_secs(1)));
                if shared.lock().stop {
                    return;
                }
                if news.try_recv().is_ok() {
                    break;
                }
            }
        }
        if read.is_some() {
            shared.send(Event::Reading { left: 0, ready: true });
        }
    }
}

/// Image d'une page à lire. Rien quand le programme se ferme.
fn scan_image(shared: &Shared, page: &Unread) -> Option<Result<RgbImage>> {
    if Stamp::of(&page.path).ok() != Some(page.stamp) || !library::on_disk(&page.path) {
        return Some(Err(anyhow!("document absent ou modifié")));
    }
    if Kind::of(&page.path) == Kind::Image {
        return Some(guard(|| {
            Ok(flatten_alpha(images::shrink(images::load(&page.path, page.page)?, SCAN_SIDE as u32)))
        }));
    }
    let (reply, answer) = crossbeam_channel::bounded(1);
    shared.lock().scans.push_back(Scan { page: page.clone(), reply });
    shared.wake.notify_all();
    loop {
        match answer.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(image) => return Some(image),
            Err(e) if e.is_disconnected() => return None,
            Err(_) if shared.lock().stop => return None,
            Err(_) => {}
        }
    }
}

/// Au-delà, le texte d'un document n'est plus ajouté à l'index.
const MAX_TEXT: usize = 16 << 20;
/// Un document par fenêtre ouverte, pour les cas courants.
const OPEN_DOCUMENTS: usize = 8;

struct PdfWorker {
    shared: Arc<Shared>,
    cache: ThumbCache,
    index: Index,
    docs: VecDeque<(PathBuf, Stamp, PdfDocument<'static>)>,
    passwords: HashMap<PathBuf, String>,
    indexing: Option<Indexing>,
    /// Prévient que des pages attendent d'être lues.
    unread: Sender<()>,
}

impl PdfWorker {
    fn new(shared: Arc<Shared>, cache: ThumbCache, index: Index, unread: Sender<()>) -> Self {
        Self {
            shared,
            cache,
            index,
            docs: VecDeque::new(),
            passwords: HashMap::new(),
            indexing: None,
            unread,
        }
    }

    fn run(mut self) {
        let shared = self.shared.clone();
        loop {
            let resume = self.indexing.is_some();
            let Some(work) = shared.next(|q| pick_pdf(q, resume)) else { return };
            match work {
                PdfWork::Job(job) => self.job(job),
                PdfWork::Scan(Scan { page, reply }) => {
                    let image = guard(|| {
                        self.with(&page.path, page.stamp, |doc| {
                            let page = doc.pages().get(page.page as PdfPageIndex)?;
                            let (w, h) = (page.width().value.max(1.0), page.height().value.max(1.0));
                            let scale = (SCAN_SIDE / w.max(h)).min(300.0 / 72.0);
                            let config = PdfRenderConfig::new().set_target_width((w * scale).round().max(1.0) as Pixels);
                            Ok(DynamicImage::from(render(&page, config)?).into_rgb8())
                        })
                    });
                    let _ = reply.send(image);
                }
                PdfWork::Page(key) => {
                    let (image, data) = match guard(|| self.page(&key)) {
                        Ok((image, data)) => (Ok(image), Some(data)),
                        Err(e) => (Err(e.to_string()), None),
                    };
                    shared.send(Event::Page { key, image, data });
                }
                PdfWork::Thumb(key) => {
                    let made = guard(|| self.thumb(&key));
                    if self.passwords.contains_key(&key.path) {
                        // L'image d'un document protégé ne reste pas sur le disque.
                        let (image, pages) = made.map_or_else(|e| (Err(e.to_string()), 0), |(image, pages)| (Ok(image), pages));
                        shared.send(Event::Thumb { key, image, pages });
                    } else {
                        finish_thumb(&shared, &self.cache, key, made);
                    }
                }
                PdfWork::Find(path, stamp, query, rules, page, last) => {
                    if let Ok(rects) = guard(|| self.find(&path, stamp, &query, rules, page))
                        && !rects.is_empty()
                    {
                        shared.send(Event::Found { path: path.clone(), query: query.clone(), page, rects });
                    }
                    if last {
                        shared.send(Event::FindDone { path, query });
                    }
                }
                PdfWork::Index(path, stamp, left) => self.start_index(path, stamp, left),
                PdfWork::IndexPage => self.index_page(),
            }
        }
    }

    fn job(&mut self, job: Job) {
        match job {
            Job::Open { path, stamp, password } => {
                if let Some(password) = password {
                    self.passwords.insert(path.clone(), password);
                }
                let result = if Kind::of(&path) == Kind::Image {
                    guard(|| images::page_sizes(&path))
                        .map(|sizes| DocInfo { sizes, info: Info::default(), marks: Vec::new(), fields: Vec::new() })
                        .map_err(|e| OpenError::Other(e.to_string()))
                } else {
                    self.open_document(&path, stamp)
                };
                self.shared.send(Event::Opened { path, stamp, result });
            }
            Job::Text { path, stamp, page, area } => {
                // Une page numérisée n'a pas de texte à elle : celui que Liasse y a lu.
                let read = || {
                    let words = self.index.words(&path, stamp, page).unwrap_or_default();
                    words::text(&words, area)
                };
                if Kind::of(&path) == Kind::Image {
                    self.shared.send(Event::Text { text: read() });
                    return;
                }
                let read = read();
                let text = guard(|| {
                    let page = self.document(&path, stamp)?.pages().get(page as PdfPageIndex)?;
                    let text = page.text()?;
                    let geom = geometry(&page)?;
                    Ok(text_inside(&text, area.map_or(geom.bounds, |area| geom.rect_to_pdf(area))))
                });
                let text = text.unwrap_or_default();
                self.shared.send(Event::Text { text: if text.trim().is_empty() { read } else { text } });
            }
            Job::Preview { key, pdf } => {
                let made = guard(|| {
                    let doc = pdfium::get()?.load_pdf_from_byte_vec(pdf, None)?;
                    Ok((thumbnail(&doc.pages().get(0)?)?, 1))
                });
                finish_thumb(&self.shared, &self.cache, key, made);
            }
            Job::Sizes { path, stamp, reply } => {
                let sizes = self.open_document(&path, stamp).map(|d| d.sizes).map_err(|e| match e {
                    OpenError::Password => anyhow!("Ouvrez d'abord ce document protégé, avec son mot de passe."),
                    OpenError::Other(e) => anyhow!(e),
                });
                let _ = reply.send(sizes);
            }
            Job::Placed { path, stamp, page, reply } => {
                let _ = reply.send(guard(|| placed(&self.document(&path, stamp)?.pages().get(page as PdfPageIndex)?)));
            }
            Job::Render { path, stamp, page, width, notes, reply } => {
                let image = guard(|| {
                    let page = self.document(&path, stamp)?.pages().get(page as PdfPageIndex)?;
                    let config = PdfRenderConfig::new().set_target_width(width as Pixels);
                    render(&page, config.render_annotations(notes))
                });
                let _ = reply.send(image);
            }
            Job::Check { path, rewrite, reply } => {
                let checked = guard(|| {
                    let doc = match self.load(&path) {
                        Err(OpenError::Password) if !rewrite => return Ok(Vec::new()),
                        Err(OpenError::Password) => bail!("Ce document est protégé par un mot de passe."),
                        Err(OpenError::Other(e)) => bail!(e),
                        Ok(doc) => doc,
                    };
                    ensure!(!doc.pages().is_empty(), "Ce PDF n'a aucune page.");
                    for page in doc.pages().iter() {
                        thumbnail(&page)?;
                    }
                    Ok(if rewrite { doc.save_to_bytes()? } else { Vec::new() })
                });
                let _ = reply.send(checked);
            }
            Job::Forget { path } => drop(self.cache.forget(&path)),
            Job::Release { path, done } => {
                self.docs.retain(|(p, ..)| *p != path);
                if let Some(current) = self.indexing.take_if(|i| i.path == path) {
                    // Le parcours suivant le retrouvera, avec son nouveau contenu.
                    drop(current);
                }
                let _ = done.send(());
            }
        }
    }

    fn load(&self, path: &Path) -> Result<PdfDocument<'static>, OpenError> {
        self.load_with(path, self.passwords.get(path).map(String::as_str))
    }

    fn load_with(&self, path: &Path, password: Option<&str>) -> Result<PdfDocument<'static>, OpenError> {
        let pdfium = pdfium::get().map_err(|e| OpenError::Other(e.to_string()))?;
        pdfium
            .load_pdf_from_file(path, password)
            .map_err(|e| match e {
                PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError) => OpenError::Password,
                PdfiumError::IoError(e) => OpenError::Other(e.to_string()),
                _ => OpenError::Other("Ce PDF est abîmé ou illisible.".into()),
            })
    }

    fn document(&mut self, path: &Path, stamp: Stamp) -> Result<&PdfDocument<'static>> {
        match self.docs.iter().position(|(p, s, _)| p == path && *s == stamp) {
            Some(0) => {}
            Some(i) => {
                let entry = self.docs.remove(i).context("document absent")?;
                self.docs.push_front(entry);
            }
            None => {
                let doc = self.load(path).map_err(|e| match e {
                    OpenError::Password => anyhow!("Ce document est protégé par un mot de passe."),
                    OpenError::Other(e) => anyhow!(e),
                })?;
                self.docs.retain(|(p, ..)| p != path);
                self.docs.push_front((path.to_path_buf(), stamp, doc));
                self.docs.truncate(OPEN_DOCUMENTS);
            }
        }
        Ok(&self.docs[0].2)
    }

    fn open_document(&mut self, path: &Path, stamp: Stamp) -> Result<DocInfo, OpenError> {
        // Distingue un mot de passe manquant d'un fichier illisible.
        if !self.docs.iter().any(|(p, s, _)| p == path && *s == stamp) {
            let doc = self.load(path)?;
            self.docs.retain(|(p, ..)| p != path);
            self.docs.push_front((path.to_path_buf(), stamp, doc));
            self.docs.truncate(OPEN_DOCUMENTS);
        }
        guard(|| {
            let doc = self.document(path, stamp)?;
            let sizes = doc
                .pages()
                .page_sizes()?
                .iter()
                .map(|r| [r.width().value.max(1.0), r.height().value.max(1.0)])
                .collect();
            // Lu à part, et seulement s'il y a un formulaire : ce second lecteur est plus lent.
            let fields = doc.form().and_then(|_| forms::fields(path).ok()).unwrap_or_default();
            Ok(DocInfo { sizes, info: info(doc), marks: marks(doc), fields })
        })
        .map_err(|e| OpenError::Other(e.to_string()))
    }

    fn page(&mut self, key: &PageKey) -> Result<(RgbaImage, PageData)> {
        let page = self.document(&key.path, key.stamp)?.pages().get(key.page as PdfPageIndex)?;
        let image = render(&page, PdfRenderConfig::new().set_target_width(key.width as Pixels).render_annotations(key.notes))?;
        let annotations = page
            .annotations()
            .iter()
            .enumerate()
            .filter(|(_, a)| {
                !matches!(
                    a.annotation_type(),
                    PdfPageAnnotationType::Link
                        | PdfPageAnnotationType::Widget
                        | PdfPageAnnotationType::XfaWidget
                        | PdfPageAnnotationType::Popup
                )
            })
            .filter_map(|(index, a)| {
                Some(Existing {
                    index,
                    rect: rect(&a.bounds().ok()?),
                    contents: a.contents().unwrap_or_default(),
                })
            })
            .collect();
        let links = page
            .links()
            .iter()
            .filter_map(|link| {
                let target = target(link.destination(), link.action())?;
                Some(Link { rect: rect(&link.rect().ok()?), target })
            })
            .collect();
        Ok((image, PageData { geom: geometry(&page)?, annotations, links }))
    }

    fn thumb(&mut self, key: &ThumbKey) -> Result<(RgbImage, u32)> {
        self.with(&key.path, key.stamp, |doc| {
            let page = doc.pages().get(key.page as PdfPageIndex)?;
            Ok((thumbnail(&page)?, doc.pages().len() as u32))
        })
    }

    /// Se sert du document s'il est ouvert, sinon l'ouvre pour cette seule fois.
    fn with<T>(&mut self, path: &Path, stamp: Stamp, work: impl FnOnce(&PdfDocument) -> Result<T>) -> Result<T> {
        if self.docs.iter().any(|(p, s, _)| p == path && *s == stamp) {
            return work(self.document(path, stamp)?);
        }
        let doc = self.load(path).map_err(|e| match e {
            OpenError::Password => anyhow!("protégé"),
            OpenError::Other(e) => anyhow!(e),
        })?;
        work(&doc)
    }

    fn find(&mut self, path: &Path, stamp: Stamp, query: &str, rules: Rules, page: usize) -> Result<Vec<Rect>> {
        let read = words::find(&self.index.words(path, stamp, page)?, query, rules);
        if Kind::of(path) == Kind::Image {
            return Ok(read);
        }
        let page = self.document(path, stamp)?.pages().get(page as PdfPageIndex)?;
        let geom = geometry(&page)?;
        let text = page.text()?;
        let search = text.search(query, &PdfSearchOptions::new().match_case(rules.case).match_whole_word(rules.whole))?;
        let mut found: Vec<Rect> = search
            .iter(PdfSearchDirection::SearchForward)
            .flat_map(|segments| {
                segments.iter().map(|s| geom.rect_to_view(rect(&s.bounds()))).collect::<Vec<_>>()
            })
            .collect();
        // Une page est numérisée ou ne l'est pas : jamais deux fois le même passage.
        if found.is_empty() {
            found = read;
        }
        Ok(found)
    }

    fn start_index(&mut self, path: PathBuf, stamp: Stamp, left: usize) {
        if left.is_multiple_of(10) {
            self.shared.send(Event::Indexing { left });
        }
        let mut record = Record { pages: 1, ..Default::default() };
        if Kind::of(&path) == Kind::Pdf
            // Sans mot de passe, même connu : l'index garderait en clair le texte d'un document protégé.
            && let Ok(doc) = self.load_with(&path, None)
        {
            let info = info(&doc);
            record.title = info.title;
            record.author = info.author;
            record.subject = info.subject;
            record.keywords = info.keywords;
            record.pages = doc.pages().len() as u32;
            self.indexing = Some(Indexing { path, stamp, doc, record, next: 0, left });
            return;
        }
        if Kind::of(&path) == Kind::Image
            && library::on_disk(&path)
            && let Ok(sizes) = guard(|| images::page_sizes(&path))
        {
            record.pages = sizes.len() as u32;
            record.scans = (0..).zip(&sizes).filter(|(_, [w, h])| w.min(*h) >= SMALLEST_SCAN).map(|(n, _)| n).collect();
        }
        // Protégé, illisible ou sans texte : au moins trouvable par son nom.
        let _ = self.index.put(&path, stamp, &record);
        self.indexed(left);
    }

    fn index_page(&mut self) {
        let Some(mut current) = self.indexing.take() else { return };
        if current.next < current.record.pages as usize && current.record.body.len() < MAX_TEXT {
            let _ = guard(|| {
                let page = current.doc.pages().get(current.next as PdfPageIndex)?;
                let text = text_inside(&page.text()?, geometry(&page)?.bounds);
                if text.chars().filter(|c| c.is_alphanumeric()).take(FEW_LETTERS).count() < FEW_LETTERS
                    && page.objects().iter().any(|o| {
                        matches!(o.object_type(), PdfPageObjectType::Image | PdfPageObjectType::XObjectForm)
                    })
                {
                    current.record.scans.push(current.next as u32);
                }
                current.record.body.push_str(&text);
                current.record.body.push('\n');
                for contents in page.annotations().iter().filter_map(|a| a.contents()) {
                    current.record.notes.push_str(&contents);
                    current.record.notes.push('\n');
                }
                Ok(())
            });
            current.next += 1;
            self.indexing = Some(current);
            return;
        }
        let _ = self.index.put(&current.path, current.stamp, &current.record);
        self.indexed(current.left);
    }

    fn indexed(&self, left: usize) {
        // Un scan qui vient d'arriver est lu sans attendre la fin de l'index.
        if left == 0 || left.is_multiple_of(50) {
            let _ = self.unread.try_send(());
        }
        if left == 0 {
            self.shared.send(Event::Indexing { left: 0 });
        }
    }
}

fn pick_pdf(q: &mut Queue, resume: bool) -> Option<PdfWork> {
    if let Some(job) = q.jobs.pop_front() {
        return Some(PdfWork::Job(job));
    }
    let page = q
        .pages
        .iter()
        .find(|k| Kind::of(&k.path) == Kind::Pdf && !q.busy_pages.contains(*k))
        .cloned();
    if let Some(key) = page {
        q.busy_pages.insert(key.clone());
        return Some(PdfWork::Page(key));
    }
    if let Some(find) = &mut q.find {
        let page = find.order.pop_front();
        let last = find.order.is_empty();
        let work = page.map(|page| PdfWork::Find(find.path.clone(), find.stamp, find.query.clone(), find.rules, page, last));
        if last {
            q.find = None;
        }
        if work.is_some() {
            return work;
        }
    }
    if !q.pdf_thumbs.is_empty() {
        return Some(PdfWork::Thumb(q.pdf_thumbs.remove(0)));
    }
    if let Some(scan) = q.scans.pop_front() {
        return Some(PdfWork::Scan(scan));
    }
    if resume {
        return Some(PdfWork::IndexPage);
    }
    let (path, stamp) = q.index.pop_front()?;
    Some(PdfWork::Index(path, stamp, q.index.len()))
}

fn thumbnail(page: &PdfPage) -> Result<RgbImage> {
    let (w, h) = (page.width().value.max(1.0), page.height().value.max(1.0));
    let scale = thumbs::SIZE as f32 / w.max(h);
    let side = |v: f32| (v * scale).round().max(1.0) as Pixels;
    let image = render(page, PdfRenderConfig::new().set_fixed_size(side(w), side(h)))?;
    Ok(DynamicImage::ImageRgba8(image).into_rgb8())
}

fn render(page: &PdfPage, config: PdfRenderConfig) -> Result<RgbaImage> {
    let bitmap = page.render_with_config(&config)?;
    RgbaImage::from_raw(bitmap.width() as u32, bitmap.height() as u32, bitmap.as_rgba_bytes())
        .context("rendu incomplet")
}

/// `PdfPageText::all` suppose que la page commence en (0, 0) : faux dès qu'elle est recadrée.
/// Mots d'une page dans l'ordre du fichier, avec leur place, leur taille et leur graisse.
fn placed(page: &PdfPage) -> Result<Vec<Placed>> {
    let geom = geometry(page)?;
    let [w, h] = geom.display_size();
    let text = page.text()?;
    let mut words: Vec<Placed> = Vec::new();
    let mut open = false;
    for char in text.chars().iter() {
        let Some(letter) = char.unicode_char().filter(|c| !c.is_whitespace() && !c.is_control()) else {
            open = false;
            continue;
        };
        let Ok(area) = char.loose_bounds() else { continue };
        let area = geom.rect_to_view(rect(&area));
        let area = Rect { x0: area.x0 * w, y0: area.y0 * h, x1: area.x1 * w, y1: area.y1 * h };
        let size = char.scaled_font_size().value.abs();
        // Des mots peuvent se suivre sans espace entre eux, mais plus loin ou plus bas.
        let next = words.last_mut().filter(|last| {
            let near = area.x0 - last.area.x1 < 0.25 * size && area.x1 > last.area.x0;
            open && near && (area.y0 - last.area.y0).abs() < 0.5 * size
        });
        match next {
            Some(word) => {
                word.text.push(letter);
                word.area = Rect::from_points(
                    [word.area.x0.min(area.x0), word.area.y0.min(area.y0)],
                    [word.area.x1.max(area.x1), word.area.y1.max(area.y1)],
                );
            }
            None => {
                let name = char.font_name().to_lowercase();
                let bold = name.contains("bold") || name.contains("black") || char.font_is_bold_reenforced();
                let italic = name.contains("italic") || name.contains("oblique") || char.font_is_italic();
                let size = if size > 0.5 { size } else { area.height() };
                words.push(Placed { text: letter.into(), area, size, bold, italic });
            }
        }
        open = true;
    }
    Ok(words)
}

fn text_inside(text: &PdfPageText, area: Rect) -> String {
    text.inside_rect(PdfRect::new_from_values(area.y0, area.x0, area.y1, area.x1))
}

fn rect(r: &PdfRect) -> Rect {
    Rect::from_points([r.left().value, r.bottom().value], [r.right().value, r.top().value])
}

/// Déduit la zone visible de la conversion faite par PDFium lui-même : elle tient
/// compte des attributs hérités et des boîtes mal formées.
fn geometry(page: &PdfPage) -> Result<PageGeom> {
    const SIDE: Pixels = 10_000;
    let config = PdfRenderConfig::new().set_fixed_size(SIDE, SIDE);
    let corner = |x, y| -> Result<[f32; 2]> {
        let (x, y) = page.pixels_to_points(x, y, &config)?;
        Ok([x.value, y.value])
    };
    let bounds = Rect::from_points(corner(0, 0)?, corner(SIDE, SIDE)?);
    let rotation = match page.rotation()? {
        PdfPageRenderRotation::None => 0,
        PdfPageRenderRotation::Degrees90 => 90,
        PdfPageRenderRotation::Degrees180 => 180,
        PdfPageRenderRotation::Degrees270 => 270,
    };
    Ok(PageGeom { bounds, rotation })
}

/// Signets, dans l'ordre où ils se lisent. Un fichier abîmé peut en faire une boucle.
fn marks(doc: &PdfDocument) -> Vec<Mark> {
    const MOST: usize = 5000;
    let mut marks = Vec::new();
    let mut open: Vec<(usize, PdfBookmark)> = doc.bookmarks().root().map(|b| (0, b)).into_iter().collect();
    while let Some((depth, mark)) = open.pop() {
        if marks.len() == MOST {
            break;
        }
        let page = match target(mark.destination(), mark.action()) {
            Some(Target::Page(page)) => Some(page),
            _ => None,
        };
        marks.push(Mark { title: mark.title().unwrap_or_default(), depth, page });
        open.extend(mark.next_sibling().map(|next| (depth, next)));
        if depth < 12 {
            open.extend(mark.first_child().map(|child| (depth + 1, child)));
        }
    }
    marks
}

/// Où mène un lien. Rien pour ce qui lancerait un programme ou ouvrirait un autre fichier.
fn target(destination: Option<PdfDestination>, action: Option<PdfAction>) -> Option<Target> {
    let page = |d: PdfDestination| Some(Target::Page(usize::try_from(d.page_index().ok()?).ok()?));
    if let Some(found) = destination.and_then(page) {
        return Some(found);
    }
    let action = action?;
    if let Some(local) = action.as_local_destination_action() {
        return page(local.destination().ok()?);
    }
    let address = action.as_uri_action()?.uri().ok()?;
    let start = address.to_ascii_lowercase();
    ["http://", "https://", "mailto:"].iter().any(|s| start.starts_with(s)).then_some(Target::Web(address))
}

fn info(doc: &PdfDocument) -> Info {
    let get = |tag| doc.metadata().get(tag).map(|t| t.value().to_owned()).unwrap_or_default();
    Info {
        title: get(PdfDocumentMetadataTagType::Title),
        author: get(PdfDocumentMetadataTagType::Author),
        subject: get(PdfDocumentMetadataTagType::Subject),
        keywords: get(PdfDocumentMetadataTagType::Keywords),
        custom: None,
    }
}
