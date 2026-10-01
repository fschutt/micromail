//! The SMTP client: where a message goes (the recipients' MX hosts, or one relay), the session
//! with each server, and what happened to every recipient.
//!
//! Direct delivery groups the recipients by domain, looks up each domain's MX hosts and tries
//! them in order of preference, on [`Config::ports`] (25). A relay gets every recipient in one
//! session. In a session:
//!
//! 1. greeting, `EHLO` (`HELO` when EHLO is refused);
//! 2. `STARTTLS` when the server offers it, [`Config::use_tls`] is on and this build can speak
//!    TLS - never otherwise, so a client without TLS never leaves a server waiting for a
//!    handshake. A failed handshake connects again without TLS, unless [`Config::require_tls`];
//! 3. `AUTH LOGIN` when [`Config::auth`] is set (only over TLS, or to this computer);
//! 4. `MAIL FROM`, one `RCPT TO` per recipient, `DATA`, the message with CRLF line ends and
//!    dot-stuffing (RFC 5321 4.5.2), `.`, `QUIT`.
//!
//! A host that cannot be reached, or answers 4xx before any recipient (greeting, EHLO, MAIL),
//! hands over to the next MX. Replies to recipients are final: 2xx accepted, 4xx deferred
//! (retry later), 5xx rejected (never retry).

use crate::{
    config::Config,
    connection::{self, Connected},
    dns,
    error::Error,
    io::{self, HttpStatusMessage},
    message, utils,
};

/// A server's reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    /// The three-digit code (`550`).
    pub code: u16,
    /// The enhanced status code (RFC 3463, `5.7.1`), when the reply has one.
    pub enhanced: Option<String>,
    /// The reply's text, lines joined with spaces (enhanced code included).
    pub text: String,
}

impl Reply {
    /// 5xx: the server will never accept this.
    pub fn is_permanent(&self) -> bool {
        self.code >= 500
    }

    fn from_lines(lines: &[HttpStatusMessage]) -> Option<Reply> {
        let last = lines.last()?;
        let text = lines
            .iter()
            .map(|l| l.message.trim())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        Some(Reply {
            code: last.code,
            enhanced: enhanced_code(&last.message),
            text,
        })
    }

    /// A reply made up on this side (an address that cannot be sent to).
    pub fn local(code: u16, enhanced: &str, text: &str) -> Reply {
        Reply {
            code,
            enhanced: Some(enhanced.to_string()),
            text: format!("{enhanced} {text}"),
        }
    }
}

impl std::fmt::Display for Reply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.code, self.text)
    }
}

/// The enhanced status code at the start of a reply text (`5.7.1 ...`).
fn enhanced_code(text: &str) -> Option<String> {
    let word = text.split_whitespace().next()?;
    let mut parts = word.split('.');
    let class = parts.next()?;
    let subject = parts.next()?;
    let detail = parts.next()?;
    let valid = parts.next().is_none()
        && matches!(class, "2" | "4" | "5")
        && !subject.is_empty()
        && subject.len() <= 3
        && subject.bytes().all(|b| b.is_ascii_digit())
        && !detail.is_empty()
        && detail.len() <= 3
        && detail.bytes().all(|b| b.is_ascii_digit());
    valid.then(|| word.to_string())
}

/// What happened to one recipient.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecipientStatus {
    /// The server took the message for this recipient (2xx after the data).
    Accepted {
        /// The host that took it.
        server: String,
    },
    /// Not delivered yet, try again later: 4xx, no connection, a timeout, DNS down.
    Deferred {
        reply: Option<Reply>,
        /// What went wrong, for people.
        reason: String,
    },
    /// Never deliverable as sent (5xx, a malformed address, a domain that does not exist).
    Rejected {
        reply: Reply,
        /// The host that refused (empty: refused on this side).
        server: String,
    },
}

/// One recipient and what happened to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipientOutcome {
    /// The address (`local@domain`).
    pub address: String,
    pub status: RecipientStatus,
}

impl RecipientOutcome {
    pub fn is_accepted(&self) -> bool {
        matches!(self.status, RecipientStatus::Accepted { .. })
    }
}

/// Where a group of recipients goes.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Mx(String),
    Relay(String, u16),
}

/// Delivers `message` (a whole RFC 5322 message) from `from` to `recipients` (addresses, with
/// or without display names; Bcc included). One outcome per distinct recipient.
pub fn deliver(
    config: &Config,
    from: &str,
    recipients: &[String],
    message: &[u8],
    log: &mut Vec<String>,
) -> Vec<RecipientOutcome> {
    let from = message::address_spec(from);
    let mut outcomes = Vec::new();
    let mut valid: Vec<String> = Vec::new();
    for recipient in recipients {
        let address = message::address_spec(recipient);
        if address.is_empty()
            || valid.iter().any(|v| v.eq_ignore_ascii_case(&address))
            || outcomes
                .iter()
                .any(|o: &RecipientOutcome| o.address.eq_ignore_ascii_case(&address))
        {
            continue;
        }
        match check_address(&address) {
            Ok(()) => valid.push(address),
            Err(why) => outcomes.push(RecipientOutcome {
                address,
                status: RecipientStatus::Rejected {
                    reply: Reply::local(553, "5.1.3", why),
                    server: String::new(),
                },
            }),
        }
    }
    if valid.is_empty() {
        return outcomes;
    }
    if !from.is_empty() {
        if let Err(why) = check_address(&from) {
            let reply = Reply::local(553, "5.1.7", &format!("the sender address: {why}"));
            outcomes.extend(valid.into_iter().map(|address| RecipientOutcome {
                address,
                status: RecipientStatus::Rejected {
                    reply: reply.clone(),
                    server: String::new(),
                },
            }));
            return outcomes;
        }
    }
    let data = message::wire_data(message);
    for (target, group) in targets(config, &valid) {
        outcomes.extend(deliver_group(config, &target, &from, &group, &data, log));
    }
    outcomes
}

/// An address SMTP can carry: `local@domain`, ASCII (no SMTPUTF8 yet), no white space, no
/// angle brackets, no control characters.
fn check_address(address: &str) -> Result<(), &'static str> {
    let Some((local, domain)) = address.rsplit_once('@') else {
        return Err("not an address (no @)");
    };
    if local.is_empty() || domain.is_empty() {
        return Err("not an address");
    }
    if !address.is_ascii() {
        return Err("addresses with non-ASCII characters cannot be sent yet");
    }
    if address
        .bytes()
        .any(|b| b.is_ascii_control() || b == b' ' || b == b'<' || b == b'>')
    {
        return Err("the address holds a space, an angle bracket or a control character");
    }
    Ok(())
}

/// The relay with everyone, or one MX target per recipient domain (in first-seen order).
fn targets(config: &Config, recipients: &[String]) -> Vec<(Target, Vec<String>)> {
    if let Some(relay) = &config.relay {
        return vec![(
            Target::Relay(relay.host.clone(), relay.port),
            recipients.to_vec(),
        )];
    }
    let mut groups: Vec<(Target, Vec<String>)> = Vec::new();
    for recipient in recipients {
        let domain = message::address_domain(recipient).unwrap_or_default();
        match groups
            .iter_mut()
            .find(|(t, _)| *t == Target::Mx(domain.clone()))
        {
            Some((_, group)) => group.push(recipient.clone()),
            None => groups.push((Target::Mx(domain), vec![recipient.clone()])),
        }
    }
    groups
}

fn deferred(address: &str, reply: Option<Reply>, reason: &str) -> RecipientOutcome {
    RecipientOutcome {
        address: address.to_string(),
        status: RecipientStatus::Deferred {
            reply,
            reason: reason.to_string(),
        },
    }
}

fn rejected(address: &str, reply: &Reply, server: &str) -> RecipientOutcome {
    RecipientOutcome {
        address: address.to_string(),
        status: RecipientStatus::Rejected {
            reply: reply.clone(),
            server: server.to_string(),
        },
    }
}

/// Every recipient deferred or rejected by the same reply.
fn all_by_reply(recipients: &[String], reply: &Reply, server: &str) -> Vec<RecipientOutcome> {
    recipients
        .iter()
        .map(|r| {
            if reply.is_permanent() {
                rejected(r, reply, server)
            } else {
                deferred(r, Some(reply.clone()), &format!("{server}: {reply}"))
            }
        })
        .collect()
}

/// How a session ended.
enum Session {
    /// Every recipient has its outcome.
    Done(Vec<RecipientOutcome>),
    /// Nothing was handed over; try the next host.
    NextHost(String),
    /// The TLS handshake failed; connect again without STARTTLS.
    RetryWithoutTls(String),
}

fn deliver_group(
    config: &Config,
    target: &Target,
    from: &str,
    recipients: &[String],
    data: &[u8],
    log: &mut Vec<String>,
) -> Vec<RecipientOutcome> {
    let hosts: Vec<(String, Vec<u16>)> = match target {
        Target::Relay(host, port) => vec![(host.clone(), vec![*port])],
        Target::Mx(_) if config.test_mode => {
            vec![("localhost.testmode".to_string(), vec![25])]
        }
        Target::Mx(domain) => match dns::resolve_mx(domain) {
            Ok(records) => {
                dns::log_mx_records(&records, log);
                records
                    .into_iter()
                    .map(|r| (r.server, config.ports.clone()))
                    .collect()
            }
            Err(dns::MxFailure::NoSuchDomain(why)) => {
                log.push(why.clone());
                let reply = Reply::local(550, "5.1.2", &why);
                return recipients.iter().map(|r| rejected(r, &reply, "")).collect();
            }
            Err(dns::MxFailure::Temporary(why)) => {
                log.push(why.clone());
                return recipients.iter().map(|r| deferred(r, None, &why)).collect();
            }
        },
    };
    let mut last = String::from("no mail server to try");
    for (host, ports) in hosts {
        'ports: for port in ports {
            let mut allow_tls = true;
            loop {
                let connected = if config.test_mode {
                    Some(connection::mock_connection(log))
                } else {
                    let addresses = connection::resolve(&host, port);
                    if addresses.is_empty() {
                        last = format!("{host}: no address");
                        log.push(last.clone());
                        break 'ports;
                    }
                    connection::connect(&addresses, config, log)
                };
                let Some(connected) = connected else {
                    last = format!("could not connect to {host} port {port}");
                    continue 'ports;
                };
                match session(
                    config, connected, &host, from, recipients, data, allow_tls, log,
                ) {
                    Session::Done(outcomes) => return outcomes,
                    Session::NextHost(why) => {
                        last = format!("{host}: {why}");
                        log.push(last.clone());
                        break 'ports;
                    }
                    Session::RetryWithoutTls(why) => {
                        log.push(format!("{host}: {why}; connecting again without TLS"));
                        allow_tls = false;
                    }
                }
            }
        }
    }
    recipients
        .iter()
        .map(|r| deferred(r, None, &last))
        .collect()
}

/// Sends one command line and reads its reply.
fn command(conn: &mut Connected, line: &str, log: &mut Vec<String>) -> Result<Reply, Error> {
    log.push(utils::sanitize_string_lite(line.trim_end()));
    io::secure_send(conn, line)?;
    read_reply(conn, log)
}

fn read_reply(conn: &mut Connected, log: &mut Vec<String>) -> Result<Reply, Error> {
    let lines = io::secure_read_all_logged(conn, log)?;
    Reply::from_lines(&lines)
        .ok_or_else(|| Error::Other("the server's reply has no status code".to_string()))
}

/// Says goodbye; the answer does not matter any more.
fn quit(conn: &mut Connected, log: &mut Vec<String>) {
    log.push("QUIT".to_string());
    if io::secure_send(conn, "QUIT\r\n").is_ok() {
        let _ = io::secure_read_logged(conn, log);
    }
}

/// What the EHLO reply offers.
#[derive(Debug, Default)]
struct Extensions {
    starttls: bool,
    eight_bit_mime: bool,
}

/// EHLO, or HELO when the server does not know EHLO.
fn greet(conn: &mut Connected, name: &str, log: &mut Vec<String>) -> Result<Extensions, String> {
    let line = format!("EHLO {name}\r\n");
    log.push(line.trim_end().to_string());
    io::secure_send(conn, &line).map_err(|e| format!("EHLO: {e}"))?;
    let lines = io::secure_read_all_logged(conn, log).map_err(|e| format!("EHLO: {e}"))?;
    let Some(last) = lines.last() else {
        return Err("EHLO: no reply".to_string());
    };
    if last.code / 100 == 2 {
        let keyword = |l: &HttpStatusMessage| {
            l.message
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_ascii_uppercase()
        };
        return Ok(Extensions {
            starttls: lines.iter().any(|l| keyword(l) == "STARTTLS"),
            eight_bit_mime: lines.iter().any(|l| keyword(l) == "8BITMIME"),
        });
    }
    if last.code / 100 == 5 {
        let reply =
            command(conn, &format!("HELO {name}\r\n"), log).map_err(|e| format!("HELO: {e}"))?;
        if reply.code / 100 == 2 {
            return Ok(Extensions::default());
        }
        return Err(format!("HELO: {reply}"));
    }
    Err(format!("EHLO: {} {}", last.code, last.message))
}

#[allow(clippy::too_many_arguments)]
fn session(
    config: &Config,
    mut conn: Connected,
    host: &str,
    from: &str,
    recipients: &[String],
    data: &[u8],
    allow_tls: bool,
    log: &mut Vec<String>,
) -> Session {
    let server = host.to_string();

    // 1. Greeting and EHLO.
    let greeting = match read_reply(&mut conn, log) {
        Ok(reply) => reply,
        Err(e) => return Session::NextHost(format!("no greeting ({e})")),
    };
    if greeting.is_permanent() {
        // "554 no service for you": this host will not take mail from this client.
        quit(&mut conn, log);
        return Session::Done(all_by_reply(recipients, &greeting, &server));
    }
    if greeting.code != 220 {
        quit(&mut conn, log);
        return Session::NextHost(format!("greeting {greeting}"));
    }
    let mut extensions = match greet(&mut conn, &config.domain, log) {
        Ok(extensions) => extensions,
        Err(why) => {
            quit(&mut conn, log);
            return Session::NextHost(why);
        }
    };

    // 2. STARTTLS.
    if !conn.is_secure() {
        let can_tls = config.test_mode || connection::tls_available(config);
        if extensions.starttls && config.use_tls && allow_tls && can_tls {
            match command(&mut conn, "STARTTLS\r\n", log) {
                Ok(reply) if reply.code == 220 => {
                    conn = match connection::upgrade_tls(conn, host, config) {
                        Ok(secure) => secure,
                        Err(e) if config.require_tls => {
                            return Session::NextHost(format!("TLS failed: {e}"))
                        }
                        Err(e) => return Session::RetryWithoutTls(format!("TLS failed: {e}")),
                    };
                    log.push("TLS established".to_string());
                    extensions = match greet(&mut conn, &config.domain, log) {
                        Ok(extensions) => extensions,
                        Err(why) => {
                            quit(&mut conn, log);
                            return Session::NextHost(why);
                        }
                    };
                }
                Ok(reply) => {
                    // Refused: the connection is still plain text and usable.
                    if config.require_tls {
                        quit(&mut conn, log);
                        return Session::NextHost(format!("STARTTLS refused: {reply}"));
                    }
                }
                Err(e) => return Session::NextHost(format!("STARTTLS: {e}")),
            }
        } else if config.require_tls {
            quit(&mut conn, log);
            let why = if !extensions.starttls {
                "the server offers no STARTTLS"
            } else if !can_tls {
                "this build cannot speak TLS"
            } else {
                "TLS is turned off"
            };
            return Session::NextHost(format!("TLS required: {why}"));
        }
    }

    // 3. AUTH (never in plain text to another computer).
    if let Some(auth) = &config.auth {
        if !conn.is_secure() && !config.test_mode && !conn.address.ip().is_loopback() {
            quit(&mut conn, log);
            let reply = Reply::local(
                530,
                "5.7.0",
                "the password is never sent over an unencrypted connection",
            );
            return Session::Done(all_by_reply(recipients, &reply, &server));
        }
        if let Err(reply) = authenticate(&mut conn, &auth.username, &auth.password, config, log) {
            quit(&mut conn, log);
            return Session::Done(all_by_reply(recipients, &reply, &server));
        }
    }

    // 4. The envelope.
    let body = if extensions.eight_bit_mime && !data.is_ascii() {
        " BODY=8BITMIME"
    } else {
        ""
    };
    match command(&mut conn, &format!("MAIL FROM:<{from}>{body}\r\n"), log) {
        Ok(reply) if reply.code / 100 == 2 => {}
        Ok(reply) if reply.is_permanent() => {
            quit(&mut conn, log);
            return Session::Done(all_by_reply(recipients, &reply, &server));
        }
        Ok(reply) => {
            quit(&mut conn, log);
            return Session::NextHost(format!("MAIL FROM: {reply}"));
        }
        Err(e) => return Session::NextHost(format!("MAIL FROM: {e}")),
    }
    let mut outcomes = Vec::with_capacity(recipients.len());
    let mut accepted: Vec<&String> = Vec::new();
    for (i, recipient) in recipients.iter().enumerate() {
        match command(&mut conn, &format!("RCPT TO:<{recipient}>\r\n"), log) {
            Ok(reply) if reply.code / 100 == 2 => accepted.push(recipient),
            Ok(reply) if reply.is_permanent() => {
                outcomes.push(rejected(recipient, &reply, &server))
            }
            Ok(reply) => {
                let reason = format!("{server}: {reply}");
                outcomes.push(deferred(recipient, Some(reply), &reason));
            }
            Err(e) => {
                let reason = format!("{server}: the connection broke ({e})");
                for r in accepted.iter().copied().chain(recipients[i..].iter()) {
                    outcomes.push(deferred(r, None, &reason));
                }
                return Session::Done(outcomes);
            }
        }
    }
    if accepted.is_empty() {
        quit(&mut conn, log);
        return Session::Done(outcomes);
    }

    // 5. The message.
    match command(&mut conn, "DATA\r\n", log) {
        Ok(reply) if reply.code == 354 => {}
        Ok(reply) => {
            quit(&mut conn, log);
            let accepted: Vec<String> = accepted.into_iter().cloned().collect();
            outcomes.extend(all_by_reply(&accepted, &reply, &server));
            return Session::Done(outcomes);
        }
        Err(e) => {
            let reason = format!("{server}: DATA: {e}");
            outcomes.extend(accepted.iter().map(|r| deferred(r, None, &reason)));
            return Session::Done(outcomes);
        }
    }
    if config.test_mode {
        // The mock's conversation record keeps the content (a real one never does).
        for line in String::from_utf8_lossy(data).lines() {
            log.push(utils::sanitize_string_lite(line));
        }
    } else {
        log.push(format!("<message, {} bytes>", data.len()));
    }
    conn.set_read_timeout(config.data_timeout);
    if let Err(e) = io::secure_send_bytes(&mut conn, data) {
        let reason = format!("{server}: sending the message failed ({e})");
        outcomes.extend(accepted.iter().map(|r| deferred(r, None, &reason)));
        return Session::Done(outcomes);
    }
    let reply = read_reply(&mut conn, log);
    conn.set_read_timeout(config.command_timeout);
    match reply {
        Ok(reply) if reply.code / 100 == 2 => {
            outcomes.extend(accepted.iter().map(|r| RecipientOutcome {
                address: r.to_string(),
                status: RecipientStatus::Accepted {
                    server: server.clone(),
                },
            }));
        }
        Ok(reply) => {
            let accepted: Vec<String> = accepted.into_iter().cloned().collect();
            outcomes.extend(all_by_reply(&accepted, &reply, &server));
        }
        Err(e) => {
            let reason = format!(
                "{server}: no answer after the message was sent ({e}); it may have arrived"
            );
            outcomes.extend(accepted.iter().map(|r| deferred(r, None, &reason)));
        }
    }
    quit(&mut conn, log);
    Session::Done(outcomes)
}

/// `AUTH LOGIN`. The password never enters the log of a real connection.
fn authenticate(
    conn: &mut Connected,
    username: &str,
    password: &str,
    config: &Config,
    log: &mut Vec<String>,
) -> Result<(), Reply> {
    use base64::engine::general_purpose::STANDARD as BASE64;
    use base64::Engine;

    let io_failure = |e: Error| Reply {
        code: 421,
        enhanced: None,
        text: format!("AUTH: {e}"),
    };
    let first = command(conn, "AUTH LOGIN\r\n", log).map_err(io_failure)?;
    if first.code != 334 {
        return Err(first);
    }
    let user = BASE64.encode(username);
    log.push(user.clone());
    io::secure_send(conn, &format!("{user}\r\n")).map_err(io_failure)?;
    let second = read_reply(conn, log).map_err(io_failure)?;
    if second.code != 334 {
        return Err(second);
    }
    let pass = BASE64.encode(password);
    if config.test_mode {
        log.push(pass.clone());
    } else {
        log.push("<credential redacted>".to_string());
    }
    io::secure_send(conn, &format!("{pass}\r\n")).map_err(io_failure)?;
    let done = read_reply(conn, log).map_err(io_failure)?;
    if done.code / 100 != 2 {
        return Err(done);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enhanced_codes_are_read_from_the_reply_text() {
        assert_eq!(enhanced_code("5.7.1 rejected").as_deref(), Some("5.7.1"));
        assert_eq!(enhanced_code("4.2.0 later").as_deref(), Some("4.2.0"));
        assert_eq!(enhanced_code("mailbox unavailable"), None);
        assert_eq!(enhanced_code("5.7 nope"), None);
    }

    #[test]
    fn recipients_are_grouped_by_domain_unless_a_relay_takes_them_all() {
        let recipients = vec![
            "a@one.example".to_string(),
            "b@two.example".to_string(),
            "c@ONE.example".to_string(),
        ];
        let direct = targets(&Config::new("me.example"), &recipients);
        assert_eq!(direct.len(), 2);
        assert_eq!(direct[0].0, Target::Mx("one.example".to_string()));
        assert_eq!(direct[0].1, vec!["a@one.example", "c@ONE.example"]);
        let relayed = targets(
            &Config::new("me.example").relay("127.0.0.1", 2525),
            &recipients,
        );
        assert_eq!(relayed.len(), 1);
        assert_eq!(relayed[0].0, Target::Relay("127.0.0.1".to_string(), 2525));
    }

    #[test]
    fn a_malformed_recipient_is_rejected_here_and_never_reaches_a_server() {
        let mut log = Vec::new();
        let outcomes = deliver(
            &Config::new("me.example").enable_test_mode(true),
            "me@me.example",
            &["no-at-sign".to_string(), "x <evil>@a.example".to_string()],
            b"Subject: x\r\n\r\nbody\r\n",
            &mut log,
        );
        assert_eq!(outcomes.len(), 2);
        assert!(outcomes.iter().all(
            |o| matches!(&o.status, RecipientStatus::Rejected { server, .. } if server.is_empty())
        ));
        assert!(log.is_empty(), "{log:?}");
    }
}
