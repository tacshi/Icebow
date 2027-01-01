use std::net::IpAddr;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use icebow_proto::TailscaleStatus;
#[cfg(any(test, not(any(target_os = "ios", target_os = "android"))))]
use serde::Deserialize;

pub(crate) fn on_tailnet(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => matches!(ip.octets(), [100, 64..=127, _, _]),
        IpAddr::V6(ip) => ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

/// RFC 2544 benchmark range (`198.18.0.0/15`), commonly bound locally by Fake-IP TUN proxies
/// (Clash, Mihomo, Surge, Shadowrocket, Sing-box).
pub(crate) fn is_fake_tun_ip(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => matches!(ip.octets(), [198, 18 | 19, _, _]),
        IpAddr::V6(_) => false,
    }
}

pub(crate) const MAGIC_DNS_PREFIX: &str = "ts:";
pub(crate) const TSNET_PREFIX: &str = "tsnet:";
pub const ICEBOW_TSNET_PORT: u16 = 44330;

#[cfg(not(any(target_os = "ios", target_os = "android")))]
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Formats a MagicDNS reach entry (`ts:<hostname>:<port>`) that older clients safely ignore while
/// newer clients resolve via DNS if the direct Tailscale IP changed.
pub(crate) fn magic_dns_entry(dns_name: &str, port: u16) -> Option<String> {
    let host = clean_dns_name(dns_name)?;
    if port == 0 {
        return None;
    }
    Some(format!("{MAGIC_DNS_PREFIX}{host}:{port}"))
}

/// Parses a `ts:<hostname>:<port>` reach entry back into `(hostname, port)`.
pub(crate) fn parse_magic_dns(entry: &str) -> Option<(&str, u16)> {
    let rest = entry.strip_prefix(MAGIC_DNS_PREFIX)?;
    let (host, port) = rest.rsplit_once(':')?;
    let host = host.trim().trim_end_matches('.');
    if !valid_dns_name(host) {
        return None;
    }
    let port: u16 = port.parse().ok().filter(|&port| port != 0)?;
    Some((host, port))
}

/// Formats a `tsnet:<ip-or-dns>:<port>` reach entry for Icebow's mTLS 1.3 + yamux TCP listener.
pub(crate) fn tsnet_entry(host: &str, port: u16) -> Option<String> {
    if port == 0 {
        return None;
    }
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        let canonical = ip.to_canonical();
        if !on_tailnet(canonical) {
            return None;
        }
        return Some(match canonical {
            IpAddr::V4(v4) => format!("{TSNET_PREFIX}{v4}:{port}"),
            IpAddr::V6(v6) => format!("{TSNET_PREFIX}[{v6}]:{port}"),
        });
    }
    let dns = clean_dns_name(trimmed)?;
    Some(format!("{TSNET_PREFIX}{dns}:{port}"))
}

/// Parses a `tsnet:<ip-or-dns>:<port>` reach entry into `(host, port)`.
/// IPv6 addresses are returned without surrounding brackets.
pub(crate) fn parse_tsnet_entry(entry: &str) -> Option<(String, u16)> {
    let rest = entry.strip_prefix(TSNET_PREFIX)?;
    let (raw_host, port_str) = if let Some(bracketed) = rest.strip_prefix('[') {
        let (ip_str, after) = bracketed.split_once("]:")?;
        (ip_str, after)
    } else {
        rest.rsplit_once(':')?
    };
    let port: u16 = port_str.parse().ok().filter(|&p| p != 0)?;
    let host = raw_host.trim().trim_end_matches('.');
    if let Ok(ip) = host.parse::<IpAddr>() {
        let canonical = ip.to_canonical();
        return on_tailnet(canonical).then(|| (canonical.to_string(), port));
    }
    let dns = clean_dns_name(host)?;
    Some((dns, port))
}

/// Formats a `(host, port)` pair for `TcpStream::connect` or `icebow-tsnet` dialing.
pub(crate) fn format_host_port(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') { format!("[{host}]:{port}") } else { format!("{host}:{port}") }
}

/// Derives the default embedded Tailscale hostname (`icebow-<sanitized>`) from a machine name.
pub fn default_tsnet_hostname(machine: Option<&str>) -> String {
    let raw = machine.unwrap_or_default().trim().to_ascii_lowercase();
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 50 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        "icebow".to_owned()
    } else if slug.starts_with("icebow-") || slug == "icebow" {
        slug.to_owned()
    } else {
        format!("icebow-{slug}")
    }
}

fn clean_dns_name(raw: &str) -> Option<String> {
    let host = raw.trim().trim_end_matches('.');
    valid_dns_name(host).then(|| host.to_ascii_lowercase())
}

fn valid_dns_name(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.contains('.')
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
        && !host.starts_with('.')
        && !host.starts_with('-')
        && !host.ends_with('-')
}

#[cfg(any(test, not(any(target_os = "ios", target_os = "android"))))]
#[derive(Debug, Deserialize)]
struct CliStatus {
    #[serde(rename = "BackendState", default)]
    backend_state: String,
    #[serde(rename = "Self", default)]
    self_node: Option<CliSelf>,
    #[serde(rename = "CurrentTailnet", default)]
    current_tailnet: Option<CliTailnet>,
}

#[cfg(any(test, not(any(target_os = "ios", target_os = "android"))))]
#[derive(Debug, Deserialize)]
struct CliSelf {
    #[serde(rename = "TailscaleIPs", default)]
    tailscale_ips: Vec<String>,
    #[serde(rename = "DNSName", default)]
    dns_name: String,
    #[serde(rename = "Online", default)]
    online: Option<bool>,
}

#[cfg(any(test, not(any(target_os = "ios", target_os = "android"))))]
#[derive(Debug, Deserialize)]
struct CliTailnet {
    #[serde(rename = "Name", default)]
    name: String,
}

/// Parses the JSON output of `tailscale status --json` into a [`TailscaleStatus`].
#[cfg(any(test, not(any(target_os = "ios", target_os = "android"))))]
pub(crate) fn parse_cli_json(bytes: &[u8]) -> Option<TailscaleStatus> {
    let parsed: CliStatus = serde_json::from_slice(bytes).ok()?;
    let running = parsed.backend_state.eq_ignore_ascii_case("Running")
        && parsed.self_node.as_ref().and_then(|s| s.online).unwrap_or(true);
    let ips = parsed
        .self_node
        .as_ref()
        .map(|node| {
            node.tailscale_ips
                .iter()
                .filter_map(|raw| raw.trim().parse::<IpAddr>().ok())
                .filter(|&ip| on_tailnet(ip))
                .map(|ip| ip.to_string())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let dns_name = parsed.self_node.as_ref().and_then(|node| clean_dns_name(&node.dns_name));
    let tailnet_name = parsed
        .current_tailnet
        .map(|tailnet| tailnet.name.trim().trim_end_matches('.').to_owned())
        .filter(|name| !name.is_empty());
    Some(TailscaleStatus { installed: true, running, ips, dns_name, tailnet_name, embedded: None })
}

/// Merges live Tailscale interface IPs observed on the iroh endpoint into a [`TailscaleStatus`].
pub fn merge_endpoint_ips(mut status: TailscaleStatus, endpoint_ips: &[IpAddr]) -> TailscaleStatus {
    for &ip in endpoint_ips {
        if !on_tailnet(ip) {
            continue;
        }
        let text = ip.to_string();
        if !status.ips.contains(&text) {
            status.ips.push(text);
        }
    }
    if !status.ips.is_empty() && !status.running {
        // An active tailnet IP on the endpoint means Tailscale is routing even if the CLI
        // could not be invoked (e.g. sandboxed Mac App Store install without CLI symlink).
        if endpoint_ips.iter().any(|&ip| on_tailnet(ip)) {
            status.installed = true;
            status.running = true;
        }
    }
    status
}

/// Detects system Tailscale installation, running state, IPs, and MagicDNS name.
///
/// This spawns `tailscale status --json` with a hard 2-second timeout on desktop OSes, so callers
/// on async executors should run it in a blocking task.
pub fn detect(endpoint_ips: &[IpAddr]) -> TailscaleStatus {
    let base = probe_cli().unwrap_or_default();
    merge_endpoint_ips(base, endpoint_ips)
}

#[cfg(any(target_os = "ios", target_os = "android"))]
fn probe_cli() -> Option<TailscaleStatus> {
    None
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn probe_cli() -> Option<TailscaleStatus> {
    probe(&find_cli()?)
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn probe(bin: &Path) -> Option<TailscaleStatus> {
    let mut cmd = Command::new(bin);
    // Nobody looks at the peers, which can be thousands.
    cmd.args(["status", "--json", "--peers=false"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().ok()?;
    let mut says = child.stdout.take()?;
    let (tell, told) = std::sync::mpsc::channel();
    // It is read as it comes: a pipe holds little, and whoever writes more waits for a reader. What the
    // program started may hold the pipe open after its end, and then only this thread waits for that.
    std::thread::spawn(move || {
        let mut said = Vec::new();
        let _ = says.read_to_end(&mut said);
        let _ = tell.send(said);
    });
    let said = told.recv_timeout(PROBE_TIMEOUT);
    if said.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    // It is installed even where it has no status to give, as with "Tailscale is stopped.".
    let installed = TailscaleStatus { installed: true, ..TailscaleStatus::default() };
    Some(said.ok().and_then(|said| parse_cli_json(&said)).unwrap_or(installed))
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn find_cli() -> Option<PathBuf> {
    let candidates: &[&str] = if cfg!(target_os = "macos") {
        &[
            "tailscale",
            "/usr/local/bin/tailscale",
            "/opt/homebrew/bin/tailscale",
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        ]
    } else if cfg!(windows) {
        &[
            "tailscale.exe",
            "tailscale",
            r"C:\Program Files\Tailscale\tailscale.exe",
            r"C:\Program Files (x86)\Tailscale\tailscale.exe",
        ]
    } else {
        &["tailscale", "/usr/bin/tailscale", "/usr/local/bin/tailscale"]
    };
    for candidate in candidates {
        let path = PathBuf::from(candidate);
        if path.is_absolute() {
            if path.is_file() {
                return Some(path);
            }
            continue;
        }
        if let Some(found) = find_on_path(candidate) {
            return Some(found);
        }
    }
    None
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn find_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths).map(|dir| dir.join(name)).find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    #[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
    use std::time::Instant;

    use super::*;

    #[test]
    fn parses_running_and_stopped_tailscale_status_json() {
        let running = br#"{
            "BackendState": "Running",
            "Self": {
                "TailscaleIPs": ["100.77.132.90", "fd7a:115c:a1e0::1", "192.168.1.5"],
                "DNSName": "RockyPC.tail1234.ts.net.",
                "Online": true
            },
            "CurrentTailnet": { "Name": "tail1234.ts.net" }
        }"#;
        let status = parse_cli_json(running).unwrap();
        assert!(status.installed);
        assert!(status.running);
        assert_eq!(status.ips, vec!["100.77.132.90", "fd7a:115c:a1e0::1"]);
        assert_eq!(status.dns_name.as_deref(), Some("rockypc.tail1234.ts.net"));
        assert_eq!(status.tailnet_name.as_deref(), Some("tail1234.ts.net"));

        let stopped = br#"{
            "BackendState": "Stopped",
            "Self": {
                "TailscaleIPs": ["100.77.132.90"],
                "DNSName": "rockypc.tail1234.ts.net.",
                "Online": false
            }
        }"#;
        let status = parse_cli_json(stopped).unwrap();
        assert!(status.installed);
        assert!(!status.running);
        assert_eq!(status.dns_name.as_deref(), Some("rockypc.tail1234.ts.net"));
    }

    /// A tailnet of many computers says more than a pipe holds at once.
    #[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
    #[test]
    fn a_status_longer_than_a_pipe_holds_is_read_in_full() {
        use std::os::unix::fs::PermissionsExt;

        let home = crate::private::TestHome::new("cli");
        let peers: Vec<String> = (0..2000)
            .map(|nth| {
                format!(r#""nodekey:{nth:064x}": {{ "DNSName": "peer-{nth}.tail1234.ts.net.", "Online": true }}"#)
            })
            .collect();
        let status = format!(
            r#"{{ "BackendState": "Running", "Peer": {{ {} }}, "Self": {{ "DNSName": "rockypc.tail1234.ts.net." }} }}"#,
            peers.join(", ")
        );
        assert!(status.len() > 200 * 1024);
        std::fs::write(home.join("status.json"), status).unwrap();
        let bin = home.join("tailscale");
        // It also complains at length, which nobody reads.
        std::fs::write(
            &bin,
            "#!/bin/sh\ncat \"$(dirname \"$0\")/status.json\" >&2\ncat \"$(dirname \"$0\")/status.json\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let status = probe(&bin).unwrap();
        assert_eq!(status.dns_name.as_deref(), Some("rockypc.tail1234.ts.net"));
        assert!(status.running);
    }

    /// One that never ends, though what it started still holds its output open.
    #[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
    #[test]
    fn a_status_that_never_comes_is_given_up_on() {
        use std::os::unix::fs::PermissionsExt;

        let home = crate::private::TestHome::new("cli-stuck");
        let bin = home.join("tailscale");
        std::fs::write(&bin, "#!/bin/sh\nsleep 6\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let began = Instant::now();
        let status = probe(&bin).unwrap();
        assert!(status.installed && !status.running);
        assert!(began.elapsed() < PROBE_TIMEOUT + Duration::from_secs(2), "it took {:?}", began.elapsed());
    }

    #[test]
    fn merges_live_endpoint_ips_when_cli_is_unavailable() {
        let merged = merge_endpoint_ips(
            TailscaleStatus::default(),
            &["192.168.1.20".parse().unwrap(), "100.77.132.90".parse().unwrap()],
        );
        assert!(merged.installed);
        assert!(merged.running);
        assert_eq!(merged.ips, vec!["100.77.132.90"]);
    }

    #[test]
    fn formats_and_parses_magic_dns_reach_entries() {
        let entry = magic_dns_entry("RockyPC.tail1234.ts.net.", 55399).unwrap();
        assert_eq!(entry, "ts:rockypc.tail1234.ts.net:55399");
        assert_eq!(parse_magic_dns(&entry), Some(("rockypc.tail1234.ts.net", 55399)));
        assert_eq!(magic_dns_entry("rockypc", 55399), None);
        assert_eq!(magic_dns_entry("rockypc.ts.net", 0), None);
        assert_eq!(parse_magic_dns("ts:bad host.ts.net:55399"), None);
        assert_eq!(parse_magic_dns("100.77.132.90:55399"), None);
    }

    #[test]
    fn formats_and_parses_tsnet_reach_entries_and_hostnames() {
        assert_eq!(tsnet_entry("100.88.12.34", ICEBOW_TSNET_PORT).as_deref(), Some("tsnet:100.88.12.34:44330"));
        assert_eq!(parse_tsnet_entry("tsnet:100.88.12.34:44330"), Some(("100.88.12.34".to_owned(), ICEBOW_TSNET_PORT)));
        assert_eq!(
            tsnet_entry("fd7a:115c:a1e0::1", ICEBOW_TSNET_PORT).as_deref(),
            Some("tsnet:[fd7a:115c:a1e0::1]:44330")
        );
        assert_eq!(
            parse_tsnet_entry("tsnet:[fd7a:115c:a1e0::1]:44330"),
            Some(("fd7a:115c:a1e0::1".to_owned(), ICEBOW_TSNET_PORT))
        );
        assert_eq!(
            tsnet_entry("Icebow-RockyMac.tail1234.ts.net.", ICEBOW_TSNET_PORT).as_deref(),
            Some("tsnet:icebow-rockymac.tail1234.ts.net:44330")
        );
        assert_eq!(
            parse_tsnet_entry("tsnet:icebow-rockymac.tail1234.ts.net:44330"),
            Some(("icebow-rockymac.tail1234.ts.net".to_owned(), ICEBOW_TSNET_PORT))
        );
        // Headscale custom MagicDNS domains are supported (tailnet peer verification happens on dial).
        assert_eq!(
            tsnet_entry("Icebow-Mac.headscale.example.internal.", ICEBOW_TSNET_PORT).as_deref(),
            Some("tsnet:icebow-mac.headscale.example.internal:44330")
        );
        assert_eq!(
            parse_tsnet_entry("tsnet:icebow-mac.headscale.example.internal:44330"),
            Some(("icebow-mac.headscale.example.internal".to_owned(), ICEBOW_TSNET_PORT))
        );
        // Reject non-tailnet IPs, single-label names, and port 0.
        assert_eq!(tsnet_entry("192.168.1.5", ICEBOW_TSNET_PORT), None);
        assert_eq!(tsnet_entry("not-a-domain", ICEBOW_TSNET_PORT), None);
        assert_eq!(parse_tsnet_entry("tsnet:192.168.1.5:44330"), None);
        assert_eq!(parse_tsnet_entry("tsnet:bad host.ts.net:44330"), None);
        assert_eq!(parse_tsnet_entry("tsnet:100.88.12.34:0"), None);

        assert_eq!(default_tsnet_hostname(Some("Rocky's MacBook Pro")), "icebow-rocky-s-macbook-pro");
        assert_eq!(default_tsnet_hostname(Some("icebow-office")), "icebow-office");
        assert_eq!(default_tsnet_hostname(None), "icebow");
    }
}
