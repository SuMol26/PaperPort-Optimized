//! Fichiers dans le presse-papiers, comme l'Explorateur, et fenêtre des propriétés.

use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::{CF_HDROP, CF_UNICODETEXT};
use windows::Win32::UI::Shell::{CFSTR_PREFERREDDROPEFFECT, DragQueryFileW, HDROP, IShellLinkW, SHObjectProperties, SHOP_FILEPATH, ShellLink};
use windows::core::{HSTRING, Interface, PCWSTR};

use super::com::Com;

const COPY: u8 = 1;
const MOVE: u8 = 2;

/// Montre les propriétés d'un fichier ou d'un dossier : partage, droits, versions précédentes.
/// À appeler depuis le fil de l'interface.
pub fn properties(path: &Path) -> Result<()> {
    let shown = unsafe { SHObjectProperties(None, SHOP_FILEPATH, &HSTRING::from(path), PCWSTR::null()) };
    ensure!(shown.as_bool(), "Windows n'a pas pu montrer les propriétés.");
    Ok(())
}

/// Crée un raccourci qui lance un programme avec ces options.
pub fn shortcut(link: &Path, program: &Path, arguments: &str) -> Result<()> {
    let _com = Com::start()?;
    // SAFETY : COM est prêt sur ce fil, et les chaînes vivent pendant les appels.
    unsafe {
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        shell.SetPath(&HSTRING::from(program))?;
        shell.SetArguments(&HSTRING::from(arguments))?;
        shell.SetIconLocation(&HSTRING::from(program), 0)?;
        shell.cast::<IPersistFile>()?.Save(&HSTRING::from(link), true)?;
    }
    Ok(())
}

/// Presse-papiers ouvert, refermé à la fin.
struct Clipboard;

impl Clipboard {
    fn open(owner: isize) -> Result<Self> {
        let owner = (owner != 0).then_some(HWND(owner as *mut _));
        let mut tries = 0;
        // Un autre programme peut le tenir quelques instants.
        while let Err(e) = unsafe { OpenClipboard(owner) } {
            tries += 1;
            if tries == 10 {
                return Err(e).context("Le presse-papiers est occupé par un autre programme.");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(Self)
    }

    fn put(&self, format: u32, bytes: &[u8]) -> Result<()> {
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len())?;
            let start = GlobalLock(memory).cast::<u8>();
            if start.is_null() {
                let _ = GlobalFree(Some(memory));
                return Err(windows::core::Error::from_thread().into());
            }
            start.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
            let _ = GlobalUnlock(memory);
            // Accepté, le bloc appartient au presse-papiers.
            if let Err(e) = SetClipboardData(format, Some(HANDLE(memory.0))) {
                let _ = GlobalFree(Some(memory));
                return Err(e.into());
            }
        }
        Ok(())
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

fn effect_format() -> u32 {
    unsafe { RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT) }
}

/// Copie ou coupe des fichiers. `owner` est la fenêtre de l'application.
pub fn copy_files(paths: &[PathBuf], cut: bool, owner: isize) -> Result<()> {
    // En-tête DROPFILES : place de la liste, point et zone inutilisés, texte en UTF-16.
    let mut list: Vec<u8> = [20u32, 0, 0, 0, 1].iter().flat_map(|n| n.to_le_bytes()).collect();
    for path in paths {
        list.extend(path.as_os_str().encode_wide().chain([0]).flat_map(u16::to_le_bytes));
    }
    list.extend([0, 0]);
    let text = paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\r\n");
    let text: Vec<u8> = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    let clipboard = Clipboard::open(owner)?;
    unsafe { EmptyClipboard()? };
    clipboard.put(CF_HDROP.0.into(), &list)?;
    clipboard.put(CF_UNICODETEXT.0.into(), &text)?;
    clipboard.put(effect_format(), &[if cut { MOVE } else { COPY }, 0, 0, 0])
}

pub fn has_files() -> bool {
    unsafe { IsClipboardFormatAvailable(CF_HDROP.0.into()) }.is_ok()
}

/// Fichiers copiés, ici ou dans l'Explorateur, et s'il faut les déplacer.
pub fn files(owner: isize) -> Result<(Vec<PathBuf>, bool)> {
    let _clipboard = Clipboard::open(owner)?;
    unsafe {
        let drop = HDROP(GetClipboardData(CF_HDROP.0.into()).context("Aucun fichier copié.")?.0);
        let count = DragQueryFileW(drop, u32::MAX, None);
        let paths = (0..count)
            .map(|i| {
                let mut name = vec![0; DragQueryFileW(drop, i, None) as usize + 1];
                let length = DragQueryFileW(drop, i, Some(&mut name)) as usize;
                PathBuf::from(std::ffi::OsString::from_wide(&name[..length]))
            })
            .collect();
        let cut = GetClipboardData(effect_format()).is_ok_and(|data| {
            let memory = HGLOBAL(data.0);
            let start = GlobalLock(memory).cast::<u8>();
            if start.is_null() || GlobalSize(memory) == 0 {
                return false;
            }
            let effect = *start;
            let _ = GlobalUnlock(memory);
            effect & MOVE != 0 && effect & COPY == 0
        });
        Ok((paths, cut))
    }
}

/// Des fichiers coupés ne se collent qu'une fois.
pub fn clear(owner: isize) -> Result<()> {
    let _clipboard = Clipboard::open(owner)?;
    unsafe { EmptyClipboard()? };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shortcut_is_created() {
        let link = std::env::temp_dir().join(format!("liasse-essai-{}.lnk", std::process::id()));
        std::thread::spawn({
            let link = link.clone();
            move || shortcut(&link, Path::new(r"C:\Windows\notepad.exe"), "--numeriser").unwrap()
        })
        .join()
        .unwrap();
        assert!(std::fs::metadata(&link).unwrap().len() > 0);
        std::fs::remove_file(link).unwrap();
    }

    #[test]
    fn files_go_through_the_clipboard() {
        let paths = [r"C:\Dossier é\a.pdf", r"C:\b c.pdf"].map(PathBuf::from);
        for cut in [false, true] {
            copy_files(&paths, cut, 0).unwrap();
            assert!(has_files());
            assert_eq!(files(0).unwrap(), (paths.to_vec(), cut));
        }
        // Ce que lirait l'Explorateur, demandé à un autre programme.
        let seen = std::process::Command::new("powershell")
            .args(["-NoProfile", "-STA", "-Command", "Add-Type -A System.Windows.Forms; [Windows.Forms.Clipboard]::GetFileDropList().Count"])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&seen.stdout).trim(), "2");
        clear(0).unwrap();
        assert!(!has_files());
    }
}
