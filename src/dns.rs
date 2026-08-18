//! DNS-related functionality

use std::net::{IpAddr, SocketAddr};

/// MX record representing a mail exchange server
#[derive(Debug, Clone, PartialEq)]
pub struct MxRecord {
    /// Priority of the server (lower is higher priority)
    pub priority: u16,
    /// Server hostname
    pub server: String,
} // Close MxRecord struct definition

use crate::config::Config; // Moved import to a correct position

/// Resolves the list of MX records via DNS lookup
pub fn get_mx_records(domain: &str, config: &Config) -> Vec<MxRecord> {
    if config.test_mode {
        return vec![MxRecord {
            priority: 10,
            server: "localhost.testmode".to_string(), // Dummy MX record for test mode
        }];
    }

    // Existing localhost check can remain as a fallback or be removed if test_mode is comprehensive
    if domain.contains("localhost") {
        return vec![MxRecord {
            priority: 10,
            server: "127.0.0.1".to_string(),
        }];
    }

    // An IP-literal recipient domain ("user@127.0.0.1") has no MX by
    // definition — deliver to the literal directly.
    if domain.parse::<std::net::IpAddr>().is_ok() {
        return vec![MxRecord {
            priority: 10,
            server: domain.to_string(),
        }];
    }

    match microdns::lookup_mx_records(domain) {
        Ok(records) if !records.is_empty() => records
            .into_iter()
            .map(|r| MxRecord {
                priority: r.priority,
                server: r.server,
            })
            .collect(),
        // RFC 5321 §5.1: no MX records means the domain itself is the
        // implicit mail exchanger.
        _ => vec![MxRecord {
            priority: 10,
            server: domain.to_string(),
        }],
    }
}

/// Logs MX records for debugging purposes
pub fn log_mx_records(mxrecords: &[MxRecord], log: &mut Vec<String>) {
    log.push(format!("OK got DNS MX records:"));
    log.push(String::new());
    for mxr in mxrecords.iter() {
        log.push(format!(
            "    {} = priority {}",
            mxr.server, mxr.priority
        ));
    }
    log.push(String::new());
}

/// Given the server name, returns an IP address
pub fn lookup_host(domain: &str) -> Option<String> {
    // First check if it's already a socket address
    if let Ok(addr) = domain.parse::<SocketAddr>() {
        return Some(addr.to_string());
    }

    // A bare IP literal ("127.0.0.1", "::1") needs no resolver.
    if let Ok(ip) = domain.parse::<std::net::IpAddr>() {
        return Some(ip.to_string());
    }

    // "localhost" is special-cased: microdns queries real DNS and never
    // consults /etc/hosts, so the loopback name would otherwise fail —
    // and it is exactly what test sinks use.
    if domain.eq_ignore_ascii_case("localhost") {
        return Some("127.0.0.1".to_string());
    }

    // Try to resolve using microdns
    match microdns::lookup_ip_addresses(domain) {
        Ok(ips) => {
            // Prefer IPv4 addresses
            let ip = ips
                .iter()
                .find(|ip| ip.is_ipv4())
                .or_else(|| ips.first())
                .cloned();

            ip.map(|ip| ip.to_string())
        }
        Err(_) => None,
    }
}