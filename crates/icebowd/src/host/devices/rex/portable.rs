//! What a configured Rex server is called on every computer: a server reached through this one's own
//! socket is known elsewhere by the first address that leads to it from there.

use icebow_proto::{RexHostConfig, canonical_rex_sync_key, rex_endpoint_is_local};

use super::transport::normalize_rex_endpoint_input;

pub(super) fn portable_rex_spec(
    cfg: &RexHostConfig,
    magic_dns_suffix: Option<&str>,
) -> Option<(String, String, u16, Vec<String>)> {
    if !rex_endpoint_is_local(&cfg.host) {
        let key = canonical_rex_sync_key(&cfg.host, cfg.port, magic_dns_suffix)?;
        let extras: Vec<String> = cfg.endpoints.iter().filter(|ep| !rex_endpoint_is_local(ep)).cloned().collect();
        return Some((key, cfg.host.clone(), cfg.port, extras));
    }
    let mut routable = cfg.endpoints.iter().filter(|ep| !rex_endpoint_is_local(ep));
    let first = routable.next()?;
    let (primary_host, parsed_port) = normalize_rex_endpoint_input(first).ok()?;
    let primary_port = parsed_port.unwrap_or(cfg.port);
    let key = canonical_rex_sync_key(&primary_host, primary_port, magic_dns_suffix)?;
    let extras: Vec<String> = routable.cloned().collect();
    Some((key, primary_host, primary_port, extras))
}

fn sync_keys_match(a: &str, b: &str) -> bool {
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    let (Some((ha, pa)), Some((hb, pb))) = (a.rsplit_once(':'), b.rsplit_once(':')) else {
        return false;
    };
    if pa != pb || ha.contains("://") || hb.contains("://") {
        return false;
    }
    if !ha.contains('.') && hb.ends_with(".ts.net") {
        return hb.split('.').next().is_some_and(|short| short.eq_ignore_ascii_case(ha));
    }
    if !hb.contains('.') && ha.ends_with(".ts.net") {
        return ha.split('.').next().is_some_and(|short| short.eq_ignore_ascii_case(hb));
    }
    false
}

pub(super) fn config_matches_sync_key(cfg: &RexHostConfig, key: &str, magic_dns_suffix: Option<&str>) -> bool {
    if let Some((cfg_key, ..)) = portable_rex_spec(cfg, magic_dns_suffix)
        && sync_keys_match(&cfg_key, key)
    {
        return true;
    }
    cfg.endpoints
        .iter()
        .any(|ep| canonical_rex_sync_key(ep, cfg.port, magic_dns_suffix).is_some_and(|k| sync_keys_match(&k, key)))
}

pub(super) fn format_fallback_endpoint(ep: String, explicit_port: Option<u16>) -> String {
    if let Some(p) = explicit_port
        && !ep.contains("://")
        && !ep.starts_with('/')
    {
        return format!("{ep}:{p}");
    }
    ep
}
