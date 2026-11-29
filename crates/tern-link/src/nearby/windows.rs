//! Bonjour as Windows gives it to a program: the system's own DNS-SD (`DnsServiceRegister`,
//! `DnsServiceBrowse`, `DnsServiceResolve`, from Windows 10 1809), answered by its DNS Client
//! service, which already speaks mDNS on the machine's networks, so nothing here shares its
//! port. Its answers come to callbacks on a thread of the system's, which hand them on to the
//! thread that waits by a number, never by a pointer into what may be gone by then.

use std::{
    ffi::c_void,
    ptr,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::DNS_REQUEST_PENDING,
    NetworkManagement::Dns::{
        DNS_QUERY_REQUEST_VERSION1, DNS_RECORDW, DNS_SERVICE_BROWSE_REQUEST, DNS_SERVICE_BROWSE_REQUEST_0,
        DNS_SERVICE_CANCEL, DNS_SERVICE_INSTANCE, DNS_SERVICE_REGISTER_REQUEST, DNS_SERVICE_RESOLVE_REQUEST,
        DNS_TYPE_PTR, DnsFree, DnsFreeRecordList, DnsServiceBrowse, DnsServiceBrowseCancel,
        DnsServiceConstructInstance, DnsServiceDeRegister, DnsServiceFreeInstance, DnsServiceRegister,
        DnsServiceResolve, DnsServiceResolveCancel,
    },
    System::SystemInformation::{ComputerNamePhysicalDnsHostname, GetComputerNameExW},
};

/// How long one host is given to say what it holds, and the system to take a record back.
const RESOLVE: Duration = Duration::from_secs(1);
const TAKEN_BACK: Duration = Duration::from_secs(2);

/// Those waiting for the system's answers, each by the number its request carries.
struct Waiting<T>(Mutex<Vec<(usize, mpsc::Sender<T>)>>);

static NEXT: AtomicUsize = AtomicUsize::new(1);
static NAMES: Waiting<String> = Waiting(Mutex::new(Vec::new()));
static SAID: Waiting<super::Said> = Waiting(Mutex::new(Vec::new()));
static DONE: Waiting<()> = Waiting(Mutex::new(Vec::new()));

impl<T> Waiting<T> {
    fn waiting(&self) -> MutexGuard<'_, Vec<(usize, mpsc::Sender<T>)>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A number for a request, and where its answers arrive.
    fn add(&self) -> (usize, mpsc::Receiver<T>) {
        let (answers, answer) = mpsc::channel();
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        self.waiting().push((number, answers));
        (number, answer)
    }

    /// Hands an answer to whoever waits under `number`, if anyone still does.
    fn tell(&self, number: usize, answer: T) {
        if let Some((_, answers)) = self.waiting().iter().find(|(waits, _)| *waits == number) {
            let _ = answers.send(answer);
        }
    }

    fn end(&self, number: usize) {
        self.waiting().retain(|(waits, _)| *waits != number);
    }
}

/// Text as Windows takes it: UTF-16, ended by a zero.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// Text as Windows gives it, if it gives any.
///
/// # Safety
///
/// `text` is null or ends in a zero, and stays as it is while this reads it.
unsafe fn narrow(text: *const u16) -> Option<String> {
    if text.is_null() {
        return None;
    }
    let mut len = 0;
    // SAFETY: as the caller promises, the text ends in a zero.
    while unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: `len` units, all read above.
    Some(String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) }))
}

/// The service's name in the network's own domain, with what goes before it.
fn named(before: &str) -> String {
    format!("{before}.{}.local", super::SERVICE)
}

unsafe extern "system" fn registered(_status: u32, context: *const c_void, _record: *const DNS_SERVICE_INSTANCE) {
    DONE.tell(context as usize, ());
}

/// A host's record on its network, for as long as this is kept.
pub(super) struct Announced {
    record: *mut DNS_SERVICE_INSTANCE,
}

// The record is the system's to read and this one's to free, once, when it is taken back.
unsafe impl Send for Announced {}

/// What the system is asked, to register `record` or to take it back, with the number its
/// answer comes under.
fn asking(record: *mut DNS_SERVICE_INSTANCE, number: usize) -> DNS_SERVICE_REGISTER_REQUEST {
    DNS_SERVICE_REGISTER_REQUEST {
        Version: DNS_QUERY_REQUEST_VERSION1,
        InterfaceIndex: 0,
        pServiceInstance: record,
        pRegisterCompletionCallback: Some(registered),
        pQueryContext: number as *mut c_void,
        hCredentials: ptr::null_mut(),
        unicastEnabled: 0,
    }
}

impl Drop for Announced {
    fn drop(&mut self) {
        let (number, done) = DONE.add();
        // SAFETY: the record this one registered, still kept.
        let asked = unsafe { DnsServiceDeRegister(&asking(self.record, number), ptr::null_mut()) };
        // The record is freed once the system has let go of it; if it never says so, it is
        // left to the process rather than freed while it may still be read.
        if asked as i32 == DNS_REQUEST_PENDING && done.recv_timeout(TAKEN_BACK).is_ok() {
            // SAFETY: made by `DnsServiceConstructInstance`, freed once.
            unsafe { DnsServiceFreeInstance(self.record) };
        }
        DONE.end(number);
    }
}

/// This machine's own name on its network, the only one the system answers for with an
/// address: its address on each network, on that network. A record that names any other host
/// is heard, and never resolves, here or on a device that looks for its address.
fn own_host() -> Option<String> {
    let mut len = 0;
    // SAFETY: asked with no room, the system only says how much it needs, ending zero and all.
    unsafe { GetComputerNameExW(ComputerNamePhysicalDnsHostname, ptr::null_mut(), &mut len) };
    let mut name = vec![0; len as usize];
    // SAFETY: `len` units of room, as the system asked for.
    if unsafe { GetComputerNameExW(ComputerNamePhysicalDnsHostname, name.as_mut_ptr(), &mut len) } == 0 {
        return None;
    }
    name.truncate(len as usize);
    Some(String::from_utf16_lossy(&name)).filter(|name| !name.is_empty())
}

pub(super) fn announce(name: &str, port: u16, said: &[(&str, String)]) -> Option<Announced> {
    let (service, host) = (wide(&named(name)), wide(&format!("{}.local", own_host()?)));
    let (keys, values): (Vec<Vec<u16>>, Vec<Vec<u16>>) =
        said.iter().map(|(key, value)| (wide(key), wide(value))).unzip();
    let (keys, values): (Vec<*const u16>, Vec<*const u16>) =
        keys.iter().zip(&values).map(|(key, value)| (key.as_ptr(), value.as_ptr())).unzip();
    // No address: the system gives its own for its own name. Devices take the host's from `at`.
    // SAFETY: every pointer is to something that outlives the call, which copies what it reads.
    let record = unsafe {
        DnsServiceConstructInstance(
            service.as_ptr(),
            host.as_ptr(),
            ptr::null(),
            ptr::null(),
            port,
            0,
            0,
            u32::try_from(keys.len()).ok()?,
            keys.as_ptr(),
            values.as_ptr(),
        )
    };
    if record.is_null() {
        return None;
    }
    let (number, done) = DONE.add();
    // SAFETY: the record was just made, and is kept until it is taken back.
    let asked = unsafe { DnsServiceRegister(&asking(record, number), ptr::null_mut()) };
    let _ = done.recv_timeout(RESOLVE);
    DONE.end(number);
    if asked as i32 != DNS_REQUEST_PENDING {
        // SAFETY: made above, never registered, freed once.
        unsafe { DnsServiceFreeInstance(record) };
        return None;
    }
    Some(Announced { record })
}

unsafe extern "system" fn browsed(status: u32, context: *const c_void, records: *const DNS_RECORDW) {
    let mut record = records;
    while status == 0 && !record.is_null() {
        // SAFETY: a list the system made for this call, read before it is freed below.
        let this = unsafe { &*record };
        if this.wType == DNS_TYPE_PTR {
            // SAFETY: a PTR record's data is a name.
            if let Some(name) = unsafe { narrow(this.Data.PTR.pNameHost) } {
                NAMES.tell(context as usize, name);
            }
        }
        record = this.pNext;
    }
    if !records.is_null() {
        // SAFETY: the list is this callback's to free, once.
        unsafe { DnsFree(records.cast(), DnsFreeRecordList) };
    }
}

unsafe extern "system" fn resolved(status: u32, context: *const c_void, record: *const DNS_SERVICE_INSTANCE) {
    if record.is_null() {
        return;
    }
    let mut said = Vec::new();
    if status == 0 {
        // SAFETY: the system's record of one service, read before it is freed below.
        let this = unsafe { &*record };
        for at in 0..this.dwPropertyCount as usize {
            if this.keys.is_null() || this.values.is_null() {
                break;
            }
            // SAFETY: `dwPropertyCount` keys and as many values, each ending in a zero.
            let pair = unsafe { (narrow(*this.keys.add(at)), narrow(*this.values.add(at))) };
            if let (Some(key), Some(value)) = pair {
                said.push((key, value));
            }
        }
    }
    SAID.tell(context as usize, said);
    // SAFETY: the record is this callback's to free, once.
    unsafe { DnsServiceFreeInstance(record) };
}

/// What one service found says of itself, asked of the system and waited for.
fn resolve(name: &str) -> Option<super::Said> {
    let mut query = wide(name);
    let (number, answer) = SAID.add();
    let request = DNS_SERVICE_RESOLVE_REQUEST {
        Version: DNS_QUERY_REQUEST_VERSION1,
        InterfaceIndex: 0,
        QueryName: query.as_mut_ptr(),
        pResolveCompletionCallback: Some(resolved),
        pQueryContext: number as *mut c_void,
    };
    let mut cancel = DNS_SERVICE_CANCEL::default();
    // SAFETY: the name outlives the request, which is cancelled below if it has not ended.
    let asked = unsafe { DnsServiceResolve(&request, &mut cancel) };
    let heard = if asked == DNS_REQUEST_PENDING {
        let heard = answer.recv_timeout(RESOLVE).ok();
        if heard.is_none() {
            // SAFETY: the request is still running.
            unsafe { DnsServiceResolveCancel(&cancel) };
        }
        heard
    } else {
        None
    };
    SAID.end(number);
    drop(query);
    heard.filter(|said| !said.is_empty())
}

/// Windows asks nobody's leave to look.
pub(super) fn look(least: Duration, longest: Duration, quiet: Duration) -> Result<Vec<super::Said>, super::NotAllowed> {
    Ok(heard(least, longest, quiet))
}

fn heard(least: Duration, longest: Duration, quiet: Duration) -> Vec<super::Said> {
    let query = wide(&format!("{}.local", super::SERVICE));
    let (number, found) = NAMES.add();
    let request = DNS_SERVICE_BROWSE_REQUEST {
        Version: DNS_QUERY_REQUEST_VERSION1,
        InterfaceIndex: 0,
        QueryName: query.as_ptr(),
        Anonymous: DNS_SERVICE_BROWSE_REQUEST_0 { pBrowseCallback: Some(browsed) },
        pQueryContext: number as *mut c_void,
    };
    let mut cancel = DNS_SERVICE_CANCEL::default();
    // SAFETY: the name outlives the request, which is cancelled below.
    if unsafe { DnsServiceBrowse(&request, &mut cancel) } != DNS_REQUEST_PENDING {
        NAMES.end(number);
        return Vec::new();
    }
    let (began, deadline) = (Instant::now(), Instant::now() + longest);
    let (mut names, mut last) = (Vec::<String>::new(), None::<Instant>);
    loop {
        let until = last.map_or(deadline, |last| (last + quiet).max(began + least).min(deadline));
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match found.recv_timeout(left) {
            Ok(name) => {
                if !names.contains(&name) {
                    names.push(name);
                }
                last = Some(Instant::now());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    // SAFETY: the request is still running.
    unsafe { DnsServiceBrowseCancel(&cancel) };
    NAMES.end(number);
    drop(query);
    names.iter().filter_map(|name| resolve(name)).collect()
}
