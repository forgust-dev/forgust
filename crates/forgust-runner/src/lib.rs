//! Forgust's own CI runner (RUN-1, RUN-6).
//!
//! - [`register`]: one-time registration, which makes the runner's key.
//! - [`connection`]: the connection to the server (ADR-0027): handshake,
//!   heartbeats, reconnect with backoff.
//! - [`executor`]: what runs a job. Docker comes first (RUN-9), then the
//!   step agent (ADR-0028 amendment 2); without one, every job is rejected.

pub mod config;
pub mod connection;
pub mod docker;
pub mod executor;
pub mod key;
pub mod register;

/// This runner's version, sent in `Hello` and at registration.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
