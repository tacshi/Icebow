//! A device without a screen, to check the link: pairs, types into the terminal, fetches a
//! page through the tunnel and fetches a package.

use std::time::Duration;

use anyhow::{Context, Result};
use link::{Link, Ticket};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mut ticket = Ticket::decode(
        &std::fs::read_to_string("ticket.txt").context("no ticket.txt: start linkd first")?,
    )?;
    let port: u16 = args
        .next()
        .context("usage: linkc <tunnel port> <package name>")?
        .parse()?;
    let package = args
        .next()
        .context("usage: linkc <tunnel port> <package name>")?;

    // A device that did not see the code: the host must turn it away.
    if std::env::var_os("LINK_WRONG_SECRET").is_some() {
        ticket.secret = "not-the-secret".into();
    }
    let link = Link::connect(&ticket, "linkc").await?;
    println!("paired with {}", link.host_name);

    // Terminal: type a command, read what comes back for a moment.
    let (mut send, mut recv) = link.open_term(100, 30).await?;
    send.write_all(b"echo link-$((6*7))\n").await?;
    let mut seen = Vec::new();
    let mut chunk = [0u8; 4096];
    let until = tokio::time::Instant::now() + Duration::from_millis(1200);
    while let Ok(Ok(Some(n))) = tokio::time::timeout_at(until, recv.read(&mut chunk)).await {
        seen.extend_from_slice(&chunk[..n]);
    }
    let text = String::from_utf8_lossy(&seen);
    println!(
        "terminal: {} bytes; saw the answer: {}",
        seen.len(),
        text.contains("link-42")
    );

    // Tunnel: one HTTP request to the host's loopback port, through this device's loopback.
    let local = link.serve_tunnel(port).await?;
    let mut tcp = tokio::net::TcpStream::connect(local).await?;
    tcp.write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\n\r\n")
        .await?;
    let mut page = Vec::new();
    tcp.read_to_end(&mut page).await?;
    let head = String::from_utf8_lossy(&page);
    println!(
        "tunnel: {} bytes via {local}; first line: {}",
        page.len(),
        head.lines().next().unwrap_or("")
    );

    // Package: fetch it and leave it for `nsh verify`.
    let bytes = link.fetch_package(&package).await?;
    std::fs::write("fetched.nshpkg", &bytes)?;
    println!("package: {} bytes written to fetched.nshpkg", bytes.len());

    link.close().await;
    Ok(())
}
