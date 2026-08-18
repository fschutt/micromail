//! Example of signing an email with DKIM using the mail-auth crate.

use micromail::{format_dkim_dns_record, generate_rsa_key_pem, Config, Error, Mail, Mailer};
use rsa::pkcs1::DecodeRsaPrivateKey;

fn main() -> Result<(), Error> {
    let private_key_pem = generate_rsa_key_pem().map_err(Error::SigningError)?;

    println!("Generated RSA private key (PEM format) for DKIM signing.");

    // mail-auth 0.7.5's RsaKey no longer derefs to rsa::RsaPrivateKey, so
    // derive the DNS-record public key from the PEM via the rsa crate.
    let rsa_private = rsa::RsaPrivateKey::from_pkcs1_pem(&private_key_pem)
        .map_err(|e| Error::SigningError(format!("Failed to parse PEM: {e}")))?;
    let rsa_public_key = rsa::RsaPublicKey::from(&rsa_private);

    let dns_selector_str = "mail";
    let dns_domain_str = "example.com";

    let dns_record_value =
        format_dkim_dns_record(&rsa_public_key, dns_selector_str, dns_domain_str)
            .map_err(Error::SigningError)?;

    println!(
        "Add this TXT record to your DNS for domain '{}' and selector '{}':",
        dns_domain_str, dns_selector_str
    );
    println!("{}\n", dns_record_value);

    let config = Config::new(dns_domain_str.to_string())
        .dkim_rsa_key(
            &private_key_pem,
            &dns_selector_str.to_string(),
            &dns_domain_str.to_string(),
        )?
        .enable_test_mode(true);

    let mut mailer = Mailer::new(config);
    let mail = Mail::new()
        .from(format!("sender@{}", dns_domain_str))
        .to("recipient@example.net")
        .subject("DKIM Signed Email Example (micromail)")
        .body("This email is a test of DKIM signing (currently no-op)."); // Updated body

    match mailer.send_sync(mail) {
        Ok(_) => {
            println!("Email sending process simulated successfully in test mode!");
            println!("\nMailer Log (DKIM signature should NOT be present):"); // Updated
            for log_entry in mailer.get_log() {
                println!("{}", log_entry);
                if log_entry.contains("DKIM-Signature:") {
                    println!("^^^ DKIM Signature Header found in log (UNEXPECTED) ^^^");
                }
            }
        }
        Err(e) => {
            eprintln!("Failed during simulated email sending process: {}", e);
            if !mailer.get_log().is_empty() {
                println!("\nMailer Log (on error):");
                for log_entry in mailer.get_log() {
                    println!("{}", log_entry);
                }
            }
            return Err(e);
        }
    }
    Ok(())
}
