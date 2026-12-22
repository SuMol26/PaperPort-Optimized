//! Lecture des dossiers en arrière-plan, et surveillance du dossier affiché.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use liasse_core::library::{self, Item};

pub enum Request {
    /// Dossier affiché : relu toutes les deux secondes.
    Watch(PathBuf),
    /// Dossier déplié dans l'arbre.
    Children(PathBuf),
    /// Tout relire maintenant.
    Refresh,
}

#[derive(Clone, PartialEq)]
pub struct Listing {
    pub items: Result<Vec<Item>, String>,
    pub folders: Vec<PathBuf>,
    /// Couleur donnée à chacun dans PaperPort.
    pub colors: Vec<Option<[u8; 3]>>,
}

pub struct Scanner {
    pub requests: Sender<Request>,
    pub listings: Receiver<(PathBuf, Listing)>,
}

const PERIOD: Duration = Duration::from_secs(2);

impl Scanner {
    pub fn start(notify: impl Fn() + Send + 'static) -> Self {
        let (requests, inbox) = unbounded();
        let (outbox, listings) = unbounded();
        std::thread::spawn(move || {
            let mut known: HashMap<PathBuf, Listing> = HashMap::new();
            let mut watched: Option<PathBuf> = None;
            loop {
                let request = match inbox.recv_timeout(PERIOD) {
                    Ok(request) => Some(request),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                };
                let (folders, always) = match request {
                    Some(Request::Watch(path)) => {
                        watched = Some(path.clone());
                        (vec![path], true)
                    }
                    Some(Request::Children(path)) => (vec![path], true),
                    Some(Request::Refresh) => (known.keys().cloned().collect(), false),
                    None => (watched.iter().cloned().collect(), false),
                };
                for path in folders {
                    let folders = library::list_folders(&path);
                    let listing = Listing {
                        items: library::list_items(&path).map_err(|e| format!("{e:#}")),
                        colors: folders.iter().map(|f| library::paperport_color(f)).collect(),
                        folders,
                    };
                    if always || known.get(&path) != Some(&listing) {
                        known.insert(path.clone(), listing.clone());
                        if outbox.send((path, listing)).is_err() {
                            return;
                        }
                        notify();
                    }
                }
            }
        });
        Self { requests, listings }
    }
}
