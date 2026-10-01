//! DNS: the mail exchangers of a domain.

/// MX record representing a mail exchange server
#[derive(Debug, Clone, PartialEq)]
pub struct MxRecord {
    /// Priority of the server (lower is higher priority)
    pub priority: u16,
    /// Server hostname
    pub server: String,
}

/// Why the mail exchangers of a domain are not known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MxFailure {
    /// The domain does not exist (NXDOMAIN): mail to it can never be delivered.
    NoSuchDomain(String),
    /// DNS did not answer (offline, timeout, server failure): try again later.
    Temporary(String),
}

impl std::fmt::Display for MxFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MxFailure::NoSuchDomain(why) | MxFailure::Temporary(why) => f.write_str(why),
        }
    }
}

/// The mail exchangers of `domain`, most preferred first (RFC 5321 5.1): its MX records by
/// priority; the domain itself when it has none (the implicit MX); 127.0.0.1 for `localhost`
/// and `*.localhost`; the address itself for an IP literal (`1.2.3.4`, `[1.2.3.4]`).
pub fn resolve_mx(domain: &str) -> Result<Vec<MxRecord>, MxFailure> {
    let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    let implicit = |server: &str| {
        vec![MxRecord {
            priority: 0,
            server: server.to_string(),
        }]
    };
    if domain == "localhost" || domain.ends_with(".localhost") {
        return Ok(implicit("127.0.0.1"));
    }
    let literal = domain.trim_start_matches('[').trim_end_matches(']');
    if literal.parse::<std::net::IpAddr>().is_ok() {
        return Ok(implicit(literal));
    }
    match microdns::lookup_mx_records(&domain) {
        Ok(mut records) if !records.is_empty() => {
            records.sort_by_key(|r| r.priority);
            Ok(records
                .into_iter()
                .map(|r| MxRecord {
                    priority: r.priority,
                    server: r.server.trim_end_matches('.').to_string(),
                })
                .collect())
        }
        Ok(_) | Err(microdns::Error::NoRecordsFound) => Ok(implicit(&domain)),
        Err(microdns::Error::ServerError(3)) => Err(MxFailure::NoSuchDomain(format!(
            "the domain {domain} does not exist"
        ))),
        Err(e) => Err(MxFailure::Temporary(format!(
            "could not look up the mail servers of {domain}: {e}"
        ))),
    }
}

/// Logs MX records for debugging purposes
pub fn log_mx_records(mxrecords: &[MxRecord], log: &mut Vec<String>) {
    log.push("OK got DNS MX records:".to_string());
    for mxr in mxrecords.iter() {
        log.push(format!("    {} = priority {}", mxr.server, mxr.priority));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localhost_and_ip_literals_need_no_dns() {
        assert_eq!(resolve_mx("localhost").unwrap()[0].server, "127.0.0.1");
        assert_eq!(resolve_mx("mail.localhost").unwrap()[0].server, "127.0.0.1");
        assert_eq!(resolve_mx("[192.0.2.7]").unwrap()[0].server, "192.0.2.7");
        assert_eq!(resolve_mx("::1").unwrap()[0].server, "::1");
    }
}
