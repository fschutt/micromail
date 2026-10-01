//! DKIM signing (RFC 6376): rsa-sha256, relaxed/relaxed canonicalization, through
//! `mini-mail-auth`.
//!
//! The signature covers the message as it travels, so sign the finished message (the output of
//! [`crate::MessageBuilder::build`] or [`crate::Mail::format`]) and send exactly the bytes
//! [`sign_message`] returns.

use mini_mail_auth::{DkimSigner, HeaderWriter, RsaKey, Sha256};

use crate::error::Error;

/// The header fields signed by default. A field the message does not have is signed as absent
/// (RFC 6376 5.4.2), so nobody can add it later without breaking the signature.
pub const DEFAULT_SIGNED_HEADERS: &[&str] = &[
    "From",
    "Reply-To",
    "Subject",
    "Date",
    "To",
    "Cc",
    "Message-ID",
    "In-Reply-To",
    "References",
    "MIME-Version",
    "Content-Type",
];

/// A DKIM private key and where its public half is published:
/// `<selector>._domainkey.<domain>`. The key is never printed (`Debug` hides it) and its bytes
/// are overwritten when the config is dropped.
pub struct DkimConfig {
    /// The key as PKCS#1 PEM (what mini-mail-auth parses).
    pkcs1_pem: String,
    pub selector: String,
    pub domain: String,
    /// The header fields to sign (default: [`DEFAULT_SIGNED_HEADERS`]).
    pub headers: Vec<String>,
}

impl std::fmt::Debug for DkimConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DkimConfig")
            .field("selector", &self.selector)
            .field("domain", &self.domain)
            .field("headers", &self.headers)
            .field("private_key", &"<RSA private key>")
            .finish()
    }
}

impl Drop for DkimConfig {
    fn drop(&mut self) {
        let mut bytes = std::mem::take(&mut self.pkcs1_pem).into_bytes();
        bytes.fill(0);
        std::hint::black_box(&bytes);
    }
}

impl DkimConfig {
    /// A config from an RSA private key in PEM: PKCS#1 (`BEGIN RSA PRIVATE KEY`) or PKCS#8
    /// (`BEGIN PRIVATE KEY`). The key is parsed here, so a bad key fails now, not at the first
    /// send.
    pub fn from_pem(private_key_pem: &str, selector: &str, domain: &str) -> Result<Self, Error> {
        let pkcs1_pem = to_pkcs1_pem(private_key_pem)?;
        RsaKey::<Sha256>::from_pkcs1_pem(&pkcs1_pem).map_err(|e| {
            Error::SigningError(format!(
                "Failed to parse RSA key from PKCS#1 PEM for DKIM: {e}"
            ))
        })?;
        Ok(DkimConfig {
            pkcs1_pem,
            selector: selector.trim().to_string(),
            domain: domain.trim().to_string(),
            headers: DEFAULT_SIGNED_HEADERS
                .iter()
                .map(|h| h.to_string())
                .collect(),
        })
    }

    /// A config from an RSA private key in PKCS#8 DER.
    pub fn from_pkcs8_der(
        private_key_der: &[u8],
        selector: &str,
        domain: &str,
    ) -> Result<Self, Error> {
        use rsa::pkcs1::EncodeRsaPrivateKey;
        use rsa::pkcs8::DecodePrivateKey;
        let key = rsa::RsaPrivateKey::from_pkcs8_der(private_key_der).map_err(|e| {
            Error::SigningError(format!(
                "Failed to parse RSA key from PKCS#8 DER for DKIM: {e}"
            ))
        })?;
        let pem = key.to_pkcs1_pem(rsa::pkcs1::LineEnding::LF).map_err(|e| {
            Error::SigningError(format!(
                "Failed to re-encode RSA key as PKCS#1 PEM for DKIM: {e}"
            ))
        })?;
        Self::from_pem(&pem, selector, domain)
    }

    /// Signs these header fields instead of [`DEFAULT_SIGNED_HEADERS`].
    pub fn with_headers<I, S>(mut self, headers: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.headers = headers.into_iter().map(Into::into).collect();
        self
    }
}

/// A PKCS#1 PEM of the key in `pem` (PKCS#1 passes through, PKCS#8 is converted).
fn to_pkcs1_pem(pem: &str) -> Result<String, Error> {
    if pem.contains("BEGIN RSA PRIVATE KEY") {
        return Ok(pem.to_string());
    }
    if pem.contains("BEGIN PRIVATE KEY") {
        use rsa::pkcs1::EncodeRsaPrivateKey;
        use rsa::pkcs8::DecodePrivateKey;
        let key = rsa::RsaPrivateKey::from_pkcs8_pem(pem).map_err(|e| {
            Error::SigningError(format!(
                "Failed to parse RSA key from PKCS#8 PEM for DKIM: {e}"
            ))
        })?;
        return key
            .to_pkcs1_pem(rsa::pkcs1::LineEnding::LF)
            .map(|p| p.to_string())
            .map_err(|e| {
                Error::SigningError(format!(
                    "Failed to re-encode RSA key as PKCS#1 PEM for DKIM: {e}"
                ))
            });
    }
    Err(Error::SigningError(
        "Failed to parse RSA key from PKCS#1 PEM for DKIM: no `BEGIN RSA PRIVATE KEY` or \
         `BEGIN PRIVATE KEY` block"
            .to_string(),
    ))
}

/// `message` with a `DKIM-Signature` header field in front. The message is CRLF-normalized
/// first (as it will travel); send exactly the bytes returned.
pub fn sign_message(message: &[u8], dkim: &DkimConfig) -> Result<Vec<u8>, Error> {
    let message = crate::message::normalize_crlf(message);
    let key = RsaKey::<Sha256>::from_pkcs1_pem(&dkim.pkcs1_pem)
        .map_err(|e| Error::SigningError(format!("DKIM key: {e}")))?;
    let signature = DkimSigner::from_key(key)
        .domain(dkim.domain.clone())
        .selector(dkim.selector.clone())
        .headers(dkim.headers.iter().cloned())
        .sign(&message)
        .map_err(|e| Error::SigningError(format!("DKIM signing failed: {e}")))?;
    let mut signed = signature.to_header().into_bytes();
    signed.extend_from_slice(&message);
    Ok(signed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_that_is_not_pem_is_refused_with_a_signing_error() {
        let err = DkimConfig::from_pem("not a key", "s", "example.org").unwrap_err();
        assert!(matches!(err, Error::SigningError(_)), "{err:?}");
    }

    #[test]
    fn the_debug_output_never_shows_the_key() {
        // A syntactically valid but tiny RSA key is not needed: Debug of a config built by hand.
        let config = DkimConfig {
            pkcs1_pem: "-----BEGIN RSA PRIVATE KEY-----\nSECRET\n-----END RSA PRIVATE KEY-----"
                .to_string(),
            selector: "s".to_string(),
            domain: "example.org".to_string(),
            headers: vec!["From".to_string()],
        };
        let shown = format!("{config:?}");
        assert!(!shown.contains("SECRET"), "{shown}");
        assert!(shown.contains("example.org"), "{shown}");
    }
}
