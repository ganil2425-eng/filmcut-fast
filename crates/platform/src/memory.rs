//! Host system memory detection and budget calibration.
//!
//! Reads `/proc/meminfo` on Linux and `Win32_OperatingSystem` on Windows (cached/throttled with
//! `CREATE_NO_WINDOW` and zero `unsafe`, keeping non-media OS FFI out of `crates/platform`,
//! ADR 0001).

#[cfg(target_os = "windows")]
use std::time::{Duration, Instant};

#[cfg(target_os = "windows")]
fn query_windows_memory() -> Option<(u64, u64)> {
    use std::io::Read;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = Command::new("powershell");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "$o=Get-CimInstance Win32_OperatingSystem; \"$($o.TotalVisibleMemorySize) $($o.FreePhysicalMemory)\"",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .creation_flags(CREATE_NO_WINDOW);
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new().name("fc-mem-probe".into()).spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.take(1024).read_to_end(&mut buf);
        let _ = tx.send(String::from_utf8(buf).ok());
    });
    let start = Instant::now();
    let timeout = Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(st)) if st.success() => break,
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let text = rx.recv_timeout(timeout.saturating_sub(start.elapsed())).ok().flatten()?;
    let mut it = text.split_whitespace().filter_map(|v| v.parse::<u64>().ok());
    let total_kb = it.next()?;
    let free_kb = it.next()?;
    Some((total_kb.saturating_mul(1024), free_kb.saturating_mul(1024)))
}

#[cfg(target_os = "windows")]
fn cached_windows_memory() -> Option<(u64, u64)> {
    use std::sync::{Mutex, PoisonError};
    static CACHE: Mutex<Option<(Instant, Option<(u64, u64)>)>> = Mutex::new(None);
    let mut guard = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    let now = Instant::now();
    if let Some((at, val)) = *guard
        && now.saturating_duration_since(at) < Duration::from_secs(30)
    {
        return val;
    }
    let val = query_windows_memory();
    *guard = Some((now, val));
    val
}

/// Query the host machine's total physical memory in bytes, if available.
#[cfg(target_os = "linux")]
pub fn total_physical_memory() -> Option<u64> {
    let content = std::fs::read_to_string("/proc/meminfo").ok()?;
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb.saturating_mul(1024));
        }
    }
    None
}

#[cfg(target_os = "windows")]
pub fn total_physical_memory() -> Option<u64> {
    static TOTAL: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *TOTAL.get_or_init(|| cached_windows_memory().map(|(total, _)| total))
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
pub fn total_physical_memory() -> Option<u64> {
    None
}

/// Query physical memory available for new work in bytes, when the host can report it.
#[cfg(target_os = "linux")]
pub fn available_physical_memory() -> Option<u64> {
    let content = std::fs::read_to_string("/proc/meminfo").ok()?;
    content
        .lines()
        .find_map(|line| line.strip_prefix("MemAvailable:"))
        .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
        .map(|kb| kb.saturating_mul(1024))
}

#[cfg(target_os = "windows")]
pub fn available_physical_memory() -> Option<u64> {
    cached_windows_memory().map(|(_, free)| free)
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
pub fn available_physical_memory() -> Option<u64> {
    None
}

/// Whether available host RAM is low (< 10% of total or < 1 GiB).
pub fn is_low_memory(total_bytes: u64, available_bytes: u64) -> bool {
    let threshold = (total_bytes / 10).max(1 << 30);
    total_bytes > 0 && available_bytes < threshold
}

/// Compute a recommended GOP frame cache budget (in bytes) scaled to total physical RAM.
///
/// Default base budget is 1 GiB (`filmcraft_codecs::FRAME_BUDGET`).
/// On hosts with >= 32 GiB RAM (threshold at 30.0 GiB), scaled to 2.5 GiB.
/// On hosts with >= 16 GiB RAM (threshold at 14.0 GiB), scaled to 1.5 GiB.
/// On 32-bit/WASM targets or systems with < 16 GiB, kept at 1.0 GiB.
pub fn default_frame_budget_for_ram(total_bytes: u64) -> usize {
    if usize::BITS <= 32 {
        return filmcraft_codecs::FRAME_BUDGET;
    }
    let gib = total_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let budget_bytes: u64 = if gib >= 30.0 {
        5 * (512 * 1024 * 1024)
    } else if gib >= 14.0 {
        3 * (512 * 1024 * 1024)
    } else {
        1024 * 1024 * 1024
    };
    budget_bytes.min(usize::MAX as u64) as usize
}

/// Compute dynamic cache budgets `(gop_bytes, monitor_cache_bytes)` respecting `ram_reserved_gb`
/// (e.g. reserving 8 GiB for Windows on a 16 GiB laptop leaves 8 GiB for FilmCraft).
pub fn cache_budgets_for_system(total_bytes: u64, ram_reserved_gb: u32, requested_monitor_bytes: usize, low_memory: bool) -> (usize, usize) {
    if usize::BITS <= 32 {
        return (filmcraft_codecs::FRAME_BUDGET, requested_monitor_bytes.min(512 << 20));
    }
    let reserved = u64::from(ram_reserved_gb) << 30;
    let app_room = total_bytes.saturating_sub(reserved).max(512 << 20);
    // Reserve ~25% of app room for undo, UI, audio & staging buffers; caches share the remaining 75%.
    let mut cache_pool = (app_room / 4).saturating_mul(3);
    if low_memory {
        cache_pool /= 2;
    }
    let gop_cap = (cache_pool / 2).clamp(256 << 20, 3u64 << 30);
    let monitor_cap = (cache_pool.saturating_sub(gop_cap)).max(128 << 20);
    let monitor_bytes = (requested_monitor_bytes as u64).min(monitor_cap).max(64 << 20);
    (gop_cap.min(usize::MAX as u64) as usize, monitor_bytes.min(usize::MAX as u64) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ram_scaled_budget_calculations() {
        if usize::BITS <= 32 {
            assert_eq!(default_frame_budget_for_ram(32 * 1024 * 1024 * 1024), filmcraft_codecs::FRAME_BUDGET);
            return;
        }
        assert_eq!(default_frame_budget_for_ram(8 * 1024 * 1024 * 1024), 1 << 30);
        let gib_13_9 = (13.9 * 1024.0 * 1024.0 * 1024.0) as u64;
        assert_eq!(default_frame_budget_for_ram(gib_13_9), 1 << 30);
        let gib_14_0 = (14.0 * 1024.0 * 1024.0 * 1024.0) as u64;
        assert_eq!(default_frame_budget_for_ram(gib_14_0), 3 << 29);
        assert_eq!(default_frame_budget_for_ram(16 * 1024 * 1024 * 1024), 3 << 29);
        let gib_29_9 = (29.9 * 1024.0 * 1024.0 * 1024.0) as u64;
        assert_eq!(default_frame_budget_for_ram(gib_29_9), 3 << 29);
        let gib_30_0 = (30.0 * 1024.0 * 1024.0 * 1024.0) as u64;
        assert_eq!(default_frame_budget_for_ram(gib_30_0), (5u64 << 29).min(usize::MAX as u64) as usize);
        assert_eq!(default_frame_budget_for_ram(32 * 1024 * 1024 * 1024), (5u64 << 29).min(usize::MAX as u64) as usize);
        assert_eq!(default_frame_budget_for_ram(64 * 1024 * 1024 * 1024), (5u64 << 29).min(usize::MAX as u64) as usize);
    }

    #[test]
    fn reserved_ram_budget_leaves_8gb_for_windows_on_16gb_laptop() {
        if usize::BITS <= 32 {
            return;
        }
        let total = 16u64 << 30;
        let (gop, monitor) = cache_budgets_for_system(total, 8, 1536 << 20, false);
        assert_eq!(gop, 3 << 30);
        assert_eq!(monitor, 1536 << 20);
        assert!((gop + monitor) as u64 <= 8u64 << 30);

        let (gop_low, monitor_low) = cache_budgets_for_system(total, 8, 1536 << 20, true);
        assert!(gop_low < gop);
        assert!(monitor_low <= monitor);
    }
}
