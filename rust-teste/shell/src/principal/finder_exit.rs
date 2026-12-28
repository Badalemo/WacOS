//! Only observe children launched as spares by this Shell. The command line
//! stays the same when a spare is claimed, so it cannot tell us when to close it.
use comum::windows::Win32::Foundation::*;
use comum::windows::Win32::System::Threading::*;
use comum::windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId};
use std::os::windows::io::AsRawHandle;
use std::process::Child;
use std::sync::Mutex;
use std::time::{Duration, Instant};

static CHILDREN: Mutex<Vec<Reserve>> = Mutex::new(Vec::new());

struct Reserve {
    child: Child,
    spin: Spin,
}

pub(super) fn track(child: Child) {
    if let Ok(mut children) = CHILDREN.lock() {
        children.push(Reserve { child, spin: Spin::default() });
    }
}

// Called on the existing background reserve check, including when spares
// have since been disabled. A signalled child is dropped on the next tick.
pub(super) fn check() {
    if let Ok(mut children) = CHILDREN.lock() {
        children.retain_mut(Reserve::keep);
    }
}

#[derive(Default)]
struct Spin {
    last: Option<(Instant, u64)>,
    busy: Duration,
}

impl Spin {
    fn observe(&mut self, now: Instant, cpu: Option<u64>) -> bool {
        let Some(cpu) = cpu else {
            *self = Self::default();
            return false;
        };
        let Some((at, before)) = self.last.replace((now, cpu)) else { return false };
        let elapsed = now.saturating_duration_since(at);
        // GetProcessTimes counts 100 ns units. Require at least 70% of one
        // logical processor in EVERY interval. A missed tick or sleep resets it.
        if elapsed.is_zero() || elapsed > Duration::from_secs(5)
            || u128::from(cpu.saturating_sub(before)) * 1000 < elapsed.as_nanos() * 7
        {
            self.busy = Duration::ZERO;
        } else {
            self.busy += elapsed;
        }
        self.busy >= Duration::from_secs(12)
    }
}

unsafe extern "system" fn other_owner(hwnd: HWND, param: LPARAM) -> BOOL {
    let mut pid = 0;
    let thread = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    BOOL::from(thread != 0 && pid != param.0 as u32)
}

fn exiting_without_windows(handle: HANDLE, pid: u32) -> Option<u32> {
    unsafe {
        // ExitProcess can publish the exit code while still running detach
        // callbacks. Never intervene in a running app or a crash report.
        let mut code = 0;
        GetExitCodeProcess(handle, &mut code).ok()?;
        if code > 1 || WaitForSingleObject(handle, 0) != WAIT_TIMEOUT {
            return None;
        }
        // Includes hidden windows. A match or enumeration failure vetoes recovery.
        EnumWindows(Some(other_owner), LPARAM(pid as isize)).ok()?;
        Some(code)
    }
}

fn cpu_time(handle: HANDLE) -> Option<u64> {
    let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
    unsafe { GetProcessTimes(handle, &mut start, &mut end, &mut kernel, &mut user) }.ok()?;
    let ticks = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
    Some(ticks(kernel) + ticks(user))
}

impl Reserve {
    fn keep(&mut self) -> bool {
        let handle = HANDLE(self.child.as_raw_handle());
        if unsafe { WaitForSingleObject(handle, 0) } != WAIT_TIMEOUT {
            return false;
        }
        let pid = self.child.id();
        let cpu = exiting_without_windows(handle, pid).and_then(|_| cpu_time(handle));
        if self.spin.observe(Instant::now(), cpu) {
            self.spin = Spin::default();
            if let Some(code) = exiting_without_windows(handle, pid) {
                // Use the original process handle throughout, never reopen a PID.
                let ended = unsafe { TerminateProcess(handle, code) }.is_ok();
                crate::log!("Finder: reserva presa na saída, PID {pid}, encerramento solicitado: {ended}");
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_sustained_spin_qualifies() {
        let start = Instant::now();
        let mut spin = Spin::default();
        for n in 0..=12 {
            assert_eq!(spin.observe(start + Duration::from_secs(n), Some(n * 7_000_000)), n == 12);
        }
    }

    #[test]
    fn a_window_live_process_counter_error_slow_tick_or_sleep_resets_the_clock() {
        for reading in [None, Some(100_000_000), Some(116_999_999)] {
            let start = Instant::now();
            let mut spin = Spin::default();
            for n in 0..12 {
                assert!(!spin.observe(start + Duration::from_secs(n), Some(n * 10_000_000)));
            }
            assert!(!spin.observe(start + Duration::from_secs(12), reading));
            assert!(!spin.observe(start + Duration::from_secs(13), Some(130_000_000)));
            assert!(!spin.observe(start + Duration::from_secs(25), Some(250_000_000)));
        }
    }

    #[test]
    fn a_live_process_is_always_excluded() {
        unsafe {
            assert_eq!(exiting_without_windows(GetCurrentProcess(), GetCurrentProcessId()), None);
        }
    }
}
