//! Registration: `POST` [`crate::REGISTER_PATH`] once, with the token made
//! in Admin > Runners (or group/project settings). The server binds the
//! runner's public key to the runner and the token stops working.

use serde::{Deserialize, Serialize};

use crate::auth::PublicKey;
use crate::message::Platform;

#[derive(Clone, Serialize, Deserialize)]
pub struct RegisterRequest {
    /// The runner token from the admin page (single use).
    pub token: String,
    pub public_key: PublicKey,
    /// Shown in the runner list; the host name by default.
    pub name: String,
    pub runner_version: String,
    pub platform: Platform,
}

impl std::fmt::Debug for RegisterRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegisterRequest")
            .field("public_key", &self.public_key)
            .field("name", &self.name)
            .field("runner_version", &self.runner_version)
            .field("platform", &self.platform)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterResponse {
    pub runner_id: i64,
}

/// Body of a refused registration (HTTP 4xx).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterError {
    pub message: String,
}
