//! CI/CD variables, in GitLab's precedence order (lowest first; the runner
//! takes the last value of a key): predefined, top-level YAML (and
//! `workflow:rules:variables`), job YAML, group, project, then pipeline
//! variables (web form, API, schedule).

use forgust_db::ci::{Build, Runner};
use forgust_db::projects::Project;

use crate::state::AppState;

#[derive(Debug, Clone)]
pub struct Var {
    pub key: String,
    pub value: String,
    /// Not secret (predefined and YAML values).
    pub public: bool,
    pub masked: bool,
    pub file: bool,
    /// Sent as-is, without `$VAR` expansion.
    pub raw: bool,
}

impl Var {
    pub fn public(key: &str, value: impl Into<String>) -> Var {
        Var { key: key.into(), value: value.into(), public: true, masked: false, file: false, raw: false }
    }
    pub fn secret(key: &str, value: impl Into<String>) -> Var {
        Var { key: key.into(), value: value.into(), public: false, masked: false, file: false, raw: false }
    }
}

/// Lowercased, non-alphanumerics replaced by `-`, at most 63 bytes, no
/// leading/trailing `-` (GitLab's `CI_COMMIT_REF_SLUG` rules).
pub fn slugify(s: &str) -> String {
    let mut out: String = s.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    out.truncate(63);
    out.trim_matches('-').to_string()
}

fn rfc3339(t: chrono::DateTime<chrono::Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// What every job of a pipeline shares (also what `rules` are evaluated with).
pub struct PipelineInfo<'a> {
    pub project: &'a Project,
    pub git_ref: &'a str,
    pub tag: bool,
    pub sha: &'a str,
    pub before_sha: &'a str,
    pub source: &'a str,
    pub protected: bool,
    /// Once the pipeline exists: id, iid, created_at.
    pub pipeline: Option<&'a forgust_db::ci::Pipeline>,
    pub config_path: &'a str,
    pub user: Option<&'a forgust_db::users::User>,
    pub commit: Option<&'a forgust_storage::CommitInfo>,
    pub mr: Option<&'a forgust_db::merge_requests::MergeRequest>,
}

pub fn pipeline_vars(state: &AppState, i: &PipelineInfo<'_>) -> Vec<Var> {
    let ext = state.cfg.server.external_url.as_str();
    let (scheme, hostport) = ext.split_once("://").unwrap_or(("http", ext));
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) => (h.to_string(), p.to_string()),
        _ => (hostport.to_string(), if scheme == "https" { "443".into() } else { "80".into() }),
    };
    let p = i.project;
    let project_url = format!("{ext}/{}", p.full_path);
    let namespace = p.full_path.rsplit_once('/').map(|(n, _)| n.to_string()).unwrap_or_default();
    let root_namespace = p.full_path.split('/').next().unwrap_or_default().to_string();
    let mut v = vec![
        Var::public("CI", "true"),
        Var::public("GITLAB_CI", "true"),
        Var::public("CI_SERVER", "yes"),
        Var::public("CI_SERVER_NAME", "Forgust"),
        Var::public("CI_SERVER_VERSION", env!("CARGO_PKG_VERSION")),
        Var::public("CI_SERVER_URL", ext),
        Var::public("CI_SERVER_HOST", host.clone()),
        Var::public("CI_SERVER_PORT", port),
        Var::public("CI_SERVER_PROTOCOL", scheme),
        Var::public("CI_SERVER_FQDN", host),
        Var::public("CI_API_V4_URL", format!("{ext}/api/v4")),
        Var::public("CI_PROJECT_ID", p.id.to_string()),
        Var::public("CI_PROJECT_NAME", p.path.clone()),
        Var::public("CI_PROJECT_TITLE", p.name.clone()),
        Var::public("CI_PROJECT_DESCRIPTION", p.description.clone()),
        Var::public("CI_PROJECT_PATH", p.full_path.clone()),
        Var::public("CI_PROJECT_PATH_SLUG", slugify(&p.full_path)),
        Var::public("CI_PROJECT_NAMESPACE", namespace),
        Var::public("CI_PROJECT_NAMESPACE_ID", p.namespace_id.to_string()),
        Var::public("CI_PROJECT_ROOT_NAMESPACE", root_namespace),
        Var::public("CI_PROJECT_URL", project_url.clone()),
        Var::public("CI_PROJECT_VISIBILITY", forgust_db::visibility::name(p.visibility)),
        Var::public("CI_DEFAULT_BRANCH", p.default_branch.clone().unwrap_or_default()),
        Var::public("CI_CONFIG_PATH", i.config_path),
        Var::public("CI_PIPELINE_SOURCE", i.source),
        Var::public("CI_COMMIT_SHA", i.sha),
        Var::public("CI_COMMIT_SHORT_SHA", i.sha.chars().take(8).collect::<String>()),
        Var::public("CI_COMMIT_BEFORE_SHA", i.before_sha),
        Var::public("CI_COMMIT_REF_NAME", i.git_ref),
        Var::public("CI_COMMIT_REF_SLUG", slugify(i.git_ref)),
        Var::public("CI_COMMIT_REF_PROTECTED", i.protected.to_string()),
    ];
    // Pages, when the instance serves sites
    if let Some(url) = state.cfg.pages.url(&p.full_path) {
        v.push(Var::public("CI_PAGES_DOMAIN", state.cfg.pages.domain.clone()));
        v.push(Var::public("CI_PAGES_URL", url.trim_end_matches('/').to_string()));
    }
    if let Some(pl) = i.pipeline {
        v.push(Var::public("CI_PIPELINE_ID", pl.id.to_string()));
        v.push(Var::public("CI_PIPELINE_IID", pl.iid.to_string()));
        v.push(Var::public("CI_PIPELINE_URL", format!("{project_url}/-/pipelines/{}", pl.iid)));
        v.push(Var::public("CI_PIPELINE_CREATED_AT", rfc3339(pl.created_at)));
    }
    if i.tag {
        v.push(Var::public("CI_COMMIT_TAG", i.git_ref));
    } else if i.source != "merge_request_event" {
        v.push(Var::public("CI_COMMIT_BRANCH", i.git_ref));
    }
    if let Some(c) = i.commit {
        let title = c.subject.clone();
        let description = c.body.trim_start_matches('\n').to_string();
        let message = if description.is_empty() { title.clone() } else { format!("{title}\n\n{description}") };
        v.push(Var::public("CI_COMMIT_MESSAGE", message));
        v.push(Var::public("CI_COMMIT_TITLE", title));
        v.push(Var::public("CI_COMMIT_DESCRIPTION", description));
        v.push(Var::public("CI_COMMIT_AUTHOR", format!("{} <{}>", c.author.name, c.author.email)));
        if let Some(t) = chrono::DateTime::from_timestamp(c.committer.time, 0) {
            v.push(Var::public("CI_COMMIT_TIMESTAMP", t.to_rfc3339_opts(chrono::SecondsFormat::Secs, false)));
        }
    }
    if let Some(u) = i.user {
        v.push(Var::public("GITLAB_USER_ID", u.id.to_string()));
        v.push(Var::public("GITLAB_USER_LOGIN", u.username.clone()));
        v.push(Var::public("GITLAB_USER_NAME", if u.name.is_empty() { u.username.clone() } else { u.name.clone() }));
        v.push(Var::public("GITLAB_USER_EMAIL", u.email.clone()));
    }
    if let Some(m) = i.mr {
        v.push(Var::public("CI_MERGE_REQUEST_ID", m.id.to_string()));
        v.push(Var::public("CI_MERGE_REQUEST_IID", m.iid.to_string()));
        v.push(Var::public("CI_MERGE_REQUEST_PROJECT_ID", p.id.to_string()));
        v.push(Var::public("CI_MERGE_REQUEST_PROJECT_PATH", p.full_path.clone()));
        v.push(Var::public("CI_MERGE_REQUEST_PROJECT_URL", project_url.clone()));
        v.push(Var::public("CI_MERGE_REQUEST_REF_PATH", format!("refs/merge-requests/{}/head", m.iid)));
        v.push(Var::public("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME", m.source_branch.clone()));
        v.push(Var::public("CI_MERGE_REQUEST_SOURCE_BRANCH_SHA", i.sha));
        v.push(Var::public("CI_MERGE_REQUEST_SOURCE_PROJECT_ID", p.id.to_string()));
        v.push(Var::public("CI_MERGE_REQUEST_SOURCE_PROJECT_PATH", p.full_path.clone()));
        v.push(Var::public("CI_MERGE_REQUEST_TARGET_BRANCH_NAME", m.target_branch.clone()));
        // written by whoever opened the merge request, like the description:
        // never expanded (a `$AI_REVIEW_API_KEY` in it stays text)
        v.push(Var { raw: true, ..Var::public("CI_MERGE_REQUEST_TITLE", m.title.clone()) });
        // GitLab cuts it at 2700 characters, and says so
        let end = m.description.char_indices().nth(2700).map(|(i, _)| i);
        let description = &m.description[..end.unwrap_or(m.description.len())];
        // written by whoever opened the merge request: never expanded (a
        // `$CI_JOB_TOKEN` in it stays text)
        v.push(Var { raw: true, ..Var::public("CI_MERGE_REQUEST_DESCRIPTION", description) });
        v.push(Var::public("CI_MERGE_REQUEST_DESCRIPTION_IS_TRUNCATED", end.is_some().to_string()));
        v.push(Var::public("CI_MERGE_REQUEST_DRAFT", m.draft.to_string()));
        v.push(Var::public("CI_MERGE_REQUEST_EVENT_TYPE", "detached"));
    }
    v
}

/// Variables that exist only once a job runs.
/// `node`: a matrix job's (1-based index, count), else it's 1 of 1.
pub fn job_vars(state: &AppState, project: &Project, build: &Build, runner: &Runner, token: &str, node: Option<(u32, u32)>) -> Vec<Var> {
    let ext = state.cfg.server.external_url.as_str();
    let b = build;
    let mut v = vec![
        Var::public("CI_JOB_ID", b.id.to_string()),
        Var::public("CI_JOB_NAME", b.name.clone()),
        Var::public("CI_JOB_NAME_SLUG", slugify(&b.name)),
        Var::public("CI_JOB_URL", format!("{ext}/{}/-/jobs/{}", project.full_path, b.id)),
        Var::public("CI_JOB_TIMEOUT", b.timeout_secs.to_string()),
        Var::public("CI_JOB_STARTED_AT", rfc3339(b.started_at.unwrap_or_else(chrono::Utc::now))),
        Var::public("CI_JOB_MANUAL", (b.when_ == "manual").to_string()),
        Var::public("CI_NODE_TOTAL", node.map_or(1, |(_, total)| total).to_string()),
        Var::public("CI_RUNNER_ID", runner.id.to_string()),
        Var::public("CI_RUNNER_DESCRIPTION", runner.description.clone()),
        Var::public("CI_RUNNER_TAGS", serde_json::to_string(&runner.tags).unwrap_or_default()),
        Var { key: "CI_JOB_TOKEN".into(), value: token.into(), public: false, masked: true, file: false, raw: false },
        Var { key: "CI_BUILD_TOKEN".into(), value: token.into(), public: false, masked: true, file: false, raw: false },
        // carries the real job token, like GitLab's (the runner masks the token in logs)
        Var::secret("CI_REPOSITORY_URL", repo_url_with_token(state, &project.full_path, token)),
    ];
    if let Some((index, _)) = node {
        v.push(Var::public("CI_NODE_INDEX", index.to_string()));
    }
    // a workflow job has no stage
    if !b.stage.is_empty() {
        v.push(Var::public("CI_JOB_STAGE", b.stage.clone()));
    }
    if state.cfg.registry.enabled {
        // the registry (ADR-0022): log in with the job token
        v.extend([
            Var::public("CI_REGISTRY", crate::registry::host(state)),
            Var::public("CI_REGISTRY_IMAGE", crate::registry::image_of(state, &project.full_path)),
            Var::public("CI_REGISTRY_USER", "gitlab-ci-token"),
            Var { key: "CI_REGISTRY_PASSWORD".into(), value: token.into(), public: false, masked: true, file: false, raw: false },
        ]);
    }
    v
}

/// `http://gitlab-ci-token:<token>@host/path.git`
pub fn repo_url_with_token(state: &AppState, full_path: &str, token: &str) -> String {
    let url = state.cfg.http_clone_url(full_path);
    match url.split_once("://") {
        Some((scheme, rest)) => format!("{scheme}://gitlab-ci-token:{token}@{rest}"),
        None => url,
    }
}

/// The variables of the dotenv reports of `deps`, the jobs whose artifacts a
/// job downloads: earlier jobs first (by stage, then id), so later ones win.
pub async fn dotenv_of(db: &sqlx::PgPool, deps: &[&forgust_db::ci::Build]) -> anyhow::Result<Vec<Var>> {
    let mut deps = deps.to_vec();
    deps.sort_by_key(|d| (d.stage_idx, d.id));
    let ids: Vec<i64> = deps.iter().map(|d| d.id).collect();
    let mut found = forgust_db::ci::dotenv_of(db, &ids).await?;
    found.sort_by_key(|(id, _, _)| ids.iter().position(|d| d == id));
    Ok(found.into_iter().map(|(_, k, v)| Var::public(&k, v)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert_eq!(slugify("feature/Add_Login"), "feature-add-login");
        assert_eq!(slugify("-x-"), "x");
        assert_eq!(slugify(&"a".repeat(80)).len(), 63);
    }
}
