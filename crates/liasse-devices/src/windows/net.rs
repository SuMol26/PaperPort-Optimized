//! Téléchargement par HTTPS, avec les certificats de Windows.

use std::time::Duration;

use anyhow::{Context, Result};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

/// Le programme et sa bibliothèque pèsent une dizaine de mégaoctets.
const LARGEST: u64 = 200 << 20;

/// N'envoie rien d'autre que l'adresse et le nom du programme.
pub fn get(url: &str) -> Result<Vec<u8>> {
    let tls = TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        .user_agent("Liasse")
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(600)))
        .build()
        .into();
    let mut answer = agent.get(url).call().context("GitHub n'a pas répondu")?;
    Ok(answer.body_mut().with_config().limit(LARGEST).read_to_vec()?)
}

#[cfg(test)]
mod tests {
    #[test]
    fn github_answers_over_https() {
        let page = super::get("https://github.com/SuMol26/PaperPort-Optimized").unwrap();
        assert!(String::from_utf8_lossy(&page).contains("PaperPort-Optimized"));
        println!("GITHUB RÉPOND : {} octets", page.len());
    }
}
