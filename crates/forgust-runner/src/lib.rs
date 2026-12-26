//! Forgust's own CI runner.
//!
//! - [`register`]: one-time registration, which makes the runner's key.
//! - [`install`]: the same for a host whose jobs run on it, without Docker,
//!   with their user and the runner's service.
//! - [`connection`]: the connection to the server: handshake,
//!   heartbeats, reconnect with backoff.
//! - [`executor`]: what runs a job: [`docker`] for jobs with an image,
//!   [`shell`] for those without, on this host; both through the step
//!   agent ([`agent_session`]). Without one, every job is rejected.
//! - [`exec`]: a workflow's job run here, without a server.

pub mod agent_session;
pub mod config;
pub mod connection;
mod context;
pub mod docker;
pub mod exec;
pub mod executor;
pub mod functions;
mod host;
pub mod install;
pub mod key;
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

/// This runner's version, sent in `Hello` and at registration.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
