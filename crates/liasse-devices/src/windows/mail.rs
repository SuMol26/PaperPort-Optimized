//! Nouveau courriel avec des pièces jointes, dans le logiciel de messagerie de la personne.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use windows::Win32::Foundation::FreeLibrary;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Mapi::{LPMAPISENDMAILW, MAPI_TO, MapiFileDescW, MapiMessageW, MapiRecipDescW};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use windows::core::{PWSTR, s, w};

use super::registry;
use crate::Mail;

const MAPI_LOGON_UI: u32 = 0x1;
const MAPI_DIALOG: u32 = 0x8;
const ABORTED: u32 = 1;

/// Le logiciel de messagerie par défaut sait recevoir un document d'un autre programme.
/// Le nouvel Outlook et les messageries web ne savent pas.
pub fn ready() -> bool {
    const CLIENTS: &str = r"Software\Clients\Mail";
    let name = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].into_iter().find_map(|root| registry::text(root, CLIENTS, ""));
    name.filter(|n| !n.is_empty()).is_some_and(|name| {
        let key = format!(r"{CLIENTS}\{name}");
        ["DLLPathEx", "DLLPath"].iter().any(|value| {
            [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
                .into_iter()
                .filter_map(|root| registry::text(root, &key, value))
                .any(|library| {
                    let path = Path::new(&library);
                    !library.is_empty() && (path.is_relative() || path.exists())
                })
        })
    })
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Montre le message, prêt à relire et à envoyer. Rien ne part sans la personne. Attend
/// qu'elle ait fini : à appeler sur un fil à part.
pub fn compose(mail: &Mail, files: &[PathBuf]) -> Result<()> {
    let mut subject = wide(&mail.subject);
    let mut body = wide(&mail.body);
    let mut paths: Vec<Vec<u16>> = files.iter().map(|p| wide(&p.to_string_lossy())).collect();
    let mut names: Vec<Vec<u16>> =
        files.iter().map(|p| wide(&p.file_name().unwrap_or_default().to_string_lossy())).collect();
    let mut attached: Vec<MapiFileDescW> = paths
        .iter_mut()
        .zip(&mut names)
        .map(|(path, name)| MapiFileDescW {
            nPosition: u32::MAX,
            lpszPathName: PWSTR(path.as_mut_ptr()),
            lpszFileName: PWSTR(name.as_mut_ptr()),
            ..Default::default()
        })
        .collect();
    let mut to = wide(&mail.to);
    let mut address = wide(&format!("SMTP:{}", mail.to));
    let mut recipient = MapiRecipDescW {
        ulRecipClass: MAPI_TO,
        lpszName: PWSTR(to.as_mut_ptr()),
        lpszAddress: PWSTR(address.as_mut_ptr()),
        ..Default::default()
    };
    let known = !mail.to.is_empty();
    let message = MapiMessageW {
        lpszSubject: PWSTR(subject.as_mut_ptr()),
        lpszNoteText: PWSTR(body.as_mut_ptr()),
        nRecipCount: known.into(),
        lpRecips: if known { &mut recipient } else { std::ptr::null_mut() },
        nFileCount: attached.len() as u32,
        lpFiles: attached.as_mut_ptr(),
        ..Default::default()
    };
    // SAFETY : tout ce que désigne `message` vit jusqu'à la fin de l'appel, qui attend la
    // fermeture du message. La fonction a la signature publiée par Microsoft.
    let status = unsafe {
        let library = LoadLibraryW(w!("mapi32.dll"))?;
        let send: LPMAPISENDMAILW = std::mem::transmute(GetProcAddress(library, s!("MAPISendMailW")));
        let status = send.context("Aucune messagerie.").map(|send| send(0, 0, &message, MAPI_DIALOG | MAPI_LOGON_UI, 0));
        let _ = FreeLibrary(library);
        status?
    };
    match status {
        0 | ABORTED => Ok(()),
        code => bail!("La messagerie n'a pas ouvert le message (code {code})."),
    }
}

/// Programme installé, d'après son nom : « winword.exe ».
pub fn program(name: &str) -> Option<PathBuf> {
    let key = format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{name}");
    let listed = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].into_iter().find_map(|root| registry::text(root, &key, ""));
    let path = listed.map(|p| PathBuf::from(p.trim_matches('"')));
    let system = || std::env::var_os("SystemRoot").map(|root| Path::new(&root).join("System32").join(name));
    path.filter(|p| p.exists()).or_else(|| system().filter(|p| p.exists()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_found_by_name() {
        assert!(program("notepad.exe").is_some());
        assert!(program("ce-programme-n-existe-pas.exe").is_none());
        // Sans messagerie, ou avec : la question ne plante pas.
        let _ = ready();
    }

    /// Le message est bien formé pour Windows, sans rien ouvrir : la fonction existe.
    #[test]
    fn windows_offers_the_function() {
        let found = unsafe {
            let library = LoadLibraryW(w!("mapi32.dll")).unwrap();
            GetProcAddress(library, s!("MAPISendMailW")).is_some()
        };
        assert!(found);
    }
}
