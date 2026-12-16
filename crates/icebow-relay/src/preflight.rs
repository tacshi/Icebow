use std::{
    io::ErrorKind,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener, UdpSocket},
    time::Duration,
};

use anyhow::Result;

const DNS_TIMEOUT: Duration = Duration::from_secs(3);

/// Verifies that ports 80, 443 (TCP) and `quic_port` (UDP) can be bound before starting the relay,
/// so common VPS issues (missing CAP_NET_BIND_SERVICE, port conflict with nginx/caddy) produce
/// actionable errors instead of opaque socket failures.
pub(crate) fn check_named_ports(bind_ip: IpAddr, quic_port: u16) -> Result<()> {
    for port in [80_u16, 443_u16] {
        if let Err(err) = TcpListener::bind((bind_ip, port)) {
            return Err(format_port_error("TCP", port, err));
        }
    }
    if let Err(err) = UdpSocket::bind((bind_ip, quic_port)) {
        return Err(format_port_error("UDP", quic_port, err));
    }
    Ok(())
}

fn format_port_error(proto: &str, port: u16, err: std::io::Error) -> anyhow::Error {
    match err.kind() {
        ErrorKind::PermissionDenied if port < 1024 => anyhow::anyhow!(
            "cannot bind {proto} port {port}: permission denied. Run with CAP_NET_BIND_SERVICE (for example via \
             systemd or `sudo setcap cap_net_bind_service=+ep`), or use `--plain 127.0.0.1:8080` behind a reverse proxy."
        ),
        ErrorKind::AddrInUse if proto == "TCP" && matches!(port, 80 | 443) => anyhow::anyhow!(
            "cannot bind {proto} port {port}: address already in use. Stop the service using port {port} (such as \
             nginx or caddy), or run `--plain 127.0.0.1:8080` behind that proxy."
        ),
        ErrorKind::AddrInUse => anyhow::anyhow!(
            "cannot bind {proto} port {port}: address already in use. Stop the other process using {proto} port {port}."
        ),
        _ => anyhow::anyhow!("cannot bind {proto} port {port}: {err}"),
    }
}

/// Checks DNS resolution for `domain` and returns non-fatal warnings if the domain does not resolve
/// yet or appears to be behind Cloudflare's orange-cloud proxy.
pub(crate) async fn check_domain_dns(domain: &str) -> Vec<String> {
    let lookup = tokio::time::timeout(DNS_TIMEOUT, tokio::net::lookup_host((domain, 443))).await;
    let Ok(Ok(addrs)) = lookup else {
        return vec![format!(
            "{domain} does not resolve in DNS yet. Point an A/AAAA record at this server so Let's Encrypt can issue \
             a certificate."
        )];
    };
    let ips: Vec<IpAddr> = addrs.map(|addr| addr.ip()).collect();
    if ips.is_empty() {
        return vec![format!(
            "{domain} returned no DNS addresses. Point an A/AAAA record at this server so Let's Encrypt can issue a \
             certificate."
        )];
    }
    if let Some(ip) = ips.iter().copied().find(|ip| is_cloudflare_proxy_ip(*ip)) {
        return vec![format!(
            "{domain} resolves to a Cloudflare proxy IP ({ip}). Switch the DNS record to DNS only (grey cloud) so \
             Let's Encrypt and UDP 7842 can reach this server."
        )];
    }
    Vec::new()
}

/// Official Cloudflare proxy CIDR blocks (https://www.cloudflare.com/ips/).
pub(crate) fn is_cloudflare_proxy_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_cloudflare_v4(v4),
        IpAddr::V6(v6) => is_cloudflare_v6(v6),
    }
}

fn is_cloudflare_v4(ip: Ipv4Addr) -> bool {
    const RANGES: &[(Ipv4Addr, u8)] = &[
        (Ipv4Addr::new(173, 245, 48, 0), 20),
        (Ipv4Addr::new(103, 21, 244, 0), 22),
        (Ipv4Addr::new(103, 22, 200, 0), 22),
        (Ipv4Addr::new(103, 31, 4, 0), 22),
        (Ipv4Addr::new(141, 101, 64, 0), 18),
        (Ipv4Addr::new(108, 162, 192, 0), 18),
        (Ipv4Addr::new(190, 93, 240, 0), 20),
        (Ipv4Addr::new(188, 114, 96, 0), 20),
        (Ipv4Addr::new(197, 234, 240, 0), 22),
        (Ipv4Addr::new(198, 41, 128, 0), 17),
        (Ipv4Addr::new(162, 158, 0, 0), 15),
        (Ipv4Addr::new(104, 16, 0, 0), 13),
        (Ipv4Addr::new(104, 24, 0, 0), 14),
        (Ipv4Addr::new(172, 64, 0, 0), 13),
        (Ipv4Addr::new(131, 0, 72, 0), 22),
    ];
    let bits = u32::from(ip);
    RANGES.iter().any(|&(net, prefix)| {
        let mask = if prefix == 0 { 0 } else { !0_u32 << (32 - prefix) };
        (bits & mask) == (u32::from(net) & mask)
    })
}

fn is_cloudflare_v6(ip: Ipv6Addr) -> bool {
    const RANGES: &[(Ipv6Addr, u8)] = &[
        (Ipv6Addr::new(0x2400, 0xcb00, 0, 0, 0, 0, 0, 0), 32),
        (Ipv6Addr::new(0x2606, 0x4700, 0, 0, 0, 0, 0, 0), 32),
        (Ipv6Addr::new(0x2803, 0xf800, 0, 0, 0, 0, 0, 0), 32),
        (Ipv6Addr::new(0x2405, 0xb500, 0, 0, 0, 0, 0, 0), 32),
        (Ipv6Addr::new(0x2405, 0x8100, 0, 0, 0, 0, 0, 0), 32),
        (Ipv6Addr::new(0x2a06, 0x98c0, 0, 0, 0, 0, 0, 0), 29),
        (Ipv6Addr::new(0x2c0f, 0xf248, 0, 0, 0, 0, 0, 0), 32),
    ];
    let bits = u128::from(ip);
    RANGES.iter().any(|&(net, prefix)| {
        let mask = if prefix == 0 { 0 } else { !0_u128 << (128 - prefix) };
        (bits & mask) == (u128::from(net) & mask)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_cloudflare_proxy_ips_without_false_positives() {
        assert!(is_cloudflare_proxy_ip(IpAddr::V4(Ipv4Addr::new(104, 21, 5, 1))));
        assert!(is_cloudflare_proxy_ip(IpAddr::V4(Ipv4Addr::new(172, 67, 150, 20))));
        assert!(is_cloudflare_proxy_ip(IpAddr::V6("2606:4700:3030::ac43:9614".parse().unwrap())));
        assert!(!is_cloudflare_proxy_ip(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))));
        assert!(!is_cloudflare_proxy_ip(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 10))));
        assert!(!is_cloudflare_proxy_ip(IpAddr::V6("2001:db8::1".parse().unwrap())));
    }

    #[test]
    fn port_errors_explain_remediation() {
        let perm = format_port_error("TCP", 443, std::io::Error::from(ErrorKind::PermissionDenied));
        assert!(perm.to_string().contains("CAP_NET_BIND_SERVICE"));
        assert!(perm.to_string().contains("--plain"));

        let in_use = format_port_error("TCP", 80, std::io::Error::from(ErrorKind::AddrInUse));
        assert!(in_use.to_string().contains("already in use"));
        assert!(in_use.to_string().contains("--plain"));

        let udp = format_port_error("UDP", 7842, std::io::Error::from(ErrorKind::AddrInUse));
        assert!(udp.to_string().contains("UDP port 7842"));
    }
}
