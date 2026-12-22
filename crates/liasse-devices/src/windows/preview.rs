//! Aperçus et icônes que Windows montre dans l'Explorateur.

use std::path::Path;

use anyhow::{Context, Result, ensure};
use image::{DynamicImage, RgbaImage};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject,
    GetDIBits, GetObjectW, HBITMAP,
};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF, SIIGBF_ICONONLY, SIIGBF_THUMBNAILONLY,
};
use windows::core::HSTRING;

use super::com::Com;

/// Aperçu du contenu : vidéo, dessin, document enregistré avec son aperçu…
pub fn thumbnail(path: &Path, side: u32) -> Result<DynamicImage> {
    shell_image(path, side, SIIGBF_THUMBNAILONLY)
}

/// Icône du programme qui ouvre ce fichier.
pub fn icon(path: &Path, side: u32) -> Result<DynamicImage> {
    shell_image(path, side, SIIGBF_ICONONLY)
}

fn shell_image(path: &Path, side: u32, flags: SIIGBF) -> Result<DynamicImage> {
    let _com = Com::start()?;
    // SAFETY : interfaces valables ; l'image rendue nous appartient, et est libérée ici.
    unsafe {
        let factory: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None)?;
        let bitmap = factory.GetImage(SIZE { cx: side as i32, cy: side as i32 }, flags)?;
        let image = pixels(bitmap);
        let _ = DeleteObject(bitmap.into());
        image
    }
}

fn pixels(bitmap: HBITMAP) -> Result<DynamicImage> {
    let mut about = BITMAP::default();
    // SAFETY : la structure a la taille annoncée.
    let read = unsafe { GetObjectW(bitmap.into(), size_of::<BITMAP>() as i32, Some((&raw mut about).cast())) };
    ensure!(read != 0 && about.bmWidth > 0 && about.bmHeight > 0, "aperçu vide");
    let (width, height) = (about.bmWidth, about.bmHeight);
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // Négatif : la première ligne est en haut.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bytes = vec![0u8; width as usize * height as usize * 4];
    // SAFETY : `bytes` contient `height` lignes de `width` pixels de quatre octets.
    let lines = unsafe {
        let dc = CreateCompatibleDC(None);
        let lines =
            GetDIBits(dc, bitmap, 0, height as u32, Some(bytes.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        let _ = DeleteDC(dc);
        lines
    };
    ensure!(lines == height, "aperçu illisible");
    // Certaines images n'ont pas de transparence et la laissent à zéro partout.
    let opaque = bytes.chunks_exact(4).all(|p| p[3] == 0);
    for pixel in bytes.chunks_exact_mut(4) {
        let [b, g, r, a] = [pixel[0], pixel[1], pixel[2], if opaque { 255 } else { pixel[3] }];
        // Couleurs déjà multipliées par la transparence.
        let plain = |c: u8| if a == 0 { 0 } else { (c as u32 * 255 / a as u32).min(255) as u8 };
        pixel.copy_from_slice(&[plain(r), plain(g), plain(b), a]);
    }
    RgbaImage::from_raw(width as u32, height as u32, bytes).map(Into::into).context("aperçu incomplet")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_gives_thumbnails_and_icons() {
        let folder = std::env::temp_dir().join(format!("liasse-apercus-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (photo, text) = (folder.join("photo.png"), folder.join("note.txt"));
        RgbaImage::from_pixel(600, 300, image::Rgba([200, 40, 20, 255])).save(&photo).unwrap();
        std::fs::write(&text, "bonjour").unwrap();
        let made = thumbnail(&photo, 384).unwrap().into_rgba8();
        assert_eq!(made.dimensions(), (384, 192));
        let [r, g, b, a] = made.get_pixel(190, 90).0;
        assert!(r > 180 && g < 70 && b < 50 && a == 255, "{r} {g} {b} {a}");
        let icon = icon(&text, 128).unwrap().into_rgba8();
        assert!(icon.pixels().any(|p| p.0[3] > 200), "icône vide");
        println!("APERÇUS DE WINDOWS : {:?}, icône {:?}", made.dimensions(), icon.dimensions());
        let _ = std::fs::remove_dir_all(&folder);
    }
}
