//! Wire protocol, framing, and security validation helpers for the Windows SYSTEM screen service
//! (`IcebowScreen`) and its active-session worker (`icebowd screen-helper`).
//!
//! Compiled on Windows and under `cfg(test)` so protocol framing, path matching, and SDDL
//! generation are verified by unit tests on every platform.

use std::io::{Read, Write};

use anyhow::{Context, Result, bail};
use icebow_proto::{Area, Key, KeyModifiers, MouseButton, Picture, PointerPhase};
use serde::{Deserialize, Serialize};

#[cfg_attr(not(windows), allow(dead_code))]
pub(super) const PROTOCOL_VERSION: u32 = 1;
pub(super) const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) const PUBLIC_PIPE_NAME: &str = r"\\.\pipe\icebow-screen-v1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) enum HelperRequest {
    Ping,
    Asking,
    Look { display: usize, view: Option<Area>, width: u32, since: Option<u64>, quality: Option<u8> },
    Click { display: usize, x: f64, y: f64, button: MouseButton, clicks: u8 },
    Pointer { display: usize, x: f64, y: f64, phase: PointerPhase, button: MouseButton },
    Scroll { display: usize, x: f64, y: f64, dx: f64, dy: f64 },
    Type { text: String },
    Press { key: Key, modifiers: KeyModifiers },
    Hotkey { key: String, modifiers: KeyModifiers },
    ReleasePointers,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) enum HelperResponse {
    Pong { version: u32, session: u32 },
    Asking { state: u8 },
    Picture(Box<Picture>),
    Unchanged { clipboard_seq: Option<u64> },
    Ok,
    Error(String),
}

pub(super) fn write_frame<W: Write, T: Serialize>(writer: &mut W, value: &T) -> Result<()> {
    let payload = serde_json::to_vec(value).context("encode screen helper message")?;
    if payload.len() > MAX_FRAME_BYTES {
        bail!("screen helper message exceeds maximum frame size ({} bytes)", payload.len());
    }
    let mut packet = Vec::with_capacity(4 + payload.len());
    packet.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    packet.extend_from_slice(&payload);
    writer.write_all(&packet).context("write screen helper frame")?;
    writer.flush().context("flush screen helper frame")
}

pub(super) fn read_frame<R: Read, T: for<'de> Deserialize<'de>>(reader: &mut R) -> Result<T> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header).context("read screen helper frame header")?;
    let len = u32::from_le_bytes(header) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        bail!("invalid screen helper frame length: {len}");
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).context("read screen helper frame body")?;
    serde_json::from_slice(&payload).context("decode screen helper message")
}

/// Normalizes a Windows path for exact case-insensitive executable verification, stripping extended
/// (`\\?\` / `\??\`) prefixes and standardizing separators.
pub(super) fn canonical_windows_path(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .or_else(|| trimmed.strip_prefix(r"\\?\").map(str::to_owned))
        .or_else(|| trimmed.strip_prefix(r"\??\").map(str::to_owned))
        .unwrap_or_else(|| trimmed.to_owned());
    stripped.replace('/', r"\").to_ascii_lowercase()
}

/// Returns `true` when `client_path` matches any registered host executable path.
pub(super) fn client_path_matches(client_path: &str, allowed_paths: &[String]) -> bool {
    let candidate = canonical_windows_path(client_path);
    if candidate.is_empty() {
        return false;
    }
    allowed_paths.iter().any(|allowed| !allowed.is_empty() && canonical_windows_path(allowed) == candidate)
}

/// Validates a Windows SID string (`S-1-...`) so it can be embedded safely into an SDDL string.
pub(super) fn is_valid_sid(sid: &str) -> bool {
    let Some(rest) = sid.strip_prefix("S-1-") else {
        return false;
    };
    let mut parts = rest.split('-');
    let Some(authority) = parts.next() else {
        return false;
    };
    if authority.is_empty() || !authority.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut count = 0usize;
    for part in parts {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        count += 1;
    }
    count >= 1 && sid.len() <= 184
}

/// Protected security descriptor setting Owner & Group to `BUILTIN\Administrators` and allowing
/// only `NT AUTHORITY\SYSTEM` and `BUILTIN\Administrators` full control. Used to lock down
/// `%ProgramData%\Icebow`, `%ProgramData%\Icebow\ScreenService`, and the service executable even
/// if an unprivileged local user pre-created `%ProgramData%\Icebow` before installation.
pub(super) fn service_binary_sddl() -> &'static str {
    "O:BAG:BAD:P(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)"
}

/// Protected kernel process security descriptor applied by `IcebowScreen` (`SYSTEM`) to the active
/// `icebowd` host process: transfers process object ownership to `BUILTIN\Administrators` (removing
/// implicit `WRITE_DAC`) and grants `AllowedUserSid` only `SYNCHRONIZE |
/// PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE` (`0x00101001`), blocking same-user
/// Medium-IL `PROCESS_VM_WRITE`, `PROCESS_VM_READ`, `PROCESS_CREATE_THREAD`, and `PROCESS_DUP_HANDLE`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn host_process_protection_sddl(user_sid: Option<&str>) -> String {
    match user_sid.filter(|sid| is_valid_sid(sid)) {
        Some(sid) => format!("O:BAG:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x101001;;;{sid})"),
        None => "O:BAG:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)".to_owned(),
    }
}

/// Returns `true` when `sid` is a trusted Windows OS/administrative principal (`SYSTEM`,
/// `BUILTIN\Administrators`, or `NT SERVICE\TrustedInstaller`).
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn is_privileged_windows_sid(sid: &str) -> bool {
    sid.eq_ignore_ascii_case("S-1-5-18")
        || sid.eq_ignore_ascii_case("S-1-5-32-544")
        || sid.eq_ignore_ascii_case("S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464")
}

/// Returns `true` when an `ACCESS_ALLOWED_ACE` grants a non-administrative principal rights to
/// modify/replace the target executable or plant sibling DLLs (`!is_higher_ancestor`), or to
/// delete/rename/re-ACL an ancestor directory (`is_higher_ancestor`).
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn ace_grants_unprivileged_mutation(sid: &str, ace_flags: u8, mask: u32, is_higher_ancestor: bool) -> bool {
    const INHERIT_ONLY_ACE_FLAG: u8 = 0x08;
    const DIRECT_MUTATION_MASK: u32 = 0x0000_0002 // FILE_WRITE_DATA / FILE_ADD_FILE
        | 0x0000_0004 // FILE_APPEND_DATA / FILE_ADD_SUBDIRECTORY
        | 0x0000_0010 // FILE_WRITE_EA
        | 0x0000_0040 // FILE_DELETE_CHILD
        | 0x0001_0000 // DELETE
        | 0x0004_0000 // WRITE_DAC
        | 0x0008_0000 // WRITE_OWNER
        | 0x1000_0000 // GENERIC_ALL
        | 0x4000_0000; // GENERIC_WRITE
    const ANCESTOR_TAMPER_MASK: u32 = 0x0000_0040 // FILE_DELETE_CHILD
        | 0x0001_0000 // DELETE
        | 0x0004_0000 // WRITE_DAC
        | 0x0008_0000 // WRITE_OWNER
        | 0x1000_0000; // GENERIC_ALL

    if ace_flags & INHERIT_ONLY_ACE_FLAG != 0 || is_privileged_windows_sid(sid) {
        return false;
    }
    let forbidden = if is_higher_ancestor { ANCESTOR_TAMPER_MASK } else { DIRECT_MUTATION_MASK };
    mask & forbidden != 0
}

/// Protected DACL allowing only `NT AUTHORITY\SYSTEM` full control on the internal Session 0 ->
/// Session N worker named pipe.
pub(super) fn worker_pipe_sddl() -> &'static str {
    "D:P(A;;GA;;;SY)"
}

/// Protected DACL for the public named pipe (`\\.\pipe\icebow-screen-v1`): full control for
/// `SYSTEM` and `Administrators`, plus read/write for the authorized user SID (if valid).
pub(super) fn public_pipe_sddl(user_sid: Option<&str>) -> String {
    match user_sid.filter(|sid| is_valid_sid(sid)) {
        Some(sid) => format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;{sid})"),
        None => "D:P(A;;GA;;;SY)(A;;GA;;;BA)".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use icebow_proto::{Bytes, Display, Prompt};

    use super::*;

    #[test]
    fn wire_frames_round_trip_requests_and_responses() {
        let req = HelperRequest::Click { display: 1, x: 420.5, y: 310.25, button: MouseButton::Left, clicks: 2 };
        let mut buf = Vec::new();
        write_frame(&mut buf, &req).unwrap();
        let decoded: HelperRequest = read_frame(&mut Cursor::new(&buf)).unwrap();
        assert_eq!(decoded, req);

        let pic = Picture {
            displays: vec![Display { width: 2560.0, height: 1440.0, main: true }],
            display: 0,
            view: Area { x: 0.0, y: 0.0, width: 2560.0, height: 1440.0 },
            jpeg: Bytes(vec![0xff, 0xd8, 0xff, 0xd9]),
            width: 1280,
            height: 720,
            locked: false,
            prompt: Some(Prompt {
                display: 0,
                area: Area { x: 1000.0, y: 500.0, width: 460.0, height: 380.0 },
                window: Some(7),
            }),
            hash: Some(99),
            clipboard_seq: Some(4),
            os: Some("windows".into()),
            bar: None,
        };
        let resp = HelperResponse::Picture(Box::new(pic));
        buf.clear();
        write_frame(&mut buf, &resp).unwrap();
        let decoded_resp: HelperResponse = read_frame(&mut Cursor::new(&buf)).unwrap();
        assert_eq!(decoded_resp, resp);
    }

    #[test]
    fn wire_reader_rejects_empty_and_oversized_frames() {
        let zero = 0u32.to_le_bytes();
        assert!(read_frame::<_, HelperRequest>(&mut Cursor::new(&zero)).is_err());
        let huge = ((MAX_FRAME_BYTES as u32) + 1).to_le_bytes();
        assert!(read_frame::<_, HelperRequest>(&mut Cursor::new(&huge)).is_err());
    }

    #[test]
    fn canonical_windows_paths_strip_extended_prefixes_and_ignore_case() {
        assert_eq!(
            canonical_windows_path(r"\\?\E:\Projects\Icebow\build\Icebow-x64-debug\icebowd.exe"),
            r"e:\projects\icebow\build\icebow-x64-debug\icebowd.exe"
        );
        assert_eq!(
            canonical_windows_path(r"\??\C:/Program Files/Icebow/icebowd.exe"),
            r"c:\program files\icebow\icebowd.exe"
        );
        assert!(client_path_matches(
            r"E:\projects\Icebow\build\Icebow-x64-debug\ICEBOWD.EXE",
            &[r"\\?\e:\projects\Icebow\build\Icebow-x64-debug\icebowd.exe".to_owned()]
        ));
        assert!(!client_path_matches(
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            &[r"E:\projects\Icebow\build\Icebow-x64-debug\icebowd.exe".to_owned()]
        ));
    }

    #[test]
    fn sid_validation_and_sddl_generation_block_injection() {
        assert!(is_valid_sid("S-1-5-21-3623811015-3361044348-30300820-1013"));
        assert!(!is_valid_sid("S-1-5-21-100)(A;;GA;;;WD"));
        assert!(!is_valid_sid("WD"));
        assert!(!is_valid_sid(""));
        assert_eq!(
            public_pipe_sddl(Some("S-1-5-21-1-2-3-1001")),
            "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;S-1-5-21-1-2-3-1001)"
        );
        assert_eq!(public_pipe_sddl(Some("S-1-5-21-1)(A;;GA;;;WD")), "D:P(A;;GA;;;SY)(A;;GA;;;BA)");
        assert_eq!(worker_pipe_sddl(), "D:P(A;;GA;;;SY)");
        assert_eq!(service_binary_sddl(), "O:BAG:BAD:P(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)");
        assert_eq!(
            host_process_protection_sddl(Some("S-1-5-21-1-2-3-1001")),
            "O:BAG:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x101001;;;S-1-5-21-1-2-3-1001)"
        );
        assert_eq!(host_process_protection_sddl(Some("S-1-5-21-1)(A;;GA;;;WD")), "O:BAG:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)");
    }

    #[test]
    fn acl_mutation_policy_allows_default_windows_roots_and_rejects_user_writable_binaries() {
        // Privileged SIDs (SYSTEM, Administrators, TrustedInstaller) are always allowed.
        assert!(!ace_grants_unprivileged_mutation("S-1-5-18", 0, 0x1000_0000, false));
        assert!(!ace_grants_unprivileged_mutation("S-1-5-32-544", 0, 0x1000_0000, false));
        assert!(!ace_grants_unprivileged_mutation(
            "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
            0,
            0x1000_0000,
            false
        ));
        // INHERIT_ONLY_ACE (`IO` = 0x08), like `CREATOR OWNER:(OI)(CI)(IO)(F)` on `C:\Program Files`
        // or `Authenticated Users:(OI)(CI)(IO)(M)` on `C:\`, does not grant access on the dir itself.
        assert!(!ace_grants_unprivileged_mutation("S-1-3-0", 0x0B, 0x1000_0000, false));
        assert!(!ace_grants_unprivileged_mutation("S-1-5-11", 0x0B, 0x0013_01BF, true));
        // `C:\` and `C:\ProgramData` grant `Authenticated Users:(AD)` / `Users:(WD,AD)` (`0x6`) on
        // the higher ancestor without `FILE_DELETE_CHILD`, `DELETE`, `WRITE_DAC`, or `WRITE_OWNER`.
        assert!(!ace_grants_unprivileged_mutation("S-1-5-11", 0, 0x0000_0004, true));
        assert!(!ace_grants_unprivileged_mutation("S-1-5-32-545", 0x02, 0x0000_0016, true));
        // The same `AD`/`WD` mask on `exe` or `exe.parent()` WOULD allow replacing the binary or
        // planting a sibling DLL, so it must be rejected!
        assert!(ace_grants_unprivileged_mutation("S-1-5-11", 0, 0x0000_0004, false));
        assert!(ace_grants_unprivileged_mutation("S-1-5-32-545", 0, 0x0000_0002, false));
        // Read + execute (`0x0012_00A9`) for `BUILTIN\Users` on `C:\Program Files\Icebow` is safe.
        assert!(!ace_grants_unprivileged_mutation("S-1-5-32-545", 0, 0x0012_00A9, false));
        // User full/modify access on `%LOCALAPPDATA%` or build dirs is rejected at every depth.
        assert!(ace_grants_unprivileged_mutation("S-1-5-21-1-2-3-1001", 0, 0x0013_01BF, false));
        assert!(ace_grants_unprivileged_mutation("S-1-5-21-1-2-3-1001", 0, 0x0001_0000, true));
    }
}
