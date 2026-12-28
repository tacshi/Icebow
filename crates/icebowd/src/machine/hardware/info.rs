//! Static hardware, OS, and coarse capability detection for this host.
//!
//! Designed to run once at daemon startup:
//! - [`detect_fast`] gathers instant in-process / OS-API fields (OS version, arch, CPU, cores, RAM)
//!   without spawning any subprocesses.
//! - [`enrich`] fills in GPUs and coarse local capabilities (`cuda`, `metal`, `docker`, `ios-sim`,
//!   `android-emu`) using bounded-timeout probes so startup is never blocked.

use std::{
    collections::BTreeSet,
    env,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use icebow_proto::{MachineGpu, MachineInfo};

const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// Fast, purely synchronous probe (no subprocesses): OS version, arch, CPU brand, cores, and RAM.
pub(crate) fn detect_fast() -> MachineInfo {
    let arch = normalize_arch(env::consts::ARCH).to_owned();
    let cores = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(0);
    let (os_version, cpu, memory_mb) = platform_fast();
    MachineInfo {
        os_version,
        arch,
        cpu: clean_cpu(&cpu),
        cores,
        memory_mb,
        gpus: Vec::new(),
        capabilities: Vec::new(),
        note: String::new(),
    }
}

/// Best-effort enrichment for GPUs and coarse capabilities. Intended to run on a background thread
/// once at startup; returns `true` if `info` changed.
pub(crate) fn enrich(info: &mut MachineInfo) -> bool {
    let before = info.clone();
    let (gpus, mut caps) = probe_gpus_and_accel(info);
    if !gpus.is_empty() {
        info.gpus = gpus;
    }
    probe_capabilities(&mut caps);
    info.capabilities = caps.into_iter().collect();
    *info != before
}

fn normalize_arch(raw: &str) -> &str {
    match raw {
        "aarch64" => "arm64",
        other => other,
    }
}

fn clean_cpu(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(target_os = "macos")]
fn platform_fast() -> (String, String, u64) {
    let ver = sysctl_string("kern.osproductversion").unwrap_or_default();
    let os_version = if ver.is_empty() { "macOS".to_owned() } else { format!("macOS {ver}") };
    let cpu = sysctl_string("machdep.cpu.brand_string").unwrap_or_default();
    let memory_mb = sysctl_u64("hw.memsize").map(|bytes| bytes / (1024 * 1024)).unwrap_or(0);
    (os_version, cpu, memory_mb)
}

#[cfg(target_os = "macos")]
fn sysctl_string(name: &str) -> Option<String> {
    let cname = std::ffi::CString::new(name).ok()?;
    let mut len: usize = 0;
    let rc = unsafe { libc::sysctlbyname(cname.as_ptr(), std::ptr::null_mut(), &mut len, std::ptr::null_mut(), 0) };
    if rc != 0 || len == 0 {
        return None;
    }
    let mut buf = vec![0u8; len];
    let rc = unsafe { libc::sysctlbyname(cname.as_ptr(), buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
    if rc != 0 {
        return None;
    }
    buf.truncate(len);
    while buf.last() == Some(&0) {
        buf.pop();
    }
    String::from_utf8(buf).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

#[cfg(target_os = "macos")]
pub(super) fn sysctl_u64(name: &str) -> Option<u64> {
    let cname = std::ffi::CString::new(name).ok()?;
    let mut value: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    let rc = unsafe {
        libc::sysctlbyname(cname.as_ptr(), (&mut value as *mut u64).cast(), &mut len, std::ptr::null_mut(), 0)
    };
    (rc == 0 && len == std::mem::size_of::<u64>()).then_some(value)
}

#[cfg(target_os = "windows")]
fn platform_fast() -> (String, String, u64) {
    let build = reg_sz(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "CurrentBuildNumber")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let display_ver = reg_sz(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "DisplayVersion").unwrap_or_default();
    let product = reg_sz(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "ProductName").unwrap_or_default();
    let os_version = format_windows_version(build, &display_ver, &product);
    let cpu = reg_sz(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString").unwrap_or_default();
    let memory_mb = windows_memory_mb();
    (os_version, cpu, memory_mb)
}

#[cfg(target_os = "windows")]
fn windows_memory_mb() -> u64 {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    if ok != 0 { status.ullTotalPhys / (1024 * 1024) } else { 0 }
}

#[cfg(target_os = "windows")]
fn reg_sz(subkey: &str, value: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let to_wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let subkey_w = to_wide(subkey);
    let value_w = to_wide(value);
    let mut bytes: u32 = 0;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey_w.as_ptr(),
            value_w.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut bytes,
        )
    };
    if status != 0 || bytes == 0 {
        return None;
    }
    let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey_w.as_ptr(),
            value_w.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let text = String::from_utf16_lossy(&buf[..len]).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

#[cfg(target_os = "linux")]
fn platform_fast() -> (String, String, u64) {
    let os_version = std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|text| parse_os_release(&text))
        .unwrap_or_else(|| "Linux".to_owned());
    let cpu =
        std::fs::read_to_string("/proc/cpuinfo").ok().and_then(|text| parse_proc_cpuinfo(&text)).unwrap_or_default();
    let memory_mb =
        std::fs::read_to_string("/proc/meminfo").ok().and_then(|text| parse_proc_meminfo_mb(&text)).unwrap_or(0);
    (os_version, cpu, memory_mb)
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn platform_fast() -> (String, String, u64) {
    (env::consts::OS.to_owned(), String::new(), 0)
}

#[allow(dead_code)]
fn format_windows_version(build: u32, display_ver: &str, product: &str) -> String {
    let base = if build >= 22_000 {
        "Windows 11"
    } else if build >= 10_000 {
        "Windows 10"
    } else if !product.trim().is_empty() {
        product.trim()
    } else {
        "Windows"
    };
    let ver = display_ver.trim();
    if !ver.is_empty() && !base.contains(ver) { format!("{base} {ver}") } else { base.to_owned() }
}

#[allow(dead_code)]
fn parse_os_release(content: &str) -> Option<String> {
    for key in ["PRETTY_NAME=", "NAME="] {
        for line in content.lines() {
            if let Some(rest) = line.trim().strip_prefix(key) {
                let value = rest.trim().trim_matches('"').trim_matches('\'').trim();
                if !value.is_empty() {
                    return Some(value.to_owned());
                }
            }
        }
    }
    None
}

#[allow(dead_code)]
fn parse_proc_cpuinfo(content: &str) -> Option<String> {
    for field in ["model name", "Hardware", "Processor"] {
        for line in content.lines() {
            let Some((k, v)) = line.split_once(':') else { continue };
            if k.trim().eq_ignore_ascii_case(field) {
                let name = v.trim();
                if !name.is_empty() {
                    return Some(name.to_owned());
                }
            }
        }
    }
    None
}

#[allow(dead_code)]
fn parse_proc_meminfo_mb(content: &str) -> Option<u64> {
    for line in content.lines() {
        let Some(rest) = line.strip_prefix("MemTotal:") else { continue };
        let kb = rest.split_whitespace().next()?.parse::<u64>().ok()?;
        return Some(kb / 1024);
    }
    None
}

#[allow(dead_code)]
fn parse_nvidia_smi(output: &str) -> Vec<MachineGpu> {
    output
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return None;
            }
            let (name, vram) = match trimmed.rsplit_once(',') {
                Some((n, m)) => (n.trim(), m.trim().parse::<u64>().unwrap_or(0)),
                None => (trimmed, 0),
            };
            (!name.is_empty()).then(|| MachineGpu { name: name.to_owned(), vram_mb: vram })
        })
        .collect()
}

#[allow(dead_code)]
fn parse_windows_gpus_json(output: &str) -> Vec<MachineGpu> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(output.trim()) else {
        return Vec::new();
    };
    let items: Vec<&serde_json::Value> = match &val {
        serde_json::Value::Array(arr) => arr.iter().collect(),
        serde_json::Value::Object(_) => vec![&val],
        _ => return Vec::new(),
    };
    let mut seen = BTreeSet::new();
    let mut gpus = Vec::new();
    for item in items {
        let Some(name) = item["Name"].as_str().map(str::trim).filter(|s| !s.is_empty()) else { continue };
        let lower = name.to_ascii_lowercase();
        if lower.contains("microsoft basic display") || lower.contains("remote display") || lower.contains("indirect") {
            continue;
        }
        if !seen.insert(name.to_owned()) {
            continue;
        }
        // Win32_VideoController.AdapterRAM is a 32-bit unsigned integer, so GPUs with >= 4 GiB
        // clamp near u32::MAX; omit VRAM in that case rather than reporting a bogus 4 GB.
        let raw_bytes = item["AdapterRAM"].as_u64().unwrap_or(0);
        let vram_mb = if raw_bytes > 0 && raw_bytes < 4_293_918_720 { raw_bytes / (1024 * 1024) } else { 0 };
        gpus.push(MachineGpu { name: name.to_owned(), vram_mb });
    }
    gpus
}

#[allow(dead_code)]
fn parse_macos_displays_json(output: &str) -> Vec<MachineGpu> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(output.trim()) else {
        return Vec::new();
    };
    let Some(items) = val["SPDisplaysDataType"].as_array() else {
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    let mut gpus = Vec::new();
    for item in items {
        let Some(name) = item["sppci_model"].as_str().map(str::trim).filter(|s| !s.is_empty()) else { continue };
        if !seen.insert(name.to_owned()) {
            continue;
        }
        let vram_mb = item["spdisplays_vram"]
            .as_str()
            .or_else(|| item["spdisplays_vram_shared"].as_str())
            .and_then(parse_vram_text)
            .unwrap_or(0);
        gpus.push(MachineGpu { name: name.to_owned(), vram_mb });
    }
    gpus
}

#[allow(dead_code)]
fn parse_vram_text(raw: &str) -> Option<u64> {
    let mut parts = raw.split_whitespace();
    let num: u64 = parts.next()?.parse().ok()?;
    let unit = parts.next().unwrap_or_default().to_ascii_lowercase();
    if unit.starts_with("gb") {
        Some(num * 1024)
    } else if unit.starts_with("mb") {
        Some(num)
    } else {
        None
    }
}

fn probe_gpus_and_accel(info: &MachineInfo) -> (Vec<MachineGpu>, BTreeSet<String>) {
    let mut caps = BTreeSet::new();
    let mut gpus = Vec::new();

    #[cfg(target_os = "macos")]
    {
        if info.arch == "arm64" || info.cpu.to_ascii_lowercase().contains("apple") {
            caps.insert("metal".to_owned());
        }
        if let Some(out) = run_quiet("system_profiler", &["SPDisplaysDataType", "-json"], PROBE_TIMEOUT) {
            let found = parse_macos_displays_json(&out);
            if !found.is_empty() {
                caps.insert("metal".to_owned());
                // Avoid repeating "Apple M3 Max" as GPU when the CPU brand already names it and
                // VRAM is unified (0); keep discrete or distinctly-named GPUs.
                let cpu_lower = info.cpu.to_ascii_lowercase();
                for gpu in found {
                    if gpu.vram_mb == 0 && gpu.name.to_ascii_lowercase() == cpu_lower {
                        continue;
                    }
                    gpus.push(gpu);
                }
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = info;
        if let Some(nvidia_bin) = find_on_path("nvidia-smi")
            && let Some(out) = run_quiet(
                &nvidia_bin,
                &["--query-gpu=name,memory.total", "--format=csv,noheader,nounits"],
                PROBE_TIMEOUT,
            )
        {
            let found = parse_nvidia_smi(&out);
            if !found.is_empty() {
                caps.insert("cuda".to_owned());
                gpus = found;
            }
        }
    }

    #[cfg(target_os = "windows")]
    if gpus.is_empty() {
        let shell = find_on_path("pwsh").or_else(|| find_on_path("powershell"));
        if let Some(shell) = shell
            && let Some(out) = run_quiet(
                &shell,
                &[
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "Get-CimInstance Win32_VideoController | Select-Object Name,AdapterRAM | ConvertTo-Json -Compress",
                ],
                PROBE_TIMEOUT,
            )
        {
            gpus = parse_windows_gpus_json(&out);
        }
    }

    (gpus, caps)
}

fn probe_capabilities(caps: &mut BTreeSet<String>) {
    if find_on_path("docker").is_some() {
        caps.insert("docker".to_owned());
    }
    if has_android_sdk() {
        caps.insert("android-emu".to_owned());
    }
    #[cfg(target_os = "macos")]
    if Path::new("/Applications/Xcode.app").exists()
        || run_quiet("xcode-select", &["-p"], PROBE_TIMEOUT).is_some_and(|p| p.contains("Xcode.app"))
    {
        caps.insert("ios-sim".to_owned());
    }
}

fn has_android_sdk() -> bool {
    if find_on_path("adb").is_some() {
        return true;
    }
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Ok(root) = env::var(var)
            && adb_in(Path::new(&root)).exists()
        {
            return true;
        }
    }
    if let Some(home) = env::var_os("HOME").or_else(|| env::var_os("LOCALAPPDATA")) {
        let base = PathBuf::from(home);
        #[cfg(target_os = "macos")]
        if adb_in(&base.join("Library/Android/sdk")).exists() {
            return true;
        }
        #[cfg(target_os = "windows")]
        if adb_in(&base.join("Android\\Sdk")).exists() {
            return true;
        }
        #[cfg(target_os = "linux")]
        if adb_in(&base.join("Android/Sdk")).exists() {
            return true;
        }
    }
    false
}

fn adb_in(sdk_root: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        sdk_root.join("platform-tools").join("adb.exe")
    }
    #[cfg(not(target_os = "windows"))]
    {
        sdk_root.join("platform-tools").join("adb")
    }
}

pub(super) fn find_on_path(binary: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(target_os = "windows")]
        if !binary.to_ascii_lowercase().ends_with(".exe") {
            let exe = dir.join(format!("{binary}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

pub(super) fn run_quiet(program: impl AsRef<std::ffi::OsStr>, args: &[&str], timeout: Duration) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let bytes = reader.join().ok()?;
                let text = String::from_utf8_lossy(&bytes).trim().to_owned();
                return (!text.is_empty()).then_some(text);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_fast_reports_current_host_basics() {
        let info = detect_fast();
        assert!(!info.os_version.is_empty());
        assert!(!info.arch.is_empty());
        assert!(info.cores > 0);
        assert!(info.memory_mb > 0);
    }

    #[test]
    fn parses_linux_and_windows_and_gpu_outputs() {
        assert_eq!(
            parse_os_release("NAME=\"Ubuntu\"\nPRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\n"),
            Some("Ubuntu 24.04.1 LTS".into())
        );
        assert_eq!(
            parse_proc_cpuinfo("processor\t: 0\nmodel name\t: AMD EPYC 7763 64-Core Processor\n"),
            Some("AMD EPYC 7763 64-Core Processor".into())
        );
        assert_eq!(parse_proc_meminfo_mb("MemTotal:       65802488 kB\nMemFree: 1000 kB\n"), Some(64_260));
        assert_eq!(format_windows_version(26_100, "24H2", "Windows 10 Pro"), "Windows 11 24H2");
        assert_eq!(format_windows_version(19_045, "22H2", "Windows 10 Pro"), "Windows 10 22H2");

        let gpus = parse_nvidia_smi("NVIDIA GeForce RTX 4090, 24564\nNVIDIA RTX A4000, 16376\n");
        assert_eq!(
            gpus,
            vec![
                MachineGpu { name: "NVIDIA GeForce RTX 4090".into(), vram_mb: 24_564 },
                MachineGpu { name: "NVIDIA RTX A4000".into(), vram_mb: 16_376 },
            ]
        );

        let win_gpus = parse_windows_gpus_json(
            r#"[{"Name":"Microsoft Basic Display Adapter","AdapterRAM":0},{"Name":"AMD Radeon RX 7900 XTX","AdapterRAM":4293918720},{"Name":"Intel UHD Graphics 770","AdapterRAM":1073741824}]"#,
        );
        assert_eq!(
            win_gpus,
            vec![
                MachineGpu { name: "AMD Radeon RX 7900 XTX".into(), vram_mb: 0 },
                MachineGpu { name: "Intel UHD Graphics 770".into(), vram_mb: 1024 },
            ]
        );

        let mac_gpus = parse_macos_displays_json(
            r#"{"SPDisplaysDataType":[{"sppci_model":"AMD Radeon Pro W6800X","spdisplays_vram":"32 GB"}]}"#,
        );
        assert_eq!(mac_gpus, vec![MachineGpu { name: "AMD Radeon Pro W6800X".into(), vram_mb: 32_768 }]);
    }
}
