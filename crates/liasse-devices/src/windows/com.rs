//! Préparation de COM, le mécanisme commun aux services de Windows.

use anyhow::Result;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

/// Prépare COM pour ce fil, et le libère à la fin.
pub struct Com;

impl Com {
    pub fn start() -> Result<Self> {
        // SAFETY : chaque initialisation réussie est suivie d'une libération, dans `drop`.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;
        Ok(Self)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY : répond à l'initialisation réussie de `start`, sur le même fil.
        unsafe { CoUninitialize() };
    }
}
