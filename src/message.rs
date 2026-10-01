//! Building an RFC 5322 / MIME message, and the two wire rules every SMTP client needs.
//!
//! [`MessageBuilder`] writes: `Date`, `From`, `To`, `Cc`, `Reply-To`, `Subject`, `Message-ID`,
//! `In-Reply-To`, `References`, extra fields, `MIME-Version: 1.0`, then the body:
//!
//! - text only: one `text/plain; charset=utf-8` part;
//! - text and HTML: `multipart/alternative` (text first, as RFC 2046 5.1.4 orders them);
//! - with attachments: `multipart/mixed`, the body (text or the alternative) first, then each
//!   attachment as base64 with its file name (RFC 2231 `filename*` when it is not plain ASCII).
//!
//! Text is sent as `7bit` when it is plain ASCII with short lines, else `quoted-printable`.
//! Header text that is not plain ASCII becomes RFC 2047 encoded words (UTF-8, base64); long
//! fields are folded near 78 columns. Every line ends in CRLF, and the message is all ASCII.
//!
//! On the wire ([`wire_data`]): every line end is CRLF ([`normalize_crlf`]) and every line that
//! starts with a dot gets a second one ([`dot_stuff`], RFC 5321 4.5.2), then `.` ends the data.

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;

/// A file attached to a message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attachment {
    /// The name the receiver sees (any Unicode; no path).
    pub file_name: String,
    /// `type/subtype`; anything else is sent as `application/octet-stream`.
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

/// The parts of a message. Addresses are `Name <local@domain>` or `local@domain`; Bcc
/// recipients are not part of the message at all (they only go into the SMTP envelope).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MessageBuilder {
    pub from: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub reply_to: Option<String>,
    pub subject: String,
    /// The plain-text body (any line ends).
    pub text: String,
    /// The HTML body, sent as the alternative to `text`.
    pub html: Option<String>,
    /// The Message-ID this message answers (with or without angle brackets).
    pub in_reply_to: Option<String>,
    /// The thread's Message-IDs, oldest first.
    pub references: Vec<String>,
    pub attachments: Vec<Attachment>,
    /// More header fields (name, unstructured text), written before `MIME-Version`.
    pub headers: Vec<(String, String)>,
    /// `None`: a new one at the From address's domain.
    pub message_id: Option<String>,
    /// Seconds since 1970 for the `Date` field; `None`: now.
    pub date: Option<i64>,
    /// The token MIME boundaries are made from; `None`: random. Tests pin it.
    pub boundary: Option<String>,
}

/// A built message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltMessage {
    /// The `Message-ID`, with its angle brackets.
    pub message_id: String,
    /// The whole message: header fields, a blank line, the body; CRLF line ends, ASCII only.
    pub bytes: Vec<u8>,
}

impl MessageBuilder {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn from<S: Into<String>>(mut self, from: S) -> Self {
        self.from = from.into();
        self
    }
    pub fn to<S: Into<String>>(mut self, to: S) -> Self {
        self.to.push(to.into());
        self
    }
    pub fn cc<S: Into<String>>(mut self, cc: S) -> Self {
        self.cc.push(cc.into());
        self
    }
    pub fn subject<S: Into<String>>(mut self, subject: S) -> Self {
        self.subject = subject.into();
        self
    }
    pub fn text<S: Into<String>>(mut self, text: S) -> Self {
        self.text = text.into();
        self
    }
    pub fn html<S: Into<String>>(mut self, html: S) -> Self {
        self.html = Some(html.into());
        self
    }
    pub fn in_reply_to<S: Into<String>>(mut self, message_id: S) -> Self {
        self.in_reply_to = Some(message_id.into());
        self
    }
    pub fn reference<S: Into<String>>(mut self, message_id: S) -> Self {
        self.references.push(message_id.into());
        self
    }
    pub fn attachment<S: Into<String>, M: Into<String>>(
        mut self,
        file_name: S,
        mime_type: M,
        bytes: Vec<u8>,
    ) -> Self {
        self.attachments.push(Attachment {
            file_name: file_name.into(),
            mime_type: mime_type.into(),
            bytes,
        });
        self
    }
    pub fn header<N: Into<String>, V: Into<String>>(mut self, name: N, value: V) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
    pub fn message_id<S: Into<String>>(mut self, message_id: S) -> Self {
        self.message_id = Some(message_id.into());
        self
    }
    pub fn date(mut self, secs_since_1970: i64) -> Self {
        self.date = Some(secs_since_1970);
        self
    }
    pub fn boundary<S: Into<String>>(mut self, token: S) -> Self {
        self.boundary = Some(token.into());
        self
    }

    /// The message.
    pub fn build(&self) -> BuiltMessage {
        let domain = address_domain(&self.from).unwrap_or_else(|| "localhost".to_string());
        let message_id = match &self.message_id {
            Some(id) if !id.trim().is_empty() => angle(id),
            _ => crate::utils::generate_message_id(&domain),
        };
        let date = self.date.unwrap_or_else(|| chrono::Utc::now().timestamp());
        let token = match &self.boundary {
            Some(token) if !token.is_empty() => sanitize_token(token),
            _ => format!("{:016x}", rand::random::<u64>()),
        };

        let mut out = String::new();
        out.push_str(&format!("Date: {}\r\n", rfc5322_date(date)));
        out.push_str(&address_list_field(
            "From",
            std::slice::from_ref(&self.from),
        ));
        if !self.to.is_empty() {
            out.push_str(&address_list_field("To", &self.to));
        }
        if !self.cc.is_empty() {
            out.push_str(&address_list_field("Cc", &self.cc));
        }
        if let Some(reply_to) = &self.reply_to {
            out.push_str(&address_list_field(
                "Reply-To",
                std::slice::from_ref(reply_to),
            ));
        }
        out.push_str(&unstructured_field("Subject", &self.subject));
        out.push_str(&format!("Message-ID: {message_id}\r\n"));
        if let Some(id) = &self.in_reply_to {
            if !id.trim().is_empty() {
                out.push_str(&format!("In-Reply-To: {}\r\n", angle(id)));
            }
        }
        let references: Vec<String> = self
            .references
            .iter()
            .filter(|id| !id.trim().is_empty())
            .map(|id| angle(id))
            .collect();
        if !references.is_empty() {
            out.push_str(&word_list_field("References", &references));
        }
        for (name, value) in &self.headers {
            if is_field_name(name) && !is_reserved_field(name) {
                out.push_str(&unstructured_field(name, value));
            }
        }
        out.push_str("MIME-Version: 1.0\r\n");
        out.push_str(&self.body_entity(&token));
        BuiltMessage {
            message_id,
            bytes: out.into_bytes(),
        }
    }

    /// The top-level entity: its Content-* fields, a blank line, its body.
    fn body_entity(&self, token: &str) -> String {
        let main = match &self.html {
            Some(html) => multipart(
                "alternative",
                &format!("=_{token}_alt"),
                &[text_entity("plain", &self.text), text_entity("html", html)],
            ),
            None => text_entity("plain", &self.text),
        };
        if self.attachments.is_empty() {
            return main;
        }
        let mut parts = Vec::with_capacity(self.attachments.len() + 1);
        parts.push(main);
        parts.extend(self.attachments.iter().map(attachment_entity));
        multipart("mixed", &format!("=_{token}_mix"), &parts)
    }
}

// ==== entities ====

/// A `text/<subtype>` entity in UTF-8, 7bit when it can be, else quoted-printable.
fn text_entity(subtype: &str, text: &str) -> String {
    let text = normalize_newlines(text);
    let (encoding, body) = if needs_encoding(&text) {
        ("quoted-printable", quoted_printable(&text))
    } else {
        ("7bit", text)
    };
    format!(
        "Content-Type: text/{subtype}; charset=utf-8\r\nContent-Transfer-Encoding: \
         {encoding}\r\n\r\n{}",
        with_final_crlf(body)
    )
}

/// A base64 attachment entity.
fn attachment_entity(attachment: &Attachment) -> String {
    let mime = mime_type_or_default(&attachment.mime_type);
    let name = attachment.file_name.trim();
    let name = if name.is_empty() { "attachment" } else { name };
    let (name_param, filename_param) =
        if is_plain_ascii(name) && !name.contains(|c: char| c == '"' || c == '\\') {
            (format!("\"{name}\""), format!("filename=\"{name}\""))
        } else {
            (
                format!("\"{}\"", encoded_words(name).join(" ")),
                format!("filename*=utf-8''{}", percent_encode(name)),
            )
        };
    format!(
        "Content-Type: {mime};\r\n name={name_param}\r\nContent-Disposition: attachment;\r\n \
         {filename_param}\r\nContent-Transfer-Encoding: base64\r\n\r\n{}",
        with_final_crlf(base64_lines(&attachment.bytes))
    )
}

/// A `multipart/<subtype>` entity of `parts` (each a whole entity ending in CRLF).
fn multipart(subtype: &str, boundary: &str, parts: &[String]) -> String {
    let mut out = format!("Content-Type: multipart/{subtype};\r\n boundary=\"{boundary}\"\r\n\r\n");
    for part in parts {
        out.push_str("--");
        out.push_str(boundary);
        out.push_str("\r\n");
        out.push_str(part);
    }
    out.push_str("--");
    out.push_str(boundary);
    out.push_str("--\r\n");
    out
}

/// `type/subtype` made of token characters, else `application/octet-stream`.
fn mime_type_or_default(mime: &str) -> String {
    let mime = mime.trim().to_ascii_lowercase();
    let valid = mime.split_once('/').is_some_and(|(t, s)| {
        !t.is_empty() && !s.is_empty() && t.chars().chain(s.chars()).all(is_token_char)
    });
    if valid {
        mime
    } else {
        "application/octet-stream".to_string()
    }
}

/// RFC 2045 token characters.
fn is_token_char(c: char) -> bool {
    c.is_ascii_graphic() && !"()<>@,;:\\\"/[]?=".contains(c)
}

fn sanitize_token(token: &str) -> String {
    token
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '.')
        .take(40)
        .collect()
}

// ==== header fields ====

/// Printable ASCII, space and tab only.
pub fn is_plain_ascii(text: &str) -> bool {
    text.chars()
        .all(|c| c == ' ' || c == '\t' || c.is_ascii_graphic())
}

/// CR and LF never reach a header field (no header injection): each becomes a space.
fn one_line(text: &str) -> String {
    text.replace(|c: char| c == '\r' || c == '\n', " ")
}

/// A field name: printable ASCII without `:` or space (RFC 5322 2.2).
fn is_field_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_graphic() && c != ':')
}

/// Fields the builder writes itself.
fn is_reserved_field(name: &str) -> bool {
    [
        "date",
        "from",
        "to",
        "cc",
        "bcc",
        "reply-to",
        "subject",
        "message-id",
        "in-reply-to",
        "references",
        "mime-version",
        "content-type",
        "content-transfer-encoding",
    ]
    .contains(&name.to_ascii_lowercase().as_str())
}

/// An unstructured field (`Subject`, extra fields): plain ASCII folded at spaces near 78
/// columns, anything else as RFC 2047 encoded words, one per line.
pub fn unstructured_field(name: &str, value: &str) -> String {
    let value = one_line(value);
    if value.is_empty() {
        return format!("{name}:\r\n");
    }
    if is_plain_ascii(&value) {
        return fold_words(name, value.split(' '));
    }
    let mut out = format!("{name}:");
    for (i, word) in encoded_words(&value).iter().enumerate() {
        if i > 0 {
            out.push_str("\r\n");
        }
        out.push(' ');
        out.push_str(word);
    }
    out.push_str("\r\n");
    out
}

/// `name: w1 w2 ...`, a line break before a word that would pass column 78.
fn fold_words<'a>(name: &str, words: impl Iterator<Item = &'a str>) -> String {
    let mut out = String::new();
    let mut line = format!("{name}:");
    let mut line_has_word = false;
    for word in words {
        if line_has_word && !word.is_empty() && line.len() + 1 + word.len() > 78 {
            out.push_str(&line);
            out.push_str("\r\n");
            line.clear();
            line_has_word = false;
        }
        line.push(' ');
        line.push_str(word);
        line_has_word |= !word.is_empty();
    }
    out.push_str(&line);
    out.push_str("\r\n");
    out
}

/// An address list field: `name: a, b, ...`, folded after a comma near 78 columns.
pub fn address_list_field(name: &str, addresses: &[String]) -> String {
    let formatted: Vec<String> = addresses
        .iter()
        .filter(|a| !a.trim().is_empty())
        .map(|a| format_address(a))
        .collect();
    let count = formatted.len();
    let items: Vec<String> = formatted
        .into_iter()
        .enumerate()
        .map(|(i, a)| if i + 1 < count { format!("{a},") } else { a })
        .collect();
    fold_items(name, &items)
}

/// A field of space-separated words (`References`), folded near 78 columns.
fn word_list_field(name: &str, words: &[String]) -> String {
    fold_items(name, words)
}

/// `name: i1 i2 ...` where each item stays on one line, a line break before an item that would
/// pass column 78.
fn fold_items(name: &str, items: &[String]) -> String {
    let mut out = String::new();
    let mut line = format!("{name}:");
    let mut line_has_item = false;
    for item in items {
        if line_has_item && line.len() + 1 + item.len() > 78 {
            out.push_str(&line);
            out.push_str("\r\n");
            line.clear();
        }
        line.push(' ');
        line.push_str(item);
        line_has_item = true;
    }
    out.push_str(&line);
    out.push_str("\r\n");
    out
}

/// RFC 2047 encoded words (`=?utf-8?B?...?=`) for `text`, each at most 60 characters (36 bytes
/// of UTF-8, never split inside a character), so a field line with one of them stays under 76.
pub fn encoded_words(text: &str) -> Vec<String> {
    const MAX_BYTES: usize = 36;
    let mut words = Vec::new();
    let mut chunk = String::new();
    for c in text.chars() {
        if !chunk.is_empty() && chunk.len() + c.len_utf8() > MAX_BYTES {
            words.push(format!("=?utf-8?B?{}?=", BASE64.encode(chunk.as_bytes())));
            chunk.clear();
        }
        chunk.push(c);
    }
    if !chunk.is_empty() || words.is_empty() {
        words.push(format!("=?utf-8?B?{}?=", BASE64.encode(chunk.as_bytes())));
    }
    words
}

/// The address of `Name <local@domain>` or of a bare `local@domain`, trimmed.
pub fn address_spec(address: &str) -> String {
    let address = address.trim();
    if address.ends_with('>') {
        if let Some(open) = address.rfind('<') {
            return address[open + 1..address.len() - 1].trim().to_string();
        }
    }
    address.to_string()
}

/// The display name of `Name <local@domain>` (quotes and escapes removed); `None` when there is
/// none.
pub fn display_name(address: &str) -> Option<String> {
    let address = address.trim();
    if !address.ends_with('>') {
        return None;
    }
    let open = address.rfind('<')?;
    let mut name = address[..open].trim();
    if name.len() >= 2 && name.starts_with('"') && name.ends_with('"') {
        name = &name[1..name.len() - 1];
    }
    let mut unescaped = String::with_capacity(name.len());
    let mut chars = name.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                unescaped.push(next);
            }
        } else {
            unescaped.push(c);
        }
    }
    let unescaped = unescaped.trim().to_string();
    (!unescaped.is_empty()).then_some(unescaped)
}

/// The domain of an address, in lower case.
pub fn address_domain(address: &str) -> Option<String> {
    let spec = address_spec(address);
    let (_, domain) = spec.rsplit_once('@')?;
    let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    (!domain.is_empty()).then_some(domain)
}

/// An address as a header field writes it: `Name <local@domain>` (the name quoted or encoded as
/// needed) or `local@domain`.
pub fn format_address(address: &str) -> String {
    let spec = one_line(&address_spec(address));
    match display_name(address) {
        None => spec,
        Some(name) => format!("{} <{spec}>", phrase(&one_line(&name))),
    }
}

/// A display name as an RFC 5322 phrase: as is when it is plain words, quoted when it holds
/// specials, encoded words when it is not ASCII.
fn phrase(name: &str) -> String {
    if !is_plain_ascii(name) {
        return encoded_words(name).join(" ");
    }
    if name.contains(|c: char| "()<>[]:;@\\,.\"".contains(c)) {
        return format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""));
    }
    name.to_string()
}

/// A Message-ID with angle brackets.
pub fn angle(message_id: &str) -> String {
    let id = one_line(message_id.trim());
    let id = id.trim_start_matches('<').trim_end_matches('>');
    format!("<{id}>")
}

/// `secs` since 1970 as an RFC 5322 date in UTC: `Thu, 01 Oct 2026 03:04:05 +0000`.
pub fn rfc5322_date(secs: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp(secs, 0)
        .map(|d| d.format("%a, %d %b %Y %H:%M:%S +0000").to_string())
        .unwrap_or_else(|| "Thu, 01 Jan 1970 00:00:00 +0000".to_string())
}

/// RFC 2231 / 5987 percent-encoding of UTF-8 (attribute characters stay).
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

// ==== bodies ====

/// Every line end (CRLF, lone LF, lone CR) as CRLF.
pub fn normalize_crlf(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() + input.len() / 32 + 2);
    let mut i = 0;
    while i < input.len() {
        match input[i] {
            b'\r' => {
                out.extend_from_slice(b"\r\n");
                if input.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
            }
            b'\n' => out.extend_from_slice(b"\r\n"),
            b => out.push(b),
        }
        i += 1;
    }
    out
}

/// [`normalize_crlf`] for text.
pub fn normalize_newlines(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 32 + 2);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                out.push_str("\r\n");
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
            }
            '\n' => out.push_str("\r\n"),
            c => out.push(c),
        }
    }
    out
}

fn with_final_crlf(mut text: String) -> String {
    if !text.ends_with("\r\n") {
        text.push_str("\r\n");
    }
    text
}

/// Whether text (CRLF line ends) must be quoted-printable rather than 7bit: anything but
/// printable ASCII, space and tab; a line over 76 characters; a line ending in white space
/// (transports strip it); or `=_` (the boundary prefix).
pub fn needs_encoding(text: &str) -> bool {
    text.contains("=_")
        || text.split("\r\n").any(|line| {
            line.len() > 76
                || line.ends_with(|c: char| c == ' ' || c == '\t')
                || !line
                    .chars()
                    .all(|c| c == ' ' || c == '\t' || c.is_ascii_graphic())
        })
}

/// Quoted-printable (RFC 2045 6.7) of UTF-8 text: line ends become hard CRLF breaks, output
/// lines are at most 76 characters (soft breaks `=`), and white space at a line end is encoded.
pub fn quoted_printable(text: &str) -> String {
    let text = normalize_newlines(text);
    let mut out = String::with_capacity(text.len() + text.len() / 8 + 8);
    let mut lines: Vec<&str> = text.split("\r\n").collect();
    if text.ends_with("\r\n") {
        lines.pop();
    }
    for line in lines {
        let bytes = line.as_bytes();
        let mut column = 0usize;
        for (i, &b) in bytes.iter().enumerate() {
            let last = i + 1 == bytes.len();
            let literal = match b {
                b'=' => false,
                b' ' | b'\t' => !last,
                33..=126 => true,
                _ => false,
            };
            let width = if literal { 1 } else { 3 };
            // 75 + the soft break's "=" = 76 columns.
            if column + width > 75 {
                out.push_str("=\r\n");
                column = 0;
            }
            if literal {
                out.push(b as char);
            } else {
                out.push_str(&format!("={b:02X}"));
            }
            column += width;
        }
        out.push_str("\r\n");
    }
    out
}

/// Base64 in lines of 76 characters, each ending in CRLF.
pub fn base64_lines(bytes: &[u8]) -> String {
    let encoded = BASE64.encode(bytes);
    let mut out = String::with_capacity(encoded.len() + encoded.len() / 76 * 2 + 2);
    for chunk in encoded.as_bytes().chunks(76) {
        // Base64 output is ASCII.
        out.push_str(std::str::from_utf8(chunk).unwrap_or_default());
        out.push_str("\r\n");
    }
    out
}

/// RFC 5321 4.5.2 transparency: a second dot in front of every line that starts with one.
/// `message` must have CRLF line ends; the result ends in CRLF.
pub fn dot_stuff(message: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(message.len() + message.len() / 64 + 4);
    let mut line_start = true;
    for &b in message {
        if line_start && b == b'.' {
            out.push(b'.');
        }
        out.push(b);
        line_start = b == b'\n';
    }
    if !out.ends_with(b"\r\n") {
        out.extend_from_slice(b"\r\n");
    }
    out
}

/// What follows `DATA`: the message with CRLF line ends, dot-stuffed, and the `.` line.
pub fn wire_data(message: &[u8]) -> Vec<u8> {
    let mut data = dot_stuff(&normalize_crlf(message));
    data.extend_from_slice(b".\r\n");
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-10-01T08:30:00Z
    const OCT_1: i64 = 1_790_843_400;

    fn text(bytes: &[u8]) -> String {
        String::from_utf8(bytes.to_vec()).expect("a built message is ASCII")
    }

    #[test]
    fn a_plain_text_mail_is_one_7bit_part_with_every_field() {
        let built = MessageBuilder::new()
            .from("Ada Lovelace <ada@example.org>")
            .to("ben@example.org")
            .subject("Lunch")
            .text("See you at noon.\n")
            .date(OCT_1)
            .message_id("m1@example.org")
            .build();
        assert_eq!(built.message_id, "<m1@example.org>");
        assert_eq!(
            text(&built.bytes),
            "Date: Thu, 01 Oct 2026 08:30:00 +0000\r\n\
             From: Ada Lovelace <ada@example.org>\r\n\
             To: ben@example.org\r\n\
             Subject: Lunch\r\n\
             Message-ID: <m1@example.org>\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: text/plain; charset=utf-8\r\n\
             Content-Transfer-Encoding: 7bit\r\n\
             \r\n\
             See you at noon.\r\n"
        );
    }

    #[test]
    fn text_and_html_with_an_attachment_nest_alternative_inside_mixed() {
        let built = MessageBuilder::new()
            .from("ada@example.org")
            .to("ben@example.org")
            .cc("Cy <cy@example.org>")
            .subject("Plan")
            .text("Plan attached.")
            .html("<p>Plan attached.</p>")
            .attachment("plan.txt", "text/plain", b"step 1".to_vec())
            .in_reply_to("<m0@example.org>")
            .reference("m0@example.org")
            .date(OCT_1)
            .message_id("<m2@example.org>")
            .boundary("b1")
            .build();
        assert_eq!(
            text(&built.bytes),
            "Date: Thu, 01 Oct 2026 08:30:00 +0000\r\n\
             From: ada@example.org\r\n\
             To: ben@example.org\r\n\
             Cc: Cy <cy@example.org>\r\n\
             Subject: Plan\r\n\
             Message-ID: <m2@example.org>\r\n\
             In-Reply-To: <m0@example.org>\r\n\
             References: <m0@example.org>\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: multipart/mixed;\r\n boundary=\"=_b1_mix\"\r\n\
             \r\n\
             --=_b1_mix\r\n\
             Content-Type: multipart/alternative;\r\n boundary=\"=_b1_alt\"\r\n\
             \r\n\
             --=_b1_alt\r\n\
             Content-Type: text/plain; charset=utf-8\r\n\
             Content-Transfer-Encoding: 7bit\r\n\
             \r\n\
             Plan attached.\r\n\
             --=_b1_alt\r\n\
             Content-Type: text/html; charset=utf-8\r\n\
             Content-Transfer-Encoding: 7bit\r\n\
             \r\n\
             <p>Plan attached.</p>\r\n\
             --=_b1_alt--\r\n\
             --=_b1_mix\r\n\
             Content-Type: text/plain;\r\n name=\"plan.txt\"\r\n\
             Content-Disposition: attachment;\r\n filename=\"plan.txt\"\r\n\
             Content-Transfer-Encoding: base64\r\n\
             \r\n\
             c3RlcCAx\r\n\
             --=_b1_mix--\r\n"
        );
    }

    #[test]
    fn a_non_ascii_subject_and_name_become_encoded_words() {
        let built = MessageBuilder::new()
            .from("Jürgen Müller <j@example.de>")
            .to("ben@example.org")
            .subject("Grüße aus Köln")
            .text("Hallo")
            .date(OCT_1)
            .message_id("m3@example.de")
            .build();
        let message = text(&built.bytes);
        assert!(
            message.contains("From: =?utf-8?B?SsO8cmdlbiBNw7xsbGVy?= <j@example.de>\r\n"),
            "{message}"
        );
        assert!(
            message.contains("Subject: =?utf-8?B?R3LDvMOfZSBhdXMgS8O2bG4=?=\r\n"),
            "{message}"
        );
    }

    #[test]
    fn a_long_encoded_subject_is_split_into_words_of_whole_characters() {
        let subject = "ä".repeat(40); // 80 bytes
        let field = unstructured_field("Subject", &subject);
        let lines: Vec<&str> = field.trim_end().split("\r\n").collect();
        assert_eq!(lines.len(), 3, "{field}");
        for line in &lines {
            assert!(line.len() <= 76, "{line}");
        }
        // 36 bytes = 18 whole characters per word.
        assert_eq!(
            lines[1],
            format!(" =?utf-8?B?{}?=", BASE64.encode("ä".repeat(18)))
        );
    }

    #[test]
    fn a_long_ascii_subject_folds_at_spaces_before_column_78() {
        let subject = "word ".repeat(30);
        let field = unstructured_field("Subject", subject.trim_end());
        for line in field.trim_end().split("\r\n") {
            assert!(line.len() <= 78, "{line:?}");
        }
        assert!(field.contains("\r\n word"), "{field}");
        let unfolded = field.replace("\r\n", "");
        assert_eq!(
            unfolded.trim_end(),
            format!("Subject: {}", subject.trim_end())
        );
    }

    #[test]
    fn display_names_with_specials_are_quoted_and_header_injection_is_impossible() {
        assert_eq!(
            format_address("Doe, John <john@example.org>"),
            "\"Doe, John\" <john@example.org>"
        );
        assert_eq!(
            format_address("\"Ann \\\"A.\\\" Lee\" <ann@example.org>"),
            "\"Ann \\\"A.\\\" Lee\" <ann@example.org>"
        );
        assert_eq!(format_address("  bob@example.org "), "bob@example.org");
        let field = unstructured_field("Subject", "hi\r\nBcc: victim@example.org");
        assert_eq!(field, "Subject: hi  Bcc: victim@example.org\r\n");
    }

    #[test]
    fn addresses_parse_into_spec_name_and_domain() {
        assert_eq!(address_spec("Ada <ADA@Example.org>"), "ADA@Example.org");
        assert_eq!(
            address_domain("Ada <ADA@Example.org>").as_deref(),
            Some("example.org")
        );
        assert_eq!(
            display_name("Ada <ada@example.org>").as_deref(),
            Some("Ada")
        );
        assert_eq!(display_name("ada@example.org"), None);
        assert_eq!(address_domain("no-at-sign"), None);
    }

    #[test]
    fn quoted_printable_keeps_lines_at_76_and_encodes_what_it_must() {
        assert_eq!(quoted_printable("a=b"), "a=3Db\r\n");
        assert_eq!(
            quoted_printable("trailing \nnext"),
            "trailing=20\r\nnext\r\n"
        );
        assert_eq!(quoted_printable("Grüße"), "Gr=C3=BC=C3=9Fe\r\n");
        let long = "x".repeat(200);
        let encoded = quoted_printable(&long);
        for line in encoded.trim_end().split("\r\n") {
            assert!(line.len() <= 76, "{line}");
        }
        assert_eq!(encoded.replace("=\r\n", "").trim_end(), long);
    }

    #[test]
    fn non_ascii_text_goes_quoted_printable_and_long_lines_too() {
        let built = MessageBuilder::new()
            .from("a@example.org")
            .to("b@example.org")
            .text("Grüße")
            .date(OCT_1)
            .message_id("m4@example.org")
            .build();
        let message = text(&built.bytes);
        assert!(
            message.ends_with(
                "Content-Transfer-Encoding: quoted-printable\r\n\r\nGr=C3=BC=C3=9Fe\r\n"
            ),
            "{message}"
        );
        assert!(needs_encoding(&"y".repeat(77)));
        assert!(!needs_encoding("short\r\nlines"));
    }

    #[test]
    fn a_unicode_file_name_uses_rfc_2231_and_an_encoded_name() {
        let built = MessageBuilder::new()
            .from("a@example.org")
            .to("b@example.org")
            .attachment("Bericht €.pdf", "application/pdf", vec![1, 2, 3])
            .attachment("x", "not a mime type", vec![])
            .date(OCT_1)
            .message_id("m5@example.org")
            .boundary("b5")
            .build();
        let message = text(&built.bytes);
        assert!(
            message.contains("filename*=utf-8''Bericht%20%E2%82%AC.pdf\r\n"),
            "{message}"
        );
        assert!(message.contains("name=\"=?utf-8?B?"), "{message}");
        assert!(
            message.contains("Content-Type: application/octet-stream;\r\n name=\"x\"\r\n"),
            "{message}"
        );
    }

    #[test]
    fn dot_stuffing_doubles_leading_dots_and_ends_in_crlf() {
        assert_eq!(
            dot_stuff(b".a\r\nb\r\n.\r\n..c"),
            b"..a\r\nb\r\n..\r\n...c\r\n"
        );
        assert_eq!(dot_stuff(b""), b"\r\n");
        assert_eq!(wire_data(b"x\n.\ny"), b"x\r\n..\r\ny\r\n.\r\n".to_vec());
    }

    #[test]
    fn every_line_end_becomes_crlf() {
        assert_eq!(
            normalize_crlf(b"a\nb\r\nc\rd\r\r\n"),
            b"a\r\nb\r\nc\r\nd\r\n\r\n"
        );
        assert_eq!(normalize_newlines("a\nb\rc"), "a\r\nb\r\nc");
    }

    #[test]
    fn a_built_message_is_all_ascii_with_crlf_only() {
        let built = MessageBuilder::new()
            .from("Zoë <zoe@example.org>")
            .to("b@example.org")
            .subject("Ünïcödé")
            .text("line one\nline twö\n.dot")
            .html("<p>ö</p>")
            .attachment("ü.bin", "application/octet-stream", vec![0, 255, 10, 13])
            .build();
        assert!(built.bytes.is_ascii());
        assert_eq!(normalize_crlf(&built.bytes), built.bytes);
        assert!(
            built.message_id.ends_with("@example.org>"),
            "{}",
            built.message_id
        );
    }
}
