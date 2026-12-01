//! Resident set size of the current process.
//!
//! `used_memory` is CrabCache's own accounting of stored keys. `used_memory_rss` is the operating
//! system's view of the physical memory charged to this process. Platforms without a supported
//! query return 0 instead of panicking.

/// Bytes of physical memory currently charged to this process.
///
/// * Linux: `VmRSS` from `/proc/self/status` (kibibytes), falling back to the resident page count
///   in `/proc/self/statm` (assumes a 4 KiB page, the size on the architectures CrabCache ships).
/// * macOS: `resident_size` from `mach_task_basic_info` (`MACH_TASK_BASIC_INFO`).
/// * Other operating systems: `0`.
pub fn resident_size() -> u64 {
    os_resident_size()
}

#[cfg(target_os = "linux")]
fn os_resident_size() -> u64 {
    if let Ok(text) = std::fs::read_to_string("/proc/self/status") {
        if let Some(bytes) = parse_status_vm_rss(&text) {
            return bytes;
        }
    }
    linux_statm_rss().unwrap_or(0)
}

#[cfg(target_os = "linux")]
fn linux_statm_rss() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = text.split_whitespace().nth(1)?.parse().ok()?;
    // `/proc/self/statm` counts pages. CrabCache's Linux targets use 4 KiB pages.
    Some(pages.saturating_mul(4096))
}

#[cfg(target_os = "macos")]
fn os_resident_size() -> u64 {
    // `mach/task_info.h`: MACH_TASK_BASIC_INFO is flavor 20. `resident_size` is a
    // `mach_vm_size_t` (bytes), unlike the older `TASK_BASIC_INFO` which is 32-bit on some ABIs.
    const MACH_TASK_BASIC_INFO: u32 = 20;

    #[repr(C)]
    struct MachTaskBasicInfo {
        virtual_size: u64,
        resident_size: u64,
        resident_size_max: u64,
        user_time_sec: i32,
        user_time_usec: i32,
        system_time_sec: i32,
        system_time_usec: i32,
        policy: i32,
        suspend_count: i32,
    }

    const _: () = assert!(std::mem::size_of::<MachTaskBasicInfo>() == 48);

    unsafe extern "C" {
        // `mach_task_self()` is a macro for this libSystem symbol.
        static mach_task_self_: u32;
        fn task_info(
            target_task: u32,
            flavor: u32,
            task_info_out: *mut i32,
            task_info_count: *mut u32,
        ) -> i32;
    }

    let mut info = std::mem::MaybeUninit::<MachTaskBasicInfo>::uninit();
    let mut count = (std::mem::size_of::<MachTaskBasicInfo>() / std::mem::size_of::<u32>()) as u32;
    // SAFETY: `mach_task_self_` is the current task port. `task_info` writes at most `count`
    // natural words into `info`, which is exactly the `MACH_TASK_BASIC_INFO` layout. A non-zero
    // return leaves `info` uninitialized and we discard it.
    let rc = unsafe {
        task_info(
            mach_task_self_,
            MACH_TASK_BASIC_INFO,
            info.as_mut_ptr().cast(),
            &mut count,
        )
    };
    if rc != 0 {
        return 0;
    }
    // SAFETY: `task_info` returned KERN_SUCCESS (0) and initialized `info`.
    unsafe { info.assume_init().resident_size }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn os_resident_size() -> u64 {
    0
}

/// Parses `VmRSS` from the text of `/proc/self/status`. The kernel reports kibibytes.
///
/// Compiled on every platform so the parser can be tested without Linux; only the Linux
/// reader calls it in production.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn parse_status_vm_rss(status: &str) -> Option<u64> {
    for line in status.lines() {
        let Some(rest) = line.trim_start().strip_prefix("VmRSS:") else {
            continue;
        };
        let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
        return Some(kb.saturating_mul(1024));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_status_vmrss_kibibytes() {
        let text = "Name:\tcrabcache\nVmRSS:\t   2048 kB\nVmSize:\t  4096 kB\n";
        assert_eq!(parse_status_vm_rss(text), Some(2048 * 1024));
        assert_eq!(parse_status_vm_rss("Name:\tnone\n"), None);
        assert_eq!(parse_status_vm_rss("VmRSS:\t0 kB\n"), Some(0));
    }

    #[test]
    fn resident_size_matches_the_platform() {
        let rss = resident_size();
        if cfg!(any(target_os = "linux", target_os = "macos")) {
            assert!(rss > 0, "resident set was {rss}");
        } else {
            assert_eq!(rss, 0);
        }
    }
}
