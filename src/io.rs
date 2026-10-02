//! I/O utilities for SMTP communication

use std::io::{Read, Write};

use crate::connection::{Connected, StreamWrapper}; // Will define StreamWrapper here or in connection.rs
use crate::error::Error;
use std::collections::VecDeque;
// Keep Read, Write from std::io

// --- MockStream Definition ---
#[derive(PartialEq, Debug)] // Added PartialEq
pub enum SmtpState {
    Initial,         // Server sends 220, Expect EHLO/HELO
    EhloSent,        // Expect STARTTLS, AUTH, MAIL FROM
    StartTlsSent, // Client sent STARTTLS, server sends 220, expect new EHLO from client after "TLS negotiation"
    AuthUserSent, // Client sent username, server sends 334 Password
    AuthPassSent, // Client sent password, server sends 235 or 535
    MailFromSent, // Expect RCPT TO
    RcptToSent,   // Expect DATA or another RCPT TO
    DataSent,     // Expect message content then "."
    MessageReceived, // Expect QUIT or new MAIL FROM
    QuitSent,
}

#[derive(Debug)]
pub struct MockStream {
    // Buffer for what the client writes to this mock stream. We don't actually need to read it in mock.
    // Instead, process_command will directly take the client's command.
    // For Read/Write trait, we might need a dummy write_buffer.
    _client_write_log: Vec<u8>,
    server_responses: VecDeque<Vec<u8>>,
    smtp_state: SmtpState,
    pub tls_active: bool, // To simulate TLS being active
    /// Rolling tail of the DATA phase's raw bytes, so the end-of-data
    /// marker is detected even when `\r\n.\r\n` spans multiple writes
    /// (the client sends the terminator as its own chunk).
    data_tail: Vec<u8>,
}

impl Default for MockStream {
    fn default() -> Self {
        Self::new()
    }
}

impl MockStream {
    pub fn new() -> Self {
        let mut initial_responses = VecDeque::new();
        initial_responses.push_back(b"220 localhost.testmode ESMTP TestServer\r\n".to_vec());
        Self {
            _client_write_log: Vec::new(),
            server_responses: initial_responses,
            smtp_state: SmtpState::Initial,
            tls_active: false,
            data_tail: Vec::new(),
        }
    }

    // This method is called by `impl Write for MockStream`
    // It processes the client's command and queues the appropriate mock server response.
    pub fn process_command(&mut self, input: &[u8]) {
        // DATA phase works on RAW bytes: the end-of-data marker is
        // `\r\n.\r\n`, and the client legitimately sends it as its own
        // write — the trim-based command match below would reduce that
        // chunk to "." and never terminate the phase.
        if self.smtp_state == SmtpState::DataSent {
            self.data_tail.extend_from_slice(input);
            let tail_len = self.data_tail.len();
            if tail_len > 5 {
                self.data_tail.drain(..tail_len - 5);
            }
            if self.data_tail.ends_with(b"\r\n.\r\n") {
                self.server_responses
                    .push_back(b"250 OK: message queued\r\n".to_vec());
                self.smtp_state = SmtpState::MessageReceived;
                self.data_tail.clear();
            }
            return;
        }
        let command = String::from_utf8_lossy(input).trim().to_uppercase();
        // Log what client sent (optional, could be useful for debugging tests)
        // self._client_write_log.extend_from_slice(input);

        match self.smtp_state {
            SmtpState::Initial if command.starts_with("EHLO") => {
                self.server_responses
                    .push_back(b"250-localhost.testmode Hello\r\n".to_vec());
                self.server_responses
                    .push_back(b"250-AUTH LOGIN PLAIN\r\n".to_vec());
                if !self.tls_active {
                    // Only offer STARTTLS if not already active
                    self.server_responses
                        .push_back(b"250 STARTTLS\r\n".to_vec());
                } else {
                    self.server_responses.push_back(b"250 OK\r\n".to_vec()); // Generic OK if TLS already active
                }
                self.smtp_state = SmtpState::EhloSent;
            }
            SmtpState::EhloSent if command.starts_with("STARTTLS") && !self.tls_active => {
                self.server_responses
                    .push_back(b"220 Go ahead\r\n".to_vec());
                self.smtp_state = SmtpState::StartTlsSent; // Client should now "negotiate" then send EHLO again
            }
            SmtpState::StartTlsSent if command.starts_with("EHLO") => {
                // After STARTTLS, client sends EHLO again
                self.tls_active = true; // Simulate TLS becoming active
                self.server_responses
                    .push_back(b"250-localhost.testmode Hello (TLS)\r\n".to_vec());
                self.server_responses
                    .push_back(b"250 AUTH LOGIN PLAIN\r\n".to_vec());
                self.smtp_state = SmtpState::EhloSent; // Or a new state like TlsEhloDone
            }
            SmtpState::EhloSent if command.starts_with("AUTH LOGIN") => {
                self.server_responses
                    .push_back(b"334 VXNlcm5hbWU6\r\n".to_vec()); // "Username:"
                self.smtp_state = SmtpState::AuthUserSent; // Changed from AuthInProgressUser for clarity
            }
            SmtpState::AuthUserSent => {
                // Input is base64 username
                self.server_responses
                    .push_back(b"334 UGFzc3dvcmQ6\r\n".to_vec()); // "Password:"
                self.smtp_state = SmtpState::AuthPassSent; // Changed from AuthInProgressPass
            }
            SmtpState::AuthPassSent => {
                // Input is base64 password
                // Here you could check the username/password if needed for tests
                self.server_responses
                    .push_back(b"235 Authentication succeeded\r\n".to_vec());
                self.smtp_state = SmtpState::EhloSent; // Ready for MAIL FROM
            }
            SmtpState::EhloSent if command.starts_with("MAIL FROM") => {
                if command.contains("<trigger550@example.com>") {
                    // Condition to trigger specific error
                    self.server_responses
                        .push_back(b"550 No such user\r\n".to_vec());
                } else {
                    self.server_responses.push_back(b"250 OK\r\n".to_vec());
                }
                self.smtp_state = SmtpState::MailFromSent; // State still advances
            }
            SmtpState::MailFromSent if command.starts_with("RCPT TO") => {
                if command.contains("<trigger551@example.com>") {
                    self.server_responses
                        .push_back(b"551 User not local\r\n".to_vec());
                } else {
                    self.server_responses.push_back(b"250 OK\r\n".to_vec());
                }
                self.smtp_state = SmtpState::RcptToSent; // State still advances
            }
            SmtpState::RcptToSent if command.starts_with("DATA") => {
                self.server_responses
                    .push_back(b"354 End data with <CR><LF>.<CR><LF>\r\n".to_vec());
                self.smtp_state = SmtpState::DataSent;
            }
            SmtpState::DataSent if command.ends_with("\r\n.\r\n") => {
                // Simplified check for end of data
                self.server_responses
                    .push_back(b"250 OK: message queued\r\n".to_vec());
                self.smtp_state = SmtpState::MessageReceived; // Or back to EhloSent if transactions are independent
            }
            SmtpState::DataSent => { /* Consuming data lines, no specific response until CRLF.CRLF */
            }
            SmtpState::MessageReceived if command.starts_with("QUIT") => {
                self.server_responses.push_back(b"221 Bye\r\n".to_vec());
                self.smtp_state = SmtpState::QuitSent;
            }
            SmtpState::EhloSent if command.starts_with("QUIT") => {
                // QUIT can happen after EHLO too
                self.server_responses.push_back(b"221 Bye\r\n".to_vec());
                self.smtp_state = SmtpState::QuitSent;
            }
            _ => {
                // Default: Echo back for unknown states or commands during data phase.
                // Or push a 500 error. For DATA phase, no response until end.
                if self.smtp_state != SmtpState::DataSent {
                    self.server_responses.push_back(
                        format!(
                            "500 Unknown command or state error: {} in {:?}\r\n",
                            command, self.smtp_state
                        )
                        .as_bytes()
                        .to_vec(),
                    );
                }
            }
        }
    }
}

impl Read for MockStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if let Some(response_part) = self.server_responses.pop_front() {
            let len_to_copy = std::cmp::min(buf.len(), response_part.len());
            buf[..len_to_copy].copy_from_slice(&response_part[..len_to_copy]);

            if response_part.len() > len_to_copy {
                // If we couldn't write the whole response part, put the remainder back at the front.
                self.server_responses
                    .push_front(response_part[len_to_copy..].to_vec());
            }
            Ok(len_to_copy)
        } else {
            // No more responses, could mean simulated connection close or waiting for client input.
            // For blocking read, this would block. For non-blocking, return WouldBlock.
            // Here, returning 0 simulates EOF for simplicity in test mode.
            Ok(0)
        }
    }
}

impl Write for MockStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self._client_write_log.extend_from_slice(buf); // Log what client "sent"
        self.process_command(buf); // Process command and queue response
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// --- End MockStream Definition ---

/// HTTP-like status message from SMTP server
pub struct HttpStatusMessage {
    /// Status code
    pub code: u16,
    /// Status message
    pub message: String,
}

impl std::fmt::Debug for HttpStatusMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RESPONSE: {} {}", self.code, self.message)
    }
}

impl HttpStatusMessage {
    /// Parse a status message from a string.
    ///
    /// Example: "200 OK" => { code: 200, message: "OK" }
    pub fn from_str(s: &str) -> Option<Self> {
        let s = s.trim();
        // A bare code ("250") is a reply too.
        if s.len() < 3 || !s.as_bytes()[..3].iter().all(u8::is_ascii_digit) {
            return None;
        }

        let code = s[..3].parse::<u16>().ok()?;

        Some(HttpStatusMessage {
            code,
            message: s.chars().skip(4).collect::<String>(),
        })
    }
}

/// Send a message over the connection
pub fn secure_send(connection_wrapper: &mut Connected, m: &str) -> Result<(), Error> {
    let stream_wrapper = &mut connection_wrapper.stream;
    match stream_wrapper {
        StreamWrapper::Insecure(ref mut stream) => stream.write_all(m.as_bytes()), // Changed Real to Insecure
        #[cfg(feature = "tls")]
        StreamWrapper::Secure(ref mut stream_owned) => stream_owned.write_all(m.as_bytes()),
        StreamWrapper::Mock(ref mut mock_stream) => mock_stream.write_all(m.as_bytes()),
    }
    .map_err(Error::IoError)
}

/// Send raw bytes over the connection (the message after `DATA`).
pub fn secure_send_bytes(connection_wrapper: &mut Connected, bytes: &[u8]) -> Result<(), Error> {
    let stream_wrapper = &mut connection_wrapper.stream;
    match stream_wrapper {
        StreamWrapper::Insecure(ref mut stream) => stream.write_all(bytes),
        #[cfg(feature = "tls")]
        StreamWrapper::Secure(ref mut stream_owned) => stream_owned.write_all(bytes),
        StreamWrapper::Mock(ref mut mock_stream) => mock_stream.write_all(bytes),
    }
    .map_err(Error::IoError)
}

/// Read one full SMTP reply, logging EVERY raw line (`RESPONSE: 250-...`) —
/// the faithful conversation record the mailer's log promises.
pub fn secure_read_logged(
    connection_wrapper: &mut Connected,
    log: &mut Vec<String>,
) -> Result<HttpStatusMessage, Error> {
    let raw = secure_read_internal(connection_wrapper)?;
    for line in raw.lines() {
        let line = line.trim_end();
        if !line.is_empty() {
            log.push(format!("RESPONSE: {line}"));
        }
    }
    raw.lines()
        .filter_map(HttpStatusMessage::from_str)
        .next_back()
        .ok_or_else(|| Error::Other("Invalid response format from server".to_string()))
}

/// Like [`secure_read_logged`], but returns every parsed status line of the
/// reply (EHLO capability lists need all of them, not just the final one).
pub fn secure_read_all_logged(
    connection_wrapper: &mut Connected,
    log: &mut Vec<String>,
) -> Result<Vec<HttpStatusMessage>, Error> {
    let raw = secure_read_internal(connection_wrapper)?;
    for line in raw.lines() {
        let line = line.trim_end();
        if !line.is_empty() {
            log.push(format!("RESPONSE: {line}"));
        }
    }
    Ok(raw
        .lines()
        .filter_map(HttpStatusMessage::from_str)
        .collect())
}

/// Read multiple lines from the connection
/// Whether the accumulated bytes hold a COMPLETE SMTP reply: ends on a
/// newline and its last line is a final status line (`NNN<space>text`),
/// not a continuation (`NNN-text`).
fn smtp_reply_is_complete(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    if !text.ends_with('\n') {
        return false;
    }
    text.lines().last().is_some_and(|line| {
        let b = line.as_bytes();
        b.len() >= 3 && b[..3].iter().all(u8::is_ascii_digit) && (b.len() == 3 || b[3] == b' ')
    })
}

fn secure_read_internal(connection_wrapper: &mut Connected) -> Result<String, Error> {
    let stream_wrapper = &mut connection_wrapper.stream;
    let mut collect = Vec::new();
    let mut buff = [0; 5000]; // Standard buffer size
    let mut reads = 0usize;

    loop {
        let len = match stream_wrapper {
            // The read timeout is the socket's (`Connected::set_read_timeout`; connect sets the
            // command timeout, the end of DATA a longer one). Under TLS it is the timeout of
            // the TCP socket the rustls stream owns.
            StreamWrapper::Insecure(ref mut stream) => stream.read(&mut buff),
            #[cfg(feature = "tls")]
            StreamWrapper::Secure(ref mut stream_owned) => stream_owned.read(&mut buff),
            StreamWrapper::Mock(ref mut mock_stream) => mock_stream.read(&mut buff),
        }
        .map_err(|e| {
            // Differentiate between actual timeout and other IO errors if possible
            // For mock stream, read should not typically error with Timeout unless specifically designed.
            if e.kind() == std::io::ErrorKind::WouldBlock
                || e.kind() == std::io::ErrorKind::TimedOut
            {
                Error::Timeout
            } else {
                Error::IoError(e)
            }
        })?;

        if len == 0 {
            // EOF or mock stream has no more responses for now
            break;
        }

        collect.extend_from_slice(&buff[0..len]);

        // An SMTP reply is complete when its FINAL line has arrived: the
        // line whose 3-digit code is followed by a SPACE ("250 done");
        // "250-more" marks a continuation. A multi-line EHLO reply can span
        // several reads (real servers may split across TCP segments; the
        // mock queues one line per read), and returning early left the tail
        // queued — every later command then read the PREVIOUS command's
        // response, and the whole session desynchronized.
        if smtp_reply_is_complete(&collect) {
            break;
        }
        reads += 1;
        if reads > 64 {
            // Garbage in: stop accumulating; the parser below reports it.
            break;
        }
    }

    if collect.is_empty() {
        return Err(Error::Other("the server closed the connection".to_string()));
    }
    // A reply text is not always UTF-8 (a Latin-1 rejection notice): keep it readable.
    Ok(String::from_utf8_lossy(&collect).into_owned())
}
