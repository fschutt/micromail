#![cfg_attr(docsrs, feature(doc_cfg))]
//! # micromail
//!
//! A small SMTP client: build a message ([`MessageBuilder`]: RFC 5322 / MIME, text and HTML,
//! attachments, RFC 2047 headers), optionally sign it with DKIM (`dkim` feature), and deliver
//! it ([`Mailer::send_raw`]) straight to the recipients' mail exchangers (MX lookup, port 25,
//! STARTTLS with verified certificates when the server offers it) or through one relay
//! ([`Config::relay`]). Every recipient gets an outcome: accepted, deferred (retry later) or
//! rejected (5xx).
//!
//! ```no_run
//! use micromail::{Config, Mailer, MessageBuilder, RecipientStatus};
//!
//! let built = MessageBuilder::new()
//!     .from("Ada <ada@example.org>")
//!     .to("ben@example.net")
//!     .subject("Hello")
//!     .text("Hi Ben!")
//!     .build();
//! let mut mailer = Mailer::new(Config::new("example.org"));
//! for outcome in mailer.send_raw("ada@example.org", &["ben@example.net".to_string()], &built.bytes) {
//!     if let RecipientStatus::Rejected { reply, .. } = &outcome.status {
//!         eprintln!("{}: {}", outcome.address, reply);
//!     }
//! }
//! ```
//!
//! Features: `tls` (STARTTLS; bring a `rustls::ClientConfig` or an installed crypto provider),
//! `tls-rustcrypto` (pure-Rust provider), `tls-aws-lc` (aws-lc-rs provider; default), `dkim`
//! (signing with mini-mail-auth), `signing` (`dkim` plus key generation helpers),
//! `tokio-runtime` (default), `serialize`, `c-api`.

mod config;
mod connection;
mod dns;
mod error;
mod io;
mod mail;
pub mod message;
mod smtp;
#[cfg(feature = "tls")]
pub mod tls;
mod utils;

#[cfg(feature = "dkim")]
pub mod dkim;

#[cfg(feature = "signing")]
mod signing;

#[cfg(feature = "tokio-runtime")]
pub mod async_mail;

pub use config::{Config, Relay};
pub use error::Error;
pub use mail::{Mail, Mailer};
pub use message::{Attachment, BuiltMessage, MessageBuilder};
pub use smtp::{RecipientOutcome, RecipientStatus, Reply};

#[cfg(feature = "tokio-runtime")]
pub use async_mail::{AsyncMailSender, AsyncMailer};

pub use connection::Connected;
pub use dns::{resolve_mx, MxFailure, MxRecord};

#[cfg(feature = "dkim")]
pub use dkim::{sign_message, DkimConfig};

#[cfg(feature = "signing")]
pub use signing::{format_dkim_dns_record, generate_rsa_key_pem};

#[cfg(feature = "c-api")]
pub mod c_api;
