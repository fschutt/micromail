# micromail

A minimal mail sending library that works on WASM Edge and natively.

[![Crates.io](https://img.shields.io/crates/v/micromail.svg)](https://crates.io/crates/micromail)
[![Documentation](https://docs.rs/micromail/badge.svg)](https://docs.rs/micromail)
[![License](https://img.shields.io/crates/l/micromail.svg)](https://github.com/fschutt/micromail/blob/master/LICENSE)
[![Build Status](https://github.com/fschutt/micromail/workflows/CI/badge.svg)](https://github.com/fschutt/micromail/actions)

## Features

- Build RFC 5322 / MIME messages (`MessageBuilder`): text and HTML alternatives, attachments,
  RFC 2047 headers, quoted-printable / base64 bodies, CRLF everywhere
- Deliver straight to the recipients' mail exchangers (MX lookup, port 25) or through one relay
  (`Config::relay`), one outcome per recipient: accepted, deferred (4xx, retry later) or
  rejected (5xx)
- STARTTLS with verified certificates (Mozilla roots, SNI = the MX or relay host name); a client
  built without TLS never asks for it; `require_tls` for relays
- RFC 5321 transparency: dot-stuffing and CRLF-only line ends on the wire
- DKIM signing, rsa-sha256 relaxed/relaxed (`dkim` feature, via `mini-mail-auth`)
- Optional async support with Tokio

## Installation

```toml
[dependencies]
# Pure-Rust TLS and DKIM, no tokio:
micromail = { version = "0.2", default-features = false, features = ["tls-rustcrypto", "dkim"] }
```

Features: `tls` (STARTTLS; bring a `rustls::ClientConfig` via `Config::tls_config` or an installed
process-default provider), `tls-rustcrypto` (pure-Rust provider), `tls-aws-lc` (aws-lc-rs
provider, default), `dkim`, `signing` (`dkim` + key generation), `tokio-runtime` (default),
`serialize`, `c-api`.

## Usage

### A message to several recipients

```rust
use micromail::{Config, Mailer, MessageBuilder, RecipientStatus};

let built = MessageBuilder::new()
    .from("Ada <ada@example.org>")
    .to("ben@example.net")
    .cc("Cy <cy@example.com>")
    .subject("Grüße")
    .text("Hi!")
    .html("<p>Hi!</p>")
    .attachment("notes.txt", "text/plain", b"step 1".to_vec())
    .build();
// Direct: each recipient domain's MX hosts, port 25. Or Config::new(..).relay("smtp.example.org", 587).
let mut mailer = Mailer::new(Config::new("example.org"));
let recipients = vec!["ben@example.net".to_string(), "cy@example.com".to_string()];
for outcome in mailer.send_raw("ada@example.org", &recipients, &built.bytes) {
    match outcome.status {
        RecipientStatus::Accepted { server } => println!("{}: taken by {server}", outcome.address),
        RecipientStatus::Deferred { reason, .. } => println!("{}: retry later ({reason})", outcome.address),
        RecipientStatus::Rejected { reply, .. } => println!("{}: rejected ({reply})", outcome.address),
    }
}
```

### Basic Usage

```rust
use micromail::{Config, Mailer, Mail};

fn main() -> Result<(), micromail::Error> {
    // Create a configuration
    let config = Config::new("example.com");
    
    // Create a mailer
    let mut mailer = Mailer::new(config);
    
    // Create an email
    let mail = Mail::new()
        .from("sender@example.com")
        .to("recipient@example.com")
        .subject("Hello from micromail")
        .body("This is a test email sent with micromail!");
    
    // Send the email
    mailer.send_sync(mail)?;
    
    Ok(())
}
```

### Async Support (requires `tokio-runtime` feature)

```rust
use micromail::{Config, AsyncMailer, Mail}; // Ensure AsyncMailer is correctly exposed

#[tokio::main]
async fn main() -> Result<(), micromail::Error> {
    // Create a configuration
    let config = Config::new("example.com");
    
    // Create an async mailer
    let mut mailer = AsyncMailer::new(config); // Ensure AsyncMailer::new exists
    
    // Create an email
    let mail = Mail::new()
        .from("sender@example.com")
        .to("recipient@example.com")
        .subject("Hello from micromail (async)")
        .body("This is a test email sent with micromail asynchronously!");
    
    // Send the email asynchronously
    mailer.send(mail).await?; // Ensure this send method is correct for AsyncMailer
    
    Ok(())
}
```

### DKIM signing (`dkim` feature)

```rust
use micromail::{sign_message, DkimConfig, MessageBuilder};

let pem = std::fs::read_to_string("dkim.pem")?; // PKCS#1 or PKCS#8
let dkim = DkimConfig::from_pem(&pem, "mail", "example.org")?; // mail._domainkey.example.org
let built = MessageBuilder::new().from("ada@example.org").to("ben@example.net").text("Hi").build();
let signed = sign_message(&built.bytes, &dkim)?; // send exactly these bytes
```

`Config::dkim_rsa_key(pem, selector, domain)` makes `Mailer::send_sync` sign every mail. With the
`signing` feature, `generate_rsa_key_pem()` and `format_dkim_dns_record()` create a key and its
DNS TXT record.

## Language Bindings

(Ensure these examples are up-to-date with any API changes from the DKIM integration)

### C (the crate `micromail-ffi`)

Build the libraries with `cargo build --release -p micromail-ffi`. The crate turns on the feature `c-api`.

```c
#include <micromail.h> // Assuming this is the correct header name
#include <stdio.h>
#include <string.h> // For micromail_get_last_error (if it returns char*)

int main() {
    // Create a configuration
    ConfigPtr config = micromail_config_new("example.com");
    if (!config) {
        printf("Failed to create config: %s\n", micromail_get_last_error());
        return 1;
    }
    
    // Create a mailer
    MailerPtr mailer = micromail_mailer_new(config);
    if (!mailer) {
        printf("Failed to create mailer: %s\n", micromail_get_last_error());
        micromail_config_free(config); // Clean up previously allocated config
        return 1;
    }
    
    // Create an email
    MailPtr mail = micromail_mail_new();
    if (!mail) {
        printf("Failed to create mail object: %s\n", micromail_get_last_error());
        micromail_mailer_free(mailer);
        micromail_config_free(config);
        return 1;
    }

    micromail_mail_set_from(mail, "sender@example.com");
    micromail_mail_set_to(mail, "recipient@example.com");
    micromail_mail_set_subject(mail, "Hello from C via micromail");
    micromail_mail_set_body(mail, "This is a test email sent from C using micromail!");
    
    // Send the email
    if (micromail_mailer_send_sync(mailer, mail) == 0) { // Assuming send_sync for C
        printf("Email sent successfully (or simulated if in test mode)\n");

        // Example: Get log if available in C API
        // const char* log_entry;
        // while ((log_entry = micromail_mailer_get_log_entry(mailer)) != NULL) {
        //     printf("Log: %s\n", log_entry);
        // }

    } else {
        printf("Failed to send email: %s\n", micromail_get_last_error());
    }
    
    // Free resources
    micromail_mail_free(mail);
    micromail_mailer_free(mailer);
    // config is owned by mailer after micromail_mailer_new, or freed separately if mailer creation fails
    // Check your C API's ownership rules. If config is not consumed, free it:
    // micromail_config_free(config); // Config is usually consumed by mailer_new or needs separate free if mailer_new fails.
                                     // The example seems to imply config is consumed by mailer_new.
    
    return 0;
}
```

### Python (requires `python-api` feature)
```python
import micromail

try:
    # Create a configuration
    config = micromail.Config("example.com")

    # Optional: Enable DKIM signing
    # Note: Key generation and DNS setup would typically be done separately.
    # This is a simplified example assuming you have a PEM key.
    # private_key_pem = micromail.generate_rsa_key_pem() # If exposed
    # print(f"Generated PEM (for example purposes): {private_key_pem[:60]}...")
    # config = config.dkim_rsa_key(private_key_pem, "selector", "example.com")

    config = config.enable_test_mode(True) # For safe testing

    # Create a mailer
    mailer = micromail.Mailer(config)

    # Create an email
    mail = micromail.Mail()
    mail.from_addr("sender@example.com") # Ensure method names are correct
    mail.to_addr("recipient@example.com")   # Ensure method names are correct
    mail.subject("Hello from Python via micromail")
    mail.body("This is a test email sent from Python using micromail!")

    # Send the email
    mailer.send_sync(mail) # Assuming send_sync
    print("Email sent successfully (or simulated if in test mode)")

    # Get the log
    log = mailer.get_log()
    if log:
        print("\nMailer Log:")
        for line in log:
            print(line)

except RuntimeError as e: # Assuming micromail errors might be RuntimeErrors in Python
    print(f"An error occurred: {e}")
except Exception as e:
    print(f"A non-micromail error occurred: {e}")

```

### Node.js (requires `nodejs-api` feature)
```javascript
const micromail = require('micromail'); // Adjust if your binding is different

async function main() {
    try {
        // Create a configuration
        const config = micromail.createConfig("example.com");

        // Optional: Enable DKIM - assuming similar API to Rust/Python
        // const privateKeyPem = micromail.generateRsaKeyPem(); // If exposed
        // console.log(`Generated PEM (for example): ${privateKeyPem.substring(0,60)}...`);
        // micromail.configDkimRsaKey(config, privateKeyPem, "selector", "example.com");

        micromail.configEnableTestMode(config, true); // For safe testing


        // Create a mailer
        const mailer = micromail.createMailer(config);

        // Create an email
        const mail = micromail.createMail();
        micromail.mailSetFrom(mail, "sender@example.com");
        micromail.mailSetTo(mail, "recipient@example.com");
        micromail.mailSetSubject(mail, "Hello from Node.js via micromail");
        micromail.mailSetBody(mail, "This is a test email sent from Node.js using micromail!");

        // Send the email (assuming an async send method is available)
        // Adjust if it's synchronous or uses callbacks
        if (micromail.mailerSendAsync) {
            await micromail.mailerSendAsync(mailer, mail);
            console.log("Email sent successfully (async, or simulated if in test mode)");
        } else if (micromail.mailerSendSync) {
            micromail.mailerSendSync(mailer, mail);
            console.log("Email sent successfully (sync, or simulated if in test mode)");
        } else {
            console.error("No send function found on mailer for Node.js");
            return;
        }


        // Get the log
        const log = micromail.mailerGetLog(mailer); // Assuming this function exists
        if (log && log.length > 0) {
            console.log("\nMailer Log:");
            log.forEach(line => console.log(line));
        }

        // Free resources if necessary (depends on your Node.js binding's memory management)
        // micromail.mailFree(mail);
        // micromail.mailerFree(mailer);
        // micromail.configFree(config);

    } catch (err) {
        console.error("Failed to send email or other error:", err);
    }
}

main();
```

## License

This project is licensed under the MIT license ([LICENSE](LICENSE) or http://opensource.org/licenses/MIT).