//! Utility functions

/// Sanitizes a string for logging
pub fn sanitize_string_lite(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\r' {
                '.'
            } else {
                c
            }
        })
        .collect()
}

/// Generates a message ID for an email: `<seconds.random@domain>`.
pub fn generate_message_id(domain: &str) -> String {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let random: u64 = rng.gen();

    format!(
        "<{}.{:016x}@{}>",
        chrono::Utc::now().timestamp(),
        random,
        domain
    )
}

/// Formats the current date according to RFC 5322
pub fn format_date() -> String {
    crate::message::rfc5322_date(chrono::Utc::now().timestamp())
}
