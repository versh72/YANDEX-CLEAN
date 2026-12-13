//! A handshake probe: connects to a host, prints each step and what the server
//! proved, then fetches `/` and reports the first line of the response.
//!
//! ```text
//! cargo run --release -p yc-engine --example tls_probe -- example.com
//! ```

use yc_engine::tls;

fn main() {
    let host = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "example.com".into());
    tls::set_trace(true);

    match tls::connect(&host, 443) {
        Ok(connection) => {
            println!();
            println!("host        {}", connection.peer.host);
            println!("subject     {}", connection.peer.subject);
            println!("issuer      {}", connection.peer.issuer);
            println!("cipher      {}", connection.peer.cipher);
            println!("key         {}", connection.peer.key_type);
            println!("expires     {}", connection.peer.not_after);
            println!("fingerprint {}", connection.peer.fingerprint);
            for check in &connection.peer.checks {
                println!("  ok  {check}");
            }
        }
        Err(error) => {
            eprintln!("handshake failed: {error}");
            std::process::exit(1);
        }
    }
}
