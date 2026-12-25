//! Moving and removing a plugin's folder just after its program was stopped. Windows lets go of a
//! stopped program's files and working folder a moment later, and a virus scanner may hold them for
//! another moment, so both are tried again for a short while before they count as failed.

use std::io;
use std::path::Path;
use std::time::Duration;

const TRIES: u32 = 12;
const FIRST_WAIT: Duration = Duration::from_millis(10);
const LONGEST_WAIT: Duration = Duration::from_millis(400);

/// Moves `from` to `to`.
pub(in crate::host::plugins) async fn move_folder(from: &Path, to: &Path) -> io::Result<()> {
    patiently(|| std::fs::rename(from, to)).await
}

/// Removes `dir` and all in it. A folder that isn't there counts as removed.
pub(in crate::host::plugins) async fn remove_folder(dir: &Path) -> io::Result<()> {
    patiently(|| match std::fs::remove_dir_all(dir) {
        Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(()),
        done => done,
    })
    .await
}

async fn patiently(mut attempt: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let mut wait = FIRST_WAIT;
    for _ in 1..TRIES {
        match attempt() {
            Err(why) if still_held(&why) => tokio::time::sleep(wait).await,
            done => return done,
        }
        wait = (wait * 2).min(LONGEST_WAIT);
    }
    attempt()
}

/// Whether another program holding the folder explains `why`, which passes by itself.
fn still_held(why: &io::Error) -> bool {
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    cfg!(windows)
        && (matches!(why.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::DirectoryNotEmpty)
            || matches!(why.raw_os_error(), Some(SHARING_VIOLATION | LOCK_VIOLATION)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("icebow-folders-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn a_missing_folder_counts_as_removed_but_cannot_be_moved() {
        let tmp = scratch("missing");
        let missing = tmp.join("missing");
        remove_folder(&missing).await.unwrap();
        assert_eq!(move_folder(&missing, &tmp.join("to")).await.unwrap_err().kind(), io::ErrorKind::NotFound);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn waits_for_a_file_that_is_let_go_a_moment_later() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = scratch("held");
        let hold = |dir: &Path| {
            std::fs::create_dir_all(dir).unwrap();
            let held = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .share_mode(0)
                .open(dir.join("held"))
                .unwrap();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(80)).await;
                drop(held);
            });
        };
        let (from, to) = (tmp.join("from"), tmp.join("to"));
        hold(&from);
        move_folder(&from, &to).await.unwrap();
        hold(&to);
        remove_folder(&to).await.unwrap();
        assert!(!from.exists() && !to.exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
