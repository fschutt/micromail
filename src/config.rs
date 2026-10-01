//! Configuration for the micromail crate.
#[cfg(any(feature = "tls", feature = "dkim"))]
use std::sync::Arc;
use std::time::Duration;

#[cfg(feature = "dkim")]
pub use crate::dkim::DkimConfig;

/// How a mail leaves this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relay {
    /// The relay's (smarthost's) host name or IP address.
    pub host: String,
    /// Its port (25, 587, or a local test server's).
    pub port: u16,
}

#[derive(Clone, Debug)]
pub struct Config {
    /// The name this client announces in EHLO, and the Message-ID domain of [`crate::Mail`].
    pub domain: String,
    /// How long connecting to one address may take.
    pub timeout: Duration,
    /// How long one command's reply may take (RFC 5321 4.5.3.2 suggests minutes; servers that
    /// delay their greeting on purpose wait 10-30 s).
    pub command_timeout: Duration,
    /// How long the reply to the end of the message (`.`) may take, sending included.
    pub data_timeout: Duration,
    /// Upgrade with STARTTLS when the server offers it (and this build can speak TLS).
    pub use_tls: bool,
    /// Deliver only over TLS: a server without STARTTLS, or a failed handshake, is skipped.
    pub require_tls: bool,
    /// The ports tried on every MX host, in order. Mail exchangers listen on 25 only.
    pub ports: Vec<u16>,
    /// `Some`: every message goes to this relay instead of the recipients' MX hosts.
    pub relay: Option<Relay>,
    pub auth: Option<Auth>,
    /// The TLS client configuration STARTTLS uses; `None` uses the crate's default (Mozilla
    /// roots, the provider of the `tls-rustcrypto` / `tls-aws-lc` feature, else the process
    /// default provider).
    #[cfg(feature = "tls")]
    pub tls_config: Option<Arc<rustls::ClientConfig>>,
    #[cfg(feature = "dkim")]
    pub dkim_config: Option<Arc<DkimConfig>>,
    pub test_mode: bool,
}

#[derive(Clone)]
pub struct Auth {
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Auth")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            domain: "localhost".to_string(),
            timeout: Duration::from_secs(15),
            command_timeout: Duration::from_secs(60),
            data_timeout: Duration::from_secs(300),
            use_tls: true,
            require_tls: false,
            ports: vec![25],
            relay: None,
            auth: None,
            #[cfg(feature = "tls")]
            tls_config: None,
            #[cfg(feature = "dkim")]
            dkim_config: None,
            test_mode: false,
        }
    }
}

impl Config {
    pub fn enable_test_mode(mut self, enable: bool) -> Self {
        self.test_mode = enable;
        self
    }
    pub fn new<S: Into<String>>(domain: S) -> Self {
        Self {
            domain: domain.into(),
            ..Default::default()
        }
    }
    /// The connect timeout (per address).
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
    pub fn command_timeout(mut self, timeout: Duration) -> Self {
        self.command_timeout = timeout;
        self
    }
    pub fn data_timeout(mut self, timeout: Duration) -> Self {
        self.data_timeout = timeout;
        self
    }
    pub fn use_tls(mut self, use_tls: bool) -> Self {
        self.use_tls = use_tls;
        self
    }
    pub fn require_tls(mut self, require_tls: bool) -> Self {
        self.require_tls = require_tls;
        self
    }
    pub fn ports(mut self, ports: Vec<u16>) -> Self {
        self.ports = ports;
        self
    }
    /// Sends every message through `host:port` instead of the recipients' MX hosts.
    pub fn relay<S: Into<String>>(mut self, host: S, port: u16) -> Self {
        self.relay = Some(Relay {
            host: host.into(),
            port,
        });
        self
    }
    pub fn auth<S: Into<String>>(mut self, username: S, password: S) -> Self {
        self.auth = Some(Auth {
            username: username.into(),
            password: password.into(),
        });
        self
    }
    /// The TLS client configuration STARTTLS uses (roots, provider, versions).
    #[cfg(feature = "tls")]
    pub fn tls_config(mut self, tls_config: Arc<rustls::ClientConfig>) -> Self {
        self.tls_config = Some(tls_config);
        self
    }

    /// Signs every message [`crate::Mailer::send_sync`] sends with this DKIM key: an RSA
    /// private key as PEM, PKCS#1 (`BEGIN RSA PRIVATE KEY`) or PKCS#8 (`BEGIN PRIVATE KEY`).
    #[cfg(feature = "dkim")]
    pub fn dkim_rsa_key<S: AsRef<str>>(
        mut self,
        private_key_pem: S,
        selector: S,
        dkim_domain: S,
    ) -> Result<Self, crate::Error> {
        let dkim = DkimConfig::from_pem(
            private_key_pem.as_ref(),
            selector.as_ref(),
            dkim_domain.as_ref(),
        )?;
        self.dkim_config = Some(Arc::new(dkim));
        Ok(self)
    }

    /// Like [`Config::dkim_rsa_key`], with a PKCS#8 DER key.
    #[cfg(feature = "dkim")]
    pub fn dkim_rsa_key_pkcs8<S: AsRef<str>>(
        mut self,
        private_key_der: &[u8],
        selector: S,
        dkim_domain: S,
    ) -> Result<Self, crate::Error> {
        let dkim =
            DkimConfig::from_pkcs8_der(private_key_der, selector.as_ref(), dkim_domain.as_ref())?;
        self.dkim_config = Some(Arc::new(dkim));
        Ok(self)
    }
}
