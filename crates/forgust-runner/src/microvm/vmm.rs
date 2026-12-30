//! One virtual machine: Cloud Hypervisor's process, in a network namespace of
//! its own when it has a network, and the requests its init answers.
//!
//! The network is `pasta`'s: what the guest opens leaves through ordinary
//! sockets of this host, without root nor firewall rules. This host's own
//! loopback is not reachable from it.

use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use forgust_runner_protocol::vm::{self, Answer, Program, Root, ToGuest};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};

use super::cgroup::{Group, Groups};
use super::console::Console;
use crate::actions::{Say, stop_asked};
use crate::agent_session::ToStdin;

/// How long a guest may take to answer.
const BOOT: Duration = Duration::from_secs(30);
/// What the guest resolves names with: pasta hands it to this host's resolver.
pub(super) const DNS: &str = "10.200.0.53";
/// In the namespace: the guest's end of the wire, then the VMM (`"$@"`).
const NETWORK: &str = "ip tuntap add tap0 mode tap && ip link set tap0 address 02:00:00:00:00:01 \
    && ip addr add 172.30.0.1/30 dev tap0 && ip link set tap0 up && ip link set lo up \
    && ip route add $SERVICES via 172.30.0.2 \
    && echo 1 > /proc/sys/net/ipv4/ip_forward && exec \"$@\"";
const GUEST_NETWORK: &str = " ip=172.30.0.2::172.30.0.1:255.255.255.252:forgust-job:eth0:off";

/// The most an answer takes: an image's configuration is in one.
const MAX_ANSWER: u64 = 16 << 20;
/// A PCI segment has 32 slots, its bridge's among them: the VM starts with
/// what it has in the first, the disks added later go in the others.
const SEGMENTS: usize = 5;
const SEGMENT_DISKS: usize = 30;

/// Cloud Hypervisor's own socket, in the VM's folder.
const API: &str = "api.sock";

/// What every VM is made of.
#[derive(Debug, Clone)]
pub(super) struct Parts {
    pub(super) cloud_hypervisor: PathBuf,
    pub(super) kernel: PathBuf,
    pub(super) pasta: PathBuf,
    pub(super) initramfs: PathBuf,
    /// Where each VM gets a cgroup, if this runner can make some.
    pub(super) groups: Option<Groups>,
}

pub(super) struct Disk {
    pub(super) path: PathBuf,
    pub(super) read_only: bool,
}

pub(super) struct Spec<'a> {
    /// [`vm::MODE_BUILD`] or [`vm::MODE_JOB`].
    pub(super) mode: &'a str,
    pub(super) cpus: u32,
    pub(super) memory_mb: u64,
    pub(super) disks: Vec<Disk>,
    /// The device of the runner's Node, among them.
    pub(super) node: Option<String>,
}

/// A running VM; dropped, it is killed.
pub(super) struct Vm {
    dir: PathBuf,
    child: Mutex<tokio::process::Child>,
    group: Option<Group>,
    console: Console,
    /// The disks added since it started, by what they are.
    added: tokio::sync::Mutex<Vec<PathBuf>>,
}

impl Vm {
    /// Start a VM whose sockets are in `dir`, which is its own.
    pub(super) fn start(parts: &Parts, dir: &Path, spec: &Spec) -> Result<Self> {
        let mut args: Vec<String> = Vec::new();
        let mut arg = |name: &str, value: String| args.extend([name.to_owned(), value]);
        // a build is given all it needs
        let network = spec.mode == vm::MODE_JOB;
        let guest_network = if network { GUEST_NETWORK } else { "" };
        let node = spec.node.as_ref().map(|n| format!(" {}{n}", vm::NODE_PARAM)).unwrap_or_default();
        arg("--kernel", text(&parts.kernel)?);
        arg("--initramfs", text(&parts.initramfs)?);
        // a panic resets the guest, which ends its connections
        arg("--cmdline", format!("console=ttyS0 quiet panic=-1 {}{}{node}{guest_network}", vm::MODE_PARAM, spec.mode));
        arg("--cpus", format!("boot={}", spec.cpus));
        arg("--memory", format!("size={}M", spec.memory_mb));
        arg("--vsock", format!("cid=3,socket={}/vsock.sock", text(dir)?));
        arg("--api-socket", format!("path={}", text(&dir.join(API))?));
        arg("--platform", format!("num_pci_segments={SEGMENTS}"));
        let console = dir.join("console");
        arg("--serial", format!("file={}", text(&console)?));
        arg("--console", "off".into());
        args.push("--disk".into());
        for d in &spec.disks {
            args.push(format!("path={},image_type=raw,readonly={}", text(&d.path)?, if d.read_only { "on" } else { "off" }));
        }
        let mut cmd = if network {
            args.extend(["--net".into(), "tap=tap0,mac=52:54:00:12:34:56".into()]);
            let mut cmd = tokio::process::Command::new(&parts.pasta);
            cmd.args(["--config-net", "--quiet", "--foreground", "-a", "10.200.0.2", "-n", "24", "-g", "10.200.0.1"]);
            // neither this host's loopback, nor ports of one opened on the other
            cmd.args(["--no-map-gw", "-t", "none", "-u", "none", "-T", "none", "-U", "none", "--dns-forward", DNS]);
            cmd.args(["--", "env", &format!("SERVICES={}", vm::NETWORK), "sh", "-c", NETWORK, "sh"]).arg(&parts.cloud_hypervisor);
            cmd
        } else {
            tokio::process::Command::new(&parts.cloud_hypervisor)
        };
        let (console, log) = (Console::new(&console)?, std::fs::File::options().write(true).open(&console)?);
        cmd.args(args).env_clear().env("PATH", super::tools_path()).current_dir("/");
        cmd.stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log).kill_on_drop(true);
        // no file larger than the largest disk it writes
        let largest =
            spec.disks.iter().filter(|d| !d.read_only).filter_map(|d| std::fs::metadata(&d.path).ok()).map(|m| m.len()).max().unwrap_or(0);
        let limit = libc::rlimit { rlim_cur: largest + (1 << 20), rlim_max: largest + (1 << 20) };
        let group = parts.groups.as_ref().map(|g| g.vm(spec.cpus, spec.memory_mb)).transpose().context("the VM's cgroup")?;
        let procs = group.as_ref().map(Group::procs).transpose()?;
        // SAFETY: between fork and exec only async-signal-safe calls, on data prepared before
        unsafe {
            cmd.pre_exec(move || {
                if libc::setsid() < 0 || libc::setrlimit(libc::RLIMIT_FSIZE, &limit) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if let Some(p) = &procs
                    && libc::write(p.as_raw_fd(), c"0".as_ptr().cast(), 1) != 1
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn().context("starting the VM")?;
        Ok(Self { dir: dir.to_owned(), child: Mutex::new(child), group, console, added: Default::default() })
    }

    /// A connection to the guest's init, once it answers.
    async fn connect(&self) -> Result<UnixStream> {
        let socket = self.dir.join("vsock.sock");
        let deadline = tokio::time::Instant::now() + BOOT;
        loop {
            if let Some(status) = self.child.lock().unwrap_or_else(|e| e.into_inner()).try_wait()? {
                bail!("the VM ended ({status}): {}", self.said());
            }
            match tokio::time::timeout_at(deadline, dial(&socket)).await {
                Ok(Ok(s)) => return Ok(s),
                Ok(Err(_)) => tokio::time::sleep(Duration::from_millis(5)).await,
                Err(_) => bail!("the VM didn't answer in {} s: {}", BOOT.as_secs(), self.said()),
            }
        }
    }

    /// Ask the init `request`.
    pub(super) async fn ask(&self, request: &ToGuest) -> Result<()> {
        self.answer(request).await?.ok().map(drop).map_err(anyhow::Error::msg)
    }

    /// [`Vm::ask`], with all of the init's answer. An error: it gave none.
    pub(super) async fn answer(&self, request: &ToGuest) -> Result<Answer> {
        self.exchange(request, None).await
    }

    /// Unpack in the guest's folder `to`, as an image's `layer` or not, the
    /// tar that `send`'s task sends.
    pub(super) async fn unpack(
        &self,
        to: &str,
        layer: bool,
        send: impl FnOnce(mpsc::Sender<Bytes>) -> tokio::task::JoinHandle<std::io::Result<()>>,
    ) -> Result<()> {
        let (tx, rx) = mpsc::channel(4);
        let sending = send(tx);
        let answer = self.exchange(&ToGuest::Unpack { to: to.to_owned(), layer }, Some(rx)).await?;
        // the guest's own error first: the sender's is then only that nobody listens
        answer.ok().map_err(anyhow::Error::msg)?;
        Ok(sending.await??)
    }

    async fn exchange(&self, request: &ToGuest, tar: Option<mpsc::Receiver<Bytes>>) -> Result<Answer> {
        let (from, mut to) = self.send(request).await?.into_split();
        let sending = async {
            if let Some(mut tar) = tar {
                while let Some(b) = tar.recv().await {
                    for piece in b.chunks(vm::CHUNK_MAX) {
                        to.write_all(&(piece.len() as u32).to_be_bytes()).await?;
                        to.write_all(piece).await?;
                    }
                }
                to.write_all(&0u32.to_be_bytes()).await?;
            }
            // the connection stays open: its end would be the guest's too
            std::future::pending::<std::io::Result<()>>().await
        };
        let mut from = BufReader::new(from);
        let answered = {
            let reading = answer_line(&mut from);
            tokio::pin!(reading, sending);
            tokio::select! {
                r = &mut reading => r,
                // it stopped reading: its answer says why
                Err(_) = &mut sending => reading.await,
            }
        };
        let Ok(line) = answered else { bail!("the VM went away: {}", self.said()) };
        serde_json::from_str(&line).context("the VM's answer")
    }

    /// A connection with `request` sent.
    pub(super) async fn send(&self, request: &ToGuest) -> Result<UnixStream> {
        let mut s = self.connect().await?;
        let mut line = serde_json::to_vec(request)?;
        line.push(b'\n');
        s.write_all(&line).await?;
        Ok(s)
    }

    /// Add an image's disk to the running VM, unless it has it: what a program has as its root.
    pub(super) async fn add_disk(&self, disk: &Path) -> Result<Root> {
        let mut added = self.added.lock().await;
        let at = match added.iter().position(|d| d == disk) {
            Some(at) => at,
            None => {
                let segment = 1 + added.len() / SEGMENT_DISKS;
                anyhow::ensure!(segment < SEGMENTS, "a job's Docker actions have at most {} images", (SEGMENTS - 1) * SEGMENT_DISKS);
                let serial = format!("added{}", added.len());
                let config = serde_json::json!({
                    "path": text(disk)?, "readonly": true, "image_type": "Raw", "serial": serial, "pci_segment": segment,
                });
                put(&self.dir.join(API), "vm.add-disk", &config).await.context("adding a disk to the job's VM")?;
                added.push(disk.to_owned());
                added.len() - 1
            }
        };
        Ok(Root::Serial(format!("added{at}")))
    }

    /// Run `program` beside the job to its end, what it prints to `say`: its
    /// exit code. Stopped when asked: SIGTERM, then SIGKILL.
    pub(super) async fn container(&self, program: Program, say: &Say, stopped: &mut watch::Receiver<bool>) -> Result<Option<i32>> {
        let (from, mut to) = self.send(&ToGuest::Container(program)).await?.into_split();
        let mut from = BufReader::new(from);
        let reading = async {
            loop {
                let len = from.read_u32().await? as usize;
                anyhow::ensure!(len <= vm::CHUNK_MAX, "a chunk is too large");
                if len == 0 {
                    break;
                }
                let mut chunk = vec![0; len];
                from.read_exact(&mut chunk).await?;
                // the agent is gone: the program still ends, or is stopped with the job
                let _ = say.to_agent.send(ToStdin::Output(say.id, chunk.into())).await;
            }
            anyhow::Ok(serde_json::from_str::<Answer>(&answer_line(&mut from).await?)?)
        };
        tokio::pin!(reading);
        let answer = tokio::select! {
            r = &mut reading => r,
            () = stop_asked(stopped) => {
                let _ = to.write_all(b"s").await;
                reading.await
            }
        };
        let answer = answer.with_context(|| format!("the VM went away: {}", self.said()))?;
        Ok(answer.ok().map_err(anyhow::Error::msg)?.exit_code)
    }

    /// The end of what the VM and its kernel said.
    pub(super) fn said(&self) -> String {
        self.console.end()
    }

    pub(super) fn kill(&self) {
        if let Some(g) = &self.group {
            g.kill();
        } else {
            kill_under(&self.dir);
        }
    }
}

impl Drop for Vm {
    fn drop(&mut self) {
        self.kill();
    }
}

/// The guest's line, whole: a job's root may be the one writing it.
async fn answer_line(from: &mut (impl AsyncBufRead + Unpin)) -> std::io::Result<String> {
    let mut line = String::new();
    from.take(MAX_ANSWER).read_line(&mut line).await?;
    if line.ends_with('\n') { Ok(line) } else { Err(std::io::ErrorKind::UnexpectedEof.into()) }
}

/// Cloud Hypervisor's socket for the guest's vsock: a line names the port.
async fn dial(socket: &Path) -> std::io::Result<UnixStream> {
    let mut s = UnixStream::connect(socket).await?;
    s.write_all(format!("CONNECT {}\n", vm::PORT).as_bytes()).await?;
    let mut line = Vec::new();
    while line.last() != Some(&b'\n') {
        line.push(s.read_u8().await?);
        if line.len() > 64 {
            break;
        }
    }
    if line.starts_with(b"OK ") { Ok(s) } else { Err(std::io::ErrorKind::ConnectionRefused.into()) }
}

/// One request to Cloud Hypervisor's API, on its socket.
async fn put(socket: &Path, what: &str, body: &serde_json::Value) -> Result<()> {
    let client = reqwest::Client::builder().unix_socket(socket).timeout(BOOT).build()?;
    let answer = client.put(format!("http://vm/api/v1/{what}")).json(body).send().await.context("Cloud Hypervisor didn't answer")?;
    let status = answer.status();
    anyhow::ensure!(status.is_success(), "{status} {}", answer.text().await.unwrap_or_default());
    Ok(())
}

fn text(p: &Path) -> Result<String> {
    let s = p.to_str().with_context(|| format!("{} isn't UTF-8", p.display()))?;
    // Cloud Hypervisor's options are lists
    anyhow::ensure!(!s.contains([',', '"', '[', ']']), "{s}: a VM's paths can't hold `,`, `\"`, `[` or `]`");
    Ok(s.to_owned())
}

/// SIGKILL the VMs whose folder is `dir` or in it: the VMM and its pasta,
/// which would each outlive the other.
pub(super) fn kill_under(dir: &Path) {
    let start = format!("socket={}/", dir.display());
    crate::kill_where(|pid| {
        // a zombie's is empty
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        String::from_utf8_lossy(&cmdline).split(['\0', ',']).any(|a| a.starts_with(&start) && a.ends_with("/vsock.sock"))
    });
}
