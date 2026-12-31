//! Between the runner and its step agent: the agent
//! runs inside the job's environment and runs its steps; the runner starts
//! that environment and relays.
//!
//! - Runner → agent: JSON lines on the agent's stdin. First [`ToAgent::Start`],
//!   then [`ToAgent::Cancel`] if the job is canceled. End of input cancels too
//!   (the runner is gone). A [`ToAgent::Data`] line is followed by that many
//!   raw bytes.
//! - Agent → runner: frames on its stdout, `kind u8 | len u32 (BE) | payload`:
//!   [`KIND_LOG`] carries log bytes (already masked), [`KIND_EVENT`] a JSON
//!   [`FromAgent`], [`KIND_DATA`] a piece of a tar. Its stderr is for its own
//!   diagnostics.
//!
//! A transfer step ([`crate::job::StepKind::transfer`]), after its
//! `StepStarted`:
//! - out of the workspace: the agent writes the tar to [`OUT_FILE`] and
//!   sends [`FromAgent::Packed`] with `in_file`; the runner reads the file
//!   out of the environment (Docker's archive API: a container's stdout
//!   moves about 80 MB/s, the archive API twenty times more), stores or
//!   uploads it and answers [`ToAgent::TransferDone`], and the agent removes
//!   the file. When the file can't be written (not root, a read-only or
//!   full disk), the agent falls back to data frames on stdout, then
//!   `Packed` without `in_file`. Executors run the agent as root, so the
//!   file is the rule.
//!   A cache still as it was restored isn't packed: the agent sends only
//!   [`FromAgent::Unchanged`], and the runner answers `TransferDone` once it
//!   has seen to its own copy.
//! - into it: the runner sends the tar as `Data` lines, then `DataEnd`, and
//!   the agent unpacks it as it comes; or the runner sends only
//!   `TransferDone` (nothing to unpack, or it failed).
//!
//! A function from an OCI image (an action step, or a function a function
//! calls): the agent asks with [`FromAgent::Fetch`]; the runner pulls it and
//! sends its files as a tar (`Data` lines, then `DataEnd`), then
//! [`ToAgent::Fetched`] with the digest it pulled, or only `Fetched`
//! without one when it couldn't (it has logged why). One fetch at a time.
//!
//! A Docker action (ADR-0029 amendment 10): the agent asks with
//! [`FromAgent::Container`]; the runner pulls the image and runs it beside
//! the job's container, with [`GITHUB_DIR`] mounted at [`CONTAINER_GITHUB`]
//! and the workspace at [`CONTAINER_WORKSPACE`], and relays what it prints
//! as [`ToAgent::Output`] lines, each followed by its bytes, for the agent
//! to mask and read workflow commands from. Then [`ToAgent::ContainerEnded`].
//! [`FromAgent::StopContainer`] stops it (a timeout, a cancel), its image
//! still being pulled too. One container at a time; each message names the
//! container by the id its request gave, so what comes late of one the agent
//! gave up on isn't taken for the next one's.

use serde::{Deserialize, Serialize};

use crate::job::{EnvVar, Step};
use crate::message::{FailureReason, Outcome};

/// Where executors put the agent in the job's environment.
pub const AGENT_PATH: &str = "/forgust/agent";
/// The job's workspace, in every executor.
pub const WORKSPACE: &str = "/workspace";
/// Where executors put the Node that runs JavaScript actions, read-only:
/// `VERSION`, and `glibc/bin/node` and `musl/bin/node` (ADR-0029
/// amendment 9). Missing when the runner has none.
pub const NODE_PATH: &str = "/forgust/node";
/// Where the agent writes an outgoing tar: its own directory, root's, not
/// the steps' user's. One transfer at a time, so one file.
pub const OUT_DIR: &str = "/forgust/out";
pub const OUT_FILE: &str = "/forgust/out/transfer.tar";
/// The out file's name in its directory.
pub const OUT_FILE_NAME: &str = "transfer.tar";
/// Where the job's container has the folder its Docker actions see as
/// [`CONTAINER_GITHUB`]: their home, the event, their step files.
pub const GITHUB_DIR: &str = "/forgust/github";
/// [`GITHUB_DIR`] in a Docker action's container, as on GitHub.
pub const CONTAINER_GITHUB: &str = "/github";
/// The workspace in a Docker action's container, its working directory.
pub const CONTAINER_WORKSPACE: &str = "/github/workspace";
/// In the workspace, the repository the runner made from its mirror of the
/// project (`.git` of the job's commit, without a remote): the first
/// checkout makes it the workspace's `.git` instead of fetching.
pub const SEED_DIR: &str = ".forgust-seed.git";

pub const KIND_LOG: u8 = 0;
pub const KIND_EVENT: u8 = 1;
pub const KIND_DATA: u8 = 2;
/// Largest payload of one frame.
pub const FRAME_MAX: usize = 1 << 20;
/// What comes before a frame's payload: its kind, and its length (u32, big-endian).
const HEADER: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToAgent {
    Start(Box<AgentJob>),
    /// Stop the running step; then only `when: always` steps run.
    Cancel,
    /// `len` raw bytes of a tar follow this line.
    Data {
        len: usize,
    },
    /// The tar is whole.
    DataEnd,
    /// The runner's side of a transfer step is done: `ok` false fails the
    /// step (the runner has logged why).
    TransferDone {
        ok: bool,
        /// A cache restored: the key it was kept under, without its scope
        /// (the step's own key on an exact hit, else the fallback that matched).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        matched_key: Option<String>,
    },
    /// Answer to `Fetch`: the function's files came before it as a tar;
    /// None if it couldn't be fetched.
    Fetched {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        digest: Option<String>,
    },
    /// `len` bytes container `id` printed follow this line.
    Output {
        id: u32,
        len: usize,
    },
    /// Container `id` is gone: its exit code, None when it didn't run (the
    /// runner has said why, or it was stopped first).
    ContainerEnded {
        id: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
    },
}

/// What a [`FromAgent::Fetch`] asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FetchKind {
    /// A function in an OCI image: the runner pulls it from its registry.
    #[default]
    Oci,
    /// An action in a git repository: the runner downloads the commit from
    /// the server (asking the server to pin the reference first when it
    /// has no commit). `Fetched` answers with the commit.
    Git,
}

impl FetchKind {
    pub fn is_oci(&self) -> bool {
        matches!(self, FetchKind::Oci)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentJob {
    /// Absolute; created if missing.
    pub workspace: String,
    /// Every step's environment, over the image's (later entries win).
    pub env: Vec<EnvVar>,
    /// Variables to evaluate before the first step, over `env`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runtime_env: Vec<crate::job::StepVar>,
    /// The job token: checkout authenticates with it, and it's masked.
    pub token: String,
    /// Run every step as this user (`name`, `uid`, `name:group`, `uid:gid`),
    /// the image's own. The agent then starts as root, gives the user the
    /// workspace, and switches to it for each step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    pub steps: Vec<Step>,
    /// The job's outputs, to evaluate once the steps ended.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<crate::job::StepVar>,
    /// The jobs it needs: what `needs.<job>` reads.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub needs: std::collections::BTreeMap<String, crate::job::Need>,
    /// The Node that runs JavaScript actions, when the executor gave the
    /// job one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<AgentNode>,
    /// [`GITHUB_DIR`], when the executor runs Docker actions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_dir: Option<String>,
    /// The workspace holds [`SEED_DIR`], with the commit of the job's first
    /// checkout, at its depth.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub seeded: bool,
    /// The runner runs a checkout in its git image ([`ContainerImage::Git`])
    /// when the job's image has no git: the Docker executor.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub checkout_helper: bool,
    /// Where an outgoing transfer's tar is written for the runner to read,
    /// when not [`OUT_DIR`] (a host executor: the job's own directory).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_dir: Option<String>,
}

/// A Docker action's container, to run beside the job's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerRun {
    /// The agent's, for the runner's answers.
    pub id: u32,
    pub image: ContainerImage,
    /// Replaces the image's entrypoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Its variables, over the image's.
    pub env: Vec<(String, String)>,
}

impl ContainerRun {
    /// A container of `image` as it is: its entrypoint, its command.
    pub fn of(image: ContainerImage) -> Self {
        Self { id: 0, image, entrypoint: None, args: vec![], env: vec![] }
    }
}

/// Where a container's image comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum ContainerImage {
    /// A `uses: docker://`'s image (`alpine:3`), at the digest the pipeline
    /// pinned; without one (inside a composite action), the runner pins it
    /// for the rest of the job. It counts as one of the job's references,
    /// from an allowed source.
    Pull {
        image: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        digest: Option<String>,
    },
    /// A Docker action's `image: docker://…`, the action's choice: pulled
    /// as written once per job, its digest reported.
    Image { image: String },
    /// A Docker action's Dockerfile, a path in its repository at `commit`
    /// (one the job fetched): built from the runner's copy, and kept for
    /// its later jobs.
    Build { commit: String, dockerfile: String },
    /// A local action's Dockerfile, a path in the workspace: built from the
    /// job's checkout, for the job alone.
    BuildLocal { dockerfile: String },
    /// The runner's git image (`[docker] git_image`): a checkout's git
    /// commands, for an image without git.
    Git,
}

/// The runner's Node in the job: a folder with `glibc/bin/node` and
/// `musl/bin/node` (ADR-0029 amendment 9).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentNode {
    /// [`NODE_PATH`] for the Docker executor.
    pub dir: String,
    /// `24.24.0`: actions written for a newer Node are refused.
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromAgent {
    StepStarted {
        id: String,
    },
    StepEnded {
        id: String,
        outcome: Outcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
    },
    /// The files of a function in an OCI image, or of an action in a git
    /// repository: `reference` as written, and its digest (the commit of
    /// a git action) when the server pinned it.
    Fetch {
        reference: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        digest: Option<String>,
        #[serde(default, skip_serializing_if = "FetchKind::is_oci")]
        kind: FetchKind,
    },
    /// A transfer step's tar is whole: this many files, this many bytes of
    /// content.
    Packed {
        id: String,
        files: u64,
        bytes: u64,
        /// The tar is [`OUT_FILE`], not the data frames.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        in_file: bool,
    },
    /// The cache of save step `id` is still as this job restored it, under
    /// the same key: no tar comes, the runner's copy is the one to keep.
    Unchanged {
        id: String,
    },
    /// Run a Docker action's container.
    Container(Box<ContainerRun>),
    /// Stop container `id`: SIGTERM, then SIGKILL 10 s later; before it
    /// starts, it doesn't.
    StopContainer {
        id: u32,
    },
    /// How the job ended: the last message, unless caches are still to be
    /// saved.
    Done {
        outcome: Outcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        failure_reason: Option<FailureReason>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        /// The job's outputs, evaluated.
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        outputs: std::collections::BTreeMap<String, String>,
        /// The steps whose caches the agent saves now, the job over: each as
        /// a step again, then `Saved`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        saves: Vec<String>,
    },
    /// The last message, after `Done`: its `saves` are over.
    Saved,
}

impl FromAgent {
    pub fn success() -> Self {
        Self::ended(Outcome::Success, None, None)
    }

    pub fn failed(reason: FailureReason, exit_code: Option<i32>) -> Self {
        Self::ended(Outcome::Failed, Some(reason), exit_code)
    }

    pub fn canceled() -> Self {
        Self::ended(Outcome::Canceled, None, None)
    }

    fn ended(outcome: Outcome, failure_reason: Option<FailureReason>, exit_code: Option<i32>) -> Self {
        Self::Done { outcome, failure_reason, exit_code, outputs: Default::default(), saves: vec![] }
    }
}

/// One frame from the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentFrame {
    Log(Vec<u8>),
    Event(FromAgent),
    Data(Vec<u8>),
}

pub fn encode(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len().saturating_add(HEADER));
    out.push(kind);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

#[allow(clippy::expect_used, reason = "our own types: nothing received makes it fail")]
pub fn encode_event(ev: &FromAgent) -> Vec<u8> {
    encode(KIND_EVENT, &serde_json::to_vec(ev).expect("events serialize"))
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AgentFrameError {
    #[error("frame kind {0} unknown")]
    Kind(u8),
    #[error("frame of {0} bytes is too large")]
    TooLarge(usize),
    #[error("bad event: {0}")]
    Event(String),
}

/// Splits the agent's stdout, read in pieces of any size, into frames.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
}

impl Decoder {
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// The next whole frame, if there is one.
    pub fn next_frame(&mut self) -> Result<Option<AgentFrame>, AgentFrameError> {
        let Some(&[kind, a, b, c, d]) = self.buf.first_chunk::<HEADER>() else { return Ok(None) };
        let len = u32::from_be_bytes([a, b, c, d]) as usize;
        if len > FRAME_MAX {
            return Err(AgentFrameError::TooLarge(len));
        }
        let whole = len.saturating_add(HEADER);
        if self.buf.len() < whole {
            return Ok(None);
        }
        let payload: Vec<u8> = self.buf.drain(..whole).skip(HEADER).collect();
        match kind {
            KIND_LOG => Ok(Some(AgentFrame::Log(payload))),
            KIND_DATA => Ok(Some(AgentFrame::Data(payload))),
            KIND_EVENT => {
                serde_json::from_slice(&payload).map(|e| Some(AgentFrame::Event(e))).map_err(|e| AgentFrameError::Event(e.to_string()))
            }
            k => Err(AgentFrameError::Kind(k)),
        }
    }

    /// Bytes of an unfinished frame left over.
    pub fn pending(&self) -> usize {
        self.buf.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_split_anywhere() {
        let mut bytes = encode(KIND_LOG, b"hello\n");
        bytes.extend(encode_event(&FromAgent::StepStarted { id: "a".into() }));
        bytes.extend(encode(KIND_LOG, b""));
        let mut d = Decoder::default();
        let mut got = Vec::new();
        for b in &bytes {
            d.push(std::slice::from_ref(b));
            while let Some(f) = d.next_frame().unwrap() {
                got.push(f);
            }
        }
        assert_eq!(
            got,
            [AgentFrame::Log(b"hello\n".to_vec()), AgentFrame::Event(FromAgent::StepStarted { id: "a".into() }), AgentFrame::Log(vec![])]
        );
        assert_eq!(d.pending(), 0);
    }

    #[test]
    fn wire_shape() {
        assert_eq!(serde_json::to_string(&ToAgent::Cancel).unwrap(), r#"{"type":"cancel"}"#);
        assert_eq!(serde_json::to_string(&ToAgent::Data { len: 3 }).unwrap(), r#"{"type":"data","len":3}"#);
        assert_eq!(
            serde_json::to_string(&ToAgent::TransferDone { ok: true, matched_key: None }).unwrap(),
            r#"{"type":"transfer_done","ok":true}"#
        );
        assert_eq!(
            serde_json::to_string(&ToAgent::TransferDone { ok: true, matched_key: Some("deps-".into()) }).unwrap(),
            r#"{"type":"transfer_done","ok":true,"matched_key":"deps-"}"#
        );
        let done = FromAgent::Done {
            outcome: Outcome::Failed,
            failure_reason: Some(FailureReason::ScriptFailure),
            exit_code: Some(2),
            outputs: Default::default(),
            saves: vec![],
        };
        assert_eq!(
            serde_json::to_value(&done).unwrap(),
            serde_json::json!({"type":"done","outcome":"failed","failure_reason":"script_failure","exit_code":2})
        );
        let mut d = Decoder::default();
        d.push(&[9, 0, 0, 0, 0]);
        assert_eq!(d.next_frame(), Err(AgentFrameError::Kind(9)));
    }

    #[test]
    fn containers_on_the_wire() {
        assert_eq!(serde_json::to_string(&ToAgent::Output { id: 1, len: 5 }).unwrap(), r#"{"type":"output","id":1,"len":5}"#);
        assert_eq!(
            serde_json::to_string(&ToAgent::ContainerEnded { id: 1, exit_code: None }).unwrap(),
            r#"{"type":"container_ended","id":1}"#
        );
        let run = FromAgent::Container(Box::new(ContainerRun {
            id: 2,
            args: vec!["-c".into()],
            env: vec![("A".into(), "1".into())],
            ..ContainerRun::of(ContainerImage::Pull { image: "alpine:3".into(), digest: Some("sha256:ab".into()) })
        }));
        assert_eq!(
            serde_json::to_value(&run).unwrap(),
            serde_json::json!({"type":"container","id":2,"image":{"from":"pull","image":"alpine:3","digest":"sha256:ab"},
                "args":["-c"],"env":[["A","1"]]})
        );
        assert_eq!(serde_json::to_string(&FromAgent::StopContainer { id: 2 }).unwrap(), r#"{"type":"stop_container","id":2}"#);
        assert_eq!(serde_json::to_value(ContainerImage::Git).unwrap(), serde_json::json!({"from":"git"}));
    }

    #[test]
    fn packed_over_stdout_reads_as_before() {
        let old = r#"{"type":"packed","id":"s","files":1,"bytes":2}"#;
        let p: FromAgent = serde_json::from_str(old).unwrap();
        assert_eq!(p, FromAgent::Packed { id: "s".into(), files: 1, bytes: 2, in_file: false });
        assert_eq!(serde_json::to_string(&p).unwrap(), old);
    }
}
