//! Cross-computer `localhost` preview resolution and TCP tunneling.
//!
//! Clicking an `http://localhost:<port>` link inside a remote session tunnels directly to that
//! session's host (whether viewed in the main pane or in the Right Stage). Clicking one inside a
//! local session first checks whether a server is listening locally, and when it is not — or when
//! the message explicitly attributes the link to a paired computer — resolves the matching paired
//! host using message/session context plus loopback port probing over `alton-link`.

use alton_client::{PortProbe, PortProber};
use alton_proto::SessionId;
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    host::{Host, off_thread},
    timeline::{Block, Entry},
};

const FALLBACK_NAMES: &[&str] = &["your host", "another computer"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MentionTier {
    Message,
    Session,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HostIdentity {
    pub elsewhere: bool,
    pub names: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CandidateCheck {
    pub host_idx: usize,
    pub tier: MentionTier,
    pub allow_tunnels: bool,
    pub existing_local: Option<u16>,
    pub probe: PortProbe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewDecision {
    OpenLocal,
    OpenExistingLocal(usize),
    ForwardRemote(usize),
    NeedAllowTunnels(usize),
}

/// Parses an unprivileged loopback HTTP URL (`localhost`, `127.0.0.1`, `[::1]`, or `0.0.0.0` on
/// port 1024+) into `(port, path_query_fragment)`.
fn parse_localhost_url(url: &str) -> Option<(u16, String)> {
    let trimmed = url.trim();
    if !trimmed.get(..7).is_some_and(|head| head.eq_ignore_ascii_case("http://")) {
        return None;
    }
    let after = &trimmed[7..];
    let (authority, rest) = match after.find(['/', '?', '#']) {
        Some(at) => (&after[..at], &after[at..]),
        None => (after, ""),
    };
    let port_str = strip_loopback_host(authority)?;
    let port: u16 = port_str.parse().ok()?;
    (port >= 1024).then(|| (port, rest.to_owned()))
}

fn strip_loopback_host(authority: &str) -> Option<&str> {
    const PREFIXES: &[&str] = &["localhost:", "127.0.0.1:", "[::1]:", "0.0.0.0:"];
    for prefix in PREFIXES {
        if authority.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix)) {
            return Some(&authority[prefix.len()..]);
        }
    }
    None
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn usable_name(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();
    if FALLBACK_NAMES.contains(&lower.as_str()) {
        return None;
    }
    Some(lower)
}

/// Finds all whole-word, case-insensitive occurrences of any known host name in `text`, matching
/// longer names first so e.g. `"Mac Studio"` does not also match `"Mac"`.
fn find_host_mentions(text: &str, hosts: &[HostIdentity]) -> Vec<(usize, usize, usize)> {
    if text.is_empty() || hosts.is_empty() {
        return Vec::new();
    }
    let lower = text.to_lowercase();
    let mut patterns: Vec<(usize, String)> = Vec::new();
    for (idx, host) in hosts.iter().enumerate() {
        for name in &host.names {
            if let Some(clean) = usable_name(name)
                && !patterns.iter().any(|(existing_idx, existing)| *existing_idx == idx && *existing == clean)
            {
                patterns.push((idx, clean));
            }
        }
    }
    patterns.sort_by_key(|a| std::cmp::Reverse(a.1.len()));

    let mut claimed: Vec<(usize, usize)> = Vec::new();
    let mut hits: Vec<(usize, usize, usize)> = Vec::new();

    for (host_idx, pat) in patterns {
        let starts_word = pat.chars().next().is_some_and(is_word_char);
        let ends_word = pat.chars().last().is_some_and(is_word_char);
        let mut cursor = 0;
        while cursor <= lower.len()
            && let Some(rel) = lower[cursor..].find(&pat)
        {
            let start = cursor + rel;
            let end = start + pat.len();
            cursor = end;

            let overlaps = claimed.iter().any(|&(c_start, c_end)| start < c_end && end > c_start);
            if overlaps {
                continue;
            }
            let before_ok = !starts_word || lower[..start].chars().next_back().is_none_or(|c| !is_word_char(c));
            let after_ok = !ends_word || lower[end..].chars().next().is_none_or(|c| !is_word_char(c));
            if before_ok && after_ok {
                claimed.push((start, end));
                hits.push((host_idx, start, end));
            }
        }
    }
    hits
}

/// Ranks remote hosts mentioned in `message` by proximity to `url` (preferring mentions just before
/// `url` on exact ties), and reports whether any local host name was also mentioned in `message`.
fn rank_message_mentions(message: &str, url: &str, hosts: &[HostIdentity]) -> (Vec<usize>, bool) {
    let hits = find_host_mentions(message, hosts);
    if hits.is_empty() {
        return (Vec::new(), false);
    }
    let mentions_local = hits.iter().any(|(idx, _, _)| !hosts[*idx].elsewhere);

    let msg_lower = message.to_lowercase();
    let url_lower = url.trim().to_lowercase();
    let mut url_spans: Vec<(usize, usize)> = Vec::new();
    let search = if !url_lower.is_empty() && msg_lower.contains(&url_lower) {
        Some(url_lower.as_str())
    } else {
        let stripped = url_lower.trim_end_matches('/');
        (!stripped.is_empty() && msg_lower.contains(stripped)).then_some(stripped)
    };
    if let Some(needle) = search {
        let mut at = 0;
        while at <= msg_lower.len()
            && let Some(rel) = msg_lower[at..].find(needle)
        {
            let start = at + rel;
            let end = start + needle.len();
            url_spans.push((start, end));
            at = end;
        }
    }

    let distance = |m_start: usize, m_end: usize| -> usize {
        if url_spans.is_empty() {
            return m_start;
        }
        url_spans
            .iter()
            .map(|&(u_start, u_end)| {
                if m_end <= u_start {
                    (u_start - m_end) * 2
                } else if m_start >= u_end {
                    (m_start - u_end) * 2 + 1
                } else {
                    0
                }
            })
            .min()
            .unwrap_or(usize::MAX)
    };

    let mut best: Vec<(usize, usize)> = Vec::new();
    for (host_idx, start, end) in hits {
        if !hosts[host_idx].elsewhere {
            continue;
        }
        let dist = distance(start, end);
        if let Some(entry) = best.iter_mut().find(|(idx, _)| *idx == host_idx) {
            if dist < entry.1 {
                entry.1 = dist;
            }
        } else {
            best.push((host_idx, dist));
        }
    }
    best.sort_by_key(|&(_, dist)| dist);
    (best.into_iter().map(|(idx, _)| idx).collect(), mentions_local)
}

/// Extracts remote hosts referenced in a session's timeline (most recent first), checking both
/// `start_session` spawned cards and message text.
fn session_remote_mentions(blocks: &[Block], hosts: &[HostIdentity]) -> Vec<usize> {
    let mut found = Vec::new();
    let mut push = |idx: usize| {
        if hosts.get(idx).is_some_and(|h| h.elsewhere) && !found.contains(&idx) {
            found.push(idx);
        }
    };

    for block in blocks.iter().rev().take(24) {
        match block {
            Block::Spawned(card) if !card.here => {
                if let Some(target) = usable_name(&card.computer) {
                    for (idx, host) in hosts.iter().enumerate() {
                        if host.elsewhere && host.names.iter().any(|n| usable_name(n).as_deref() == Some(&target)) {
                            push(idx);
                        }
                    }
                }
            }
            Block::Answer(ans) => {
                for (idx, _, _) in find_host_mentions(&ans.text, hosts) {
                    push(idx);
                }
            }
            Block::Said(said) => {
                for (idx, _, _) in find_host_mentions(&said.text, hosts) {
                    push(idx);
                }
            }
            Block::Work(work) => {
                for entry in work.entries.iter().rev() {
                    if let Entry::Note(note) = entry {
                        for (idx, _, _) in find_host_mentions(note, hosts) {
                            push(idx);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    found
}

/// Pure policy deciding how to open a `localhost:<port>` link clicked inside a local session.
fn decide_local_click(local_probe: PortProbe, mentions_local: bool, candidates: &[CandidateCheck]) -> PreviewDecision {
    if local_probe == PortProbe::Open {
        if !mentions_local {
            for candidate in candidates.iter().filter(|c| c.tier == MentionTier::Message) {
                if candidate.allow_tunnels && candidate.existing_local.is_some() {
                    return PreviewDecision::OpenExistingLocal(candidate.host_idx);
                }
                if candidate.allow_tunnels && candidate.probe == PortProbe::Open {
                    return PreviewDecision::ForwardRemote(candidate.host_idx);
                }
            }
        }
        return PreviewDecision::OpenLocal;
    }

    // Local port is not listening: prefer an active tunnel or confirmed listening remote peer.
    for candidate in candidates {
        if candidate.allow_tunnels && candidate.existing_local.is_some() {
            return PreviewDecision::OpenExistingLocal(candidate.host_idx);
        }
        if candidate.allow_tunnels && candidate.probe == PortProbe::Open {
            return PreviewDecision::ForwardRemote(candidate.host_idx);
        }
    }

    // Backwards-compatibility fallback for remote daemons that predate `Open::Probe` and therefore
    // return `PortProbe::Unavailable`: trust explicit message/session attribution, or a single
    // connected remote host with tunneling enabled.
    for candidate in candidates.iter().filter(|c| matches!(c.tier, MentionTier::Message | MentionTier::Session)) {
        if candidate.allow_tunnels && candidate.probe == PortProbe::Unavailable {
            return PreviewDecision::ForwardRemote(candidate.host_idx);
        }
    }
    let unavailable_allowed: Vec<&CandidateCheck> =
        candidates.iter().filter(|c| c.allow_tunnels && c.probe == PortProbe::Unavailable).collect();
    if unavailable_allowed.len() == 1 {
        return PreviewDecision::ForwardRemote(unavailable_allowed[0].host_idx);
    }

    // If the message or session pointed at a remote computer whose preview toggle is off, guide
    // the person to enable it instead of silently opening a broken local URL.
    for tier in [MentionTier::Message, MentionTier::Session] {
        if let Some(denied) =
            candidates.iter().find(|c| c.tier == tier && (!c.allow_tunnels || c.probe == PortProbe::Denied))
        {
            return PreviewDecision::NeedAllowTunnels(denied.host_idx);
        }
    }

    PreviewDecision::OpenLocal
}

fn warn_allow_tunnels(host: Host) {
    host.look_settings();
    let name = host.computer_name();
    host.say(format!(
        "Turn on \u{201c}Allow paired computers to preview here\u{201d} in {name}\u{2019}s Settings \u{2192} Network to \
         preview its local servers here."
    ));
}

fn open_in_stage_or_browser(desk: Option<Desk>, host: Host, session: Option<SessionId>, url: &str) {
    if let Some(desk) = desk {
        match desk.stage().open_preview_in_stage(host, session, url, true, None) {
            Ok(_) => return,
            Err(why) => {
                if host.elsewhere() && !host.settings().is_some_and(|s| s.allow_tunnels) {
                    warn_allow_tunnels(host);
                    return;
                }
                host.say(why);
                return;
            }
        }
    }
    if is_desktop() {
        if host.elsewhere() {
            if let Some((remote_port, rest)) = parse_localhost_url(url)
                && let Some(local_port) = host.forward_port(remote_port)
            {
                drop(open_url(format!("http://127.0.0.1:{local_port}{rest}")));
            }
        } else {
            drop(open_url(url));
        }
    }
}

/// Resolves a remote-capable [`PreviewDecision`] into `(remote_host_idx, target_url)` so that
/// [`PreviewDecision::OpenExistingLocal`] and [`PreviewDecision::ForwardRemote`] both open against
/// the owning remote host using its canonical logical `http://localhost:<remote_port><rest>` URL,
/// preserving remote port pinning (`remote_port` + `local_port`) in [`crate::stage::Stage`].
fn resolve_preview_target(
    decision: PreviewDecision,
    remote_port: u16,
    rest: &str,
    fallback_url: &str,
) -> Option<(Option<usize>, String)> {
    match decision {
        PreviewDecision::OpenLocal => Some((None, fallback_url.to_owned())),
        PreviewDecision::OpenExistingLocal(idx) | PreviewDecision::ForwardRemote(idx) => {
            Some((Some(idx), format!("http://localhost:{remote_port}{rest}")))
        }
        PreviewDecision::NeedAllowTunnels(_) => None,
    }
}

/// Opens a known `http://localhost:<port>` URL owned by `host` in Alton's Right Stage Preview
/// (tunneling automatically over `alton-link` when `host` is a paired remote computer).
pub(in crate::screens) fn open_host_localhost_url(
    desk: Option<Desk>,
    host: Host,
    session: Option<SessionId>,
    url: &str,
) -> bool {
    if parse_localhost_url(url).is_none() {
        return false;
    }
    if let Some(desk) = desk {
        open_in_stage_or_browser(Some(desk), host, session, url);
        return true;
    }
    if !is_desktop() {
        return false;
    }
    if !host.elsewhere() {
        drop(open_url(url));
        return true;
    }
    if use_context::<crate::prefs::Prefs>().is_some_and(|prefs| !prefs.preview_tunnels()) {
        return false;
    }
    let Some((remote_port, rest)) = parse_localhost_url(url) else {
        return false;
    };
    if !host.settings().is_some_and(|settings| settings.allow_tunnels) {
        warn_allow_tunnels(host);
        return true;
    }
    if let Some(local_port) = host.forward_port(remote_port) {
        drop(open_url(format!("http://127.0.0.1:{local_port}{rest}")));
    }
    true
}

/// Handles a clicked `http://localhost:<port>` link for a session owned by `feed_host`.
/// Returns `true` when Alton took over opening the URL (synchronously or asynchronously).
pub(in crate::screens) fn handle_localhost_link(
    desk: Desk,
    feed_host: Host,
    feed_session: Option<SessionId>,
    url: &str,
    message: Option<&str>,
) -> bool {
    let Some((remote_port, rest)) = parse_localhost_url(url) else {
        return false;
    };

    // Remote session (main pane or Right Stage companion): open in Stage Preview via tunnel.
    if feed_host.elsewhere() {
        if !desk.prefs().preview_tunnels() {
            return false;
        }
        open_in_stage_or_browser(Some(desk), feed_host, feed_session, url);
        return true;
    }

    // Local session: check whether any connected paired remote computer may host this server.
    let all_hosts = desk.hosts();
    let connected_remotes: Vec<(usize, Host)> = if desk.prefs().preview_tunnels() {
        all_hosts.iter().copied().enumerate().filter(|(_, host)| host.elsewhere() && host.connected()).collect()
    } else {
        Vec::new()
    };
    if connected_remotes.is_empty() {
        open_in_stage_or_browser(Some(desk), feed_host, feed_session, url);
        return true;
    }

    // If an active tunnel already binds `remote_port` locally, open it via its owning remote host.
    if let Some((_, remote_host)) =
        connected_remotes.iter().find(|(_, host)| host.tunnels().iter().any(|t| t.local == remote_port))
        && let Some(tunnel) = remote_host.tunnels().into_iter().find(|t| t.local == remote_port)
    {
        let logical = format!("http://localhost:{}{rest}", tunnel.remote);
        open_in_stage_or_browser(Some(desk), *remote_host, feed_session, &logical);
        return true;
    }

    let identities: Vec<HostIdentity> = all_hosts
        .iter()
        .map(|host| HostIdentity {
            elsewhere: host.elsewhere(),
            names: vec![host.computer_name().to_string(), host.called().to_string()],
        })
        .collect();

    let (message_remotes, mentions_local) =
        message.map(|text| rank_message_mentions(text, url, &identities)).unwrap_or_else(|| (Vec::new(), false));

    let session_remotes = feed_session
        .as_ref()
        .and_then(|id| feed_host.session(id))
        .map(|session| {
            let blocks = feed_host.timeline(&session);
            session_remote_mentions(&blocks, &identities)
        })
        .unwrap_or_default();

    struct ProbePlan {
        host_idx: usize,
        tier: MentionTier,
        allow_tunnels: bool,
        existing_local: Option<u16>,
        prober: PortProber,
    }

    let mut plan: Vec<ProbePlan> = Vec::new();
    let mut add_candidate = |host_idx: usize, tier: MentionTier| {
        if plan.iter().any(|item| item.host_idx == host_idx) {
            return;
        }
        let Some(&(_, host)) = connected_remotes.iter().find(|(idx, _)| *idx == host_idx) else {
            return;
        };
        let allow_tunnels = host.settings().is_some_and(|s| s.allow_tunnels);
        let existing_local = host.tunnels().into_iter().find(|t| t.remote == remote_port).map(|t| t.local);
        plan.push(ProbePlan { host_idx, tier, allow_tunnels, existing_local, prober: host.port_prober() });
    };

    for idx in message_remotes {
        add_candidate(idx, MentionTier::Message);
    }
    for idx in session_remotes {
        add_candidate(idx, MentionTier::Session);
    }
    for &(idx, _) in &connected_remotes {
        add_candidate(idx, MentionTier::Other);
    }

    let local_prober = feed_host.port_prober();
    let fallback_url = url.to_owned();
    spawn(async move {
        let decision = off_thread(move || {
            let local_probe = local_prober.probe(remote_port);
            if local_probe == PortProbe::Open
                && (mentions_local || !plan.iter().any(|c| c.tier == MentionTier::Message))
            {
                return PreviewDecision::OpenLocal;
            }
            if local_probe != PortProbe::Open
                && let Some(existing) = plan.iter().find(|c| c.allow_tunnels && c.existing_local.is_some())
            {
                return PreviewDecision::OpenExistingLocal(existing.host_idx);
            }

            let mut checked = Vec::with_capacity(plan.len());
            for item in &plan {
                let should_probe = item.allow_tunnels
                    && item.existing_local.is_none()
                    && (local_probe != PortProbe::Open || item.tier == MentionTier::Message);
                let probe = if should_probe { item.prober.probe(remote_port) } else { PortProbe::Unavailable };
                let found_open = probe == PortProbe::Open;
                checked.push(CandidateCheck {
                    host_idx: item.host_idx,
                    tier: item.tier,
                    allow_tunnels: item.allow_tunnels,
                    existing_local: item.existing_local,
                    probe,
                });
                if found_open {
                    break;
                }
            }
            decide_local_click(local_probe, mentions_local, &checked)
        })
        .await
        .unwrap_or(PreviewDecision::OpenLocal);

        if let Some((remote_idx, target_url)) = resolve_preview_target(decision, remote_port, &rest, &fallback_url) {
            match remote_idx.and_then(|idx| all_hosts.get(idx).copied()) {
                Some(host) => open_in_stage_or_browser(Some(desk), host, feed_session, &target_url),
                None => open_in_stage_or_browser(Some(desk), feed_host, feed_session, &fallback_url),
            }
        } else if let PreviewDecision::NeedAllowTunnels(idx) = decision {
            if let Some(&host) = all_hosts.get(idx) {
                warn_allow_tunnels(host);
            } else {
                open_in_stage_or_browser(Some(desk), feed_host, feed_session, &fallback_url);
            }
        }
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localhost_urls_extract_port_and_path_for_remote_tunneling() {
        assert_eq!(parse_localhost_url("http://localhost:3000"), Some((3000, String::new())));
        assert_eq!(
            parse_localhost_url("http://127.0.0.1:5173/app?tab=1#top"),
            Some((5173, "/app?tab=1#top".to_owned()))
        );
        assert_eq!(parse_localhost_url("http://[::1]:8080/api"), Some((8080, "/api".to_owned())));
        assert_eq!(parse_localhost_url("https://localhost:3000"), None);
        assert_eq!(parse_localhost_url("http://localhost:80"), None);
        assert_eq!(parse_localhost_url("http://example.com:3000"), None);
    }

    fn hosts() -> Vec<HostIdentity> {
        vec![
            HostIdentity { elsewhere: false, names: vec!["RockyMac".into()] },
            HostIdentity { elsewhere: true, names: vec!["ROCKYPC".into()] },
            HostIdentity { elsewhere: true, names: vec!["Mac Studio".into(), "Mac".into()] },
        ]
    }

    #[test]
    fn parses_loopback_http_urls_including_zero_addr_and_case_variants() {
        assert_eq!(parse_localhost_url("http://localhost:3000"), Some((3000, String::new())));
        assert_eq!(
            parse_localhost_url("http://127.0.0.1:5173/app?tab=1#top"),
            Some((5173, "/app?tab=1#top".to_owned()))
        );
        assert_eq!(parse_localhost_url("http://[::1]:8080/api"), Some((8080, "/api".to_owned())));
        assert_eq!(parse_localhost_url("http://0.0.0.0:9701/api/ping"), Some((9701, "/api/ping".to_owned())));
        assert_eq!(parse_localhost_url("HTTP://LOCALHOST:9701/"), Some((9701, "/".to_owned())));
        assert_eq!(parse_localhost_url("https://localhost:3000"), None);
        assert_eq!(parse_localhost_url("http://localhost:80"), None);
        assert_eq!(parse_localhost_url("http://example.com:3000"), None);
    }

    #[test]
    fn ranks_remote_host_closest_to_url_and_respects_word_boundaries() {
        let all = hosts();
        let msg = "Mac Studio finished earlier. On ROCKYPC, w152 on ROCKYPC started http://localhost:9701 for testing.";
        let (ranked, local) = rank_message_mentions(msg, "http://localhost:9701", &all);
        assert_eq!(ranked, vec![1, 2]);
        assert!(!local);

        let mixed = "In w1167 on RockyMac, w152 on ROCKYPC started http://localhost:9701.";
        let (ranked, local) = rank_message_mentions(mixed, "http://localhost:9701", &all);
        assert_eq!(ranked, vec![1]);
        assert!(local);

        // Word-boundary check: `rockypc2` must not match `ROCKYPC`.
        let unrelated = "Testing rockypc2 at http://localhost:9701.";
        let (ranked, local) = rank_message_mentions(unrelated, "http://localhost:9701", &all);
        assert!(ranked.is_empty());
        assert!(!local);
    }

    #[test]
    fn closed_local_port_forwards_to_confirmed_or_attributed_remote_peer() {
        // Confirmed open remote peer wins even without an explicit message mention.
        let decision = decide_local_click(
            PortProbe::Closed,
            false,
            &[CandidateCheck {
                host_idx: 1,
                tier: MentionTier::Other,
                allow_tunnels: true,
                existing_local: None,
                probe: PortProbe::Open,
            }],
        );
        assert_eq!(decision, PreviewDecision::ForwardRemote(1));

        // Older remote daemon (returns `Unavailable` on `Open::Probe`) still forwards when the
        // message explicitly names that computer (even if local computer was also mentioned).
        let legacy = decide_local_click(
            PortProbe::Closed,
            true,
            &[CandidateCheck {
                host_idx: 1,
                tier: MentionTier::Message,
                allow_tunnels: true,
                existing_local: None,
                probe: PortProbe::Unavailable,
            }],
        );
        assert_eq!(legacy, PreviewDecision::ForwardRemote(1));

        // Message explicitly mentions a peer whose `allow_tunnels` is off -> prompt to enable it.
        let disabled = decide_local_click(
            PortProbe::Closed,
            false,
            &[CandidateCheck {
                host_idx: 1,
                tier: MentionTier::Message,
                allow_tunnels: false,
                existing_local: None,
                probe: PortProbe::Unavailable,
            }],
        );
        assert_eq!(disabled, PreviewDecision::NeedAllowTunnels(1));

        // Nothing open locally or remotely -> fall back to local open.
        let dead = decide_local_click(
            PortProbe::Closed,
            false,
            &[CandidateCheck {
                host_idx: 1,
                tier: MentionTier::Other,
                allow_tunnels: true,
                existing_local: None,
                probe: PortProbe::Closed,
            }],
        );
        assert_eq!(dead, PreviewDecision::OpenLocal);
    }

    #[test]
    fn open_local_port_stays_local_unless_message_exclusively_names_listening_peer() {
        // Normal local server: no remote mention -> stays local.
        let local_only = decide_local_click(
            PortProbe::Open,
            false,
            &[CandidateCheck {
                host_idx: 1,
                tier: MentionTier::Other,
                allow_tunnels: true,
                existing_local: None,
                probe: PortProbe::Open,
            }],
        );
        assert_eq!(local_only, PreviewDecision::OpenLocal);

        // Both local and remote run on same port, message exclusively names ROCKYPC -> tunnel!
        let remote_explicit = decide_local_click(
            PortProbe::Open,
            false,
            &[CandidateCheck {
                host_idx: 1,
                tier: MentionTier::Message,
                allow_tunnels: true,
                existing_local: None,
                probe: PortProbe::Open,
            }],
        );
        assert_eq!(remote_explicit, PreviewDecision::ForwardRemote(1));

        // Message mentions both local and remote and local IS listening -> keep local.
        let ambiguous = decide_local_click(
            PortProbe::Open,
            true,
            &[CandidateCheck {
                host_idx: 1,
                tier: MentionTier::Message,
                allow_tunnels: true,
                existing_local: None,
                probe: PortProbe::Open,
            }],
        );
        assert_eq!(ambiguous, PreviewDecision::OpenLocal);
    }

    #[test]
    fn parse_localhost_url_handles_multibyte_utf8_without_panicking() {
        assert_eq!(parse_localhost_url("中文链接测试"), None);
        assert_eq!(parse_localhost_url("http://中文.example.com:3000"), None);
    }

    #[test]
    fn open_existing_local_preserves_owning_remote_host_and_port_pinning() {
        let decision = decide_local_click(
            PortProbe::Closed,
            false,
            &[CandidateCheck {
                host_idx: 2,
                tier: MentionTier::Session,
                allow_tunnels: true,
                existing_local: Some(54321),
                probe: PortProbe::Unavailable,
            }],
        );
        assert_eq!(decision, PreviewDecision::OpenExistingLocal(2));

        let (remote_idx, logical_url) =
            resolve_preview_target(decision, 5173, "/app?tab=1", "http://127.0.0.1:5173/app?tab=1")
                .expect("existing tunnel resolves to remote preview target");
        assert_eq!(remote_idx, Some(2));
        assert_eq!(logical_url, "http://localhost:5173/app?tab=1");

        // Verify that opening against the remote host with `(Some(5173), Some(54321))` enforces
        // strict port pinning on the forwarded local port and rejects cross-port local escapes.
        assert_eq!(
            super::super::logical_from_nav("http://127.0.0.1:54321/app?tab=1", Some(5173), Some(54321)),
            Some("http://localhost:5173/app?tab=1".to_owned())
        );
        assert_eq!(super::super::logical_from_nav("http://127.0.0.1:8080/admin", Some(5173), Some(54321)), None);
    }
}
