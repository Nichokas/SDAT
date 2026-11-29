use std::mem::MaybeUninit;

pub(super) struct Usage {
    pub cpu_user_ms: u64,
    pub cpu_system_ms: u64,
    pub max_rss_kb: u64,
}

#[cfg(unix)]
fn ms(t: libc::timeval) -> u64 {
    let secs = u64::try_from(t.tv_sec).unwrap_or_default();
    let micros = u64::try_from(t.tv_usec).unwrap_or_default();
    secs * 1000 + micros / 1000
}

#[cfg(unix)]
pub(super) fn usage() -> Usage {
    let mut ru = MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: `ru` is a valid, writable `rusage`; the call only fills it in.
    let ok = unsafe { libc::getrusage(libc::RUSAGE_SELF, ru.as_mut_ptr()) } == 0;
    if !ok {
        return Usage { cpu_user_ms: 0, cpu_system_ms: 0, max_rss_kb: 0 };
    }
    // SAFETY: zero-initialised plain integers, and getrusage succeeded.
    let ru = unsafe { ru.assume_init() };
    let rss = u64::try_from(ru.ru_maxrss).unwrap_or_default();
    Usage {
        cpu_user_ms: ms(ru.ru_utime),
        cpu_system_ms: ms(ru.ru_stime),
        // Linux and Android report KiB, Apple platforms bytes.
        max_rss_kb: if cfg!(target_vendor = "apple") { rss / 1024 } else { rss },
    }
}

/// A `FILETIME` duration counts 100 ns ticks.
#[cfg(windows)]
fn ms(t: windows_sys::Win32::Foundation::FILETIME) -> u64 {
    ((u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)) / 10_000
}

#[cfg(windows)]
pub(super) fn usage() -> Usage {
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    let mut times = [MaybeUninit::zeroed(); 4];
    let mut memory = MaybeUninit::<PROCESS_MEMORY_COUNTERS>::zeroed();
    // SAFETY: the pseudo handle of the current process needs no closing, and every out pointer is valid and writable.
    let (times_ok, memory_ok) = unsafe {
        let process = GetCurrentProcess();
        let [creation, exit, kernel, user] = &mut times;
        (
            GetProcessTimes(process, creation.as_mut_ptr(), exit.as_mut_ptr(), kernel.as_mut_ptr(), user.as_mut_ptr()) != 0,
            GetProcessMemoryInfo(process, memory.as_mut_ptr(), size_of::<PROCESS_MEMORY_COUNTERS>() as u32) != 0,
        )
    };
    // SAFETY: zero-initialised plain integers, filled in when the calls succeeded.
    let ([_, _, kernel, user], memory) = unsafe { (times.map(|t| t.assume_init()), memory.assume_init()) };
    Usage {
        cpu_user_ms: if times_ok { ms(user) } else { 0 },
        cpu_system_ms: if times_ok { ms(kernel) } else { 0 },
        max_rss_kb: if memory_ok { memory.PeakWorkingSetSize as u64 / 1024 } else { 0 },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_process_has_used_memory_and_cpu() {
        let mut x = 0u64;
        for i in 0..50_000_000u64 {
            x = x.wrapping_add(std::hint::black_box(i));
        }
        std::hint::black_box(x);
        let u = usage();
        assert!(u.max_rss_kb > 0);
        assert!(u.cpu_user_ms + u.cpu_system_ms > 0);
    }
}
