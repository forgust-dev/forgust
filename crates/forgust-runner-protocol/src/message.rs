//! Control messages, JSON text frames tagged by `type` (ADR-0027).
//!
//! Handshake:
//! 1. runner → `Hello` (who it is, what it can run)
//! 2. server → `Challenge` (a fresh nonce)
//! 3. runner → `Authenticate` (signature of [`crate::auth::challenge_payload`])
//! 4. server → `Welcome`, or `Refused` and the connection closes
//! 5. runner → `Resume`, if it still runs jobs from an earlier connection
//!
//! Then, any time: `Assign`/`Accept`/`Reject`, `Phase`, `Finished`/`Recorded`,
//! `Cancel`, `LogAck`, `Capacity`, `Heartbeat`, `Drain`, `Hint`.
//!
//! A runner keeps a finished job until the server answers `Recorded`: a
//! `Finished` sent as the connection drops is lost, and the runner reports
//! it again (with `Resume`, `finished: true`) on the next connection.

use serde::{Deserialize, Serialize};

use crate::JobId;
use crate::job::Job;

/// Runner → server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunnerMsg {
    Hello(Hello),
    /// Hex-encoded signature of the challenge payload.
    Authenticate {
        signature: String,
    },
    /// Jobs still running from before a disconnect, with how much log the
    /// runner holds for each.
    Resume {
        jobs: Vec<ResumeJob>,
    },
    /// Free slots changed.
    Capacity {
        executors: Vec<ExecutorInfo>,
    },
    Accept {
        job: JobId,
    },
    Reject {
        job: JobId,
        reason: String,
    },
    /// A phase of the job started (the per-phase timings of RUN-13). A phase
    /// ends when the next one starts or the job finishes.
    Phase {
        job: JobId,
        phase: Phase,
        at_unix_ms: u64,
    },
    Finished(Finished),
    /// Sent every `heartbeat_secs` of `Welcome`; feeds Admin > Runners.
    Heartbeat,
}

/// Server → runner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    /// Hex-encoded nonce of [`crate::auth::NONCE_LEN`] bytes.
    Challenge {
        nonce: String,
    },
    Welcome(Welcome),
    /// The connection is refused and closes; the runner must not retry for
    /// the reasons marked permanent.
    Refused {
        reason: RefuseReason,
        message: String,
    },
    /// Answer to `Resume`, one entry per job the runner listed.
    Resumed {
        jobs: Vec<ResumedJob>,
    },
    /// Run this job; answer `Accept` or `Reject` within 10 s.
    Assign {
        job: Box<Job>,
    },
    Cancel {
        job: JobId,
    },
    /// The server recorded the job's end (`Finished`): the runner can forget it.
    Recorded {
        job: JobId,
    },
    /// The server has stored this job's log up to `offset`.
    LogAck {
        acks: Vec<LogAck>,
    },
    /// Stop taking jobs; finish the running ones.
    Drain,
    /// Jobs coming soon will need these (prefetch, RUN-13).
    Hint {
        images: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    pub runner_id: i64,
    pub runner_version: String,
    /// The runner's name (its config's, the host name by default), shown in
    /// the runner pages. Missing from older runners.
    #[serde(default)]
    pub name: String,
    pub platform: Platform,
    pub executors: Vec<ExecutorInfo>,
    /// Optional features this runner supports (step kinds, frame kinds…).
    #[serde(default)]
    pub features: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Platform {
    /// `linux`, `macos`…
    pub os: String,
    /// `x86_64`, `aarch64`…
    pub arch: String,
    /// `/dev/kvm` usable.
    #[serde(default)]
    pub kvm: bool,
}

impl Platform {
    /// The platform this binary was built for.
    pub fn current() -> Self {
        Self { os: std::env::consts::OS.to_owned(), arch: std::env::consts::ARCH.to_owned(), kvm: false }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutorInfo {
    pub kind: ExecutorKind,
    pub slots_total: u32,
    pub slots_free: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutorKind {
    Docker,
    MicroVm,
    Kubernetes,
    Host,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    pub runner_id: i64,
    pub server_version: String,
    #[serde(default)]
    pub features: Vec<String>,
    pub heartbeat_secs: u32,
    /// How long running jobs survive a disconnect (ADR-0027 amendment 2).
    pub grace_secs: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefuseReason {
    /// Wrong signature, unknown or revoked runner. Permanent.
    Unauthorized,
    /// The runner's version is outside the server's support window. Permanent
    /// until the runner is upgraded.
    UnsupportedVersion,
    /// Malformed or out-of-order handshake.
    Protocol,
    /// The server is shutting down or overloaded; retry later.
    Unavailable,
}

impl RefuseReason {
    /// Whether reconnecting can help without a change on the runner's side.
    pub fn is_permanent(self) -> bool {
        matches!(self, Self::Unauthorized | Self::UnsupportedVersion)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeJob {
    pub job: JobId,
    /// End of the log the runner holds (bytes).
    pub log_offset: u64,
    /// The job already finished while disconnected; `Finished` follows.
    #[serde(default)]
    pub finished: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumedJob {
    pub job: JobId,
    pub action: ResumeAction,
    /// How much log the server has stored; the runner resends from here.
    pub log_offset: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResumeAction {
    Continue,
    /// A cancel arrived during the disconnect.
    Cancel,
    /// The server gave up on the job (grace period over): stop it, don't report it.
    Abandon,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogAck {
    pub job: JobId,
    pub offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Phase {
    Prepare,
    ImagePull,
    Services,
    Step { id: String },
    Cleanup,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finished {
    pub job: JobId,
    pub outcome: Outcome,
    /// Set when `outcome` is `failed`. Same names as GitLab's, so retry
    /// rules and the UI treat both runner kinds alike.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_reason: Option<FailureReason>,
    /// Exit code of the step that failed the job, if it was a script.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// End of the job's log: the server has everything once it acked this.
    pub log_offset: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Success,
    Failed,
    Canceled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureReason {
    ScriptFailure,
    RunnerSystemFailure,
    JobExecutionTimeout,
    ImagePullFailure,
    /// A service never passed its health check.
    ServiceUnhealthy,
    RunnerConfigurationError,
    RunnerInterrupted,
    UnknownFailure,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_shape() {
        let m = RunnerMsg::Phase { job: JobId(5), phase: Phase::Step { id: "test".into() }, at_unix_ms: 9 };
        assert_eq!(
            serde_json::to_value(&m).unwrap(),
            serde_json::json!({"type":"phase","job":5,"phase":{"kind":"step","id":"test"},"at_unix_ms":9})
        );
        assert_eq!(serde_json::to_string(&RunnerMsg::Heartbeat).unwrap(), r#"{"type":"heartbeat"}"#);
        assert_eq!(serde_json::to_string(&ServerMsg::Drain).unwrap(), r#"{"type":"drain"}"#);
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let m: ServerMsg = serde_json::from_str(
            r#"{"type":"welcome","runner_id":1,"server_version":"0.11.0","heartbeat_secs":15,"grace_secs":120,"later":true}"#,
        )
        .unwrap();
        assert!(matches!(m, ServerMsg::Welcome(Welcome { runner_id: 1, .. })));
    }

    #[test]
    fn round_trips() {
        let msgs = vec![
            RunnerMsg::Hello(Hello {
                protocol: crate::PROTOCOL_VERSION,
                runner_id: 3,
                runner_version: "0.10.0".into(),
                name: "ci-1".into(),
                platform: Platform::current(),
                executors: vec![ExecutorInfo { kind: ExecutorKind::Docker, slots_total: 4, slots_free: 4 }],
                features: vec![],
            }),
            RunnerMsg::Finished(Finished {
                job: JobId(1),
                outcome: Outcome::Failed,
                failure_reason: Some(FailureReason::ScriptFailure),
                exit_code: Some(2),
                log_offset: 100,
            }),
            RunnerMsg::Resume { jobs: vec![ResumeJob { job: JobId(1), log_offset: 7, finished: false }] },
        ];
        for m in msgs {
            let s = serde_json::to_string(&m).unwrap();
            assert_eq!(serde_json::from_str::<RunnerMsg>(&s).unwrap(), m, "{s}");
        }
    }

    #[test]
    fn permanent_refusals() {
        assert!(RefuseReason::Unauthorized.is_permanent());
        assert!(!RefuseReason::Unavailable.is_permanent());
    }
}
