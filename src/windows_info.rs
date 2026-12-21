//! Which processes own a visible top-level window: what Task Manager lists under "Apps".
//! A program with no such window is running in the background (tray, hidden, or a service).

use std::collections::{HashMap, HashSet};

/// RAM of one process, in bytes, as Windows' own process list reports it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProcMem {
    /// Every page the process has in RAM, including pages it shares with other processes
    /// (system DLLs, mapped files). Adding these up counts the shared pages once per process.
    pub working_set: u64,
    /// The part of the working set that belongs to this process alone. This is the "Memory"
    /// column of Task Manager, and the only figure that can be added up across processes.
    pub private: u64,
}

/// Where Windows keeps the private working set inside `SYSTEM_PROCESS_INFORMATION`: the first
/// eight bytes of the block the public headers call `Reserved1` (`WorkingSetPrivateSize`, a
/// little-endian 64-bit count of bytes, there since Windows Vista).
const PRIVATE_WORKING_SET_BYTES: std::ops::Range<usize> = 0..8;

/// Memory of every process, straight from Windows' own process list.
///
/// `sysinfo` reads memory by opening each process, which Windows refuses for the WSL virtual
/// machine (`vmmemWSL`) and for Defender, so they showed up as 0 bytes. This list needs no handle.
#[cfg(windows)]
pub fn process_memory() -> HashMap<u32, ProcMem> {
    use windows::Wdk::System::SystemInformation::{
        NtQuerySystemInformation, SystemProcessInformation,
    };
    use windows::Win32::Foundation::STATUS_INFO_LENGTH_MISMATCH;
    use windows::Win32::System::WindowsProgramming::SYSTEM_PROCESS_INFORMATION;

    const ATTEMPTS: usize = 5;
    let mut buf: Vec<u8> = vec![0; 512 * 1024];
    let mut filled = false;
    for _ in 0..ATTEMPTS {
        let mut needed = 0u32;
        // SAFETY: `buf` is valid for writes of `buf.len()` bytes, the kernel writes no more than
        // the length we pass, and `needed` is a valid out-pointer for the call.
        let status = unsafe {
            NtQuerySystemInformation(
                SystemProcessInformation,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut needed,
            )
        };
        if status.0 >= 0 {
            filled = true;
            break;
        }
        if status != STATUS_INFO_LENGTH_MISMATCH {
            break;
        }
        // The process list grew between calls: retry with room to spare.
        buf.resize((needed as usize).max(buf.len()) + 64 * 1024, 0);
    }
    if !filled {
        return HashMap::new();
    }

    let record = size_of::<SYSTEM_PROCESS_INFORMATION>();
    let mut sets = HashMap::new();
    let mut offset = 0usize;
    while offset + record <= buf.len() {
        // SAFETY: the kernel filled `buf` with consecutive SYSTEM_PROCESS_INFORMATION records;
        // the bounds check above keeps this read inside the buffer, and `read_unaligned` makes
        // no assumption about the alignment of a `Vec<u8>`.
        let entry = unsafe {
            std::ptr::read_unaligned(
                buf.as_ptr()
                    .add(offset)
                    .cast::<SYSTEM_PROCESS_INFORMATION>(),
            )
        };
        let private = entry
            .Reserved1
            .get(PRIVATE_WORKING_SET_BYTES)
            .and_then(|bytes| <[u8; 8]>::try_from(bytes).ok())
            .map_or(0, u64::from_le_bytes);
        let working_set = entry.WorkingSetSize as u64;
        sets.insert(
            entry.UniqueProcessId.0 as usize as u32,
            ProcMem {
                working_set,
                // Never more than the working set: a guard against a field that moved.
                private: private.min(working_set),
            },
        );
        if entry.NextEntryOffset == 0 {
            break;
        }
        offset += entry.NextEntryOffset as usize;
    }
    sets
}

#[cfg(not(windows))]
pub fn process_memory() -> HashMap<u32, ProcMem> {
    HashMap::new()
}

/// Process ids that own at least one visible, titled, non-tool, non-cloaked top-level window.
#[cfg(windows)]
pub fn pids_with_visible_windows() -> HashSet<u32> {
    use std::ffi::c_void;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GWL_EXSTYLE, GetWindowLongW, GetWindowTextLengthW, GetWindowThreadProcessId,
        IsWindowVisible, WS_EX_TOOLWINDOW,
    };
    use windows::core::BOOL;

    fn is_app_window(hwnd: HWND) -> bool {
        // SAFETY: plain Win32 queries on a window handle that EnumWindows just handed us;
        // every out-pointer is a local that lives for the whole call.
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() || GetWindowTextLengthW(hwnd) == 0 {
                return false;
            }
            if (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32) & WS_EX_TOOLWINDOW.0 != 0 {
                return false;
            }
            // Windows 10/11 keep suspended apps "visible" but cloaked; they are not on screen.
            let mut cloaked: u32 = 0;
            let queried = DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                (&mut cloaked as *mut u32).cast::<c_void>(),
                size_of::<u32>() as u32,
            );
            !(queried.is_ok() && cloaked != 0)
        }
    }

    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` is the address of the `HashSet<u32>` owned by
        // `pids_with_visible_windows`. EnumWindows is synchronous, so the set outlives this
        // callback, and nothing else touches it while the enumeration runs.
        let pids = unsafe { &mut *(lparam.0 as *mut HashSet<u32>) };
        if is_app_window(hwnd) {
            let mut pid = 0u32;
            // SAFETY: `pid` is a valid out-pointer for the duration of the call.
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            if pid != 0 {
                pids.insert(pid);
            }
        }
        true.into() // keep enumerating
    }

    let mut pids: HashSet<u32> = HashSet::new();
    // SAFETY: the callback above only dereferences the pointer we pass here, which is alive
    // until EnumWindows returns. An error just means the enumeration stopped early.
    let _ = unsafe {
        EnumWindows(
            Some(collect),
            LPARAM((&mut pids as *mut HashSet<u32>) as isize),
        )
    };
    pids
}

#[cfg(not(windows))]
pub fn pids_with_visible_windows() -> HashSet<u32> {
    HashSet::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[cfg(windows)]
    #[test]
    fn the_process_list_includes_this_process_with_a_believable_size_and_is_fast() {
        let started = Instant::now();
        let list = process_memory();
        assert!(started.elapsed().as_secs_f32() < 2.0);
        assert!(
            list.len() > 20,
            "a Windows PC runs far more than {} processes",
            list.len()
        );
        let mine = list
            .get(&std::process::id())
            .copied()
            .unwrap_or_default()
            .working_set;
        assert!(
            mine > 1_000_000 && mine < 4_000_000_000,
            "this test process: {mine} bytes"
        );
    }

    #[cfg(windows)]
    #[test]
    fn private_memory_is_a_real_part_of_the_working_set() {
        let list = process_memory();
        let mine = list.get(&std::process::id()).copied().unwrap_or_default();
        // If Windows ever moved the field, this reads garbage (clamped to the working set) or
        // zero. Every process maps shared system DLLs, so the private part is strictly smaller.
        assert!(
            mine.private > 200_000 && mine.private < mine.working_set,
            "this test process: private {} of {}",
            mine.private,
            mine.working_set
        );
        // Shared pages are counted once per process in the working sets, never in the private
        // part: across a whole PC the private total sits well below the working-set total.
        let (ws, private) = list
            .values()
            .fold((0u64, 0u64), |(w, p), m| (w + m.working_set, p + m.private));
        assert!(
            private > 0 && private * 10 < ws * 9,
            "private {private} must be well below working sets {ws}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn it_sees_processes_that_windows_will_not_let_sysinfo_open() {
        use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
        let mut sys = System::new().unwrap();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_memory(),
        );
        let sets: HashMap<u32, u64> = process_memory()
            .into_iter()
            .map(|(pid, m)| (pid, m.working_set))
            .collect();
        // Every process sysinfo can read must agree (within a factor of 3, the numbers move) with the list.
        let me = std::process::id();
        let sysinfo_mem = sys
            .process(sysinfo::Pid::from_u32(me))
            .map_or(0, |p| p.memory());
        let listed = sets.get(&me).copied().unwrap_or(0);
        assert!(sysinfo_mem > 0 && listed > 0);
        assert!(
            listed < sysinfo_mem * 3 && sysinfo_mem < listed * 3,
            "{listed} vs {sysinfo_mem}"
        );
        // And it covers the ones sysinfo reads as zero, such as System (pid 4) when it is closed to it.
        let blind: Vec<u32> = sys
            .processes()
            .values()
            .filter(|p| p.memory() == 0)
            .map(|p| p.pid().as_u32())
            .collect();
        let rescued = blind
            .iter()
            .filter(|pid| sets.get(pid).copied().unwrap_or(0) > 0)
            .count();
        assert!(
            blind.is_empty() || rescued > 0,
            "{} unreadable processes, none rescued",
            blind.len()
        );
    }

    #[test]
    fn enumerating_windows_is_fast_and_does_not_crash() {
        let started = Instant::now();
        let pids = pids_with_visible_windows();
        assert!(started.elapsed().as_secs_f32() < 2.0);
        assert!(!pids.contains(&0), "pid 0 is never a window owner");
    }
}
