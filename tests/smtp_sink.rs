//! What actually goes over the wire, against a local SMTP sink (tests/common).

mod common;

use common::{session_of, spawn_sink, SinkScript};
use micromail::{Config, Mail, Mailer};

fn config(port: u16) -> Config {
    Config::new("localhost").ports(vec![port])
}

fn mail(body: &str) -> Mail {
    Mail::new()
        .from("sender@localhost")
        .to("rcpt@localhost")
        .subject("sink test")
        .body(body)
}

/// Every real MX offers STARTTLS. A client that cannot speak TLS (built without the `tls`
/// feature) must not ask for it; a client that asks must then send a TLS handshake record
/// (0x16), never plaintext SMTP to a server that waits for a ClientHello.
#[test]
fn a_client_never_speaks_plaintext_after_the_server_agreed_to_starttls() {
    let (port, rx) = spawn_sink(SinkScript {
        offer_starttls: true,
        ..SinkScript::default()
    });
    let _ = Mailer::new(config(port)).send_sync(mail("hello"));
    let session = session_of(&rx);
    if let Some(first) = session.after_starttls {
        assert!(
            first.is_empty() || first[0] == 0x16,
            "after `220 ready to start TLS` the client must send a TLS handshake record (0x16) \
             or hang up, not plaintext SMTP: got {:?}",
            String::from_utf8_lossy(&first)
        );
    }
}

/// Without `MIME-Version: 1.0` (RFC 2045 section 4) a client may show a multipart body as raw
/// text.
#[test]
fn a_mail_declares_mime_version_1_0() {
    let (port, rx) = spawn_sink(SinkScript::default());
    Mailer::new(config(port))
        .send_sync(mail("hello"))
        .expect("the sink accepts the mail");
    let message = session_of(&rx).message.expect("a message arrived");
    let headers = message.split("\r\n\r\n").next().unwrap_or_default();
    assert!(
        headers
            .lines()
            .any(|h| h.to_ascii_lowercase().replace(' ', "") == "mime-version:1.0"),
        "the header block must carry `MIME-Version: 1.0`:\n{headers}"
    );
}

/// RFC 5321 section 4.5.2: the client doubles the dot of every line that starts with one,
/// because the server removes it; a line holding only `.` would otherwise end DATA early.
#[test]
fn a_body_line_that_starts_with_a_dot_arrives_intact() {
    let (port, rx) = spawn_sink(SinkScript::default());
    Mailer::new(config(port))
        .send_sync(mail("steps:\r\n.config/app was missing\r\n.\r\nthe end"))
        .expect("the sink accepts the mail");
    let message = session_of(&rx).message.expect("a message arrived");
    assert!(
        message.contains("\r\n.config/app was missing\r\n.\r\nthe end"),
        "dot-led lines must survive the SMTP transparency rule:\n{message}"
    );
}

/// A body with mixed line ends (some CRLF, some bare LF or CR) goes out with CRLF only: strict
/// servers reject bare LF (SMTP smuggling defences).
#[test]
fn a_body_with_mixed_line_ends_goes_out_with_crlf_only() {
    let (port, rx) = spawn_sink(SinkScript::default());
    Mailer::new(config(port))
        .send_sync(mail("first\r\nsecond\nthird\rfourth"))
        .expect("the sink accepts the mail");
    let session = session_of(&rx);
    assert!(
        !session.bare_line_end,
        "every DATA line must end in CRLF:\n{}",
        session.message.unwrap_or_default()
    );
}
