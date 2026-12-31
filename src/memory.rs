//! Peak resident memory over the lifetime of this process, including prior batch rows.
pub(crate) fn peak_mib() -> Option<f64> {
    peak_bytes().map(|bytes| (bytes as f64 * 100.0 / 1_048_576.0).round() / 100.0)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn peak_bytes() -> Option<u64> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage initializes the caller's rusage only on success.
    let rss = unsafe {
        if libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) != 0 {
            return None;
        }
        usage.assume_init().ru_maxrss
    };
    let unit = if cfg!(target_os = "macos") { 1 } else { 1024 };
    u64::try_from(rss).ok()?.checked_mul(unit)
}

#[cfg(windows)]
fn peak_bytes() -> Option<u64> {
    use windows_sys::Win32::System::{
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::GetCurrentProcess,
    };
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = std::mem::size_of_val(&counters) as u32;
    // SAFETY: the pseudo-handle is valid for this process, the buffer has exactly size bytes.
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
    (ok != 0).then_some(counters.PeakWorkingSetSize as u64)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn peak_bytes() -> Option<u64> {
    None
}
