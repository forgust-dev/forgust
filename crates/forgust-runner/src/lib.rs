//! Forgust's own CI runner.
//!
//! - [`register`]: one-time registration, which makes the runner's key.
//! - [`install`]: the same for a host whose jobs run on it, without Docker,
//!   with their user and the runner's service.
//! - [`connection`]: the connection to the server: handshake,
//!   heartbeats, reconnect with backoff.
//! - [`executor`]: what runs a job: [`docker`] for jobs with an image,
//!   or [`microvm`] in a virtual machine each,
//!   [`shell`] for those without, on this host; all through the step
//!   agent ([`agent_session`]). Without one, every job is rejected.
//! - [`exec`]: a workflow's job run here, without a server.

mod actions;
pub mod agent_session;
pub mod config;
pub mod connection;
mod context;
pub mod docker;
pub mod exec;
pub mod executor;
pub mod functions;
mod health;
mod host;
pub mod install;
pub mod key;
pub mod microvm;
mod mirror;
pub mod node;
mod pool;
pub mod register;
pub mod shell;
#[cfg(test)]
mod test_http;
pub mod tls;
pub mod transfer;

/// Remove `paths` (folders, what a crash left) on a thread of their own:
/// start-up needn't wait.
pub(crate) fn remove_in_background(paths: Vec<std::path::PathBuf>) {
    if paths.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        for p in paths {
            let _ = std::fs::remove_dir_all(p);
        }
    });
}

/// SIGKILL every process that is one of `ours`, again while some are left
/// (one may fork as the others die). Blocking.
pub(crate) fn kill_where(ours: impl Fn(i32) -> bool) {
    for _ in 0..40 {
        let Ok(procs) = std::fs::read_dir("/proc") else { return };
        let mut found = false;
        for pid in procs.flatten().filter_map(|p| p.file_name().to_str()?.parse::<i32>().ok()).filter(|pid| ours(*pid)) {
            found = true;
            // SAFETY: kill(2) only sends a signal
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        if !found {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// This runner's version, sent in `Hello` and at registration.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
