//! Mots de passe et permissions d'un PDF, en AES 256 bits.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail, ensure};
use lopdf::encryption::crypt_filters::{Aes256CryptFilter, CryptFilter};
use lopdf::{Document, EncryptionState, EncryptionVersion, LoadOptions, Permissions};

use crate::pages;

#[derive(Clone, Debug, PartialEq)]
pub struct Protection {
    /// Demandé à l'ouverture. Vide : tout le monde peut lire.
    pub open: String,
    /// Demandé pour lever les limites. Vide : le même que pour ouvrir.
    pub master: String,
    pub print: bool,
    pub copy: bool,
    pub change: bool,
}

impl Default for Protection {
    fn default() -> Self {
        Self { open: String::new(), master: String::new(), print: true, copy: true, change: true }
    }
}

impl Protection {
    pub fn limited(&self) -> bool {
        !(self.print && self.copy && self.change)
    }

    /// Ce qui empêche de protéger ainsi, à dire à la personne.
    pub fn problem(&self) -> Option<&'static str> {
        if self.limited() && (self.master.is_empty() || self.master == self.open) {
            // Celui qui ouvre avec le mot de passe principal a tous les droits.
            return Some("Pour limiter ce qui est permis, il faut un second mot de passe, différent du premier.");
        }
        (self.open.is_empty() && self.master.is_empty()).then_some("Choisissez un mot de passe.")
    }

    fn permissions(&self) -> Permissions {
        // Les lecteurs d'écran gardent toujours l'accès au texte.
        let mut allowed = Permissions::COPYABLE_FOR_ACCESSIBILITY;
        allowed.set(Permissions::PRINTABLE | Permissions::PRINTABLE_IN_HIGH_QUALITY, self.print);
        allowed.set(Permissions::COPYABLE, self.copy);
        allowed.set(
            Permissions::MODIFIABLE | Permissions::ANNOTABLE | Permissions::FILLABLE | Permissions::ASSEMBLABLE,
            self.change,
        );
        allowed
    }
}

/// Le document s'ouvre-t-il seulement avec un mot de passe, ou garde-t-il des limites ?
pub fn is_protected(path: &Path) -> Result<bool> {
    let doc = Document::load(path)?;
    Ok(doc.is_encrypted() || doc.was_encrypted())
}

pub fn protect(path: &Path, protection: &Protection) -> Result<Vec<u8>> {
    if let Some(problem) = protection.problem() {
        bail!(problem);
    }
    let mut doc = pages::open(path)?;
    doc.prune_objects();
    doc.compress();
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(|e| anyhow!("aucun nombre au hasard disponible : {e}"))?;
    let filter: Arc<dyn CryptFilter> = Arc::new(Aes256CryptFilter);
    let master = if protection.master.is_empty() { &protection.open } else { &protection.master };
    let state = EncryptionState::try_from(EncryptionVersion::V5 {
        encrypt_metadata: true,
        crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), filter)]),
        file_encryption_key: &key,
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: master,
        user_password: &protection.open,
        permissions: protection.permissions(),
    })
    .context("ce mot de passe ne peut pas servir")?;
    doc.version = "2.0".into();
    doc.encrypt(&state)?;
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes)?;
    Ok(bytes)
}

/// Retire mot de passe et limites. `password` est celui d'ouverture ou le principal ; s'il y a
/// des limites, seul le principal les lève.
pub fn unprotect(path: &Path, password: &str) -> Result<Vec<u8>> {
    const WRONG: &str = "Ce mot de passe n'est pas le bon.";
    let bytes = std::fs::read(path).with_context(|| format!("lecture de {}", path.display()))?;
    let mut doc = Document::load_mem_with_options(&bytes, LoadOptions::with_password(password)).map_err(|e| match e {
        lopdf::Error::InvalidPassword | lopdf::Error::Decryption(_) => anyhow!(WRONG),
        e => e.into(),
    })?;
    ensure!(!doc.is_encrypted(), WRONG);
    let state = doc.encryption_state.take().context("Ce document n'est pas protégé.")?;
    // Le lecteur se contente d'un mot de passe vide quand le document s'ouvre librement : celui
    // qui a été donné reste à vérifier.
    let mut lock = Document::new();
    lock.trailer = doc.trailer.clone();
    let rules = lock.add_object(state.encode()?);
    lock.trailer.set("Encrypt", rules);
    if lock.authenticate_owner_password(password).is_err() {
        ensure!(!password.is_empty() && lock.authenticate_user_password(password).is_ok(), WRONG);
        let limited = !state.permissions().contains(Protection::default().permissions());
        ensure!(!limited, "Ce mot de passe ouvre le document, mais ne permet pas d'en lever les limites.");
    }
    pages::to_bytes(&mut doc)
}
