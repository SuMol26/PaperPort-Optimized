//! Numérisation par WIA, le service de Windows que fournissent les pilotes des scanners et
//! des imprimantes multifonctions.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Devices::ImageAcquisition::*;
use windows::Win32::Foundation::{HWND, S_FALSE};
use windows::Win32::System::Com::StructuredStorage::{
    PROPSPEC, PROPSPEC_0, PROPVARIANT, PropVariantToBSTR, PropVariantToInt32,
};
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, CoCreateInstance, CoTaskMemFree, 
    IStream, STREAM_SEEK_END, STREAM_SEEK_SET,
};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{BSTR, GUID, HRESULT, implement};

use super::com::Com;
use crate::{Color, ScanSettings, ScannedPage, Scanner, Source};

/// Type d'appareil « scanner », dans les seize bits hauts de `WIA_DIP_DEV_TYPE`.
const SCANNER: i32 = 1;
const PROPERTY_ID: u32 = 1;
/// Première valeur libre pour les propriétés : exigée par `WriteMultiple`.
const FIRST_FREE: u32 = 2;

fn manager() -> Result<IWiaDevMgr2> {
    // SAFETY : COM est prêt sur ce fil.
    unsafe { CoCreateInstance(&WiaDevMgr2, None, CLSCTX_LOCAL_SERVER) }
        .context("Le service de numérisation de Windows ne répond pas.")
}

/// Lance cette commande quand on appuie sur le bouton « Numériser » du scanner. Windows peut
/// refuser, et certains fabricants gardent leurs boutons pour leur propre programme.
pub fn link_button(id: &str, command: &str) -> Result<()> {
    let _com = Com::start()?;
    let manager = manager()?;
    let (id, command) = (BSTR::from(id), BSTR::from(command));
    let [name, about, icon] = ["Liasse", "Numériser avec Liasse", "sti.dll,0"].map(BSTR::from);
    let link = |event: &GUID, flags: u32| {
        // SAFETY : les chaînes vivent pendant l'appel.
        unsafe { manager.RegisterEventCallbackProgram(flags as i32, &id, event, &command, &BSTR::new(), &name, &about, &icon) }
    };
    link(&WIA_EVENT_SCAN_IMAGE, WIA_REGISTER_EVENT_CALLBACK)
        .context("Windows n'a pas pu relier le bouton de ce scanner à Liasse.")?;
    let _ = link(&WIA_EVENT_SCAN_IMAGE, WIA_SET_DEFAULT_HANDLER);
    Ok(())
}

pub fn scanners() -> Result<Vec<Scanner>> {
    let _com = Com::start()?;
    let manager = manager()?;
    let mut found = Vec::new();
    // SAFETY : interfaces valables ; `next` et `count` vivent pendant l'appel.
    unsafe {
        let devices = manager.EnumDeviceInfo(WIA_DEVINFO_ENUM_LOCAL as i32)?;
        loop {
            let (mut next, mut count) = (None, 0);
            if devices.Next(1, &mut next, &mut count).is_err() || count == 0 {
                break;
            }
            let Some(device) = next else { break };
            // Les appareils photo passent par le même service.
            if number(&device, WIA_DIP_DEV_TYPE).is_some_and(|kind| kind >> 16 != SCANNER) {
                continue;
            }
            if let Some(id) = string(&device, WIA_DIP_DEV_ID) {
                let name = string(&device, WIA_DIP_DEV_NAME).unwrap_or_else(|| "Scanner".into());
                found.push(Scanner { id, name });
            }
        }
    }
    Ok(found)
}

/// Numérise une page de la vitre, ou toutes celles du chargeur. `page` les reçoit une à une.
pub fn scan(
    id: &str,
    settings: ScanSettings,
    cancel: &AtomicBool,
    page: &mut (dyn FnMut(ScannedPage) -> Result<()> + Send),
) -> Result<()> {
    let _com = Com::start()?;
    let manager = manager()?;
    // SAFETY : interfaces valables pendant tout le bloc.
    let device = unsafe { manager.CreateDevice(0, &BSTR::from(id)) }.map_err(|e| explain(e.code()))?;
    let (item, feeder) = source(&device, settings.source)?;
    let store: IWiaPropertyStorage = windows::core::Interface::cast(&item)?;
    let resolution = configure(&store, settings, feeder)?;

    let (pages, result) = std::thread::scope(|scope| {
        // Chaque page est convertie dès son arrivée : une longue série ne remplit pas la
        // mémoire, et le scanner n'attend que si deux pages sont déjà en retard.
        let (sender, arrived) = std::sync::mpsc::sync_channel::<Vec<u8>>(2);
        let convert = scope.spawn(move || -> Result<usize> {
            let mut pages = 0;
            for bytes in arrived {
                let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Bmp)
                    .context("Le scanner a envoyé une image illisible.")?;
                let image = match settings.color {
                    Color::Color => image,
                    Color::Gray | Color::BlackAndWhite => image.into_luma8().into(),
                };
                page(ScannedPage { image, resolution })?;
                pages += 1;
            }
            Ok(pages)
        });
        let reception = Rc::new(RefCell::new(Reception { stream: None, sender: Some(sender) }));
        // SAFETY : COM garde l'objet de retour en vie, et ne l'appelle que pendant `Download`.
        let result = unsafe {
            let callback: IWiaTransferCallback =
                Callback { reception: reception.clone(), cancel: cancel as *const AtomicBool }.into();
            windows::core::Interface::cast::<IWiaTransfer>(&item).and_then(|t| t.Download(0, &callback))
        };
        let mut reception = reception.borrow_mut();
        if result.is_ok() {
            reception.deliver();
        }
        // Une page commencée mais jamais finie est perdue ; les autres restent.
        reception.sender = None;
        (convert.join().unwrap_or_else(|_| Err(anyhow!("Le scanner a envoyé une image illisible."))), result)
    });
    let pages = pages?;
    match result {
        // Le chargeur s'est vidé : c'est la fin normale d'une série.
        Err(e) if e.code() == WIA_ERROR_PAPER_EMPTY && pages > 0 => Ok(()),
        _ if cancel.load(Ordering::Relaxed) => Ok(()),
        Err(e) => Err(explain(e.code())),
        Ok(()) if pages == 0 => bail!("Le scanner n'a envoyé aucune page."),
        Ok(()) => Ok(()),
    }
}

/// Laisse la fenêtre du fabricant, ou celle de Windows, faire tous les réglages.
pub fn scan_with_dialog(id: &str, owner: isize, folder: &Path) -> Result<Vec<PathBuf>> {
    let _com = Com::start()?;
    let manager = manager()?;
    let (mut count, mut paths, mut item) = (0, std::ptr::null_mut::<BSTR>(), None);
    // SAFETY : les adresses de retour vivent pendant l'appel ; le tableau rendu nous appartient.
    unsafe {
        let folder = BSTR::from(folder.to_string_lossy().as_ref());
        let owner = HWND(owner as *mut _);
        let result = manager.GetImageDlg(
            0,
            &BSTR::from(id),
            owner,
            &folder,
            &BSTR::from("page"),
            &mut count,
            &mut paths,
            &mut item,
        );
        let mut found = Vec::new();
        if !paths.is_null() {
            for i in 0..count.max(0) as usize {
                found.push(PathBuf::from(std::ptr::read(paths.add(i)).to_string()));
            }
            CoTaskMemFree(Some(paths.cast()));
        }
        // Fenêtre fermée sans numériser : aucune page, et ce n'est pas une erreur.
        match result {
            Err(e) if found.is_empty() => Err(explain(e.code())),
            _ => Ok(found),
        }
    }
}

/// Vitre ou chargeur, selon le réglage et ce que l'appareil possède.
fn source(device: &IWiaItem2, wanted: Source) -> Result<(IWiaItem2, bool)> {
    let (mut glass, mut feeder) = (None, None);
    // SAFETY : interfaces valables ; `next` et `count` vivent pendant l'appel.
    unsafe {
        let children = device.EnumChildItems(None)?;
        loop {
            let (mut next, mut count) = (None, 0);
            if children.Next(1, &mut next, &mut count).is_err() || count == 0 {
                break;
            }
            let Some(item) = next else { break };
            match item.GetItemCategory() {
                Ok(WIA_CATEGORY_FEEDER) => feeder = feeder.or(Some(item)),
                Ok(WIA_CATEGORY_FLATBED) => glass = glass.or(Some(item)),
                _ => {}
            }
        }
    }
    let loaded = || {
        let store: Option<IWiaPropertyStorage> = windows::core::Interface::cast(device).ok();
        store.and_then(|s| number(&s, WIA_DPS_DOCUMENT_HANDLING_STATUS)).is_some_and(|s| s & FEED_READY as i32 != 0)
    };
    match (wanted, glass, feeder) {
        (Source::Auto, Some(_), Some(feeder)) if loaded() => Ok((feeder, true)),
        (Source::Auto | Source::Glass, Some(glass), _) => Ok((glass, false)),
        (Source::Auto | Source::Feeder | Source::FeederBothSides, _, Some(feeder)) => Ok((feeder, true)),
        (Source::Glass, None, _) => bail!("Ce scanner n'a pas de vitre. Choisissez le chargeur."),
        (Source::Feeder | Source::FeederBothSides, _, None) => {
            bail!("Ce scanner n'a pas de chargeur. Choisissez la vitre.")
        }
        (Source::Auto, None, None) => bail!("Ce scanner ne propose aucune source de papier."),
    }
}

/// Applique les réglages un par un : un scanner a le droit d'en refuser. Rend la résolution
/// réellement retenue.
fn configure(store: &IWiaPropertyStorage, settings: ScanSettings, feeder: bool) -> Result<u32> {
    write(store, WIA_IPA_FORMAT, WiaImgFmt_BMP.into())
        .map_err(|_| anyhow!("Ce scanner n'accepte pas le format demandé. Essayez avec sa propre fenêtre."))?;
    let kind = match settings.color {
        Color::BlackAndWhite => WIA_DATA_THRESHOLD,
        Color::Gray => WIA_DATA_GRAYSCALE,
        Color::Color => WIA_DATA_COLOR,
    };
    let _ = write(store, WIA_IPA_DATATYPE, (kind as i32).into());
    if feeder {
        let sides = if settings.source == Source::FeederBothSides { DUPLEX } else { FRONT_ONLY };
        let accepted = write(store, WIA_IPS_DOCUMENT_HANDLING_SELECT, (sides as i32).into());
        if accepted.is_err() && settings.source == Source::FeederBothSides {
            bail!("Ce scanner ne sait pas numériser les deux faces à la suite.");
        }
        // Zéro : jusqu'à la dernière feuille.
        let _ = write(store, WIA_IPS_PAGES, 0i32.into());
    }
    // Résolution demandée, sinon la première que l'appareil accepte.
    for resolution in [settings.resolution, 300, 200, 150, 600] {
        if write(store, WIA_IPS_XRES, (resolution as i32).into()).is_ok() {
            let _ = write(store, WIA_IPS_YRES, (resolution as i32).into());
            break;
        }
    }
    let resolution = number(store, WIA_IPS_XRES).filter(|&r| r > 0).unwrap_or(settings.resolution as i32) as u32;
    let limit = |id| number(store, id).filter(|&v| v > 0).map(|v| v as u32);
    let limits = [limit(WIA_IPS_MAX_HORIZONTAL_SIZE), limit(WIA_IPS_MAX_VERTICAL_SIZE)];
    let _ = write(store, WIA_IPS_XPOS, 0i32.into());
    let _ = write(store, WIA_IPS_YPOS, 0i32.into());
    for (side, id) in [WIA_IPS_XEXTENT, WIA_IPS_YEXTENT].into_iter().enumerate() {
        let asked = settings.paper.size().map(|size| size[side]);
        let length = match (asked, limits[side]) {
            (Some(asked), Some(limit)) => asked.min(limit),
            (Some(length), None) | (None, Some(length)) => length,
            (None, None) => continue,
        };
        let pixels = (length as u64 * resolution as u64 / 1000) as i32;
        let _ = write(store, id, pixels.into());
    }
    for (value, id) in [(settings.brightness, WIA_IPS_BRIGHTNESS), (settings.contrast, WIA_IPS_CONTRAST)] {
        if value != 0 {
            // L'échelle de WIA va de -1000 à 1000.
            let _ = write(store, id, (value * 10).into());
        }
    }
    Ok(resolution)
}

fn property(id: u32) -> PROPSPEC {
    PROPSPEC { ulKind: windows::Win32::System::Com::StructuredStorage::PROPSPEC_KIND(PROPERTY_ID), Anonymous: PROPSPEC_0 { propid: id } }
}

fn read_property(store: &IWiaPropertyStorage, id: u32) -> Option<PROPVARIANT> {
    let mut value = PROPVARIANT::default();
    // SAFETY : une seule propriété demandée, une seule place pour la réponse.
    unsafe { store.ReadMultiple(1, &property(id), &mut value) }.ok()?;
    Some(value)
}

fn number(store: &IWiaPropertyStorage, id: u32) -> Option<i32> {
    // SAFETY : la valeur vient d'être remplie par `ReadMultiple`.
    unsafe { PropVariantToInt32(&read_property(store, id)?) }.ok()
}

fn string(store: &IWiaPropertyStorage, id: u32) -> Option<String> {
    // SAFETY : la valeur vient d'être remplie par `ReadMultiple`.
    unsafe { PropVariantToBSTR(&read_property(store, id)?) }.ok().map(|s| s.to_string()).filter(|s| !s.is_empty())
}

enum Value {
    Number(i32),
    Guid(GUID),
}

impl From<i32> for Value {
    fn from(value: i32) -> Self {
        Self::Number(value)
    }
}

impl From<GUID> for Value {
    fn from(value: GUID) -> Self {
        Self::Guid(value)
    }
}

fn write(store: &IWiaPropertyStorage, id: u32, value: Value) -> windows::core::Result<()> {
    use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
    use windows::Win32::System::Variant::VT_CLSID;
    match value {
        // SAFETY : une propriété, une valeur.
        Value::Number(value) => unsafe {
            store.WriteMultiple(1, &property(id), &PROPVARIANT::from(value), FIRST_FREE)
        },
        Value::Guid(mut guid) => {
            // La valeur ne fait que désigner `guid` : elle ne doit pas être libérée par COM.
            let value = std::mem::ManuallyDrop::new(PROPVARIANT {
                Anonymous: PROPVARIANT_0 {
                    Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                        vt: VT_CLSID,
                        Anonymous: PROPVARIANT_0_0_0 { puuid: &mut guid },
                        ..Default::default()
                    }),
                },
            });
            // SAFETY : `guid` vit jusqu'à la fin de l'appel, qui en fait une copie.
            unsafe { store.WriteMultiple(1, &property(id), &*value, FIRST_FREE) }
        }
    }
}

struct Reception {
    /// Page en cours d'arrivée.
    stream: Option<IStream>,
    sender: Option<std::sync::mpsc::SyncSender<Vec<u8>>>,
}

impl Reception {
    fn deliver(&mut self) {
        // Un flux vide : page annoncée qui n'est jamais venue.
        if let (Some(stream), Some(sender)) = (self.stream.take(), &self.sender)
            && let Ok(bytes) = read(&stream)
            && !bytes.is_empty()
        {
            let _ = sender.send(bytes);
        }
    }
}

#[implement(IWiaTransferCallback)]
struct Callback {
    reception: Rc<RefCell<Reception>>,
    /// Vit plus longtemps que l'appel à `Download`, seul moment où cet objet sert.
    cancel: *const AtomicBool,
}

impl IWiaTransferCallback_Impl for Callback_Impl {
    fn TransferCallback(&self, _: i32, params: *const WiaTransferParams) -> windows::core::Result<()> {
        // SAFETY : voir `cancel`.
        if unsafe { &*self.cancel }.load(Ordering::Relaxed) {
            // Cette réponse demande au scanner d'arrêter.
            return Err(S_FALSE.into());
        }
        // SAFETY : adresse nulle, ou structure valable pendant l'appel.
        if unsafe { params.as_ref() }.is_some_and(|p| p.lMessage == WIA_TRANSFER_MSG_END_OF_STREAM as i32) {
            self.reception.borrow_mut().deliver();
        }
        Ok(())
    }

    fn GetNextStream(&self, _: i32, _: &BSTR, _: &BSTR) -> windows::core::Result<IStream> {
        // SAFETY : crée un flux vide en mémoire, sans contenu initial.
        let stream = unsafe { SHCreateMemStream(None) }.ok_or(windows::Win32::Foundation::E_OUTOFMEMORY)?;
        let mut reception = self.reception.borrow_mut();
        reception.deliver();
        reception.stream = Some(stream.clone());
        Ok(stream)
    }
}

fn read(stream: &IStream) -> Result<Vec<u8>> {
    // SAFETY : chaque lecture annonce la place réellement disponible.
    unsafe {
        let mut size = 0;
        stream.Seek(0, STREAM_SEEK_END, Some(&mut size))?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let mut bytes = vec![0u8; size as usize];
        let mut done = 0;
        while done < bytes.len() {
            let mut count = 0;
            let room = (bytes.len() - done).min(1 << 24) as u32;
            stream.Read(bytes[done..].as_mut_ptr().cast(), room, Some(&mut count)).ok()?;
            if count == 0 {
                bail!("Le scanner a envoyé une image incomplète.");
            }
            done += count as usize;
        }
        Ok(bytes)
    }
}

fn explain(code: HRESULT) -> anyhow::Error {
    anyhow!(match code {
        WIA_ERROR_PAPER_EMPTY => "Le chargeur est vide. Placez les feuilles, puis recommencez.",
        WIA_ERROR_PAPER_JAM => "Une feuille est coincée dans le chargeur.",
        WIA_ERROR_PAPER_PROBLEM => "Le scanner signale un problème de papier.",
        WIA_ERROR_COVER_OPEN => "Le capot du scanner est ouvert.",
        WIA_ERROR_OFFLINE => "Le scanner est éteint ou débranché.",
        WIA_ERROR_BUSY | WIA_ERROR_DEVICE_LOCKED => "Le scanner est occupé. Réessayez dans un instant.",
        WIA_ERROR_WARMING_UP => "Le scanner se prépare. Réessayez dans un instant.",
        WIA_ERROR_DEVICE_COMMUNICATION => "Le scanner ne répond plus. Vérifiez son câble ou son réseau.",
        WIA_ERROR_USER_INTERVENTION => "Le scanner attend une action sur l'appareil.",
        WIA_S_NO_DEVICE_AVAILABLE => "Aucun scanner n'est disponible.",
        _ => return anyhow!("Le scanner a signalé une erreur ({code:?})."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sans scanner, la liste est vide ; sans le service, l'erreur est claire. Rien ne plante.
    #[test]
    fn listing_scanners_never_panics() {
        match scanners() {
            Ok(found) => println!("SCANNERS : {}", found.len()),
            Err(e) => println!("SCANNERS : {e:#}"),
        }
    }
}
