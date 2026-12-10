use std::{
    cell::UnsafeCell,
    ffi::c_void,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{DNS_REQUEST_PENDING, ERROR_CANCELLED},
    NetworkManagement::Dns::{
        DNS_QUERY_REQUEST_VERSION1, DNS_RECORDW, DNS_SERVICE_BROWSE_REQUEST, DNS_SERVICE_BROWSE_REQUEST_0,
        DNS_SERVICE_CANCEL, DNS_SERVICE_INSTANCE, DNS_SERVICE_REGISTER_REQUEST, DNS_SERVICE_RESOLVE_REQUEST,
        DNS_TYPE_PTR, DnsFree, DnsFreeRecordList, DnsServiceBrowse, DnsServiceBrowseCancel,
        DnsServiceConstructInstance, DnsServiceDeRegister, DnsServiceFreeInstance, DnsServiceRegister,
        DnsServiceRegisterCancel, DnsServiceResolve, DnsServiceResolveCancel,
    },
    System::SystemInformation::{ComputerNamePhysicalDnsHostname, GetComputerNameExW},
};

const RESOLVE: Duration = Duration::from_secs(1);
const TAKEN_BACK: Duration = Duration::from_secs(2);

/// A NUL-terminated UTF-16 string, as the Win32 DNS-SD calls take one.
type Wide = Box<[u16]>;

fn wide(text: &str) -> Wide {
    text.encode_utf16().chain(Some(0)).collect::<Vec<u16>>().into_boxed_slice()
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

const REG_PENDING: u8 = 0;
const REG_OK: u8 = 1;
const REG_ERR: u8 = 2;
const REG_ABANDONED: u8 = 3;

struct RegisterOp {
    record: *mut DNS_SERVICE_INSTANCE,
    request: UnsafeCell<DNS_SERVICE_REGISTER_REQUEST>,
    cancel: UnsafeCell<DNS_SERVICE_CANCEL>,
    state: AtomicU8,
    done: mpsc::Sender<u32>,
}

unsafe impl Send for RegisterOp {}
unsafe impl Sync for RegisterOp {}

struct DeRegisterOp {
    record: *mut DNS_SERVICE_INSTANCE,
    request: UnsafeCell<DNS_SERVICE_REGISTER_REQUEST>,
    done: mpsc::Sender<()>,
}

unsafe impl Send for DeRegisterOp {}
unsafe impl Sync for DeRegisterOp {}

unsafe extern "system" fn registered(status: u32, context: *const c_void, _record: *const DNS_SERVICE_INSTANCE) {
    if context.is_null() {
        return;
    }
    let op = unsafe { Arc::from_raw(context as *const RegisterOp) };
    let next = if status == 0 { REG_OK } else { REG_ERR };
    match op.state.compare_exchange(REG_PENDING, next, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => {
            let _ = op.done.send(status);
        }
        Err(_) => {
            if status == 0 {
                deregister_and_free(op.record, false);
            } else {
                unsafe { DnsServiceFreeInstance(op.record) };
            }
        }
    }
}

unsafe extern "system" fn deregistered(_status: u32, context: *const c_void, _record: *const DNS_SERVICE_INSTANCE) {
    if context.is_null() {
        return;
    }
    let op = unsafe { Arc::from_raw(context as *const DeRegisterOp) };
    unsafe { DnsServiceFreeInstance(op.record) };
    let _ = op.done.send(());
}

fn deregister_and_free(record: *mut DNS_SERVICE_INSTANCE, wait: bool) {
    let (done_tx, done_rx) = mpsc::channel();
    let op = Arc::new(DeRegisterOp {
        record,
        request: UnsafeCell::new(DNS_SERVICE_REGISTER_REQUEST {
            Version: DNS_QUERY_REQUEST_VERSION1,
            InterfaceIndex: 0,
            pServiceInstance: record,
            pRegisterCompletionCallback: Some(deregistered),
            pQueryContext: ptr::null_mut(),
            hCredentials: ptr::null_mut(),
            unicastEnabled: 0,
        }),
        done: done_tx,
    });
    let raw = Arc::into_raw(op.clone()) as *mut c_void;
    unsafe {
        (*op.request.get()).pQueryContext = raw;
    }
    let asked = unsafe { DnsServiceDeRegister(op.request.get(), ptr::null_mut()) };
    if asked as i32 != DNS_REQUEST_PENDING {
        unsafe {
            drop(Arc::from_raw(raw as *const DeRegisterOp));
            DnsServiceFreeInstance(record);
        }
        return;
    }
    if wait {
        let _ = done_rx.recv_timeout(TAKEN_BACK);
    }
}

pub(super) struct Announced {
    record: *mut DNS_SERVICE_INSTANCE,
}

unsafe impl Send for Announced {}

impl Drop for Announced {
    fn drop(&mut self) {
        deregister_and_free(self.record, true);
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
    let (keys, values): (Vec<Wide>, Vec<Wide>) = said.iter().map(|(key, value)| (wide(key), wide(value))).unzip();
    let (key_ptrs, val_ptrs): (Vec<*const u16>, Vec<*const u16>) =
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
            u32::try_from(key_ptrs.len()).ok()?,
            key_ptrs.as_ptr(),
            val_ptrs.as_ptr(),
        )
    };
    if record.is_null() {
        return None;
    }
    let (done_tx, done_rx) = mpsc::channel();
    let op = Arc::new(RegisterOp {
        record,
        request: UnsafeCell::new(DNS_SERVICE_REGISTER_REQUEST {
            Version: DNS_QUERY_REQUEST_VERSION1,
            InterfaceIndex: 0,
            pServiceInstance: record,
            pRegisterCompletionCallback: Some(registered),
            pQueryContext: ptr::null_mut(),
            hCredentials: ptr::null_mut(),
            unicastEnabled: 0,
        }),
        cancel: UnsafeCell::new(DNS_SERVICE_CANCEL::default()),
        state: AtomicU8::new(REG_PENDING),
        done: done_tx,
    });
    let raw = Arc::into_raw(op.clone()) as *mut c_void;
    unsafe {
        (*op.request.get()).pQueryContext = raw;
    }
    let asked = unsafe { DnsServiceRegister(op.request.get(), op.cancel.get()) };
    if asked as i32 != DNS_REQUEST_PENDING {
        unsafe {
            drop(Arc::from_raw(raw as *const RegisterOp));
            DnsServiceFreeInstance(record);
        }
        return None;
    }
    match done_rx.recv_timeout(RESOLVE) {
        Ok(0) => Some(Announced { record }),
        Ok(_) => {
            unsafe { DnsServiceFreeInstance(record) };
            None
        }
        Err(_) => {
            match op.state.compare_exchange(REG_PENDING, REG_ABANDONED, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => {
                    let _ = unsafe { DnsServiceRegisterCancel(op.cancel.get()) };
                }
                Err(REG_OK) => {
                    deregister_and_free(record, false);
                }
                Err(_) => {
                    unsafe { DnsServiceFreeInstance(record) };
                }
            }
            None
        }
    }
}

struct BrowseOp {
    _query: Box<[u16]>,
    request: UnsafeCell<DNS_SERVICE_BROWSE_REQUEST>,
    cancel: UnsafeCell<DNS_SERVICE_CANCEL>,
    found: mpsc::Sender<String>,
    cancelled: mpsc::Sender<()>,
}

unsafe impl Send for BrowseOp {}
unsafe impl Sync for BrowseOp {}

unsafe extern "system" fn browsed(status: u32, context: *const c_void, records: *const DNS_RECORDW) {
    if context.is_null() {
        if !records.is_null() {
            unsafe { DnsFree(records.cast(), DnsFreeRecordList) };
        }
        return;
    }
    if status == ERROR_CANCELLED {
        if !records.is_null() {
            unsafe { DnsFree(records.cast(), DnsFreeRecordList) };
        }
        let op = unsafe { Arc::from_raw(context as *const BrowseOp) };
        let _ = op.cancelled.send(());
        return;
    }
    let op = unsafe { &*(context as *const BrowseOp) };
    let mut record = records;
    while status == 0 && !record.is_null() {
        let this = unsafe { &*record };
        if this.wType == DNS_TYPE_PTR
            && let Some(name) = unsafe { narrow(this.Data.PTR.pNameHost) }
        {
            let _ = op.found.send(name);
        }
        record = this.pNext;
    }
    if !records.is_null() {
        unsafe { DnsFree(records.cast(), DnsFreeRecordList) };
    }
}

struct ResolveOp {
    _query: Box<[u16]>,
    request: UnsafeCell<DNS_SERVICE_RESOLVE_REQUEST>,
    cancel: UnsafeCell<DNS_SERVICE_CANCEL>,
    done: mpsc::Sender<super::Said>,
}

unsafe impl Send for ResolveOp {}
unsafe impl Sync for ResolveOp {}

unsafe extern "system" fn resolved(status: u32, context: *const c_void, record: *const DNS_SERVICE_INSTANCE) {
    if context.is_null() {
        if !record.is_null() {
            unsafe { DnsServiceFreeInstance(record) };
        }
        return;
    }
    let op = unsafe { Arc::from_raw(context as *const ResolveOp) };
    let mut said = Vec::new();
    if status == 0 && !record.is_null() {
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
    if !record.is_null() {
        unsafe { DnsServiceFreeInstance(record) };
    }
    let _ = op.done.send(said);
}

fn resolve(name: &str) -> Option<super::Said> {
    let mut query = wide(name);
    let query_ptr = query.as_mut_ptr();
    let (done_tx, done_rx) = mpsc::channel();
    let op = Arc::new(ResolveOp {
        _query: query,
        request: UnsafeCell::new(DNS_SERVICE_RESOLVE_REQUEST {
            Version: DNS_QUERY_REQUEST_VERSION1,
            InterfaceIndex: 0,
            QueryName: query_ptr,
            pResolveCompletionCallback: Some(resolved),
            pQueryContext: ptr::null_mut(),
        }),
        cancel: UnsafeCell::new(DNS_SERVICE_CANCEL::default()),
        done: done_tx,
    });
    let raw = Arc::into_raw(op.clone()) as *mut c_void;
    unsafe {
        (*op.request.get()).pQueryContext = raw;
    }
    let asked = unsafe { DnsServiceResolve(op.request.get(), op.cancel.get()) };
    if asked != DNS_REQUEST_PENDING {
        unsafe { drop(Arc::from_raw(raw as *const ResolveOp)) };
        return None;
    }
    match done_rx.recv_timeout(RESOLVE) {
        Ok(said) if !said.is_empty() => Some(said),
        Ok(_) => None,
        Err(_) => {
            let _ = unsafe { DnsServiceResolveCancel(op.cancel.get()) };
            None
        }
    }
}

pub(super) fn look(least: Duration, longest: Duration, quiet: Duration) -> Result<Vec<super::Said>, super::NotAllowed> {
    Ok(heard(least, longest, quiet))
}

fn heard(least: Duration, longest: Duration, quiet: Duration) -> Vec<super::Said> {
    let query = wide(&format!("{}.local", super::SERVICE));
    let query_ptr = query.as_ptr();
    let (found_tx, found_rx) = mpsc::channel();
    let (cancel_tx, cancel_rx) = mpsc::channel();
    let op = Arc::new(BrowseOp {
        _query: query,
        request: UnsafeCell::new(DNS_SERVICE_BROWSE_REQUEST {
            Version: DNS_QUERY_REQUEST_VERSION1,
            InterfaceIndex: 0,
            QueryName: query_ptr,
            Anonymous: DNS_SERVICE_BROWSE_REQUEST_0 { pBrowseCallback: Some(browsed) },
            pQueryContext: ptr::null_mut(),
        }),
        cancel: UnsafeCell::new(DNS_SERVICE_CANCEL::default()),
        found: found_tx,
        cancelled: cancel_tx,
    });
    let raw = Arc::into_raw(op.clone()) as *mut c_void;
    unsafe {
        (*op.request.get()).pQueryContext = raw;
    }
    if unsafe { DnsServiceBrowse(op.request.get(), op.cancel.get()) } != DNS_REQUEST_PENDING {
        unsafe { drop(Arc::from_raw(raw as *const BrowseOp)) };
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
        match found_rx.recv_timeout(left) {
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
    let _ = unsafe { DnsServiceBrowseCancel(op.cancel.get()) };
    let _ = cancel_rx.recv_timeout(TAKEN_BACK);
    names.iter().filter_map(|name| resolve(name)).collect()
}
