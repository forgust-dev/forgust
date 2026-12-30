//! `forgust-runner`: Forgust's own CI runner.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use clap::{Args, Parser, Subcommand};
use tracing_subscriber::EnvFilter;

use forgust_runner::executor::Executor;
use forgust_runner::{config, connection, docker, install, register};

#[derive(Parser)]
#[command(version, about = "Forgust's CI runner")]
struct Cli {
    /// Config file (TOML). FORGUST_RUNNER_* variables override its keys.
    #[arg(long, env = "FORGUST_RUNNER_CONFIG", default_value = config::DEFAULT_PATH, global = true)]
    config: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Register with a Forgust instance: makes this runner's key and writes the config.
    Register(Registration),
    /// Make this machine a runner whose jobs run on it, without Docker (as root, with systemd):
    /// makes the user they run as, registers, and starts the runner as a service.
    Install(Registration),
    /// Move a registered runner to the server's own TLS; its key stays. The URL and the
    /// fingerprint are in the server's log at start ("TLS for runners").
    Trust {
        /// The server, e.g. https://forge.example.com:8080
        #[arg(long)]
        url: String,
        /// Of its authority (SHA-256, hex).
        #[arg(long)]
        fingerprint: String,
    },
    /// Connect and run jobs until stopped.
    Run,
    /// Run a job of a workflow here, in Docker, on the working tree as it is: no server, no
    /// registration.
    Exec(forgust_runner::exec::Args),
}

#[derive(Args)]
struct Registration {
    /// The instance, e.g. https://forge.example.com
    #[arg(long)]
    url: String,
    /// The runner token from Admin > Runners (or group/project settings).
    #[arg(long, env = "FORGUST_RUNNER_TOKEN", hide_env_values = true)]
    token: String,
    /// Shown in the runner list; the host name by default.
    #[arg(long)]
    name: Option<String>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    // `exec` shows the job's log: of its own, errors only
    let default = if matches!(cli.command, Command::Exec(_)) { "error" } else { "info" };
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_env("FORGUST_RUNNER_LOG").unwrap_or_else(|_| EnvFilter::new(default)))
        .with_writer(std::io::stderr)
        .init();
    match cli.command {
        Command::Install(Registration { url, token, name }) => install::install(&cli.config, &url, &token, name).await,
        Command::Trust { url, fingerprint } => {
            forgust_runner::tls::trust(&cli.config, &url, &fingerprint).await?;
            println!("This runner now connects to {url}, whose authority it trusts alone: restart it");
            Ok(())
        }
        Command::Register(Registration { url, token, name }) => {
            let cfg = register::register(&cli.config, &url, &token, name).await?;
            println!(
                "Registered as runner {} on {}. Config: {}; key: {}",
                cfg.runner_id,
                cfg.url,
                cli.config.display(),
                cfg.key_file.display()
            );
            Ok(())
        }
        Command::Exec(args) => {
            let mut stop = signals();
            let code = forgust_runner::exec::exec(args, async move {
                let _ = stop.wait_for(|c| *c >= 1).await;
            })
            .await?;
            std::process::exit(code)
        }
        Command::Run => {
            let cfg = config::Config::load(&cli.config)?;
            // one set of caches, functions and mirrors for every executor
            let shared = forgust_runner::agent_session::Shared::new(&cfg)?;
            let mut executors: Vec<Arc<dyn Executor>> = Vec::new();
            // a host without any engine, for its shell (`register` set
            // Docker's slots): the shell alone; an engine that is set or
            // there but doesn't answer still stops the runner
            let no_engine = cfg.docker.host.is_none()
                && std::env::var_os("DOCKER_HOST").is_none()
                && !std::path::Path::new("/var/run/docker.sock").exists();
            anyhow::ensure!(
                cfg.microvm.slots == 0 || cfg.docker.slots == 0,
                "[microvm] and [docker] both run the jobs with an image: set the slots of one of them to 0"
            );
            if cfg.docker.slots > 0 && no_engine && cfg.shell.slots > 0 {
                tracing::warn!(
                    "no Docker on this host: only the shell executor runs, jobs with an image go to other runners (`[docker] slots = 0` says so)"
                );
            } else if cfg.docker.slots > 0 {
                executors.push(Arc::new(docker::DockerExecutor::connect_with(&cfg, shared.clone()).await?));
            }
            if cfg.microvm.slots > 0 {
                executors.push(Arc::new(forgust_runner::microvm::MicrovmExecutor::new(&cfg, shared.clone())?));
            }
            if cfg.shell.slots > 0 {
                executors.push(Arc::new(forgust_runner::shell::ShellExecutor::new(&cfg, shared)?));
            }
            if executors.is_empty() {
                tracing::warn!("no executor (docker.slots, microvm.slots and shell.slots are 0): every job will be rejected");
            }
            // the first SIGTERM or SIGINT drains, a second one stops the jobs
            let signals = signals();
            let at_least = |n: u32| {
                let mut count = signals.clone();
                async move {
                    let _ = count.wait_for(|c| *c >= n).await;
                }
            };
            connection::run_until(cfg, executors, at_least(1), at_least(2)).await
        }
    }
}

/// How many times SIGINT or SIGTERM came, counted by a task of its own.
fn signals() -> tokio::sync::watch::Receiver<u32> {
    let (tx, rx) = tokio::sync::watch::channel(0u32);
    tokio::spawn(async move {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        loop {
            tokio::select! {
                r = tokio::signal::ctrl_c() => if r.is_err() { std::future::pending::<()>().await },
                Some(()) = async { match term.as_mut() { Some(t) => t.recv().await, None => std::future::pending().await } } => {}
            }
            tx.send_modify(|c| *c += 1);
            if *tx.borrow() == 1 {
                tracing::info!("stopping after the running jobs; send the signal again to cancel them now");
            }
        }
    });
    rx
}
