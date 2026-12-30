//! The agent as a micro-VM's init: it is all of the guest's initramfs.
//!
//! It mounts what the VM is for ([`vm::MODE_BUILD`], [`vm::MODE_JOB`]),
//! and serves the runner on vsock ([`forgust_runner_protocol::vm`]).
//! A job's root is an overlay: the image's disk, read-only, under the job's
//! own. The steps' agent is this binary again, started there; the job's
//! services and its Docker actions run beside it ([`service`]).
//!
//! It has one thread, always: it forks without `exec`.

mod net;
mod service;

use std::collections::HashSet;
use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use forgust_runner_protocol::agent;
use forgust_runner_protocol::vm::{self, Answer, Names, ToGuest};

use self::service::Services;

/// Where the guest's root is made, before moving into it.
const ROOT: &str = vm::JOB_ROOT;

/// Whether this process is a micro-VM's init (a container's entrypoint is
/// PID 1 too, under another name).
pub fn is_init() -> bool {
    std::process::id() == 1 && std::env::args_os().next().is_some_and(|a| a == "/init")
}

/// Serve the runner until the job's agent ends, then power off.
pub fn init() -> ! {
    if let Err(e) = serve() {
        eprintln!("forgust init: {e}");
    }
    // SAFETY: plain system calls; powering off is all that's left to do
    unsafe {
        libc::sync();
        libc::reboot(libc::RB_POWER_OFF);
        libc::_exit(1)
    }
}

fn serve() -> Result<(), String> {
    mount("proc", "/proc", "proc", 0, "").map_err(|e| e.to_string())?;
    mount("dev", "/dev", "devtmpfs", 0, "").map_err(|e| e.to_string())?;
    let cmdline = std::fs::read_to_string("/proc/cmdline").map_err(|e| format!("the kernel's command line: {e}"))?;
    let param = |name: &str| cmdline.split_whitespace().find_map(|p| p.strip_prefix(name));
    match param(vm::MODE_PARAM).unwrap_or_default() {
        vm::MODE_BUILD => {
            mount("/dev/vda", ROOT, "ext4", 0, "noinit_itable").map_err(|e| e.to_string())?;
            let _ = std::fs::remove_dir(format!("{ROOT}/lost+found"));
            // an image's links are from its own root
            enter(ROOT).map_err(|e| format!("entering the disk: {e}"))?;
        }
        vm::MODE_JOB => job_root(param(vm::NODE_PARAM)).map_err(|e| format!("the job's root: {e}"))?,
        other => return Err(format!("unknown mode `{other}`")),
    }
    let listener = listen().map_err(|e| format!("vsock: {e}"))?;
    let mut services = Services::default();
    // the step agent, once it runs
    let mut agent: Option<(libc::pid_t, File)> = None;
    loop {
        // woken at least every second, for the orphans
        let [asked, _] = match &agent {
            Some((_, process)) => ready([Some(&listener), Some(process)], Some(Duration::from_secs(1))),
            None => ready([Some(&listener), None], None),
        }
        .map_err(|e| format!("waiting: {e}"))?;
        if let Some((pid, _)) = &agent
            && reap(*pid)
        {
            return Ok(());
        }
        if !asked {
            continue;
        }
        let mut conn = match accept(&listener) {
            Ok(c) => c,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("vsock: {e}")),
        };
        let done = match request(&mut conn) {
            Ok(ToGuest::Unpack { to, layer: true }) => unpack_layer(Chunks::new(&mut conn), Path::new(&to)).map(|()| Answer::default()),
            Ok(ToGuest::Unpack { to, layer: false }) => files(Chunks::new(&mut conn), Path::new(&to)).map(|()| Answer::default()),
            Ok(ToGuest::Finish) => finish().map(|()| Answer::default()),
            Ok(ToGuest::Service(s)) => services.start(s).map(|()| Answer::default()),
            Ok(ToGuest::Check { id, command, timeout_ms }) => services.check(&id, &command, timeout_ms),
            Ok(ToGuest::Run { env, names }) => {
                agent = Some(run(conn, env, &names).map_err(|e| format!("the step agent: {e}"))?);
                continue;
            }
            Ok(ToGuest::Container(program)) => match service::attach(program, &conn) {
                // its process answers
                Ok(()) => continue,
                Err(e) => Err(e),
            },
            Ok(ToGuest::Assemble { layout, to, disk }) => {
                assemble(Path::new(&layout), &to, disk.as_deref()).map(|c| Answer { config: Some(c), ..Answer::default() })
            }
            // the runner tries the connection until it is taken
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => continue,
            Err(e) => Err(e),
        };
        answer(&conn, &done.unwrap_or_else(|e| Answer { error: Some(e.to_string()), ..Answer::default() }));
    }
}

fn answer(mut conn: &File, answer: &Answer) {
    let mut line = serde_json::to_vec(answer).unwrap_or_default();
    line.push(b'\n');
    let _ = conn.write_all(&line);
}

/// Which of `files` can be read (or ended), once one can or after `wait`.
fn ready<F: AsRawFd>(files: [Option<&F>; 2], wait: Option<Duration>) -> io::Result<[bool; 2]> {
    // a negative descriptor is skipped
    let mut polled = files.map(|f| libc::pollfd { fd: f.map_or(-1, AsRawFd::as_raw_fd), events: libc::POLLIN, revents: 0 });
    let wait = wait.map_or(-1, |w| w.as_millis() as libc::c_int + 1);
    // SAFETY: two entries that live for the call
    if unsafe { libc::poll(polled.as_mut_ptr(), 2, wait) } < 0 {
        let e = io::Error::last_os_error();
        return if e.kind() == io::ErrorKind::Interrupted { Ok([false; 2]) } else { Err(e) };
    }
    Ok(polled.map(|p| p.revents != 0))
}

/// Reap what ended: whether `pid` did.
fn reap(pid: libc::pid_t) -> bool {
    loop {
        // SAFETY: takes any child that ended, without waiting
        match unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) } {
            p if p == pid => return true,
            p if p <= 0 => return false,
            _ => {}
        }
    }
}

/// The disk of this serial number, once the kernel has it: the runner adds
/// it, then asks for what is on it.
fn disk_of(serial: &str) -> io::Result<String> {
    let blocks = format!("{ROOT}/sys/block");
    for _ in 0..1000 {
        for d in std::fs::read_dir(&blocks).map_err(|e| io::Error::other(format!("{blocks}: {e}")))?.flatten() {
            if std::fs::read_to_string(d.path().join("serial")).is_ok_and(|s| s.trim() == serial) {
                return Ok(format!("/dev/{}", d.file_name().to_string_lossy()));
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err(io::Error::other(format!("the disk {serial} didn't come")))
}

/// The image in the OCI layout `layout`, unpacked in `to` (on `disk`, if
/// any): its configuration. The layout goes.
fn assemble(layout: &Path, to: &str, disk: Option<&str>) -> io::Result<String> {
    if let Some(d) = disk {
        mount(d, to, "ext4", 0, "noinit_itable")?;
        let _ = std::fs::remove_dir(format!("{to}/lost+found"));
    }
    std::fs::create_dir_all(to)?;
    // an image's links are from its own root
    let config = each_layer(layout, |tar| service::apart(|| enter(to).and_then(|()| unpack_layer(tar, Path::new("/")))))?;
    std::fs::remove_dir_all(layout)?;
    if disk.is_some() {
        let at = CString::new(to)?;
        // SAFETY: a string that lives for the call
        check(unsafe { libc::umount2(at.as_ptr(), 0) })?;
    }
    Ok(config)
}

/// `unpack` each layer of the OCI layout `layout`, whose file then goes: the image's configuration.
fn each_layer(layout: &Path, unpack: impl Fn(io::BufReader<File>) -> io::Result<()>) -> io::Result<String> {
    let missing = |what: &str| io::Error::other(format!("the build's image has no {what}"));
    let blob = |of: &serde_json::Value| -> io::Result<PathBuf> {
        let hash = of["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).ok_or_else(|| missing("digest"))?;
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(missing("valid digest"));
        }
        Ok(layout.join("blobs/sha256").join(hash))
    };
    let read = |path: &Path| -> io::Result<serde_json::Value> { serde_json::from_slice(&std::fs::read(path)?).map_err(io::Error::other) };
    let mut manifest = read(&layout.join("index.json"))?;
    for _ in 0..3 {
        if manifest["manifests"].is_array() {
            manifest = read(&blob(&manifest["manifests"][0])?)?;
        }
    }
    let config = std::fs::read_to_string(blob(&manifest["config"])?)?;
    let layers = manifest["layers"].as_array().ok_or_else(|| missing("layers"))?;
    for (i, l) in layers.iter().enumerate() {
        if l["mediaType"].as_str().is_none_or(|m| !m.ends_with(".tar")) {
            return Err(io::Error::other("the build's layers are compressed"));
        }
        let path = blob(l)?;
        unpack(io::BufReader::with_capacity(256 << 10, File::open(&path)?))?;
        // no need to have its files twice, unless the same layer comes again
        if !layers[i + 1..].iter().any(|next| next["digest"] == l["digest"]) {
            std::fs::remove_file(path)?;
        }
    }
    Ok(config)
}

/// The image's disk under the job's, at [`ROOT`], with what a container has
/// around it, and the runner's Node (its device).
fn job_root(node: Option<&str>) -> io::Result<()> {
    mount("/dev/vda", "/image", "ext4", libc::MS_RDONLY, "noload")?;
    // the disk goes with the job: an `fsync` needn't reach the host's (a
    // database's first start does a thousand)
    mount("/dev/vdb", "/job", "ext4", 0, "noinit_itable,barrier=0")?;
    for d in ["/job/upper", "/job/work", "/job/workspace"] {
        std::fs::create_dir(d)?;
    }
    mount("overlay", ROOT, "overlay", 0, "lowerdir=/image,upperdir=/job/upper,workdir=/job/work")?;
    let at = |p: &str| format!("{ROOT}{p}");
    std::fs::create_dir_all(at("/forgust"))?;
    std::fs::copy("/init", at(agent::AGENT_PATH))?;
    std::fs::create_dir_all(at(agent::WORKSPACE))?;
    bind(Path::new("/job/workspace"), Path::new(&at(agent::WORKSPACE)))?;
    if let Some(node) = node {
        mount(node, &at(agent::NODE_PATH), "ext4", libc::MS_RDONLY, "noload")?;
    }
    system_mounts(ROOT)?;
    mount("cgroup2", &at("/sys/fs/cgroup"), "cgroup2", 0, "")?;
    // what a service's own engine limits its containers with
    std::fs::write(at("/sys/fs/cgroup/cgroup.subtree_control"), "+cpu +memory +pids +io")
}

/// `/proc`, `/sys` and `/dev` under `root`, of the namespaces this process is in.
fn system_mounts(root: &str) -> io::Result<()> {
    let at = |p: &str| format!("{root}{p}");
    mount("proc", &at("/proc"), "proc", 0, "")?;
    mount("sysfs", &at("/sys"), "sysfs", 0, "")?;
    mount("dev", &at("/dev"), "devtmpfs", 0, "")?;
    mount("devpts", &at("/dev/pts"), "devpts", 0, "gid=5,mode=620,ptmxmode=666")?;
    mount("shm", &at("/dev/shm"), "tmpfs", 0, "mode=1777")?;
    // what devtmpfs leaves to udev: one for the whole VM
    for (to, link) in [("fd", "fd"), ("fd/0", "stdin"), ("fd/1", "stdout"), ("fd/2", "stderr")] {
        let _ = std::os::unix::fs::symlink(format!("/proc/self/{to}"), at(&format!("/dev/{link}")));
    }
    Ok(())
}

/// The files names are resolved with, under `root`; `own`, its host name and address.
fn name_files(root: &str, names: &Names, own: Option<(&str, String)>) -> io::Result<()> {
    std::fs::create_dir_all(format!("{root}/etc"))?;
    let mut hosts = String::from("127.0.0.1 localhost\n::1 localhost\n");
    let own = own.map(|(name, address)| (address, vec![name.to_owned()]));
    for (address, names) in names.hosts.iter().chain(&own) {
        hosts.push_str(&format!("{address} {}\n", names.join(" ")));
    }
    for (name, text) in [("resolv.conf", format!("nameserver {}\n", names.dns)), ("hosts", hosts)] {
        let path = format!("{root}/etc/{name}");
        // an image's may be a link to what isn't there
        let _ = std::fs::remove_file(&path);
        std::fs::write(path, text)?;
    }
    Ok(())
}

/// Start the step agent, on `conn`: its process, and what tells its end.
fn run(conn: File, env: Vec<(String, String)>, names: &Names) -> io::Result<(libc::pid_t, File)> {
    name_files(ROOT, names, None)?;
    let out = conn.try_clone()?;
    let mut cmd = Command::new(agent::AGENT_PATH);
    // its own copies of the connection go with `cmd`: its end is the agent's
    cmd.env_clear().envs(env).stdin(Stdio::from(OwnedFd::from(conn))).stdout(Stdio::from(OwnedFd::from(out)));
    // SAFETY: this process has one thread: no lock is held across the fork
    let child = unsafe { cmd.pre_exec(|| enter(ROOT).and_then(|()| std::env::set_current_dir(agent::WORKSPACE))) }.spawn()?;
    let pid = child.id() as libc::pid_t;
    // SAFETY: a child not waited for yet; the descriptor is checked, then owned
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as libc::c_int;
    check(fd)?;
    // SAFETY: as above
    Ok((pid, unsafe { File::from_raw_fd(fd) }))
}

/// Everything on the disk, which no longer changes.
fn finish() -> io::Result<()> {
    // SAFETY: sync has no preconditions
    unsafe { libc::sync() };
    mount("", "/", "", libc::MS_REMOUNT | libc::MS_RDONLY, "")
}

/// Unpack the runner's own files in `to`: root's, whoever has them on its host.
fn files(tar: impl Read, to: &Path) -> io::Result<()> {
    std::fs::create_dir_all(to)?;
    crate::transfer::unpack(to, tar, None).map(drop).map_err(|e| io::Error::other(chain(&e)))
}

/// Unpack an image's layer in `to`, with its owners, over the earlier ones:
/// this process is in the image.
fn unpack_layer(tar: impl Read, to: &Path) -> io::Result<()> {
    let mut archive = tar::Archive::new(tar);
    archive.set_preserve_permissions(true);
    archive.set_preserve_ownerships(true);
    archive.set_overwrite(true);
    // this layer's own: its whiteouts are for the layers under it
    let mut own: HashSet<PathBuf> = HashSet::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path: PathBuf = entry.path()?.components().filter(|c| !matches!(c, Component::CurDir | Component::RootDir)).collect();
        if path.as_os_str().is_empty() || path.components().any(|c| !matches!(c, Component::Normal(_))) {
            continue;
        }
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if let Some(hidden) = name.strip_prefix(".wh.") {
            whiteout(to, path.parent().unwrap_or(Path::new("")), hidden, &own)?;
            continue;
        }
        // /dev is the kernel's
        if matches!(entry.header().entry_type(), tar::EntryType::Char | tar::EntryType::Block | tar::EntryType::Fifo) {
            continue;
        }
        // only a folder over a folder keeps what was there
        let target = to.join(&path);
        if let Ok(there) = std::fs::symlink_metadata(&target)
            && !(there.is_dir() && entry.header().entry_type().is_dir())
        {
            remove(&target)?;
        }
        let failed = |e: io::Error| io::Error::other(format!("{}: {}", path.display(), chain(&e)));
        match entry.link_name()?.filter(|_| entry.header().entry_type().is_hard_link()) {
            // to a symlink itself, which `tar` would follow
            Some(from) => {
                let from: PathBuf = from.components().filter(|c| matches!(c, Component::Normal(_))).collect();
                std::fs::create_dir_all(target.parent().unwrap_or(to))?;
                std::fs::hard_link(to.join(from), &target).map_err(failed)?;
            }
            None => entry.unpack_in(to).map(drop).map_err(failed)?,
        }
        // with the folders it is in, those of an earlier entry known already
        for a in path.ancestors().filter(|a| !a.as_os_str().is_empty()) {
            if !own.insert(a.to_path_buf()) {
                break;
            }
        }
    }
    Ok(())
}

/// `.wh.<hidden>` in `folder`: what earlier layers put there goes.
fn whiteout(root: &Path, folder: &Path, hidden: &str, own: &HashSet<PathBuf>) -> io::Result<()> {
    if hidden == ".wh..opq" {
        for e in std::fs::read_dir(root.join(folder)).into_iter().flatten().flatten() {
            let path = folder.join(e.file_name());
            if !own.contains(&path) {
                remove(&e.path())?;
            } else if e.file_type()?.is_dir() {
                // the layer's own folder, over an earlier one's
                whiteout(root, &path, hidden, own)?;
            }
        }
        return Ok(());
    }
    let path = folder.join(hidden);
    if matches!(hidden, "" | "." | "..") || own.contains(&path) { Ok(()) } else { remove(&root.join(path)) }
}

fn remove(path: &Path) -> io::Result<()> {
    let gone = match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) => Err(e),
    };
    match gone {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// An error with its causes: `tar`'s own says only which file.
fn chain(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut at = e.source();
    while let Some(s) = at {
        text.push_str(&format!(": {s}"));
        at = s.source();
    }
    text
}

/// The runner's line, read byte by byte: what follows it isn't ours.
fn request(conn: &mut impl Read) -> io::Result<ToGuest> {
    let mut line = Vec::new();
    let mut b = [0];
    loop {
        conn.read_exact(&mut b)?;
        if b[0] == b'\n' {
            return serde_json::from_slice(&line).map_err(io::Error::other);
        }
        line.push(b[0]);
        if line.len() > 1 << 20 {
            return Err(io::Error::other("the request is too long"));
        }
    }
}

/// The chunks of a tar, as one stream.
struct Chunks<R> {
    from: R,
    left: usize,
    ended: bool,
}

impl<R: Read> Chunks<R> {
    fn new(from: R) -> Self {
        Self { from, left: 0, ended: false }
    }
}

impl<R: Read> Read for Chunks<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.ended || out.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            let mut len = [0; 4];
            self.from.read_exact(&mut len)?;
            self.left = u32::from_be_bytes(len) as usize;
            if self.left > vm::CHUNK_MAX {
                return Err(io::Error::other("a chunk is too large"));
            }
            if self.left == 0 {
                self.ended = true;
                return Ok(0);
            }
        }
        let most = out.len().min(self.left);
        let n = self.from.read(&mut out[..most])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.left -= n;
        Ok(n)
    }
}

/// Mount `source` on `target`, made if it isn't there.
fn mount(source: &str, target: &str, kind: &str, flags: libc::c_ulong, options: &str) -> io::Result<()> {
    std::fs::create_dir_all(target)?;
    let c = |s: &str| CString::new(s).map_err(io::Error::other);
    let (s, t, k, o) = (c(source)?, c(target)?, c(kind)?, c(options)?);
    // SAFETY: NUL-terminated strings that live for the call
    let rc = unsafe { libc::mount(s.as_ptr(), t.as_ptr(), k.as_ptr(), flags, o.as_ptr().cast()) };
    if rc == 0 { Ok(()) } else { Err(io::Error::other(format!("mounting {target}: {}", io::Error::last_os_error()))) }
}

fn bind(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (CString::new(from.as_os_str().as_bytes())?, CString::new(to.as_os_str().as_bytes())?);
    // SAFETY: strings that live for the call
    check(unsafe { libc::mount(from.as_ptr(), to.as_ptr(), std::ptr::null(), libc::MS_BIND, std::ptr::null()) })
}

/// What a system call that gives less than 0 failed with.
fn check(rc: libc::c_int) -> io::Result<()> {
    if rc < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn enter(root: &str) -> io::Result<()> {
    std::os::unix::fs::chroot(root)?;
    std::env::set_current_dir("/")
}

fn listen() -> io::Result<File> {
    // SAFETY: the descriptor is checked, then owned; the address is a whole
    // sockaddr_vm, its unused fields zero
    unsafe {
        let fd = libc::socket(libc::AF_VSOCK, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0);
        check(fd)?;
        let fd = OwnedFd::from_raw_fd(fd);
        let mut a: libc::sockaddr_vm = std::mem::zeroed();
        a.svm_family = libc::AF_VSOCK as libc::sa_family_t;
        a.svm_cid = libc::VMADDR_CID_ANY;
        a.svm_port = vm::PORT;
        let len = std::mem::size_of_val(&a) as libc::socklen_t;
        check(libc::bind(fd.as_raw_fd(), (&raw const a).cast(), len))?;
        check(libc::listen(fd.as_raw_fd(), 16))?;
        Ok(File::from(fd))
    }
}

/// The next connection, close-on-exec: a process a step leaves behind must
/// not keep it open.
fn accept(listener: &File) -> io::Result<File> {
    // SAFETY: a listening socket; the new descriptor is checked, then owned
    unsafe {
        let fd = libc::accept4(listener.as_raw_fd(), std::ptr::null_mut(), std::ptr::null_mut(), libc::SOCK_CLOEXEC);
        check(fd).map(|()| File::from_raw_fd(fd))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(entries: &[(&str, &str)]) -> Vec<u8> {
        // SAFETY: no preconditions; the test's user keeps its files
        let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        let mut b = tar::Builder::new(Vec::new());
        for (path, text) in entries {
            let mut h = tar::Header::new_gnu();
            h.set_uid(uid.into());
            h.set_gid(gid.into());
            h.set_mode(0o755);
            if path.ends_with('/') {
                h.set_entry_type(tar::EntryType::Directory);
            }
            h.set_size(text.len() as u64);
            b.append_data(&mut h, path, text.as_bytes()).unwrap();
        }
        b.into_inner().unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut n: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        n.sort();
        n
    }

    #[test]
    fn a_layer_hides_what_the_earlier_ones_put() {
        let d = tempfile::tempdir().unwrap();
        let first = layer(&[
            ("a/", ""),
            ("a/old", "1"),
            ("a/kept", "1"),
            ("b/", ""),
            ("b/old", "1"),
            ("b/d/", ""),
            ("b/d/old", "1"),
            ("c/", ""),
            ("c/x", "1"),
        ]);
        unpack_layer(&first[..], d.path()).unwrap();
        // the opaque mark comes after the layer's own file, and `c` becomes a file
        let second = layer(&[("a/.wh.old", ""), ("b/new", "2"), ("b/d/new", "2"), ("b/.wh..wh..opq", ""), ("c", "file")]);
        unpack_layer(&second[..], d.path()).unwrap();
        assert_eq!(names(&d.path().join("a")), ["kept"]);
        assert_eq!(names(&d.path().join("b")), ["d", "new"]);
        assert_eq!(names(&d.path().join("b/d")), ["new"]);
        assert_eq!(std::fs::read_to_string(d.path().join("c")).unwrap(), "file");
        // a repository's `.wh.` files are just files
        files(&layer(&[(".wh.a", "")])[..], d.path()).unwrap();
        assert_eq!(names(d.path()), [".wh.a", "a", "b", "c"]);
    }

    #[test]
    fn a_hard_link_to_a_dangling_link_is_kept() {
        let d = tempfile::tempdir().unwrap();
        let mut b = tar::Builder::new(Vec::new());
        // SAFETY: no preconditions; the test's user keeps its files
        let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        for (kind, path, to) in [(tar::EntryType::Symlink, "a", "/not/there"), (tar::EntryType::Link, "sub/b", "a")] {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(kind);
            h.set_uid(uid.into());
            h.set_gid(gid.into());
            h.set_size(0);
            b.append_link(&mut h, path, to).unwrap();
        }
        unpack_layer(&b.into_inner().unwrap()[..], d.path()).unwrap();
        assert_eq!(std::fs::read_link(d.path().join("sub/b")).unwrap(), Path::new("/not/there"));
    }

    #[test]
    fn a_builds_image_is_put_together() {
        let d = tempfile::tempdir().unwrap();
        let (layout, to) = (d.path().join("layout"), d.path().join("to"));
        std::fs::create_dir_all(layout.join("blobs/sha256")).unwrap();
        let blob = |n: u8, bytes: &[u8]| {
            let hash = format!("{n:064x}");
            std::fs::write(layout.join("blobs/sha256").join(&hash), bytes).unwrap();
            serde_json::json!({ "digest": format!("sha256:{hash}"), "mediaType": "application/vnd.oci.image.layer.v1.tar" })
        };
        let (first, second) = (blob(1, &layer(&[("a", "1"), ("b", "1")])), blob(2, &layer(&[(".wh.a", "")])));
        // an image may have a layer twice
        let layers = [second.clone(), first, second];
        let manifest = serde_json::json!({ "config": blob(3, b"{\"config\":{}}"), "layers": layers });
        let index = serde_json::json!({ "manifests": [blob(4, manifest.to_string().as_bytes())] });
        std::fs::write(layout.join("index.json"), index.to_string()).unwrap();
        let made = each_layer(&layout, |tar| {
            std::fs::create_dir_all(&to)?;
            unpack_layer(tar, &to)
        });
        assert_eq!(made.unwrap(), "{\"config\":{}}");
        assert_eq!(names(&to), ["b"]);
        // a digest is a file's name here
        std::fs::write(layout.join("index.json"), r#"{"manifests":[{"digest":"sha256:../../x"}]}"#).unwrap();
        assert!(each_layer(&layout, |_| Ok(())).unwrap_err().to_string().contains("valid digest"));
    }

    #[test]
    fn chunks_end_with_an_empty_one() {
        let sent = b"\0\0\0\x03abc\0\0\0\x02de\0\0\0\0next";
        let mut from = &sent[..];
        let mut got = String::new();
        Chunks::new(&mut from).read_to_string(&mut got).unwrap();
        assert_eq!((got.as_str(), from), ("abcde", &b"next"[..]));
        let cut = Chunks::new(&b"\0\0\0\x03ab"[..]).read_to_end(&mut Vec::new());
        assert_eq!(cut.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }
}
