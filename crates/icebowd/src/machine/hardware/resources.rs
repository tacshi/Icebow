//! On-demand, cached sampling of live aggregate host resources (CPU/load, available RAM, disk
//! space, discrete CUDA GPU utilization, and laptop battery state).
//!
//! Designed for zero idle overhead:
//! - No background polling loop; samples are collected lazily when `list_computers`,
//!   `start_session(computer: "auto")`, or `Call::PeerOverview` requests them.
//! - Short TTL caches (5s OS metrics, 15s CUDA `nvidia-smi`, 30s macOS `pmset`) prevent burst
//!   syscalls/subprocesses during parallel fan-out.
//! - Uses direct OS APIs (`libc` / Mach / `/proc` / `windows-sys`) with zero extra crate deps.

use std::{
    path::Path,
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use icebow_proto::{GpuUtilization, MachineResources, MemoryPressure};

const SNAPSHOT_TTL: Duration = Duration::from_secs(5);
const GPU_TTL: Duration = Duration::from_secs(15);
const GPU_TIMEOUT: Duration = Duration::from_secs(1);
#[cfg(target_os = "macos")]
const BATTERY_TTL: Duration = Duration::from_secs(30);
#[cfg(target_os = "macos")]
const BATTERY_TIMEOUT: Duration = Duration::from_millis(500);

const CPU_DELTA_MIN: Duration = Duration::from_millis(200);
const CPU_DELTA_MAX: Duration = Duration::from_secs(600);
/// How long to measure CPU for when the last baseline is missing or older than [`CPU_DELTA_MAX`]:
/// an average over the idle stretch since then would hide the load of right now.
const CPU_REBASE: Duration = Duration::from_millis(250);
/// How often to look again for ticks that moved since the new baseline: a Mac asked for them many
/// times within a second answers with what it said last.
const CPU_REBASE_LOOKS: u32 = 5;

#[derive(Debug, Clone, Copy)]
struct CpuTicks {
    busy: u64,
    total: u64,
    taken: Instant,
}

#[derive(Debug, Clone, Copy, Default)]
struct BatteryReading {
    on_battery: Option<bool>,
    battery_pct: Option<u8>,
}

#[derive(Default)]
struct SamplerState {
    cached: Option<(Instant, MachineResources)>,
    prev_cpu: Option<CpuTicks>,
    cached_gpus: Option<(Instant, Vec<GpuUtilization>)>,
    #[cfg(target_os = "macos")]
    cached_battery: Option<(Instant, BatteryReading)>,
}

pub(crate) struct ResourceSampler {
    state: Mutex<SamplerState>,
}

impl ResourceSampler {
    /// Creates a sampler and seeds the baseline CPU tick counter so subsequent surveys can compute
    /// `cpu_used_pct` instantaneously without sleeping.
    pub(crate) fn new() -> Self {
        let prev_cpu = read_cpu_ticks();
        Self { state: Mutex::new(SamplerState { prev_cpu, ..SamplerState::default() }) }
    }

    /// Returns a recent live resource snapshot for this host (cached up to [`SNAPSHOT_TTL`]).
    pub(crate) fn sample(&self, has_cuda: bool, disk_path: &Path) -> Option<MachineResources> {
        let now = Instant::now();
        let (prev_cpu, cached_gpus, cached_battery) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((at, ref res)) = guard.cached
                && now.duration_since(at) < SNAPSHOT_TTL
            {
                return (!res.is_empty()).then(|| res.clone());
            }
            let gpus =
                guard.cached_gpus.as_ref().filter(|(at, _)| now.duration_since(*at) < GPU_TTL).map(|(_, g)| g.clone());
            #[cfg(target_os = "macos")]
            let battery =
                guard.cached_battery.as_ref().filter(|(at, _)| now.duration_since(*at) < BATTERY_TTL).map(|(_, b)| *b);
            #[cfg(not(target_os = "macos"))]
            let battery: Option<BatteryReading> = None;
            (guard.prev_cpu, gpus, battery)
        };

        // Sample outside the lock so slow probes (`nvidia-smi` / `pmset`) never stall readers.
        let (prev_cpu, fresh_cpu) = match prev_cpu {
            Some(prev) if now.saturating_duration_since(prev.taken) <= CPU_DELTA_MAX => (Some(prev), read_cpu_ticks()),
            _ => rebase_cpu(),
        };
        let cpu_used_pct = match (prev_cpu, fresh_cpu) {
            (Some(prev), Some(curr)) => cpu_delta_pct(prev, curr),
            _ => None,
        };
        let load_avg_1m_x100 = read_load_avg_1m_x100();
        let (memory_avail_mb, memory_pressure) = read_memory();
        let disk_avail_mb = read_disk_avail_mb(disk_path);

        let (gpus, refreshed_gpus) = if has_cuda {
            match cached_gpus {
                Some(cached) => (cached, false),
                None => (probe_cuda_gpus(), true),
            }
        } else {
            (Vec::new(), false)
        };

        let (battery, refreshed_battery) = match cached_battery {
            Some(cached) => (cached, false),
            None => {
                let (on_battery, battery_pct) = read_battery();
                (BatteryReading { on_battery, battery_pct }, true)
            }
        };

        let snapshot = MachineResources {
            sampled_ms: now_unix_ms(),
            cpu_used_pct,
            load_avg_1m_x100,
            memory_avail_mb,
            memory_pressure,
            disk_avail_mb,
            gpus: gpus.clone(),
            on_battery: battery.on_battery,
            battery_pct: battery.battery_pct,
        };

        let finished = Instant::now();
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(curr) = fresh_cpu {
                let should_advance = match guard.prev_cpu {
                    None => true,
                    Some(prev) => curr.taken.saturating_duration_since(prev.taken) >= CPU_DELTA_MIN,
                };
                if should_advance {
                    guard.prev_cpu = Some(curr);
                }
            }
            if refreshed_gpus {
                guard.cached_gpus = Some((finished, gpus));
            }
            #[cfg(target_os = "macos")]
            if refreshed_battery {
                guard.cached_battery = Some((finished, battery));
            }
            #[cfg(not(target_os = "macos"))]
            let _ = refreshed_battery;
            guard.cached = Some((finished, snapshot.clone()));
        }

        (!snapshot.is_empty()).then_some(snapshot)
    }
}

fn now_unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// A new CPU baseline, and the ticks a moment later.
fn rebase_cpu() -> (Option<CpuTicks>, Option<CpuTicks>) {
    let Some(base) = read_cpu_ticks() else { return (None, None) };
    let mut fresh = None;
    for _ in 0..CPU_REBASE_LOOKS {
        std::thread::sleep(CPU_REBASE);
        fresh = read_cpu_ticks();
        if fresh.is_none_or(|fresh| fresh.total != base.total) {
            break;
        }
    }
    (Some(base), fresh)
}

fn cpu_delta_pct(prev: CpuTicks, curr: CpuTicks) -> Option<u8> {
    let elapsed = curr.taken.saturating_duration_since(prev.taken);
    if elapsed < CPU_DELTA_MIN || elapsed > CPU_DELTA_MAX {
        return None;
    }
    let total_delta = curr.total.checked_sub(prev.total)?;
    if total_delta == 0 {
        return None;
    }
    let busy_delta = curr.busy.saturating_sub(prev.busy).min(total_delta);
    let pct = ((busy_delta as u128 * 100 + (total_delta as u128 / 2)) / total_delta as u128).min(100) as u8;
    Some(pct)
}

// ---------------------------------------------------------------------------
// Load average (Unix)
// ---------------------------------------------------------------------------

#[cfg(unix)]
fn read_load_avg_1m_x100() -> Option<u32> {
    let mut av = [0.0f64; 1];
    let got = unsafe { libc::getloadavg(av.as_mut_ptr(), 1) };
    if got < 1 || !av[0].is_finite() || av[0] < 0.0 {
        return None;
    }
    Some((av[0] * 100.0).round().clamp(0.0, u32::MAX as f64) as u32)
}

#[cfg(not(unix))]
fn read_load_avg_1m_x100() -> Option<u32> {
    None
}

// ---------------------------------------------------------------------------
// Disk free space
// ---------------------------------------------------------------------------

#[cfg(unix)]
fn read_disk_avail_mb(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let probe = if path.exists() { path } else { Path::new("/") };
    let c_path = std::ffi::CString::new(probe.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc != 0 {
        return None;
    }
    let block = if stat.f_frsize > 0 { stat.f_frsize as u128 } else { stat.f_bsize as u128 };
    let avail_bytes = (stat.f_bavail as u128).saturating_mul(block);
    Some((avail_bytes / (1024 * 1024)).min(u64::MAX as u128) as u64)
}

#[cfg(target_os = "windows")]
fn read_disk_avail_mb(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut avail: u64 = 0;
    let mut total: u64 = 0;
    let mut free: u64 = 0;
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) };
    (ok != 0).then_some(avail / (1024 * 1024))
}

#[cfg(not(any(unix, target_os = "windows")))]
fn read_disk_avail_mb(_path: &Path) -> Option<u64> {
    None
}

// ---------------------------------------------------------------------------
// macOS CPU, Memory, Battery
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
mod macos_mach {
    use super::{super::info::sysctl_u64, CpuTicks, Instant, MemoryPressure};

    const KERN_SUCCESS: i32 = 0;
    const HOST_CPU_LOAD_INFO: i32 = 3;
    const HOST_CPU_LOAD_INFO_COUNT: u32 = 4;
    const HOST_VM_INFO64: i32 = 4;
    /// `HOST_VM_INFO64_REV1_COUNT` (supported on every macOS 10.9+ kernel).
    const HOST_VM_INFO64_REV1_COUNT: u32 = 38;

    #[repr(C)]
    struct HostCpuLoadInfo {
        /// `[USER, SYSTEM, IDLE, NICE]`
        cpu_ticks: [u32; 4],
    }

    #[repr(C)]
    struct VmStatistics64Rev1 {
        free_count: u32,
        active_count: u32,
        inactive_count: u32,
        wire_count: u32,
        zero_fill_count: u64,
        reactivations: u64,
        pageins: u64,
        pageouts: u64,
        faults: u64,
        cow_faults: u64,
        lookups: u64,
        hits: u64,
        purges: u64,
        purgeable_count: u32,
        speculative_count: u32,
        decompressions: u64,
        compressions: u64,
        swapins: u64,
        swapouts: u64,
        compressor_page_count: u32,
        throttled_count: u32,
        external_page_count: u32,
        internal_page_count: u32,
        total_uncompressed_pages_in_compressor: u64,
    }

    const _: () = assert!(std::mem::size_of::<VmStatistics64Rev1>() == (HOST_VM_INFO64_REV1_COUNT as usize) * 4);

    unsafe extern "C" {
        fn mach_host_self() -> u32;
        fn host_statistics(host_priv: u32, flavor: i32, host_info_out: *mut i32, host_info_out_cnt: *mut u32) -> i32;
        fn host_statistics64(host_priv: u32, flavor: i32, host_info_out: *mut i32, host_info_out_cnt: *mut u32) -> i32;
    }

    pub(super) fn read_cpu_ticks() -> Option<CpuTicks> {
        let mut info = HostCpuLoadInfo { cpu_ticks: [0; 4] };
        let mut count = HOST_CPU_LOAD_INFO_COUNT;
        let rc = unsafe {
            host_statistics(
                mach_host_self(),
                HOST_CPU_LOAD_INFO,
                (&mut info as *mut HostCpuLoadInfo).cast(),
                &mut count,
            )
        };
        if rc != KERN_SUCCESS {
            return None;
        }
        let user = info.cpu_ticks[0] as u64;
        let system = info.cpu_ticks[1] as u64;
        let idle = info.cpu_ticks[2] as u64;
        let nice = info.cpu_ticks[3] as u64;
        let busy = user + system + nice;
        let total = busy + idle;
        Some(CpuTicks { busy, total, taken: Instant::now() })
    }

    pub(super) fn read_memory() -> (Option<u64>, Option<MemoryPressure>) {
        let pressure = sysctl_u32("kern.memorystatus_vm_pressure_level").map(|level| match level {
            1 => MemoryPressure::Normal,
            2 => MemoryPressure::Warn,
            4 => MemoryPressure::Critical,
            _ => MemoryPressure::Unknown,
        });
        let avail_mb = read_avail_memory_mb();
        (avail_mb, pressure)
    }

    fn read_avail_memory_mb() -> Option<u64> {
        let total_bytes = sysctl_u64("hw.memsize")?;
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if page_size <= 0 {
            return None;
        }
        let mut vm: VmStatistics64Rev1 = unsafe { std::mem::zeroed() };
        let mut count = HOST_VM_INFO64_REV1_COUNT;
        let rc = unsafe {
            host_statistics64(mach_host_self(), HOST_VM_INFO64, (&mut vm as *mut VmStatistics64Rev1).cast(), &mut count)
        };
        if rc != KERN_SUCCESS {
            return None;
        }
        // Matches macOS Activity Monitor "Memory Used" = App (internal - purgeable) + Wired + Compressed.
        let app_pages = (vm.internal_page_count as u64).saturating_sub(vm.purgeable_count as u64);
        let used_pages = app_pages + (vm.wire_count as u64) + (vm.compressor_page_count as u64);
        let used_bytes = used_pages.saturating_mul(page_size as u64);
        let avail_bytes = total_bytes.saturating_sub(used_bytes);
        Some(avail_bytes / (1024 * 1024))
    }

    fn sysctl_u32(name: &str) -> Option<u32> {
        let cname = std::ffi::CString::new(name).ok()?;
        let mut value: u32 = 0;
        let mut len = std::mem::size_of::<u32>();
        let rc = unsafe {
            libc::sysctlbyname(cname.as_ptr(), (&mut value as *mut u32).cast(), &mut len, std::ptr::null_mut(), 0)
        };
        (rc == 0 && len == std::mem::size_of::<u32>()).then_some(value)
    }
}

#[cfg(target_os = "macos")]
fn read_cpu_ticks() -> Option<CpuTicks> {
    macos_mach::read_cpu_ticks()
}

/// Returns `true` when the machine is currently running on battery power (`false` on AC power or
/// desktops without a battery).
pub(crate) fn on_battery() -> bool {
    read_battery().0 == Some(true)
}

#[cfg(target_os = "macos")]
fn read_memory() -> (Option<u64>, Option<MemoryPressure>) {
    macos_mach::read_memory()
}

#[cfg(target_os = "macos")]
fn read_battery() -> (Option<bool>, Option<u8>) {
    match super::info::run_quiet("pmset", &["-g", "batt"], BATTERY_TIMEOUT) {
        Some(out) => parse_pmset_batt(&out),
        None => (None, None),
    }
}

// ---------------------------------------------------------------------------
// Linux CPU, Memory, Battery
// ---------------------------------------------------------------------------

#[cfg(target_os = "linux")]
fn read_cpu_ticks() -> Option<CpuTicks> {
    let text = std::fs::read_to_string("/proc/stat").ok()?;
    let (busy, total) = parse_proc_stat_cpu(&text)?;
    Some(CpuTicks { busy, total, taken: Instant::now() })
}

#[cfg(target_os = "linux")]
fn read_memory() -> (Option<u64>, Option<MemoryPressure>) {
    let avail = std::fs::read_to_string("/proc/meminfo").ok().and_then(|t| parse_proc_memavail_mb(&t));
    (avail, None)
}

#[cfg(target_os = "linux")]
fn read_battery() -> (Option<bool>, Option<u8>) {
    let Ok(entries) = std::fs::read_dir("/sys/class/power_supply") else {
        return (None, None);
    };
    let mut any_battery = false;
    let mut discharging = false;
    let mut pct_sum: u32 = 0;
    let mut pct_count: u32 = 0;
    for entry in entries.flatten() {
        let dir = entry.path();
        let kind = std::fs::read_to_string(dir.join("type")).unwrap_or_default();
        if !kind.trim().eq_ignore_ascii_case("battery") {
            continue;
        }
        any_battery = true;
        if let Ok(status) = std::fs::read_to_string(dir.join("status"))
            && status.trim().eq_ignore_ascii_case("discharging")
        {
            discharging = true;
        }
        if let Ok(cap) = std::fs::read_to_string(dir.join("capacity"))
            && let Ok(pct) = cap.trim().parse::<u8>()
        {
            pct_sum += pct.min(100) as u32;
            pct_count += 1;
        }
    }
    if !any_battery {
        return (None, None);
    }
    let avg_pct = (pct_count > 0).then(|| (pct_sum / pct_count) as u8);
    (Some(discharging), avg_pct)
}

// ---------------------------------------------------------------------------
// Windows CPU, Memory, Battery
// ---------------------------------------------------------------------------

#[cfg(target_os = "windows")]
fn read_cpu_ticks() -> Option<CpuTicks> {
    use windows_sys::Win32::{Foundation::FILETIME, System::Threading::GetSystemTimes};
    let mut idle = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let mut kernel = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let mut user = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let ok = unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
    if ok == 0 {
        return None;
    }
    let ft = |t: FILETIME| ((t.dwHighDateTime as u64) << 32) | (t.dwLowDateTime as u64);
    let idle_u = ft(idle);
    let total = ft(kernel).saturating_add(ft(user));
    let busy = total.saturating_sub(idle_u);
    Some(CpuTicks { busy, total, taken: Instant::now() })
}

#[cfg(target_os = "windows")]
fn read_memory() -> (Option<u64>, Option<MemoryPressure>) {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    if ok == 0 {
        return (None, None);
    }
    (Some(status.ullAvailPhys / (1024 * 1024)), None)
}

#[cfg(target_os = "windows")]
fn read_battery() -> (Option<bool>, Option<u8>) {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut status: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetSystemPowerStatus(&mut status) };
    if ok == 0 {
        return (None, None);
    }
    // BatteryFlag bit 128 = no system battery (desktop).
    if (status.BatteryFlag & 128) != 0 {
        return (None, None);
    }
    let on_battery = match status.ACLineStatus {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    };
    let pct = (status.BatteryLifePercent <= 100).then_some(status.BatteryLifePercent);
    (on_battery, pct)
}

// ---------------------------------------------------------------------------
// Fallback for other targets
// ---------------------------------------------------------------------------

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn read_cpu_ticks() -> Option<CpuTicks> {
    None
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn read_memory() -> (Option<u64>, Option<MemoryPressure>) {
    (None, None)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn read_battery() -> (Option<bool>, Option<u8>) {
    (None, None)
}

// ---------------------------------------------------------------------------
// Discrete CUDA GPU probing (only when host advertises `cuda`)
// ---------------------------------------------------------------------------

fn probe_cuda_gpus() -> Vec<GpuUtilization> {
    let Some(nvidia_bin) = super::info::find_on_path("nvidia-smi") else {
        return Vec::new();
    };
    let Some(out) = super::info::run_quiet(
        &nvidia_bin,
        &["--query-gpu=utilization.gpu,memory.free,memory.total", "--format=csv,noheader,nounits"],
        GPU_TIMEOUT,
    ) else {
        return Vec::new();
    };
    parse_nvidia_smi_util(&out)
}

// ---------------------------------------------------------------------------
// Pure parsers (unit-tested on all platforms)
// ---------------------------------------------------------------------------

#[allow(dead_code)]
fn parse_proc_stat_cpu(content: &str) -> Option<(u64, u64)> {
    let line = content.lines().find(|l| l.starts_with("cpu "))?;
    let fields: Vec<u64> = line.split_whitespace().skip(1).filter_map(|t| t.parse::<u64>().ok()).collect();
    if fields.len() < 4 {
        return None;
    }
    // Fields: user, nice, system, idle, [iowait, irq, softirq, steal, ...]
    let idle = fields[3].saturating_add(fields.get(4).copied().unwrap_or(0));
    let total: u64 = fields.iter().copied().fold(0u64, u64::saturating_add);
    let busy = total.saturating_sub(idle);
    Some((busy, total))
}

#[allow(dead_code)]
fn parse_proc_memavail_mb(content: &str) -> Option<u64> {
    for line in content.lines() {
        let Some(rest) = line.strip_prefix("MemAvailable:") else { continue };
        let kb = rest.split_whitespace().next()?.parse::<u64>().ok()?;
        return Some(kb / 1024);
    }
    None
}

#[allow(dead_code)]
fn parse_pmset_batt(output: &str) -> (Option<bool>, Option<u8>) {
    let mut on_battery = None;
    let mut pct = None;
    let mut has_battery_line = false;
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.contains("'Battery Power'") {
            on_battery = Some(true);
        } else if trimmed.contains("'AC Power'") {
            on_battery = Some(false);
        }
        if trimmed.starts_with('-') {
            has_battery_line = true;
            for token in trimmed.split(|c: char| c.is_whitespace() || c == ';') {
                if let Some(num) = token.strip_suffix('%')
                    && let Ok(val) = num.parse::<u8>()
                {
                    pct = Some(val.min(100));
                    break;
                }
            }
        }
    }
    if !has_battery_line {
        // Desktop Macs (Mac Studio, Mac mini, iMac) print only `Now drawing from 'AC Power'`.
        return (None, None);
    }
    (on_battery, pct)
}

fn parse_nvidia_smi_util(output: &str) -> Vec<GpuUtilization> {
    let parse_opt_u8 = |s: &str| s.trim().parse::<u8>().ok().map(|v| v.min(100));
    let parse_opt_u64 = |s: &str| s.trim().parse::<u64>().ok();
    output
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return None;
            }
            let mut parts = trimmed.split(',');
            let util_pct = parts.next().and_then(parse_opt_u8);
            let vram_free_mb = parts.next().and_then(parse_opt_u64);
            let vram_total_mb = parts.next().and_then(parse_opt_u64);
            (util_pct.is_some() || vram_free_mb.is_some() || vram_total_mb.is_some()).then_some(GpuUtilization {
                util_pct,
                vram_free_mb,
                vram_total_mb,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampler_reads_current_host_metrics() {
        let sampler = ResourceSampler::new();
        let res = sampler.sample(false, Path::new(".")).expect("current host should report live resources");
        assert!(res.sampled_ms > 0);
        assert!(res.memory_avail_mb.is_some_and(|mb| mb > 0));
        assert!(res.disk_avail_mb.is_some_and(|mb| mb > 0));
        #[cfg(unix)]
        assert!(res.load_avg_1m_x100.is_some());
        #[cfg(target_os = "macos")]
        assert!(res.memory_pressure.is_some());
    }

    #[test]
    fn cpu_delta_calculates_percentage_and_respects_bounds() {
        let t0 = Instant::now();
        let prev = CpuTicks { busy: 1_000, total: 10_000, taken: t0 };
        let too_soon = CpuTicks { busy: 1_500, total: 11_000, taken: t0 + Duration::from_millis(50) };
        assert_eq!(cpu_delta_pct(prev, too_soon), None);

        let valid = CpuTicks { busy: 1_250, total: 11_000, taken: t0 + Duration::from_secs(2) };
        assert_eq!(cpu_delta_pct(prev, valid), Some(25));

        let too_stale = CpuTicks { busy: 2_000, total: 20_000, taken: t0 + Duration::from_secs(700) };
        assert_eq!(cpu_delta_pct(prev, too_stale), None);
    }

    #[test]
    fn missing_or_stale_cpu_baseline_rebases_to_report_live_cpu_usage() {
        let prev_cpu = Instant::now().checked_sub(CPU_DELTA_MAX + Duration::from_secs(5)).map(|taken| CpuTicks {
            busy: 0,
            total: 100,
            taken,
        });
        let sampler = ResourceSampler { state: Mutex::new(SamplerState { prev_cpu, ..SamplerState::default() }) };
        let res = sampler.sample(false, Path::new(".")).expect("current host should report live resources");
        assert!(res.cpu_used_pct.is_some(), "stale or missing baseline should rebase and report CPU%");
    }

    #[test]
    fn parses_linux_proc_and_nvidia_and_pmset_outputs() {
        assert_eq!(parse_proc_stat_cpu("cpu  100 20 80 700 100 0 0 0 0 0\ncpu0 50 10 40 350 50\n"), Some((200, 1000)));
        assert_eq!(
            parse_proc_memavail_mb("MemTotal:       65802488 kB\nMemFree: 1000 kB\nMemAvailable:   32768000 kB\n"),
            Some(32_000)
        );
        assert_eq!(
            parse_nvidia_smi_util("72, 18432, 24564\n[N/A], 10240, 16376\n"),
            vec![
                GpuUtilization { util_pct: Some(72), vram_free_mb: Some(18_432), vram_total_mb: Some(24_564) },
                GpuUtilization { util_pct: None, vram_free_mb: Some(10_240), vram_total_mb: Some(16_376) },
            ]
        );
        assert_eq!(parse_pmset_batt("Now drawing from 'AC Power'\n"), (None, None));
        assert_eq!(
            parse_pmset_batt(
                "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=123)\t18%; discharging; 1:02 remaining\n"
            ),
            (Some(true), Some(18))
        );
        assert_eq!(
            parse_pmset_batt(
                "Now drawing from 'AC Power'\n -InternalBattery-0 (id=123)\t96%; charging; 0:12 remaining\n"
            ),
            (Some(false), Some(96))
        );
    }
}
