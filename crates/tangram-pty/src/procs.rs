//! Which programs a shell has started (for "really close?" questions).
//!
//! Reads the process table of the OS (Windows: Toolhelp snapshot, Linux: `/proc`) and looks for
//! child processes of the shell. Only used on demand (closing a tab or window), never polled.

/// One entry of the process table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProcEntry {
    pub pid: u32,
    pub parent: u32,
    /// Executable / command name, e.g. `ping.exe`.
    pub name: String,
    /// When the process started, in an OS-specific unit that is comparable between processes of one table
    /// (Windows: `FILETIME` of the creation time; Linux: clock ticks since boot). `None` if unknown.
    pub start: Option<u64>,
}

/// Whether `child` can really be a child of `parent`: it must not have started before it. The OS keeps the
/// parent id of a process after the parent ended, and process ids are reused, so a table entry whose parent id
/// now belongs to an unrelated, younger process (e.g. a `wsl` or `sshd` that got the id of a closed shell's
/// ancestor) is no child of it. Unknown start times (access denied) are given the benefit of the doubt.
fn started_after(parent: &ProcEntry, child: &ProcEntry) -> bool {
    match (parent.start, child.start) {
        (Some(p), Some(c)) => c >= p,
        _ => true,
    }
}

/// Console hosts the system starts for console programs; they are no "running program".
fn is_console_host(name: &str) -> bool {
    ["conhost.exe", "openconsole.exe"]
        .iter()
        .any(|h| name.eq_ignore_ascii_case(h))
}

fn same_program(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// Names of the programs that `root` runs, from a process table.
///
/// A single child with the same executable name as its parent is a wrapper (Git Bash's
/// `bin\bash.exe` starts `usr\bin\bash.exe`) and is looked through; console hosts are ignored.
pub(crate) fn running_children(table: &[ProcEntry], root: u32) -> Vec<String> {
    running_child_entries(table, root)
        .into_iter()
        .map(|e| e.name.clone())
        .collect()
}

/// Like [`running_children`], but the table entries (in table order).
pub(crate) fn running_child_entries(table: &[ProcEntry], root: u32) -> Vec<&ProcEntry> {
    let Some(root_entry) = table.iter().find(|e| e.pid == root) else {
        return Vec::new();
    };
    let mut node = root_entry;
    // Bounded: a corrupt table with a parent cycle must not loop forever.
    for _ in 0..8 {
        let children: Vec<&ProcEntry> = table
            .iter()
            .filter(|e| {
                e.parent == node.pid
                    && e.pid != node.pid
                    && !is_console_host(&e.name)
                    && started_after(node, e)
            })
            .collect();
        match children.as_slice() {
            [only] if !node.name.is_empty() && same_program(&only.name, &node.name) => {
                node = only;
            }
            _ => return children,
        }
    }
    Vec::new()
}

/// Programs started by the process `pid` that still run, by executable name (e.g. a command
/// running in a shell). Empty if there are none; `None` if the process table cannot be read
/// on this platform. See [`running_children`] for wrappers and console hosts.
///
/// Only processes that started after their parent count (the OS keeps the parent id of a
/// process after the parent ended, and ids are reused). This only reads the process table;
/// closing a terminal ends the shell through its own handle (`Pty::kill`), never the programs
/// listed here.
pub fn child_programs(pid: u32) -> Option<Vec<String>> {
    let table = process_table()?;
    Some(running_children(&table, pid))
}

#[cfg(windows)]
pub(crate) fn process_table() -> Option<Vec<ProcEntry>> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    // SAFETY: plain Win32 calls; the snapshot handle is closed below, the entry struct is
    // initialised with its size as the API requires.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return None;
        }
        let mut out = Vec::new();
        let mut e = PROCESSENTRY32W {
            dwSize: u32::try_from(std::mem::size_of::<PROCESSENTRY32W>()).unwrap_or(0),
            ..Default::default()
        };
        let mut ok = Process32FirstW(snap, &mut e) != 0;
        while ok {
            let len = e
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(e.szExeFile.len());
            out.push(ProcEntry {
                pid: e.th32ProcessID,
                parent: e.th32ParentProcessID,
                name: String::from_utf16_lossy(&e.szExeFile[..len]),
                start: start_time(e.th32ProcessID),
            });
            ok = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
        Some(out)
    }
}

/// Creation time of a process as a `FILETIME` value; `None` if it cannot be opened (system processes, access
/// denied, already gone).
#[cfg(windows)]
fn start_time(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    if pid == 0 {
        return None;
    }
    // SAFETY: plain Win32 calls; the handle is closed before returning, the FILETIMEs are plain output values.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut a, mut b, mut c) = (zero, zero, zero, zero);
        let ok = GetProcessTimes(h, &mut created, &mut a, &mut b, &mut c) != 0;
        CloseHandle(h);
        ok.then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn process_table() -> Option<Vec<ProcEntry>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        if let Some(e) = parse_stat(pid, &stat) {
            out.push(e);
        }
    }
    Some(out)
}

/// Parses `/proc/<pid>/stat`: `pid (comm) state ppid ...`; `comm` may contain spaces and
/// parentheses, so the last `)` ends it.
#[cfg(any(target_os = "linux", test))]
fn parse_stat(pid: u32, stat: &str) -> Option<ProcEntry> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let name = stat.get(open + 1..close)?.to_owned();
    let mut rest = stat.get(close + 1..)?.split_whitespace();
    let _state = rest.next()?;
    let parent = rest.next()?.parse().ok()?;
    // Field 22 (`starttime`, clock ticks since boot); `state` was field 3, `ppid` 4, so 18 more to skip.
    let start = rest.nth(17).and_then(|s| s.parse().ok());
    Some(ProcEntry {
        pid,
        parent,
        name,
        start,
    })
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn process_table() -> Option<Vec<ProcEntry>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(pid: u32, parent: u32, name: &str) -> ProcEntry {
        ProcEntry {
            pid,
            parent,
            name: name.into(),
            start: None,
        }
    }

    fn at(pid: u32, parent: u32, name: &str, start: u64) -> ProcEntry {
        ProcEntry {
            start: Some(start),
            ..e(pid, parent, name)
        }
    }

    #[test]
    fn idle_and_busy_shell() {
        let mut t = vec![e(1, 0, "tangram.exe"), e(10, 1, "powershell.exe")];
        // The console host is a sibling/child and does not count.
        t.push(e(11, 10, "conhost.exe"));
        assert!(running_children(&t, 10).is_empty());
        t.push(e(12, 10, "ping.exe"));
        assert_eq!(running_children(&t, 10), vec!["ping.exe"]);
        // Grandchildren alone do not matter, the child is reported.
        t.push(e(13, 12, "other.exe"));
        assert_eq!(running_children(&t, 10), vec!["ping.exe"]);
        assert!(running_children(&t, 999).is_empty());
    }

    #[test]
    fn wrapper_with_same_name_is_looked_through() {
        let mut t = vec![e(20, 1, "bash.exe"), e(21, 20, "bash.exe")];
        assert!(running_children(&t, 20).is_empty());
        t.push(e(22, 21, "sleep.exe"));
        assert_eq!(running_children(&t, 20), vec!["sleep.exe"]);
        // Two children of the wrapper are both programs.
        t.push(e(23, 20, "BASH.EXE"));
        assert_eq!(running_children(&t, 20).len(), 2);
    }

    /// The OS keeps the parent id of a process after the parent ended. A reused id then makes an unrelated,
    /// older process look like a child of the new one.
    #[test]
    fn child_older_than_its_parent_is_not_a_child() {
        // Shell 10 started at 500; `wsl` 40 lists parent 10 but started at 100 (parent id of a dead process
        // that had the same id before the shell got it).
        let mut t = vec![at(10, 1, "powershell.exe", 500), at(40, 10, "wsl.exe", 100)];
        assert!(running_children(&t, 10).is_empty());
        // A real child (started later, or at the same tick) counts.
        t.push(at(41, 10, "ping.exe", 600));
        t.push(at(42, 10, "same.exe", 500));
        assert_eq!(running_children(&t, 10), vec!["ping.exe", "same.exe"]);
        // The chain is only followed over checked links: a same-named stale "wrapper" is not looked through.
        let t = vec![
            at(20, 1, "bash.exe", 500),
            at(21, 20, "bash.exe", 100),
            at(22, 21, "sleep.exe", 700),
        ];
        assert!(running_children(&t, 20).is_empty());
        // Unknown start times keep the old behaviour.
        let t = vec![e(30, 1, "sh"), at(31, 30, "sleep", 5)];
        assert_eq!(running_children(&t, 30), vec!["sleep"]);
    }

    #[test]
    fn parent_cycle_terminates() {
        let t = vec![e(30, 31, "sh"), e(31, 30, "sh")];
        assert!(running_children(&t, 30).is_empty());
    }

    #[test]
    fn stat_parsing() {
        let s = "1234 (my (odd) prog) S 77 1234 1234 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 1 0 987654 1000 50";
        assert_eq!(
            parse_stat(1234, s),
            Some(at(1234, 77, "my (odd) prog", 987_654))
        );
        // Without the later fields the start time is unknown, the rest still parses.
        let short = "1234 (x) S 77 1234 1234 0 -1";
        assert_eq!(parse_stat(1234, short), Some(e(1234, 77, "x")));
        assert_eq!(parse_stat(1, "garbage"), None);
    }

    #[test]
    fn own_process_has_no_children() {
        // Reading the real table works on the supported platforms.
        if let Some(list) = child_programs(std::process::id()) {
            assert!(list.iter().all(|n| !n.is_empty()));
        }
    }
}
