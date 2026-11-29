//! Bonjour as Apple's systems give it to an app: `dns_sd`, in the system library. The system's
//! own daemon speaks on the network, so an iPhone app needs only to say which kind of service
//! it looks for (`NSBonjourServices`), and the person's leave to use the local network.

use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    ptr,
    time::{Duration, Instant},
};

type ServiceRef = *mut c_void;
type Flags = u32;
type Error = i32;

/// A service that is there, as opposed to one that went.
const ADD: Flags = 0x2;
/// What the daemon answers a look the person did not allow (`kDNSServiceErr_PolicyDenied`).
const NOT_ALLOWED: Error = -65570;
/// How long one host is given to say what it holds. A record the system keeps of a host that
/// went without saying so answers nothing.
const RESOLVE: Duration = Duration::from_millis(600);

type BrowseReply =
    extern "C" fn(ServiceRef, Flags, u32, Error, *const c_char, *const c_char, *const c_char, *mut c_void);
type ResolveReply =
    extern "C" fn(ServiceRef, Flags, u32, Error, *const c_char, *const c_char, u16, u16, *const u8, *mut c_void);

unsafe extern "C" {
    fn DNSServiceRegister(
        service: *mut ServiceRef,
        flags: Flags,
        interface: u32,
        name: *const c_char,
        kind: *const c_char,
        domain: *const c_char,
        host: *const c_char,
        port: u16,
        said_len: u16,
        said: *const c_void,
        reply: *const c_void,
        context: *mut c_void,
    ) -> Error;
    fn DNSServiceBrowse(
        service: *mut ServiceRef,
        flags: Flags,
        interface: u32,
        kind: *const c_char,
        domain: *const c_char,
        reply: BrowseReply,
        context: *mut c_void,
    ) -> Error;
    fn DNSServiceResolve(
        service: *mut ServiceRef,
        flags: Flags,
        interface: u32,
        name: *const c_char,
        kind: *const c_char,
        domain: *const c_char,
        reply: ResolveReply,
        context: *mut c_void,
    ) -> Error;
    fn DNSServiceRefSockFD(service: ServiceRef) -> c_int;
    fn DNSServiceProcessResult(service: ServiceRef) -> Error;
    fn DNSServiceRefDeallocate(service: ServiceRef);
}

/// One request to the system's daemon, ended when this is dropped.
struct Asked(ServiceRef);

// The request is only used by whoever holds it, one at a time.
unsafe impl Send for Asked {}

impl Drop for Asked {
    fn drop(&mut self) {
        // SAFETY: the reference came from the daemon and is given back once.
        unsafe { DNSServiceRefDeallocate(self.0) }
    }
}

/// Hands the daemon's answers to `asked` to their callbacks as they come, until `until` says
/// when to stop, which it says again after each answer.
fn answers(asked: &[Asked], mut until: impl FnMut() -> Instant) {
    // SAFETY: each reference is live for as long as `asked`.
    let mut waiting: Vec<libc::pollfd> = asked
        .iter()
        .map(|asked| libc::pollfd { fd: unsafe { DNSServiceRefSockFD(asked.0) }, events: libc::POLLIN, revents: 0 })
        .filter(|waiting| waiting.fd >= 0)
        .collect();
    loop {
        let left = until().saturating_duration_since(Instant::now());
        if left.is_zero() || waiting.is_empty() {
            return;
        }
        let wait = c_int::try_from(left.as_millis().max(1)).unwrap_or(c_int::MAX);
        // SAFETY: descriptors owned by the live requests.
        match unsafe { libc::poll(waiting.as_mut_ptr(), waiting.len() as libc::nfds_t, wait) } {
            // A signal came first: one of the app's own processes ended, say.
            -1 if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted => continue,
            ready if ready <= 0 => return,
            _ => {}
        }
        for ready in waiting.iter_mut().filter(|waiting| waiting.revents & libc::POLLIN != 0) {
            ready.revents = 0;
            let Some(asked) = asked.iter().find(|asked| unsafe { DNSServiceRefSockFD(asked.0) } == ready.fd) else {
                continue;
            };
            // SAFETY: as above; the callbacks it calls run here, on this thread. A request the
            // daemon gave up on answers no more.
            if unsafe { DNSServiceProcessResult(asked.0) } != 0 {
                ready.fd = -1;
            }
        }
        waiting.retain(|waiting| waiting.fd >= 0);
    }
}

/// A host's record on its network, for as long as this is kept.
pub(super) struct Announced(#[allow(dead_code)] Asked);

/// What a service says of itself, as Bonjour writes it: each `key=value` after its length.
fn written(said: &[(&str, String)]) -> Vec<u8> {
    let mut record = Vec::new();
    for (key, value) in said {
        let entry = format!("{key}={value}");
        let entry = &entry.as_bytes()[..entry.len().min(255)];
        record.push(entry.len() as u8);
        record.extend_from_slice(entry);
    }
    record
}

fn read(mut record: &[u8]) -> Vec<(String, String)> {
    let mut said = Vec::new();
    while let Some((&len, rest)) = record.split_first() {
        let (entry, after) = rest.split_at(usize::from(len).min(rest.len()));
        if let Some((key, value)) = std::str::from_utf8(entry).ok().and_then(|entry| entry.split_once('=')) {
            said.push((key.to_owned(), value.to_owned()));
        }
        record = after;
    }
    said
}

pub(super) fn announce(name: &str, port: u16, said: &[(&str, String)]) -> Option<Announced> {
    let (name, kind) = (CString::new(name).ok()?, CString::new(super::SERVICE).ok()?);
    let record = written(said);
    let mut service = ptr::null_mut();
    // SAFETY: every pointer is to something that outlives the call; no reply is asked for.
    let error = unsafe {
        DNSServiceRegister(
            &mut service,
            0,
            0,
            name.as_ptr(),
            kind.as_ptr(),
            ptr::null(),
            ptr::null(),
            port.to_be(),
            u16::try_from(record.len()).ok()?,
            record.as_ptr().cast(),
            ptr::null(),
            ptr::null_mut(),
        )
    };
    (error == 0).then(|| Announced(Asked(service)))
}

/// A service heard on the network, by what it is to be asked by.
struct Found {
    interface: u32,
    name: CString,
    kind: CString,
    domain: CString,
}

#[derive(Default)]
struct Browsing {
    found: Vec<Found>,
    last: Option<Instant>,
    refused: bool,
}

extern "C" fn browsed(
    _service: ServiceRef,
    flags: Flags,
    interface: u32,
    error: Error,
    name: *const c_char,
    kind: *const c_char,
    domain: *const c_char,
    context: *mut c_void,
) {
    // SAFETY: the context is the `Browsing` that `look` keeps on its stack while it asks.
    let browsing = unsafe { &mut *context.cast::<Browsing>() };
    if error == NOT_ALLOWED {
        browsing.refused = true;
    }
    if error != 0 || flags & ADD == 0 || name.is_null() || kind.is_null() || domain.is_null() {
        return;
    }
    // SAFETY: the strings are the daemon's, good for this call.
    let owned = unsafe {
        let owned = |text: *const c_char| CStr::from_ptr(text).to_owned();
        (owned(name), owned(kind), owned(domain))
    };
    let (name, kind, domain) = owned;
    if !browsing.found.iter().any(|found| found.name == name) {
        browsing.found.push(Found { interface, name, kind, domain });
    }
    browsing.last = Some(Instant::now());
}

extern "C" fn resolved(
    _service: ServiceRef,
    _flags: Flags,
    _interface: u32,
    error: Error,
    _full: *const c_char,
    _host: *const c_char,
    _port: u16,
    said_len: u16,
    said: *const u8,
    context: *mut c_void,
) {
    if error != 0 || said.is_null() {
        return;
    }
    // SAFETY: the context is one of the answers `say` keeps while it asks, and the record is
    // the daemon's, `said_len` long, good for this call.
    unsafe {
        let record = std::slice::from_raw_parts(said, usize::from(said_len));
        *context.cast::<Option<super::Said>>() = Some(read(record));
    }
}

/// What each service found says of itself, asked of the daemon all at once: a record the
/// daemon kept of a host that went answers nothing, and keeps the others waiting no longer.
fn say(found: &[Found]) -> Vec<super::Said> {
    let mut said: Box<[Option<super::Said>]> = found.iter().map(|_| None).collect();
    let answer = said.as_mut_ptr();
    let mut asked = Vec::new();
    for (at, found) in found.iter().enumerate() {
        let mut service = ptr::null_mut();
        // SAFETY: the strings outlive the request, and `said`, which is not moved while it is
        // asked, outlives every answer to it.
        let error = unsafe {
            DNSServiceResolve(
                &mut service,
                0,
                found.interface,
                found.name.as_ptr(),
                found.kind.as_ptr(),
                found.domain.as_ptr(),
                resolved,
                answer.add(at).cast(),
            )
        };
        if error == 0 {
            asked.push(Asked(service));
        }
    }
    let until = Instant::now() + RESOLVE;
    let count = found.len();
    // SAFETY: read between answers, on this thread, where the callbacks write them.
    let all = || (0..count).all(|at| unsafe { (*answer.add(at)).is_some() });
    answers(&asked, || if all() { Instant::now() } else { until });
    drop(asked);
    said.into_vec().into_iter().flatten().collect()
}

pub(super) fn look(
    least: Duration,
    longest: Duration,
    quiet: Duration,
) -> Result<Vec<Vec<(String, String)>>, super::NotAllowed> {
    let Ok(kind) = CString::new(super::SERVICE) else { return Ok(Vec::new()) };
    let mut browsing = Browsing::default();
    let mut service = ptr::null_mut();
    // SAFETY: `kind` outlives the call, and `browsing` outlives every answer to the request.
    let error = unsafe {
        DNSServiceBrowse(&mut service, 0, 0, kind.as_ptr(), ptr::null(), browsed, (&raw mut browsing).cast())
    };
    if error == NOT_ALLOWED {
        return Err(super::NotAllowed);
    }
    if error != 0 {
        return Ok(Vec::new());
    }
    let asked = Asked(service);
    let (started, deadline) = (Instant::now(), Instant::now() + longest);
    let heard = &raw const browsing;
    // SAFETY: read between answers, on this thread, where the callback writes it. A look the
    // person did not allow ends at once.
    answers(std::slice::from_ref(&asked), || match unsafe { ((*heard).last, (*heard).refused) } {
        (_, true) => Instant::now(),
        (Some(last), false) => (last + quiet).max(started + least).min(deadline),
        (None, false) => deadline,
    });
    drop(asked);
    if browsing.refused && browsing.found.is_empty() {
        return Err(super::NotAllowed);
    }
    Ok(say(&browsing.found))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_service_says_reads_back() {
        let said = [("id", "abc".to_owned()), ("at", "127.0.0.1:4433,192.168.1.2:4433".to_owned())];
        let record = written(&said);
        assert_eq!(record[0] as usize, "id=abc".len());
        let read = read(&record);
        assert_eq!(read, said.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect::<Vec<_>>());
        // A record cut short, or with an entry that says nothing, reads what it can.
        assert_eq!(super::read(&[9, b'a', b'=']), vec![("a".to_owned(), String::new())]);
        assert!(super::read(&[3, b'x', b'y', b'z']).is_empty());
    }
}
