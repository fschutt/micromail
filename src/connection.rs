//! Connections to SMTP servers: TCP with timeouts, and the STARTTLS upgrade.

use std::{
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    time::Duration,
};

#[cfg(feature = "tls")]
use rustls::{ClientConnection, StreamOwned};

use crate::{config::Config, error::Error, io::MockStream};

/// Wraps different types of streams (real, mock, TLS)
#[derive(Debug)]
pub enum StreamWrapper {
    Insecure(TcpStream),
    #[cfg(feature = "tls")]
    // Boxed: the rustls stream is ~1 KiB and would dominate every
    // StreamWrapper (clippy: large size difference between variants).
    Secure(Box<StreamOwned<ClientConnection, TcpStream>>),
    Mock(MockStream),
}

/// Represents an active connection to an SMTP server (real or mocked)
#[derive(Debug)]
pub struct Connected {
    /// The underlying stream, which can be real (insecure/secure) or mocked
    pub stream: StreamWrapper,
    /// The socket address of the remote server (nominal in test_mode)
    pub address: SocketAddr,
}

impl Connected {
    /// Check if the connection is secure (TLS) or simulated TLS for mock
    pub fn is_secure(&self) -> bool {
        match &self.stream {
            StreamWrapper::Insecure(_) => false,
            #[cfg(feature = "tls")]
            StreamWrapper::Secure(_) => true,
            StreamWrapper::Mock(ms) => ms.tls_active,
        }
    }

    /// Get the remote address
    pub fn addr(&self) -> SocketAddr {
        self.address
    }

    /// How long a read may block from now on (the socket under the TLS stream, too).
    pub fn set_read_timeout(&self, timeout: Duration) {
        match &self.stream {
            StreamWrapper::Insecure(tcp) => {
                let _ = tcp.set_read_timeout(Some(timeout));
                let _ = tcp.set_write_timeout(Some(timeout));
            }
            #[cfg(feature = "tls")]
            StreamWrapper::Secure(tls) => {
                let _ = tls.sock.set_read_timeout(Some(timeout));
                let _ = tls.sock.set_write_timeout(Some(timeout));
            }
            StreamWrapper::Mock(_) => {}
        }
    }
}

/// The mock connection of test mode.
pub fn mock_connection(log: &mut Vec<String>) -> Connected {
    log.push("TEST MODE: Using mock connection to localhost.testmode".to_string());
    Connected {
        stream: StreamWrapper::Mock(MockStream::new()),
        address: SocketAddr::from(([127, 0, 0, 1], 25)),
    }
}

/// The socket addresses of `host:port`: an IP literal (also `[...]`) as is, `localhost` as
/// 127.0.0.1, any other name through the system resolver, else through microdns. IPv4 first:
/// a home connection's IPv6 address rarely has the reverse DNS mail servers check.
pub fn resolve(host: &str, port: u16) -> Vec<SocketAddr> {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return vec![SocketAddr::new(ip, port)];
    }
    if host.eq_ignore_ascii_case("localhost") {
        return vec![SocketAddr::from(([127, 0, 0, 1], port))];
    }
    let mut addresses: Vec<SocketAddr> = match (host, port).to_socket_addrs() {
        Ok(found) => found.collect(),
        Err(_) => Vec::new(),
    };
    if addresses.is_empty() {
        if let Ok(ips) = microdns::lookup_ip_addresses(host) {
            addresses = ips
                .into_iter()
                .map(|ip| SocketAddr::new(ip, port))
                .collect();
        }
    }
    addresses.sort_by_key(|a| !a.is_ipv4());
    addresses.dedup();
    addresses
}

/// A TCP connection to the first of `addresses` that answers within `config.timeout`; reads
/// and writes then time out after `config.command_timeout`.
pub fn connect(
    addresses: &[SocketAddr],
    config: &Config,
    log: &mut Vec<String>,
) -> Option<Connected> {
    for address in addresses {
        match TcpStream::connect_timeout(address, config.timeout) {
            Ok(tcp) => {
                log.push(format!("Connected to {address}"));
                let connected = Connected {
                    stream: StreamWrapper::Insecure(tcp),
                    address: *address,
                };
                connected.set_read_timeout(config.command_timeout);
                return Some(connected);
            }
            Err(e) => log.push(format!("Could not connect to {address}: {e}")),
        }
    }
    None
}

/// Whether this build can upgrade a real connection with STARTTLS.
pub fn tls_available(config: &Config) -> bool {
    #[cfg(feature = "tls")]
    {
        crate::tls::client_config(config).is_some()
    }
    #[cfg(not(feature = "tls"))]
    {
        let _ = config;
        false
    }
}

/// The TLS handshake after the server's `220` to `STARTTLS`. The certificate is verified for
/// `server_name` (the MX or relay host name the client connected to, also sent as SNI). The
/// mock only flips its TLS flag.
pub fn upgrade_tls(
    connection: Connected,
    server_name: &str,
    config: &Config,
) -> Result<Connected, Error> {
    let Connected { stream, address } = connection;
    let stream = match stream {
        StreamWrapper::Mock(mut mock) => {
            mock.tls_active = true;
            StreamWrapper::Mock(mock)
        }
        #[cfg(feature = "tls")]
        StreamWrapper::Secure(tls) => StreamWrapper::Secure(tls),
        #[cfg(feature = "tls")]
        StreamWrapper::Insecure(tcp) => {
            let tls_config = crate::tls::client_config(config).ok_or_else(|| {
                Error::TlsError("no TLS client configuration (no crypto provider)".to_string())
            })?;
            let host = server_name
                .trim()
                .trim_start_matches('[')
                .trim_end_matches(']')
                .trim_end_matches('.')
                .to_string();
            let name = rustls::pki_types::ServerName::try_from(host)
                .map_err(|e| Error::TlsError(format!("{server_name}: {e}")))?;
            let session = ClientConnection::new(tls_config, name)
                .map_err(|e| Error::TlsError(e.to_string()))?;
            let mut tls = StreamOwned::new(session, tcp);
            // Handshake now: a failure is a TLS error, not an I/O error of the next command.
            while tls.conn.is_handshaking() {
                tls.conn
                    .complete_io(&mut tls.sock)
                    .map_err(|e| Error::TlsError(e.to_string()))?;
            }
            StreamWrapper::Secure(Box::new(tls))
        }
        #[cfg(not(feature = "tls"))]
        StreamWrapper::Insecure(_) => {
            let _ = (server_name, config);
            return Err(Error::TlsError(
                "this build has no TLS (the `tls` feature is off)".to_string(),
            ));
        }
    };
    Ok(Connected { stream, address })
}
