//! Proxy resolution for Icebow: OS system proxy detection, `NO_PROXY` matching, `iroh` HTTP(S)
//! proxy selection, and environment variable projection for child processes (`curl`, `npm`, `gh`,
//! `git`, and AI agents).

use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::{Mutex, RwLock},
    time::{Duration, Instant},
};

use icebow_proto::{ProxyMode, ProxySettings};
use url::Url;

use crate::relays::{Relays, relay_host_of};

/// Standard proxy environment variables cleared/managed across subprocesses.
pub const PROXY_ENV_KEYS: [&str; 8] =
    ["HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy", "NO_PROXY", "no_proxy"];

const SYSTEM_PROXY_TTL: Duration = Duration::from_secs(60);
const LOOPBACK_NO_PROXY: [&str; 3] = ["localhost", "127.0.0.1", "::1"];

static ACTIVE_PROXY: RwLock<ProxySettings> =
    RwLock::new(ProxySettings { mode: ProxyMode::System, url: String::new(), no_proxy: String::new() });

#[derive(Default)]
struct OsProxyCache {
    value: SystemProxy,
    checked_at: Option<Instant>,
}

static OS_PROXY_CACHE: Mutex<OsProxyCache> = Mutex::new(OsProxyCache { value: SystemProxy::empty(), checked_at: None });

/// Invalidates the cached OS system proxy snapshot so the next lookup re-reads it immediately
/// (called on network route transitions).
pub(crate) fn invalidate_os_proxy_cache() {
    let mut cache = OS_PROXY_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.checked_at = None;
}

fn is_http_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// Detected system/environment proxy configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemProxy {
    pub http: Option<String>,
    pub https: Option<String>,
    pub all: Option<String>,
    pub no_proxy: Option<String>,
}

impl SystemProxy {
    const fn empty() -> Self {
        Self { http: None, https: None, all: None, no_proxy: None }
    }

    pub fn is_empty(&self) -> bool {
        self.http.is_none() && self.https.is_none() && self.all.is_none()
    }

    /// Best human-readable proxy URL (credentials redacted) for status display.
    pub fn primary_display(&self) -> Option<String> {
        let raw = self.https.as_deref().or(self.http.as_deref()).or(self.all.as_deref())?;
        Some(ProxySettings::redact_url(raw))
    }

    /// Best HTTP(S) proxy URL usable by `iroh` relays (HTTP CONNECT tunnel).
    pub fn iroh_url(&self) -> Option<Url> {
        for candidate in [&self.https, &self.http, &self.all].into_iter().flatten() {
            if is_http_url(candidate)
                && let Ok(parsed) = Url::parse(candidate)
            {
                return Some(parsed);
            }
        }
        None
    }
}

/// Environment mutations to apply when spawning a network-using child process.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubprocessProxyEnv {
    pub mode: ProxyMode,
    pub remove: Vec<&'static str>,
    pub set: Vec<(&'static str, String)>,
}

impl SubprocessProxyEnv {
    pub fn apply_std(&self, cmd: &mut std::process::Command) {
        for key in &self.remove {
            cmd.env_remove(key);
        }
        for (key, value) in &self.set {
            cmd.env(key, value);
        }
    }

    /// Projects proxy env into a `BTreeMap` (e.g. terminal login env), clearing disabled keys to
    /// empty strings when `No proxy` is active.
    pub fn apply_map(&self, env: &mut BTreeMap<String, String>) {
        for key in &self.remove {
            if self.mode == ProxyMode::None {
                env.insert((*key).to_owned(), String::new());
            } else {
                env.remove(*key);
            }
        }
        for (key, value) in &self.set {
            env.insert((*key).to_owned(), value.clone());
        }
    }
}

/// Returns the active process-wide proxy settings used by `icebow-link` and host helpers.
pub fn proxy() -> ProxySettings {
    ACTIVE_PROXY.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Records the active process-wide proxy settings. Returns `true` if they changed.
pub(crate) fn choose(settings: ProxySettings) -> bool {
    let next = settings.normalized().unwrap_or(settings);
    let changed = {
        let mut guard = ACTIVE_PROXY.write().unwrap_or_else(|e| e.into_inner());
        if *guard == next {
            false
        } else {
            *guard = next;
            true
        }
    };
    invalidate_system_proxy_cache();
    changed
}

pub fn invalidate_system_proxy_cache() {
    if let Ok(mut cache) = OS_PROXY_CACHE.lock() {
        cache.checked_at = None;
    }
}

/// Detects the active OS and environment proxy configuration.
pub fn detect_system_proxy() -> SystemProxy {
    let mut result = env_system_proxy();
    let os = cached_os_proxy();
    if result.http.is_none() {
        result.http = os.http;
    }
    if result.https.is_none() {
        result.https = os.https;
    }
    if result.all.is_none() {
        result.all = os.all;
    }
    if result.no_proxy.is_none() {
        result.no_proxy = os.no_proxy;
    }
    result
}

fn first_env(keys: &[&str]) -> Option<String> {
    let is_cgi = std::env::var_os("REQUEST_METHOD").is_some();
    for &key in keys {
        if key == "HTTP_PROXY" && is_cgi {
            continue;
        }
        if let Ok(raw) = std::env::var(key) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn normalized_env_url(keys: &[&str]) -> Option<String> {
    let raw = first_env(keys)?;
    ProxySettings::validate_url(&raw).ok()
}

fn env_system_proxy() -> SystemProxy {
    SystemProxy {
        http: normalized_env_url(&["HTTP_PROXY", "http_proxy"]),
        https: normalized_env_url(&["HTTPS_PROXY", "https_proxy"]),
        all: normalized_env_url(&["ALL_PROXY", "all_proxy"]),
        no_proxy: first_env(&["NO_PROXY", "no_proxy"]).map(|v| ProxySettings::normalize_no_proxy(&v)),
    }
}

fn cached_os_proxy() -> SystemProxy {
    {
        let cache = OS_PROXY_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if cache.checked_at.is_some_and(|at| at.elapsed() < SYSTEM_PROXY_TTL) {
            return cache.value.clone();
        }
    }
    let fresh = read_os_proxy();
    let mut cache = OS_PROXY_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.value = fresh.clone();
    cache.checked_at = Some(Instant::now());
    fresh
}

#[cfg(windows)]
fn read_os_proxy() -> SystemProxy {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD, REG_SZ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn read_dword(hkey: HKEY, name: &str) -> Option<u32> {
        let wide = to_wide(name);
        let mut kind = 0u32;
        let mut val = 0u32;
        let mut len = std::mem::size_of::<u32>() as u32;
        let rc = unsafe {
            RegQueryValueExW(
                hkey,
                wide.as_ptr(),
                std::ptr::null(),
                &mut kind,
                (&mut val as *mut u32).cast::<u8>(),
                &mut len,
            )
        };
        (rc == 0 && kind == REG_DWORD).then_some(val)
    }

    fn read_sz(hkey: HKEY, name: &str) -> Option<String> {
        let wide = to_wide(name);
        let mut kind = 0u32;
        let mut len = 0u32;
        let rc = unsafe {
            RegQueryValueExW(hkey, wide.as_ptr(), std::ptr::null(), &mut kind, std::ptr::null_mut(), &mut len)
        };
        if rc != 0 || kind != REG_SZ || len == 0 {
            return None;
        }
        let mut buf = vec![0u16; (len as usize).div_ceil(2)];
        let rc = unsafe {
            RegQueryValueExW(hkey, wide.as_ptr(), std::ptr::null(), &mut kind, buf.as_mut_ptr().cast::<u8>(), &mut len)
        };
        if rc != 0 {
            return None;
        }
        let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..nul]))
    }

    let subkey = to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings");
    let mut hkey: HKEY = std::ptr::null_mut();
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) };
    if rc != 0 || hkey.is_null() {
        return SystemProxy::default();
    }
    let enabled = read_dword(hkey, "ProxyEnable").unwrap_or(0) != 0;
    let server = if enabled { read_sz(hkey, "ProxyServer") } else { None };
    let override_list = if enabled { read_sz(hkey, "ProxyOverride") } else { None };
    unsafe {
        RegCloseKey(hkey);
    }
    let mut out = server.as_deref().map(parse_windows_proxy_server).unwrap_or_default();
    if let Some(raw_override) = override_list {
        let normalized = normalize_windows_proxy_override(&raw_override);
        if !normalized.is_empty() {
            out.no_proxy = Some(normalized);
        }
    }
    out
}

#[cfg(target_os = "macos")]
fn read_os_proxy() -> SystemProxy {
    let Ok(output) = std::process::Command::new("/usr/sbin/scutil").arg("--proxy").output() else {
        return SystemProxy::default();
    };
    if !output.status.success() {
        return SystemProxy::default();
    }
    parse_macos_scutil_proxy(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn read_os_proxy() -> SystemProxy {
    SystemProxy::default()
}

/// Parses Windows WinINET `ProxyServer` strings: either a single `host:port` / `url` applying to
/// HTTP+HTTPS, or a `;`-delimited protocol map like `http=127.0.0.1:7890;https=127.0.0.1:7890;socks=127.0.0.1:7891`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn parse_windows_proxy_server(raw: &str) -> SystemProxy {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return SystemProxy::default();
    }
    if !trimmed.contains('=') {
        let Ok(url) = ProxySettings::validate_url(trimmed) else {
            return SystemProxy::default();
        };
        return if ProxySettings::is_socks_url(&url) {
            SystemProxy { all: Some(url), ..SystemProxy::default() }
        } else {
            SystemProxy { http: Some(url.clone()), https: Some(url), ..SystemProxy::default() }
        };
    }
    let mut out = SystemProxy::default();
    for entry in trimmed.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        let Some((proto, addr)) = entry.split_once('=') else {
            continue;
        };
        let addr = addr.trim();
        if addr.is_empty() {
            continue;
        }
        match proto.trim().to_ascii_lowercase().as_str() {
            "http" => {
                if let Ok(url) = ProxySettings::validate_url(addr) {
                    out.http = Some(url);
                }
            }
            "https" => {
                if let Ok(url) = ProxySettings::validate_url(addr) {
                    out.https = Some(url);
                }
            }
            "socks" | "socks5" => {
                let with_scheme = if addr.contains("://") { addr.to_owned() } else { format!("socks5://{addr}") };
                if let Ok(url) = ProxySettings::validate_url(&with_scheme) {
                    out.all = Some(url);
                }
            }
            _ => {}
        }
    }
    out
}

fn ipv4_wildcard_to_cidr(value: &str) -> Option<String> {
    let parts: Vec<&str> = value.split('.').collect();
    let wildcard = parts.iter().position(|part| *part == "*")?;
    if wildcard == 0 || wildcard > 3 || parts[wildcard..].iter().any(|part| *part != "*") {
        return None;
    }
    let mut octets = [0u8; 4];
    for (index, part) in parts[..wildcard].iter().enumerate() {
        octets[index] = part.parse().ok()?;
    }
    Some(format!("{}.{}.{}.{}/{}", octets[0], octets[1], octets[2], octets[3], wildcard * 8))
}

/// Converts Windows `ProxyOverride` syntax (`;`-separated, `<local>`, `*.domain`, `127.*`) into
/// standard comma-separated `NO_PROXY` entries.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn normalize_windows_proxy_override(raw: &str) -> String {
    let mut entries = Vec::new();
    for item in raw.split([';', ',']).map(str::trim).filter(|s| !s.is_empty()) {
        if item.eq_ignore_ascii_case("<local>") {
            entries.extend(LOOPBACK_NO_PROXY.iter().map(|s| (*s).to_owned()));
        } else if let Some(cidr) = ipv4_wildcard_to_cidr(item) {
            entries.push(cidr);
        } else if let Some(suffix) = item.strip_prefix("*.") {
            if !suffix.is_empty() {
                entries.push(format!(".{suffix}"));
            }
        } else {
            entries.push(item.to_owned());
        }
    }
    ProxySettings::normalize_no_proxy(&entries.join(","))
}

/// Parses `scutil --proxy` output on macOS.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn parse_macos_scutil_proxy(output: &str) -> SystemProxy {
    let mut scalars = BTreeMap::<String, String>::new();
    let mut exceptions = Vec::<String>::new();
    let mut in_exceptions = false;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if in_exceptions {
            if line == "}" {
                in_exceptions = false;
                continue;
            }
            if let Some((_, value)) = line.split_once(':') {
                let entry = value.trim();
                if !entry.is_empty() {
                    if let Some(cidr) = ipv4_wildcard_to_cidr(entry) {
                        exceptions.push(cidr);
                    } else if let Some(suffix) = entry.strip_prefix("*.") {
                        exceptions.push(format!(".{suffix}"));
                    } else {
                        exceptions.push(entry.to_owned());
                    }
                }
            }
            continue;
        }
        if line.starts_with("ExceptionsList") && line.contains('{') {
            in_exceptions = true;
            continue;
        }
        if let Some((key, value)) = line.split_once(':') {
            scalars.insert(key.trim().to_owned(), value.trim().to_owned());
        }
    }

    let read_endpoint = |enable_key: &str, host_key: &str, port_key: &str, scheme: &str| -> Option<String> {
        if scalars.get(enable_key).map(String::as_str) != Some("1") {
            return None;
        }
        let host = scalars.get(host_key)?.trim();
        if host.is_empty() {
            return None;
        }
        let port = scalars.get(port_key).and_then(|p| p.parse::<u16>().ok()).filter(|&p| p > 0);
        let formatted_host =
            if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.to_owned() };
        let raw = match port {
            Some(port) => format!("{scheme}://{formatted_host}:{port}"),
            None => format!("{scheme}://{formatted_host}"),
        };
        ProxySettings::validate_url(&raw).ok()
    };

    let no_proxy = if exceptions.is_empty() {
        None
    } else {
        let normalized = ProxySettings::normalize_no_proxy(&exceptions.join(","));
        (!normalized.is_empty()).then_some(normalized)
    };

    SystemProxy {
        http: read_endpoint("HTTPEnable", "HTTPProxy", "HTTPPort", "http"),
        https: read_endpoint("HTTPSEnable", "HTTPSProxy", "HTTPSPort", "http"),
        all: read_endpoint("SOCKSEnable", "SOCKSProxy", "SOCKSPort", "socks5"),
        no_proxy,
    }
}

/// Ensures loopback entries (`localhost,127.0.0.1,::1`) are always included in `NO_PROXY`.
pub fn merge_no_proxy_with_loopback(raw: Option<&str>) -> String {
    let mut parts: Vec<String> = LOOPBACK_NO_PROXY.iter().map(|s| (*s).to_owned()).collect();
    if let Some(raw) = raw
        && !raw.trim().is_empty()
    {
        parts.push(raw.to_owned());
    }
    ProxySettings::normalize_no_proxy(&parts.join(","))
}

pub fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']').trim_end_matches('.');
    if trimmed.eq_ignore_ascii_case("localhost") || trimmed.to_ascii_lowercase().ends_with(".localhost") {
        return true;
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return ip.is_loopback() || ip.is_unspecified();
    }
    false
}

/// Checks whether `host` matches any entry in a comma-separated `NO_PROXY` list.
pub fn host_matches_no_proxy(host: &str, no_proxy: &str) -> bool {
    let host_clean =
        host.trim().trim_start_matches('[').trim_end_matches(']').trim_end_matches('.').to_ascii_lowercase();
    if host_clean.is_empty() {
        return false;
    }
    let host_ip = host_clean.parse::<IpAddr>().ok();
    for raw_entry in no_proxy.split([',', ';']).map(str::trim).filter(|s| !s.is_empty()) {
        if raw_entry == "*" {
            return true;
        }
        // Strip optional `:port` on non-IPv6 entries or `[ipv6]:port`.
        let entry = strip_entry_port(raw_entry).trim_start_matches('[').trim_end_matches(']').trim_end_matches('.');
        if entry.is_empty() {
            continue;
        }
        if let Some((net_str, prefix_str)) = entry.split_once('/') {
            if let (Some(ip), Ok(net_ip), Ok(prefix)) = (host_ip, net_str.parse::<IpAddr>(), prefix_str.parse::<u8>())
                && ip_in_cidr(ip, net_ip, prefix)
            {
                return true;
            }
            continue;
        }
        if let (Some(ip), Ok(entry_ip)) = (host_ip, entry.parse::<IpAddr>()) {
            if ip.to_canonical() == entry_ip.to_canonical() {
                return true;
            }
            continue;
        }
        let domain = entry.trim_start_matches('.').to_ascii_lowercase();
        if domain.is_empty() {
            continue;
        }
        if host_clean == domain || host_clean.ends_with(&format!(".{domain}")) {
            return true;
        }
    }
    false
}

fn strip_entry_port(entry: &str) -> &str {
    if entry.contains('/') {
        return entry;
    }
    if let Some(rest) = entry.strip_prefix('[') {
        if let Some((ip, _)) = rest.split_once(']') {
            return ip;
        }
        return entry;
    }
    // Single colon (host:port), not bare IPv6 (multiple colons).
    if entry.matches(':').count() == 1
        && let Some((host, port)) = entry.split_once(':')
        && port.chars().all(|c| c.is_ascii_digit())
    {
        return host;
    }
    entry
}

fn ip_in_cidr(ip: IpAddr, net: IpAddr, prefix: u8) -> bool {
    match (ip.to_canonical(), net.to_canonical()) {
        (IpAddr::V4(ip), IpAddr::V4(net)) if prefix <= 32 => {
            let mask = if prefix == 0 { 0 } else { !0u32 << (32 - prefix) };
            (u32::from(ip) & mask) == (u32::from(net) & mask)
        }
        (IpAddr::V6(ip), IpAddr::V6(net)) if prefix <= 128 => {
            let mask = if prefix == 0 { 0 } else { !0u128 << (128 - prefix) };
            (u128::from(ip) & mask) == (u128::from(net) & mask)
        }
        _ => false,
    }
}

/// Resolves the HTTP(S) proxy URL (if any) to attach to an `iroh::Endpoint` for `relays`.
///
/// Always returns `None` when relays are disabled (`Off`/`Tailscale`), when the target relay is on
/// loopback, when `no_proxy` matches the relay host, or when only a SOCKS proxy is configured
/// (since `iroh-relay` uses HTTP CONNECT tunnels).
pub(crate) fn iroh_proxy_url(settings: &ProxySettings, relays: &Relays) -> Option<Url> {
    let target_host = match relays {
        Relays::Off | Relays::Tailscale => return None,
        Relays::Public => "relay.n0.iroh.link".to_owned(),
        Relays::Own(own) => {
            let host = relay_host_of(own)?;
            if is_loopback_host(&host) {
                return None;
            }
            host
        }
    };
    match settings.mode {
        ProxyMode::None => None,
        ProxyMode::System => {
            let sys = detect_system_proxy();
            if sys.no_proxy.as_deref().is_some_and(|no| host_matches_no_proxy(&target_host, no)) {
                return None;
            }
            sys.iroh_url()
        }
        ProxyMode::Custom => {
            if host_matches_no_proxy(&target_host, &settings.no_proxy) {
                return None;
            }
            let valid = ProxySettings::validate_url(&settings.url).ok()?;
            if !is_http_url(&valid) {
                return None;
            }
            Url::parse(&valid).ok()
        }
    }
}

/// Computes the environment mutations for a network-using child process under `settings`.
pub fn subprocess_env(settings: &ProxySettings) -> SubprocessProxyEnv {
    let remove = PROXY_ENV_KEYS.to_vec();
    let mut set = Vec::new();
    match settings.mode {
        ProxyMode::None => {}
        ProxyMode::System => {
            let sys = detect_system_proxy();
            if !sys.is_empty() {
                if let Some(http) = sys.http {
                    set.push(("HTTP_PROXY", http.clone()));
                    set.push(("http_proxy", http));
                }
                if let Some(https) = sys.https {
                    set.push(("HTTPS_PROXY", https.clone()));
                    set.push(("https_proxy", https));
                }
                if let Some(all) = sys.all {
                    set.push(("ALL_PROXY", all.clone()));
                    set.push(("all_proxy", all));
                }
                let no_proxy = merge_no_proxy_with_loopback(sys.no_proxy.as_deref());
                set.push(("NO_PROXY", no_proxy.clone()));
                set.push(("no_proxy", no_proxy));
            }
        }
        ProxyMode::Custom => {
            if let Ok(url) = ProxySettings::validate_url(&settings.url) {
                set.push(("HTTP_PROXY", url.clone()));
                set.push(("http_proxy", url.clone()));
                set.push(("HTTPS_PROXY", url.clone()));
                set.push(("https_proxy", url.clone()));
                set.push(("ALL_PROXY", url.clone()));
                set.push(("all_proxy", url));
                let no_proxy = merge_no_proxy_with_loopback(Some(&settings.no_proxy));
                set.push(("NO_PROXY", no_proxy.clone()));
                set.push(("no_proxy", no_proxy));
            }
        }
    }
    SubprocessProxyEnv { mode: settings.mode, remove, set }
}

/// Computes subprocess proxy environment mutations from the currently active global proxy settings.
pub fn active_subprocess_env() -> SubprocessProxyEnv {
    subprocess_env(&proxy())
}

#[allow(dead_code)]
fn _keep_ip_types_used(_: Ipv4Addr, _: Ipv6Addr) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_proxy_server_parses_single_and_per_protocol_forms() {
        let single = parse_windows_proxy_server("127.0.0.1:7890");
        assert_eq!(single.http.as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(single.https.as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(single.all, None);

        let mapped = parse_windows_proxy_server("http=127.0.0.1:7890;https=127.0.0.1:7891;socks=127.0.0.1:7892");
        assert_eq!(mapped.http.as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(mapped.https.as_deref(), Some("http://127.0.0.1:7891"));
        assert_eq!(mapped.all.as_deref(), Some("socks5://127.0.0.1:7892"));

        let socks_only = parse_windows_proxy_server("socks5://127.0.0.1:1080");
        assert_eq!(socks_only.http, None);
        assert_eq!(socks_only.all.as_deref(), Some("socks5://127.0.0.1:1080"));
    }

    #[test]
    fn windows_proxy_override_normalizes_local_wildcards_and_subnets() {
        let normalized = normalize_windows_proxy_override("*.corp.local;127.*;192.168.*;<local>");
        assert!(host_matches_no_proxy("api.corp.local", &normalized));
        assert!(host_matches_no_proxy("127.0.0.1", &normalized));
        assert!(host_matches_no_proxy("192.168.42.7", &normalized));
        assert!(host_matches_no_proxy("localhost", &normalized));
        assert!(host_matches_no_proxy("::1", &normalized));
        assert!(!host_matches_no_proxy("example.com", &normalized));
    }

    #[test]
    fn macos_scutil_proxy_parses_http_https_socks_and_exceptions() {
        let sample = r#"
<dictionary> {
  ExceptionsList : <array> {
    0 : *.local
    1 : 169.254/16
    2 : 127.0.0.1
  }
  HTTPEnable : 1
  HTTPPort : 7890
  HTTPProxy : 127.0.0.1
  HTTPSEnable : 1
  HTTPSPort : 7890
  HTTPSProxy : 127.0.0.1
  SOCKSEnable : 1
  SOCKSPort : 7891
  SOCKSProxy : 127.0.0.1
}
"#;
        let parsed = parse_macos_scutil_proxy(sample);
        assert_eq!(parsed.http.as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(parsed.https.as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(parsed.all.as_deref(), Some("socks5://127.0.0.1:7891"));
        let no_proxy = parsed.no_proxy.as_deref().unwrap();
        assert!(host_matches_no_proxy("printer.local", no_proxy));
        assert!(host_matches_no_proxy("127.0.0.1", no_proxy));

        let disabled = parse_macos_scutil_proxy("<dictionary> {\n  HTTPEnable : 0\n  HTTPProxy : 127.0.0.1\n}\n");
        assert!(disabled.is_empty());
    }

    #[test]
    fn iroh_proxy_respects_mode_loopback_no_proxy_and_http_only_scheme() {
        let custom_http = ProxySettings {
            mode: ProxyMode::Custom,
            url: "http://127.0.0.1:7890".into(),
            no_proxy: ".internal.example,10.0.0.0/8".into(),
        };
        assert_eq!(
            iroh_proxy_url(&custom_http, &Relays::Public).map(|u| u.to_string()),
            Some("http://127.0.0.1:7890/".into())
        );
        assert_eq!(iroh_proxy_url(&custom_http, &Relays::Off), None);
        assert_eq!(iroh_proxy_url(&custom_http, &Relays::Tailscale), None);
        assert_eq!(iroh_proxy_url(&custom_http, &Relays::Own("http://127.0.0.1:3340".into())), None);
        assert_eq!(iroh_proxy_url(&custom_http, &Relays::Own("https://relay.internal.example".into())), None);
        assert_eq!(
            iroh_proxy_url(&custom_http, &Relays::Own("https://relay.public.example".into())).map(|u| u.to_string()),
            Some("http://127.0.0.1:7890/".into())
        );

        let custom_socks =
            ProxySettings { mode: ProxyMode::Custom, url: "socks5://127.0.0.1:1080".into(), no_proxy: String::new() };
        assert_eq!(iroh_proxy_url(&custom_socks, &Relays::Public), None);

        let none =
            ProxySettings { mode: ProxyMode::None, url: "http://127.0.0.1:7890".into(), no_proxy: String::new() };
        assert_eq!(iroh_proxy_url(&none, &Relays::Public), None);
    }

    #[test]
    fn subprocess_env_projects_none_and_custom_modes() {
        let none =
            ProxySettings { mode: ProxyMode::None, url: "http://127.0.0.1:7890".into(), no_proxy: String::new() };
        let env_none = subprocess_env(&none);
        assert_eq!(env_none.remove.len(), PROXY_ENV_KEYS.len());
        assert!(env_none.set.is_empty());

        let custom = ProxySettings {
            mode: ProxyMode::Custom,
            url: "http://127.0.0.1:7890".into(),
            no_proxy: ".corp.local".into(),
        };
        let env_custom = subprocess_env(&custom);
        assert!(env_custom.set.iter().any(|(k, v)| *k == "HTTPS_PROXY" && v == "http://127.0.0.1:7890"));
        assert!(env_custom.set.iter().any(|(k, v)| *k == "ALL_PROXY" && v == "http://127.0.0.1:7890"));
        let no_proxy = env_custom.set.iter().find(|(k, _)| *k == "NO_PROXY").map(|(_, v)| v.as_str()).unwrap();
        assert!(no_proxy.contains("127.0.0.1") && no_proxy.contains("localhost") && no_proxy.contains(".corp.local"));
    }
}
