//! The protocol between Forgust and its own runner, shared by the
//! server and `forgust-runner`.
//!
//! - One connection per runner process. Control messages ([`RunnerMsg`],
//!   [`ServerMsg`]) are JSON text frames; job logs are binary [`LogFrame`]s.
//!   Nothing here depends on the transport: today it's a WebSocket on
//!   [`CONNECT_PATH`], a QUIC binding could carry the same frames later.
//! - A runner proves it holds its key on every connection ([`auth`]).
//! - The job a runner receives is fully resolved ([`job`]): it never reads a
//!   workflow file.
//! - Inside the job's environment, a step agent runs the steps ([`agent`]).
//!
//! Compatibility within v1: unknown fields are ignored, and a new message or
//! step kind is only sent to a peer that listed its feature in `Hello` or
//! `Welcome`.

#![forbid(unsafe_code)]
// neither end trusts the other, and a job writes some of what they read
#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::string_slice,
        clippy::unwrap_used
    )
)]

pub mod agent;
pub mod auth;
pub mod frame;
pub mod job;
pub mod log;
pub mod message;
pub mod paths;
pub mod register;
pub mod transfer;

pub use frame::{FrameError, LogFrame, LogFrameRef};
pub use job::{Job, JobId};
pub use message::{RunnerMsg, ServerMsg};

/// Major version of the protocol, also in the paths below.
pub const PROTOCOL_VERSION: u32 = 1;

/// WebSocket endpoint of the server.
pub const CONNECT_PATH: &str = "/api/runner/v1/connect";
/// The authority of the server's own TLS (PEM).
pub const CA_PATH: &str = "/api/runner/v1/ca";

/// Registration endpoint (plain HTTP POST of [`register::RegisterRequest`]).
pub const REGISTER_PATH: &str = "/api/runner/v1/register";
