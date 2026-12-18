//! Forgust's own CI runner.
//!
//! - [`register`]: one-time registration, which makes the runner's key.
//! - [`connection`]: the connection to the server: handshake,
//!   heartbeats, reconnect with backoff.
//! - [`executor`]: what runs a job. Docker comes first, then the
//!   step agent; without one, every job is rejected.

pub mod config;
pub mod connection;
mod context;
pub mod docker;
pub mod executor;
pub mod functions;
pub mod key;
mod mirror;
pub mod node;
mod pool;
pub mod register;
pub mod transfer;

/// This runner's version, sent in `Hello` and at registration.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
