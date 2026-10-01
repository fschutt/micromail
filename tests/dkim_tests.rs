#![cfg(feature = "signing")]

use micromail::{
    format_dkim_dns_record, generate_rsa_key_pem, sign_message, Config, DkimConfig, Error, Mail,
    Mailer,
};

fn generate_test_rsa_pem() -> String {
    generate_rsa_key_pem().expect("Failed to generate RSA PEM for testing")
}

/// The DKIM-Signature field of a signed message, unfolded.
fn signature_field(signed: &str) -> String {
    let mut field = String::new();
    for (i, line) in signed.split("\r\n").enumerate() {
        if i == 0 {
            assert!(line.starts_with("DKIM-Signature: "), "{signed}");
            field.push_str(line);
        } else if line.starts_with(' ') || line.starts_with('\t') {
            field.push_str(line.trim_start());
        } else {
            break;
        }
    }
    field
}

#[test]
fn a_mail_sent_with_a_dkim_key_carries_a_signature() {
    let private_key_pem = generate_test_rsa_pem();
    let config = Config::new("example.com")
        .dkim_rsa_key(private_key_pem.as_str(), "testdkim", "example.com")
        .expect("Failed to set DKIM key in config")
        .enable_test_mode(true);

    let mut mailer = Mailer::new(config);
    let mail = Mail::new()
        .from("sender@example.com")
        .to("recipient@anotherexample.com")
        .subject("Test DKIM Auto-Sign Email")
        .body("This email is signed.");

    let result = mailer.send_sync(mail);
    let log_content = mailer.get_log().join("\n");
    assert!(
        result.is_ok(),
        "Email sending (simulated) should succeed. Error: {:?}\n{log_content}",
        result.err()
    );
    assert!(
        log_content.contains("DKIM-Signature: v=1; a=rsa-sha256; s=testdkim; d=example.com;"),
        "the sent message must carry the signature. Log: {}",
        log_content
    );
}

#[test]
fn a_signed_message_hashes_its_relaxed_body_and_names_its_key() {
    let private_key_pem = generate_test_rsa_pem();
    let dkim = DkimConfig::from_pem(&private_key_pem, "manualsign", "mydomain.org")
        .expect("a fresh key parses");
    let mail = Mail::new()
        .from("someone@mydomain.org")
        .to("another@elsewhere.net")
        .subject("Test Manual DKIM Signing")
        .body("This email is signed.");
    let formatted = mail.format(&Config::new("mydomain.org"));
    let signed = String::from_utf8(sign_message(formatted.as_bytes(), &dkim).unwrap()).unwrap();
    let field = signature_field(&signed);
    assert!(
        field.starts_with(
            "DKIM-Signature: v=1; a=rsa-sha256; s=manualsign; d=mydomain.org; c=relaxed/relaxed;"
        ),
        "{field}"
    );
    // sha256("This email is signed.\r\n"), base64: the relaxed body ends in one CRLF.
    assert!(
        field.contains("bh=ySVmxOs/JvuWBbObv+yICH5Nl+W2Nq5BmD7nKs4bSEY=;"),
        "{field}"
    );
    assert!(field.contains("h=") && field.contains("b="), "{field}");
    // The signed message is the original after the signature field.
    assert!(signed.ends_with(&formatted), "{signed}");
}

#[test]
fn a_pkcs8_key_signs_like_a_pkcs1_key() {
    use rsa::pkcs1::DecodeRsaPrivateKey;
    use rsa::pkcs8::EncodePrivateKey;
    let pkcs1 = generate_test_rsa_pem();
    let key = rsa::RsaPrivateKey::from_pkcs1_pem(&pkcs1).unwrap();
    let pkcs8 = key.to_pkcs8_pem(rsa::pkcs8::LineEnding::LF).unwrap();
    let dkim = DkimConfig::from_pem(&pkcs8, "s8", "example.org").expect("PKCS#8 parses");
    let signed =
        sign_message(b"From: a@example.org\r\nSubject: x\r\n\r\nHello\r\n", &dkim).expect("signs");
    let field = signature_field(&String::from_utf8(signed).unwrap());
    // sha256("Hello\r\n"), base64.
    assert!(
        field.contains("bh=Ba3gj8+xBPQLJTahTfzW6RbWQ/XPgESxkCi2B66PSQg=;"),
        "{field}"
    );
}

#[test]
fn test_format_dkim_dns_record_output() {
    let private_key_pem = generate_test_rsa_pem();
    let dns_selector = "dnskey";
    let dns_domain = "mycompany.com";

    use rsa::pkcs1::DecodeRsaPrivateKey;
    let rsa_private = rsa::RsaPrivateKey::from_pkcs1_pem(&private_key_pem)
        .expect("Failed to parse PEM into rsa::RsaPrivateKey for DNS record test");
    let rsa_public_key = rsa::RsaPublicKey::from(&rsa_private);

    let dns_record_result = format_dkim_dns_record(&rsa_public_key, dns_selector, dns_domain);
    assert!(
        dns_record_result.is_ok(),
        "Formatting DKIM DNS record should succeed. Error: {:?}",
        dns_record_result.err()
    );
    let dns_record = dns_record_result.unwrap();

    let expected_prefix = format!("{}._domainkey.{}", dns_selector, dns_domain);
    assert!(dns_record.starts_with(&expected_prefix));
    assert!(dns_record.contains("IN TXT \"v=DKIM1;"));
    assert!(dns_record.contains("k=rsa;"));
    assert!(dns_record.contains("p="));
}

#[test]
fn test_dkim_config_error_on_invalid_key() {
    let invalid_pem_key =
        "-----BEGIN RSA PRIVATE KEY-----\nTHIS IS NOT A VALID KEY\n-----END RSA PRIVATE KEY-----";
    let result = Config::new("example.com").dkim_rsa_key(invalid_pem_key, "selector", "domain");

    assert!(
        result.is_err(),
        "Configuring DKIM with an invalid key should fail."
    );
    if let Err(Error::SigningError(msg)) = result {
        assert!(msg.contains("Failed to parse RSA key from PKCS#1 PEM for DKIM"));
    } else {
        panic!("Expected Error::SigningError, got {:?}", result);
    }
}
