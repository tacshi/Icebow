//! What `libicebow_tsnet` has to offer, which is the built-in node of a phone. `build.rs` links it and sets
//! `cfg(icebow_tsnet_ffi)` where it is there at build time. Nothing here waits without holding its thread.

#[cfg(not(icebow_tsnet_ffi))]
pub(super) use absent::*;
#[cfg(icebow_tsnet_ffi)]
pub(super) use linked::*;

#[cfg(icebow_tsnet_ffi)]
mod linked {
    use std::{
        ffi::{CStr, CString, c_char, c_int, c_void},
        os::fd::{IntoRawFd, OwnedFd},
        ptr::null_mut,
        sync::OnceLock,
    };

    use anyhow::{Result, bail};

    unsafe extern "C" {
        fn icebow_tsnet_set_status_callback(
            cb: unsafe extern "C" fn(status_json: *const c_char, ctx: *mut c_void),
            ctx: *mut c_void,
        ) -> c_int;
        fn icebow_tsnet_start(config_json: *const c_char, err_out: *mut *mut c_char) -> c_int;
        fn icebow_tsnet_stop() -> c_int;
        fn icebow_tsnet_logout(err_out: *mut *mut c_char) -> c_int;
        fn icebow_tsnet_dial_fd(
            addr: *const c_char,
            client_fd: c_int,
            timeout_ms: c_int,
            err_out: *mut *mut c_char,
        ) -> c_int;
        fn icebow_tsnet_network_change() -> c_int;
        fn icebow_tsnet_free_string(s: *mut c_char);
    }

    pub(in super::super) const LINKED: bool = true;

    /// Takes over `text`, which the library made.
    fn taken(text: *mut c_char) -> Option<Vec<u8>> {
        if text.is_null() {
            return None;
        }
        // SAFETY: the library gives text that ends with a zero, and leaves it to us to free.
        unsafe {
            let bytes = CStr::from_ptr(text).to_bytes().to_vec();
            icebow_tsnet_free_string(text);
            Some(bytes)
        }
    }

    /// Calls something that gives 0, or else says why not.
    fn done(call: impl FnOnce(*mut *mut c_char) -> c_int) -> Result<()> {
        let mut why = null_mut();
        if call(&mut why) == 0 {
            return Ok(());
        }
        match taken(why) {
            Some(why) => bail!("{}", String::from_utf8_lossy(&why)),
            None => bail!("unknown embedded Tailscale error"),
        }
    }

    /// Has `tell`, the same each time, hear how the node is, now and each time that changes. The node tells
    /// of one change after the other, and so nothing else may ask it: what that gives could be older.
    pub(in super::super) fn watch(tell: fn(&[u8])) {
        static TELL: OnceLock<fn(&[u8])> = OnceLock::new();

        unsafe extern "C" fn heard(status: *const c_char, _ctx: *mut c_void) {
            if !status.is_null()
                && let Some(tell) = TELL.get()
            {
                // SAFETY: it is text that ends with a zero, which stays for as long as this call.
                let status = unsafe { CStr::from_ptr(status) }.to_bytes();
                let _ = std::panic::catch_unwind(|| tell(status));
            }
        }

        TELL.get_or_init(|| tell);
        // SAFETY: `heard` is there for as long as the program.
        unsafe { icebow_tsnet_set_status_callback(heard, null_mut()) };
    }

    pub(in super::super) fn start(config: &str) -> Result<()> {
        let config = CString::new(config)?;
        // SAFETY: the library copies what it is given before it returns. So below.
        done(|why| unsafe { icebow_tsnet_start(config.as_ptr(), why) })
    }

    pub(in super::super) fn stop() {
        // SAFETY: it may be called at any time. So below.
        unsafe { icebow_tsnet_stop() };
    }

    pub(in super::super) fn logout() -> Result<()> {
        done(|why| unsafe { icebow_tsnet_logout(why) })
    }

    pub(in super::super) fn network_change() {
        unsafe { icebow_tsnet_network_change() };
    }

    /// Has the node carry all between `addr` and the other end of `socket`, which is the node's from now on.
    pub(in super::super) fn dial(addr: &str, socket: OwnedFd) -> Result<()> {
        const DIALS_MS: c_int = 15_000;
        let addr = CString::new(addr)?;
        done(|why| unsafe { icebow_tsnet_dial_fd(addr.as_ptr(), socket.into_raw_fd(), DIALS_MS, why) })
    }
}

#[cfg(not(icebow_tsnet_ffi))]
mod absent {
    use std::os::fd::OwnedFd;

    use anyhow::{Result, bail};

    pub(in super::super) const LINKED: bool = false;

    pub(in super::super) fn watch(_tell: fn(&[u8])) {}

    pub(in super::super) fn start(_config: &str) -> Result<()> {
        bail!("Built-in Tailscale is not bundled in this mobile build.")
    }

    pub(in super::super) fn stop() {}

    pub(in super::super) fn logout() -> Result<()> {
        Ok(())
    }

    pub(in super::super) fn network_change() {}

    pub(in super::super) fn dial(_addr: &str, _socket: OwnedFd) -> Result<()> {
        bail!("built-in Tailscale FFI library is not linked into this mobile build")
    }
}
