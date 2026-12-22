//! Mise à jour du programme à partir des versions publiées sur GitHub.

use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// Dernière version publiée.
pub const LATEST: &str = "https://api.github.com/repos/SuMol26/PaperPort-Optimized/releases/latest";
const DOWNLOADS: &str = "https://github.com/SuMol26/PaperPort-Optimized/releases/download/";
const PACKAGE: &str = "Liasse-windows.zip";
/// Le programme d'abord : c'est lui qu'on relance.
const FILES: [&str; 2] = ["liasse.exe", "pdfium.dll"];
/// Windows refuse d'effacer un programme en marche, mais accepte de le renommer.
const OLD: &str = "ancien";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub url: String,
    sha256: String,
}

/// Lit la réponse de GitHub. Rien si cette version n'est pas plus récente que `current`.
pub fn newer(answer: &[u8], current: &str) -> Result<Option<Release>> {
    #[derive(Deserialize)]
    struct Answer {
        tag_name: String,
        assets: Vec<Asset>,
    }
    #[derive(Deserialize)]
    struct Asset {
        name: String,
        browser_download_url: String,
        digest: Option<String>,
    }
    let answer: Answer = serde_json::from_slice(answer).context("réponse inattendue de GitHub")?;
    let version = answer.tag_name.trim_start_matches('v').to_owned();
    if numbers(&version)? <= numbers(current)? {
        return Ok(None);
    }
    let package = answer.assets.into_iter().find(|a| a.name == PACKAGE).context("cette version n'a pas de paquet")?;
    ensure!(package.browser_download_url.starts_with(DOWNLOADS), "adresse de téléchargement inattendue");
    let sha256 = package.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")).context("empreinte absente")?;
    Ok(Some(Release { version, sha256: sha256.to_lowercase(), url: package.browser_download_url }))
}

fn numbers(version: &str) -> Result<[u32; 3]> {
    let parts: Vec<u32> = version.split('.').map(str::parse).collect::<Result<_, _>>().context("numéro de version")?;
    parts.try_into().ok().context("numéro de version")
}

/// Remplace le programme installé dans `folder` et rend le chemin du nouveau. En cas
/// d'échec, l'ancien reste en place.
pub fn install(package: &[u8], release: &Release, folder: &Path) -> Result<PathBuf> {
    let found: String = Sha256::digest(package).iter().map(|b| format!("{b:02x}")).collect();
    ensure!(found == release.sha256, "Le téléchargement est incomplet. Réessayez.");
    let mut archive = zip::ZipArchive::new(Cursor::new(package))?;
    // Tout est lu et vérifié avant de toucher au programme installé.
    let mut files = Vec::new();
    for name in FILES {
        let mut bytes = Vec::new();
        archive.by_name(&format!("Liasse/{name}"))?.read_to_end(&mut bytes)?;
        ensure!(!bytes.is_empty(), "paquet incomplet : {name}");
        files.push((folder.join(name), bytes));
    }
    clean(folder);
    let mut moved = Vec::new();
    let result = files.iter().try_for_each(|(path, bytes)| -> Result<()> {
        if path.exists() {
            let old = old(path);
            fs::rename(path, &old)?;
            moved.push((path, old));
        }
        Ok(fs::write(path, bytes)?)
    });
    if let Err(e) = result {
        for (path, old) in moved {
            let _ = fs::remove_file(path);
            let _ = fs::rename(old, path);
        }
        bail!("Impossible d'écrire dans « {} » : {e:#}", folder.display());
    }
    Ok(folder.join(FILES[0]))
}

fn old(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".");
    name.push(OLD);
    name.into()
}

/// Efface ce qu'a laissé la mise à jour précédente.
pub fn clean(folder: &Path) {
    for name in FILES {
        let _ = fs::remove_file(old(&folder.join(name)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn package(files: &[(&str, &str)]) -> (Vec<u8>, Release) {
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, content) in files {
            archive.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            archive.write_all(content.as_bytes()).unwrap();
        }
        let bytes = archive.finish().unwrap().into_inner();
        let digest: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        let answer = format!(
            r#"{{"tag_name":"v0.10.0","assets":[{{"name":"{PACKAGE}","digest":"sha256:{digest}",
                "browser_download_url":"{DOWNLOADS}v0.10.0/{PACKAGE}"}}]}}"#
        );
        let release = newer(answer.as_bytes(), "0.9.3").unwrap().unwrap();
        assert_eq!(release.version, "0.10.0");
        assert_eq!(newer(answer.as_bytes(), "0.10.0").unwrap(), None);
        assert_eq!(newer(answer.as_bytes(), "1.0.0").unwrap(), None);
        assert!(newer(answer.replace("github.com/SuMol26", "exemple.fr").as_bytes(), "0.9.3").is_err());
        (bytes, release)
    }

    #[test]
    fn a_new_version_replaces_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let read = |name: &str| fs::read_to_string(dir.path().join(name)).ok();
        fs::write(dir.path().join("liasse.exe"), "1").unwrap();
        fs::write(dir.path().join("pdfium.dll"), "1").unwrap();
        let (bytes, release) = package(&[("Liasse/liasse.exe", "2"), ("Liasse/pdfium.dll", "2")]);

        // Un téléchargement coupé ne touche à rien.
        assert!(install(&bytes[..bytes.len() - 1], &release, dir.path()).is_err());
        assert_eq!(read("liasse.exe").unwrap(), "1");

        assert_eq!(install(&bytes, &release, dir.path()).unwrap(), dir.path().join("liasse.exe"));
        assert_eq!((read("liasse.exe").unwrap(), read("pdfium.dll").unwrap()), ("2".into(), "2".into()));
        assert_eq!(read("liasse.exe.ancien").unwrap(), "1");
        clean(dir.path());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn an_incomplete_package_or_a_failed_write_keeps_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("liasse.exe");
        fs::write(&exe, "1").unwrap();
        let (bytes, release) = package(&[("Liasse/liasse.exe", "2")]);
        assert!(install(&bytes, &release, dir.path()).is_err());
        assert_eq!(fs::read_to_string(&exe).unwrap(), "1");
        // La bibliothèque ne peut pas être remplacée : le programme revient aussi.
        fs::create_dir_all(dir.path().join("pdfium.dll.ancien/plein")).unwrap();
        fs::write(dir.path().join("pdfium.dll"), "1").unwrap();
        let (bytes, release) = package(&[("Liasse/liasse.exe", "2"), ("Liasse/pdfium.dll", "2")]);
        assert!(install(&bytes, &release, dir.path()).is_err());
        assert_eq!(fs::read_to_string(&exe).unwrap(), "1");
        assert_eq!(fs::read_to_string(dir.path().join("pdfium.dll")).unwrap(), "1");
    }

    /// Le programme se remplace lui-même pendant qu'il tourne.
    #[cfg(windows)]
    #[test]
    fn a_running_program_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("liasse.exe");
        fs::copy(r"C:\Windows\System32\PING.EXE", &exe).unwrap();
        let mut running = std::process::Command::new(&exe).args(["-n", "30", "127.0.0.1"]).spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_secs(1));
        let (bytes, release) = package(&[("Liasse/liasse.exe", "2"), ("Liasse/pdfium.dll", "2")]);
        install(&bytes, &release, dir.path()).unwrap();
        assert_eq!(fs::read_to_string(&exe).unwrap(), "2");
        assert!(running.try_wait().unwrap().is_none(), "l'ancien programme s'est arrêté");
        running.kill().unwrap();
        running.wait().unwrap();
        clean(dir.path());
        assert!(!dir.path().join("liasse.exe.ancien").exists());
    }
}
