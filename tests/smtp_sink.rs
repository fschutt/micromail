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

// ==== the raw-message API (0.2) ====

use micromail::{MessageBuilder, RecipientStatus};

fn local(addresses: &[&str]) -> Vec<String> {
    addresses.iter().map(|a| a.to_string()).collect()
}

#[test]
fn one_message_reaches_every_recipient_of_a_domain_in_one_session() {
    let (port, rx) = spawn_sink(SinkScript::default());
    let mut mailer = Mailer::new(config(port));
    let outcomes = mailer.send_raw(
        "Sender <sender@localhost>",
        &local(&["Ann <ann@localhost>", "bob@localhost", "ANN@localhost"]),
        b"Subject: hi\r\n\r\nhello\r\n",
    );
    assert_eq!(outcomes.len(), 2, "{outcomes:?}");
    assert!(outcomes.iter().all(|o| o.is_accepted()), "{outcomes:?}");
    let session = session_of(&rx);
    assert_eq!(session.accepted, vec!["ann@localhost", "bob@localhost"]);
    assert!(session
        .commands
        .iter()
        .any(|c| c == "MAIL FROM:<sender@localhost>"));
}

#[test]
fn a_rejected_recipient_is_reported_and_the_others_still_get_the_message() {
    let (port, rx) = spawn_sink(SinkScript {
        rcpt_replies: vec![(
            "bad@localhost".to_string(),
            "550 5.1.1 no such user".to_string(),
        )],
        ..SinkScript::default()
    });
    let outcomes = Mailer::new(config(port)).send_raw(
        "sender@localhost",
        &local(&["bad@localhost", "good@localhost"]),
        b"Subject: hi\r\n\r\nhello\r\n",
    );
    let bad = outcomes
        .iter()
        .find(|o| o.address == "bad@localhost")
        .unwrap();
    match &bad.status {
        RecipientStatus::Rejected { reply, .. } => {
            assert_eq!(reply.code, 550);
            assert_eq!(reply.enhanced.as_deref(), Some("5.1.1"));
        }
        other => panic!("{other:?}"),
    }
    let good = outcomes
        .iter()
        .find(|o| o.address == "good@localhost")
        .unwrap();
    assert!(good.is_accepted(), "{good:?}");
    assert!(session_of(&rx).message.is_some());
}

#[test]
fn a_relay_takes_the_recipients_of_every_domain_in_one_session() {
    let (port, rx) = spawn_sink(SinkScript::default());
    let outcomes = Mailer::new(Config::new("localhost").relay("127.0.0.1", port)).send_raw(
        "sender@example.org",
        &local(&["a@example.net", "b@example.com"]),
        b"Subject: hi\r\n\r\nhello\r\n",
    );
    assert!(outcomes.iter().all(|o| o.is_accepted()), "{outcomes:?}");
    assert_eq!(
        session_of(&rx).accepted,
        vec!["a@example.net", "b@example.com"]
    );
}

#[test]
fn a_built_message_arrives_byte_for_byte() {
    let (port, rx) = spawn_sink(SinkScript::default());
    let built = MessageBuilder::new()
        .from("Zoë <zoe@localhost>")
        .to("ann@localhost")
        .subject("Grüße")
        .text("line\n.dot line\n.\nend")
        .html("<p>hi</p>")
        .attachment("a.bin", "application/octet-stream", vec![0, 1, 2, 255])
        .build();
    let outcomes = Mailer::new(config(port)).send_raw(
        "zoe@localhost",
        &local(&["ann@localhost"]),
        &built.bytes,
    );
    assert!(outcomes.iter().all(|o| o.is_accepted()), "{outcomes:?}");
    let session = session_of(&rx);
    assert!(!session.bare_line_end);
    assert_eq!(
        session.message.expect("a message arrived").as_bytes(),
        &built.bytes[..]
    );
}

#[test]
fn a_4xx_reply_to_the_data_defers_every_recipient() {
    let (port, _rx) = spawn_sink(SinkScript {
        data_reply: Some("451 4.3.0 try again later".to_string()),
        ..SinkScript::default()
    });
    let outcomes = Mailer::new(config(port)).send_raw(
        "sender@localhost",
        &local(&["a@localhost", "b@localhost"]),
        b"Subject: hi\r\n\r\nhello\r\n",
    );
    assert_eq!(outcomes.len(), 2);
    for outcome in &outcomes {
        match &outcome.status {
            RecipientStatus::Deferred {
                reply: Some(reply), ..
            } => assert_eq!(reply.code, 451),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_server_that_refuses_at_the_greeting_rejects_everyone_with_its_reply() {
    let (port, _rx) = spawn_sink(SinkScript {
        greeting: Some("554 5.7.1 your IP is on a block list".to_string()),
        ..SinkScript::default()
    });
    let outcomes = Mailer::new(config(port)).send_raw(
        "sender@localhost",
        &local(&["a@localhost"]),
        b"Subject: hi\r\n\r\nhello\r\n",
    );
    match &outcomes[0].status {
        RecipientStatus::Rejected { reply, server } => {
            assert_eq!(reply.code, 554);
            assert_eq!(reply.enhanced.as_deref(), Some("5.7.1"));
            assert_eq!(server, "127.0.0.1");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn require_tls_never_sends_the_envelope_to_a_server_without_starttls() {
    let (port, rx) = spawn_sink(SinkScript::default());
    let outcomes = Mailer::new(config(port).require_tls(true)).send_raw(
        "sender@localhost",
        &local(&["a@localhost"]),
        b"Subject: hi\r\n\r\nhello\r\n",
    );
    assert!(
        matches!(outcomes[0].status, RecipientStatus::Deferred { .. }),
        "{outcomes:?}"
    );
    let session = session_of(&rx);
    assert!(
        !session.commands.iter().any(|c| c.starts_with("MAIL FROM")),
        "{:?}",
        session.commands
    );
}
