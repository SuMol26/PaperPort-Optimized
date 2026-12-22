//! Dossiers affichés par PaperPort, lus dans le registre sans rien y écrire.

use std::path::PathBuf;

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW,
    RegOpenKeyExW,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

use crate::PaperPortFolder;

/// Une sous-clé `DesktopN` par dossier, avec son nom affiché et son chemin. La valeur
/// `DesktopOrder` donne l'ordre d'affichage : « 0,2,1 ».
const DESKTOPS: PCWSTR = w!(r"Software\ScanSoft\PaperPort Desktop Group\Desktops");

/// Dans l'ordre où PaperPort les affiche. Liste vide s'il n'est pas installé.
pub fn folders() -> Vec<PaperPortFolder> {
    let mut key = HKEY::default();
    // SAFETY : la clé ouverte est refermée plus bas, après son dernier usage.
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, DESKTOPS, None, KEY_READ, &mut key) } != ERROR_SUCCESS {
        return Vec::new();
    }
    let mut names = Vec::new();
    for index in 0.. {
        let mut name = [0u16; 256];
        let mut length = name.len() as u32;
        // SAFETY : `length` annonce la place disponible dans `name`.
        let status =
            unsafe { RegEnumKeyExW(key, index, Some(PWSTR(name.as_mut_ptr())), &mut length, None, None, None, None) };
        if status != ERROR_SUCCESS {
            break;
        }
        names.push(String::from_utf16_lossy(&name[..length as usize]));
    }
    // « Desktop10 » vient après « Desktop9 ».
    let order: Vec<u32> = text(key, "", w!("DesktopOrder"))
        .map(|order| order.split(',').filter_map(|n| n.trim().parse().ok()).collect())
        .unwrap_or_default();
    names.sort_by_cached_key(|name| {
        let number = name.trim_start_matches(|c: char| !c.is_ascii_digit()).parse().unwrap_or(u32::MAX);
        (order.iter().position(|&n| n == number).unwrap_or(usize::MAX), number)
    });
    let folders = names
        .iter()
        .filter_map(|desktop| {
            let path = text(key, desktop, w!("Path")).filter(|p| !p.trim().is_empty())?;
            let path = PathBuf::from(path.trim());
            let name = text(key, desktop, w!("Name")).unwrap_or_default().trim().to_owned();
            // Sans la barre finale, pour reconnaître un dossier déjà affiché.
            Some(PaperPortFolder { name, path: path.components().collect() })
        })
        .collect();
    // SAFETY : clé ouverte plus haut, plus utilisée ensuite.
    let _ = unsafe { RegCloseKey(key) };
    folders
}

fn text(key: HKEY, subkey: &str, value: PCWSTR) -> Option<String> {
    let subkey = HSTRING::from(subkey);
    let mut buffer = vec![0u16; 1024];
    let mut size = (buffer.len() * 2) as u32;
    // Les variables comme %USERPROFILE% sont remplacées par Windows.
    let kinds = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    // SAFETY : `size` annonce la place disponible, en octets.
    let status = unsafe {
        RegGetValueW(key, &subkey, value, kinds, None, Some(buffer.as_mut_ptr().cast()), Some(&mut size))
    };
    (status == ERROR_SUCCESS).then(|| {
        let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        String::from_utf16_lossy(&buffer[..end])
    })
}

#[cfg(test)]
mod tests {
    /// Sans PaperPort, ou avec : la lecture ne modifie rien et ne plante pas.
    #[test]
    fn reading_the_registry_never_panics() {
        println!("DOSSIERS PAPERPORT : {}", super::folders().len());
    }
}
