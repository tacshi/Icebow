//! Which programs listen on the ports of this computer.

use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Listener {
    pub(super) port: u16,
    /// The process, or 0 where the system keeps that of another user to itself.
    pub(super) process: u32,
}

/// All that listen now, or nothing where the system does not tell.
pub(super) async fn listening() -> Option<HashSet<Listener>> {
    tokio::task::spawn_blocking(system::listening).await.ok().flatten()
}

#[cfg(windows)]
mod system {
    use std::{collections::HashSet, mem::offset_of, ptr::null_mut};

    use windows_sys::Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR},
        NetworkManagement::IpHelper::{
            GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
        },
        Networking::WinSock::{AF_INET, AF_INET6},
    };

    use super::Listener;

    const WORD: usize = size_of::<u32>();

    /// Where a row of a table, which is made of words, has what is asked of it.
    struct Row {
        words: usize,
        port: usize,
        process: usize,
    }

    pub(super) fn listening() -> Option<HashSet<Listener>> {
        let v4 = Row {
            words: size_of::<MIB_TCPROW_OWNER_PID>() / WORD,
            port: offset_of!(MIB_TCPROW_OWNER_PID, dwLocalPort) / WORD,
            process: offset_of!(MIB_TCPROW_OWNER_PID, dwOwningPid) / WORD,
        };
        let v6 = Row {
            words: size_of::<MIB_TCP6ROW_OWNER_PID>() / WORD,
            port: offset_of!(MIB_TCP6ROW_OWNER_PID, dwLocalPort) / WORD,
            process: offset_of!(MIB_TCP6ROW_OWNER_PID, dwOwningPid) / WORD,
        };
        let mut all = rows(AF_INET, &v4)?;
        all.extend(rows(AF_INET6, &v6)?);
        Some(all)
    }

    fn rows(family: u16, row: &Row) -> Option<HashSet<Listener>> {
        let mut table: Vec<u32> = Vec::new();
        // More may come to listen between being told how much there is and asking for it.
        for _ in 0..4 {
            let mut size = (table.len() * WORD) as u32;
            let to = if table.is_empty() { null_mut() } else { table.as_mut_ptr().cast() };
            match unsafe { GetExtendedTcpTable(to, &mut size, 0, family.into(), TCP_TABLE_OWNER_PID_LISTENER, 0) } {
                NO_ERROR => {
                    let (count, rows) = table.split_first()?;
                    // The port is in the order of the network.
                    let told = rows.chunks_exact(row.words).take(*count as usize).map(|words| Listener {
                        port: u16::from_be(words[row.port] as u16),
                        process: words[row.process],
                    });
                    return Some(told.collect());
                }
                ERROR_INSUFFICIENT_BUFFER => table.resize(size as usize / WORD + 16 * row.words, 0),
                _ => return None,
            }
        }
        None
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::{
        collections::{HashMap, HashSet},
        fs,
    };

    use super::Listener;

    const LISTENS: &str = "0A";

    pub(super) fn listening() -> Option<HashSet<Listener>> {
        let tables: Vec<String> =
            ["/proc/net/tcp", "/proc/net/tcp6"].iter().filter_map(|table| fs::read_to_string(table).ok()).collect();
        if tables.is_empty() {
            return None;
        }
        let mut unnamed: HashMap<String, u16> =
            tables.iter().flat_map(|table| table.lines()).filter_map(socket).collect();
        let sockets = unnamed.clone();
        let mut all = HashSet::new();
        for entry in fs::read_dir("/proc").ok()?.flatten() {
            let Some(process) = entry.file_name().to_str().and_then(|name| name.parse().ok()) else { continue };
            let Ok(open) = fs::read_dir(entry.path().join("fd")) else { continue };
            for socket in open.flatten().filter_map(|file| fs::read_link(file.path()).ok()) {
                let socket = socket.to_str().and_then(|name| name.strip_prefix("socket:["));
                let Some(socket) = socket.and_then(|name| name.strip_suffix(']')) else { continue };
                if let Some(port) = sockets.get(socket) {
                    all.insert(Listener { port: *port, process });
                    unnamed.remove(socket);
                }
            }
        }
        all.extend(unnamed.into_values().map(|port| Listener { port, process: 0 }));
        Some(all)
    }

    /// The inode and the port of the socket in `row`, if that listens.
    fn socket(row: &str) -> Option<(String, u16)> {
        let parts: Vec<&str> = row.split_whitespace().collect();
        let (_, port) = parts.get(1)?.rsplit_once(':')?;
        let listens = parts.get(3) == Some(&LISTENS);
        listens.then(|| Some((parts.get(9)?.to_string(), u16::from_str_radix(port, 16).ok()?)))?
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::{
        collections::HashSet,
        process::{Command, Stdio},
    };

    use super::Listener;

    /// macOS has no other interface for this that is meant for use. It names only this user's.
    pub(super) fn listening() -> Option<HashSet<Listener>> {
        let mut asked = Command::new("/usr/sbin/lsof");
        asked.args(["-nP", "-iTCP", "-sTCP:LISTEN", "-Fpn"]).stdin(Stdio::null()).stderr(Stdio::null());
        let told = String::from_utf8_lossy(&asked.output().ok()?.stdout).into_owned();
        let (mut all, mut process) = (HashSet::new(), 0);
        for line in told.lines() {
            if let Some(id) = line.strip_prefix('p') {
                process = id.parse().ok()?;
            } else if let Some((_, port)) = line.strip_prefix('n').and_then(|name| name.rsplit_once(':')) {
                all.extend(port.parse().ok().map(|port| Listener { port, process }));
            }
        }
        Some(all)
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod system {
    use std::collections::HashSet;

    use super::Listener;

    pub(super) fn listening() -> Option<HashSet<Listener>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    #[tokio::test]
    async fn who_listens_on_a_port_is_told_until_they_stop() {
        let sockets = ["127.0.0.1:0", "[::1]:0"].map(|at| TcpListener::bind(at).unwrap());
        let process = std::process::id();
        let own = sockets.each_ref().map(|socket| Listener { port: socket.local_addr().unwrap().port(), process });
        let all = listening().await.unwrap();
        assert!(own.iter().all(|listener| all.contains(listener)), "{own:?} {all:?}");
        drop(sockets);
        let left = listening().await.unwrap();
        assert!(!own.iter().any(|listener| left.contains(listener)), "{own:?} {left:?}");
    }
}
