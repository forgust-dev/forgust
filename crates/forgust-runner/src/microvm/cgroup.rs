//! A cgroup per VM, when this runner was given its own to share out (a
//! systemd service with `Delegate=yes`): limits on all that runs the VM,
//! the VMM and pasta too, and an end nothing of it escapes.
//!
//! The guest is limited without one: it has the CPUs and the memory of its VM.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use tracing::{info, warn};

const CONTROLLERS: [&str; 3] = ["cpu", "memory", "pids"];
/// What the VMM, pasta and the page cache of the disks have beside the guest's memory.
const OVERHEAD: u64 = 512 << 20;
const PIDS: u32 = 256;

/// This runner's cgroup, whose processes are in a leaf of it.
#[derive(Debug, Clone)]
pub(super) struct Groups(PathBuf);

impl Groups {
    /// This process's cgroup, if it may share it out.
    pub(super) fn own() -> Option<Self> {
        let text = std::fs::read_to_string("/proc/self/cgroup").ok()?;
        let path = text.lines().find_map(|l| l.strip_prefix("0::/"))?;
        let mut dir = Path::new("/sys/fs/cgroup").join(path);
        // moved there already, by an executor made before
        if dir.file_name().is_some_and(|n| n == "runner") {
            dir.pop();
        }
        match Self::share(&dir) {
            Ok(()) => {
                info!(cgroup = %dir.display(), "each VM gets a cgroup of its own");
                Some(Self(dir))
            }
            Err(e) => {
                info!("VMs have no cgroup of their own ({e:#}): a systemd service gives one with `Delegate=yes`");
                None
            }
        }
    }

    /// Share the controllers of `dir` out, its processes moved to a leaf:
    /// a cgroup with processes can't.
    fn share(dir: &Path) -> Result<()> {
        let have = std::fs::read_to_string(dir.join("cgroup.controllers"))?;
        for c in CONTROLLERS {
            anyhow::ensure!(have.split_whitespace().any(|h| h == c), "it has no {c} controller");
        }
        let leaf = dir.join("runner");
        if !leaf.is_dir() {
            std::fs::create_dir(&leaf).context("it isn't this user's")?;
        }
        for pid in std::fs::read_to_string(dir.join("cgroup.procs"))?.lines() {
            // one that ended meanwhile
            let _ = std::fs::write(leaf.join("cgroup.procs"), pid);
        }
        let on = CONTROLLERS.map(|c| format!("+{c}")).join(" ");
        std::fs::write(dir.join("cgroup.subtree_control"), on).context("sharing its controllers out")?;
        // an earlier run's, empty; one of this process may be too, its VM about to start
        let ours = format!("vm-{}-", std::process::id());
        for old in std::fs::read_dir(dir)?.flatten() {
            let name = old.file_name().to_string_lossy().into_owned();
            if name.starts_with("vm-") && !name.starts_with(&ours) {
                let _ = std::fs::remove_dir(old.path());
            }
        }
        Ok(())
    }

    /// The cgroup of a VM with `cpus` and `memory_mb`.
    pub(super) fn vm(&self, cpus: u32, memory_mb: u64) -> Result<Group> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = self.0.join(format!("vm-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let group = Group(dir);
        // one more CPU than the guest's: its disks and its network are the VMM's and pasta's work
        let limits = [
            ("memory.max", ((memory_mb << 20) + OVERHEAD).to_string()),
            ("cpu.max", format!("{} 100000", (u64::from(cpus) + 1) * 100_000)),
            ("pids.max", PIDS.to_string()),
        ];
        for (name, value) in limits {
            std::fs::write(group.0.join(name), value).with_context(|| format!("setting its {name}"))?;
        }
        Ok(group)
    }

    #[cfg(test)]
    pub(super) fn all(&self) -> Vec<PathBuf> {
        let vms = std::fs::read_dir(&self.0).into_iter().flatten().flatten();
        vms.filter(|e| e.file_name().to_string_lossy().starts_with("vm-")).map(|e| e.path()).collect()
    }
}

/// A VM's cgroup; dropped, all in it is killed and it goes.
#[derive(Debug)]
pub(super) struct Group(PathBuf);

impl Group {
    /// Where a process writes `0` to join.
    pub(super) fn procs(&self) -> Result<File> {
        Ok(File::options().write(true).open(self.0.join("cgroup.procs"))?)
    }

    pub(super) fn kill(&self) {
        let _ = std::fs::write(self.0.join("cgroup.kill"), "1");
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
        for _ in 0..100 {
            match std::fs::remove_dir(&self.0) {
                // its processes are still ending
                Err(e) if e.raw_os_error() == Some(libc::EBUSY) => std::thread::sleep(Duration::from_millis(5)),
                Err(e) => return warn!(cgroup = %self.0.display(), error = %e, "couldn't remove a VM's cgroup"),
                Ok(()) => return,
            }
        }
        warn!(cgroup = %self.0.display(), "a VM's cgroup still has processes");
    }
}
