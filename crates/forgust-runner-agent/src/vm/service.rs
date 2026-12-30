//! What runs beside a job in its VM: services, at addresses of their own, and
//! Docker actions, on the job's network. Each is its image's program, on a
//! root of its own (its image under a folder of the job's disk), in
//! namespaces of its own. Not a boundary, which the VM is: what
//! keeps two databases on one port, and their files, apart.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use forgust_runner_protocol::vm::{Answer, Program, Root, STOP_GRACE_SECS, service_address, service_gateway};

use super::{bind, check, enter, mount, name_files, net, system_mounts};
use crate::user;

const OWN: libc::c_int = libc::CLONE_NEWNS | libc::CLONE_NEWPID | libc::CLONE_NEWUTS | libc::CLONE_NEWIPC | libc::CLONE_NEWCGROUP;
/// The most of a service's output an answer holds.
const TAIL: u64 = 8 << 10;
const TAIL_LINES: usize = 50;

#[derive(Default)]
pub struct Services(Vec<Running>);

struct Running {
    run: Program,
    /// The process that waits for the program, in the VM's namespaces.
    keeper: libc::pid_t,
    /// The program, PID 1 of its own.
    program: libc::pid_t,
}

impl Services {
    /// Start `run`'s program; back once it runs.
    pub fn start(&mut self, run: Program) -> io::Result<()> {
        std::fs::write("/proc/sys/net/ipv4/ip_forward", "1")?;
        std::fs::create_dir_all(folder(&run.id))?;
        let log = File::create(log_file(&run.id))?;
        let (keeper, program) = launch(&run, &log)?;
        self.0.push(Running { run, keeper, program });
        Ok(())
    }

    /// Whether `command` exits 0 in the service `id` within its time.
    pub fn check(&self, id: &str, command: &[String], timeout_ms: u64) -> io::Result<Answer> {
        let s = self.0.iter().find(|s| s.run.id == id).ok_or_else(|| io::Error::other("no such service"))?;
        let checked = s.checked(command, Duration::from_millis(timeout_ms));
        let stopped = ended(s.keeper)?.is_some();
        let why = match checked {
            Ok(Some(0)) => return Ok(Answer::default()),
            Ok(Some(code)) => format!("exit code {code}"),
            Ok(None) => "no answer in time".into(),
            Err(e) => e.to_string(),
        };
        Ok(Answer { error: Some(why), stopped, output: tail(&log_file(id)), ..Answer::default() })
    }
}

impl Running {
    /// The exit code of `command` in the service; None: it took too long.
    fn checked(&self, command: &[String], timeout: Duration) -> io::Result<Option<i32>> {
        let null = File::options().read(true).write(true).open("/dev/null")?;
        let pid = fork(|| {
            let inside = || -> io::Result<i32> {
                // SAFETY: plain system calls on descriptors this process owns
                unsafe { libc::setsid() };
                let ns = |n: &str| File::open(format!("/proc/{}/ns/{n}", self.program));
                let spaces = [ns("pid")?, ns("net")?, ns("uts")?, ns("ipc")?, ns("mnt")?];
                for s in &spaces {
                    // SAFETY: as above
                    check(unsafe { libc::setns(s.as_raw_fd(), 0) })?;
                }
                // the PID namespace is the next child's
                let program = fork(|| fail_with(exec(&self.run, command, &null, &null), &null))?;
                wait_end(program)
            };
            inside().unwrap_or(127)
        })?;
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(code) = ended(pid)? {
                return Ok(Some(code));
            }
            if Instant::now() >= deadline {
                // SAFETY: the check's own session, whose leader isn't waited for yet
                unsafe { libc::kill(-pid, libc::SIGKILL) };
                wait_end(pid)?;
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Run `run`'s program to its end in a process of its own, which has the
/// rest of `conn`: what the program prints, then how it ended.
pub fn attach(run: Program, conn: &File) -> io::Result<()> {
    fork(|| {
        let ended = std::fs::create_dir_all(folder(&run.id)).and_then(|()| relay(&run, conn));
        let answer = match ended {
            Ok(code) => Answer { exit_code: Some(code), ..Answer::default() },
            Err(e) => Answer { error: Some(e.to_string()), ..Answer::default() },
        };
        let _ = (&*conn).write_all(&0u32.to_be_bytes());
        super::answer(conn, &answer);
        // its disk space is the job's
        let _ = std::fs::remove_dir_all(folder(&run.id));
        let _ = std::fs::remove_dir(group(&run.id));
        0
    })
    .map(drop)
}

/// The program's output to `conn`, until it ended: its exit code.
fn relay(run: &Program, mut conn: &File) -> io::Result<i32> {
    let (mut output, input) = pipe()?;
    let (keeper, program) = launch(run, &input)?;
    drop(input);
    // SAFETY: plain system calls; the program isn't reaped before its keeper
    let kill = |signal| unsafe { libc::kill(program, signal) };
    let mut buffer = vec![0; 64 << 10];
    let mut deadline: Option<Instant> = None;
    let (mut listening, mut relaying) = (true, true);
    loop {
        let wait = deadline.map(|d| d.saturating_duration_since(Instant::now()));
        if wait.is_some_and(|w| w.is_zero()) {
            deadline = None;
            kill(libc::SIGKILL);
            continue;
        }
        let [printed, asked] = super::ready([Some(&output), listening.then_some(conn)], wait)?;
        if printed {
            let n = match output.read(&mut buffer) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                n => n?,
            };
            if n == 0 {
                return wait_end(keeper);
            }
            // nobody listens any more: the program is killed below
            relaying = relaying && conn.write_all(&(n as u32).to_be_bytes()).and_then(|()| conn.write_all(&buffer[..n])).is_ok();
        }
        if asked {
            listening = false;
            let stop = matches!(conn.read(&mut [0]), Ok(1));
            deadline = stop.then(|| Instant::now() + Duration::from_secs(STOP_GRACE_SECS));
            kill(if stop { libc::SIGTERM } else { libc::SIGKILL });
        }
    }
}

/// Start `run`'s program, its output to `output`: its keeper's process and
/// its own, once it runs.
fn launch(run: &Program, output: &File) -> io::Result<(libc::pid_t, libc::pid_t)> {
    // from the program: that it is apart, its process, then why it failed; to it: go on
    let (mut pids, tell_pid) = pipe()?;
    let (mut errors, tell_error) = pipe()?;
    let (go, mut say_go) = pipe()?;
    let keeper = fork(|| {
        // the program tells its own failure
        keep(run, output, &tell_pid, &go, &tell_error).unwrap_or_else(|e| {
            let _ = (&tell_error).write_all(e.to_string().as_bytes());
            127
        })
    })?;
    drop((tell_pid, tell_error, go));
    let started = (|| {
        if pids.read(&mut [0])? == 1 {
            if let Some(n) = run.network {
                let name = format!("service{n}");
                net::pair(&name, keeper)?;
                net::up(&name, Some(service_gateway(n)))?;
            }
            say_go.write_all(b"g")?;
        }
        let mut pid = [0; 4];
        let program = pids.read_exact(&mut pid).map(|()| i32::from_ne_bytes(pid));
        // its end closes with the program's `exec`
        let mut why = String::new();
        errors.read_to_string(&mut why)?;
        if why.is_empty() { program } else { Err(io::Error::other(why)) }
    })();
    started.map(|program| (keeper, program)).inspect_err(|_| {
        // SAFETY: a child of this process, not waited for yet
        unsafe { libc::kill(keeper, libc::SIGKILL) };
        let _ = wait_end(keeper);
    })
}

/// The program's first process: gets it namespaces, starts its program there
/// and waits for it. Its exit code.
fn keep(run: &Program, output: &File, mut tell: &File, mut go: &File, errors: &File) -> io::Result<i32> {
    // a cgroup of its own, the root of those it sees (an engine makes some)
    let group = group(&run.id);
    std::fs::create_dir(&group)?;
    std::fs::write(format!("{group}/cgroup.procs"), "0")?;
    let apart = if run.network.is_some() { OWN | libc::CLONE_NEWNET } else { OWN };
    // SAFETY: plain system calls
    unsafe {
        libc::setsid();
        check(libc::unshare(apart))?;
    }
    tell.write_all(b"a")?;
    go.read_exact(&mut [0])?;
    let null = File::options().read(true).write(true).open("/dev/null")?;
    let program = fork(|| fail_with(prepare(run).and_then(|()| exec(run, &run.argv, &null, output)), errors))?;
    // out of its cgroup: one with a process in it can't share its controllers out
    std::fs::write(format!("{}/sys/fs/cgroup/cgroup.procs", super::ROOT), "0")?;
    tell.write_all(&program.to_ne_bytes())?;
    // its end is the program's `exec`, once this copy is closed
    // SAFETY: this process doesn't use it again: it only waits, then exits
    unsafe { libc::close(errors.as_raw_fd()) };
    wait_end(program)
}

/// In the program's namespaces: its network, then its root, moved into.
fn prepare(run: &Program) -> io::Result<()> {
    let said = |what: &'static str| move |e: io::Error| io::Error::other(format!("{what}: {e}"));
    if let Some(n) = run.network {
        net::up("lo", None).map_err(said("its loopback"))?;
        net::up("eth0", Some(service_address(n))).map_err(said("its address"))?;
        net::default_route(service_gateway(n)).map_err(said("its route"))?;
    }
    // SAFETY: a name that lives for the call
    check(unsafe { libc::sethostname(run.host.as_ptr().cast(), run.host.len()) }).map_err(said("its host name"))?;
    let folder = folder(&run.id);
    let (at, root) = (format!("/programs/{}", run.id), format!("{folder}/root"));
    let (image, device) = match &run.root {
        Root::Folder(f) => (f.clone(), None),
        Root::Device(d) => (at, Some(d.clone())),
        Root::Serial(s) => (at, Some(super::disk_of(s)?)),
    };
    if let Some(d) = device {
        mount(&d, &image, "ext4", libc::MS_RDONLY, "noload")?;
    }
    for d in ["upper", "work"] {
        std::fs::create_dir(format!("{folder}/{d}"))?;
    }
    mount("overlay", &root, "overlay", 0, &format!("lowerdir={image},upperdir={folder}/upper,workdir={folder}/work"))?;
    system_mounts(&root)?;
    mount("cgroup2", &format!("{root}/sys/fs/cgroup"), "cgroup2", 0, "")?;
    for (i, v) in run.volumes.iter().enumerate() {
        volume(&root, v, &format!("{folder}/volume{i}")).map_err(|e| io::Error::other(format!("its volume {v}: {e}")))?;
    }
    for (from, to) in &run.binds {
        // a job's own links are from its root
        let from = match from.strip_prefix(super::ROOT) {
            Some(path) => inside(super::ROOT, path)?,
            None => {
                std::fs::create_dir_all(from)?;
                PathBuf::from(from)
            }
        };
        let to = inside(&root, to)?;
        std::fs::create_dir_all(&to)?;
        bind(&from, &to).map_err(|e| io::Error::other(format!("{} in it: {e}", from.display())))?;
    }
    let own = run.network.map_or([127, 0, 0, 1], service_address).map(|n| n.to_string()).join(".");
    name_files(&root, &run.names, Some((&run.host, own)))?;
    enter(&root)
}

/// `path` of the image at `root`, in the VM's disk at `own`: with what the
/// image has there, its owner and its mode, as an engine makes a volume.
fn volume(root: &str, path: &str, own: &str) -> io::Result<()> {
    let at = inside(root, path)?;
    std::fs::create_dir_all(&at)?;
    copy(&at, Path::new(own))?;
    bind(Path::new(own), &at)
}

/// `path` under `root`, its links followed as from `root` itself.
fn inside(root: &str, path: &str) -> io::Result<PathBuf> {
    let (mut at, mut links) = (PathBuf::from(root), 0);
    let mut rest: Vec<OsString> = parts(Path::new(path));
    while let Some(part) = rest.pop() {
        if part == ".." {
            if at != Path::new(root) {
                at.pop();
            }
            continue;
        }
        at.push(part);
        if let Ok(to) = std::fs::read_link(&at) {
            links += 1;
            if links > 40 {
                return Err(io::Error::from_raw_os_error(libc::ELOOP));
            }
            if to.is_absolute() {
                at = PathBuf::from(root);
            } else {
                at.pop();
            }
            rest.extend(parts(&to));
        }
    }
    Ok(at)
}

/// The names and `..` of a path, last first.
fn parts(path: &Path) -> Vec<OsString> {
    let named = |c: Component| matches!(c, Component::Normal(_) | Component::ParentDir).then(|| c.as_os_str().to_owned());
    path.components().rev().filter_map(named).collect()
}

/// The folder `from` as `to`: folders, files and links, with their owners and modes.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let m = std::fs::symlink_metadata(from)?;
    if m.is_symlink() {
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)?;
    } else if m.is_dir() {
        std::fs::create_dir(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy(&e.path(), &to.join(e.file_name()))?;
        }
    } else if m.is_file() {
        std::fs::copy(from, to)?;
    } else {
        return Ok(());
    }
    std::os::unix::fs::lchown(to, Some(m.uid()), Some(m.gid()))?;
    // after the owner, which drops its setuid bit
    if m.is_symlink() { Ok(()) } else { std::fs::set_permissions(to, m.permissions()) }
}

/// Become `argv`, as the service's user, in its folder. The root is the
/// service's already, or its namespace's.
fn exec(run: &Program, argv: &[String], input: &File, output: &File) -> io::Result<()> {
    let (program, args) = argv.split_first().ok_or_else(|| io::Error::other("it has nothing to run"))?;
    // a mount namespace entered from outside: its root is the VM's
    let root = format!("{}/root", folder(&run.id));
    if Path::new(&root).is_dir() {
        enter(&root)?;
    }
    let who = match &run.user {
        Some(spec) => Some(user::resolve(spec, Path::new("/")).map_err(io::Error::other)?),
        None => None,
    };
    std::fs::create_dir_all(&run.directory)?;
    std::env::set_current_dir(&run.directory)?;
    let mut cmd = Command::new(program);
    cmd.args(args).env_clear().env("HOSTNAME", &run.host).env("HOME", who.as_ref().map_or("/root", |u| u.home.as_str()));
    cmd.envs(run.env.iter().map(|(k, v)| (k, v)));
    cmd.stdin(input.try_clone()?).stdout(output.try_clone()?).stderr(output.try_clone()?);
    if let Some(u) = who {
        u.assume()?;
    }
    Err(io::Error::other(format!("`{program}`: {}", cmd.exec())))
}

/// The exit code of a program that couldn't start, said on `errors`.
fn fail_with(started: io::Result<()>, mut errors: &File) -> i32 {
    if let Err(e) = started {
        let _ = errors.write_all(e.to_string().as_bytes());
    }
    127
}

/// Where a program's files are, on the job's disk.
fn folder(id: &str) -> String {
    format!("/job/programs/{id}")
}

fn log_file(id: &str) -> String {
    format!("{}/log", folder(id))
}

/// A program's cgroup, as the VM's init sees it.
fn group(id: &str) -> String {
    format!("{}/sys/fs/cgroup/{id}", super::ROOT)
}

/// The last lines of the file at `path`.
fn tail(path: &str) -> String {
    let read = || -> io::Result<Vec<u8>> {
        let mut f = File::open(path)?;
        let len = f.metadata()?.len();
        f.seek(SeekFrom::Start(len.saturating_sub(TAIL)))?;
        let mut end = Vec::new();
        f.take(TAIL).read_to_end(&mut end)?;
        Ok(end)
    };
    let text = String::from_utf8_lossy(&read().unwrap_or_default()).into_owned();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(TAIL_LINES)..].join("\n")
}

/// Run `child` in a new process, which exits with its code.
fn fork(child: impl FnOnce() -> i32) -> io::Result<libc::pid_t> {
    // SAFETY: this process has one thread: the child may do anything
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        let code = child();
        // SAFETY: ends this process at once: nothing of its parent's runs again
        unsafe { libc::_exit(code) }
    }
    check(pid).map(|()| pid)
}

/// Do `what` in a process of its own, whose root it may change.
pub fn apart(what: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    let (mut said, say) = pipe()?;
    let child = fork(|| match what() {
        Ok(()) => 0,
        failed => fail_with(failed, &say),
    })?;
    drop(say);
    let mut why = String::new();
    let read = said.read_to_string(&mut why);
    match wait_end(child)? {
        0 => Ok(()),
        code if why.is_empty() => Err(read.err().unwrap_or_else(|| io::Error::other(format!("its process ended with {code}")))),
        _ => Err(io::Error::other(why)),
    }
}

/// Wait for `pid` to end: its exit code, as a shell says it.
fn wait_end(pid: libc::pid_t) -> io::Result<i32> {
    loop {
        match wait_for(pid, 0) {
            Ok(Some(code)) => return Ok(code),
            Err(e) if e.kind() != io::ErrorKind::Interrupted => return Err(e),
            _ => {}
        }
    }
}

/// The exit code of `pid`, if it ended. One waited for already has.
fn ended(pid: libc::pid_t) -> io::Result<Option<i32>> {
    match wait_for(pid, libc::WNOHANG) {
        Err(e) if e.raw_os_error() == Some(libc::ECHILD) => Ok(Some(0)),
        r => r,
    }
}

fn wait_for(pid: libc::pid_t, options: libc::c_int) -> io::Result<Option<i32>> {
    let mut status = 0;
    // SAFETY: `status` is a valid out-parameter
    let r = unsafe { libc::waitpid(pid, &mut status, options) };
    check(r)?;
    let code = if libc::WIFSIGNALED(status) { 128 + libc::WTERMSIG(status) } else { libc::WEXITSTATUS(status) };
    Ok((r == pid).then_some(code))
}

/// Both ends close on `exec`.
fn pipe() -> io::Result<(File, File)> {
    let (from, to) = io::pipe()?;
    Ok((OwnedFd::from(from).into(), OwnedFd::from(to).into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_volumes_path_stays_in_its_image() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        std::fs::create_dir_all(dir.path().join("data/sub")).unwrap();
        for (link, to) in [("abs", "/data"), ("up", "../../../../data"), ("me", "me")] {
            std::os::unix::fs::symlink(to, dir.path().join(link)).unwrap();
        }
        for (path, want) in [("/abs/sub", "data/sub"), ("/up", "data"), ("/../../etc", "etc"), ("new/one", "new/one")] {
            assert_eq!(inside(root, path).unwrap(), dir.path().join(want), "{path}");
        }
        assert!(inside(root, "/me").is_err());
    }

    #[test]
    fn a_volume_starts_with_what_the_image_has() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir_all(from.join("d")).unwrap();
        std::fs::write(from.join("d/f"), "x").unwrap();
        std::os::unix::fs::symlink("d/f", from.join("l")).unwrap();
        std::fs::set_permissions(&from, std::fs::Permissions::from_mode(0o1777)).unwrap();
        copy(&from, &to).unwrap();
        assert_eq!(std::fs::read_to_string(to.join("l")).unwrap(), "x");
        assert_eq!(std::fs::metadata(&to).unwrap().permissions().mode() & 0o7777, 0o1777);
    }
}
