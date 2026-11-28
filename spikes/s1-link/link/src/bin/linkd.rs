//! The spike's host: `linkd <dir with packages and keys> <tunnel port>`. Writes `ticket.txt`.

use std::path::PathBuf;

use anyhow::{Context, Result};
use iroh::SecretKey;
use link::host::{HostConfig, start};

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(
        args.next()
            .context("usage: linkd <packages dir> <tunnel port>")?,
    );
    let tunnel_port: u16 = args
        .next()
        .context("usage: linkd <packages dir> <tunnel port>")?
        .parse()?;
    let surface_root =
        std::fs::read_to_string(dir.join("keys/host-root.pub")).context("no keys/host-root.pub")?;
    let config = HostConfig {
        name: "studio-mac".into(),
        tunnel_port,
        packages: dir.clone(),
        surface_root: surface_root.trim().into(),
    };
    let (router, ticket) = start(config, SecretKey::generate(), &std::env::current_dir()?).await?;
    std::fs::write("ticket.txt", ticket.encode())?;
    println!(
        "link: host {} is listening; ticket written to ticket.txt",
        router.endpoint().id().fmt_short()
    );
    tokio::signal::ctrl_c().await.ok();
    router.shutdown().await.ok();
    Ok(())
}
