//! Everything a process started, and everything that started in turn, kept track of as it happens:
//! once a process has ended, macOS no longer tells what it had started.

use std::{
    collections::{HashMap, HashSet},
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    ptr::null,
    sync::{Arc, Mutex, MutexGuard},
};

use super::Process;

/// Follows a process and all it starts until dropped.
pub(crate) struct Lineage {
    queue: Arc<OwnedFd>,
    known: Arc<Mutex<Known>>,
}

#[derive(Default)]
struct Known {
    /// When each one running started, by its id.
    running: HashMap<i32, u64>,
    /// The process groups they were in: one that came and went too fast to be seen leaves what it
    /// started in the group it was in.
    groups: HashSet<i32>,
}

impl Lineage {
    pub(crate) fn of(root: &Process) -> Option<Self> {
        let queue = unsafe { libc::kqueue() };
        if queue < 0 {
            return None;
        }
        let queue = Arc::new(unsafe { OwnedFd::from_raw_fd(queue) });
        change(&queue, event(0, libc::EVFILT_USER, libc::EV_ADD | libc::EV_CLEAR, 0)).ok()?;
        let known = Arc::new(Mutex::new(Known::default()));
        follow_from(&queue, &mut lock(&known), root.id);
        let (events, knows) = (Arc::clone(&queue), Arc::clone(&known));
        std::thread::Builder::new().name("lineage".to_owned()).spawn(move || listen(&events, &knows)).ok()?;
        Some(Self { queue, known })
    }

    /// Which of `all` are followed, by id.
    pub(crate) fn among(&self, all: &[Process]) -> HashSet<i32> {
        let known = lock(&self.known);
        let followed = |process: &&Process| {
            known.groups.contains(&process.group) || known.running.get(&process.id) == Some(&process.started)
        };
        all.iter().filter(followed).map(|process| process.id).collect()
    }
}

impl Drop for Lineage {
    fn drop(&mut self) {
        let _ = change(&self.queue, event(0, libc::EVFILT_USER, 0, libc::NOTE_TRIGGER));
    }
}

fn lock(known: &Mutex<Known>) -> MutexGuard<'_, Known> {
    known.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn event(ident: usize, filter: i16, flags: u16, fflags: u32) -> libc::kevent {
    libc::kevent { ident, filter, flags, fflags, data: 0, udata: std::ptr::null_mut() }
}

/// Changes what `queue` listens for.
fn change(queue: &OwnedFd, wanted: libc::kevent) -> io::Result<()> {
    let done = unsafe { libc::kevent(queue.as_raw_fd(), &wanted, 1, std::ptr::null_mut(), 0, null()) };
    if done < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// Starts following the process `id` and what it had started before.
fn follow_from(queue: &OwnedFd, known: &mut Known, id: i32) {
    let mut waiting = vec![id];
    while let Some(id) = waiting.pop() {
        let Some(process) = Process::of(id) else { continue };
        known.groups.insert(process.group);
        let events = libc::NOTE_FORK | libc::NOTE_EXEC | libc::NOTE_EXIT;
        let Ok(ident) = usize::try_from(id) else { continue };
        if change(queue, event(ident, libc::EVFILT_PROC, libc::EV_ADD | libc::EV_CLEAR, events)).is_err() {
            continue;
        }
        known.running.insert(id, process.started);
        waiting.extend(process.children().into_iter().filter(|child| !known.running.contains_key(child)));
    }
}

fn listen(queue: &OwnedFd, known: &Mutex<Known>) {
    let mut heard = [event(0, 0, 0, 0); 64];
    loop {
        let count = unsafe { libc::kevent(queue.as_raw_fd(), null(), 0, heard.as_mut_ptr(), 64, null()) };
        let Ok(count) = usize::try_from(count) else {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return;
        };
        let mut known = lock(known);
        for event in &heard[..count] {
            if event.filter == libc::EVFILT_USER {
                return;
            }
            let Ok(id) = i32::try_from(event.ident) else { continue };
            if event.fflags & libc::NOTE_EXIT != 0 {
                known.running.remove(&id);
                // A group's id may go to another once its last process is gone.
                known.groups.retain(|group| {
                    let asked = unsafe { libc::kill(-group, 0) };
                    asked == 0 || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
                });
            } else {
                // Also what it started, and the group it may have moved to.
                follow_from(queue, &mut known, id);
            }
        }
    }
}
