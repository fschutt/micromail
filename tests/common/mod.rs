//! A one-shot SMTP sink on 127.0.0.1 for the integration tests: std only, no TLS.
//!
//! micromail routes a `...@localhost` recipient to 127.0.0.1 on the configured ports, so a sink
//! on an ephemeral port sees exactly the session a real MX would.

#![allow(dead_code)]

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::Duration,
};

/// How the sink answers.
#[derive(Debug, Clone, Default)]
pub struct SinkScript {
    /// Offer STARTTLS in the EHLO reply (the sink itself speaks no TLS).
    pub offer_starttls: bool,
    /// `RCPT TO` addresses (lower case, without brackets) answered with this reply instead of 250.
    pub rcpt_replies: Vec<(String, String)>,
    /// The greeting; default `220 sink ESMTP`.
    pub greeting: Option<String>,
    /// The reply to the end of DATA; default `250 queued`.
    pub data_reply: Option<String>,
}

/// What one SMTP session delivered to the sink.
#[derive(Debug, Default, Clone)]
pub struct Session {
    /// Every command line the client sent, without its line end (DATA content excluded).
    pub commands: Vec<String>,
    /// The bytes the client sent right after the sink answered `220` to `STARTTLS` (`None`: the
    /// client never asked for STARTTLS).
    pub after_starttls: Option<Vec<u8>>,
    /// `RCPT TO` addresses the sink accepted.
    pub accepted: Vec<String>,
    /// The message as a server stores it: RFC 5321 4.5.2 transparency applied (one leading dot
    /// of a line removed), terminator line dropped.
    pub message: Option<String>,
    /// A DATA line ended in a bare LF instead of CRLF, or held a bare CR.
    pub bare_line_end: bool,
}

/// A one-shot sink: its port and the session it saw.
pub fn spawn_sink(script: SinkScript) -> (u16, mpsc::Receiver<Session>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local port");
    let port = listener.local_addr().expect("the sink's address").port();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let Ok((stream, _)) = listener.accept() else {
            return;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = tx.send(serve(stream, &script));
    });
    (port, rx)
}

/// The session the sink saw (waits up to 30 s).
pub fn session_of(rx: &mpsc::Receiver<Session>) -> Session {
    rx.recv_timeout(Duration::from_secs(30))
        .expect("the client reached the sink")
}

fn say(out: &mut TcpStream, line: &str) {
    let _ = out.write_all(line.as_bytes());
}

fn serve(stream: TcpStream, script: &SinkScript) -> Session {
    let mut session = Session::default();
    let mut out = stream.try_clone().expect("clone the sink socket");
    let mut reader = BufReader::new(stream);
    let greeting = script
        .greeting
        .clone()
        .unwrap_or_else(|| "220 sink ESMTP".to_string());
    say(&mut out, &format!("{greeting}\r\n"));
    if !greeting.starts_with('2') {
        return session;
    }
    loop {
        let mut raw = Vec::new();
        match reader.read_until(b'\n', &mut raw) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let line = String::from_utf8_lossy(&raw).trim_end().to_string();
        session.commands.push(line.clone());
        let upper = line.to_ascii_uppercase();
        if upper.starts_with("EHLO") {
            if script.offer_starttls {
                say(
                    &mut out,
                    "250-sink\r\n250-PIPELINING\r\n250-STARTTLS\r\n250 8BITMIME\r\n",
                );
            } else {
                say(&mut out, "250-sink\r\n250-PIPELINING\r\n250 8BITMIME\r\n");
            }
        } else if upper.starts_with("HELO") {
            say(&mut out, "250 sink\r\n");
        } else if upper == "STARTTLS" {
            say(&mut out, "220 ready to start TLS\r\n");
            // A TLS client now sends its ClientHello. This sink speaks no TLS: what arrives
            // first is the whole proof.
            let mut buf = [0_u8; 64];
            let n = reader.read(&mut buf).unwrap_or(0);
            session.after_starttls = Some(buf[..n].to_vec());
            break;
        } else if upper.starts_with("MAIL FROM") {
            say(&mut out, "250 OK\r\n");
        } else if upper.starts_with("RCPT TO") {
            let address = line
                .split_once('<')
                .and_then(|(_, rest)| rest.split_once('>'))
                .map(|(a, _)| a.to_ascii_lowercase())
                .unwrap_or_default();
            match script.rcpt_replies.iter().find(|(a, _)| *a == address) {
                Some((_, reply)) => say(&mut out, &format!("{reply}\r\n")),
                None => {
                    session.accepted.push(address);
                    say(&mut out, "250 OK\r\n");
                }
            }
        } else if upper == "DATA" {
            say(&mut out, "354 end with <CRLF>.<CRLF>\r\n");
            let mut message = String::new();
            loop {
                let mut l = Vec::new();
                match reader.read_until(b'\n', &mut l) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                if l == b".\r\n" || l == b".\n" {
                    break;
                }
                // Without its final LF; a CRLF line keeps its CR as the last byte here.
                let body = &l[..l.len().saturating_sub(1)];
                let inner = &body[..body.len().saturating_sub(1)];
                if !l.ends_with(b"\r\n") || inner.contains(&b'\r') {
                    session.bare_line_end = true;
                }
                let stored = if l.starts_with(b".") { &l[1..] } else { &l[..] };
                message.push_str(&String::from_utf8_lossy(stored));
            }
            session.message = Some(message);
            let reply = script
                .data_reply
                .clone()
                .unwrap_or_else(|| "250 queued".to_string());
            say(&mut out, &format!("{reply}\r\n"));
        } else if upper == "RSET" || upper == "NOOP" {
            say(&mut out, "250 OK\r\n");
        } else if upper == "QUIT" {
            say(&mut out, "221 bye\r\n");
            break;
        } else {
            say(&mut out, "500 unrecognised\r\n");
        }
    }
    session
}
