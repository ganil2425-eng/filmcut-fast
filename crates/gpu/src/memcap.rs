//! GPU VRAM back-pressure and upload-cache budgeting.
//!
//! Keeps FilmCraft within a safe VRAM ceiling on hybrid and 4 GiB laptops (for example an RTX 2050
//! 4 GiB discrete GPU, capping FilmCraft at 2.5 GiB total / 1.0 GiB upload cache so Windows keeps
//! ~1.5 GiB of headroom and never stalls over PCIe into shared system RAM).
//!
//! Zero `unsafe` code; `FILMCRAFT_GPU_MEMCAP_MB` (0 = off) and `FILMCRAFT_GPU_UPLOAD_MB` override
//! the computed defaults.

#[cfg(any(target_os = "linux", test))]
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

const EVERY: u64 = 8;
const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

const MEMCAP_ENV: &str = "FILMCRAFT_GPU_MEMCAP_MB";
const UPLOAD_ENV: &str = "FILMCRAFT_GPU_UPLOAD_MB";

/// Default GPU upload cache budget when VRAM size is unknown (1.0 GiB: safe on 4 GiB laptops).
const UPLOAD_DEFAULT: u64 = GIB;

/// Maximum wait duration when draining in-flight GPU work for memory reclamation.
const WAIT_TIMEOUT: Duration = Duration::from_secs(4);

pub(crate) struct MemCap {
    cap: u64,
    upload: usize,
    hysteresis: u64,
    calls: AtomicU64,
    waits: AtomicU64,
    floor: AtomicU64,
    warned: AtomicBool,
    waiting: AtomicBool,
    peak: AtomicU64,
    vram_bytes: Option<u64>,
}

impl MemCap {
    pub(crate) fn new(info: Option<&wgpu::AdapterInfo>) -> Self {
        let env = std::env::var(MEMCAP_ENV).ok();
        let upload = std::env::var(UPLOAD_ENV).ok();
        let (device_type, detected_vram) = match info {
            Some(i) => (i.device_type, vram(i)),
            None => (wgpu::DeviceType::DiscreteGpu, None),
        };
        Self::from_envs(env.as_deref(), upload.as_deref(), device_type, detected_vram)
    }

    pub(crate) fn from_envs(cap_var: Option<&str>, upload_var: Option<&str>, device_type: wgpu::DeviceType, vram_bytes: Option<u64>) -> Self {
        let mut upload = upload_budget(upload_var, device_type, vram_bytes);
        let cap = match explicit_cap(cap_var) {
            Some(cap) => {
                if cap > 0 && explicit_upload(upload_var).is_none() {
                    upload = upload.min((cap / 2).max(UPLOAD_DEFAULT / 2));
                }
                cap
            }
            None => {
                let cap = default_cap_for(device_type, vram_bytes, upload);
                if let Some(v) = cap_var {
                    log::warn!(target: "filmcraft_gpu", "{MEMCAP_ENV}={v:?} is not a whole number of MiB: using {} MiB", cap / MIB);
                }
                cap
            }
        };
        Self {
            cap,
            upload: usize::try_from(upload).unwrap_or(usize::MAX),
            hysteresis: default_hysteresis(cap),
            calls: AtomicU64::new(0),
            waits: AtomicU64::new(0),
            floor: AtomicU64::new(0),
            warned: AtomicBool::new(false),
            waiting: AtomicBool::new(false),
            peak: AtomicU64::new(0),
            vram_bytes,
        }
    }

    pub(crate) fn cap(&self) -> u64 {
        self.cap
    }

    pub(crate) fn upload_budget(&self) -> usize {
        self.upload
    }

    pub(crate) fn vram_bytes(&self) -> Option<u64> {
        self.vram_bytes
    }

    pub(crate) fn note(&self, allocated: u64) {
        self.peak.fetch_max(allocated, Relaxed);
    }

    pub(crate) fn peak(&self) -> u64 {
        self.peak.load(Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn waits(&self) -> u64 {
        self.waits.load(Relaxed)
    }

    pub(crate) fn due(&self) -> bool {
        self.cap != 0 && self.calls.fetch_add(1, Relaxed).is_multiple_of(EVERY)
    }

    /// Whether `allocated` bytes with `kept` non-reclaimable bytes should drain queued GPU work.
    /// Only one caller waits at a time (`waiting` guard) to prevent a thundering-herd stall.
    pub(crate) fn should_wait(&self, allocated: u64, kept: u64) -> bool {
        if self.cap == 0 || allocated <= self.cap {
            self.floor.store(0, Relaxed);
            self.waiting.store(false, Relaxed);
            return false;
        }
        if kept > self.cap && !self.warned.swap(true, Relaxed) {
            log::warn!(
                target: "filmcraft_gpu",
                "gpu: {} MiB kept by upload cache/pool exceeds {} MiB VRAM cap ({MEMCAP_ENV} overrides)",
                kept >> 20,
                self.cap >> 20,
            );
        }
        let reclaimable = allocated.saturating_sub(kept);
        let floor = self.floor.load(Relaxed);
        if reclaimable < floor {
            self.floor.store(reclaimable, Relaxed);
            self.waiting.store(false, Relaxed);
            return false;
        }
        if reclaimable < floor.saturating_add(self.hysteresis) {
            return false;
        }
        if self.waiting.swap(true, Relaxed) {
            return false;
        }
        true
    }

    pub(crate) fn record_wait(&self, allocated_after: u64, kept_after: u64) {
        self.floor.store(allocated_after.saturating_sub(kept_after), Relaxed);
        self.waiting.store(false, Relaxed);
        let n = self.waits.fetch_add(1, Relaxed);
        if n == 0 {
            log::info!("gpu: allocator reached {} MiB VRAM cap; draining finished GPU submissions", self.cap >> 20);
        }
    }

    pub(crate) fn wait_timeout(&self) -> Duration {
        WAIT_TIMEOUT
    }
}

fn explicit_cap(var: Option<&str>) -> Option<u64> {
    var?.trim().parse::<u64>().ok()?.checked_mul(MIB)
}

fn explicit_upload(var: Option<&str>) -> Option<u64> {
    var?.trim().parse::<u64>().ok().and_then(|mb| mb.checked_mul(MIB)).filter(|&b| b > 0)
}

fn upload_budget(var: Option<&str>, t: wgpu::DeviceType, vram: Option<u64>) -> u64 {
    let default = match t {
        // On <= 4 GiB discrete cards (e.g. RTX 2050): 1 GiB upload cache leaves room for FX targets & OS.
        wgpu::DeviceType::DiscreteGpu => vram.map_or(UPLOAD_DEFAULT, |v| if v <= 4 * GIB { v / 4 } else { (v / 8) * 3 }),
        _ => 768 * MIB,
    };
    if let Some(v) = var
        && explicit_upload(var).is_none()
        && v.trim() != "0"
    {
        log::warn!(target: "filmcraft_gpu", "{UPLOAD_ENV}={v:?} is invalid: using {} MiB", default / MIB);
    }
    explicit_upload(var).unwrap_or(default)
}

fn default_cap_for(t: wgpu::DeviceType, vram: Option<u64>, upload: u64) -> u64 {
    let base = default_cap(t, vram);
    let cap = base.saturating_add(upload.saturating_sub(UPLOAD_DEFAULT));
    match vram {
        Some(v) if t == wgpu::DeviceType::DiscreteGpu => {
            let limit = if v <= 4 * GIB { (v / 8).saturating_mul(5) } else { (v / 4).saturating_mul(3) };
            cap.min(limit).max(base)
        }
        _ => cap,
    }
}

/// 2.5 GiB on 4 GiB discrete cards (5/8 of VRAM), leaving 1.5 GiB for Windows/display.
fn default_cap(t: wgpu::DeviceType, vram: Option<u64>) -> u64 {
    match t {
        wgpu::DeviceType::DiscreteGpu => vram.map_or(2 * GIB + 512 * MIB, |v| {
            if v <= 4 * GIB { (v / 8).saturating_mul(5) } else { (v / 4).saturating_mul(3).min(4 * GIB) }
        }),
        _ => 2 * GIB,
    }
}

fn default_hysteresis(cap: u64) -> u64 {
    (cap / 16).clamp(64 * MIB, 256 * MIB)
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const NVIDIA: u32 = 0x10de;

fn vram(info: &wgpu::AdapterInfo) -> Option<u64> {
    if info.device_type != wgpu::DeviceType::DiscreteGpu {
        return None;
    }
    #[cfg(target_os = "linux")]
    let bytes = vram_in_sysfs(Path::new("/sys/class/drm"), info.vendor, info.device, &info.device_pci_bus_id);
    #[cfg(not(target_os = "linux"))]
    let bytes: Option<u64> = None;

    #[cfg(not(target_arch = "wasm32"))]
    let bytes = bytes.or_else(|| {
        if info.vendor == NVIDIA {
            nvidia_smi_output().and_then(|out| vram_from_nvidia_smi(out, info.device, &info.device_pci_bus_id))
        } else {
            None
        }
    });
    #[cfg(all(windows, not(target_arch = "wasm32")))]
    let bytes = bytes.or_else(|| vram_from_windows_reg(info.vendor, info.device));

    if let Some(b) = bytes {
        log::info!(target: "filmcraft_gpu", "gpu {}: {} MiB VRAM detected", info.name, b >> 20);
    }
    bytes
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn vram_in_sysfs(drm: &Path, vendor: u32, device: u32, bus: &str) -> Option<u64> {
    let id = |path: &Path| std::fs::read_to_string(path).ok().and_then(|s| u32::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok());
    let slot = |dev: &Path| {
        std::fs::read_to_string(dev.join("uevent"))
            .ok()?
            .lines()
            .find_map(|l| l.strip_prefix("PCI_SLOT_NAME=").map(|s| s.trim().to_ascii_lowercase()))
    };
    let mut cards: Vec<_> = std::fs::read_dir(drm)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("card") && !n.contains('-')))
        .collect();
    cards.sort();
    let found: Vec<(Option<String>, u64)> = cards
        .iter()
        .filter_map(|card| {
            let dev = card.join("device");
            if id(&dev.join("vendor")) != Some(vendor) || id(&dev.join("device")) != Some(device) {
                return None;
            }
            let bytes = std::fs::read_to_string(dev.join("mem_info_vram_total")).ok()?.trim().parse::<u64>().ok().filter(|&b| b > 0)?;
            Some((slot(&dev), bytes))
        })
        .collect();
    let bus = bus.trim().to_ascii_lowercase();
    found.iter().find(|(s, _)| !bus.is_empty() && s.as_deref() == Some(bus.as_str())).map(|&(_, b)| b).or_else(|| found.iter().map(|&(_, b)| b).min())
}

#[cfg(not(target_arch = "wasm32"))]
fn nvidia_smi_output() -> Option<&'static str> {
    static OUTPUT: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    OUTPUT
        .get_or_init(|| run_no_window("nvidia-smi", &["--query-gpu=pci.bus_id,pci.device_id,memory.total", "--format=csv,noheader,nounits"], Duration::from_secs(2)))
        .as_deref()
}

#[cfg(all(windows, not(target_arch = "wasm32")))]
fn vram_from_windows_reg(vendor: u32, device: u32) -> Option<u64> {
    static REG_TEXT: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let text = REG_TEXT
        .get_or_init(|| {
            run_no_window(
                "reg",
                &["query", r"HKLM\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}", "/s"],
                Duration::from_secs(2),
            )
        })
        .as_deref()?;
    parse_windows_reg_vram(text, vendor, device)
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn parse_windows_reg_vram(text: &str, vendor: u32, device: u32) -> Option<u64> {
    let want = format!("ven_{vendor:04x}&dev_{device:04x}");
    let mut best: Option<u64> = None;
    let mut matched_block = false;
    let mut block_mem: Option<u64> = None;
    let commit = |best: &mut Option<u64>, matched: bool, mem: Option<u64>| {
        if matched && let Some(b) = mem.filter(|&b| b > 0) {
            *best = Some(best.map_or(b, |cur| cur.min(b)));
        }
    };
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() {
            commit(&mut best, matched_block, block_mem);
            matched_block = false;
            block_mem = None;
            continue;
        }
        let low = t.to_ascii_lowercase();
        if low.starts_with("matchingdeviceid") && low.contains(&want) {
            matched_block = true;
        } else if low.starts_with("hardwareinformation.qwmemorysize") {
            let val = t.split_whitespace().last().unwrap_or("");
            block_mem = if let Some(hex) = val.strip_prefix("0x").or_else(|| val.strip_prefix("0X")) {
                u64::from_str_radix(hex, 16).ok()
            } else {
                val.parse::<u64>().ok()
            };
        }
    }
    commit(&mut best, matched_block, block_mem);
    best
}

#[cfg(not(target_arch = "wasm32"))]
fn run_no_window(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new().name("gpu-vram-probe".into()).spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.take(64 * 1024).read_to_end(&mut buf);
        let _ = tx.send(String::from_utf8(buf).ok());
    });
    let start = std::time::Instant::now();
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
    rx.recv_timeout(timeout.saturating_sub(start.elapsed())).ok().flatten()
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
fn vram_from_nvidia_smi(output: &str, device: u32, bus: &str) -> Option<u64> {
    let want_bus = bus.trim().to_ascii_lowercase();
    let mut entries = Vec::new();
    for line in output.lines() {
        let mut parts = line.split(',').map(str::trim);
        let Some(b) = parts.next() else { continue };
        let Some(dev_str) = parts.next() else { continue };
        let Some(mib_str) = parts.next() else { continue };
        let dev_hex = dev_str.trim_start_matches("0x").trim_start_matches("0X");
        let Ok(dev_full) = u32::from_str_radix(dev_hex, 16) else { continue };
        // nvidia-smi reports `(device << 16) | vendor`; extract upper 16 bits.
        let dev_id = dev_full >> 16;
        let Ok(mib) = mib_str.parse::<u64>() else { continue };
        if dev_id == device && mib > 0 {
            entries.push((b.to_ascii_lowercase(), mib * MIB));
        }
    }
    if !want_bus.is_empty()
        && let Some((_, bytes)) = entries.iter().find(|(b, _)| b.ends_with(&want_bus) || want_bus.ends_with(b.as_str()))
    {
        return Some(*bytes);
    }
    entries.iter().map(|(_, b)| *b).min()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtx_2050_4gb_gets_2_5_gib_cap_and_1_gib_upload_budget() {
        let cap = MemCap::from_envs(None, None, wgpu::DeviceType::DiscreteGpu, Some(4 * GIB));
        assert_eq!(cap.upload_budget(), GIB as usize);
        assert_eq!(cap.cap(), 2 * GIB + 512 * MIB);
    }

    #[test]
    fn should_wait_uses_single_waiter_guard() {
        let cap = MemCap::from_envs(Some("1024"), None, wgpu::DeviceType::DiscreteGpu, Some(4 * GIB));
        assert!(!cap.should_wait(900 * MIB, 100 * MIB));
        assert!(cap.should_wait(1200 * MIB, 100 * MIB));
        // Second concurrent frame must not thundering-herd wait.
        assert!(!cap.should_wait(1200 * MIB, 100 * MIB));
        cap.record_wait(1000 * MIB, 100 * MIB);
        assert_eq!(cap.waits(), 1);
    }

    #[test]
    fn parses_nvidia_smi_and_windows_registry() {
        let smi = "00000000:01:00.0, 0x25AD10DE, 4096\n";
        assert_eq!(vram_from_nvidia_smi(smi, 0x25AD, "0000:01:00.0"), Some(4096 * MIB));
        let reg = "\
HKEY_LOCAL_MACHINE\\...\\0001\n\
    MatchingDeviceId    REG_SZ    PCI\\VEN_10DE&DEV_25AD&SUBSYS_0000\n\
    HardwareInformation.qwMemorySize    REG_QWORD    0x100000000\n\
";
        assert_eq!(parse_windows_reg_vram(reg, 0x10DE, 0x25AD), Some(4 * GIB));
    }
}
