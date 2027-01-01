//! Session-bound `@provider` sidecars and general session Teams & shared Boards.

mod bindings;
mod consent;
mod consult;
mod local;
mod mirrors;
mod remote;
mod returns;
mod team;

pub(super) use returns::SidecarReturns;
pub(super) use team::Wakes;

/// Maximum characters kept from a single sidecar reply when injected inline into Main or returned
/// by MCP `consult`/`read_sidecar`/`read_main`.
const MAX_SIDECAR_INJECT_CHARS: usize = 16_000;

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let kept: String = text.chars().take(max_chars).collect();
    if kept.len() < text.len() {
        format!("{}\n[\u{2026} truncated; inspect files or use read_sidecar for more]", kept.trim_end())
    } else {
        kept
    }
}

#[cfg(test)]
mod tests;
