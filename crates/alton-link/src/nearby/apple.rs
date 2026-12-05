use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    ptr,
    time::{Duration, Instant},
};

type ServiceRef = *mut c_void;
type Flags = u32;
type Error = i32;

const ADD: Flags = 0x2;
const NOT_ALLOWED: Error = -65570;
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

struct Asked(ServiceRef);

unsafe impl Send for Asked {}

impl Drop for Asked {
    fn drop(&mut self) {
        unsafe { DNSServiceRefDeallocate(self.0) }
    }
}

fn answers(asked: &[Asked], mut until: impl FnMut() -> Instant) {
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
        match unsafe { libc::poll(waiting.as_mut_ptr(), waiting.len() as libc::nfds_t, wait) } {
            -1 if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted => continue,
            ready if ready <= 0 => return,
            _ => {}
        }
        for ready in waiting.iter_mut() {
            let revents = std::mem::replace(&mut ready.revents, 0);
            if revents == 0 {
                continue;
            }
            if revents & (libc::POLLERR | libc::POLLNVAL) != 0
                || (revents & libc::POLLHUP != 0 && revents & libc::POLLIN == 0)
            {
                ready.fd = -1;
                continue;
            }
            if revents & libc::POLLIN == 0 {
                continue;
            }
            let Some(asked) = asked.iter().find(|asked| unsafe { DNSServiceRefSockFD(asked.0) } == ready.fd) else {
                continue;
            };
            if unsafe { DNSServiceProcessResult(asked.0) } != 0 {
                ready.fd = -1;
            }
        }
        waiting.retain(|waiting| waiting.fd >= 0);
    }
}

pub(super) struct Announced(#[allow(dead_code)] Asked);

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
    let browsing = unsafe { &mut *context.cast::<Browsing>() };
    if error == NOT_ALLOWED {
        browsing.refused = true;
    }
    if error != 0 || flags & ADD == 0 || name.is_null() || kind.is_null() || domain.is_null() {
        return;
    }
    let owned = unsafe {
        let owned = |text: *const c_char| CStr::from_ptr(text).to_owned();
        (owned(name), owned(kind), owned(domain))
    };
    let (name, kind, domain) = owned;
    if !browsing.found.iter().any(|found| found.interface == interface && found.name == name) {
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
    unsafe {
        let record = std::slice::from_raw_parts(said, usize::from(said_len));
        *context.cast::<Option<super::Said>>() = Some(read(record));
    }
}

fn say(found: &[Found]) -> Vec<super::Said> {
    let mut said: Box<[Option<super::Said>]> = found.iter().map(|_| None).collect();
    let answer = said.as_mut_ptr();
    let mut asked = Vec::new();
    for (at, found) in found.iter().enumerate() {
        let mut service = ptr::null_mut();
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
    let browsing = std::cell::UnsafeCell::new(Browsing::default());
    let mut service = ptr::null_mut();
    let error =
        unsafe { DNSServiceBrowse(&mut service, 0, 0, kind.as_ptr(), ptr::null(), browsed, browsing.get().cast()) };
    if error == NOT_ALLOWED {
        return Err(super::NotAllowed);
    }
    if error != 0 {
        return Ok(Vec::new());
    }
    let asked = Asked(service);
    let (started, deadline) = (Instant::now(), Instant::now() + longest);
    answers(std::slice::from_ref(&asked), || match unsafe { ((*browsing.get()).last, (*browsing.get()).refused) } {
        (_, true) => Instant::now(),
        (Some(last), false) => (last + quiet).max(started + least).min(deadline),
        (None, false) => deadline,
    });
    drop(asked);
    let browsing = browsing.into_inner();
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
        assert_eq!(super::read(&[9, b'a', b'=']), vec![("a".to_owned(), String::new())]);
        assert!(super::read(&[3, b'x', b'y', b'z']).is_empty());
    }
}
