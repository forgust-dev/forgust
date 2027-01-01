//! AI review of merge requests. Someone who can push asks for a review; Forgust
//! runs a pipeline of its own (source `ai_review`) on the instance's runners,
//! as a bot that is a Reporter of the project, whose job sends the changes to
//! the model endpoint the administrator set. The job runs the reviewer image
//! (`crates/forgust-reviewer`, released with the server under the same
//! version); the variables it gets and the report it leaves ([`report`]) are
//! the contract between the two.
//!
//! The job holds no credential of the forge beyond its job token (clone
//! only): it uploads a report, and the server checks every comment in it (the
//! merge request did not move, the line is in its diff, at most
//! `max_comments`, not posted already) before posting it as the bot. A
//! review is advice: the bot cannot approve or request changes.
//!
//! The same job answers the bot's AI commands (ADR-0032): `/review` (as the
//! button), `/describe` (a title and description, posted as a note and
//! applied by someone who may edit the merge request), `/labels` (labels of
//! the project's, put on by who applies them) and `/ask` (an answer in the
//! asker's thread). A project may have all but the last run by themselves
//! when a merge request is ready ([`on_ready`]). What a model wrote is written to the database
//! directly, as the bot: it never mentions or notifies anyone, and the
//! Forgust bot never reads it, so it runs no command.

pub use forgust_reviewer::report;

use std::collections::{BTreeMap, HashMap, HashSet};

use forgust_db::merge_requests::{self as mrdb, MergeRequest, MrDiff};
use forgust_db::projects::Project;
use forgust_db::users::User;
use forgust_storage::{DiffLineKind, DiffOptions};
use report::Report;
use serde_json::json;

use crate::auth::Principal;
use crate::auth::authz::{ProjectAction, require_project};
use crate::ci::variables::Var;
use crate::config::AiReviewConfig;
use crate::error::{ApiError, ApiResult};
use crate::events::Event;
use crate::services::chat::short;
use crate::services::stored_secrets::{self, Owner};
use crate::state::AppState;

pub const SOURCE: &str = "ai_review";

/// Held while a run starts: its pipeline, then its row.
const START_LOCK: &str = "ai-review-start";
/// The report kind (`artifacts:reports:ai_review`).
pub const REPORT: &str = "ai_review";

/// What an administrator set over the config file's `[ai_review]` (Admin >
/// AI review), saved whole: when there is none, the file's values hold. The
/// key and the secret options are stored apart, encrypted.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Overrides {
    pub enabled: bool,
    pub provider: String,
    pub base_url: String,
    pub model: String,
    /// Only one set on purpose: without it, the config file's, by default the
    /// reviewer released with this server, which moves with each upgrade.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    pub tags: Vec<String>,
    pub max_concurrent: u32,
    pub timeout_secs: u64,
    pub max_comments: u32,
    pub options: BTreeMap<String, String>,
    pub ca_pem: Option<String>,
}

/// The settings in effect: the administrator's, over the config file's field
/// by field (a field the saved settings do not have, one added since they
/// were saved, keeps the file's value). `api_key` and `secret_options` are
/// the config file's only: those set in the admin area are decrypted where a
/// job needs them ([`secrets`]).
pub async fn config(state: &AppState) -> anyhow::Result<AiReviewConfig> {
    Ok(config_of(state, forgust_db::ai_review::instance(&state.db).await?.overrides))
}

/// [`config`], with the saved settings already read.
pub fn config_of(state: &AppState, saved: serde_json::Value) -> AiReviewConfig {
    let file = &state.cfg.ai_review;
    over(file, saved).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "the AI review settings saved in the admin area do not read: the config file's hold");
        file.clone()
    })
}

/// `saved` (an [`Overrides`], or `{}`) over `file`; the key and the secret
/// options stay the file's.
fn over(file: &AiReviewConfig, saved: serde_json::Value) -> anyhow::Result<AiReviewConfig> {
    let serde_json::Value::Object(saved) = saved else { anyhow::bail!("not an object") };
    let serde_json::Value::Object(mut merged) = serde_json::to_value(file)? else { unreachable!("a struct") };
    for (k, v) in saved {
        if !matches!(k.as_str(), "api_key" | "secret_options") {
            merged.insert(k, v);
        }
    }
    Ok(serde_json::from_value(merged.into())?)
}

/// The settings in effect when AI review can run on this instance.
async fn usable_config(state: &AppState) -> ApiResult<AiReviewConfig> {
    let cfg = config(state).await.map_err(ApiError::Internal)?;
    if !usable(&cfg) {
        return Err(ApiError::conflict("AI review is turned off on this instance"));
    }
    Ok(cfg)
}

/// The secrets in effect: (the endpoint's key, the secret options), each the
/// admin area's when set there, else the config file's.
pub async fn secrets(state: &AppState) -> anyhow::Result<(Option<String>, BTreeMap<String, String>)> {
    let i = forgust_db::ai_review::instance(&state.db).await?;
    let options = match &i.secret_options_enc {
        Some(sealed) => {
            let stored: BTreeMap<String, String> = state.secrets.decrypt_json(sealed)?;
            let read =
                stored.into_iter().map(|(k, v)| async move { anyhow::Ok((k, stored_secrets::resolve(state, Owner::Instance, v).await?)) });
            futures::future::try_join_all(read).await?.into_iter().collect()
        }
        None => state.cfg.ai_review.secret_options.clone(),
    };
    Ok((key_of(state, &i).await?, options))
}

/// The endpoint's key in effect, as [`secrets`] has it, without decrypting the options.
pub async fn api_key(state: &AppState) -> anyhow::Result<Option<String>> {
    key_of(state, &forgust_db::ai_review::instance(&state.db).await?).await
}

async fn key_of(state: &AppState, i: &forgust_db::ai_review::Instance) -> anyhow::Result<Option<String>> {
    let key = match &i.api_key_enc {
        Some(sealed) => Some(stored_secrets::open(state, Owner::Instance, sealed).await?),
        None => state.cfg.ai_review.api_key.clone(),
    };
    Ok(key.filter(|k| !k.is_empty()))
}

/// The models `base_url` offers (`GET {base_url}/models`, OpenAI's list,
/// which Ollama, vLLM, llama.cpp and LiteLLM answer too), asked from the
/// server with `api_key`: whether the endpoint and the key work, before a
/// review finds out. The error says what went wrong, for the administrator.
pub async fn list_models(base_url: &str, api_key: Option<&str>, ca_pem: Option<&str>) -> Result<Vec<String>, String> {
    #[derive(serde::Deserialize)]
    struct List {
        data: Vec<Model>,
    }
    #[derive(serde::Deserialize)]
    struct Model {
        id: String,
    }
    // a list of models is a few KB
    const MAX_BYTES: usize = 1 << 20;

    let base = base_url.trim_end_matches('/');
    let mut b = crate::tls::http_client()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(15))
        .user_agent(concat!("Forgust/", env!("CARGO_PKG_VERSION")));
    if let Some(pem) = ca_pem.map(str::trim).filter(|p| !p.is_empty()) {
        let certs =
            reqwest::Certificate::from_pem_bundle(pem.as_bytes()).map_err(|e| format!("the certificate authority is not PEM: {e}"))?;
        b = b.tls_certs_merge(certs);
    }
    let client = b.build().map_err(|e| e.to_string())?;
    let mut req = client.get(format!("{base}/models"));
    if let Some(k) = api_key {
        req = req.bearer_auth(k);
    }
    // `:#`: reqwest's own message hides the cause (refused, DNS, TLS...)
    let res = req.send().await.map_err(|e| format!("could not reach {base}: {:#}", anyhow::Error::from(e)))?;
    let status = res.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(format!("the endpoint refused the key ({status})"));
    }
    let not_base = || format!("is {base} the API's base (often ending in /v1)?");
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(format!("{base}/models is not found: {}", not_base()));
    }
    let body = crate::services::webhooks::read_capped(res, MAX_BYTES).await.map_err(|e| format!("reading the answer: {e}"))?;
    if !status.is_success() {
        let text: String = String::from_utf8_lossy(&body).chars().take(300).collect();
        return Err(format!("the endpoint answered {status}: {text}"));
    }
    let list: List = serde_json::from_slice(&body).map_err(|_| format!("{base}/models did not answer a list of models: {}", not_base()))?;
    let mut models: Vec<String> = list.data.into_iter().map(|m| m.id).collect();
    models.sort();
    models.dedup();
    Ok(models)
}

/// What Forgust gives a review job itself: an option may not take its name.
pub const RESERVED_OPTIONS: &[&str] = &["PROVIDER", "BASE_URL", "MODEL", "API_KEY", "CA_FILE", "MAX_COMMENTS"];

/// An option's name: `A-Z`, `0-9` and `_`, not starting with a digit, not one Forgust sets.
pub fn option_name_ok(k: &str) -> bool {
    !k.is_empty()
        && k.len() <= 64
        && !k.starts_with(|c: char| c.is_ascii_digit())
        && k.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && !RESERVED_OPTIONS.contains(&k)
}

/// The user type of the projects' AI review bots.
pub const BOT_TYPE: &str = "ai_review_bot";

/// `user` when it is `project`'s own AI review bot and AI review is on there:
/// who a review job runs as, and posts as.
pub fn own_bot<'a>(user: Option<&'a User>, settings: Option<&forgust_db::ai_review::Settings>) -> Option<&'a User> {
    let s = settings.filter(|s| s.enabled)?;
    user.filter(|u| u.user_type == BOT_TYPE && s.bot_user_id == Some(u.id))
}

/// AI review is set up on the instance and on in the project: its
/// commands are offered and run.
pub async fn is_on(state: &AppState, project_id: i64) -> anyhow::Result<bool> {
    if !forgust_db::ai_review::get(&state.db, project_id).await?.is_some_and(|s| s.enabled) {
        return Ok(false);
    }
    Ok(usable(&config(state).await?))
}

/// On, and set up enough to run.
pub fn usable(c: &AiReviewConfig) -> bool {
    c.enabled && !c.base_url.trim().is_empty() && !c.model.trim().is_empty()
}

/// Where the code goes: the endpoint's host, to show people.
pub fn endpoint_host(c: &AiReviewConfig) -> Option<String> {
    url::Url::parse(c.base_url.trim()).ok().and_then(|u| {
        u.host_str().map(|h| match u.port() {
            Some(p) => format!("{h}:{p}"),
            None => h.to_string(),
        })
    })
}

pub fn bot_username(project_id: i64) -> String {
    format!("ai-review-bot-{project_id}")
}

async fn ensure_bot(state: &AppState, project: &Project, known: Option<i64>) -> ApiResult<User> {
    let kind = super::renovate::ProjectBot {
        username: bot_username(project.id),
        name: "AI assistant",
        user_type: BOT_TYPE,
        level: forgust_db::access::REPORTER,
    };
    super::renovate::ensure_project_bot(state, project, &kind, known).await
}

/// The commands a project may have run by themselves, in the order they run.
pub const AUTO: [report::Command; 3] = [report::Command::Describe, report::Command::Labels, report::Command::Review];

/// What the AI does by itself with a suggestion (a description, labels).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Auto {
    Off,
    /// In a comment: a person applies it.
    Suggest,
    /// Applied without a person.
    Apply,
}

impl Auto {
    fn as_str(self) -> &'static str {
        match self {
            Auto::Off => "off",
            Auto::Suggest => "suggest",
            Auto::Apply => "apply",
        }
    }

    /// As stored (the column takes no other value).
    pub fn stored(s: &str) -> Self {
        match s {
            "suggest" => Auto::Suggest,
            "apply" => Auto::Apply,
            _ => Auto::Off,
        }
    }
}

/// A change of a project's settings; None keeps them as they are.
#[derive(Debug, Clone, Copy, Default)]
pub struct Change {
    pub enabled: Option<bool>,
    pub describe: Option<Auto>,
    pub labels: Option<Auto>,
    pub review: Option<bool>,
}

/// Whether the project has `command` run by itself.
fn by_itself(s: &forgust_db::ai_review::Settings, command: report::Command) -> bool {
    match command {
        report::Command::Describe => s.auto_describe != Auto::Off.as_str(),
        report::Command::Labels => s.auto_labels != Auto::Off.as_str(),
        report::Command::Review => s.auto_review,
        report::Command::Ask => false,
    }
}

/// Turn AI review on for a project (its bot joins as a Reporter) or off
/// (reviews going on stop), and choose what it does by itself when a merge
/// request is ready.
pub async fn configure(state: &AppState, principal: &Principal, project: &Project, change: Change) -> ApiResult<()> {
    require_project(state, principal, ProjectAction::Admin, project).await?;
    crate::auth::authz::writable(project)?;
    let user = principal.direct_user().ok_or(ApiError::Unauthorized)?;
    let before = forgust_db::ai_review::get(&state.db, project.id).await?;
    let was_on = before.as_ref().is_some_and(|s| s.enabled);
    match change.enabled {
        Some(true) => {
            usable_config(state).await?;
            let bot = ensure_bot(state, project, before.as_ref().and_then(|s| s.bot_user_id)).await?;
            forgust_db::ai_review::set(&state.db, project.id, true, Some(bot.id), Some(user.id)).await?;
        }
        Some(false) => {
            for pl in forgust_db::ai_review::active_pipelines(&state.db, project.id).await? {
                crate::ci::pipeline::cancel(state, pl).await.map_err(ApiError::Internal)?;
            }
            forgust_db::ai_review::set(&state.db, project.id, false, None, None).await?;
        }
        None => {}
    }
    if let Some(on) = change.enabled.filter(|on| *on != was_on) {
        let action = if on { "ai_review_enabled" } else { "ai_review_disabled" };
        super::audit(state, principal, action, Some(("project", project.id)), json!({}), None).await;
    }
    if change.describe.is_some() || change.labels.is_some() || change.review.is_some() {
        let (describe, labels) = (change.describe.map(Auto::as_str), change.labels.map(Auto::as_str));
        let now = forgust_db::ai_review::set_auto(&state.db, project.id, describe, labels, change.review).await?;
        let was = before.map_or(("off".into(), "off".into(), false), |s| (s.auto_describe, s.auto_labels, s.auto_review));
        let now = (now.auto_describe, now.auto_labels, now.auto_review);
        if now != was {
            let details = json!({ "describe": now.0, "labels": now.1, "review": now.2 });
            super::audit(state, principal, "ai_review_auto_changed", Some(("project", project.id)), details, None).await;
        }
    }
    Ok(())
}

/// The workflow: the reviewer image running `forgust-review` on a full
/// clone (the base of an incremental review can be any older commit). Its
/// report is kept whatever happened: it says why a review failed.
fn job_config(cfg: &AiReviewConfig, base: &str, head: &str, target: &str) -> String {
    let extra = json!({
        "checkout": { "depth": 0 },
        "env": {
            "FORGUST_REVIEW_BASE_SHA": base,
            "FORGUST_REVIEW_HEAD_SHA": head,
            "FORGUST_REVIEW_TARGET_SHA": target,
        },
        "artifacts": { "when": "always", "expire-in": "7 days", "reports": { REPORT: report::FILE } },
    });
    let job = super::builtin::workflow_job(&cfg.image, &cfg.tags, cfg.timeout_secs, "forgust-review", extra);
    super::builtin::workflow("AI review", json!({ "ai_review": job }))
}

/// What the job is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask<'a> {
    Review,
    Describe,
    /// A question (its answer goes in the asking comment's thread).
    Question(&'a str),
    Labels,
}

/// What asked for a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum From {
    /// A command in a comment.
    Comment(AskedIn),
    /// The API.
    Request,
    /// Nobody: the project's setting.
    Setting,
}

/// The comment a command was written in: the AI marks it 👀 while at work,
/// and answers there, or says there why it could not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AskedIn {
    pub note_id: i64,
    pub internal: bool,
}

impl Ask<'_> {
    pub fn command(&self) -> report::Command {
        match self {
            Ask::Review => report::Command::Review,
            Ask::Describe => report::Command::Describe,
            Ask::Question(_) => report::Command::Ask,
            Ask::Labels => report::Command::Labels,
        }
    }
}

/// The longest question asked.
pub const MAX_QUESTION_CHARS: usize = 2000;

/// Ask the job for `ask` on a merge request's latest version. A review is
/// of what changed since the last posted review when that is still in its
/// history, else of all of it (a version reviewed already is reviewed whole
/// again); a description or an answer, of all of it. Returns the pipeline's id.
pub async fn request(
    state: &AppState,
    principal: &Principal,
    project: &Project,
    mr: &MergeRequest,
    ask: Ask<'_>,
    from: From,
) -> ApiResult<i64> {
    match start(state, principal, project, mr, ask, from).await? {
        Start::Started(id) => Ok(id),
        Start::Busy(why) => Err(ApiError::conflict(why)),
    }
}

/// What came of asking for a run that may be had.
enum Start {
    /// Its pipeline.
    Started(i64),
    /// No place for it now.
    Busy(&'static str),
}

/// [`request`], telling a run that has to wait from one refused.
async fn start(
    state: &AppState,
    principal: &Principal,
    project: &Project,
    mr: &MergeRequest,
    ask: Ask<'_>,
    from: From,
) -> ApiResult<Start> {
    let asked_in = match from {
        From::Comment(a) => Some(a),
        From::Request | From::Setting => None,
    };
    require_project(state, principal, ProjectAction::Push, project).await?;
    crate::auth::authz::writable(project)?;
    let user = principal.direct_user().ok_or(ApiError::Unauthorized)?;
    let cfg = usable_config(state).await?;
    let Some(settings) = forgust_db::ai_review::get(&state.db, project.id).await?.filter(|s| s.enabled) else {
        return Err(ApiError::conflict("AI review is off for this project"));
    };
    if mr.state != "opened" {
        return Err(ApiError::conflict("only an open merge request is reviewed"));
    }
    if let Ask::Question(text) = ask {
        if text.trim().is_empty() {
            return Err(ApiError::bad("what is the question?"));
        }
        if text.chars().count() > MAX_QUESTION_CHARS {
            return Err(ApiError::bad(format!("a question is at most {MAX_QUESTION_CHARS} characters")));
        }
    }
    if ask == Ask::Labels && label_choices(state, project.id).await?.is_empty() {
        return Err(ApiError::bad("the project has no labels to choose from"));
    }
    let latest = mrdb::latest_diff(&state.db, mr.id).await?.ok_or_else(|| ApiError::conflict("the merge request has no changes yet"))?;
    // asked again on a reviewed version (another model, another try): all of
    // it again; what was posted already is not posted twice
    let last_review = match ask {
        Ask::Review => forgust_db::ai_review::last_posted_head(&state.db, mr.id).await?,
        _ => None,
    };
    let base = match last_review {
        Some(prev)
            if prev != latest.head_sha
                && prev != latest.base_sha
                && state.storage.is_ancestor(project.id, &prev, &latest.head_sha).await.unwrap_or(false)
                // a merge (of the target branch, typically) brings in changes
                // that are not the merge request's: review all of it then
                && state.storage.rev_list(project.id, &prev, &latest.head_sha, true).await.is_ok_and(|m| m.is_empty()) =>
        {
            prev
        }
        _ => latest.base_sha.clone(),
    };
    let bot = ensure_bot(state, project, settings.bot_user_id).await?;
    if settings.bot_user_id != Some(bot.id) {
        // the bot was removed and made again: the job runs, and posts, as this
        // one (its id only: whether AI review is on is the project's to say)
        forgust_db::ai_review::set_bot(&state.db, project.id, bot.id).await?;
    }
    // requests at once (two clicks, two merge requests): one review per
    // merge request, and no more than max_concurrent on the instance
    let mut lock = state.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))").bind(START_LOCK).execute(&mut *lock).await?;
    let (this_mr, all) = forgust_db::ai_review::active_counts(&mut *lock, mr.id).await?;
    if this_mr > 0 {
        return Ok(Start::Busy("the AI is already at work on this merge request: try again once it is done"));
    }
    if all >= cfg.max_concurrent as i64 {
        return Ok(Start::Busy("the instance is reviewing as many merge requests as it may: try again in a few minutes"));
    }
    let created = crate::ci::pipeline::create(
        state,
        crate::ci::pipeline::Trigger {
            merge_request_id: Some(mr.id),
            config: Some(job_config(&cfg, &base, &latest.head_sha, &latest.base_sha)),
            ..crate::ci::pipeline::Trigger::new(project.id, &mr.source_branch, &latest.head_sha, SOURCE, Some(bot.id))
        },
    )
    .await
    .map_err(ApiError::Internal)?;
    let id = created.id().ok_or_else(|| ApiError::Internal(anyhow::anyhow!("the review pipeline was not created")))?;
    let question = match ask {
        Ask::Question(text) => Some(text.trim()),
        _ => None,
    };
    let asked = forgust_db::ai_review::Asked {
        command: ask.command().name(),
        question,
        note_id: asked_in.map(|a| a.note_id),
        internal: asked_in.is_some_and(|a| a.internal),
        automatic: from == From::Setting,
    };
    // under the lock: a runner that takes the job first waits for it (`job_variables`)
    forgust_db::ai_review::insert_run(&mut *lock, id, mr.id, &base, &latest.head_sha, user.id, asked).await?;
    // it runs now: not once more by itself
    forgust_db::ai_review::dequeue(&mut *lock, mr.id, ask.command().name()).await?;
    if let Some(a) = asked_in {
        forgust_db::awards::add(&mut *lock, bot.id, AT_WORK, forgust_db::awards::Target::Note(a.note_id)).await?;
    }
    lock.commit().await?;
    super::audit(
        state,
        principal,
        "ai_review_requested",
        Some(("project", project.id)),
        json!({ "merge_request": mr.iid, "pipeline_id": id, "command": ask.command().name(), "automatic": from == From::Setting }),
        None,
    )
    .await;
    state.events.publish(Event::MergeRequest { project_id: project.id, iid: mr.iid });
    Ok(Start::Started(id))
}

/// The labels the AI may choose from, at most this many.
const MAX_LABEL_CHOICES: usize = 200;

/// The project's labels, for the AI to choose from: not those that ask for a
/// backport, which would be made in the name of who applies them.
async fn label_choices(state: &AppState, project_id: i64) -> forgust_db::Result<Vec<report::LabelChoice>> {
    let labels = forgust_db::issues::label_choices(&state.db, project_id).await?;
    Ok(labels
        .into_iter()
        .filter(|(name, _)| !name.starts_with(super::bot::backports::LABEL))
        .take(MAX_LABEL_CHOICES)
        .map(|(name, description)| report::LabelChoice { name, description: clip(&description, 200) })
        .collect())
}

/// A merge request was opened ready, or made ready, by `user`: what the
/// project has the AI do then is queued, and started as places allow. What a
/// bot of Forgust's opened is left alone. The merge request goes on whatever
/// happens here: a failure is logged.
pub async fn on_ready(state: &AppState, project: &Project, mr: &MergeRequest, user: &User) {
    if user.is_builtin_bot() {
        return;
    }
    let queue = async {
        let Some(s) = forgust_db::ai_review::get(&state.db, project.id).await?.filter(|s| s.enabled) else { return anyhow::Ok(()) };
        let commands: Vec<String> = AUTO.iter().filter(|c| by_itself(&s, **c)).map(|c| c.name().to_string()).collect();
        if commands.is_empty() {
            return Ok(());
        }
        let mut tx = state.db.begin().await?;
        if forgust_db::ai_review::enqueue(&mut *tx, mr.id, &commands, user.id).await? > 0 {
            state.jobs.enqueue(&mut tx, crate::jobs::StartAiReviews {}.request()).await?;
        }
        tx.commit().await?;
        Ok(())
    };
    if let Err(e) = queue.await {
        tracing::warn!(project_id = project.id, iid = mr.iid, error = %e, "the AI was not asked about a ready merge request");
    }
}

/// Start what is queued, as far as the instance's limit allows: when a merge
/// request is ready, when a run ends, and every minute.
pub async fn start_queued(state: &AppState) -> anyhow::Result<()> {
    if !forgust_db::ai_review::any_queued(&state.db).await? {
        return Ok(());
    }
    forgust_db::ai_review::prune_queue(&state.db).await?;
    let cfg = config(state).await?;
    if !usable(&cfg) {
        return Ok(());
    }
    let places = i64::from(cfg.max_concurrent) - forgust_db::ai_review::active(&state.db).await?;
    if places <= 0 {
        return Ok(());
    }
    for q in forgust_db::ai_review::next_queued(&state.db, &AUTO.map(|c| c.name()), places).await? {
        let ask = match report::Command::from_name(&q.command) {
            Some(report::Command::Describe) => Ask::Describe,
            Some(report::Command::Labels) => Ask::Labels,
            _ => Ask::Review,
        };
        let Some(mr) = mrdb::find_by_id(&state.db, q.merge_request_id).await? else { continue };
        let Some(project) = forgust_db::projects::find(&state.db, mr.project_id).await? else { continue };
        let started = match forgust_db::users::find(&state.db, q.user_id).await?.filter(|u| u.is_active()) {
            // in their name, with their membership's rights
            Some(user) => start(state, &Principal::member(user), &project, &mr, ask, From::Setting).await,
            None => Err(ApiError::Unauthorized),
        };
        match started {
            Ok(Start::Started(_)) => {}
            // no place after all, or asked by hand meanwhile: later
            Ok(Start::Busy(why)) => tracing::debug!(mr = mr.id, command = q.command, why, "AI run waits"),
            Err(ApiError::Internal(e)) => {
                tracing::warn!(mr = mr.id, command = q.command, error = %e, "AI run not started");
                forgust_db::ai_review::postpone(&state.db, q.merge_request_id, &q.command).await?;
            }
            // refused (no labels, blocked, no longer a member who can push): never
            Err(e) => {
                tracing::debug!(mr = mr.id, command = q.command, error = ?e, "AI run not to start");
                forgust_db::ai_review::dequeue(&state.db, q.merge_request_id, &q.command).await?;
            }
        }
    }
    Ok(())
}

/// A review's pipeline ended, however it did: its place is for what waits.
pub async fn on_pipeline_finished(state: &AppState, pipeline: &forgust_db::ci::Pipeline, status: &str) {
    if pipeline.source == SOURCE && crate::ci::pipeline::is_complete(status) {
        start_next(state).await;
    }
}

/// Have what waits started, if anything does.
async fn start_next(state: &AppState) {
    let queued = async {
        if forgust_db::ai_review::any_queued(&state.db).await? {
            let mut conn = state.db.acquire().await?;
            state.jobs.enqueue(&mut conn, crate::jobs::StartAiReviews {}.request()).await?;
        }
        anyhow::Ok(())
    };
    if let Err(e) = queued.await {
        // the sweep starts it within a minute
        tracing::warn!(error = %e, "queued AI runs not started yet");
    }
}

/// The job's variables, given when a runner takes it: what it is asked,
/// where the model is, and its key (masked). Nothing from the project's,
/// groups' or instance's CI variables, and no token of the forge.
pub async fn job_variables(state: &AppState, project: &Project, pipeline_id: i64, user: Option<&User>) -> anyhow::Result<Vec<Var>> {
    let settings = forgust_db::ai_review::get(&state.db, project.id).await?;
    anyhow::ensure!(
        own_bot(user, settings.as_ref()).is_some(),
        "an AI review job not run by the project's AI review bot, or AI review is off"
    );
    let cfg = config(state).await?;
    anyhow::ensure!(usable(&cfg), "AI review is turned off on this instance");
    let public = |k: &str, v: String| Var::new(k, v);
    // a runner can take the job before `request` has written its run: the
    // lock waits for that
    let mut tx = state.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))").bind(START_LOCK).execute(&mut *tx).await?;
    let run = forgust_db::ai_review::run(&mut *tx, pipeline_id).await?;
    tx.commit().await?;
    let run = run.ok_or_else(|| anyhow::anyhow!("no AI review run for this pipeline"))?;
    let mut v = vec![public("FORGUST_AI_COMMAND", run.command.clone())];
    if let Some(q) = run.question {
        v.push(public("FORGUST_AI_QUESTION", q));
    }
    if run.command == report::Command::Labels.name() {
        let choices = label_choices(state, project.id).await?;
        v.push(public("FORGUST_AI_LABELS", serde_json::to_string(&choices)?));
    }
    v.extend([
        public("AI_REVIEW_PROVIDER", cfg.provider.as_str().into()),
        public("AI_REVIEW_BASE_URL", cfg.base_url.trim().into()),
        public("AI_REVIEW_MODEL", cfg.model.trim().into()),
        public("AI_REVIEW_MAX_COMMENTS", cfg.max_comments.to_string()),
    ]);
    // the reviewer's options: passed on, not read; never over what is set above
    let (key, secret_options) = secrets(state).await?;
    for (k, value) in cfg.options.iter().filter(|(k, _)| option_name_ok(k)) {
        v.push(public(&format!("AI_REVIEW_{k}"), value.clone()));
    }
    for (k, value) in secret_options.into_iter().filter(|(k, _)| option_name_ok(k)) {
        v.push(Var { masked: true, ..Var::new(&format!("AI_REVIEW_{k}"), value) });
    }
    if let Some(k) = key {
        v.push(Var { masked: true, ..Var::new("AI_REVIEW_API_KEY", k) });
    }
    if let Some(pem) = cfg.ca_pem.filter(|p| !p.trim().is_empty()) {
        v.push(Var { file: true, ..Var::new("AI_REVIEW_CA_FILE", pem) });
    }
    Ok(v)
}

/// Every minute: cancel reviews no runner took, and mark failed those whose
/// pipeline ended without a report read.
pub async fn sweep(state: &AppState) -> anyhow::Result<()> {
    let cfg = config(state).await?;
    // asked for by someone waiting, and holding a slot: an hour to be taken
    for id in forgust_db::ai_review::stale(&state.db, cfg.timeout_secs as f64 + 3_600.0).await? {
        tracing::warn!(pipeline = id, "AI review never finished; canceled (no runner with the configured tags?)");
        crate::ci::pipeline::cancel(state, id).await?;
    }
    for (id, mr_id, status) in forgust_db::ai_review::ended_pending(&state.db).await? {
        let why = format!("the review job ended ({status}) without a report");
        settle(state, id, mr_id, None, "failed", Some(&why)).await?;
    }
    start_queued(state).await
}

/// The reaction the AI puts on the comment that asked, while at work.
const AT_WORK: &str = "eyes";

/// Record how a run ended without posting ([`forgust_db::ai_review::finish`]),
/// say why in the asking comment's thread, and tell the merge request's
/// viewers.
async fn settle(
    state: &AppState,
    pipeline_id: i64,
    mr_id: i64,
    build: Option<i64>,
    outcome: &str,
    why: Option<&str>,
) -> anyhow::Result<()> {
    if forgust_db::ai_review::finish(&state.db, pipeline_id, build, outcome, why).await?
        && let Some(mr) = mrdb::find_by_id(&state.db, mr_id).await?
    {
        // what it says is extra: the run is recorded either way
        if let Err(e) = say_why(state, pipeline_id, &mr, outcome).await {
            tracing::warn!(pipeline = pipeline_id, error = %e, "AI run ended; why not said in its thread");
        }
        state.events.publish(Event::MergeRequest { project_id: mr.project_id, iid: mr.iid });
    }
    Ok(())
}

/// The AI's 👀 comes off the comment that asked.
async fn done(state: &AppState, run: &forgust_db::ai_review::Run, bot_id: i64) -> anyhow::Result<()> {
    if let Some(note) = run.note_id {
        forgust_db::awards::remove(&state.db, bot_id, AT_WORK, forgust_db::awards::Target::Note(note)).await?;
    }
    Ok(())
}

/// A run that posted nothing: the 👀 off, and that it failed (its job says
/// why) or came too late, in the asking comment's thread (on the merge
/// request when asked from elsewhere). Nothing for a merge request no longer
/// open, or when nobody asked: the pipeline says it.
async fn say_why(state: &AppState, pipeline_id: i64, mr: &MergeRequest, outcome: &str) -> anyhow::Result<()> {
    let Some(run) = forgust_db::ai_review::run(&state.db, pipeline_id).await? else { return Ok(()) };
    let Some(pipeline) = forgust_db::ci::pipeline(&state.db, pipeline_id).await? else { return Ok(()) };
    let bot = match pipeline.user_id {
        Some(id) => forgust_db::users::find(&state.db, id).await?,
        None => None,
    };
    let Some(bot) = bot else { return Ok(()) };
    done(state, &run, bot.id).await?;
    let Some(project) = forgust_db::projects::find(&state.db, mr.project_id).await? else { return Ok(()) };
    if mr.state != "opened" || project.archived() {
        return Ok(());
    }
    let command = format!("`/{}`", run.command);
    let body = match outcome {
        // not the error itself: everyone who reads the merge request reads
        // this, and an error can name the endpoint's internal host
        "failed" => {
            let base = state.cfg.server.external_url.trim_end_matches('/');
            let job = format!("{base}/{}/-/pipelines/{}", project.full_path, pipeline.iid);
            format!("{command} failed: [its job]({job}) says why. Ask again once that is fixed.")
        }
        "outdated" => format!("{command}: the merge request changed while the AI was at work, so nothing was posted. Ask again."),
        _ => return Ok(()),
    };
    Posting { state, project: &project, mr, bot: &bot }.reply(&run, body).await
}

/// Read a finished review job's report and post what holds up.
pub async fn ingest(state: &AppState, build_id: i64) -> anyhow::Result<()> {
    let Some(b) = forgust_db::ci::build(&state.db, build_id).await? else { return Ok(()) };
    let Some(pl) = forgust_db::ci::pipeline(&state.db, b.pipeline_id).await? else { return Ok(()) };
    if pl.source != SOURCE {
        return Ok(());
    }
    let Some(run) = forgust_db::ai_review::run(&state.db, pl.id).await? else { return Ok(()) };
    let fail = |why: String| async move { settle(state, pl.id, run.merge_request_id, Some(b.id), "failed", Some(&why)).await };
    let Some(art) = forgust_db::ci::artifacts_of_build(&state.db, b.id).await?.into_iter().find(|a| a.file_type == REPORT) else {
        return fail("the review job uploaded no report".into()).await;
    };
    let rep: Report = match crate::ci::reports::read(state, &art.blob_key, &art.file_format, report::MAX_BYTES)
        .await
        .and_then(|d| serde_json::from_slice(&d).map_err(Into::into))
    {
        Ok(r) => r,
        Err(e) => return fail(format!("the review's report is unreadable: {e}")).await,
    };
    if let Some(e) = &rep.error {
        return fail(clip(e, 500)).await;
    }
    if rep.version != report::VERSION || rep.head_sha != run.head_sha || rep.base_sha != run.base_sha {
        return fail("the report is not of this review".into()).await;
    }
    let Some(command) = report::Command::from_name(&run.command) else { return fail(format!("unknown command `{}`", run.command)).await };
    let Some(mr) = mrdb::find_by_id(&state.db, run.merge_request_id).await? else { return Ok(()) };
    let Some(project) = forgust_db::projects::find(&state.db, mr.project_id).await? else { return Ok(()) };
    let open = mr.state == "opened" && !project.archived();
    let current = mrdb::latest_diff(&state.db, mr.id).await?.filter(|d| d.head_sha == run.head_sha);
    // an answer still answers once the merge request moved on (it says of
    // which version); a review or a description of an older one does not
    let latest = match current {
        Some(d) if open => Some(d),
        _ if open && command == report::Command::Ask => None,
        _ => {
            // pushed to right after it was opened: again, on what it is now
            // (not for a retried job, whose run said its say already)
            let again = open && run.automatic && run.state == "pending";
            if again {
                forgust_db::ai_review::requeue(&state.db, &run).await?;
            }
            settle(state, pl.id, mr.id, Some(b.id), "outdated", None).await?;
            if again {
                start_next(state).await;
            }
            return Ok(());
        }
    };
    let user = match pl.user_id {
        Some(id) => forgust_db::users::find(&state.db, id).await?,
        None => None,
    };
    let settings = forgust_db::ai_review::get(&state.db, project.id).await?;
    let Some(bot) = own_bot(user.as_ref(), settings.as_ref()) else {
        return fail("AI review was turned off for this project, or the job did not run as its bot".into()).await;
    };
    let content = match content(command, &rep) {
        Ok(c) => c,
        Err(why) => return fail(why.into()).await,
    };
    let cfg = config(state).await?;
    // applied without a person: once per merge request, by a model that read
    // all there was to (else it is left to a person, who reads how much it did)
    let apply = run.automatic
        && rep.left_out == 0
        && !rep.trimmed
        && settings.as_ref().is_some_and(|s| match command {
            report::Command::Describe => s.auto_describe == Auto::Apply.as_str(),
            report::Command::Labels => s.auto_labels == Auto::Apply.as_str(),
            _ => false,
        })
        && !forgust_db::ai_review::applied_by_itself(&state.db, mr.id, &run.command).await?;
    let incomplete = (rep.failed > 0).then(|| format!("{} not read: a request to the model failed", plural(rep.failed as usize, "file")));
    // claimed before posting: reading this report again posts nothing twice
    // (a retried job is another report: what it repeats is not posted again)
    if !forgust_db::ai_review::finish(&state.db, pl.id, Some(b.id), "posted", incomplete.as_deref()).await? {
        return Ok(());
    }
    let to = Posting { state, project: &project, mr: &mr, bot };
    let posted = match (content, &latest) {
        // nobody asked, and it was applied: a retried job has nothing to add
        _ if run.automatic && run.applied_at.is_some() => Ok(()),
        (Content::Review, Some(latest)) => post(&to, latest, &run, &rep, cfg.max_comments as usize).await,
        (Content::Description { title, body }, _) => to.description(&run, &rep, &title, &body, apply).await,
        (Content::Answer(answer), _) => to.answer(&run, &rep, &answer).await,
        (Content::Labels(labels), _) => to.labels(&run, &rep, &labels, apply).await,
        (Content::Review, None) => Err(anyhow::anyhow!("a review of an older version")),
    };
    match posted {
        Ok(()) => {
            if let Err(e) = done(state, &run, bot.id).await {
                tracing::warn!(pipeline = pl.id, error = %e, "AI run posted; its 👀 not taken off");
            }
            state.events.publish(Event::MergeRequest { project_id: project.id, iid: mr.iid });
            Ok(())
        }
        Err(e) => {
            // the task is tried again: let it claim the run again (what was
            // posted already is not posted twice)
            forgust_db::ai_review::unclaim(&state.db, pl.id, b.id).await?;
            Err(e)
        }
    }
}

/// The model's name, as code.
fn model_of(model: &str) -> String {
    format!("`{}`", clip(model, 80).replace('`', ""))
}

/// Files a review names as not reviewed, at most.
const MAX_SKIPPED: usize = 200;

/// How much of the changes the model read, when not all: " Read 6 of 430 files."
fn read_of(rep: &Report) -> String {
    let without = if rep.trimmed { ", without the parts that only delete lines" } else { "" };
    match rep.read {
        Some(n) if rep.trimmed || !rep.skipped.is_empty() => {
            format!(" Read {n} of {}{without}.", plural(n as usize + rep.skipped.len(), "file"))
        }
        _ => String::new(),
    }
}

/// Who wrote it, and what it is worth: "by `model`. Automated: it can be wrong. Read 6 of 430 files."
fn by(rep: &Report) -> String {
    format!("by {}. Automated: it can be wrong.{}", model_of(&rep.model), read_of(rep))
}

/// What a report gives to post, checked once: a report that gives nothing
/// fails, and is not tried again.
enum Content {
    Review,
    Description { title: String, body: String },
    Answer(String),
    Labels(Vec<String>),
}

fn content(command: report::Command, rep: &Report) -> Result<Content, &'static str> {
    match command {
        report::Command::Review => Ok(Content::Review),
        report::Command::Describe => {
            let d = rep.description.as_ref().ok_or("the model wrote no description")?;
            let title = d.title.lines().map(str::trim).find(|l| !l.is_empty()).map(|t| clip(t, report::MAX_TITLE_CHARS));
            let body = clip(d.body.trim(), report::MAX_DESCRIPTION_CHARS);
            match title {
                Some(title) if !body.is_empty() => Ok(Content::Description { title, body }),
                _ => Err("the model wrote no title or description"),
            }
        }
        report::Command::Ask => match rep.answer.as_deref().map(str::trim) {
            Some(a) if !a.is_empty() => Ok(Content::Answer(clip(a, report::MAX_ANSWER_CHARS))),
            _ => Err("the model gave no answer"),
        },
        report::Command::Labels => rep.labels.clone().map(Content::Labels).ok_or("the model gave no list of labels"),
    }
}

/// A note the AI bot posts.
struct BotNote<'a> {
    body: String,
    parent: Option<i64>,
    internal: bool,
    pos: mrdb::Position<'a>,
}

impl BotNote<'_> {
    fn top(body: String) -> Self {
        BotNote { body, parent: None, internal: false, pos: mrdb::Position::default() }
    }
}

/// Where the AI bot posts: what a model wrote is written to the database
/// directly, never through the comment path, so it mentions, notifies and
/// commands nobody.
struct Posting<'a> {
    state: &'a AppState,
    project: &'a Project,
    mr: &'a MergeRequest,
    bot: &'a User,
}

impl Posting<'_> {
    /// All of `notes` or none (a posting that failed half-way is tried
    /// again, and would post twice), with `then`'s writes (given the notes'
    /// ids); then to webhooks.
    async fn notes(
        &self,
        notes: Vec<BotNote<'_>>,
        then: impl AsyncFnOnce(&mut sqlx::PgConnection, &[i64]) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let (state, mr) = (self.state, self.mr);
        let mut tx = state.db.begin().await?;
        let mut ids = Vec::with_capacity(notes.len());
        for n in notes {
            ids.push(mrdb::add_note(&mut *tx, mr.id, Some(self.bot.id), n.parent, &n.body, false, n.internal, n.pos).await?);
        }
        mrdb::touch(&mut *tx, mr.id).await?;
        then(&mut tx, &ids).await?;
        tx.commit().await?;
        // posted now: no error past here
        for id in ids {
            match mrdb::note(&state.db, mr.id, id).await {
                Ok(Some(note)) => super::mr::note_webhook(state, self.project, mr, &note, &self.bot.username).await,
                Ok(None) => {} // deleted since
                Err(e) => tracing::warn!(note = id, error = %e, "AI note posted, its webhook not sent"),
            }
        }
        Ok(())
    }

    /// `/describe`: with `apply`, applied without a person, which the activity
    /// says; else, or when it could not be, kept to apply and posted as a note.
    async fn description(
        &self,
        run: &forgust_db::ai_review::Run,
        rep: &Report,
        title: &str,
        description: &str,
        apply: bool,
    ) -> anyhow::Result<()> {
        if apply && self.applied(run, "ai_description_applied", self.write_description(run, &rep.model, title, description).await).await {
            return Ok(());
        }
        let body = format!(
            "**AI description** of the changes up to `{}`, {} Whoever may edit the merge request \
             can apply it with **Apply description**, under this comment.\n\n**Title:** {title}\n\n{description}",
            short(&run.head_sha),
            by(rep),
        );
        let pipeline = run.pipeline_id;
        self.notes(vec![BotNote::top(body)], async |tx, ids| {
            forgust_db::ai_review::set_description(&mut *tx, pipeline, title, description, Some(ids[0])).await?;
            Ok(())
        })
        .await
    }

    /// The suggested title, and the description under what the author wrote
    /// (Markdown a model leaves open would hide what follows it). Not when
    /// someone edits them meanwhile, nor when it would close an issue the
    /// author did not say: those are left to a person. Whether it was.
    async fn write_description(&self, run: &forgust_db::ai_review::Run, model: &str, title: &str, description: &str) -> ApiResult<bool> {
        let (state, p) = (self.state, self.project);
        let Some(mr) = mrdb::find_by_id(&state.db, self.mr.id).await? else { return Ok(false) };
        let whole = match mr.description.trim_end() {
            "" => description.to_string(),
            written => format!("{written}\n\n---\n\n{description}"),
        };
        // as if it landed on the default branch: it may be retargeted
        let into = p.default_branch.as_deref().unwrap_or_default();
        let said = super::refs::closes(p, into, &mr.description);
        if super::refs::closes(p, into, &whole).iter().any(|i| !said.contains(i)) {
            return Ok(false);
        }
        let mut tx = state.db.begin().await?;
        if !mrdb::replace_text(&mut *tx, mr.id, (&mr.title, &mr.description), title, &whole).await? {
            return Ok(false);
        }
        let said = match title == mr.title {
            true => format!("wrote the description ({})", model_of(model)),
            false => format!("wrote the title and the description ({}): the title was {}", model_of(model), super::code(&mr.title)),
        };
        mrdb::add_note(&mut *tx, mr.id, Some(self.bot.id), None, &said, true, false, mrdb::Position::default()).await?;
        forgust_db::ai_review::set_description(&mut *tx, run.pipeline_id, title, description, None).await?;
        forgust_db::ai_review::set_applied(&mut *tx, run.pipeline_id, self.bot.id).await?;
        tx.commit().await?;
        // another type in the title: the bot labels it again
        super::bot::on_merge_request(state, p, mr.iid, super::bot::MrChange { labels: title != mr.title, reviewers: false }).await;
        Ok(true)
    }

    /// Whether a suggestion was applied without a person: one that was not is
    /// posted, for a person to apply.
    async fn applied(&self, run: &forgust_db::ai_review::Run, event: &str, applied: ApiResult<bool>) -> bool {
        match &applied {
            Ok(true) => audit_applied(self.state, &Principal::member(self.bot.clone()), self.project, self.mr, run, event).await,
            Ok(false) => tracing::debug!(pipeline = run.pipeline_id, "AI suggestion left to a person"),
            Err(e) => tracing::warn!(pipeline = run.pipeline_id, error = ?e, "AI suggestion not applied by itself"),
        }
        applied.unwrap_or(false)
    }

    /// `/labels`: those of the project's the merge request does not have yet,
    /// put on without a person with `apply`, which the activity says; else kept
    /// to apply and posted as a note. When there is none, that, to who asked.
    async fn labels(&self, run: &forgust_db::ai_review::Run, rep: &Report, named: &[String], apply: bool) -> anyhow::Result<()> {
        let state = self.state;
        let mr = [self.mr.id];
        // the job is not trusted: only labels it was given to choose from
        let (has, choices) = tokio::try_join!(forgust_db::issues::labels_of_mrs(&state.db, &mr), label_choices(state, self.project.id))?;
        let has: HashSet<String> = has.into_iter().map(|(_, l)| l.name).collect();
        let labels: Vec<String> = choices.into_iter().map(|c| c.name).filter(|n| named.contains(n) && !has.contains(n)).collect();
        if labels.is_empty() {
            let body = format!("The AI ({}) suggests no other label. Automated: it can be wrong.{}", model_of(&rep.model), read_of(rep));
            return self.reply(run, body).await;
        }
        let pipeline = run.pipeline_id;
        if apply {
            let put_on = async {
                super::mr::add_labels(state, &Principal::member(self.bot.clone()), self.project, self.mr, &labels).await?;
                let mut tx = state.db.begin().await?;
                forgust_db::ai_review::set_labels(&mut *tx, pipeline, &labels, None).await?;
                forgust_db::ai_review::set_applied(&mut *tx, pipeline, self.bot.id).await?;
                tx.commit().await?;
                Ok(true)
            };
            if self.applied(run, "ai_labels_applied", put_on.await).await {
                return Ok(());
            }
        }
        let list = labels.iter().map(|l| super::code(l)).collect::<Vec<_>>().join(", ");
        let body = format!(
            "**AI labels** for the changes up to `{}`, {} Whoever can push may add them with \
             **Apply labels**, under this comment.\n\n{list}",
            short(&run.head_sha),
            by(rep),
        );
        self.notes(vec![BotNote::top(body)], async |tx, ids| {
            forgust_db::ai_review::set_labels(&mut *tx, pipeline, &labels, Some(ids[0])).await?;
            Ok(())
        })
        .await
    }

    /// `/ask`: the answer, in the thread of the comment that asked.
    async fn answer(&self, run: &forgust_db::ai_review::Run, rep: &Report, answer: &str) -> anyhow::Result<()> {
        let question = run.question.as_deref().unwrap_or_default();
        let quoted = clip(&question.split_whitespace().collect::<Vec<_>>().join(" "), 300);
        let body = format!("> {quoted}\n\n{answer}\n\n*AI answer on the changes up to `{}`, {}*", short(&run.head_sha), by(rep));
        self.reply(run, body).await
    }

    /// `body` in the thread of the comment that asked (internal when it was,
    /// even once it is gone); on the merge request without one. Nobody asked:
    /// nothing is said.
    async fn reply(&self, run: &forgust_db::ai_review::Run, body: String) -> anyhow::Result<()> {
        if run.automatic {
            return Ok(());
        }
        let asked = match run.note_id {
            Some(id) => mrdb::note(&self.state.db, self.mr.id, id).await?,
            None => None,
        };
        let parent = asked.as_ref().map(|n| n.parent_id.unwrap_or(n.id));
        let internal = run.internal || asked.as_ref().is_some_and(|n| n.internal);
        self.notes(vec![BotNote { body, parent, internal, pos: mrdb::Position::default() }], async |_, _| Ok(())).await
    }
}

/// The latest `command`'s run on an open merge request, when it suggests
/// something not applied yet; `none`: what to say when there is none.
async fn to_apply(state: &AppState, mr: &MergeRequest, command: report::Command, none: &str) -> ApiResult<forgust_db::ai_review::Run> {
    if mr.state != "opened" {
        return Err(ApiError::conflict(format!("the merge request is {}", mr.state)));
    }
    forgust_db::ai_review::latest(&state.db, mr.id, command.name())
        .await?
        .filter(|r| r.state == "posted" && r.applied_at.is_none())
        .ok_or_else(|| ApiError::conflict(none))
}

/// A suggestion was applied, by `principal`: without a person, when that is the AI bot.
async fn audit_applied(
    state: &AppState,
    principal: &Principal,
    project: &Project,
    mr: &MergeRequest,
    run: &forgust_db::ai_review::Run,
    event: &str,
) {
    let automatic = principal.direct_user().is_some_and(|u| u.user_type == BOT_TYPE);
    let details = json!({ "merge_request": mr.iid, "pipeline_id": run.pipeline_id, "automatic": automatic });
    super::audit(state, principal, event, Some(("project", project.id)), details, None).await;
}

/// Apply a merge request's latest suggested description (who may edit it):
/// its title and description become the suggestion's.
pub async fn apply_description(state: &AppState, principal: &Principal, project: &Project, mr: &MergeRequest) -> ApiResult<()> {
    super::mr::may_edit(state, principal, project, mr).await?;
    let user = principal.direct_user().ok_or(ApiError::Unauthorized)?;
    let none = "there is no suggested description to apply";
    let run = to_apply(state, mr, report::Command::Describe, none).await?;
    let (Some(title), Some(description)) = (run.suggested_title.as_deref(), run.suggested_description.as_deref()) else {
        return Err(ApiError::conflict(none));
    };
    // the model's title never says "Draft:": a draft stays one
    let change = super::mr::DetailsChange {
        title: Some(title),
        description: Some(description),
        draft: Some(mr.draft),
        from_model: true,
        ..Default::default()
    };
    super::mr::update_details(state, principal, project, mr, change).await?;
    forgust_db::ai_review::set_applied(&state.db, run.pipeline_id, user.id).await?;
    audit_applied(state, principal, project, mr, &run, "ai_description_applied").await;
    Ok(())
}

/// Put a merge request's latest suggested labels on it, with those it has
/// (who can push, as for any label): those the project still has.
pub async fn apply_labels(state: &AppState, principal: &Principal, project: &Project, mr: &MergeRequest) -> ApiResult<()> {
    require_project(state, principal, ProjectAction::Push, project).await?;
    let user = principal.direct_user().ok_or(ApiError::Unauthorized)?;
    let none = "there are no suggested labels to apply";
    let run = to_apply(state, mr, report::Command::Labels, none).await?;
    let suggested = run.suggested_labels.as_deref().ok_or_else(|| ApiError::conflict(none))?;
    if forgust_db::issues::labels_by_name(&state.db, project.id, suggested).await?.is_empty() {
        return Err(ApiError::conflict("the project no longer has these labels"));
    }
    super::mr::add_labels(state, principal, project, mr, suggested).await?;
    forgust_db::ai_review::set_applied(&state.db, run.pipeline_id, user.id).await?;
    audit_applied(state, principal, project, mr, &run, "ai_labels_applied").await;
    Ok(())
}

/// `1 comment`, `2 comments`.
fn plural(n: usize, what: &str) -> String {
    if n == 1 { format!("1 {what}") } else { format!("{n} {what}s") }
}

pub(crate) fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push_str(" …");
    out
}

/// The lines of `paths` (new paths) a comment may go on.
async fn commentable(state: &AppState, project_id: i64, latest: &MrDiff, paths: &HashSet<&str>) -> anyhow::Result<Commentable> {
    let mut c = Commentable::default();
    if paths.is_empty() {
        return Ok(c);
    }
    // a renamed file is kept by its new path, and diffed with both
    let only = paths.iter().map(|p| p.to_string()).collect();
    let opts = DiffOptions { offset: 0, limit: 5_000, max_lines_per_file: 20_000, paths: Some(only) };
    let d = state.storage.diff(project_id, Some(&latest.base_sha), &latest.head_sha, opts).await?;
    for f in d.files.into_iter().filter(|f| paths.contains(f.new_path.as_str())) {
        // the job names a file by its new path, renamed or not
        if f.old_path != f.new_path {
            c.old_path.insert(f.new_path.clone(), f.old_path.clone());
        }
        let (new, old) = (c.new.entry(f.new_path.clone()).or_default(), c.old.entry(f.new_path.clone()).or_default());
        for l in f.hunks.iter().flat_map(|h| &h.lines) {
            match (l.kind, l.new, l.old) {
                (DiffLineKind::Add | DiffLineKind::Context, Some(n), _) => {
                    new.insert(n);
                }
                (DiffLineKind::Del, _, Some(o)) => {
                    old.insert(o);
                }
                _ => {}
            }
        }
    }
    Ok(c)
}

/// The lines of a diff a comment may go on, by the file's new path: added
/// and kept lines by their new number, removed ones by their old number.
#[derive(Default)]
struct Commentable {
    new: HashMap<String, HashSet<u32>>,
    old: HashMap<String, HashSet<u32>>,
    /// Renamed files: new path → old path.
    old_path: HashMap<String, String>,
}

/// The model's text without the suggestion blocks it wrote anyway.
fn strip_suggestion_blocks(body: &str) -> String {
    let mut out = Vec::new();
    let mut inside = false;
    for l in body.lines() {
        let t = l.trim_start();
        if inside {
            inside = !t.starts_with("```");
        } else if t.starts_with("```suggestion") {
            inside = true;
        } else {
            out.push(l);
        }
    }
    out.join("\n")
}

/// A suggestion that holds up, as (the line its comment goes on, the block):
/// every line it replaces is a line of the diff, they read what the model
/// says they read (it often gets numbers or indentation wrong), and the code
/// is small, changes something and cannot end the block early.
fn checked_suggestion(file: Option<&str>, in_diff: impl Fn(u32) -> bool, line: u32, s: &report::Suggestion) -> Option<(u32, String)> {
    let (from, to) = (s.from_line, s.to_line);
    if from == 0 || to < from || to - from >= report::MAX_SUGGESTION_LINES || s.code.chars().count() > report::MAX_SUGGESTION_CHARS {
        return None;
    }
    if !(from..=to).all(&in_diff) {
        return None;
    }
    let current = super::suggestions::lines_of(file?, from as usize, to as usize)?;
    let same = |a: &[&str], b: &[String]| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.trim_end() == y.trim_end());
    let original: Vec<&str> = s.original.lines().collect();
    if !same(&original, &current) {
        return None;
    }
    let code: Vec<String> = s.code.lines().map(str::to_string).collect();
    if code.iter().any(|l| l.trim_start().starts_with("```")) || same(&code.iter().map(String::as_str).collect::<Vec<_>>(), &current) {
        return None;
    }
    // on the commented line when it is in the range, else on the last one
    let anchor = if (from..=to).contains(&line) { line } else { to };
    let mut block = format!("```suggestion:-{}+{}\n", anchor - from, to - anchor);
    for l in &code {
        block.push_str(l);
        block.push('\n');
    }
    block.push_str("```");
    Some((anchor, block))
}

/// A comment on a line, as posted (what a review posting it again would repeat).
#[derive(Clone, PartialEq, Eq, Hash)]
struct LineNote {
    path: String,
    new_line: Option<i32>,
    old_line: Option<i32>,
    body: String,
}

/// Post the summary and the comments that hold up: (posted, dropped).
async fn post(
    to: &Posting<'_>,
    latest: &MrDiff,
    run: &forgust_db::ai_review::Run,
    rep: &Report,
    max_comments: usize,
) -> anyhow::Result<()> {
    let (state, project, mr, bot) = (to.state, to.project, to.mr, to.bot);
    let paths: HashSet<&str> = rep.comments.iter().map(|c| c.path.as_str()).collect();
    let lines = commentable(state, project.id, latest, &paths).await?;
    let has = |m: &HashMap<String, HashSet<u32>>, path: &str, n: u32| m.get(path).is_some_and(|l| l.contains(&n));
    // a removed line's number is of the old file: the review's base, which is
    // the merge request's only when the whole of it was reviewed
    let whole = run.base_sha == latest.base_sha;
    // its own notes, never internal
    let existing = mrdb::notes(&state.db, mr.id, false).await?;
    let mut seen: HashSet<LineNote> = existing
        .iter()
        .filter(|n| n.author_id == Some(bot.id))
        .filter_map(|n| Some(LineNote { path: n.new_path.clone()?, new_line: n.new_line, old_line: n.old_line, body: n.body.clone() }))
        .collect();
    let mut dropped = 0usize;
    let mut mismatched = 0usize; // suggestions left out
    let mut files: HashMap<String, Option<String>> = HashMap::new();
    // each with the first line of its range (a suggestion on several lines),
    // and whether it carries a change to apply
    let mut notes: Vec<(LineNote, Option<i32>, bool)> = Vec::new();
    for c in &rep.comments {
        // a suggestion block is the server's to write, from a checked suggestion
        let mut body = clip(strip_suggestion_blocks(&c.body).trim(), report::MAX_COMMENT_CHARS);
        let on_line = match (c.new_line, c.old_line) {
            (Some(n), _) => has(&lines.new, &c.path, n),
            (None, Some(o)) => whole && has(&lines.old, &c.path, o),
            (None, None) => false,
        };
        if !on_line || body.is_empty() || notes.len() == max_comments {
            dropped += 1;
            continue;
        }
        let mut new_line = c.new_line;
        let mut start = None;
        let mut ready = false;
        if let (Some(s), Some(line)) = (&c.suggestion, c.new_line) {
            if !files.contains_key(&c.path) {
                let text = match state.storage.blob(project.id, &latest.head_sha, &c.path, 4 << 20).await {
                    Ok(b) if !b.truncated => String::from_utf8(b.data).ok(),
                    _ => None,
                };
                files.insert(c.path.clone(), text);
            }
            let file = files.get(&c.path).and_then(Option::as_deref);
            match checked_suggestion(file, |n| has(&lines.new, &c.path, n), line, s) {
                Some((anchor, block)) => {
                    body = format!("{body}\n\n{block}");
                    new_line = Some(anchor);
                    start = (s.from_line < anchor).then_some(s.from_line as i32);
                    ready = true;
                }
                None => mismatched += 1,
            }
        }
        let note = LineNote {
            path: c.path.clone(),
            new_line: new_line.map(|n| n as i32),
            old_line: c.old_line.filter(|_| c.new_line.is_none()).map(|o| o as i32),
            body,
        };
        if !seen.insert(note.clone()) {
            continue;
        }
        notes.push((note, start, ready));
    }
    let scope = if whole { "the changes".to_string() } else { format!("the changes since `{}`", short(&run.base_sha)) };
    let mut summary = format!("**AI review** of {scope} up to `{}`, {}\n\n", short(&run.head_sha), by(rep));
    let text = clip(rep.summary.trim(), report::MAX_SUMMARY_CHARS);
    if !text.is_empty() {
        summary.push_str(&text);
        summary.push_str("\n\n");
    }
    let ready = notes.iter().filter(|(.., ready)| *ready).count();
    summary.push_str(&match (notes.len(), ready) {
        // each line comment opens a thread: the word the merge request uses
        (0, _) => "No thread on the changed lines.".to_string(),
        (n, 0) => format!("{} on the changed lines.", plural(n, "thread")),
        (n, r) => format!("{} on the changed lines, {r} with a change to apply.", plural(n, "thread")),
    });
    if dropped > 0 {
        summary.push_str(&format!(" {dropped} more were left out (not on a changed line, or past the limit)."));
    }
    if mismatched > 0 {
        let (was, is) = if mismatched == 1 { ("was", "is") } else { ("were", "are") };
        summary.push_str(&format!(
            " {} did not match the code and {was} left out (the {} {is} posted as text).",
            plural(mismatched, "suggested change"),
            if mismatched == 1 { "comment" } else { "comments" }
        ));
    }
    if !rep.skipped.is_empty() {
        // folded: a list can be longer than the review
        let n = plural(rep.skipped.len(), "file");
        summary.push_str(&format!("\n\n<details>\n<summary>{n} not reviewed</summary>\n\n"));
        for s in rep.skipped.iter().take(MAX_SKIPPED) {
            summary.push_str(&format!("- `{}`: {}\n", clip(&s.path, 200).replace('`', ""), clip(&s.reason, 200)));
        }
        if rep.skipped.len() > MAX_SKIPPED {
            summary.push_str(&format!("- and {} more\n", rep.skipped.len() - MAX_SKIPPED));
        }
        summary.push_str("\n</details>");
    }
    let mut out = vec![BotNote::top(summary)];
    for (LineNote { path, new_line, old_line, body }, start_new_line, _) in &notes {
        let pos = mrdb::Position {
            diff_id: Some(latest.id),
            base_sha: Some(&latest.base_sha),
            start_sha: Some(&latest.start_sha),
            head_sha: Some(&latest.head_sha),
            old_path: Some(lines.old_path.get(path).unwrap_or(path)),
            new_path: Some(path),
            old_line: *old_line,
            new_line: *new_line,
            start_old_line: None,
            start_new_line: *start_new_line,
        };
        out.push(BotNote { body: body.clone(), parent: None, internal: false, pos });
    }
    // with the notes: a run is never left posted without its counts
    let (pipeline, posted) = (run.pipeline_id, notes.len() as i32);
    to.notes(out, async |tx, _| {
        forgust_db::ai_review::set_counts(&mut *tx, pipeline, posted, dropped as i32).await?;
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_settings_over_the_file_field_by_field() {
        let file =
            AiReviewConfig { model: "file-model".into(), max_comments: 8, api_key: Some("file-key".into()), ..AiReviewConfig::default() };
        // saved before a field existed (or by hand): the file's value holds for it
        let c = over(&file, json!({ "enabled": true, "model": "saved-model", "api_key": "not-this" })).unwrap();
        assert!(c.enabled);
        assert_eq!(c.model, "saved-model");
        assert_eq!(c.max_comments, 8, "a field not saved keeps the file's value");
        assert_eq!(c.api_key.as_deref(), Some("file-key"), "the key is never a saved setting");
        // nothing saved: the file
        assert_eq!(over(&file, json!({})).unwrap().model, "file-model");
        // a value of the wrong type does not read (config() then keeps the file's)
        assert!(over(&file, json!({ "max_comments": "many" })).is_err());
        assert!(over(&file, json!([])).is_err());
    }

    #[test]
    fn the_workflow_plans() {
        use crate::services::builtin::{checkout_of, env_of, planned, uploads_of};
        let cfg = AiReviewConfig { base_url: "http://m:1/v1".into(), model: "m".into(), enabled: true, ..Default::default() };
        let jobs = planned(&job_config(&cfg, "aa", "bb", "cc"));
        let [j] = &jobs[..] else { panic!("{jobs:?}") };
        assert_eq!(j.name, "ai_review");
        assert_eq!(checkout_of(j).expect("a checkout").depth, None, "the whole history");
        assert_eq!(["BASE", "HEAD", "TARGET"].map(|k| env_of(j, &format!("FORGUST_REVIEW_{k}_SHA"))), [Some("aa"), Some("bb"), Some("cc")]);
        let up = uploads_of(j).expect("its report");
        assert_eq!(up.reports[0].file_type, REPORT);
        assert_eq!(up.reports[0].paths, [report::FILE]);
        assert!(serde_json::to_string(&j.steps).unwrap().contains("forgust-review"));
    }

    #[test]
    fn suggestions_hold_up_or_are_left_out() {
        let file = "a\n    let x = 1 / 0;\n    y\nz\n";
        let s = |from, to, original: &str, code: &str| report::Suggestion {
            from_line: from,
            to_line: to,
            original: original.into(),
            code: code.into(),
        };
        let all = |_: u32| true;
        // on the commented line, the model's trailing spaces forgiven
        let (at, block) = checked_suggestion(Some(file), all, 2, &s(2, 2, "    let x = 1 / 0;  ", "    let x = 1;")).unwrap();
        assert_eq!((at, block.as_str()), (2, "```suggestion:-0+0\n    let x = 1;\n```"));
        // a range: the comment moves into it
        let (at, block) = checked_suggestion(Some(file), all, 4, &s(2, 3, "    let x = 1 / 0;\n    y", "")).unwrap();
        assert_eq!((at, block.as_str()), (3, "```suggestion:-1+0\n```"));
        let r = crate::services::suggestions::parse(&format!("text\n\n{block}")).unwrap();
        assert_eq!((r.above, r.below, r.lines.len()), (1, 0, 0), "what Apply reads");
        // the lines do not read that (wrong number, wrong indentation)
        assert!(checked_suggestion(Some(file), all, 2, &s(3, 3, "    let x = 1 / 0;", "x")).is_none());
        assert!(checked_suggestion(Some(file), all, 2, &s(2, 2, "let x = 1 / 0;", "x")).is_none());
        // not in the diff, no change, a fence, too long, no file
        assert!(checked_suggestion(Some(file), |n| n != 2, 2, &s(2, 2, "    let x = 1 / 0;", "x")).is_none());
        assert!(checked_suggestion(Some(file), all, 2, &s(2, 2, "    let x = 1 / 0;", "    let x = 1 / 0;")).is_none());
        assert!(checked_suggestion(Some(file), all, 2, &s(2, 2, "    let x = 1 / 0;", "```\nx")).is_none());
        assert!(checked_suggestion(Some(file), all, 2, &s(1, 30, "a", "x")).is_none());
        assert!(checked_suggestion(None, all, 2, &s(2, 2, "    let x = 1 / 0;", "x")).is_none());
        assert_eq!(strip_suggestion_blocks("Fix:\n```suggestion\nbad\n```\nThanks"), "Fix:\nThanks");
    }

    #[test]
    fn where_the_code_goes() {
        let c = |u: &str| AiReviewConfig { base_url: u.into(), ..Default::default() };
        assert_eq!(endpoint_host(&c("https://api.openai.com/v1")).as_deref(), Some("api.openai.com"));
        assert_eq!(endpoint_host(&c("http://ollama:11434/v1")).as_deref(), Some("ollama:11434"));
        assert_eq!(endpoint_host(&c("nope")), None);
        assert!(!usable(&AiReviewConfig { enabled: true, ..Default::default() }));
    }
}
