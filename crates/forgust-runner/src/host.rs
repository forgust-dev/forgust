//! This machine as the runner page shows it: its CPUs, its memory and the
//! disks the runner and its jobs write to, measured every few seconds.
//!
//! In a container, `/proc` still says the machine's: the runner's own share
//! of it would tell nothing about its jobs, which run beside it.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use forgust_runner_protocol::message::{DiskUsage, DiskUse, HostUsage};

/// How often it's measured: the CPUs' use is over that long.
const EVERY: Duration = Duration::from_secs(10);
/// The first time sooner, for a page that waits for it.
const FIRST: Duration = Duration::from_secs(1);
/// Two disks of the same size this close in free space are one, seen through
/// two mounts (a container's root and its volumes).
const SAME_DISK: u64 = 256 << 20;

pub(crate) struct Host {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The folders whose disks count, and what they hold.
    folders: Vec<(DiskUse, PathBuf)>,
    cpu: Option<CpuTime>,
    usage: Option<HostUsage>,
}

/// What the CPUs did since the machine started, in ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CpuTime {
    busy: u64,
    total: u64,
}

impl Host {
    /// Measured from now on, on a thread of its own (a disk that stopped
    /// answering must not stop the runner), until dropped.
    pub(crate) fn watch(folders: Vec<(DiskUse, PathBuf)>) -> Arc<Self> {
        let host = Arc::new(Self { state: Mutex::new(State { folders, ..State::default() }) });
        host.measure();
        let watched = Arc::downgrade(&host);
        std::thread::spawn(move || keep_measuring(&watched));
        host
    }

    /// The jobs' files are in `folder` too.
    pub(crate) fn add(&self, holds: DiskUse, folder: PathBuf) {
        self.lock().folders.push((holds, folder));
        self.measure();
    }

    /// As last measured; None where there is no `/proc`.
    pub(crate) fn usage(&self) -> Option<HostUsage> {
        self.lock().usage.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn measure(&self) {
        let read = |file: &str| std::fs::read_to_string(file).ok();
        let (Some(stat), Some(meminfo)) = (read("/proc/stat"), read("/proc/meminfo")) else { return };
        let (Some((cpus, cpu)), Some((memory_bytes, used))) = (cpus(&stat), memory(&meminfo)) else { return };
        let folders = self.lock().folders.clone();
        let disks = disks(folders.iter().filter_map(|(holds, folder)| Some((*holds, disk(folder)?))));
        let mut state = self.lock();
        // half a second of every CPU at least; sooner (a folder was added), as it was
        let long_enough = |before: &CpuTime| cpu.total.saturating_sub(before.total) >= u64::from(cpus) * 50;
        let percent = state.cpu.filter(long_enough).and_then(|before| busy_percent(before, cpu));
        let cpu_percent = percent.or(state.usage.as_ref().and_then(|u| u.cpu_percent));
        if percent.is_some() || state.cpu.is_none() {
            state.cpu = Some(cpu);
        }
        state.usage = Some(HostUsage { cpus, cpu_percent, memory_bytes, memory_used_bytes: Some(used), disks });
    }
}

fn keep_measuring(host: &Weak<Host>) {
    std::thread::sleep(FIRST);
    while let Some(host) = host.upgrade() {
        host.measure();
        drop(host);
        std::thread::sleep(EVERY);
    }
}

/// Whether this process is in a container.
pub(crate) fn in_container() -> bool {
    ["/.dockerenv", "/run/.containerenv"].iter().any(|f| Path::new(f).exists())
}

/// How many CPUs `/proc/stat` lists, and what they did.
fn cpus(stat: &str) -> Option<(u32, CpuTime)> {
    let mut lines = stat.lines().take_while(|l| l.starts_with("cpu"));
    // user nice system idle iowait irq softirq steal; a guest's is in user
    let ticks: Vec<u64> = lines.next()?.split_ascii_whitespace().skip(1).take(8).map_while(|n| n.parse().ok()).collect();
    let total = ticks.iter().sum();
    let idle: u64 = ticks.iter().skip(3).take(2).sum();
    (ticks.len() >= 4).then(|| (lines.count() as u32, CpuTime { busy: total - idle, total }))
}

/// How busy the CPUs were between two times; None when none passed.
fn busy_percent(before: CpuTime, now: CpuTime) -> Option<u8> {
    let total = now.total.checked_sub(before.total).filter(|t| *t > 0)?;
    // the time spent waiting for a disk may go down a little
    Some((now.busy.saturating_sub(before.busy).min(total) * 100 / total) as u8)
}

/// `/proc/meminfo`'s memory, in bytes: all of it, and what is taken.
fn memory(meminfo: &str) -> Option<(u64, u64)> {
    let of = |name: &str| {
        let line = meminfo.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(':'))?;
        Some(line.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()? * 1024)
    };
    let total = of("MemTotal")?;
    Some((total, total.saturating_sub(of("MemAvailable")?)))
}

/// The size of the disk `folder` is on, and what's left of it.
fn disk(folder: &Path) -> Option<(u64, u64)> {
    let path = CString::new(folder.as_os_str().as_bytes()).ok()?;
    // SAFETY: an all-zero statvfs is a valid one
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` ends with a NUL and `s` outlives the call
    if unsafe { libc::statvfs(path.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let bytes = |blocks: u64| blocks.saturating_mul(s.f_frsize);
    Some((bytes(s.f_blocks), bytes(s.f_bavail)))
}

/// Each disk once, with all it holds.
fn disks(found: impl Iterator<Item = (DiskUse, (u64, u64))>) -> Vec<DiskUsage> {
    let mut disks: Vec<DiskUsage> = Vec::new();
    for (holds, (total_bytes, free_bytes)) in found {
        match disks.iter_mut().find(|d| d.total_bytes == total_bytes && d.free_bytes.abs_diff(free_bytes) < SAME_DISK) {
            Some(d) if d.holds.contains(&holds) => {}
            Some(d) => d.holds.push(holds),
            None => disks.push(DiskUsage { holds: vec![holds], total_bytes, free_bytes }),
        }
    }
    disks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_cpus_and_the_memory() {
        let stat = "cpu  100 0 50 800 50 0 0 0 7 0\ncpu0 50 0 25 400 25 0 0 0 0 0\ncpu1 50 0 25 400 25 0 0 0 0 0\nintr 5\n";
        let (n, before) = cpus(stat).unwrap();
        assert_eq!((n, before), (2, CpuTime { busy: 150, total: 1000 }));
        assert_eq!(busy_percent(before, CpuTime { busy: 200, total: 1200 }), Some(25));
        assert_eq!(busy_percent(before, CpuTime { busy: 149, total: 1100 }), Some(0), "iowait may go back");
        assert_eq!(busy_percent(before, before), None);
        assert_eq!(cpus("intr 5\n"), None);

        let meminfo = "MemTotal:       1000 kB\nMemFree:          10 kB\nMemAvailable:    400 kB\n";
        assert_eq!(memory(meminfo), Some((1000 * 1024, 600 * 1024)));
        assert_eq!(memory("MemFree: 10 kB\n"), None);
    }

    #[test]
    fn a_disk_seen_twice_is_one() {
        let gib = 1u64 << 30;
        let found = [
            (DiskUse::Jobs, (100 * gib, 50 * gib)),
            (DiskUse::Caches, (100 * gib, 50 * gib - 4096)),
            (DiskUse::Jobs, (100 * gib, 50 * gib)),
            (DiskUse::Caches, (100 * gib, 9 * gib)),
        ];
        let got = disks(found.into_iter());
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].holds, [DiskUse::Jobs, DiskUse::Caches]);
        assert_eq!(got[1].free_bytes, 9 * gib);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn measures_this_machine() {
        let dir = tempfile::tempdir().unwrap();
        let host = Host::watch(vec![(DiskUse::Caches, dir.path().into())]);
        host.add(DiskUse::Jobs, dir.path().join("not/there"));
        let u = host.usage().unwrap();
        assert!(u.cpus > 0 && u.memory_bytes > 0 && u.memory_used_bytes.unwrap() < u.memory_bytes, "{u:?}");
        assert!(u.disks.len() == 1 && u.disks[0].free_bytes <= u.disks[0].total_bytes, "{u:?}");
    }
}
