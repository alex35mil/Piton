//! The Mac's process table, as the kernel reports it: who runs, who started whom, and how much memory each uses.

use std::collections::BTreeMap;

/// One process. A pid is reused after its process ends, so a process is its pid and when it started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    pub pid: i32,
    /// When it started: microseconds since 1970 on macOS. Only compared with itself.
    pub started: u64,
    pub parent: i32,
    /// The session it's in (`setsid`), which its children inherit and keep when their parent ends.
    pub session: i32,
    pub name: String,
}

impl std::fmt::Display for Process {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (pid {})", self.name, self.pid)
    }
}

/// Every running process, by pid. Reading it takes a few milliseconds.
#[derive(Debug, Clone, Default)]
pub struct Table(BTreeMap<i32, Process>);

impl Table {
    pub fn read() -> Self {
        Self(all().into_iter().map(|p| (p.pid, p)).collect())
    }

    #[cfg(test)]
    pub fn of(processes: impl IntoIterator<Item = Process>) -> Self {
        Self(processes.into_iter().map(|p| (p.pid, p)).collect())
    }

    pub fn iter(&self) -> impl Iterator<Item = &Process> {
        self.0.values()
    }

    /// The process that has `pid` now.
    pub fn get(&self, pid: i32) -> Option<&Process> {
        self.0.get(&pid)
    }

    /// The process that had `pid` and `started`, while it runs.
    pub fn same(&self, pid: i32, started: u64) -> Option<&Process> {
        self.0.get(&pid).filter(|p| p.started == started)
    }
}

/// Whether `pid` descends from `ancestor` through its chain of parent processes (`pid` itself excluded).
pub fn descends_from(pid: i32, ancestor: i32) -> bool {
    // A process tree deeper than this is no session's: pi's children are a few levels down at most.
    const MAX_STEPS: usize = 64;
    let mut current = pid;
    for _ in 0..MAX_STEPS {
        match process(current).map(|p| p.parent) {
            Some(parent) if parent == ancestor => return true,
            Some(parent) if parent > 1 && parent != current => current = parent,
            Some(_) | None => return false,
        }
    }
    false
}

/// The session `pid` is in; 0 when it's gone.
fn session_of(pid: i32) -> i32 {
    nix::unistd::getsid(Some(nix::unistd::Pid::from_raw(pid))).map_or(0, nix::unistd::Pid::as_raw)
}

/// The kernel's `struct kinfo_proc` (`<sys/sysctl.h>`, not in `libc`): its size and the offsets of what's read here, the
/// same on every 64-bit Mac. `proc_pidinfo` would answer with a typed struct, but only about the user's own processes, and
/// a command's `sudo` child is what Piton can't end and has to say so.
#[cfg(target_os = "macos")]
mod kinfo {
    pub const SIZE: usize = 648;
    /// A `timeval`: seconds (8 bytes), then microseconds (4).
    pub const STARTED: usize = 0;
    pub const STATUS: usize = 36;
    pub const PID: usize = 40;
    /// The name's first 16 characters, ending in a 0.
    pub const NAME: std::ops::Range<usize> = 243..260;
    pub const PARENT: usize = 560;
}

/// The processes the `kern.proc` query `query` names.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn processes(query: &[libc::c_int]) -> Vec<Process> {
    let mut name = [&[libc::CTL_KERN, libc::KERN_PROC], query].concat();
    let mut read = |buffer: Option<&mut Vec<u8>>| -> Option<usize> {
        let (data, mut size) = match buffer {
            Some(buffer) => (buffer.as_mut_ptr(), buffer.len()),
            None => (std::ptr::null_mut(), 0),
        };
        // SAFETY: `name` is a list of its length, and `data` has room for `size` bytes (none when it's null, which only
        // asks for the size); the kernel writes at most that many and sets `size` to what it wrote.
        let done = unsafe {
            libc::sysctl(
                name.as_mut_ptr(),
                name.len() as libc::c_uint,
                data.cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        (done == 0).then_some(size)
    };
    let Some(size) = read(None) else { return Vec::new() };
    // Room for the processes started since.
    let mut buffer = vec![0u8; size + 64 * kinfo::SIZE];
    let Some(written) = read(Some(&mut buffer)) else {
        return Vec::new();
    };
    buffer.truncate(written);
    let (infos, _) = buffer.as_chunks::<{ kinfo::SIZE }>();
    infos.iter().filter_map(parse).collect()
}

/// One process of the kernel's list; none for a zombie, which runs nothing.
#[cfg(target_os = "macos")]
fn parse(info: &[u8; kinfo::SIZE]) -> Option<Process> {
    let int = |at: usize| Some(i32::from_ne_bytes(info.get(at..at + 4)?.try_into().ok()?));
    if u32::from(info[kinfo::STATUS]) == libc::SZOMB {
        return None;
    }
    let seconds = i64::from_ne_bytes(info.get(kinfo::STARTED..kinfo::STARTED + 8)?.try_into().ok()?);
    let micros = int(kinfo::STARTED + 8)?;
    let pid = int(kinfo::PID)?;
    Some(Process {
        pid,
        started: u64::try_from(seconds).ok()? * 1_000_000 + u64::try_from(micros).ok()?,
        parent: int(kinfo::PARENT)?,
        session: session_of(pid),
        name: full_name(pid).unwrap_or_else(|| text(&info[kinfo::NAME])),
    })
}

#[cfg(target_os = "macos")]
fn text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// `pid`'s name past 16 characters (`swiftpm-testing-helper`), for the user's own processes.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn full_name(pid: i32) -> Option<String> {
    let mut name = [0u8; 2 * libc::MAXCOMLEN];
    // SAFETY: the buffer has the length passed; the kernel writes at most that many bytes and returns how many.
    let written = unsafe { libc::proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
    Some(text(&name)).filter(|name| written > 0 && !name.is_empty())
}

#[cfg(target_os = "macos")]
fn all() -> Vec<Process> {
    processes(&[libc::KERN_PROC_ALL])
}

/// The process `pid`; `None` when it ended, a zombie included.
#[cfg(target_os = "macos")]
pub fn process(pid: i32) -> Option<Process> {
    processes(&[libc::KERN_PROC_PID, pid])
        .into_iter()
        .find(|p| p.pid == pid)
}

/// The version of `pid`, for the user's own processes: the kernel's number for the process that has it now and the program
/// it runs, new with each process and each `exec`, and the last word of its audit token. `None` when it ended.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn pid_version(pid: i32) -> Option<u32> {
    // `struct proc_uniqidentifierinfo` (the kernel's `<sys/proc_info_private.h>`, not in `libc`): its flavor, its size,
    // and where the version is.
    const FLAVOR: libc::c_int = 17;
    const SIZE: usize = 56;
    const VERSION: std::ops::Range<usize> = 32..36;
    let mut info = [0u8; SIZE];
    // SAFETY: the buffer has the length passed; the kernel writes at most that many bytes and returns how many.
    let written = unsafe { libc::proc_pidinfo(pid, FLAVOR, 0, info.as_mut_ptr().cast(), SIZE as libc::c_int) };
    (usize::try_from(written).ok()? == SIZE).then(|| u32::from_ne_bytes(info[VERSION].try_into().expect("4 bytes")))
}

/// The program `pid` runs, by its real path, for the user's own processes. `None` when it ended or its file is gone.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn executable(pid: i32) -> Option<std::path::PathBuf> {
    let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer has the length passed; the kernel writes at most that many bytes and returns how many.
    let written = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    path.truncate(usize::try_from(written).ok().filter(|written| *written > 0)?);
    Some(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(path).into())
}

/// The memory `pid` uses in bytes, as Activity Monitor counts it (its physical footprint, swapped and compressed memory
/// included). `None` when it ended or belongs to another user.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn footprint(pid: i32) -> Option<u64> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: the buffer is a zeroed `rusage_info_v2`, the struct this flavor fills.
    let done = unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, usage.as_mut_ptr().cast()) };
    // SAFETY: the kernel filled the struct when it returned 0, and a zeroed one is valid too.
    (done == 0).then(|| unsafe { usage.assume_init() }.ri_phys_footprint)
}

/// This Mac's memory in bytes; `None` when the kernel doesn't say.
#[allow(unsafe_code)]
pub fn memory() -> Option<u64> {
    // SAFETY: sysconf reads one system value and has no preconditions; it returns -1 when there's none.
    let (pages, size) = unsafe { (libc::sysconf(libc::_SC_PHYS_PAGES), libc::sysconf(libc::_SC_PAGESIZE)) };
    u64::try_from(pages).ok()?.checked_mul(u64::try_from(size).ok()?)
}

#[cfg(not(target_os = "macos"))]
fn all() -> Vec<Process> {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .filter_map(process)
        .collect()
}

/// The process `pid`, from `/proc/<pid>/stat`: the fields after the command's parentheses.
#[cfg(not(target_os = "macos"))]
pub fn process(pid: i32) -> Option<Process> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (open, close) = (stat.find('(')?, stat.rfind(')')?);
    let rest: Vec<&str> = stat[close + 1..].split_whitespace().collect();
    if *rest.first()? == "Z" {
        return None;
    }
    Some(Process {
        pid,
        started: rest.get(19)?.parse().ok()?,
        parent: rest.get(1)?.parse().ok()?,
        session: session_of(pid),
        name: stat[open + 1..close].to_string(),
    })
}

/// The program `pid` runs.
#[cfg(not(target_os = "macos"))]
pub fn executable(pid: i32) -> Option<std::path::PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

/// The memory `pid` has in RAM, in bytes.
#[cfg(not(target_os = "macos"))]
pub fn footprint(pid: i32) -> Option<u64> {
    let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
    let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    let size = nix::unistd::sysconf(nix::unistd::SysconfVar::PAGE_SIZE).ok()??;
    pages.checked_mul(u64::try_from(size).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real child descends from this process; this process doesn't descend from its child, nor from an unrelated pid.
    #[test]
    fn ancestry_follows_real_processes() {
        let me = std::process::id() as i32;
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "sleep 5 & wait"])
            .spawn()
            .unwrap();
        let child_pid = child.id() as i32;
        assert!(descends_from(child_pid, me));
        assert!(!descends_from(me, child_pid));
        assert!(
            !descends_from(child_pid, child_pid),
            "a process isn't its own descendant"
        );
        // The shell's own child is a grandchild of this process.
        let grandchild = (0..100)
            .find_map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(20));
                Table::read().iter().find(|p| p.parent == child_pid).map(|p| p.pid)
            })
            .expect("the shell starts sleep");
        assert!(descends_from(grandchild, me));
        assert!(descends_from(grandchild, child_pid));
        assert!(!descends_from(1, me));
        let _ = child.kill();
        let _ = child.wait();
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(grandchild),
            nix::sys::signal::Signal::SIGKILL,
        );
    }

    /// This process is in the table under its own pid, with memory in use; an ended one is in neither.
    #[test]
    fn the_table_has_this_process() {
        let me = process(std::process::id() as i32).unwrap();
        assert!(!me.name.is_empty());
        assert!(me.started > 0);
        assert_eq!(Table::read().same(me.pid, me.started), Some(&me));
        assert_eq!(Table::read().same(me.pid, me.started + 1), None, "a reused pid");
        // launchd, another user's: it can't be measured, but it's there.
        let launchd = Table::read().iter().find(|p| p.pid == 1).cloned();
        assert_eq!(process(1), launchd);
        assert!(launchd.is_some_and(|p| p.name == "launchd" && p.started > 0 && p.session == 1));
        assert_eq!(
            executable(me.pid).map(|path| std::fs::canonicalize(path).unwrap()),
            Some(std::fs::canonicalize(std::env::current_exe().unwrap()).unwrap())
        );
        assert_eq!(footprint(1), None);
        assert!(footprint(me.pid).unwrap() > 100_000);
        assert!(memory().unwrap() > footprint(me.pid).unwrap());

        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let pid = child.id() as i32;
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(process(pid), None, "a zombie runs nothing");
        child.wait().unwrap();
        assert_eq!(footprint(pid), None);
    }
}
