//! Mise à jour depuis l'application : chercher, installer, rouvrir.

use std::path::PathBuf;
use std::sync::OnceLock;

use anyhow::{Context as _, Result};
use egui::{ViewportCommand, ViewportId};
use liasse_core::update::{self, Release};
use liasse_devices::net;

use crate::app::App;

#[derive(Default)]
pub enum State {
    #[default]
    Idle,
    /// Au lancement, en silence.
    Looking,
    Offered(Release),
    /// Demandée : cherche, télécharge puis installe.
    Installing,
}

pub enum News {
    Looked(Result<Option<Release>>),
    Installed(Result<Option<PathBuf>>),
}

/// Programme à ouvrir une fois celui-ci fermé.
static NEXT: OnceLock<PathBuf> = OnceLock::new();

const CURRENT: &str = env!("CARGO_PKG_VERSION");

impl State {
    pub fn idle(&self) -> bool {
        !matches!(self, Self::Installing)
    }

    pub fn offered(&self) -> bool {
        matches!(self, Self::Offered(_))
    }

    pub fn message(&self) -> Option<String> {
        match self {
            Self::Offered(release) => Some(format!("La version {} de Liasse est disponible.", release.version)),
            Self::Installing => Some("Mise à jour en cours. Liasse va se fermer, puis se rouvrir.".into()),
            _ => None,
        }
    }
}

fn look() -> Result<Option<Release>> {
    update::newer(&net::get(update::LATEST)?, CURRENT)
}

fn install(release: Option<Release>) -> Result<Option<PathBuf>> {
    let release = match release {
        Some(release) => Some(release),
        None => look()?,
    };
    let Some(release) = release else { return Ok(None) };
    let exe = std::env::current_exe()?;
    let folder = exe.parent().context("dossier du programme introuvable")?;
    update::install(&net::get(&release.url)?, &release, folder).map(Some)
}

/// Efface l'ancien programme, une fois qu'il est vraiment fermé.
pub fn clean() {
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(5));
        if let Some(folder) = std::env::current_exe().ok().as_deref().and_then(std::path::Path::parent) {
            update::clean(folder);
        }
    });
}

/// Ouvre la nouvelle version, si une mise à jour vient d'être installée.
pub fn restart() {
    if let Some(exe) = NEXT.get() {
        let _ = std::process::Command::new(exe).spawn();
    }
}

impl App {
    pub fn look_for_update(&mut self) {
        self.update = State::Looking;
        let post = self.post.clone();
        std::thread::spawn(move || post.update(News::Looked(look())));
    }

    /// Installe la dernière version. La cherche d'abord si ce n'est pas déjà fait.
    pub fn update_now(&mut self) {
        let release = match std::mem::replace(&mut self.update, State::Installing) {
            State::Offered(release) => Some(release),
            _ => None,
        };
        let post = self.post.clone();
        std::thread::spawn(move || post.update(News::Installed(install(release))));
    }

    pub fn update_news(&mut self, news: News) {
        match news {
            // Sans réseau, le lancement continue comme si de rien n'était.
            News::Looked(found) => {
                if matches!(self.update, State::Looking) {
                    self.update = found.ok().flatten().map_or(State::Idle, State::Offered);
                }
            }
            News::Installed(Ok(Some(exe))) => {
                let _ = NEXT.set(exe);
                // La fermeture attend l'opération en cours et écrit les dernières annotations.
                self.ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
            }
            News::Installed(Ok(None)) => {
                self.update = State::Idle;
                self.toast(format!("Vous avez déjà la dernière version ({CURRENT})."), false);
            }
            News::Installed(Err(e)) => {
                self.update = State::Idle;
                self.toast(format!("La mise à jour n'a pas pu se faire. {e:#}"), true);
            }
        }
    }
}
