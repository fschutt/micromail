//! Mail creation, signing, and sending
use std::collections::HashMap;

use crate::{
    config::Config,
    error::Error,
    message,
    smtp::{self, RecipientOutcome, RecipientStatus},
    utils,
};

/// A simple mail: one recipient, one body. For Cc, Bcc, HTML and attachments build the message
/// with [`crate::MessageBuilder`] and send it with [`Mailer::send_raw`].
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serialize", derive(serde::Serialize, serde::Deserialize))]
pub struct Mail {
    pub from: String,
    pub to: String,
    pub subject: String,
    pub body: String,
    pub content_type: String,
    pub headers: HashMap<String, String>,
    pub message_id: Option<String>,
}

impl Default for Mail {
    fn default() -> Self {
        Self {
            from: String::new(),
            to: String::new(),
            subject: String::new(),
            body: String::new(),
            content_type: "text/plain; charset=utf-8".to_string(),
            headers: HashMap::new(),
            message_id: None,
        }
    }
}

impl Mail {
    pub fn new() -> Self {
        Default::default()
    }
    pub fn from<S: Into<String>>(mut self, from: S) -> Self {
        self.from = from.into();
        self
    }
    pub fn to<S: Into<String>>(mut self, to: S) -> Self {
        self.to = to.into();
        self
    }
    pub fn subject<S: Into<String>>(mut self, subject: S) -> Self {
        self.subject = subject.into();
        self
    }
    pub fn body<S: Into<String>>(mut self, body: S) -> Self {
        self.body = body.into();
        self
    }
    pub fn content_type<S: Into<String>>(mut self, content_type: S) -> Self {
        self.content_type = content_type.into();
        self
    }
    pub fn header<S: Into<String>>(mut self, name: S, value: S) -> Self {
        self.headers.insert(name.into(), value.into());
        self
    }
    pub fn message_id<S: Into<String>>(mut self, message_id: S) -> Self {
        self.message_id = Some(message_id.into());
        self
    }

    /// The message: From, To, Subject (RFC 2047 when not ASCII), Date, Message-ID,
    /// `MIME-Version: 1.0`, Content-Type, the extra headers, a blank line, the body. Every line
    /// ends in CRLF. A `text/*` body that is not plain short-lined ASCII is sent
    /// quoted-printable; a `multipart/*` body is the caller's MIME and goes as it is.
    pub fn format(&self, config: &Config) -> String {
        let mut out = String::new();
        out.push_str(&message::address_list_field(
            "From",
            std::slice::from_ref(&self.from),
        ));
        out.push_str(&message::address_list_field(
            "To",
            std::slice::from_ref(&self.to),
        ));
        out.push_str(&message::unstructured_field("Subject", &self.subject));
        out.push_str(&format!("Date: {}\r\n", utils::format_date()));
        let message_id = match &self.message_id {
            Some(id) if !id.trim().is_empty() => message::angle(id),
            _ => utils::generate_message_id(&config.domain),
        };
        out.push_str(&format!("Message-ID: {message_id}\r\n"));
        let has = |name: &str| self.headers.keys().any(|k| k.eq_ignore_ascii_case(name));
        if !has("MIME-Version") {
            out.push_str("MIME-Version: 1.0\r\n");
        }
        let content_type = self
            .content_type
            .replace(|c: char| c == '\r' || c == '\n', " ");
        let is_multipart = content_type
            .trim_start()
            .to_ascii_lowercase()
            .starts_with("multipart/");
        let body = message::normalize_newlines(&self.body);
        let body = if is_multipart
            || has("Content-Transfer-Encoding")
            || !message::needs_encoding(&body)
        {
            out.push_str(&format!("Content-Type: {content_type}\r\n"));
            body
        } else {
            out.push_str(&format!(
                "Content-Type: {content_type}\r\nContent-Transfer-Encoding: quoted-printable\r\n"
            ));
            message::quoted_printable(&body)
        };
        let mut extra: Vec<(&String, &String)> = self.headers.iter().collect();
        extra.sort();
        for (name, value) in extra {
            out.push_str(&message::unstructured_field(name, value));
        }
        out.push_str("\r\n");
        out.push_str(&body);
        out
    }
}

pub struct Mailer {
    config: Config,
    log: Vec<String>,
}

impl Mailer {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            log: Vec::new(),
        }
    }
    pub fn config(&self) -> &Config {
        &self.config
    }
    /// The last send's conversation: commands, replies, connection attempts. Never a password
    /// and, outside test mode, never the message content.
    pub fn get_log(&self) -> &[String] {
        &self.log
    }
    pub fn clear_log(&mut self) {
        self.log.clear();
    }

    /// Formats `mail` ([`Mail::format`]), signs it when a DKIM key is configured, and sends it.
    /// `Ok` when the server accepted it.
    pub fn send_sync(&mut self, mail: Mail) -> Result<(), Error> {
        self.clear_log();
        let formatted = mail.format(&self.config);
        let message = self.sign(formatted.as_bytes())?;
        #[cfg(feature = "dkim")]
        if self.config.test_mode && self.config.dkim_config.is_some() {
            self.log.push(format!(
                "BEGIN_SIGNED_MAIL_FOR_TEST_MODE\r\n{}\r\nEND_SIGNED_MAIL_FOR_TEST_MODE",
                String::from_utf8_lossy(&message)
            ));
        }
        let to = vec![mail.to.clone()];
        let outcomes = self.send_raw_keep_log(&mail.from, &to, &message);
        first_failure(outcomes)
    }

    /// Sends a finished message (headers and body, e.g. [`crate::MessageBuilder::build`]) from
    /// `from` to every address in `recipients` (To, Cc and Bcc: the envelope, not the headers).
    /// One outcome per distinct recipient. The message is sent as given: sign it first
    /// ([`Mailer::sign`]) if it should carry a DKIM signature.
    pub fn send_raw(
        &mut self,
        from: &str,
        recipients: &[String],
        message: &[u8],
    ) -> Vec<RecipientOutcome> {
        self.clear_log();
        self.send_raw_keep_log(from, recipients, message)
    }

    fn send_raw_keep_log(
        &mut self,
        from: &str,
        recipients: &[String],
        message: &[u8],
    ) -> Vec<RecipientOutcome> {
        smtp::deliver(&self.config, from, recipients, message, &mut self.log)
    }

    /// `message` with a DKIM signature when the config has a key; as it is otherwise.
    pub fn sign(&self, message: &[u8]) -> Result<Vec<u8>, Error> {
        #[cfg(feature = "dkim")]
        if let Some(dkim) = &self.config.dkim_config {
            return crate::dkim::sign_message(message, dkim);
        }
        Ok(message::normalize_crlf(message))
    }

    pub fn extract_domain(&self, email: &str) -> Result<String, Error> {
        message::address_spec(email)
            .rsplit_once('@')
            .map(|(_, domain)| domain.to_string())
            .filter(|domain| !domain.is_empty())
            .ok_or_else(|| Error::InvalidMailContent(format!("Invalid email address: {}", email)))
    }
}

/// `Ok` when every recipient was accepted, else the first failure as an [`Error`].
fn first_failure(outcomes: Vec<RecipientOutcome>) -> Result<(), Error> {
    for outcome in outcomes {
        match outcome.status {
            RecipientStatus::Accepted { .. } => {}
            RecipientStatus::Rejected { reply, .. }
            | RecipientStatus::Deferred {
                reply: Some(reply), ..
            } => {
                return Err(Error::SmtpError {
                    code: reply.code,
                    message: format!("{}: {}", outcome.address, reply.text),
                })
            }
            RecipientStatus::Deferred {
                reply: None,
                reason,
            } => return Err(Error::Other(reason)),
        }
    }
    Ok(())
}
