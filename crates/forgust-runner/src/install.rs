//! `forgust-runner install`: this machine made a runner whose jobs run on it,
//! without Docker ([`crate::shell`]), in one go: the user its jobs run as, its
//! registration and its config, and the service that keeps it running. It is
//! what "Add a runner" gives to paste, after the release's archive was
//! unpacked into `/usr/local`.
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
    let agent = exe.with_file_name("forgust-runner-agent");
    ensure!(agent.is_file(), "{} is missing: unpack the release's whole archive", agent.display());
    ensure!(in_path("git"), "git is missing, which jobs check out with: install it, then paste the command again");
    let unit = unit(&exe)?;

    if JobUser::resolve(USER).is_err() {
        run(Command::new("useradd").args(["--system", "--create-home", "--shell", "/usr/sbin/nologin", USER]))
            .with_context(|| format!("making {USER}, the user jobs run as"))?;
    }
    JobUser::for_jobs(USER)?;
    std::fs::write(UNIT, unit).with_context(|| format!("writing {UNIT}"))?;
    run(Command::new("systemctl").arg("daemon-reload"))?;
    if before.is_some() {
        // that it failed, and how often, was its own
        for what in ["stop", "reset-failed"] {
            said(Command::new("systemctl").args([what, SERVICE]));
        }
        // caches are known by their project's number: on another server, another project's
        if let Err(e) = std::fs::remove_dir_all(STATE)
            && e.kind() != ErrorKind::NotFound
        {
            return Err(e).with_context(|| format!("removing {STATE}"));
        }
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
fn unit(exe: &Path) -> Result<String> {
    let exe = exe.display().to_string();
    // what systemd would read otherwise in a command
    ensure!(
        !exe.contains(|c: char| c.is_whitespace() || "%$\"'\\;".contains(c)),
        "`{exe}` can't be a service's command: put the runner in /usr/local/bin"
    );
    Ok(format!(
        "[Unit]\n\
         Description=Forgust runner\n\
         After=network-online.target\n\
         Wants=network-online.target\n\
         \n\
         [Service]\n\
         ExecStart={exe} run\n\
         Restart=on-failure\n\
         # stopping waits for the jobs that run\n\
         TimeoutStopSec=3600\n\
         KillMode=mixed\n\
         \n\
         [Install]\n\
         WantedBy=multi-user.target\n"
    ))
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
        let u = unit(Path::new("/usr/local/bin/forgust-runner")).unwrap();
        for line in ["ExecStart=/usr/local/bin/forgust-runner run", "TimeoutStopSec=3600", "KillMode=mixed", "WantedBy=multi-user.target"] {
            assert!(u.lines().any(|l| l == line), "{line}: {u}");
        }
        // nothing a path could add to the command
        for odd in ["/opt/my runner/forgust-runner", "/opt/%h/forgust-runner", "/opt/a\nExecStartPre=x/forgust-runner"] {
            assert!(unit(Path::new(odd)).is_err(), "{odd}");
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

    #[test]
    fn a_program_is_looked_for_where_jobs_would() {
        assert!(in_path("sh"));
        assert!(!in_path("no-such-program-forgust"));
    }
}
