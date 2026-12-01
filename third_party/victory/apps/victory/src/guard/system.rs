//! (freezeguard #514) What the watcher asks Windows about the game: whether it lives, its
//! minidump, memory, video memory and window, and its end.

use std::os::windows::io::AsRawHandle;
use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WAIT_TIMEOUT};
use windows_sys::Win32::System::Diagnostics::Debug::{
    MiniDumpWithHandleData, MiniDumpWithProcessThreadData, MiniDumpWithThreadInfo,
    MiniDumpWithUnloadedModules, MiniDumpWriteDump,
};
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    PROCESS_VM_READ, TerminateProcess, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsHungAppWindow, IsWindowVisible,
};

const SYNCHRONIZE: u32 = 0x0010_0000;
const GB: f64 = (1u64 << 30) as f64;

/// A process handle, closed on drop.
struct Process(HANDLE);

impl Process {
    fn open(pid: u32, access: u32) -> Option<Process> {
        // SAFETY: a plain open; a null handle is refused.
        let h = unsafe { OpenProcess(access, 0, pid) };
        (!h.is_null()).then_some(Process(h))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: our own open handle, closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// Whether process `pid` still runs.
pub fn alive(pid: u32) -> bool {
    Process::open(pid, SYNCHRONIZE)
        // SAFETY: a valid handle; a zero wait only asks.
        .is_some_and(|p| unsafe { WaitForSingleObject(p.0, 0) } == WAIT_TIMEOUT)
}

/// Ends process `pid` at once.
pub fn kill(pid: u32) -> Result<(), String> {
    let p = Process::open(pid, PROCESS_TERMINATE).ok_or_else(|| last_error("open"))?;
    // SAFETY: a valid handle with the right to end it.
    if unsafe { TerminateProcess(p.0, 0xF4EE) } == 0 {
        return Err(last_error("TerminateProcess"));
    }
    Ok(())
}

fn last_error(what: &str) -> String {
    format!("{what}: {}", std::io::Error::last_os_error())
}

/// A minidump of `pid` at `path`: every thread with its stack, thread and handle data, the
/// modules (no heap: a few MB, not the game's tens of GB).
pub fn minidump(pid: u32, path: &Path) -> Result<String, String> {
    let p = Process::open(pid, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ)
        .ok_or_else(|| last_error("open"))?;
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let kind = MiniDumpWithThreadInfo
        | MiniDumpWithProcessThreadData
        | MiniDumpWithHandleData
        | MiniDumpWithUnloadedModules;
    let started = std::time::Instant::now();
    // SAFETY: valid process and file handles; no exception, user stream or callback.
    let ok = unsafe {
        MiniDumpWriteDump(
            p.0,
            pid,
            file.as_raw_handle() as HANDLE,
            kind,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if ok == 0 {
        return Err(last_error("MiniDumpWriteDump"));
    }
    let bytes = file.metadata().map_or(0, |m| m.len());
    Ok(format!(
        "{} ({:.1} MB, {:.1} s)",
        path.display(),
        bytes as f64 / (1 << 20) as f64,
        started.elapsed().as_secs_f64()
    ))
}

/// Free RAM and commit for the machine, and the game's own.
pub fn memory(pid: u32) -> String {
    let mut s = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    let mut out = String::new();
    // SAFETY: a sized out structure.
    if unsafe { GlobalMemoryStatusEx(&mut s) } != 0 {
        out += &format!(
            "RAM free {:.2} of {:.2} GB ({}% in use)\ncommit free {:.2} of {:.2} GB (RAM + page file)\n",
            s.ullAvailPhys as f64 / GB,
            s.ullTotalPhys as f64 / GB,
            s.dwMemoryLoad,
            s.ullAvailPageFile as f64 / GB,
            s.ullTotalPageFile as f64 / GB
        );
    }
    let mut c = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    match Process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION) {
        // SAFETY: a valid handle and a sized out structure.
        Some(p) if unsafe { K32GetProcessMemoryInfo(p.0, &mut c, c.cb) } != 0 => {
            out += &format!(
                "game {pid}: working set {:.2} GB (peak {:.2}), committed {:.2} GB (peak {:.2}), page faults {}\n",
                c.WorkingSetSize as f64 / GB,
                c.PeakWorkingSetSize as f64 / GB,
                c.PagefileUsage as f64 / GB,
                c.PeakPagefileUsage as f64 / GB,
                c.PageFaultCount
            );
        }
        _ => out += &format!("game {pid}: {}\n", last_error("memory counters")),
    }
    out
}

/// Video memory: the card's (nvidia-smi) and the game's (the GPU Process Memory counters).
pub fn vram(pid: u32) -> String {
    let run = |exe: &str, args: &[&str]| {
        std::process::Command::new(exe)
            .args(args)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|e| format!("{exe}: {e}"))
    };
    let card = run(
        "nvidia-smi",
        &[
            "--query-gpu=name,memory.used,memory.total,utilization.gpu",
            "--format=csv",
        ],
    );
    let dedicated = format!("\\GPU Process Memory(pid_{pid}_*)\\Dedicated Usage");
    let shared = format!("\\GPU Process Memory(pid_{pid}_*)\\Shared Usage");
    let game = run("typeperf", &[&dedicated, &shared, "-sc", "1"]);
    format!("card (nvidia-smi):\n{card}\n\ngame (typeperf, bytes):\n{game}")
}

/// The game's visible windows: how many, and how many Windows calls Not Responding.
pub fn windows(pid: u32) -> (usize, usize) {
    struct Seen {
        pid: u32,
        windows: usize,
        hung: usize,
    }
    unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> i32 {
        // SAFETY: `data` is the `Seen` passed below, alive for the enumeration.
        let seen = unsafe { &mut *(data as *mut Seen) };
        let mut owner = 0;
        // SAFETY: a window handle Windows gave and an out pointer.
        unsafe { GetWindowThreadProcessId(hwnd, &mut owner) };
        // SAFETY: as above.
        if owner == seen.pid && unsafe { IsWindowVisible(hwnd) } != 0 {
            seen.windows += 1;
            // SAFETY: as above.
            if unsafe { IsHungAppWindow(hwnd) } != 0 {
                seen.hung += 1;
            }
        }
        1
    }
    let mut seen = Seen {
        pid,
        windows: 0,
        hung: 0,
    };
    // SAFETY: the callback reads only `seen`, which outlives the call.
    unsafe { EnumWindows(Some(each), &mut seen as *mut Seen as LPARAM) };
    (seen.windows, seen.hung)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The child's first line: it has started and goes on to wait at `pause`.
    const READY: &str = "freezeguard-child-ready";
    /// ERROR_PARTIAL_COPY: a read of a process still starting (or changing) came back short.
    /// `MiniDumpWriteDump` leaves it as an HRESULT (0x8007012B), which reads as a negative
    /// os error; other calls leave the plain code.
    const PARTIAL_COPY: [&str; 2] = ["(os error 299)", "(os error -2147024597)"];

    /// A dump of `pid`, again on a short read for at most 60 s: a loaded machine (the train
    /// gate beside builds) slows the child's start and its memory moves under the reads.
    fn dump_when_settled(pid: u32, path: &Path) -> Result<String, String> {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            match minidump(pid, path) {
                Err(e) if PARTIAL_COPY.iter().any(|c| e.contains(c)) && std::time::Instant::now() < until => {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
                said => return said,
            }
        }
    }

    #[test]
    fn a_live_process_is_dumped_with_its_threads_and_ended() {
        use std::io::BufRead;
        let mut child = std::process::Command::new("cmd")
            .args(["/c", &format!("echo {READY}& pause")])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        // Readiness from the child itself rather than a time: its first line comes once it runs.
        let mut first = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut first)
            .unwrap();
        assert_eq!(first.trim(), READY);
        let pid = child.id();
        assert!(alive(pid));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("game.dmp");
        let said = dump_when_settled(pid, &path).unwrap();
        assert!(said.contains("MB"), "{said}");
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..4], b"MDMP");
        assert!(memory(pid).contains(&format!("game {pid}: working set")));
        kill(pid).unwrap();
        child.wait().unwrap();
        // `child` keeps its handle open to the end, so the id cannot go to another process.
        assert!(!alive(pid));
        assert!(minidump(pid, &path).is_err());
    }
}
