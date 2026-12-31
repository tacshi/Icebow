//! A process that already runs on this computer, known until it ends: a later one given the same id
//! is never taken for it.

pub(crate) use system::Running;

#[cfg(unix)]
mod system {
    use crate::machine::processes::Process;

    pub(crate) struct Running(Process);

    impl Running {
        pub(crate) fn of(id: u32) -> Option<Self> {
            let process = Process::of(i32::try_from(id).ok()?)?;
            process.is_running().then_some(Self(process))
        }

        /// The name of the program it runs, when the system tells.
        pub(crate) fn program(&self) -> Option<String> {
            Some(self.0.launch()?.program.file_name()?.to_string_lossy().into_owned())
        }

        pub(crate) fn has_ended(&self) -> bool {
            !self.0.is_running()
        }
    }
}

#[cfg(windows)]
mod system {
    use std::path::Path;

    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_TIMEOUT},
        System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
            WaitForSingleObject,
        },
    };

    /// Windows gives the id to no other process while this is open.
    pub(crate) struct Running(HANDLE);

    // A process handle is good in every thread.
    unsafe impl Send for Running {}
    unsafe impl Sync for Running {}

    impl Running {
        pub(crate) fn of(id: u32) -> Option<Self> {
            let opened = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, id) };
            let process = (!opened.is_null()).then_some(Self(opened))?;
            (!process.has_ended()).then_some(process)
        }

        /// The name of the program it runs, when the system tells.
        pub(crate) fn program(&self) -> Option<String> {
            let mut path = [0_u16; 1024];
            let mut length = path.len() as u32;
            let told = unsafe { QueryFullProcessImageNameW(self.0, 0, path.as_mut_ptr(), &mut length) };
            let path = String::from_utf16_lossy(path.get(..length as usize).filter(|_| told != 0)?);
            Some(Path::new(&path).file_name()?.to_string_lossy().into_owned())
        }

        pub(crate) fn has_ended(&self) -> bool {
            unsafe { WaitForSingleObject(self.0, 0) != WAIT_TIMEOUT }
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    use super::*;

    #[test]
    fn a_process_runs_until_it_ends_and_is_not_found_after() {
        let own = Running::of(std::process::id()).unwrap();
        assert!(!own.has_ended());
        let program = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(own.program(), Some(program));

        // It waits for its input to end.
        let mut child = Command::new(if cfg!(windows) { "more" } else { "cat" })
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let id = child.id();
        let process = Running::of(id).unwrap();
        assert!(!process.has_ended());
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(process.has_ended());
        drop((process, child));
        assert!(Running::of(id).is_none());
    }
}
