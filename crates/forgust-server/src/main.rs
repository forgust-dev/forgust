use std::path::PathBuf;

use clap::{Parser, Subcommand};
use forgust_server::{app, backup, config::Config, services, telemetry, tls};

#[derive(Parser)]
#[command(name = "forgust", version, about = "Forgust: a fast, self-hosted code forge")]
struct Cli {
    /// Config file (default: ./forgust.toml when present). `FORGUST_*` env vars override it.
    #[arg(long, short, global = true, env = "FORGUST_CONFIG")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the server (roles from `server.roles`).
    Serve,
    /// Apply database migrations and exit.
    Migrate,
    /// Administrative tasks.
    Admin {
        #[command(subcommand)]
        command: AdminCommand,
    },
    /// Git hook entry point (called by git, not by people).
    Hook { name: String },
    /// Back up the database and all repositories into a new directory under OUTPUT.
    Backup {
        #[arg(long)]
        output: PathBuf,
    },
    /// Restore a backup directory into an empty database and repositories directory.
    Restore {
        #[arg(long)]
        input: PathBuf,
    },
    /// Print the OpenAPI document (used to generate the frontend's types).
    Openapi,
    /// Print the audit event catalogue (Markdown, for the docs).
    AuditEvents,
    /// Print the effective configuration.
    Config,
    /// Exit 0 when the local server answers /health (container health checks).
    Health,
    /// Map a working copy for the Smart View: the report on stdout (the server runs it, in a
    /// process of its own).
    #[command(name = "smart-view-map", hide = true)]
    SmartViewMap {
        dir: PathBuf,
        #[arg(long)]
        name: String,
        #[arg(long)]
        history: bool,
        #[arg(long, requires = "history")]
        since: Option<String>,
        #[arg(long)]
        base: Option<String>,
    },
}

#[derive(Subcommand)]
enum AdminCommand {
    /// Have the secret storage wrap the secret key (security.secret_key, or secret.key in
    /// the data directory). The original is checked against the database and
    /// left in place: back it up offline, then remove it.
    WrapKey,
    /// Seal the stored secrets with a new key: the running servers take it into
    /// use within minutes, then re-encrypt what is stored. Needs the secret storage.
    RotateKey,
    /// Bring the secret key back from the secret storage to secret.key in the data
    /// directory, to stop using it. Stop the servers first. Lists the references
    /// left to replace before [secret_storage] is removed.
    UnwrapKey,
    /// When the secret key is lost for good and security.secret_key is a new one: take away the
    /// stored secrets it cannot open, to enter them again. Lists them and asks first. Stop the
    /// servers first.
    ForgetSecrets {
        /// Do not ask.
        #[arg(long)]
        yes: bool,
    },
    /// Store one of Trivy's databases from its file, for installs that cannot
    /// reach ghcr.io (`oras pull ghcr.io/aquasecurity/trivy-db:2` on a machine
    /// that can gives `db.tar.gz`). Turn mirroring on in Admin > Security
    /// scanning for the scans to use it.
    ImportVulnerabilityDb {
        /// `trivy-db` (db.tar.gz), `trivy-java-db` (javadb.tar.gz) or `trivy-checks` (bundle.tar.gz).
        #[arg(long)]
        kind: String,
        #[arg(long)]
        file: PathBuf,
    },
    /// Turn password and passkey sign-in on or off (Admin > Settings): `on`
    /// lets administrators back in when their provider cannot; `off` skips the
    /// check the settings page makes, that an administrator signs in through one.
    LocalSignIn {
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
    /// Create a user (the first administrator, typically).
    CreateUser {
        #[arg(long)]
        username: String,
        #[arg(long)]
        email: String,
        #[arg(long, env = "FORGUST_ADMIN_PASSWORD")]
        password: String,
        #[arg(long)]
        admin: bool,
    },
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    // hooks run inside git: keep them lean (no config, no telemetry)
    if let Command::Hook { name } = &cli.command {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let code = rt.block_on(forgust_server::hooks::run_hook(name));
        std::process::exit(code);
    }
    if let Command::Openapi = &cli.command {
        println!("{}", serde_json::to_string_pretty(&forgust_server::api::openapi::document())?);
        return Ok(());
    }
    // no config, no runtime: only the folder it is given
    if let Command::SmartViewMap { dir, name, history, since, base } = cli.command {
        return services::smart_view::map_in_process(&dir, name, history, since, base);
    }
    if let Command::AuditEvents = &cli.command {
        print!("{}", services::audit_events::markdown());
        return Ok(());
    }
    let mut cfg = Config::load(cli.config.as_deref())?;
    tls::init(&cfg)?;
    let mut in_config = Vec::new();
    // before Sentry, which must start before the server's own runtime; the
    // configuration is printed, and /health asked, without its secrets
    if !matches!(cli.command, Command::Config | Command::Health) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        in_config = rt.block_on(forgust_server::secret_storage::resolve(&mut cfg))?;
    }
    let sentry = matches!(cli.command, Command::Serve).then(|| telemetry::init_sentry(&cfg.telemetry)).transpose()?.flatten();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let result = rt.block_on(run(cli.command, cfg, in_config));
    // what stops the server (no database, a taken port) is returned, never logged
    if let (Err(e), Some(_)) = (&result, &sentry) {
        let error: &(dyn std::error::Error + 'static) = e.as_ref();
        sentry::capture_error(error);
    }
    result
}

/// The secret storage, when there is one, and the database, for a command.
async fn store_and_db(cfg: &Config) -> anyhow::Result<(Option<forgust_server::secret_storage::SecretStorage>, sqlx::PgPool)> {
    telemetry::init_cli();
    let store = forgust_server::secret_storage::SecretStorage::connect(&cfg.secret_storage).await?;
    let pool = app::connect(cfg).await?;
    app::migrate(&pool).await?;
    Ok((store, pool))
}

/// `in_config`: the settings read from the secret storage.
async fn run(command: Command, cfg: Config, in_config: Vec<String>) -> anyhow::Result<()> {
    match command {
        Command::Serve => {
            let tel = telemetry::init(&cfg.telemetry)?;
            for w in cfg.unsafe_defaults() {
                tracing::warn!("{w}");
            }
            let pool = app::connect(&cfg).await?;
            app::migrate(&pool).await?;
            let state = app::build_state(cfg, pool, tel.metrics.clone()).await?;
            let running = app::start(state).await?;
            running.http.await?;
            tel.shutdown();
        }
        Command::Migrate => {
            telemetry::init_cli();
            let pool = app::connect(&cfg).await?;
            app::migrate(&pool).await?;
            println!("migrations applied");
        }
        Command::Admin { command: AdminCommand::CreateUser { username, email, password, admin } } => {
            telemetry::init_cli();
            let pool = app::connect(&cfg).await?;
            app::migrate(&pool).await?;
            let mut tx = pool.begin().await?;
            let u = services::users::create(
                &mut tx,
                services::users::CreateUser {
                    username: &username,
                    email: &email,
                    name: "",
                    password: Some(&password),
                    is_admin: admin,
                    email_verified: true,
                },
            )
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            tx.commit().await?;
            println!("created user {} (id {}){}", u.username, u.id, if admin { " as administrator" } else { "" });
        }
        Command::Admin { command: AdminCommand::WrapKey } => {
            let (store, pool) = store_and_db(&cfg).await?;
            let from = services::data_keys::wrap_local(&cfg, &pool, store.as_ref()).await?;
            println!("The secret storage now wraps the secret key.");
            println!("Restart the servers, keep an offline copy of {from}, then remove it from here.");
            println!("From then on, a database backup can't be used without the secret storage's transit key: back that up too.");
        }
        Command::Admin { command: AdminCommand::RotateKey } => {
            let (store, pool) = store_and_db(&cfg).await?;
            let version = services::data_keys::rotate(&pool, store.as_ref()).await?;
            println!("data key {version} is stored: the running servers take it into use, then re-encrypt the stored secrets");
            println!("(the audit log says `data_key_rotated` when it is done)");
        }
        Command::Admin { command: AdminCommand::UnwrapKey } => {
            let (store, pool) = store_and_db(&cfg).await?;
            services::data_keys::wait_for_servers_to_stop(&pool).await?;
            let done = services::data_keys::unwrap_to_local(&cfg, &pool, store.as_ref()).await?;
            println!("The secret key is in {}: back it up, and give it to every server of this instance.", done.key);
            println!("Database backups made until now still need the secret storage's transit key: keep it as long as you keep them.");
            if done.rotated {
                println!("Unsubscribe links in emails already sent stop working.");
            }
            if done.unreadable > 0 {
                println!("{} stored value(s) could not be opened by any key and were left as they are.", done.unreadable);
            }
            // the key is local now: nothing is asked of the secret storage
            let secrets = services::data_keys::load(&cfg, &pool, None).await?;
            let mut left: Vec<String> = in_config.iter().map(|n| format!("Configuration: {n}")).collect();
            left.extend(services::data_keys::references(&pool, &secrets).await?);
            if left.is_empty() {
                println!("No setting refers to the secret storage.");
            } else {
                println!("These settings still refer to the secret storage. Start the servers, replace them, then go on:");
                for l in left {
                    println!("  {l}");
                }
            }
            println!("Workflows that read `secrets:` from it need CI/CD variables instead.");
            println!("Then remove [secret_storage] from the configuration and restart the servers.");
        }
        Command::Admin { command: AdminCommand::ForgetSecrets { yes } } => {
            let (store, pool) = store_and_db(&cfg).await?;
            if !forgust_db::data_keys::any_sealed(&pool).await? {
                println!("No secret is stored.");
                return Ok(());
            }
            let secrets = services::data_keys::load(&cfg, &pool, store.as_ref()).await?;
            services::data_keys::wait_for_servers_to_stop(&pool).await?;
            let found = services::data_keys::unreadable(&pool, &secrets, false).await?;
            if found.is_empty() {
                println!("The secret key opens every stored secret: there is nothing to forget.");
                return Ok(());
            }
            println!("The secret key does not open these:");
            for what in &found.what {
                println!("  {what}");
            }
            if found.others > 0 {
                println!("  and {} value(s) of pipelines, running jobs and imports", found.others);
            }
            println!("It opens {} other(s), which stay.", found.readable);
            println!("Forgotten, they cannot be read again, even with the old key put back. Back up the database first.");
            if !yes {
                println!("Stop the servers, then type `forget` to go on:");
                let mut answer = String::new();
                std::io::stdin().read_line(&mut answer)?;
                anyhow::ensure!(answer.trim() == "forget", "nothing was changed");
            }
            let gone = services::data_keys::unreadable(&pool, &secrets, true).await?;
            println!(
                "{} secret(s) forgotten. Start the servers, then enter again those listed above.",
                gone.what.len() as u64 + gone.others
            );
            println!("People whose two-factor codes were turned off sign in with their password, and set them up again.");
        }
        Command::Admin { command: AdminCommand::LocalSignIn { state } } => {
            telemetry::init_cli();
            let pool = app::connect(&cfg).await?;
            app::migrate(&pool).await?;
            forgust_db::settings::set_local_sign_in(&pool, state == "on").await?;
            println!("password and passkey sign-in are {state}");
        }
        Command::Admin { command: AdminCommand::ImportVulnerabilityDb { kind, file } } => {
            telemetry::init_cli();
            let Some(k) = services::vulnerability_dbs::kind(&kind) else {
                anyhow::bail!("--kind is trivy-db, trivy-java-db or trivy-checks");
            };
            let pool = app::connect(&cfg).await?;
            app::migrate(&pool).await?;
            let state = app::build_state(cfg, pool, None).await?;
            let digest = services::vulnerability_dbs::import_file(&state, k, &file).await?;
            println!("stored {} ({digest}), served at {}:{}", k.name, services::vulnerability_dbs::repository(k), k.tag);
        }
        Command::Backup { output } => {
            telemetry::init_cli();
            let pool = app::connect(&cfg).await?;
            let storage = app::storage_for(&cfg);
            let dir = backup::backup(&cfg, storage.as_ref(), &pool, &output).await?;
            println!("backup written to {}", dir.display());
            if !forgust_db::data_keys::all(&pool).await?.is_empty() {
                println!(
                    "its secrets are sealed with a key the secret storage wraps: a restore needs its transit key, so back that up too"
                );
            }
        }
        Command::Restore { input } => {
            telemetry::init_cli();
            let storage = app::storage_for(&cfg);
            let n = backup::restore(&cfg, storage.as_ref(), &input).await?;
            println!("restored database and {n} repositories");
        }
        Command::Config => println!("{}", toml_like(&cfg)),
        Command::Health => {
            let port = cfg.server.listen.rsplit(':').next().unwrap_or("8080");
            let resp = reqwest::get(format!("http://127.0.0.1:{port}/health")).await?;
            anyhow::ensure!(resp.status().is_success(), "unhealthy: {}", resp.status());
        }
        Command::Hook { .. } | Command::Openapi | Command::AuditEvents | Command::SmartViewMap { .. } => unreachable!(),
    }
    Ok(())
}

fn toml_like(cfg: &Config) -> String {
    let mut cfg = cfg.clone();
    let hide = |s: &mut String| {
        // a reference to the secret storage is no secret, and says where the secret is
        if !s.trim().is_empty() && !s.starts_with(forgust_server::secret_storage::REFERENCE) {
            *s = "<redacted>".into();
        }
    };
    cfg.secrets_mut().into_iter().for_each(|(_, s)| hide(s));
    // these can't be references
    hide(&mut cfg.security.secret_key);
    hide(&mut cfg.secret_storage.token);
    serde_json::to_string_pretty(&cfg).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_output_redacts_secrets() {
        let mut cfg = Config::default();
        cfg.database.url = "postgres://forgust:db-secret@localhost/forgust".into();
        cfg.email.smtp_url = "smtp://user:smtp-secret@mail.example.com".into();
        cfg.telemetry.metrics_token = "metrics-secret".into();
        cfg.renovate.github_com_token = Some("ghp_renovate_secret".into());
        cfg.oidc.insert(
            "corp".into(),
            serde_json::from_value(serde_json::json!({
                "display_name": "Corp",
                "issuer": "https://idp.example.com",
                "client_id": "forgust",
                "client_secret": "oidc-secret"
            }))
            .unwrap(),
        );
        cfg.server.runner_ca = "-----BEGIN PRIVATE KEY-----ca-secret".into();
        let out = toml_like(&cfg);
        for s in ["db-secret", "smtp-secret", "metrics-secret", "ghp_renovate_secret", "oidc-secret", "ca-secret"] {
            assert!(!out.contains(s), "leaked {s} in {out}");
        }
        // where a secret is in the secret storage is no secret
        cfg.database.url = "secretref:secret/forgust/db#url".into();
        cfg.secret_storage.token = "root-token".into();
        cfg.server.ssh_host_key = "PRIVATE KEY".into();
        let out = toml_like(&cfg);
        assert!(out.contains("secretref:secret/forgust/db#url"), "{out}");
        assert!(!out.contains("root-token") && !out.contains("PRIVATE KEY") && !out.contains("smtp-secret"), "{out}");
    }
}
