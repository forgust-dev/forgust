//! The CI: its configuration files are one block. Its jobs say which blocks they build: those
//! holding the paths their own filter (Forgust's `paths`, GitLab's `rules:changes`), else their
//! workflow's (`paths`: Forgust, GitHub, Forgejo, Gitea), names.

use serde_json::{Map, Value};

use super::{Ctx, Draft, Job, dir_of, file_name, folders};
use crate::model::Kind;
use crate::yaml;

const FILES: &[&str] = &[
    ".gitlab-ci.yml",
    ".woodpecker.yml",
    "Jenkinsfile",
    "azure-pipelines.yml",
    ".drone.yml",
    "bitbucket-pipelines.yml",
    ".circleci/config.yml",
];
const DIRS: &[&str] = &[".forgust/workflows", ".gitlab/ci", ".github/workflows", ".forgejo/workflows", ".gitea/workflows", ".woodpecker"];
/// The folders of workflows whose `paths` filters are read.
const WORKFLOWS: &[&str] = &[".forgust/workflows", ".github/workflows", ".forgejo/workflows", ".gitea/workflows"];
/// The top-level keys of a .gitlab-ci.yml that are no jobs.
const GITLAB_GLOBALS: &[&str] = &[
    "image",
    "services",
    "stages",
    "types",
    "before_script",
    "after_script",
    "variables",
    "cache",
    "include",
    "default",
    "workflow",
    "spec",
];

/// Whether its text is read: the .gitlab-ci.yml, a workflow.
pub(super) fn reads(path: &str) -> bool {
    path == ".gitlab-ci.yml" || is_workflow(path)
}

fn is_workflow(path: &str) -> bool {
    WORKFLOWS.contains(&dir_of(path).as_str()) && (path.ends_with(".yml") || path.ends_with(".yaml"))
}

pub(super) fn detect(cx: &mut Ctx) {
    let mut roots: Vec<String> = FILES.iter().filter(|f| cx.exists(f)).map(|f| f.to_string()).collect();
    roots.extend(DIRS.iter().filter(|d| cx.any_at(d)).map(|d| d.to_string()));
    if roots.is_empty() {
        return;
    }
    let mut d = Draft::new("ci".to_string(), "CI", Kind::Ci);
    d.roots = roots.clone();
    d.manifests = roots;
    cx.add(d);
    if cx.exists(".gitlab-ci.yml") {
        gitlab(cx, ".gitlab-ci.yml");
    }
    let flows: Vec<&str> = cx.files.iter().map(String::as_str).filter(|f| is_workflow(f)).collect();
    for f in flows {
        workflow(cx, f);
    }
}

fn load(cx: &mut Ctx, path: &str) -> Option<Value> {
    let text = cx.read(path)?;
    match yaml::parse(&text) {
        Ok(v) => Some(v),
        Err(e) => {
            cx.warn(path, format!("invalid YAML: {e}"));
            None
        }
    }
}

/// The jobs of a .gitlab-ci.yml (its includes are not read), with their `rules:changes` and
/// `only:changes` paths, those they get by `extends` included.
fn gitlab(cx: &mut Ctx, path: &str) {
    let Some(Value::Object(top)) = load(cx, path) else { return };
    for (name, job) in &top {
        if name.starts_with('.') || GITLAB_GLOBALS.contains(&name.as_str()) || !job.is_object() {
            continue;
        }
        let job = extended(&top, job, 0);
        let mut paths = Vec::new();
        for rule in job.get("rules").and_then(Value::as_array).into_iter().flatten() {
            match rule.get("changes") {
                Some(Value::Object(c)) => paths.extend(yaml::strings(c.get("paths"))),
                other => paths.extend(yaml::strings(other)),
            }
        }
        paths.extend(yaml::strings(job.get("only").and_then(|o| o.get("changes"))));
        cx.jobs.push(Job { name: name.clone(), key: name.clone(), paths });
    }
}

/// A job as GitLab runs it: what it `extends` (a job or a template of the file, by name, or a
/// list of them) merged in order under its own keys; hashes merge, the rest (a list of `rules`)
/// is replaced. GitLab follows 11 levels.
fn extended(top: &Map<String, Value>, job: &Value, depth: usize) -> Value {
    let mut out = Value::Object(Map::new());
    if depth < 11 {
        for parent in yaml::strings(job.get("extends")) {
            // one from an include is not read
            if let Some(p) = top.get(&parent).filter(|p| p.is_object()) {
                merge(&mut out, extended(top, p, depth + 1));
            }
        }
    }
    merge(&mut out, job.clone());
    out
}

fn merge(base: &mut Value, over: Value) {
    match (base, over) {
        (Value::Object(base), Value::Object(over)) => {
            for (k, v) in over {
                match base.get_mut(&k) {
                    Some(have) => merge(have, v),
                    None => {
                        base.insert(k, v);
                    }
                }
            }
        }
        (base, over) => *base = over,
    }
}

/// A workflow's job as its blocks name it ([`Block::jobs`](crate::Block::jobs)): `ci/test` for
/// `test` in `.forgust/workflows/ci.yml`. By its key, not what it is called: its `name:` may be
/// a sentence, its `matrix` many jobs, and two workflows may each have a `test`.
pub fn workflow_job(file: &str, key: &str) -> String {
    format!("{}/{key}", file_name(file).trim_end_matches(".yml").trim_end_matches(".yaml"))
}

/// The jobs of a workflow, each with its own `paths` (Forgust's may have some), else those of
/// the pushes and merge requests the workflow runs for. Both must match for the job to run: its
/// own replace the workflow's only when they name a folder, as `**/*.rs` or `!docs/**` name none.
fn workflow(cx: &mut Ctx, path: &str) {
    let Some(doc) = load(cx, path) else { return };
    let on = doc.get("on");
    let paths: Vec<String> = ["push", "merge_request", "pull_request", "pull_request_target"]
        .iter()
        .flat_map(|e| yaml::strings(on.and_then(|o| o.get(*e)).and_then(|e| e.get("paths"))))
        .collect();
    for (key, job) in doc.get("jobs").and_then(Value::as_object).into_iter().flatten() {
        let own = yaml::strings(job.get("paths"));
        let paths = if folders(&own).next().is_some() { own } else { paths.clone() };
        cx.jobs.push(Job { name: workflow_job(path, key), key: key.clone(), paths });
    }
}
