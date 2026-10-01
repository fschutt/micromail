//! The TLS client configuration STARTTLS uses.
//!
//! Certificates are verified (the Mozilla roots of `webpki-roots`, plus any the caller adds),
//! and the name checked and sent as SNI is the host the client connected to: the MX host name
//! or the relay's. The crypto provider is the `tls-rustcrypto` feature's (pure Rust), else the
//! `tls-aws-lc` feature's, else the process default (`CryptoProvider::install_default`); a
//! caller can also pass a whole configuration with `Config::tls_config`.

use std::sync::{Arc, OnceLock};

use rustls::crypto::CryptoProvider;

use crate::{config::Config, error::Error};

/// The configuration for `config`: its own, else the default one.
pub fn client_config(config: &Config) -> Option<Arc<rustls::ClientConfig>> {
    match &config.tls_config {
        Some(tls_config) => Some(tls_config.clone()),
        None => default_client_config(),
    }
}

/// The default configuration: the Mozilla roots and this build's provider; `None` when there is
/// no provider.
pub fn default_client_config() -> Option<Arc<rustls::ClientConfig>> {
    // Only a built configuration is kept: a provider installed later is still found.
    static DEFAULT: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    if let Some(config) = DEFAULT.get() {
        return Some(config.clone());
    }
    let config = client_config_with_roots(&[]).ok()?;
    Some(DEFAULT.get_or_init(|| config).clone())
}

/// A configuration that trusts the PEM certificates in `extra_roots_pem` (a test server's
/// self-signed certificate, a company CA) besides the Mozilla roots.
pub fn client_config_with_roots(
    extra_roots_pem: &[u8],
) -> Result<Arc<rustls::ClientConfig>, Error> {
    use rustls::pki_types::{pem::PemObject, CertificateDer};

    let provider = provider()
        .ok_or_else(|| Error::TlsError("no TLS crypto provider in this build".to_string()))?;
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if !extra_roots_pem.is_empty() {
        let mut added = 0;
        for cert in CertificateDer::pem_slice_iter(extra_roots_pem) {
            let cert = cert.map_err(|e| Error::TlsError(format!("extra root: {e}")))?;
            roots
                .add(cert)
                .map_err(|e| Error::TlsError(format!("extra root: {e}")))?;
            added += 1;
        }
        if added == 0 {
            return Err(Error::TlsError(
                "extra root: no certificate in the PEM".to_string(),
            ));
        }
    }
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::TlsError(e.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

#[cfg(feature = "tls-rustcrypto")]
fn provider() -> Option<Arc<CryptoProvider>> {
    Some(Arc::new(rustls_rustcrypto::provider()))
}

#[cfg(all(feature = "tls-aws-lc", not(feature = "tls-rustcrypto")))]
fn provider() -> Option<Arc<CryptoProvider>> {
    Some(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
}

#[cfg(not(any(feature = "tls-rustcrypto", feature = "tls-aws-lc")))]
fn provider() -> Option<Arc<CryptoProvider>> {
    CryptoProvider::get_default().cloned()
}
