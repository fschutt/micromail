# Changelog

## 0.2.1 - 2026-10-24

### Changed
- The `tls-rustcrypto` feature uses `rustls-rustcrypto-azul` 0.1, a fork of rustls-rustcrypto on the
  current RustCrypto crates: p256/p384 0.14 compute on crypto-bigint 0.7.6, while rustls-rustcrypto
  0.0.2-alpha pulled in crypto-bigint 0.5, whose Montgomery multiplication leaks timing
  (RUSTSEC-2026-0387), and the unmaintained rustls-webpki 0.102 line. Same provider, same cipher
  suites; nothing changes for callers.

## 0.2.0

- Raw messages to many recipients, verified STARTTLS, the MIME builder and real DKIM signing.
