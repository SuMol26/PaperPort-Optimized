//! Lecture du registre. Rien n'y est jamais écrit.

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{HKEY, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW};
use windows::core::HSTRING;

/// Texte d'une valeur. Un nom vide est la valeur par défaut de la clé.
pub fn text(key: HKEY, subkey: &str, value: &str) -> Option<String> {
    let mut buffer = vec![0u16; 1024];
    let mut size = (buffer.len() * 2) as u32;
    // Les variables comme %USERPROFILE% sont remplacées par Windows.
    let kinds = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    // SAFETY : `size` annonce la place disponible, en octets.
    let status = unsafe {
        let place = Some(buffer.as_mut_ptr().cast());
        RegGetValueW(key, &HSTRING::from(subkey), &HSTRING::from(value), kinds, None, place, Some(&mut size))
    };
    (status == ERROR_SUCCESS).then(|| {
        let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        String::from_utf16_lossy(&buffer[..end])
    })
}
