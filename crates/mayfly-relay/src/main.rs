//! `mayfly-relay`: a relay of one's own for Mayfly's link, for a server one runs.

use mayfly_relay::{Listens, Relay};

const USAGE: &str = "usage: mayfly-relay <name> [<email>] | --plain <address> | --version

  <name>      serve at this name on the internet (relay.example.com), with a certificate the
              relay gets for itself from Let's Encrypt and renews. The name has to lead to this
              machine, and ports 80 and 443 (TCP) and 7842 (UDP) have to be open to it.
              <email> is where Let's Encrypt may write about the certificate.
  --plain     serve plain HTTP at an address (127.0.0.1:8080): behind a proxy that ends TLS, or
              to try the relay on one machine
  --version   print the relay's version

It serves only who brings its token, which it makes the first time it starts and keeps, with
its certificates, in ~/.mayfly-relay (MAYFLY_RELAY_HOME names another folder). When it starts
it prints the one line each host is to be told.";

/// How the relay is to listen, as its arguments say.
fn asked(arguments: &[String]) -> Result<Listens, String> {
    match arguments {
        [flag, address] if flag == "--plain" => {
            let address = address.parse().map_err(|_| format!("`{address}` is not an address to listen on"))?;
            Ok(Listens::Plain(address))
        }
        [name] if named(name) => Ok(Listens::Named { domain: name.clone(), contact: None }),
        [name, email] if named(name) && email.contains('@') => {
            Ok(Listens::Named { domain: name.clone(), contact: Some(email.clone()) })
        }
        _ => Err(USAGE.to_owned()),
    }
}

/// Whether `text` could be a machine's name on the internet: labels of letters, digits and
/// hyphens, at least two of them.
fn named(text: &str) -> bool {
    let label = |label: &str| !label.is_empty() && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    text.contains('.') && text.split('.').all(label)
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments == ["--version"] || arguments == ["-V"] {
        println!("mayfly-relay {}", env!("CARGO_PKG_VERSION"));
        return std::process::ExitCode::SUCCESS;
    }
    let listens = match asked(&arguments) {
        Ok(listens) => listens,
        Err(why) => {
            eprintln!("{why}");
            return std::process::ExitCode::from(2);
        }
    };
    let plain = matches!(listens, Listens::Plain(_));
    let relay = Relay { home: Relay::home(), listens };
    eprintln!("mayfly-relay: keeping its things in {}", relay.home.display());
    let started = move |address: &str| {
        eprintln!("mayfly-relay: serving. Tell each host, on the host:");
        println!("mayflyd relay {address}");
        if plain {
            eprintln!(
                "mayfly-relay: behind a proxy, give hosts the proxy's own https address instead, with the same \
                 token before the @."
            );
        }
    };
    match mayfly_relay::serve(relay, started).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("mayfly-relay: {why:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(arguments: &[&str]) -> Result<Listens, String> {
        asked(&arguments.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn a_name_or_a_plain_address_says_how_to_listen() {
        assert!(matches!(
            run(&["relay.example.com"]),
            Ok(Listens::Named { domain, contact: None }) if domain == "relay.example.com"
        ));
        assert!(matches!(
            run(&["relay.example.com", "ada@example.com"]),
            Ok(Listens::Named { contact: Some(contact), .. }) if contact == "ada@example.com"
        ));
        assert!(matches!(run(&["--plain", "127.0.0.1:8080"]), Ok(Listens::Plain(address)) if address.port() == 8080));
    }

    #[test]
    fn anything_else_explains_itself() {
        assert!(run(&[]).unwrap_err().starts_with("usage"));
        // A name needs a dot, an address a port, and an email an @.
        assert!(run(&["relay"]).unwrap_err().starts_with("usage"));
        assert!(run(&["relay.example.com", "ada"]).unwrap_err().starts_with("usage"));
        assert_eq!(run(&["--plain", "localhost"]).unwrap_err(), "`localhost` is not an address to listen on");
    }
}
