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

const RESOLVE: Duration = Duration::from_secs(1);
const TAKEN_BACK: Duration = Duration::from_secs(2);

struct Waiting<T>(Mutex<Vec<(usize, mpsc::Sender<T>)>>);

static NEXT: AtomicUsize = AtomicUsize::new(1);
static NAMES: Waiting<String> = Waiting(Mutex::new(Vec::new()));
static SAID: Waiting<super::Said> = Waiting(Mutex::new(Vec::new()));
static DONE: Waiting<u32> = Waiting(Mutex::new(Vec::new()));

impl<T> Waiting<T> {
    fn waiting(&self) -> MutexGuard<'_, Vec<(usize, mpsc::Sender<T>)>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn add(&self) -> (usize, mpsc::Receiver<T>) {
        let (answers, answer) = mpsc::channel();
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        self.waiting().push((number, answers));
        (number, answer)
    }

    fn tell(&self, number: usize, answer: T) {
        if let Some((_, answers)) = self.waiting().iter().find(|(waits, _)| *waits == number) {
            let _ = answers.send(answer);
        }
    }

    fn end(&self, number: usize) {
        self.waiting().retain(|(waits, _)| *waits != number);
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

unsafe fn narrow(text: *const u16) -> Option<String> {
    if text.is_null() {
        return None;
    }
    let mut len = 0;
    while unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    Some(String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) }))
}

fn named(before: &str) -> String {
    format!("{before}.{}.local", super::SERVICE)
}

unsafe extern "system" fn registered(status: u32, context: *const c_void, _record: *const DNS_SERVICE_INSTANCE) {
    DONE.tell(context as usize, status);
}

pub(super) struct Announced {
    record: *mut DNS_SERVICE_INSTANCE,
}

unsafe impl Send for Announced {}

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
        let asked = unsafe { DnsServiceDeRegister(&asking(self.record, number), ptr::null_mut()) };
        if asked as i32 != DNS_REQUEST_PENDING || done.recv_timeout(TAKEN_BACK).is_ok() {
            unsafe { DnsServiceFreeInstance(self.record) };
        }
        DONE.end(number);
    }
}

fn own_host() -> Option<String> {
    let mut len = 0;
    unsafe { GetComputerNameExW(ComputerNamePhysicalDnsHostname, ptr::null_mut(), &mut len) };
    let mut name = vec![0; len as usize];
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
    let asked = unsafe { DnsServiceRegister(&asking(record, number), ptr::null_mut()) };
    if asked as i32 != DNS_REQUEST_PENDING {
        DONE.end(number);
        unsafe { DnsServiceFreeInstance(record) };
        return None;
    }
    let result = done.recv_timeout(RESOLVE);
    DONE.end(number);
    match result {
        Ok(0) => Some(Announced { record }),
        Ok(_) => {
            unsafe { DnsServiceFreeInstance(record) };
            None
        }
        Err(_) => None,
    }
}

unsafe extern "system" fn browsed(status: u32, context: *const c_void, records: *const DNS_RECORDW) {
    let mut record = records;
    while status == 0 && !record.is_null() {
        let this = unsafe { &*record };
        if this.wType == DNS_TYPE_PTR
            && let Some(name) = unsafe { narrow(this.Data.PTR.pNameHost) }
        {
            NAMES.tell(context as usize, name);
        }
        record = this.pNext;
    }
    if !records.is_null() {
        unsafe { DnsFree(records.cast(), DnsFreeRecordList) };
    }
}

unsafe extern "system" fn resolved(status: u32, context: *const c_void, record: *const DNS_SERVICE_INSTANCE) {
    if record.is_null() {
        return;
    }
    let mut said = Vec::new();
    if status == 0 {
        let this = unsafe { &*record };
        for at in 0..this.dwPropertyCount as usize {
            if this.keys.is_null() || this.values.is_null() {
                break;
            }
            let pair = unsafe { (narrow(*this.keys.add(at)), narrow(*this.values.add(at))) };
            if let (Some(key), Some(value)) = pair {
                said.push((key, value));
            }
        }
    }
    SAID.tell(context as usize, said);
    unsafe { DnsServiceFreeInstance(record) };
}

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
    let asked = unsafe { DnsServiceResolve(&request, &mut cancel) };
    let heard = if asked == DNS_REQUEST_PENDING {
        let heard = answer.recv_timeout(RESOLVE).ok();
        if heard.is_none() {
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
    unsafe { DnsServiceBrowseCancel(&cancel) };
    NAMES.end(number);
    drop(query);
    names.iter().filter_map(|name| resolve(name)).collect()
}
