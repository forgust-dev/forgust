//! Configuration: a TOML file plus `FORGUST_` environment variables
//! (`FORGUST_DATABASE__URL` sets `database.url`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use figment::Figment;
use figment::providers::{Env, Format, Serialized, Toml};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct Config {
    pub server: ServerConfig,
    pub database: DatabaseConfig,
    pub storage: StorageConfig,
    pub blobs: BlobConfig,
    pub security: SecurityConfig,
    pub secret_storage: SecretStorageConfig,
    pub telemetry: TelemetryConfig,
    pub features: Features,
    pub limits: Limits,
    pub backup: BackupConfig,
    pub email: EmailConfig,
    pub ci: CiConfig,
    pub registry: RegistryConfig,
    pub packages: PackagesConfig,
    pub code_search: CodeSearchConfig,
    pub renovate: RenovateConfig,
    pub pages: PagesConfig,
    pub security_scanning: SecurityScanningConfig,
    pub ai_review: AiReviewConfig,
    pub smart_view: SmartViewConfig,
    pub install_card: InstallCardConfig,
    pub audit: AuditConfig,
    pub bot: BotConfig,
    pub oidc: BTreeMap<String, OidcProvider>,
}

/// Built-in security scanners (ADR-0024): projects turn them on and
/// Forgust runs them as CI jobs on the instance's runners. Administrators
/// change these in Admin > Security scanning (stored over this). Config
/// section `[security_scanning]`.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(default)]
pub struct SecurityScanningConfig {
    pub enabled: bool,
    /// Code: GitLab's Semgrep-based analyzer (MIT, GitLab's rules).
    pub sast_image: String,
    /// Secrets: GitLab's secrets analyzer (MIT, gitleaks inside).
    pub secrets_image: String,
    /// Dependencies, containers, infrastructure as code: Trivy (Apache-2.0).
    pub trivy_image: String,
    /// Runner tags the jobs ask for (empty: any instance runner taking
    /// untagged jobs). Only instance runners take them.
    pub tags: Vec<String>,
    /// Scans running at once on the instance; due projects wait their turn.
    pub max_concurrent: u32,
    pub timeout_secs: u64,
    /// Keep Trivy's databases on this server (copied from the sources below
    /// every 6 hours, or imported from files with `forgust admin
    /// import-vulnerability-db`), and have the scans read them from here: for
    /// installs that cannot or should not reach ghcr.io.
    pub mirror_vulnerability_dbs: bool,
    /// Where the copies come from: `host/repository:tag`, as Trivy's own
    /// `--db-repository` (`http://` in front for a registry without TLS).
    pub trivy_db_source: String,
    pub trivy_java_db_source: String,
    pub trivy_checks_source: String,
}

impl Default for SecurityScanningConfig {
    fn default() -> Self {
        SecurityScanningConfig {
            enabled: true,
            sast_image: "registry.gitlab.com/security-products/semgrep:5".into(),
            secrets_image: "registry.gitlab.com/security-products/secrets:6".into(),
            trivy_image: "aquasec/trivy:0.76.2".into(),
            tags: Vec::new(),
            max_concurrent: 2,
            timeout_secs: 3600,
            mirror_vulnerability_dbs: false,
            trivy_db_source: "ghcr.io/aquasecurity/trivy-db:2".into(),
            trivy_java_db_source: "ghcr.io/aquasecurity/trivy-java-db:1".into(),
            trivy_checks_source: "ghcr.io/aquasecurity/trivy-checks:1".into(),
        }
    }
}

/// The Forgust bot (ADR-0026, `[bot]`): on in every project that does not
/// turn it off, it carries out the commands people write in comments. It
/// runs in the server: no runner, no image.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BotConfig {
    pub enabled: bool,
}

impl Default for BotConfig {
    fn default() -> Self {
        BotConfig { enabled: true }
    }
}

/// The audit log (`[audit]`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AuditConfig {
    /// Also record clones, fetches and archive downloads of private and
    /// internal repositories, by people and their tokens and by deploy
    /// tokens and keys (not by CI jobs). Off by default: busy instances write
    /// a row per fetch.
    pub repository_reads: bool,
}

/// Static sites from CI (`pages` jobs), served on their own domain: a wildcard
/// DNS record `*.<domain>` pointing at Forgust, a site per top-level namespace
/// (`https://acme.<domain>/project/`). Off while `domain` is empty.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PagesConfig {
    /// `pages.example.com`; never the host Forgust itself answers on (sites run
    /// visitors' scripts: they must live on another origin).
    pub domain: String,
    /// Sites' links use http instead of https (a test setup).
    pub http: bool,
}

impl PagesConfig {
    pub fn enabled(&self) -> bool {
        !self.domain.is_empty()
    }

    /// `https://<namespace>.<domain>/<rest of the path>/`.
    pub fn url(&self, full_path: &str) -> Option<String> {
        if !self.enabled() {
            return None;
        }
        let (top, rest) = full_path.split_once('/').unwrap_or((full_path, ""));
        let scheme = if self.http { "http" } else { "https" };
        let host = format!("{}.{}", top.to_ascii_lowercase(), self.domain);
        // `<namespace>.<domain>` as a project name: the namespace's root site
        Some(if rest.eq_ignore_ascii_case(&host) || rest.is_empty() {
            format!("{scheme}://{host}/")
        } else {
            format!("{scheme}://{host}/{rest}/")
        })
    }
}

/// Built-in Renovate (ADR-0023): projects turn on dependency updates and
/// Forgust runs Renovate as a CI job on the instance's runners.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RenovateConfig {
    pub enabled: bool,
    /// The image the job runs (the version CI tests against).
    pub image: String,
    /// Runner tags the job asks for (empty: any runner taking untagged jobs).
    /// Only instance runners take Renovate jobs.
    pub tags: Vec<String>,
    /// Renovate runs at once on the instance; due projects wait their turn.
    pub max_concurrent: u32,
    /// The job's timeout, also the run token's lifetime.
    pub timeout_secs: u64,
    /// `RENOVATE_ONBOARDING_CONFIG`: the config the onboarding merge request
    /// proposes (JSON), for example `{"extends": ["config:recommended"]}`.
    pub onboarding_config: Option<String>,
    /// More `RENOVATE_*` (or other) variables for every run, e.g. a global
    /// preset. Not masked: never put secrets here.
    pub extra_env: BTreeMap<String, String>,
    /// A github.com token, so Renovate can fetch changelogs and find the tools
    /// that update lockfiles: without one, GitHub's rate limit may leave merge
    /// requests with a stale lockfile (masked in the job).
    /// Every run has it in its environment, next to what Renovate runs from the
    /// repositories: use a token with no scopes (public data only).
    pub github_com_token: Option<String>,
}

impl Default for RenovateConfig {
    fn default() -> Self {
        RenovateConfig {
            enabled: true,
            image: "renovate/renovate:44.226.3".into(),
            tags: Vec::new(),
            max_concurrent: 2,
            timeout_secs: 3600,
            onboarding_config: None,
            extra_env: BTreeMap::new(),
            github_com_token: None,
        }
    }
}

/// AI review of merge requests: on request, Forgust runs a job of its own on
/// the instance's runners, with the reviewer image (`crates/forgust-reviewer`),
/// that sends a merge request's changes to `base_url`, and posts what the
/// model says as notes of a bot of the project. Off until an administrator
/// turns it on: the code leaves for wherever `base_url` is.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AiReviewConfig {
    pub enabled: bool,
    /// Which API the reviewer talks to (`openai`: any OpenAI-compatible
    /// `/chat/completions`); the reviewer image says which it knows.
    pub provider: String,
    /// The API's base, e.g. `https://api.openai.com/v1` or
    /// `http://ollama:11434/v1`; reached from the runners, not the server.
    pub base_url: String,
    pub model: String,
    /// Sent as `Authorization: Bearer` (masked in the job); none for a local
    /// model.
    pub api_key: Option<String>,
    /// The reviewer image the job runs (`forgust-review`).
    pub image: String,
    /// Runner tags the job asks for. Only instance runners take review jobs.
    pub tags: Vec<String>,
    /// Reviews at once on the instance; more are refused until one ends.
    pub max_concurrent: u32,
    pub timeout_secs: u64,
    /// Line comments one review may post.
    pub max_comments: u32,
    /// The reviewer's own options, given to the job as `AI_REVIEW_<NAME>`
    /// (`CONTEXT_TOKENS`, `EXTRA_BODY`...: see the reviewer's README). Not
    /// masked: no secrets.
    pub options: BTreeMap<String, String>,
    /// Options that are secrets (a second key, cloud credentials): masked.
    pub secret_options: BTreeMap<String, String>,
    /// PEM of the authorities the endpoint's certificate is signed by, when
    /// it is an in-house CA (`security.ca_file` does not reach jobs).
    pub ca_pem: Option<String>,
}

impl Default for AiReviewConfig {
    fn default() -> Self {
        AiReviewConfig {
            enabled: false,
            provider: "openai".into(),
            base_url: String::new(),
            model: String::new(),
            api_key: None,
            // released with the server, under the same version
            image: format!("ghcr.io/forgust-dev/forgust-reviewer:{}", env!("CARGO_PKG_VERSION")),
            tags: Vec::new(),
            max_concurrent: 2,
            timeout_secs: 900,
            max_comments: 10,
            options: BTreeMap::new(),
            secret_options: BTreeMap::new(),
            ca_pem: None,
        }
    }
}

/// The Smart View: with it on for a project, the server maps each new commit of the default
/// branch and of open merge requests (assay, `crates/forgust-assay`), one at a time, each in a
/// process of its own with these limits. Nothing leaves the instance.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SmartViewConfig {
    /// Whether projects may turn it on.
    pub enabled: bool,
    /// How long one commit's map may take before its process is stopped.
    pub timeout_secs: u64,
    /// The most memory that process may take, in MiB.
    pub memory_mb: u64,
}

impl Default for SmartViewConfig {
    fn default() -> Self {
        SmartViewConfig { enabled: true, timeout_secs: 600, memory_mb: 2048 }
    }
}

/// The Install card (the Overview of public projects): the commands that install a project's
/// packages, each shown while its registry says the package is the project's. The worker asks
/// the registries about the names public projects declare: at most one request a second to
/// each, again after a day. Admin > Settings turns it off.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct InstallCardConfig {
    /// crates.io's API (`/api/v1/crates/<name>`); empty: never ask it.
    pub crates_io_url: String,
    /// The npm registry (`/<name>/latest`); empty: never ask it.
    pub npm_url: String,
    /// PyPI's JSON API (`/pypi/<name>/json`); empty: never ask it.
    pub pypi_url: String,
    /// A Cargo registry of the instance's own, by its name in the users' `.cargo/config.toml`:
    /// the commands install from it (`--registry`); empty: crates.io. While one is set, the
    /// public registry is not asked (`crates_io_url` should be its API): a name there may be
    /// another package. The same for npm and PyPI.
    pub cargo_registry: String,
    /// An npm registry of the instance's own: the commands install from it (`--registry`);
    /// empty: npm's.
    pub npm_registry: String,
    /// A Python package index of the instance's own (its simple API): the commands install from
    /// it (`--default-index`); empty: PyPI.
    pub pypi_index: String,
    /// A package's page on the instance's own Cargo registry, `{name}` standing for its name;
    /// empty: crates.io's page, or none when `cargo_registry` is set.
    pub cargo_page: String,
    /// The same for npm (`npm_registry`).
    pub npm_page: String,
    /// The same for PyPI (`pypi_index`).
    pub pypi_page: String,
}

/// The public registries' APIs, asked by default.
pub const PUBLIC_CRATES_IO: &str = "https://crates.io";
pub const PUBLIC_NPM: &str = "https://registry.npmjs.org";
pub const PUBLIC_PYPI: &str = "https://pypi.org";

impl Default for InstallCardConfig {
    fn default() -> Self {
        InstallCardConfig {
            crates_io_url: PUBLIC_CRATES_IO.into(),
            npm_url: PUBLIC_NPM.into(),
            pypi_url: PUBLIC_PYPI.into(),
            cargo_registry: String::new(),
            npm_registry: String::new(),
            pypi_index: String::new(),
            cargo_page: String::new(),
            npm_page: String::new(),
            pypi_page: String::new(),
        }
    }
}

/// The container registry (ADR-0022), at `/v2/` on `external_url`'s host.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RegistryConfig {
    pub enabled: bool,
    /// Largest blob (image layer) accepted.
    pub max_blob_bytes: u64,
    /// Lifetime of the tokens `/jwt/auth` hands out.
    pub token_ttl_secs: u64,
}

impl Default for RegistryConfig {
    fn default() -> Self {
        RegistryConfig { enabled: true, max_blob_bytes: 10 << 30, token_ttl_secs: 900 }
    }
}

/// The packages of projects (ADR-0034): Python's, for pip, uv and twine.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PackagesConfig {
    pub enabled: bool,
    /// Largest file (a wheel, a source distribution) accepted.
    pub max_file_bytes: u64,
}

impl Default for PackagesConfig {
    fn default() -> Self {
        PackagesConfig { enabled: true, max_file_bytes: 3 << 30 }
    }
}

/// Code search: an index of the text of each project's default branch, on
/// local disk. It can be deleted at any time; it is rebuilt in the background.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CodeSearchConfig {
    pub enabled: bool,
    /// Where the index lives (default: `<data_dir>/code-index`). Every process
    /// of the instance must see the same directory.
    pub index_dir: Option<PathBuf>,
    /// Larger files are not indexed.
    pub max_file_bytes: u64,
    /// Time one search may spend reading files; it then answers with what it
    /// found and says there is more.
    pub query_timeout_ms: u64,
}

impl Default for CodeSearchConfig {
    fn default() -> Self {
        CodeSearchConfig { enabled: true, index_dir: None, max_file_bytes: 1 << 20, query_timeout_ms: 2000 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CiConfig {
    pub max_artifact_bytes: u64,
    /// Artifact storage one project may hold (0: no limit). An upload past it
    /// gets 413 and the job fails, as with `max_artifact_bytes`.
    pub max_artifact_bytes_per_project: u64,
    /// When `artifacts:expire_in` is not set (GitLab's default is 30 days).
    pub default_artifact_expire_in: String,
    /// Largest cache a Forgust runner may share through the server.
    pub max_cache_bytes: u64,
    /// Shared caches one project keeps: past it, the least recently used go.
    pub max_cache_bytes_per_project: u64,
    /// Shared caches unused this many days are dropped (0: never).
    pub cache_unused_days: u32,
    /// A running job whose runner stays silent this long is failed.
    pub stuck_timeout_secs: u64,
    /// A job whose log grows past this fails (GitLab's default limit is 100 MB too).
    pub max_trace_bytes: u64,
    /// Seconds between heartbeats of a connected Forgust runner; one silent
    /// for three of them is disconnected.
    pub runner_heartbeat_secs: u32,
    /// How long the jobs of a disconnected Forgust runner wait for it to
    /// come back before they fail.
    pub runner_grace_secs: u32,
    /// Other URLs Forgust runners may use to reach this server, besides
    /// `server.external_url` (e.g. `https://forgust:8080` inside a Docker
    /// network: its port speaks TLS too; when a proxy serves `external_url` over
    /// https, set `server.runner_tls_url` to it instead, for runners to know its
    /// authority). Runners are refused at a plain http one that isn't this machine's. A runner signs the URL it connects to, so
    /// a server it was tricked into contacting can't pass the signature on.
    pub runner_urls: Vec<String>,
    /// Where `uses:` functions of `.forgust/workflows` may come from:
    /// reference prefixes such as `registry.example.com/functions/`. Empty:
    /// anywhere. Functions in the repository (`./path`) always run.
    pub action_sources: Vec<String>,
    /// Let pipelines pin functions from registries on private and loopback
    /// addresses (an in-house registry). Off: SSRF, as for webhooks.
    pub action_sources_allow_local: bool,
    /// Where a bare `uses: owner/repo@ref` comes from: a forge's URL
    /// (`https://github.com`: `<url>/owner/repo`), `self:<group>` (the
    /// repository `<group>/<owner>-<repo>` of this instance, e.g. mirrors),
    /// or empty (full URLs only). One place, never a fallback.
    pub actions_default: String,
    /// `runs-on:` labels that set a job's image when it has none (GitHub's
    /// hosted runners, e.g. `ubuntu-latest`).
    pub runs_on_images: std::collections::BTreeMap<String, String>,
    /// Space the server's copies of actions' repositories may take (MB):
    /// past it, the least recently used go (they are fetched again).
    pub actions_store_max_mb: u64,
}

impl Default for CiConfig {
    fn default() -> Self {
        CiConfig {
            max_artifact_bytes: 1 << 30,
            max_artifact_bytes_per_project: 20 << 30,
            default_artifact_expire_in: "30 days".into(),
            max_cache_bytes: 5 << 30,
            max_cache_bytes_per_project: 10 << 30,
            cache_unused_days: 14,
            stuck_timeout_secs: 3600,
            max_trace_bytes: 100 << 20,
            runner_heartbeat_secs: 15,
            runner_grace_secs: 120,
            runner_urls: Vec::new(),
            action_sources: Vec::new(),
            action_sources_allow_local: false,
            actions_default: "https://github.com".into(),
            runs_on_images: forgust_workflows::plan::default_runs_on_images(),
            actions_store_max_mb: 2048,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub listen: String,
    /// Where runners reach this server's own port directly, over the TLS it
    /// speaks there beside http: `external_url` with https when empty. Set
    /// (e.g. `https://10.0.0.5:8080`), runners are told to use it even when a
    /// reverse proxy serves `external_url` over https.
    pub runner_tls_url: String,
    /// The authority that signs that TLS's certificates: its certificate, then
    /// its key (PEM). Empty: `<data_dir>/runner-ca.pem`, made on first start.
    /// Set, nothing of it is written to the disk, and servers that share no
    /// data directory have the same one.
    pub runner_ca: String,
    /// Base URL users see; used in clone URLs, LFS hrefs and OIDC redirects.
    pub external_url: String,
    /// SSH listener; empty disables SSH.
    pub ssh_listen: String,
    /// `host` or `host:port` shown in SSH clone URLs.
    pub ssh_external: String,
    /// The SSH host keys (OpenSSH private keys, one after the other, each of its own type),
    /// meant for a `secretref:` reference. Empty: `<data_dir>/ssh_host_ed25519_key` and
    /// `ssh_host_mldsa44_ed25519_key` (post-quantum), made on first start.
    pub ssh_host_key: String,
    pub data_dir: PathBuf,
    /// Built frontend (`web/dist`). Empty disables the web UI.
    pub static_dir: PathBuf,
    /// Roles this process runs: api, worker (ADR-0012). `storage`, a role of its own later, is
    /// accepted and does nothing yet.
    pub roles: Vec<String>,
    /// This server's binary, which git hooks call (`forgust hook ...`) and the Smart View's maps
    /// run (`forgust smart-view-map`); defaults to the running executable.
    pub hooks_exe: Option<PathBuf>,
    /// Committer of commits Forgust makes (merges, squashes, rebases).
    pub commit_name: String,
    pub commit_email: String,
    /// Reverse proxies whose `X-Forwarded-For` / `X-Real-IP` is believed. The
    /// client IP (rate limits, audit, sessions) is the last hop not added by
    /// one of these; from anyone else the headers are ignored.
    pub trusted_proxies: Vec<ipnet::IpNet>,
    /// Where the worker asks for the latest Forgust release (GitHub's API, the
    /// shape of `releases/latest`); empty: never ask. Admin > Settings turns it off too.
    pub release_check_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DatabaseConfig {
    pub url: String,
    pub max_connections: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageConfig {
    /// Defaults to `<data_dir>/repositories`.
    pub repos_dir: Option<PathBuf>,
    pub git_bin: PathBuf,
    pub catfile_pool_size: usize,
    /// git processes at once: clones, fetches, archives, blame, log... (0: four
    /// per core, at least 16). More wait for a slot, then get 503.
    pub max_git_processes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BlobConfig {
    /// `local` (default) or `s3` (ADR-0010).
    pub backend: String,
    /// Defaults to `<data_dir>/blobs`.
    pub local_dir: Option<PathBuf>,
    pub s3_bucket: String,
    pub s3_region: String,
    pub s3_endpoint: String,
    pub s3_access_key_id: String,
    pub s3_secret_access_key: String,
    pub s3_allow_http: bool,
    /// Serve downloads (release files, attachments, artifact archives) from S3
    /// through presigned links that set the file name and type
    /// (`response-content-disposition`). Turn off for S3 servers that ignore it.
    pub s3_presign_downloads: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SecurityConfig {
    /// Base64 of 32 random bytes; encrypts secrets at rest (TOTP seeds, later CI
    /// variables). Generated into `<data_dir>/secret.key` when empty.
    pub secret_key: String,
    /// Read once, by the first start with the session policy: the maximum
    /// session lifetime then lives in the instance settings (Admin → Settings).
    pub session_ttl_hours: i64,
    /// Mark cookies `Secure` even when `external_url` is plain http (they
    /// always are when it is https).
    pub cookie_secure: bool,
    /// Serve Markdown images from other sites through this server (on), or let
    /// browsers load them directly (off; the page's CSP then allows any image).
    pub image_proxy: bool,
    /// PEM file of certificate authorities to trust on top of the usual ones, for
    /// every TLS connection the server opens: webhooks, the image proxy, imports,
    /// OIDC, SMTP, S3, Sentry, the database and its backups. Empty: none. A
    /// webhook or an import can then reach the hosts they vouch for.
    pub ca_file: PathBuf,
}

/// OpenBao or HashiCorp Vault as the secret storage (ADR-0033). Config section `[secret_storage]`.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SecretStorageConfig {
    /// `https://bao.example.com:8200`; empty: there is none.
    pub address: String,
    pub namespace: String,
    /// `approle`, or `token` (development only).
    pub auth: String,
    /// Where AppRole is mounted; empty: `approle`.
    pub auth_mount: String,
    /// AppRole.
    pub role_id: String,
    pub secret_id_file: PathBuf,
    /// `auth = "token"` only.
    pub token: String,
    pub transit_mount: String,
    /// The transit key that wraps Forgust's data keys; empty: the secret key
    /// stays in the config or `<data_dir>/secret.key`.
    pub transit_key: String,
    /// The transit key (ecdsa-p256) that signs CI ID tokens; empty: Forgust's own.
    pub ci_signing_key: String,
    /// The transit key (ed25519) that signs the commits Forgust makes; empty: they are not signed.
    pub commit_signing_key: String,
    /// Where jobs sign in (JWT auth) to read their secrets, the role of those
    /// that name none, and the audience of the token they sign in with.
    pub ci_auth_mount: String,
    pub ci_role: String,
    pub ci_audience: String,
    /// The only place references in the admin area may point to (`secret/forgust/admin`);
    /// empty: they can't be references.
    pub admin_path: String,
    /// The role projects sign in with for the references in their settings; empty: none.
    pub project_role: String,
    pub timeout_secs: u64,
}

impl SecretStorageConfig {
    pub fn enabled(&self) -> bool {
        !self.address.trim().is_empty()
    }

    /// The folder the admin area's references are under; None: it can't have any.
    pub fn admin_folder(&self) -> Option<&str> {
        Some(self.admin_path.trim_matches('/')).filter(|p| !p.is_empty())
    }

    /// Whether anyone can sign in with an ID token: jobs, projects.
    pub fn takes_id_tokens(&self) -> bool {
        !self.ci_auth_mount.trim_matches('/').is_empty()
    }

    /// The role of the jobs that name none, and of CI variables.
    pub fn default_job_role(&self) -> Option<&str> {
        Some(self.ci_role.as_str()).filter(|r| self.takes_id_tokens() && !r.is_empty())
    }

    /// The role projects read their references with; None: they can't have any.
    pub fn project_role(&self) -> Option<&str> {
        Some(self.project_role.as_str()).filter(|r| self.takes_id_tokens() && !r.is_empty())
    }
}

impl std::fmt::Debug for SecretStorageConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SecretStorageConfig({}, {})", self.address, self.auth)
    }
}

impl Default for SecretStorageConfig {
    fn default() -> Self {
        SecretStorageConfig {
            address: String::new(),
            namespace: String::new(),
            auth: "approle".into(),
            auth_mount: String::new(),
            role_id: String::new(),
            secret_id_file: PathBuf::new(),
            token: String::new(),
            transit_mount: "transit".into(),
            transit_key: "forgust".into(),
            ci_signing_key: "forgust-ci".into(),
            commit_signing_key: String::new(),
            ci_auth_mount: "jwt".into(),
            ci_role: String::new(),
            ci_audience: "secret-storage".into(),
            admin_path: String::new(),
            project_role: String::new(),
            timeout_secs: 5,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TelemetryConfig {
    /// `text` or `json`.
    pub log_format: String,
    pub log_filter: String,
    /// OTLP gRPC endpoint (`http://collector:4317`); empty disables tracing export.
    pub otlp_endpoint: String,
    /// Sentry DSN (`https://<key>@<host>/<project>`); empty disables Sentry.
    /// Panics, the error that stops the server and `error` logs (failed requests
    /// and jobs; those `log_filter` lets through) are sent, with the log's
    /// fields: an error's text can name hosts, paths, users and repositories.
    /// No other logs, no request bodies.
    pub sentry_dsn: String,
    /// Shown as the environment in Sentry (`production`, `staging`...).
    pub sentry_environment: String,
    pub metrics: bool,
    /// When set, `/metrics` answers only to `Authorization: Bearer <token>`
    /// (Prometheus `authorization.credentials`). Empty: only on an instance of
    /// this machine (`is_local`), to scrapers on this host or a private network
    /// connecting directly, not through a proxy (nor from `server.trusted_proxies`).
    pub metrics_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Features {
    /// Accept CI job tokens (`gitlab-ci-token`) on git over HTTP (on since M4).
    pub ci_job_token_git_http: bool,
    /// Let webhooks reach private and loopback addresses (tests, labs). Off: SSRF.
    pub webhooks_allow_local: bool,
    /// Sign webhooks with ML-DSA-44 too, beside Ed25519: 3 KB of headers more,
    /// which receivers with small header buffers refuse.
    pub webhooks_post_quantum: bool,
    /// The Markdown image proxy may fetch private/loopback addresses (any
    /// comment's image would reach them: tests and closed setups only).
    #[serde(default)]
    pub image_proxy_allow_local: bool,
    /// Let imports and repository mirrors reach forges on private and loopback
    /// addresses (an in-house GitLab). Off: SSRF, as for webhooks (ADR-0018).
    pub imports_allow_local: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    pub max_render_bytes: usize,
    /// The largest file served raw from a repository, read in memory: 256 MiB at most, whatever
    /// is set (an LFS object is streamed, whatever its size).
    pub max_raw_bytes: u64,
    pub max_diff_files_per_page: usize,
    pub max_diff_lines_per_file: usize,
    pub max_lfs_object_bytes: u64,
    /// One uploaded file (comment attachments, release files), by a member.
    pub max_upload_bytes: u64,
    /// One uploaded file by someone who is not a member (a public project's visitor).
    pub max_upload_bytes_non_member: u64,
    /// Files one person may upload per hour, across projects (0: no limit).
    pub uploads_per_hour: u32,
    pub request_timeout_secs: u64,
    pub ssh_max_connections: usize,
    /// In-process response cache size (keyed by object IDs).
    pub cache_bytes: u64,
    /// Blame, commit history and archive requests one anonymous client may make
    /// per minute (signed-in users are not limited). At least 1.
    pub anonymous_heavy_reads_per_minute: u32,
    /// A live update stream re-checks the viewer's access at most this often.
    pub events_recheck_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupConfig {
    /// Command used to dump Postgres (`pg_dump`, or `docker exec -i pg pg_dump`).
    pub pg_dump: String,
    pub pg_restore: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EmailConfig {
    /// `smtps://user:pass@host:465` (TLS), `smtp://user:pass@host:587?tls=required`
    /// (STARTTLS), or `smtp://host:port` with no TLS at all (a local relay, or
    /// mailpit in development: never across a network with a password).
    /// Empty disables email. (`memory:` keeps emails in memory: the tests.)
    pub smtp_url: String,
    pub from: String,
}

impl EmailConfig {
    /// Whether this instance sends email at all. When it does not, nothing may
    /// wait for an emailed link: there are no confirmations and no resets.
    pub fn enabled(&self) -> bool {
        !self.smtp_url.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OidcProvider {
    pub display_name: String,
    pub issuer: String,
    pub client_id: String,
    pub client_secret: String,
    #[serde(default = "default_scopes")]
    pub scopes: Vec<String>,
    /// Create a local account on first login.
    #[serde(default)]
    pub auto_create: bool,
    /// Link a first OIDC login to an existing local account with the same email,
    /// when that account confirmed its address (or was made by an admin). Off by
    /// default: it trusts the provider's claim that the email is the user's.
    #[serde(default)]
    pub link_existing_by_email: bool,
    /// Only members of one of these groups may sign in (or link their account)
    /// through this provider; empty: anyone the provider lets through. Checked
    /// at each sign-in, against the ID token's `groups_claim`. It does not end
    /// the sessions, tokens or password of someone who left the group.
    #[serde(default)]
    pub allowed_groups: Vec<String>,
    /// The ID token claim that lists the person's groups (a list of names, or
    /// one name). Most providers only send it when asked for a scope such as
    /// `groups`: add it to `scopes`.
    #[serde(default = "default_groups_claim")]
    pub groups_claim: String,
    /// Members of one of these groups are administrators, and only them among
    /// the people who sign in through this provider: set at each sign-in, both
    /// ways (the last administrator keeps the rights). Empty: the provider says
    /// nothing about administrators.
    #[serde(default)]
    pub admin_groups: Vec<String>,
    /// Take the name and the verified email from the provider at each sign-in
    /// (an address another account holds is left alone).
    #[serde(default)]
    pub sync_profile: bool,
}

fn default_scopes() -> Vec<String> {
    vec!["openid".into(), "email".into(), "profile".into()]
}

fn default_groups_claim() -> String {
    "groups".into()
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            listen: "0.0.0.0:8080".into(),
            runner_tls_url: String::new(),
            runner_ca: String::new(),
            external_url: "http://localhost:8080".into(),
            ssh_listen: "0.0.0.0:2222".into(),
            ssh_external: "localhost:2222".into(),
            ssh_host_key: String::new(),
            data_dir: PathBuf::from("./data"),
            static_dir: PathBuf::from("./web/dist"),
            roles: vec!["api".into(), "worker".into()],
            hooks_exe: None,
            commit_name: "Forgust".into(),
            commit_email: "noreply@forgust.local".into(),
            trusted_proxies: vec!["127.0.0.0/8".parse().unwrap(), "::1/128".parse().unwrap()],
            release_check_url: "https://api.github.com/repos/forgust-dev/forgust/releases/latest".into(),
        }
    }
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        DatabaseConfig { url: "postgres://forgust:forgust@localhost:5432/forgust".into(), max_connections: 20 }
    }
}

impl Default for StorageConfig {
    fn default() -> Self {
        StorageConfig { repos_dir: None, git_bin: PathBuf::from("git"), catfile_pool_size: 64, max_git_processes: 0 }
    }
}

impl Default for BlobConfig {
    fn default() -> Self {
        BlobConfig {
            backend: "local".into(),
            local_dir: None,
            s3_bucket: String::new(),
            s3_region: "us-east-1".into(),
            s3_endpoint: String::new(),
            s3_access_key_id: String::new(),
            s3_secret_access_key: String::new(),
            s3_allow_http: false,
            s3_presign_downloads: true,
        }
    }
}

impl Default for SecurityConfig {
    fn default() -> Self {
        SecurityConfig {
            secret_key: String::new(),
            session_ttl_hours: 24 * 14,
            cookie_secure: false,
            image_proxy: true,
            ca_file: PathBuf::new(),
        }
    }
}

impl TelemetryConfig {
    pub fn sentry_enabled(&self) -> bool {
        !self.sentry_dsn.trim().is_empty()
    }
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        TelemetryConfig {
            log_format: "text".into(),
            log_filter: "info,sqlx=warn,graphile_worker=warn,russh=warn,tower_http=info".into(),
            otlp_endpoint: String::new(),
            sentry_dsn: String::new(),
            sentry_environment: "production".into(),
            metrics: true,
            metrics_token: String::new(),
        }
    }
}

impl Default for Features {
    fn default() -> Self {
        Features {
            ci_job_token_git_http: true,
            webhooks_allow_local: false,
            webhooks_post_quantum: true,
            image_proxy_allow_local: false,
            imports_allow_local: false,
        }
    }
}

/// What `limits.max_raw_bytes` cannot go over: such a file is read in memory.
pub const MAX_RAW_BYTES: u64 = 256 << 20;

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_render_bytes: 2 << 20,
            max_raw_bytes: MAX_RAW_BYTES,
            max_diff_files_per_page: 100,
            max_diff_lines_per_file: 5000,
            max_lfs_object_bytes: 10 << 30,
            max_upload_bytes: 100 << 20,
            max_upload_bytes_non_member: 10 << 20,
            uploads_per_hour: 60,
            request_timeout_secs: 60,
            ssh_max_connections: 512,
            cache_bytes: 128 << 20,
            anonymous_heavy_reads_per_minute: 60,
            events_recheck_secs: 60,
        }
    }
}

impl Default for BackupConfig {
    fn default() -> Self {
        BackupConfig { pg_dump: "pg_dump".into(), pg_restore: "pg_restore".into() }
    }
}

impl Config {
    pub fn load(path: Option<&Path>) -> anyhow::Result<Config> {
        let mut fig = Figment::from(Serialized::defaults(Config::default()));
        let path = path.map(Path::to_path_buf).or_else(|| {
            let p = PathBuf::from("forgust.toml");
            p.exists().then_some(p)
        });
        if let Some(p) = path {
            fig = fig.merge(Toml::file(p));
        }
        fig = fig.merge(Env::prefixed("FORGUST_").split("__"));
        let mut cfg: Config = fig.extract()?;
        cfg.server.external_url = cfg.server.external_url.trim_end_matches('/').to_string();
        cfg.check_pages()?;
        let tls = &cfg.server.runner_tls_url;
        anyhow::ensure!(tls.is_empty() || tls.starts_with("https://"), "server.runner_tls_url ({tls}) must be an https:// URL");
        cfg.check_limits()?;
        Ok(cfg)
    }

    fn check_limits(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.limits.anonymous_heavy_reads_per_minute > 0,
            "limits.anonymous_heavy_reads_per_minute must be at least 1: 0 neither blocks these requests nor lifts the limit (set a high number for that)"
        );
        Ok(())
    }

    /// Sites run visitors' scripts: their domain must not hold Forgust's own
    /// host (they would share its origin, or sit above it).
    pub fn check_pages(&mut self) -> anyhow::Result<()> {
        self.pages.domain = self.pages.domain.trim().trim_matches('.').to_ascii_lowercase();
        if !self.pages.enabled() {
            return Ok(());
        }
        let app_host =
            url::Url::parse(&self.server.external_url).ok().and_then(|u| u.host_str().map(str::to_ascii_lowercase)).unwrap_or_default();
        let d = &self.pages.domain;
        // above Forgust's host (a site would share its origin) or below it (a site
        // could set cookies for Forgust's host)
        if app_host == *d || app_host.ends_with(&format!(".{d}")) || d.ends_with(&format!(".{app_host}")) {
            anyhow::bail!(
                "pages.domain ({d}) must be neither Forgust's host ({app_host}), above it nor under it: sites run visitors' scripts and need their own origin"
            );
        }
        // the same registrable domain (a rough check: the last two labels) lets
        // sites set cookies Forgust's pages receive
        let last2 = |h: &str| h.rsplit('.').take(2).map(str::to_string).collect::<Vec<String>>();
        if last2(&app_host) == last2(d) {
            tracing::warn!(
                pages_domain = %d,
                host = %app_host,
                "pages.domain shares Forgust's registrable domain: sites can set cookies for it; prefer a domain of its own (as github.io for github.com)"
            );
        }
        Ok(())
    }

    /// The settings that can be a reference to the secret storage (`secretref:mount/path#field`)
    /// instead of the secret, by name.
    pub fn secrets_mut(&mut self) -> Vec<(String, &mut String)> {
        let mut out = vec![
            ("server.ssh_host_key".to_string(), &mut self.server.ssh_host_key),
            ("server.runner_ca".into(), &mut self.server.runner_ca),
            ("database.url".into(), &mut self.database.url),
            ("blobs.s3_access_key_id".into(), &mut self.blobs.s3_access_key_id),
            ("blobs.s3_secret_access_key".into(), &mut self.blobs.s3_secret_access_key),
            ("email.smtp_url".into(), &mut self.email.smtp_url),
            ("telemetry.metrics_token".into(), &mut self.telemetry.metrics_token),
            ("telemetry.sentry_dsn".into(), &mut self.telemetry.sentry_dsn),
        ];
        out.extend(self.renovate.github_com_token.as_mut().map(|t| ("renovate.github_com_token".into(), t)));
        out.extend(self.ai_review.api_key.as_mut().map(|t| ("ai_review.api_key".into(), t)));
        out.extend(self.ai_review.secret_options.iter_mut().map(|(k, v)| (format!("ai_review.secret_options.{k}"), v)));
        out.extend(self.oidc.iter_mut().map(|(k, p)| (format!("oidc.{k}.client_secret"), &mut p.client_secret)));
        out
    }

    /// What an instance others reach should not keep from the defaults: plain
    /// http, and the database password of the examples. Nothing for one on
    /// this machine (`localhost`).
    pub fn unsafe_defaults(&self) -> Vec<String> {
        if self.is_local() {
            return Vec::new();
        }
        let mut out = Vec::new();
        if self.server.external_url.starts_with("http://") {
            let mut off = vec!["sign-ins cross the network unencrypted", "no HSTS"];
            if !self.secure_cookies() {
                off.push("cookies are not Secure");
            }
            if crate::auth::webauthn::build(self).is_err() {
                off.push("passkeys are off");
            }
            out.push(format!(
                "server.external_url is plain http ({}): {}; serve it over https behind a reverse proxy",
                self.server.external_url,
                off.join(", ")
            ));
        }
        if url::Url::parse(&self.database.url).is_ok_and(|u| u.password() == Some("forgust")) {
            out.push("the database password is the examples' (forgust): set POSTGRES_PASSWORD before exposing the instance".into());
        }
        out
    }

    pub fn repos_dir(&self) -> PathBuf {
        self.storage.repos_dir.clone().unwrap_or_else(|| self.server.data_dir.join("repositories"))
    }

    pub fn code_index_dir(&self) -> PathBuf {
        self.code_search.index_dir.clone().unwrap_or_else(|| self.server.data_dir.join("code-index"))
    }

    /// Where the Smart View's working copies are made, on the data volume: a repository's may be
    /// larger than a `/tmp` in memory.
    pub fn smart_view_dir(&self) -> PathBuf {
        self.server.data_dir.join("smart-view")
    }

    /// Where backups made from the admin area go.
    pub fn backups_dir(&self) -> PathBuf {
        self.server.data_dir.join("backups")
    }

    pub fn blobs_dir(&self) -> PathBuf {
        self.blobs.local_dir.clone().unwrap_or_else(|| self.server.data_dir.join("blobs"))
    }

    pub fn has_role(&self, role: &str) -> bool {
        self.server.roles.iter().any(|r| r == role)
    }

    /// Clone URL over SSH: `ssh://git@host:port/path.git` (or scp-like on port 22).
    pub fn ssh_clone_url(&self, full_path: &str) -> String {
        let ext = &self.server.ssh_external;
        match ext.rsplit_once(':') {
            Some((host, port)) if port != "22" => format!("ssh://git@{host}:{port}/{full_path}.git"),
            Some((host, _)) => format!("git@{host}:{full_path}.git"),
            None => format!("git@{ext}:{full_path}.git"),
        }
    }

    pub fn http_clone_url(&self, full_path: &str) -> String {
        format!("{}/{full_path}.git", self.server.external_url)
    }

    /// Where runners reach `listen` over TLS (no trailing slash).
    pub fn runner_tls_url(&self) -> String {
        match self.server.runner_tls_url.trim_end_matches('/') {
            "" => match self.server.external_url.strip_prefix("http://") {
                // the port has to stay: https's default is another
                Some(rest) if url::Url::parse(&self.server.external_url).is_ok_and(|u| u.port().is_none()) => format!("https://{rest}:80"),
                Some(rest) => format!("https://{rest}"),
                None => self.server.external_url.clone(),
            },
            set => set.to_owned(),
        }
    }

    /// The URL a new runner is told to use, and whether its token names this
    /// server's authority: not when a proxy serves `external_url` over https,
    /// unless `runner_tls_url` is set. At this machine's URL a runner needs no
    /// TLS, but one in a container beside comes by another name, over TLS.
    pub fn runner_url(&self) -> (String, bool) {
        let proxied = self.server.external_url.starts_with("https://");
        match self.server.runner_tls_url.is_empty() && (proxied || self.is_local()) {
            true => (self.server.external_url.clone(), !proxied),
            false => (self.runner_tls_url(), true),
        }
    }

    /// Whether cookies only travel over https.
    /// An instance only this machine reaches: `external_url` on `localhost` or
    /// a loopback address.
    pub fn is_local(&self) -> bool {
        url::Url::parse(&self.server.external_url).is_ok_and(|u| crate::oauth::is_loopback(&u))
    }

    pub fn secure_cookies(&self) -> bool {
        self.security.cookie_secure || self.server.external_url.starts_with("https://")
    }

    /// `external_url` (no trailing slash: `load` trims it) followed by `path`.
    pub fn web_url(&self, path: &str) -> String {
        format!("{}/{}", self.server.external_url, path.trim_start_matches('/'))
    }

    /// A page of a project: `section` is `merge_requests/3`, `commit/<sha>`…
    pub fn project_page(&self, full_path: &str, section: &str) -> String {
        format!("{}/{full_path}/-/{section}", self.server.external_url)
    }

    pub fn mr_url(&self, full_path: &str, iid: i64) -> String {
        self.project_page(full_path, &format!("merge_requests/{iid}"))
    }

    pub fn issue_url(&self, full_path: &str, iid: i64) -> String {
        self.project_page(full_path, &format!("issues/{iid}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_of_no_meaning_is_refused() {
        let mut c = Config::default();
        assert!(c.check_limits().is_ok());
        c.limits.anonymous_heavy_reads_per_minute = 0;
        assert!(c.check_limits().unwrap_err().to_string().contains("limits.anonymous_heavy_reads_per_minute"));
    }

    #[test]
    fn runners_use_tls_whatever_serves_it() {
        let url = |external: &str, set: &str| {
            let mut c = Config::default();
            c.server.external_url = external.into();
            c.server.runner_tls_url = set.into();
            c.runner_url()
        };
        assert_eq!(url("https://forge.example", ""), ("https://forge.example".into(), false));
        assert_eq!(url("http://forge.example:8080", ""), ("https://forge.example:8080".into(), true));
        assert_eq!(url("http://forge.example", ""), ("https://forge.example:80".into(), true));
        assert_eq!(url("https://forge.example", "https://10.0.0.5:8080/"), ("https://10.0.0.5:8080".into(), true));
        assert_eq!(url("http://localhost:8080", ""), ("http://localhost:8080".into(), true));
    }

    #[test]
    fn pages_live_on_their_own_origin() {
        let with = |app: &str, pages: &str| {
            let mut c = Config::default();
            c.server.external_url = app.into();
            c.pages.domain = pages.into();
            c.check_pages().map(|_| (c.pages.domain.clone(), c.pages.url("acme/platform/shop")))
        };
        assert!(with("https://git.example.com", "example.com").is_err(), "a parent of Forgust's host");
        assert!(with("https://pages.example.com", "pages.example.com").is_err(), "Forgust's own host");
        assert!(with("https://git.example.com", "pages.git.example.com").is_err(), "under Forgust's host: cookie tossing");
        let (d, url) = with("https://git.example.com", ".Pages.Example.com.").unwrap();
        assert_eq!((d.as_str(), url.as_deref()), ("pages.example.com", Some("https://acme.pages.example.com/platform/shop/")));
        assert_eq!(with("https://git.example.com", "").unwrap().1, None, "off");
    }

    #[test]
    fn exposed_instances_are_told_about_unsafe_defaults() {
        let with = |url: &str, db: &str| {
            let mut c = Config::default();
            c.server.external_url = url.into();
            c.database.url = db.into();
            c.unsafe_defaults().len()
        };
        let default_db = "postgres://forgust:forgust@db:5432/forgust";
        let own_db = "postgres://forgust:s3cret@db:5432/forgust";
        assert_eq!(with("http://localhost:8080", default_db), 0, "on this machine");
        assert_eq!(with("http://127.0.0.1:8080", default_db), 0);
        assert_eq!(with("http://[::1]:8080", default_db), 0);
        assert_eq!(with("http://git.example.com", default_db), 2, "plain http and the default password");
        assert_eq!(with("https://git.example.com", default_db), 1, "the default password");
        assert_eq!(with("https://git.example.com", own_db), 0);
        assert_eq!(with("http://10.0.0.5:8080", own_db), 1, "plain http on a network");
        assert_eq!(with("git.example.com", default_db), 1, "no scheme: not taken for this machine");
    }
}
