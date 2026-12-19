//! `forgust-runner install`: this machine made a runner whose jobs run on it,
//! without Docker ([`crate::shell`]), in one go: the user its jobs run as, its
//! registration and its config, and the service that keeps it running. It is
//! what "Add a runner" gives to paste, after the release's archive was
//! unpacked into a directory of its own: once this machine may become a
//! runner, its files go to `/usr/local`, where the service runs them.
//!
//! The token serves once: what the machine lacks is looked for first, and
//! what may fail is done before it is spent.

use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};

use crate::config::{self, Cache, Config, Docker, Shell};
use crate::register::{Setup, register_as};
use crate::shell::{self, JobUser};

/// Who the jobs run as: made unless there.
const USER: &str = "forgust-ci";
/// Jobs at once.
const SLOTS: u32 = 2;
/// Where jobs' directories and the caches go: too big, and written too
/// often, for `/etc`, beside the config.
const STATE: &str = "/var/lib/forgust-runner";
const SERVICE: &str = "forgust-runner";
const UNIT: &str = "/etc/systemd/system/forgust-runner.service";
/// Where the runner's files go: `bin/` its binaries, `lib/forgust-runner/` its Node.
const PREFIX: &str = "/usr/local";

pub async fn install(config_path: &Path, url: &str, token: &str, name: Option<String>) -> Result<()> {
    ensure!(
        config_path == Path::new(config::DEFAULT_PATH),
        "`install` keeps its config in {}: for one elsewhere, `register`, then `run` from a service of your own",
        config::DEFAULT_PATH
    );
    let exe = std::env::current_exe().context("finding this binary")?;
    // SAFETY: geteuid has no preconditions
    ensure!(unsafe { libc::geteuid() } == 0, "this makes a user and a service: run it as root, with sudo");
    // what systemd itself calls a machine it runs (sd_booted(3))
    ensure!(
        Path::new("/run/systemd/system").is_dir(),
        "no systemd here to keep the runner running: `forgust-runner register`, then `forgust-runner run` from this machine's own services"
    );
    // a runner that runs here stays, one that is stopping too: its jobs end.
    // One that doesn't any more (deleted, its token reset, its install
    // stopped half-way) leaves its place
    let before = config_path.exists().then(|| which(config_path));
    if let Some(before) = &before
        && matches!(service("ActiveState").as_str(), "active" | "reloading" | "deactivating")
    {
        bail!(
            "this machine is already {before}. To make it another one, stop that one (its jobs end first), then paste the command again:\n  \
             sudo systemctl stop {SERVICE}"
        );
    }
    // a runner set up otherwise (by hand, a service of its own) may run as
    // another service: never taken for one that no longer runs
    if let Some(before) = &before
        && !Path::new(UNIT).exists()
    {
        bail!(
            "this machine is already {before}, which `install` did not set up, and `install` keeps its config in {} too. \
             Move that runner's config elsewhere (`forgust-runner run --config …`), or set this one up by hand",
            config_path.display()
        );
    }
    let unpacked = archive_root(&exe)?;
    ensure!(in_path("git"), "git is missing, which jobs check out with: install it, then paste the command again");
    let prefix = Path::new(PREFIX);
    if unpacked != prefix {
        put_in_place(&unpacked, prefix)?;
    }

    if JobUser::resolve(USER).is_err() {
        run(Command::new("useradd").args(["--system", "--create-home", "--shell", "/usr/sbin/nologin", USER]))
            .with_context(|| format!("making {USER}, the user jobs run as"))?;
    }
    JobUser::for_jobs(USER)?;
    std::fs::write(UNIT, unit()).with_context(|| format!("writing {UNIT}"))?;
    run(Command::new("systemctl").arg("daemon-reload"))?;
    if before.is_some() {
        // that it failed, and how often, was its own
        for what in ["stop", "reset-failed"] {
            said(Command::new("systemctl").args([what, SERVICE]));
        }
        // caches are known by their project's number: on another server, another project's
        remove_dir(Path::new(STATE))?;
    }

    let cfg = register_as(config_path, url, token, name, setup()).await?;
    let now = named(&cfg);
    // the same with another token, after a reset: nothing to say
    if let Some(before) = before.filter(|b| *b != now) {
        println!("It was {before}, which no longer ran: this one takes its place.");
    }

    // from here the token is spent: what fails says how to go on without another
    run(Command::new("systemctl").args(["enable", "--quiet", "--now", SERVICE])).with_context(|| {
        format!("runner {} is registered, but not started. Once that is solved: sudo systemctl enable --now {SERVICE}", cfg.runner_id)
    })?;
    if let Some(log) = stopped().await {
        bail!(
            "runner {} is registered, but stops as it starts:\n\n{}\n\nOnce that is solved: sudo systemctl restart {SERVICE}",
            cfg.runner_id,
            log
        );
    }
    println!(
        "This machine is {now}.\n\
         It runs up to {SLOTS} jobs at once, as the user {USER}, and starts with the machine.\n\
         Its log: journalctl -u {SERVICE}. Its settings: {}",
        config_path.display()
    );
    Ok(())
}

/// The archive's top directory, this binary being its `bin/forgust-runner`:
/// everything the runner needs is there.
fn archive_root(exe: &Path) -> Result<PathBuf> {
    let root = exe.parent().and_then(Path::parent).context("finding the archive this binary came in")?;
    for part in ["bin/forgust-runner-agent", "lib/forgust-runner"].map(|p| root.join(p)) {
        ensure!(part.exists(), "{} is missing: unpack the release's whole archive", part.display());
    }
    Ok(root.to_path_buf())
}

/// The runner's files from the archive at `from` into `to`: each binary
/// replaced at once, the Node a fresh copy (one unpacked over the old would
/// keep what the new one no longer has).
fn put_in_place(from: &Path, to: &Path) -> Result<()> {
    let bin = to.join("bin");
    std::fs::create_dir_all(&bin).with_context(|| format!("making {}", bin.display()))?;
    for name in ["forgust-runner", "forgust-runner-agent"] {
        let (src, dst, new) = (from.join("bin").join(name), bin.join(name), bin.join(format!(".{name}.new")));
        std::fs::copy(&src, &new).with_context(|| format!("copying {} to {}", src.display(), new.display()))?;
        std::fs::rename(&new, &dst).with_context(|| format!("putting {} in place", dst.display()))?;
    }
    let (lib, new) = (to.join("lib/forgust-runner"), to.join("lib/.forgust-runner.new"));
    remove_dir(&new)?;
    std::fs::create_dir_all(to.join("lib")).with_context(|| format!("making {}", to.join("lib").display()))?;
    crate::mirror::copy_tree(&from.join("lib/forgust-runner"), &new).with_context(|| format!("copying the Node to {}", new.display()))?;
    remove_dir(&lib)?;
    std::fs::rename(&new, &lib).with_context(|| format!("putting {} in place", lib.display()))
}

/// `dir` gone, if it was there.
fn remove_dir(dir: &Path) -> Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e).with_context(|| format!("removing {}", dir.display())),
        _ => Ok(()),
    }
}

/// Jobs on this host, none in Docker, engine or not.
fn setup() -> Setup {
    Setup {
        docker: Docker { slots: 0, ..Docker::default() },
        shell: Shell { slots: SLOTS, user: Some(USER.into()), dir: Some(Path::new(STATE).join("builds")), agent: None },
        cache: Cache { dir: Some(Path::new(STATE).join("cache")), ..Cache::default() },
    }
}

/// A config's runner, in words.
fn named(cfg: &Config) -> String {
    format!("runner {} of {}", cfg.runner_id, cfg.url)
}

/// The runner of the config there, in words.
fn which(config_path: &Path) -> String {
    Config::load(config_path).map_or_else(|_| format!("a runner, by {}", config_path.display()), |cfg| named(&cfg))
}

/// The service: started with the machine, again when it fails; stopped, it
/// lets its jobs end first (an hour, the default job timeout).
fn unit() -> String {
    format!(
        "[Unit]\n\
         Description=Forgust runner\n\
         After=network-online.target\n\
         Wants=network-online.target\n\
         \n\
         [Service]\n\
         ExecStart={PREFIX}/bin/forgust-runner run\n\
         Restart=on-failure\n\
         # stopping waits for the jobs that run\n\
         TimeoutStopSec=3600\n\
         KillMode=mixed\n\
         \n\
         [Install]\n\
         WantedBy=multi-user.target\n"
    )
}

/// The service's last words when it doesn't stay up: what stops it (the
/// server refuses it, its files can't be read) shows in its first seconds.
async fn stopped() -> Option<String> {
    for _ in 0..8 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if service("ActiveState") == "failed" || !matches!(service("NRestarts").as_str(), "" | "0") {
            let own = format!("_SYSTEMD_UNIT={SERVICE}.service");
            return Some(said(Command::new("journalctl").args(["--lines", "5", "--output", "cat", "--no-pager", &own])));
        }
    }
    None
}

/// What systemd says of the service, by `property`'s name.
fn service(property: &str) -> String {
    said(Command::new("systemctl").args(["show", "--value", "--property", property, SERVICE]))
}

/// What a command prints; nothing when it can't run.
fn said(cmd: &mut Command) -> String {
    cmd.stdin(Stdio::null()).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()).unwrap_or_default()
}

/// Run a command to its end, its output this one's.
fn run(cmd: &mut Command) -> Result<()> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    match cmd.stdin(Stdio::null()).status() {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => bail!("`{name}` failed ({s})"),
        Err(e) if e.kind() == ErrorKind::NotFound => bail!("this machine has no `{name}`"),
        Err(e) => Err(e).with_context(|| format!("running `{name}`")),
    }
}

/// Whether jobs find `program`.
fn in_path(program: &str) -> bool {
    shell::PATH
        .split(':')
        .map(|d| PathBuf::from(d).join(program))
        .any(|p| p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_service_runs_this_binary_and_lets_jobs_end() {
        let u = unit();
        for line in ["ExecStart=/usr/local/bin/forgust-runner run", "TimeoutStopSec=3600", "KillMode=mixed", "WantedBy=multi-user.target"] {
            assert!(u.lines().any(|l| l == line), "{line}: {u}");
        }
    }

    /// What it writes: no job in Docker even where there is an engine, and
    /// nothing big in `/etc`.
    #[test]
    fn its_config_runs_jobs_on_the_host_alone() {
        let Setup { docker, shell, cache } = setup();
        assert_eq!((docker.slots, shell.slots, shell.user.as_deref()), (0, 2, Some("forgust-ci")));
        assert_eq!(shell.dir.as_deref(), Some(Path::new("/var/lib/forgust-runner/builds")));
        assert_eq!(cache.dir.as_deref(), Some(Path::new("/var/lib/forgust-runner/cache")));
    }

    #[test]
    fn the_runner_there_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "url = \"https://forge.example\"\nrunner_id = 12\nkey_file = \"runner.key\"\nname = \"bench\"\n").unwrap();
        assert_eq!(which(&path), "runner 12 of https://forge.example");
        std::fs::write(&path, "not a config").unwrap();
        assert_eq!(which(&path), format!("a runner, by {}", path.display()));
    }

    /// The archive, unpacked elsewhere, put where the service runs it: over
    /// an older one, whose Node keeps nothing the new one lacks.
    #[test]
    fn the_unpacked_archive_goes_in_place() {
        let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let put = |root: &Path, path: &str, body: &str| {
            let p = root.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        };
        for (path, body) in
            [("bin/forgust-runner", "new"), ("bin/forgust-runner-agent", "new agent"), ("lib/forgust-runner/node/VERSION", "24")]
        {
            put(from.path(), path, body);
        }
        std::os::unix::fs::symlink("../VERSION", from.path().join("lib/forgust-runner/node/glibc")).unwrap();
        std::fs::set_permissions(from.path().join("bin/forgust-runner"), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(archive_root(&from.path().join("bin/forgust-runner")).is_ok_and(|r| r == from.path()));
        assert!(archive_root(&to.path().join("bin/forgust-runner")).unwrap_err().to_string().contains("whole archive"));
        put(to.path(), "bin/forgust-runner", "old");
        put(to.path(), "lib/forgust-runner/node/old-only", "x");

        put_in_place(from.path(), to.path()).unwrap();
        let read = |p: &str| std::fs::read_to_string(to.path().join(p)).unwrap();
        assert_eq!((read("bin/forgust-runner").as_str(), read("bin/forgust-runner-agent").as_str()), ("new", "new agent"));
        assert_eq!(std::fs::metadata(to.path().join("bin/forgust-runner")).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(std::fs::read_link(to.path().join("lib/forgust-runner/node/glibc")).unwrap(), Path::new("../VERSION"));
        assert!(!to.path().join("lib/forgust-runner/node/old-only").exists());
        assert!(!to.path().join("lib/.forgust-runner.new").exists());
    }

    #[test]
    fn a_program_is_looked_for_where_jobs_would() {
        assert!(in_path("sh"));
        assert!(!in_path("no-such-program-forgust"));
    }
}
