//! Impression par la boîte de dialogue et les pilotes de Windows.

use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use image::RgbImage;
use windows::Win32::Foundation::{GlobalFree, HWND};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDCW, DIB_RGB_COLORS, DeleteDC, GetDeviceCaps, HALFTONE, HDC, HORZRES,
    LOGPIXELSX, SRCCOPY, SetBrushOrgEx, SetStretchBltMode, StretchDIBits, VERTRES,
};
use windows::Win32::Storage::Xps::{AbortDoc, DOCINFOW, EndDoc, EndPage, StartDocW, StartPage};
use windows::Win32::UI::Controls::Dialogs::{
    CommDlgExtendedError, PD_NOSELECTION, PD_PAGENUMS, PD_RETURNDC, PD_USEDEVMODECOPIESANDCOLLATE, PRINTDLGW,
    PrintDlgW,
};
use windows::core::{HSTRING, PCWSTR, w};

pub struct Printer {
    dc: HDC,
    started: bool,
}

pub struct Choice {
    pub printer: Printer,
    /// Première et dernière page, à partir de 1.
    pub range: Option<(u32, u32)>,
}

/// Montre la boîte d'impression de Windows : imprimante, propriétés, pages, copies.
/// Rend `None` si la personne annule.
pub fn choose(owner: isize, pages: u32) -> Result<Option<Choice>> {
    let last = pages.min(u16::MAX.into()) as u16;
    let mut dialog = PRINTDLGW {
        lStructSize: size_of::<PRINTDLGW>() as u32,
        hwndOwner: HWND(owner as *mut _),
        Flags: PD_RETURNDC | PD_USEDEVMODECOPIESANDCOLLATE | PD_NOSELECTION,
        nMinPage: 1,
        nMaxPage: last,
        nFromPage: 1,
        nToPage: last,
        nCopies: 1,
        ..Default::default()
    };
    // SAFETY : structure complète, vivante pendant tout l'appel ; les blocs rendus sont à nous.
    let accepted = unsafe {
        let accepted = PrintDlgW(&mut dialog).as_bool();
        for block in [dialog.hDevMode, dialog.hDevNames] {
            if !block.is_invalid() {
                let _ = GlobalFree(Some(block));
            }
        }
        accepted
    };
    if !accepted {
        // SAFETY : simple lecture de la dernière erreur de ce fil.
        let code = unsafe { CommDlgExtendedError() }.0;
        ensure!(code == 0, "Aucune imprimante n'est disponible (code {code}).");
        return Ok(None);
    }
    ensure!(!dialog.hDC.is_invalid(), "Cette imprimante ne répond pas.");
    let (from, to) = (dialog.nFromPage, dialog.nToPage);
    let range = dialog.Flags.contains(PD_PAGENUMS).then(|| (from.min(to).into(), from.max(to).into()));
    Ok(Some(Choice { printer: Printer { dc: dialog.hDC, started: false }, range }))
}

impl Printer {
    /// Imprimante connue par son nom, avec ses réglages habituels.
    pub fn open(name: &str) -> Result<Self> {
        // SAFETY : les chaînes vivent pendant l'appel.
        let dc = unsafe { CreateDCW(w!("WINSPOOL"), &HSTRING::from(name), PCWSTR::null(), None) };
        ensure!(!dc.is_invalid(), "Imprimante introuvable : {name}");
        Ok(Self { dc, started: false })
    }

    fn caps(&self, index: windows::Win32::Graphics::Gdi::GET_DEVICE_CAPS_INDEX) -> u32 {
        // SAFETY : `dc` reste valable jusqu'à la destruction.
        unsafe { GetDeviceCaps(Some(self.dc), index) }.max(1) as u32
    }

    /// Zone imprimable, en pixels, à 300 points par pouce au plus : au-delà, l'œil ne voit
    /// pas la différence et l'impression ralentit.
    pub fn area(&self) -> [u32; 2] {
        let scale = (300.0 / self.caps(LOGPIXELSX) as f32).min(1.0);
        [HORZRES, VERTRES].map(|side| (self.caps(side) as f32 * scale).round().max(1.0) as u32)
    }

    /// `file` : imprime dans un fichier, pour les imprimantes qui le permettent.
    pub fn start(&mut self, title: &str, file: Option<&Path>) -> Result<()> {
        let title = HSTRING::from(title);
        let file = file.map(|f| HSTRING::from(f.as_os_str()));
        let document = DOCINFOW {
            cbSize: size_of::<DOCINFOW>() as i32,
            lpszDocName: PCWSTR(title.as_ptr()),
            lpszOutput: file.as_ref().map_or(PCWSTR::null(), |f| PCWSTR(f.as_ptr())),
            ..Default::default()
        };
        // SAFETY : la structure et ses chaînes vivent pendant l'appel.
        if unsafe { StartDocW(self.dc, &document) } <= 0 {
            bail!("L'impression n'a pas pu commencer.");
        }
        self.started = true;
        Ok(())
    }

    /// Imprime une page : l'image est centrée, à la plus grande taille qui tient sur la feuille.
    pub fn page(&mut self, image: &RgbImage) -> Result<()> {
        let (width, height) = (image.width(), image.height());
        let row = (width as usize * 3).next_multiple_of(4);
        // Lignes de bas en haut, en bleu, vert, rouge : la forme que tous les pilotes acceptent.
        let mut pixels = vec![0u8; row * height as usize];
        for (from, to) in image.as_raw().chunks_exact(width as usize * 3).rev().zip(pixels.chunks_exact_mut(row)) {
            for (from, to) in from.chunks_exact(3).zip(to.chunks_exact_mut(3)) {
                to.copy_from_slice(&[from[2], from[1], from[0]]);
            }
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: height as i32,
                biPlanes: 1,
                biBitCount: 24,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let [paper_width, paper_height] = [HORZRES, VERTRES].map(|side| self.caps(side) as f32);
        let scale = (paper_width / width as f32).min(paper_height / height as f32);
        let (w, h) = ((width as f32 * scale) as i32, (height as f32 * scale) as i32);
        let (x, y) = ((paper_width as i32 - w) / 2, (paper_height as i32 - h) / 2);
        // SAFETY : `pixels` contient `height` lignes de `row` octets, comme `info` l'annonce.
        let drawn = unsafe {
            ensure!(StartPage(self.dc) > 0, "L'imprimante a refusé la page.");
            SetStretchBltMode(self.dc, HALFTONE);
            let _ = SetBrushOrgEx(self.dc, 0, 0, None);
            let drawn = StretchDIBits(
                self.dc,
                x,
                y,
                w,
                h,
                0,
                0,
                width as i32,
                height as i32,
                Some(pixels.as_ptr().cast()),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            ensure!(EndPage(self.dc) > 0, "L'impression a été interrompue.");
            drawn
        };
        ensure!(drawn != 0, "La page n'a pas pu être envoyée à l'imprimante.");
        Ok(())
    }

    pub fn finish(mut self) -> Result<()> {
        self.started = false;
        // SAFETY : `dc` est valable et un document y est commencé.
        (unsafe { EndDoc(self.dc) } > 0).then_some(()).context("L'impression ne s'est pas terminée.")
    }
}

impl Drop for Printer {
    fn drop(&mut self) {
        // SAFETY : `dc` nous appartient et n'est plus utilisé ensuite.
        unsafe {
            if self.started {
                AbortDoc(self.dc);
            }
            let _ = DeleteDC(self.dc);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Imprime pour de vrai, dans un fichier. L'imprimante PDF de Windows est facultative :
    /// sans elle, il n'y a rien à essayer.
    #[test]
    fn two_pages_are_printed_to_a_file() {
        let Ok(mut printer) = Printer::open("Microsoft Print to PDF") else {
            println!("SANS IMPRIMANTE PDF : impression non essayée");
            return;
        };
        let file = std::env::temp_dir().join(format!("liasse-{}.pdf", std::process::id()));
        let [width, height] = printer.area();
        assert!(width > 1000 && height > 1000, "{width} x {height}");
        printer.start("Essai", Some(&file)).unwrap();
        for shade in [80, 160] {
            printer.page(&RgbImage::from_pixel(width / 2, height / 2, image::Rgb([shade, 40, 200]))).unwrap();
        }
        printer.finish().unwrap();
        // Le service d'impression écrit le fichier après coup.
        let start = std::time::Instant::now();
        while std::fs::read(&file).map_or(true, |b| !b.starts_with(b"%PDF")) {
            assert!(start.elapsed().as_secs() < 60, "aucun PDF imprimé");
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        println!("IMPRESSION ESSAYÉE : {} octets", std::fs::metadata(&file).unwrap().len());
        let _ = std::fs::remove_file(&file);
    }
}
