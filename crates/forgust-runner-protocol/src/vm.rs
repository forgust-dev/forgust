//! Between the runner and the init of a micro-VM: the step agent again,
//! started by the guest's kernel as `/init`.
//!
//! The runner connects to vsock port [`PORT`] and writes one JSON line, a
//! [`ToGuest`]. [`ToGuest::Unpack`] is followed by a tar in chunks (`len u32
//! (BE) | bytes`, the last one empty); like the others it is
//! answered with a line, an [`Answer`]. [`ToGuest::Run`] has no answer: the
//! connection becomes the step agent's stdin and stdout ([`crate::agent`]).

use serde::{Deserialize, Serialize};

/// Where the guest listens.
pub const PORT: u32 = 1024;
/// On the kernel's command line, what the VM is for: [`MODE_BUILD`] or [`MODE_JOB`].
pub const MODE_PARAM: &str = "forgust.vm=";
/// Fills its first disk, an empty ext4, with the tars it is sent.
pub const MODE_BUILD: &str = "build";
/// Runs a job: its first disk is the image, read-only, the second the job's
/// own, an empty ext4; then the images of its services and the runner's Node,
/// read-only.
pub const MODE_JOB: &str = "job";
/// On the command line of a job's VM, the device of the runner's Node, if it has one.
pub const NODE_PARAM: &str = "forgust.node=";
/// Where a job's root is in its VM, as the init (outside it) sees it.
pub const JOB_ROOT: &str = "/root";
/// Largest chunk of a tar.
pub const CHUNK_MAX: usize = 4 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToGuest {
    /// Unpack the tar that follows in folder `to`; with `layer`, as an
    /// image's layer: its `.wh.` entries remove what earlier ones put there.
    Unpack { to: String, layer: bool },
    /// The disk is complete: written out, and read-only from now on.
    Finish,
    /// Start a service: answered once its program runs.
    Service(Program),
    /// Run `command` in the service `id`, as its user: answered with an error
    /// when it doesn't exit 0 in time.
    Check { id: String, command: Vec<String>, timeout_ms: u64 },
    /// Start the step agent, with this environment (the image's).
    Run { env: Vec<(String, String)>, names: Names },
    /// Run a program beside the job to its end, one connection each. What it
    /// prints comes in chunks, as a tar's does, then the [`Answer`]. A byte
    /// on the connection stops it ([`STOP_GRACE_SECS`]), its end kills it.
    Container(Program),
    /// The image a build left in the folder `layout` (an OCI layout, its
    /// layers not compressed) unpacked in `to`: answered with its
    /// configuration. On `disk`, if any: whole and written when answered.
    Assemble {
        layout: String,
        to: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        disk: Option<String>,
    },
}

/// From a container's SIGTERM to its SIGKILL.
pub const STOP_GRACE_SECS: u64 = 10;

/// A program of an image beside the job in its VM, in namespaces of its own:
/// a service, a Docker action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Program {
    /// Its own in the VM, a file name.
    pub id: String,
    /// Its host name.
    pub host: String,
    /// The index of its own network ([`service_address`]); the job's if unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<u8>,
    pub root: Root,
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Root when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    pub directory: String,
    /// Its image's volumes: folders of the VM's disk itself, which hold what
    /// an overlay can't (another engine's layers).
    #[serde(default)]
    pub volumes: Vec<String>,
    /// Folders of the VM it sees: where they are, and where it has them.
    #[serde(default)]
    pub binds: Vec<(String, String)>,
    pub names: Names,
}

/// Where a program's image is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Root {
    /// A disk the VM started with: `/dev/vdc`.
    Device(String),
    /// The disk of this serial number, added since.
    Serial(String),
    /// A folder of the VM ([`ToGuest::Assemble`]).
    Folder(String),
}

/// What the job and its services find others by.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Names {
    pub dns: String,
    /// `/etc/hosts`: an address and its names.
    pub hosts: Vec<(String, Vec<String>)>,
}

/// The networks of a VM's services are in it (`172.30.0.0/30` is the VM's own).
pub const NETWORK: &str = "172.30.0.0/16";

/// The address of service `index`, in a /30 of its own.
pub fn service_address(index: u8) -> [u8; 4] {
    [172, 30, index + 1, 2]
}

/// The VM's own address on the network of service `index`: its way out.
pub fn service_gateway(index: u8) -> [u8; 4] {
    [172, 30, index + 1, 1]
}

/// The most services a job may have in a VM.
pub const MAX_SERVICES: usize = 20;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    /// Why it failed, if it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The service checked isn't running any more.
    #[serde(default)]
    pub stopped: bool,
    /// How a container ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// An assembled image's configuration, as its registry would have it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<String>,
    /// With an error of a service: the last it printed.
    #[serde(default)]
    pub output: String,
}

impl Answer {
    /// An error if it says one.
    pub fn ok(self) -> Result<Self, String> {
        match self.error {
            Some(e) => Err(e),
            None => Ok(self),
        }
    }
}
