//! Control messages, JSON text frames tagged by `type`.
//!
//! Handshake:
//! 1. runner → `Hello` (who it is, what it can run)
//! 2. server → `Challenge` (a fresh nonce)
//! 3. runner → `Authenticate` (signature of [`crate::auth::challenge_payload`])
//! 4. server → `Welcome`, or `Refused` and the connection closes
//! 5. runner → `Resume`, if it still runs jobs from an earlier connection
//!
//! Then, any time: `Assign`/`Accept`/`Reject`, `Phase`, `Transfer`, `ActionPinned`,
//! `Finished`/`Recorded`, `Cancel`, `LogAck`, `Capacity`, `Heartbeat`,
//! `Drain`, `Hint`.
//!
//! A runner keeps a finished job until the server answers `Recorded`: a
//! `Finished` sent as the connection drops is lost, and the runner reports
//! it again (with `Resume`, `finished: true`) on the next connection.

use serde::{Deserialize, Serialize};

use crate::JobId;
use crate::auth::KeyUpgrade;
use crate::job::Job;

/// Runner → server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunnerMsg {
    Hello(Hello),
    /// Hex-encoded signature of the challenge payload.
    Authenticate {
        signature: String,
        /// From a runner registered with an Ed25519 key; `signature` is the new key's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upgrade: Option<KeyUpgrade>,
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
    /// A phase of the job started (its per-phase timings). A phase
    /// ends when the next one starts or the job finishes.
    Phase {
        job: JobId,
        phase: Phase,
        at_unix_ms: u64,
    },
    /// A cache or artifacts step ended: what it moved (CI analytics). Sent
    /// again after a reconnect, like phases; the server keeps one per step.
    Transfer {
        job: JobId,
        report: TransferReport,
    },
    /// A function a running function called by tag, pinned by the runner
    /// (the server pins only the job's own `uses:`). Sent again after a
    /// reconnect; the server keeps one per job and reference.
    ActionPinned {
        job: JobId,
        reference: String,
        digest: String,
    },
    Finished(Finished),
    /// Sent every `heartbeat_secs` of `Welcome`; feeds Admin > Runners.
    Heartbeat {
        /// This host's caches, when its executor keeps any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache: Option<CacheUsage>,
        /// The machine its jobs run on, when the runner can measure it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host: Option<HostUsage>,
    },
}

/// What a transfer step moved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferReport {
    /// The step's id.
    pub step: String,
    pub kind: TransferKind,
    /// A cache's key, as the server gave it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub outcome: TransferOutcome,
    /// Bytes as stored: a cache's tar.zst, the archives and reports.
    pub bytes: u64,
    pub files: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferKind {
    CacheRestore,
    CacheSave,
    ArtifactsDownload,
    ArtifactsUpload,
}

impl TransferKind {
    /// Its wire name, as stored.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CacheRestore => "cache_restore",
            Self::CacheSave => "cache_save",
            Self::ArtifactsDownload => "artifacts_download",
            Self::ArtifactsUpload => "artifacts_upload",
        }
    }

    /// The kind of a transfer step; None for other steps.
    pub fn of(step: &crate::job::StepKind) -> Option<Self> {
        use crate::job::StepKind;
        match step {
            StepKind::RestoreCache(_) => Some(Self::CacheRestore),
            StepKind::SaveCache(_) => Some(Self::CacheSave),
            StepKind::DownloadArtifacts { .. } => Some(Self::ArtifactsDownload),
            StepKind::UploadArtifacts(_) => Some(Self::ArtifactsUpload),
            StepKind::Checkout(_) | StepKind::Run { .. } | StepKind::Action(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferOutcome {
    /// A cache restored from this runner's host.
    HitHost,
    /// A cache restored from the server's shared copy.
    HitShared,
    /// No such cache yet.
    Miss,
    /// Saved, uploaded or downloaded.
    Done,
    /// No file matched: nothing kept.
    Empty,
    /// It went wrong (for a cache, only a warning in the log).
    Failed,
}

impl TransferOutcome {
    /// Its wire name, as stored.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HitHost => "hit_host",
            Self::HitShared => "hit_shared",
            Self::Miss => "miss",
            Self::Done => "done",
            Self::Empty => "empty",
            Self::Failed => "failed",
        }
    }
}

/// A runner host's caches: the jobs', and the functions and actions they use.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CacheUsage {
    pub bytes: u64,
    pub entries: u64,
    /// Past this, the least recently used go.
    pub max_bytes: u64,
    /// What they are made of. Missing from older runners.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<CacheParts>,
    /// The projects' git mirrors, which have a limit of their own; missing
    /// when they're off, or not measured yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirrors: Option<MirrorsUsage>,
    /// The projects whose jobs' caches are the biggest, that one first
    /// ([`MAX_CACHE_PROJECTS`] at most).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<ProjectCaches>,
}

/// Most projects a [`CacheUsage`] names.
pub const MAX_CACHE_PROJECTS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CacheParts {
    /// The caches jobs restore and save.
    pub jobs: CachePart,
    pub functions: CachePart,
    pub actions: CachePart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CachePart {
    pub bytes: u64,
    pub entries: u64,
}

impl CachePart {
    /// One more entry, of `bytes`.
    pub fn add(&mut self, bytes: u64) {
        self.bytes = self.bytes.saturating_add(bytes);
        self.entries = self.entries.saturating_add(1);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MirrorsUsage {
    pub bytes: u64,
    pub entries: u64,
    pub max_bytes: u64,
}

/// A project's caches on a runner's host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCaches {
    pub project_id: i64,
    pub bytes: u64,
    pub entries: u64,
}

/// The machine a runner's jobs run on, and how loaded it is, by whatever
/// runs there.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HostUsage {
    pub cpus: u32,
    /// Of all its CPUs together, over the last seconds; missing until
    /// measured, and for an engine on another machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_percent: Option<u8>,
    pub memory_bytes: u64,
    /// What couldn't be given to a new program; missing for an engine on
    /// another machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_used_bytes: Option<u64>,
    /// The disks the runner and its jobs write to, each once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disks: Vec<DiskUsage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskUsage {
    pub holds: Vec<DiskUse>,
    pub total_bytes: u64,
    /// What's left to a user who isn't root.
    pub free_bytes: u64,
}

/// What a runner keeps on a disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiskUse {
    /// The jobs' files: images, containers and volumes, or directories.
    Jobs,
    Caches,
    /// From a newer runner.
    #[serde(other)]
    Other,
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
    /// Jobs coming soon will need these (to prefetch them).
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
    /// The machine its jobs run on, as [`RunnerMsg::Heartbeat`] says it next.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<HostUsage>,
    /// Optional features this runner supports (step kinds, frame kinds…).
    #[serde(default)]
    pub features: Vec<String>,
}

/// In `Hello::features`: the runner reads an image's `pull_policy` and
/// `platform`. An older one would run the job without them.
pub const FEATURE_IMAGE_OPTIONS: &str = "image-options";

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
    /// Missing from older runners, and for an executor still to come.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<JobLimits>,
}

/// The most each job of an executor may use, as its config says; a missing
/// one has no limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct JobLimits {
    /// Thousandths of a CPU: 1500 is one and a half.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_millis: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_bytes: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutorKind {
    Docker,
    MicroVm,
    Kubernetes,
    Host,
}

impl ExecutorKind {
    /// Whether it runs the jobs with an image (all but the host's), else
    /// those without one.
    pub fn runs_images(self) -> bool {
        self != Self::Host
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    pub runner_id: i64,
    pub server_version: String,
    #[serde(default)]
    pub features: Vec<String>,
    pub heartbeat_secs: u32,
    /// How long running jobs survive a disconnect.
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
    /// Making and starting the job's container, up to its first step. A
    /// server before 0.13 drops it (a message it can't read): the time then
    /// counts in the phase before.
    ContainerStart,
    Services,
    Step {
        id: String,
    },
    /// Transfer steps, apart from scripts so their time shows on its own.
    CacheRestore {
        id: String,
    },
    CacheSave {
        id: String,
    },
    ArtifactsDownload {
        id: String,
    },
    ArtifactsUpload {
        id: String,
    },
    /// Removing the job's environment. Legacy: runners before 0.13 counted it
    /// in the job; now it comes after the job's result, outside its time.
    /// Kept to read their phases.
    Cleanup,
}

impl Phase {
    /// The phase of running this step.
    pub fn of_step(step: &crate::job::Step) -> Self {
        let id = step.id.clone();
        match TransferKind::of(&step.kind) {
            Some(TransferKind::CacheRestore) => Self::CacheRestore { id },
            Some(TransferKind::CacheSave) => Self::CacheSave { id },
            Some(TransferKind::ArtifactsDownload) => Self::ArtifactsDownload { id },
            Some(TransferKind::ArtifactsUpload) => Self::ArtifactsUpload { id },
            None => Self::Step { id },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finished {
    pub job: JobId,
    pub outcome: Outcome,
    /// Set when `outcome` is `failed`. GitLab's names, which `retry: when`
    /// and `/api/v4` (glab) use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_reason: Option<FailureReason>,
    /// Exit code of the step that failed the job, if it was a script.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// End of the job's log: the server has everything once it acked this.
    pub log_offset: u64,
    /// The job's outputs (`outputs:`), for the jobs that need it.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub outputs: std::collections::BTreeMap<String, String>,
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
        assert_eq!(serde_json::to_string(&RunnerMsg::Heartbeat { cache: None, host: None }).unwrap(), r#"{"type":"heartbeat"}"#);
        use TransferKind as K;
        use TransferOutcome as O;
        for k in [K::CacheRestore, K::CacheSave, K::ArtifactsDownload, K::ArtifactsUpload] {
            assert_eq!(serde_json::to_value(k).unwrap(), k.as_str());
        }
        for o in [O::HitHost, O::HitShared, O::Miss, O::Done, O::Empty, O::Failed] {
            assert_eq!(serde_json::to_value(o).unwrap(), o.as_str());
        }
        let p = Phase::CacheRestore { id: "cache-restore-1".into() };
        assert_eq!(serde_json::to_value(&p).unwrap(), serde_json::json!({"kind":"cache_restore","id":"cache-restore-1"}));
        assert_eq!(serde_json::to_string(&ServerMsg::Drain).unwrap(), r#"{"type":"drain"}"#);
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let m: ServerMsg = serde_json::from_str(
            r#"{"type":"welcome","runner_id":1,"server_version":"0.11.0","heartbeat_secs":15,"grace_secs":120,"later":true}"#,
        )
        .unwrap();
        assert!(matches!(m, ServerMsg::Welcome(Welcome { runner_id: 1, .. })));
        // what an older runner says of its caches and slots, and a newer one of its disks
        let c: CacheUsage = serde_json::from_str(r#"{"bytes":5,"entries":1,"max_bytes":10}"#).unwrap();
        assert_eq!(c, CacheUsage { bytes: 5, entries: 1, max_bytes: 10, ..CacheUsage::default() });
        let e: ExecutorInfo = serde_json::from_str(r#"{"kind":"docker","slots_total":4,"slots_free":4}"#).unwrap();
        assert_eq!(e.limits, None);
        assert_eq!(serde_json::from_str::<DiskUse>(r#""backups""#).unwrap(), DiskUse::Other);
        // a heartbeat without the cache's usage
        assert_eq!(serde_json::from_str::<RunnerMsg>(r#"{"type":"heartbeat"}"#).unwrap(), RunnerMsg::Heartbeat { cache: None, host: None });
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
                executors: vec![ExecutorInfo {
                    kind: ExecutorKind::Docker,
                    slots_total: 4,
                    slots_free: 4,
                    limits: Some(JobLimits::default()),
                }],
                host: None,
                features: vec![],
            }),
            RunnerMsg::Finished(Finished {
                job: JobId(1),
                outcome: Outcome::Failed,
                failure_reason: Some(FailureReason::ScriptFailure),
                exit_code: Some(2),
                log_offset: 100,
                outputs: Default::default(),
            }),
            RunnerMsg::Resume { jobs: vec![ResumeJob { job: JobId(1), log_offset: 7, finished: false }] },
            RunnerMsg::Transfer {
                job: JobId(1),
                report: TransferReport {
                    step: "cache-restore-1".into(),
                    kind: TransferKind::CacheRestore,
                    key: Some("deps-protected".into()),
                    outcome: TransferOutcome::HitShared,
                    bytes: 1024,
                    files: 0,
                },
            },
            RunnerMsg::Heartbeat {
                cache: Some(CacheUsage {
                    bytes: 5,
                    entries: 1,
                    max_bytes: 10,
                    parts: Some(CacheParts { jobs: CachePart { bytes: 5, entries: 1 }, ..CacheParts::default() }),
                    mirrors: Some(MirrorsUsage { bytes: 2, entries: 1, max_bytes: 20 }),
                    projects: vec![ProjectCaches { project_id: 7, bytes: 5, entries: 1 }],
                }),
                host: Some(HostUsage {
                    cpus: 8,
                    cpu_percent: Some(12),
                    memory_bytes: 100,
                    memory_used_bytes: Some(40),
                    disks: vec![DiskUsage { holds: vec![DiskUse::Jobs, DiskUse::Caches], total_bytes: 1000, free_bytes: 10 }],
                }),
            },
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
