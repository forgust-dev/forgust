//! CI keywords GitLab pipelines use, driven by a fake runner over HTTP:
//! environments and deployments, protected environments, resource groups,
//! delayed jobs, coverage, `release:`, child and multi-project pipelines,
//! `on_job_failure`, `id_tokens`, components and inputs, `include:rules`,
//! `rules:changes:compare_to` and `rules:exists:project`.

mod common;

use common::*;
use reqwest::StatusCode;
use serde_json::{Value, json};

const REPO: &str = "acme/platform/api";

struct Fx {
    srv: TestServer,
    owner: Client,
    project: i64,
    work: std::path::PathBuf,
    runner: String,
}

async fn fixture(pool: sqlx::PgPool, files: &[(&str, &str)]) -> Fx {
    let srv = TestServer::start_with(pool, |c| c.ci.long_poll_secs = 1).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let runner = owner.ok_post(&format!("/api/v1/projects/{project}/runners"), json!({ "description": "fake" })).await["token"]
        .as_str()
        .unwrap()
        .to_string();
    let work = srv.work_dir("ci10");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    for (path, content) in files {
        let p = work.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }
    must(git(&work, &["add", "."]).await);
    must(git(&work, &["commit", "-q", "-m", "ci"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&srv.state).await;
    Fx { srv, owner, project, work, runner }
}

async fn request(fx: &Fx) -> Option<Value> {
    let r = reqwest::Client::new()
        .post(format!("{}/api/v4/jobs/request", fx.srv.base))
        .json(&json!({ "token": fx.runner, "system_id": "s_k", "info": { "version": "19.5.3", "executor": "docker" } }))
        .send()
        .await
        .unwrap();
    if r.status() == StatusCode::CREATED { Some(r.json().await.unwrap()) } else { None }
}

async fn finish(fx: &Fx, job: &Value, state: &str) {
    let r = reqwest::Client::new()
        .put(format!("{}/api/v4/jobs/{}", fx.srv.base, job["id"]))
        .json(&json!({ "token": job["token"], "state": state, "exit_code": if state == "success" { 0 } else { 1 } }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    wait_jobs(&fx.srv.state).await;
}

async fn log(fx: &Fx, job: &Value, text: &str) {
    let r = reqwest::Client::new()
        .patch(format!("{}/api/v4/jobs/{}/trace", fx.srv.base, job["id"]))
        .header("JOB-TOKEN", job["token"].as_str().unwrap())
        .header("Content-Range", format!("0-{}", text.len() - 1))
        .body(text.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::ACCEPTED);
}

fn var(job: &Value, k: &str) -> Option<String> {
    job["variables"].as_array().unwrap().iter().find(|v| v["key"] == k).map(|v| v["value"].as_str().unwrap().to_string())
}

async fn pipeline(fx: &Fx, iid: i64) -> Value {
    fx.owner.ok_get(&format!("/api/v1/projects/{}/pipelines/{iid}", fx.project)).await
}

fn job_named<'a>(p: &'a Value, name: &str) -> &'a Value {
    p["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|j| j["name"] == name && j["retried"] == false)
        .unwrap_or_else(|| panic!("no job {name} in {p}"))
}

async fn push_ci(fx: &Fx, ci: &str) {
    std::fs::write(fx.work.join(".gitlab-ci.yml"), ci).unwrap();
    must(git(&fx.work, &["add", "."]).await);
    must(git(&fx.work, &["commit", "-q", "-m", "ci change"]).await);
    must(git(&fx.work, &["push", "-q", &fx.srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&fx.srv.state).await;
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn environments_deployments_and_stopping(pool: sqlx::PgPool) {
    let ci = "deploy:\n  script: [deploy]\n  environment:\n    name: review/$CI_COMMIT_REF_SLUG\n    url: https://$CI_COMMIT_REF_SLUG.example.com\n    on_stop: stop\n    auto_stop_in: 1 week\nstop:\n  script: [teardown]\n  when: manual\n  environment:\n    name: review/$CI_COMMIT_REF_SLUG\n    action: stop\n";
    let fx = fixture(pool, &[(".gitlab-ci.yml", ci)]).await;
    let job = request(&fx).await.expect("the deploy job");
    assert_eq!(var(&job, "CI_ENVIRONMENT_NAME").as_deref(), Some("review/main"));
    assert_eq!(var(&job, "CI_ENVIRONMENT_URL").as_deref(), Some("https://main.example.com"));
    assert_eq!(var(&job, "CI_ENVIRONMENT_TIER").as_deref(), Some("development"));
    assert_eq!(var(&job, "CI_ENVIRONMENT_ACTION").as_deref(), Some("start"));
    let envs = fx.owner.ok_get(&format!("/api/v1/projects/{}/environments", fx.project)).await;
    assert_eq!(envs[0]["name"], "review/main");
    assert_eq!(envs[0]["last_deployment"]["status"], "running");
    finish(&fx, &job, "success").await;
    let envs = fx.owner.ok_get(&format!("/api/v1/projects/{}/environments", fx.project)).await;
    let env = &envs[0];
    assert_eq!((env["state"].as_str(), env["external_url"].as_str()), (Some("available"), Some("https://main.example.com")));
    assert_eq!(env["last_deployment"]["status"], "success");
    assert!(env["auto_stop_at"].is_string() && env["stop_build_id"].is_i64(), "{env}");
    // the job leads to its environment, the deployment to its pipeline
    let eid = env["id"].as_i64().unwrap();
    let j = fx.owner.ok_get(&format!("/api/v1/projects/{}/jobs/{}", fx.project, job["id"])).await;
    assert_eq!(j["environment"]["id"], eid, "{j}");
    let detail = fx.owner.ok_get(&format!("/api/v1/projects/{}/environments/{eid}", fx.project)).await;
    assert_eq!(
        (detail["deployments"][0]["pipeline_iid"].as_i64(), &detail["deployments"][0]["merge_request"]),
        (Some(1), &Value::Null),
        "{detail}"
    );
    // stopping it runs the stop job
    fx.owner.ok_post(&format!("/api/v1/projects/{}/environments/{eid}/stop", fx.project), json!({})).await;
    let detail = fx.owner.ok_get(&format!("/api/v1/projects/{}/environments/{eid}", fx.project)).await;
    assert_eq!(detail["state"], "stopping");
    let stop = request(&fx).await.expect("the stop job");
    assert_eq!(stop["job_info"]["name"], "stop");
    finish(&fx, &stop, "success").await;
    let detail = fx.owner.ok_get(&format!("/api/v1/projects/{}/environments/{eid}", fx.project)).await;
    assert_eq!(detail["state"], "stopped");
    assert_eq!(detail["deployments"].as_array().unwrap().len(), 1);
    // a stopped environment can be deleted
    assert_eq!(fx.owner.delete(&format!("/api/v1/projects/{}/environments/{eid}", fx.project)).await.0, 200);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn protected_environments_and_resource_groups(pool: sqlx::PgPool) {
    let ci = "deploy:\n  script: [deploy]\n  environment: production\n  resource_group: production\n";
    let fx = fixture(pool, &[("README.md", "x\n")]).await;
    // only Maintainers deploy to production
    fx.owner
        .ok_post(
            &format!("/api/v1/projects/{}/protected_environments", fx.project),
            json!({ "name": "production", "deploy_access_level": "maintainer" }),
        )
        .await;
    srv_member(&fx, "dave", "developer").await;
    fx.owner
        .ok_post(
            &format!("/api/v1/projects/{}/protected_branches", fx.project),
            json!({ "name": "main", "push_access_level": "developer" }),
        )
        .await;
    std::fs::write(fx.work.join(".gitlab-ci.yml"), ci).unwrap();
    must(git(&fx.work, &["add", "."]).await);
    must(git(&fx.work, &["commit", "-q", "-m", "ci"]).await);
    must(git(&fx.work, &["push", "-q", &fx.srv.http_url("dave", REPO), "main"]).await);
    wait_jobs(&fx.srv.state).await;
    let p = pipeline(&fx, 1).await;
    let d = job_named(&p, "deploy");
    assert_eq!((d["status"].as_str(), d["failure_reason"].as_str()), (Some("failed"), Some("protected_environment_failure")), "{d}");

    // Maintainers do; one deploy at a time
    commit_file(&fx.work, "a.txt", "1\n", "one").await;
    must(git(&fx.work, &["push", "-q", &fx.srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&fx.srv.state).await;
    commit_file(&fx.work, "a.txt", "2\n", "two").await;
    must(git(&fx.work, &["push", "-q", &fx.srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&fx.srv.state).await;
    // pipeline 3 makes pipeline 2 redundant (canceled): its deploy lets 3's go
    let (p2, p3) = (pipeline(&fx, 2).await, pipeline(&fx, 3).await);
    assert_eq!(job_named(&p2, "deploy")["status"], "canceled");
    assert_eq!(job_named(&p3, "deploy")["status"], "pending", "the canceled job freed the resource group");

    // production is up: a Developer may not stop it, and the list and its page say so
    let deploy = request(&fx).await.expect("pipeline 3's deploy");
    finish(&fx, &deploy, "success").await;
    let mut dave = Client::new(&fx.srv.base);
    dave.login("dave", &password("dave")).await;
    let path = format!("/api/v1/projects/{}/environments", fx.project);
    let envs = dave.ok_get(&path).await;
    let eid = envs[0]["id"].as_i64().unwrap();
    assert_eq!(envs[0]["can_stop"], false, "{envs}");
    assert_eq!(dave.ok_get(&format!("{path}/{eid}")).await["can_stop"], false);
    assert_eq!(dave.post(&format!("{path}/{eid}/stop"), json!({})).await.0, 403);
    assert_eq!(fx.owner.ok_get(&path).await[0]["can_stop"], true);
}

async fn srv_member(fx: &Fx, user: &str, role: &str) {
    fx.srv.user(user, false).await;
    fx.owner.ok_post(&format!("/api/v1/projects/{}/members", fx.project), json!({ "username": user, "access_level": role })).await;
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_resource_group_runs_one_job_at_a_time(pool: sqlx::PgPool) {
    let ci = "a:\n  script: [x]\n  resource_group: db\nb:\n  script: [y]\n  resource_group: db\nc:\n  script: [z]\n";
    let fx = fixture(pool, &[(".gitlab-ci.yml", ci)]).await;
    let p = pipeline(&fx, 1).await;
    assert_eq!(job_named(&p, "a")["status"], "pending");
    assert_eq!(job_named(&p, "b")["status"], "waiting_for_resource");
    assert_eq!(job_named(&p, "c")["status"], "pending");
    let first = request(&fx).await.unwrap();
    let second = request(&fx).await.unwrap();
    let names = [first["job_info"]["name"].clone(), second["job_info"]["name"].clone()];
    assert!(names.contains(&json!("a")) && names.contains(&json!("c")), "{names:?}");
    assert!(request(&fx).await.is_none(), "b waits");
    let a = if first["job_info"]["name"] == "a" { &first } else { &second };
    finish(&fx, a, "success").await;
    assert_eq!(job_named(&pipeline(&fx, 1).await, "b")["status"], "pending");
    let b = request(&fx).await.expect("b runs now");
    assert_eq!(b["job_info"]["name"], "b");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn delayed_jobs_wait_then_run(pool: sqlx::PgPool) {
    let ci = "later:\n  script: [x]\n  when: delayed\n  start_in: 1 hour\nlater2:\n  script: [y]\n  when: delayed\n  start_in: 10 minutes\nlater3:\n  script: [z]\n  when: delayed\n  start_in: 5 minutes\n";
    let fx = fixture(pool, &[(".gitlab-ci.yml", ci)]).await;
    let p = pipeline(&fx, 1).await;
    assert_eq!(p["status"], "scheduled");
    let later = job_named(&p, "later");
    assert_eq!(later["status"], "scheduled");
    let at = chrono::DateTime::parse_from_rfc3339(later["scheduled_at"].as_str().unwrap()).unwrap();
    let wait = at.signed_duration_since(chrono::Utc::now()).num_minutes();
    assert!((58..=60).contains(&wait), "{wait} minutes");
    assert!(request(&fx).await.is_none());
    // its time comes
    sqlx::query("UPDATE ci_builds SET scheduled_at = now() - interval '1 second' WHERE name = 'later'")
        .execute(&fx.srv.state.db)
        .await
        .unwrap();
    forgust_server::ci::sweep(&fx.srv.state).await.unwrap();
    assert_eq!(request(&fx).await.unwrap()["job_info"]["name"], "later");
    // someone runs one now, and holds the other
    let base = format!("/api/v1/projects/{}/jobs", fx.project);
    fx.owner.ok_post(&format!("{base}/{}/play", job_named(&p, "later2")["id"]), json!({})).await;
    assert_eq!(request(&fx).await.unwrap()["job_info"]["name"], "later2");
    let held = fx.owner.ok_post(&format!("{base}/{}/unschedule", job_named(&p, "later3")["id"]), json!({})).await;
    assert_eq!(held["status"], "manual");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn coverage_release_and_failure_cancels(pool: sqlx::PgPool) {
    // no tag pipelines: the release makes a tag
    let ci = "workflow:\n  rules:\n    - if: $CI_COMMIT_TAG\n      when: never\n    - when: always\n  auto_cancel:\n    on_job_failure: all\nstages: [test, release]\ntest:\n  script: [make test]\n  coverage: '/TOTAL.*\\s(\\d+(?:\\.\\d+)?)%/'\nrelease:\n  stage: release\n  script: [echo]\n  release:\n    tag_name: v$CI_PIPELINE_IID.0\n    name: Release $CI_PIPELINE_IID\n    description: Built by $CI_JOB_NAME\n";
    let fx = fixture(pool, &[(".gitlab-ci.yml", ci)]).await;
    let test = request(&fx).await.unwrap();
    log(&fx, &test, "running tests\nTOTAL    120    18    85.50%\n").await;
    finish(&fx, &test, "success").await;
    let p = pipeline(&fx, 1).await;
    assert_eq!(job_named(&p, "test")["coverage"], 85.5);
    assert_eq!(p["coverage"], 85.5);
    let rel = request(&fx).await.unwrap();
    finish(&fx, &rel, "success").await;
    let r = fx.owner.ok_get(&format!("/api/v1/projects/{}/releases/v1.0", fx.project)).await;
    assert_eq!((r["name"].as_str(), r["description"].as_str()), (Some("Release 1"), Some("Built by release")));
    assert!(fx.srv.state.storage.resolve(fx.project, "refs/tags/v1.0").await.unwrap().is_some(), "the tag was created");

    // on_job_failure: all: a failed job cancels the rest
    push_ci(&fx, "workflow:\n  auto_cancel:\n    on_job_failure: all\na:\n  script: [x]\nb:\n  script: [y]\n").await;
    let first = request(&fx).await.unwrap();
    finish(&fx, &first, "failed").await;
    let p = pipeline(&fx, 2).await;
    let other = if first["job_info"]["name"] == "a" { "b" } else { "a" };
    assert_eq!(job_named(&p, other)["status"], "canceled", "{p}");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn coverage_change_on_merge_requests(pool: sqlx::PgPool) {
    let ci = "test:\n  script: [make test]\n  coverage: '/TOTAL.*\\s(\\d+(?:\\.\\d+)?)%/'\n";
    let fx = fixture(pool, &[(".gitlab-ci.yml", ci)]).await;
    let main = request(&fx).await.unwrap();
    log(&fx, &main, "TOTAL    120    19    84.20%\n").await;
    finish(&fx, &main, "success").await;

    must(git(&fx.work, &["checkout", "-q", "-b", "topic"]).await);
    std::fs::write(fx.work.join("t.txt"), "t\n").unwrap();
    must(git(&fx.work, &["add", "."]).await);
    must(git(&fx.work, &["commit", "-q", "-m", "topic"]).await);
    must(git(&fx.work, &["push", "-q", &fx.srv.http_url("olivia", REPO), "topic"]).await);
    wait_jobs(&fx.srv.state).await;
    fx.owner
        .ok_post(&format!("/api/v1/projects/{}/merge_requests", fx.project), json!({ "source_branch": "topic", "title": "Topic" }))
        .await;
    let url = format!("/api/v1/projects/{}/merge_requests/1/coverage_change", fx.project);
    assert_eq!(fx.owner.ok_get(&url).await, json!({ "head": null, "base": null }), "no coverage for the head yet");

    let topic = request(&fx).await.unwrap();
    log(&fx, &topic, "TOTAL    120    18    85.10%\n").await;
    finish(&fx, &topic, "success").await;
    let c = fx.owner.ok_get(&url).await;
    assert_eq!(c, json!({ "head": { "pipeline_iid": 2, "coverage": 85.1 }, "base": { "pipeline_iid": 1, "coverage": 84.2 } }));
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn coverage_badge(pool: sqlx::PgPool) {
    let ci = "test:\n  script: [make test]\n  coverage: '/TOTAL.*\\s(\\d+(?:\\.\\d+)?)%/'\nlint:\n  script: [make lint]\n";
    let fx = fixture(pool, &[(".gitlab-ci.yml", ci), ("docs/badges/main/coverage.svg", "<svg>mine</svg>")]).await;
    let badge = |path: &str| {
        let owner = fx.owner.clone();
        let path = path.to_string();
        async move {
            let (st, body) = owner.get_bytes(&path).await;
            (st, String::from_utf8(body).unwrap_or_default())
        }
    };
    let url = format!("/{REPO}/badges/main/coverage.svg");
    let (st, svg) = badge(&url).await;
    assert_eq!(st, 200);
    assert!(svg.starts_with("<svg") && svg.contains("unknown"), "no successful pipeline yet: {svg}");

    for _ in 0..2 {
        let job = request(&fx).await.unwrap();
        if job["job_info"]["name"] == "test" {
            log(&fx, &job, "TOTAL    120    19    84.20%\n").await;
        }
        finish(&fx, &job, "success").await;
    }
    let (_, svg) = badge(&url).await;
    assert!(svg.contains("84.20%") && svg.contains("#dfb317"), "{svg}");
    // GitLab's other address, one job, and the badge's own options
    let (_, svg) = badge(&format!("/{REPO}/-/badges/main/coverage.svg?job=test&key_text=unit&min_medium=90")).await;
    assert!(svg.contains("84.20%") && svg.contains(">unit<") && svg.contains("#e05d44"), "{svg}");
    let (_, svg) = badge(&format!("{url}?job=lint")).await;
    assert!(svg.contains("unknown"), "a job without coverage: {svg}");
    let (_, svg) = badge(&format!("/{REPO}/badges/nope/coverage.svg")).await;
    assert!(svg.contains("unknown"), "a ref without pipelines: {svg}");
    // a private project's badge is not for everyone
    assert_eq!(Client::new(&fx.srv.base).get_bytes(&url).await.0, 404);
    assert_eq!(badge("/acme/platform/nope/badges/main/coverage.svg").await.0, 404);
    // a file of that name is still the file
    let (st, file) = badge(&format!("/{REPO}/-/raw/main/docs/badges/main/coverage.svg")).await;
    assert_eq!((st, file.as_str()), (200, "<svg>mine</svg>"));
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn child_pipelines_and_strategy_depend(pool: sqlx::PgPool) {
    let ci = "child:\n  trigger:\n    include: ci/child.yml\n    strategy: depend\n  variables:\n    FROM_PARENT: hello\n";
    let child = "unit:\n  script: [make unit]\n";
    let fx = fixture(pool, &[(".gitlab-ci.yml", ci), ("ci/child.yml", child)]).await;
    let p = pipeline(&fx, 1).await;
    let bridge = job_named(&p, "child");
    assert_eq!((bridge["bridge"].as_bool(), bridge["status"].as_str()), (Some(true), Some("running")), "{bridge}");
    let down = &bridge["downstream"];
    assert_eq!((down["iid"].as_i64(), down["source"].as_str()), (Some(2), Some("parent_pipeline")), "{bridge}");
    let job = request(&fx).await.expect("the child's job");
    assert_eq!(job["job_info"]["name"], "unit");
    assert_eq!(var(&job, "FROM_PARENT").as_deref(), Some("hello"));
    assert_eq!(var(&job, "CI_PIPELINE_SOURCE").as_deref(), Some("parent_pipeline"));
    assert_eq!(var(&job, "CI_PARENT_PIPELINE_ID").as_deref(), Some(p["id"].to_string().as_str()));
    let childp = pipeline(&fx, 2).await;
    assert_eq!(childp["upstream"]["iid"], 1);
    // the list says whose child it is: the list page shows it under its parent
    let list = fx.owner.ok_get(&format!("/api/v1/projects/{}/pipelines", fx.project)).await;
    let parents: Vec<(Option<i64>, Option<i64>)> =
        list.as_array().unwrap().iter().map(|p| (p["iid"].as_i64(), p["parent_iid"].as_i64())).collect();
    assert_eq!(parents, [(Some(2), Some(1)), (Some(1), None)], "{list}");
    finish(&fx, &job, "success").await;
    let p = pipeline(&fx, 1).await;
    assert_eq!(job_named(&p, "child")["status"], "success");
    assert_eq!(p["status"], "success");

    // canceling the parent cancels the child, and the bridge ends canceled once
    // the child's running job stops (a bridge has no runner to report it)
    push_ci(&fx, &format!("{ci}# again\n")).await;
    let job = request(&fx).await.expect("the second child's job");
    let p = pipeline(&fx, 3).await;
    fx.owner.ok_post(&format!("/api/v1/projects/{}/pipelines/3/cancel", fx.project), json!({})).await;
    let childp = pipeline(&fx, 4).await;
    assert_eq!((childp["upstream"]["iid"].as_i64(), childp["status"].as_str()), (Some(3), Some("running")), "{childp}");
    assert_eq!(job_named(&childp, "unit")["status"], "canceling");
    finish(&fx, &job, "failed").await;
    let childp = pipeline(&fx, 4).await;
    assert_eq!(childp["status"], "canceled", "{childp}");
    let p2 = pipeline(&fx, 3).await;
    assert_eq!((job_named(&p2, "child")["status"].as_str(), p2["status"].as_str()), (Some("canceled"), Some("canceled")), "{p} {p2}");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn multi_project_pipelines(pool: sqlx::PgPool) {
    let fx = fixture(pool, &[("README.md", "x\n")]).await;
    // a second project with its own config
    let g = fx.owner.ok_post("/api/v1/groups", json!({ "name": "Other", "path": "other" })).await;
    let two = fx.owner.ok_post("/api/v1/projects", json!({ "name": "Two", "path": "two", "namespace_id": g["id"] })).await;
    let w2 = fx.srv.work_dir("two");
    must(git(&w2, &["init", "-q", "-b", "main"]).await);
    std::fs::write(w2.join(".gitlab-ci.yml"), "downstream:\n  script: [echo $UPSTREAM_VAR]\n").unwrap();
    must(git(&w2, &["add", "."]).await);
    must(git(&w2, &["commit", "-q", "-m", "ci"]).await);
    // no pipeline for this push: the config arrives with the push but is checked later
    must(git(&w2, &["push", "-q", &fx.srv.http_url("olivia", "other/two"), "main"]).await);
    wait_jobs(&fx.srv.state).await;
    push_ci(&fx, "bridge:\n  trigger: other/two\n  variables:\n    UPSTREAM_VAR: hi\n").await;
    let p = pipeline(&fx, 1).await;
    let b = job_named(&p, "bridge");
    assert_eq!(b["status"], "success", "without strategy: depend, the bridge succeeds once the pipeline exists");
    assert_eq!(b["downstream"]["project_path"], "other/two");
    let dp = fx.owner.ok_get(&format!("/api/v1/projects/{}/pipelines/{}", two["id"], b["downstream"]["iid"])).await;
    assert_eq!(dp["source"], "pipeline");
    assert_eq!(dp["upstream"]["project_path"], REPO);

    // someone who cannot run pipelines there: the bridge fails
    srv_member(&fx, "dave", "developer").await;
    fx.owner
        .ok_post(
            &format!("/api/v1/projects/{}/protected_branches", fx.project),
            json!({ "name": "main", "push_access_level": "developer" }),
        )
        .await;
    commit_file(&fx.work, "x.txt", "x\n", "dave's").await;
    must(git(&fx.work, &["push", "-q", &fx.srv.http_url("dave", REPO), "main"]).await);
    wait_jobs(&fx.srv.state).await;
    let p = pipeline(&fx, 2).await;
    let b = job_named(&p, "bridge");
    assert_eq!((b["status"].as_str(), b["failure_reason"].as_str()), (Some("failed"), Some("downstream_bridge_project_not_found")), "{b}");

    // an administrator's pipeline runs what the repository says: it reaches
    // other projects with their memberships, not their powers
    fx.srv.user("adam", true).await;
    commit_file(&fx.work, "y.txt", "y\n", "adam's").await;
    must(git(&fx.work, &["push", "-q", &fx.srv.http_url("adam", REPO), "main"]).await);
    wait_jobs(&fx.srv.state).await;
    let p = pipeline(&fx, 3).await;
    let b = job_named(&p, "bridge");
    assert_eq!((b["status"].as_str(), b["failure_reason"].as_str()), (Some("failed"), Some("downstream_bridge_project_not_found")), "{b}");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn id_tokens_are_signed_jwts(pool: sqlx::PgPool) {
    use base64::Engine;
    let ci = "deploy:\n  script: [x]\n  environment: production\n  id_tokens:\n    AWS_TOKEN:\n      aud: https://sts.amazonaws.com\n";
    let fx = fixture(pool, &[(".gitlab-ci.yml", ci)]).await;
    let job = request(&fx).await.unwrap();
    let jwt = var(&job, "AWS_TOKEN").expect("the token variable");
    let masked = job["variables"].as_array().unwrap().iter().find(|v| v["key"] == "AWS_TOKEN").unwrap()["masked"].clone();
    assert_eq!(masked, true);
    let parts: Vec<&str> = jwt.split('.').collect();
    let dec = |s: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s).unwrap();
    let head: Value = serde_json::from_slice(&dec(parts[0])).unwrap();
    let claims: Value = serde_json::from_slice(&dec(parts[1])).unwrap();
    assert_eq!(head["alg"], "ES256");
    assert_eq!(claims["aud"], "https://sts.amazonaws.com");
    assert_eq!(claims["iss"], fx.srv.base);
    assert_eq!(claims["sub"], format!("project_path:{REPO}:ref_type:branch:ref:main"));
    assert_eq!((claims["project_path"].as_str(), claims["user_login"].as_str()), (Some(REPO), Some("olivia")));
    assert_eq!((claims["environment"].as_str(), claims["deployment_tier"].as_str()), (Some("production"), Some("production")));
    // the signature checks out against the published key
    let disco: Value = reqwest::get(format!("{}/.well-known/openid-configuration", fx.srv.base)).await.unwrap().json().await.unwrap();
    assert_eq!(disco["issuer"], fx.srv.base);
    let jwks: Value = reqwest::get(disco["jwks_uri"].as_str().unwrap()).await.unwrap().json().await.unwrap();
    let k = &jwks["keys"][0];
    assert_eq!(k["kid"], head["kid"]);
    let mut point = vec![4u8];
    point.extend(dec(k["x"].as_str().unwrap()));
    point.extend(dec(k["y"].as_str().unwrap()));
    let key = ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_FIXED, point);
    key.verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &dec(parts[2])).expect("a valid signature");
    assert!(key.verify(format!("{}.{}x", parts[0], parts[1]).as_bytes(), &dec(parts[2])).is_err());
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn components_inputs_and_include_rules(pool: sqlx::PgPool) {
    let fx = fixture(pool, &[("README.md", "x\n")]).await;
    // a component project with a release
    let g = fx.owner.ok_post("/api/v1/groups", json!({ "name": "Components", "path": "components" })).await;
    let comp = fx.owner.ok_post("/api/v1/projects", json!({ "name": "Build", "path": "build", "namespace_id": g["id"] })).await;
    let wc = fx.srv.work_dir("comp");
    must(git(&wc, &["init", "-q", "-b", "main"]).await);
    std::fs::create_dir_all(wc.join("templates")).unwrap();
    std::fs::write(
        wc.join("templates/compile.yml"),
        "spec:\n  inputs:\n    lang:\n      options: [rust, go]\n    stage:\n      default: test\n---\n\"compile-$[[ inputs.lang ]]\":\n  stage: $[[ inputs.stage ]]\n  script:\n    - echo $[[ inputs.lang ]]\n",
    )
    .unwrap();
    must(git(&wc, &["add", "."]).await);
    must(git(&wc, &["commit", "-q", "-m", "component"]).await);
    must(git(&wc, &["push", "-q", &fx.srv.http_url("olivia", "components/build"), "main"]).await);
    wait_jobs(&fx.srv.state).await;
    fx.owner
        .ok_post(&format!("/api/v1/projects/{}/releases", comp["id"]), json!({ "tag_name": "v1.0.0", "ref": "main", "name": "v1" }))
        .await;
    let host = fx.srv.host();
    let ci = format!(
        "include:\n  - component: {host}/components/build/compile@v1.0.0\n    inputs:\n      lang: rust\n  - component: $CI_SERVER_FQDN/components/build/compile@~latest\n    inputs:\n      lang: go\n      stage: build\n  - local: extra.yml\n    rules:\n      - if: $CI_COMMIT_BRANCH == \"nope\"\n  - local: kept.yml\n    rules:\n      - exists: [README.md]\nstages: [build, test]\n"
    );
    std::fs::write(fx.work.join("extra.yml"), "extra:\n  script: [x]\n").unwrap();
    std::fs::write(fx.work.join("kept.yml"), "kept:\n  script: [x]\n").unwrap();
    std::fs::write(fx.work.join(".gitlab-ci.yml"), ci).unwrap();
    must(git(&fx.work, &["add", "."]).await);
    must(git(&fx.work, &["commit", "-q", "-m", "components"]).await);
    must(git(&fx.work, &["push", "-q", &fx.srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&fx.srv.state).await;
    let p = pipeline(&fx, 1).await;
    assert!(p["yaml_errors"].is_null(), "{p}");
    let mut names: Vec<(String, String)> = p["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|j| (j["name"].as_str().unwrap().to_string(), j["stage"].as_str().unwrap().to_string()))
        .collect();
    names.sort();
    assert_eq!(names, vec![("compile-go".into(), "build".into()), ("compile-rust".into(), "test".into()), ("kept".into(), "test".into())]);
    // a bad input is an error on the pipeline
    push_ci(&fx, &format!("include:\n  - component: {host}/components/build/compile@v1.0.0\n    inputs:\n      lang: java\n")).await;
    let p = pipeline(&fx, 2).await;
    assert!(p["yaml_errors"].as_str().unwrap_or("").contains("options"), "{p}");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn compare_to_and_exists_in_another_project(pool: sqlx::PgPool) {
    let fx = fixture(pool, &[("README.md", "x\n"), ("src/a.rs", "a\n")]).await;
    let g = fx.owner.ok_post("/api/v1/groups", json!({ "name": "Shared", "path": "shared" })).await;
    fx.owner.ok_post("/api/v1/projects", json!({ "name": "Conf", "path": "conf", "namespace_id": g["id"] })).await;
    let ws = fx.srv.work_dir("conf");
    must(git(&ws, &["init", "-q", "-b", "main"]).await);
    std::fs::write(ws.join("deploy.toml"), "x\n").unwrap();
    must(git(&ws, &["add", "."]).await);
    must(git(&ws, &["commit", "-q", "-m", "conf"]).await);
    must(git(&ws, &["push", "-q", &fx.srv.http_url("olivia", "shared/conf"), "main"]).await);
    wait_jobs(&fx.srv.state).await;
    let ci = "src:\n  script: [x]\n  rules:\n    - changes:\n        paths: [src/**]\n        compare_to: refs/heads/main\ndocs:\n  script: [x]\n  rules:\n    - changes:\n        paths: [docs/**]\n        compare_to: refs/heads/main\nshared:\n  script: [x]\n  rules:\n    - exists:\n        paths: [deploy.toml]\n        project: shared/conf\nmissing:\n  script: [x]\n  rules:\n    - exists:\n        paths: [nope.toml]\n        project: shared/conf\n        ref: main\n";
    push_ci(&fx, ci).await;
    must(git(&fx.work, &["checkout", "-q", "-b", "feature"]).await);
    commit_file(&fx.work, "src/b.rs", "b\n", "feature work").await;
    must(git(&fx.work, &["push", "-q", &fx.srv.http_url("olivia", REPO), "feature"]).await);
    wait_jobs(&fx.srv.state).await;
    let list = fx.owner.ok_get(&format!("/api/v1/projects/{}/pipelines?ref=feature", fx.project)).await;
    let iid = list.as_array().unwrap()[0]["iid"].as_i64().unwrap();
    let p = pipeline(&fx, iid).await;
    let mut names: Vec<&str> = p["jobs"].as_array().unwrap().iter().map(|j| j["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(names, vec!["shared", "src"], "{p}");
}

async fn upload_archive(fx: &Fx, job: &Value) {
    let form = reqwest::multipart::Form::new().part("file", reqwest::multipart::Part::bytes(b"PK zip".to_vec()).file_name("artifacts.zip"));
    let r = reqwest::Client::new()
        .post(format!("{}/api/v4/jobs/{}/artifacts?artifact_format=zip&artifact_type=archive", fx.srv.base, job["id"]))
        .header("JOB-TOKEN", job["token"].as_str().unwrap())
        .multipart(form)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CREATED);
}

async fn download(fx: &Fx, dep_id: &Value, token: &Value) -> StatusCode {
    reqwest::Client::new()
        .get(format!("{}/api/v4/jobs/{dep_id}/artifacts", fx.srv.base))
        .header("JOB-TOKEN", token.as_str().unwrap())
        .send()
        .await
        .unwrap()
        .status()
}

async fn request_with(fx: &Fx, runner: &str) -> Option<Value> {
    let r = reqwest::Client::new()
        .post(format!("{}/api/v4/jobs/request", fx.srv.base))
        .json(&json!({ "token": runner, "system_id": "s_k2", "info": { "version": "19.5.3", "executor": "docker" } }))
        .send()
        .await
        .unwrap();
    if r.status() == StatusCode::CREATED { Some(r.json().await.unwrap()) } else { None }
}

/// `needs:pipeline` (a child takes its parent's artifacts) and `needs:project`
/// (another project's latest on a ref, for who may read it).
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn needs_from_other_pipelines_and_projects(pool: sqlx::PgPool) {
    let ci = "stages: [build, child]\ngen:\n  stage: build\n  script: [make]\n  artifacts:\n    paths: [out/]\nchild:\n  stage: child\n  trigger:\n    include: ci/child.yml\n  variables:\n    PARENT_PIPELINE_ID: $CI_PIPELINE_ID\n";
    let child = "use:\n  needs:\n    - pipeline: $PARENT_PIPELINE_ID\n      job: gen\n  script: [cat out/x]\n";
    let fx = fixture(pool, &[(".gitlab-ci.yml", ci), ("ci/child.yml", child)]).await;
    let gen_job = request(&fx).await.expect("gen");
    upload_archive(&fx, &gen_job).await;
    finish(&fx, &gen_job, "success").await;
    wait_jobs(&fx.srv.state).await;
    let used = request(&fx).await.expect("the child's job");
    assert_eq!(used["job_info"]["name"], "use");
    let deps = used["dependencies"].as_array().unwrap();
    assert_eq!((deps.len(), deps[0]["id"].clone(), deps[0]["name"].as_str()), (1, gen_job["id"].clone(), Some("gen")), "{deps:?}");
    assert!(deps[0]["artifacts_file"]["filename"].is_string(), "{deps:?}");
    assert_eq!(download(&fx, &gen_job["id"], &used["token"]).await, StatusCode::OK, "from the parent pipeline");
    finish(&fx, &used, "success").await;

    // another project of the owner's: the latest `gen` on main
    let sub = fx.owner.ok_get("/api/v1/groups/acme%2Fplatform").await["id"].as_i64().unwrap();
    let web =
        fx.owner.ok_post("/api/v1/projects", json!({ "namespace_id": sub, "name": "Web", "path": "web" })).await["id"].as_i64().unwrap();
    let web_runner = fx.owner.ok_post(&format!("/api/v1/projects/{web}/runners"), json!({ "description": "web" })).await["token"]
        .as_str()
        .unwrap()
        .to_string();
    let wci = "site:\n  needs:\n    - project: acme/platform/api\n      job: gen\n      ref: main\n    - project: acme/platform/api\n      job: nope\n      ref: main\n  script: [x]\n";
    // api lets web's jobs in (its job token allowlist: on by default)
    let api_id = fx.owner.ok_get("/api/v1/projects/acme%2Fplatform%2Fapi").await["id"].as_i64().unwrap();
    fx.owner.ok_post(&format!("/api/v1/projects/{api_id}/job_token_allowlist"), json!({ "project": "acme/platform/web" })).await;
    let wwork = fx.srv.work_dir("web");
    must(git(&wwork, &["init", "-q", "-b", "main"]).await);
    std::fs::write(wwork.join(".gitlab-ci.yml"), wci).unwrap();
    must(git(&wwork, &["add", "."]).await);
    must(git(&wwork, &["commit", "-q", "-m", "ci"]).await);
    must(git(&wwork, &["push", "-q", &fx.srv.http_url("olivia", "acme/platform/web"), "main"]).await);
    wait_jobs(&fx.srv.state).await;
    let site = request_with(&fx, &web_runner).await.expect("web's job");
    let deps = site["dependencies"].as_array().unwrap();
    assert_eq!(
        deps.iter().map(|d| d["id"].clone()).collect::<Vec<_>>(),
        vec![gen_job["id"].clone()],
        "a missing job is left out: {deps:?}"
    );
    assert_eq!(download(&fx, &gen_job["id"], &site["token"]).await, StatusCode::OK);

    // someone who cannot read it gets nothing from it
    let eve = fx.srv.user("eve", false).await;
    let eve_p = eve.ok_post("/api/v1/projects", json!({ "name": "Tool", "path": "tool" })).await["id"].as_i64().unwrap();
    let eve_runner = eve.ok_post(&format!("/api/v1/projects/{eve_p}/runners"), json!({ "description": "eve" })).await["token"]
        .as_str()
        .unwrap()
        .to_string();
    let ework = fx.srv.work_dir("eve");
    must(git(&ework, &["init", "-q", "-b", "main"]).await);
    std::fs::write(ework.join(".gitlab-ci.yml"), "steal:\n  needs: [{project: acme/platform/api, job: gen, ref: main}]\n  script: [x]\n")
        .unwrap();
    must(git(&ework, &["add", "."]).await);
    must(git(&ework, &["commit", "-q", "-m", "ci"]).await);
    must(git(&ework, &["push", "-q", &fx.srv.http_url("eve", "eve/tool"), "main"]).await);
    wait_jobs(&fx.srv.state).await;
    let steal = request_with(&fx, &eve_runner).await.expect("eve's job");
    assert!(steal["dependencies"].as_array().unwrap().is_empty(), "{steal}");
    assert_eq!(download(&fx, &gen_job["id"], &steal["token"]).await, StatusCode::FORBIDDEN);
}

/// A zip of `files`, as `git archive` writes it (deflated entries).
async fn zip_of(dir: &std::path::Path, files: &[(&str, &str)]) -> Vec<u8> {
    must(git(dir, &["init", "-q", "-b", "main"]).await);
    for (path, content) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }
    must(git(dir, &["add", "."]).await);
    must(git(dir, &["commit", "-q", "-m", "site"]).await);
    let out =
        tokio::process::Command::new("git").args(["-C", dir.to_str().unwrap(), "archive", "--format=zip", "HEAD"]).output().await.unwrap();
    assert!(out.status.success());
    out.stdout
}

/// Pages: a passing `pages` job's `public/` becomes the project's
/// site on `<namespace>.<pages domain>`, for public projects, with its own
/// headers and nothing outside the published folder.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn pages_sites(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| {
        c.ci.long_poll_secs = 1;
        c.pages.domain = "pages.test".into();
        c.pages.http = true;
    })
    .await;
    let owner = srv.user("olivia", false).await;
    let (org, sub, project) = org_project(&owner).await;
    for g in [org, sub] {
        owner.ok_put(&format!("/api/v1/groups/{g}"), json!({ "name": format!("g{g}"), "description": "", "visibility": "public" })).await;
    }
    owner.ok_put(&format!("/api/v1/projects/{project}"), json!({ "name": "api", "description": "", "visibility": "public" })).await;
    let runner = owner.ok_post(&format!("/api/v1/projects/{project}/runners"), json!({ "description": "fake" })).await["token"]
        .as_str()
        .unwrap()
        .to_string();
    let work = srv.work_dir("pages");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    std::fs::write(work.join(".gitlab-ci.yml"), "pages:\n  script: [make site]\n  artifacts:\n    paths: [public]\n").unwrap();
    must(git(&work, &["add", "."]).await);
    must(git(&work, &["commit", "-q", "-m", "ci"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&srv.state).await;
    let fx = Fx { srv, owner, project, work, runner };

    let job = request(&fx).await.expect("the pages job");
    assert_eq!(var(&job, "CI_PAGES_URL").as_deref(), Some("http://acme.pages.test/platform/api"));
    let zip = zip_of(
        &fx.srv.work_dir("site"),
        &[
            ("public/index.html", "<h1>home</h1>"),
            ("public/about/index.html", "about"),
            ("public/style.css", "h1{}"),
            ("public/404.html", "custom 404"),
            ("secret.txt", "not published"),
        ],
    )
    .await;
    let form = reqwest::multipart::Form::new().part("file", reqwest::multipart::Part::bytes(zip).file_name("artifacts.zip"));
    let r = reqwest::Client::new()
        .post(format!("{}/api/v4/jobs/{}/artifacts?artifact_format=zip&artifact_type=archive&expire_in=1+day", fx.srv.base, job["id"]))
        .header("JOB-TOKEN", job["token"].as_str().unwrap())
        .multipart(form)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CREATED);
    finish(&fx, &job, "success").await;
    let info = fx.owner.ok_get(&format!("/api/v1/projects/{project}/pages")).await;
    assert_eq!(
        (info["url"].as_str(), info["deployment"]["publish"].as_str()),
        (Some("http://acme.pages.test/platform/api/"), Some("public"))
    );
    let kept: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT expire_at FROM ci_job_artifacts WHERE build_id = $1 AND file_type = 'archive'")
            .bind(job["id"].as_i64().unwrap())
            .fetch_one(&fx.srv.state.db)
            .await
            .unwrap();
    assert!(kept.is_none(), "the site's archive does not expire");

    let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let get = |host: &'static str, path: &'static str| {
        let req = http.get(format!("{}{path}", fx.srv.base)).header("host", host);
        async move { req.send().await.unwrap() }
    };
    let r = get("acme.pages.test", "/platform/api/").await;
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["content-type"], "text/html");
    assert!(r.headers().get("set-cookie").is_none() && r.headers().get("content-security-policy").is_none(), "{:?}", r.headers());
    assert_eq!(r.text().await.unwrap(), "<h1>home</h1>");
    for (path, to) in [("/platform/api", "/platform/api/"), ("/platform/api/about", "/platform/api/about/")] {
        let r = get("acme.pages.test", path).await;
        assert_eq!((r.status().as_u16(), r.headers()["location"].to_str().unwrap()), (301, to), "{path}");
    }
    assert_eq!(get("acme.pages.test", "/platform/api/about/").await.text().await.unwrap(), "about");
    assert_eq!(get("ACME.pages.test:8080", "/platform/api/style.css").await.headers()["content-type"], "text/css");
    let r = get("acme.pages.test", "/platform/api/nope").await;
    assert_eq!((r.status().as_u16(), r.text().await.unwrap()), (404, "custom 404".to_string()));
    // nothing outside the published folder
    for path in ["/platform/api/%2e%2e/secret.txt", "/platform/api/../secret.txt", "/platform/secret.txt"] {
        let r = get("acme.pages.test", path).await;
        assert!(r.status() == 404 || r.status() == 400, "{path}: {}", r.status());
    }
    assert_eq!(http.post(format!("{}/platform/api/", fx.srv.base)).header("host", "acme.pages.test").send().await.unwrap().status(), 405);
    // other hosts are Forgust's own pages
    let app = get("x.acme.pages.test", "/api/v1/setup").await;
    assert!(app.status() == 200 && app.text().await.unwrap().contains("needs_setup"), "not a site: Forgust's API answers");

    // a private project's site is not served; removing takes it down
    fx.owner.ok_put(&format!("/api/v1/projects/{project}"), json!({ "name": "api", "description": "", "visibility": "private" })).await;
    assert_eq!(get("acme.pages.test", "/platform/api/").await.status(), 404);
    fx.owner.ok_put(&format!("/api/v1/projects/{project}"), json!({ "name": "api", "description": "", "visibility": "public" })).await;
    assert_eq!(get("acme.pages.test", "/platform/api/").await.status(), 200);
    assert_eq!(fx.owner.delete(&format!("/api/v1/projects/{project}/pages")).await.0, 200);
    assert_eq!(get("acme.pages.test", "/platform/api/").await.status(), 404);
}

/// A job refused once it is ready (its user may not deploy to the protected
/// environment) has ended: the jobs after it go on, skipped or, for
/// `when: on_failure`, run, and the pipeline finishes instead of waiting.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_refused_deploy_does_not_strand_the_jobs_after_it(pool: sqlx::PgPool) {
    let ci = "stages: [deploy, check]\ndeploy:\n  stage: deploy\n  script: [deploy]\n  environment: production\nsmoke:\n  stage: check\n  script: [smoke]\nalert:\n  stage: check\n  script: [alert]\n  when: on_failure\n";
    let fx = fixture(pool, &[("README.md", "x\n")]).await;
    fx.owner
        .ok_post(
            &format!("/api/v1/projects/{}/protected_environments", fx.project),
            json!({ "name": "production", "deploy_access_level": "maintainer" }),
        )
        .await;
    srv_member(&fx, "dave", "developer").await;
    fx.owner
        .ok_post(
            &format!("/api/v1/projects/{}/protected_branches", fx.project),
            json!({ "name": "main", "push_access_level": "developer" }),
        )
        .await;
    std::fs::write(fx.work.join(".gitlab-ci.yml"), ci).unwrap();
    must(git(&fx.work, &["add", "."]).await);
    must(git(&fx.work, &["commit", "-q", "-m", "ci"]).await);
    must(git(&fx.work, &["push", "-q", &fx.srv.http_url("dave", REPO), "main"]).await);
    wait_jobs(&fx.srv.state).await;
    let p = pipeline(&fx, 1).await;
    assert_eq!(job_named(&p, "deploy")["failure_reason"], "protected_environment_failure", "{p}");
    assert_eq!(job_named(&p, "smoke")["status"], "skipped", "{p}");
    assert_eq!(job_named(&p, "alert")["status"], "pending", "{p}");
    assert_eq!(p["status"], "running", "{p}");
    // and it ends with the last of them
    let alert = request(&fx).await.expect("the on_failure job runs");
    assert_eq!(alert["job_info"]["name"], "alert");
    finish(&fx, &alert, "success").await;
    assert_eq!(pipeline(&fx, 1).await["status"], "failed");
}

/// The job next in a resource group's queue may be refused when its turn
/// comes (its user may no longer deploy there): the group passes on to the
/// job after it rather than staying with nobody.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_refused_job_passes_its_resource_group_on(pool: sqlx::PgPool) {
    let ci = "deploy:\n  script: [deploy]\n  environment: production\n  resource_group: production\n";
    let fx = fixture(pool, &[(".gitlab-ci.yml", ci)]).await;
    let first = request(&fx).await.expect("the first deploy runs");
    fx.owner
        .ok_post(
            &format!("/api/v1/projects/{}/protected_environments", fx.project),
            json!({ "name": "production", "deploy_access_level": "maintainer" }),
        )
        .await;
    srv_member(&fx, "dave", "maintainer").await;
    // a deploy by dave, then one by olivia, wait for it (other branches: not redundant)
    must(git(&fx.work, &["checkout", "-q", "-b", "by-dave"]).await);
    commit_file(&fx.work, "d.txt", "d\n", "dave").await;
    must(git(&fx.work, &["push", "-q", &fx.srv.http_url("dave", REPO), "by-dave"]).await);
    wait_jobs(&fx.srv.state).await;
    must(git(&fx.work, &["checkout", "-q", "-b", "by-olivia", "main"]).await);
    commit_file(&fx.work, "o.txt", "o\n", "olivia").await;
    must(git(&fx.work, &["push", "-q", &fx.srv.http_url("olivia", REPO), "by-olivia"]).await);
    wait_jobs(&fx.srv.state).await;
    assert_eq!(job_named(&pipeline(&fx, 2).await, "deploy")["status"], "waiting_for_resource");
    assert_eq!(job_named(&pipeline(&fx, 3).await, "deploy")["status"], "waiting_for_resource");
    // dave may no longer deploy there when his turn comes
    fx.owner.ok_post(&format!("/api/v1/projects/{}/members", fx.project), json!({ "username": "dave", "access_level": "developer" })).await;
    finish(&fx, &first, "success").await;
    let p2 = pipeline(&fx, 2).await;
    assert_eq!(job_named(&p2, "deploy")["failure_reason"], "protected_environment_failure", "{p2}");
    assert_eq!(job_named(&pipeline(&fx, 3).await, "deploy")["status"], "pending", "the group went on to the next job");
}

async fn artifacts_status(c: &Client, project: i64, job: i64) -> u16 {
    c.get_bytes(&format!("/api/v1/projects/{project}/jobs/{job}/artifacts")).await.0
}

/// `artifacts:access` (and the older `artifacts:public: false`): whoever may
/// read the code sees the job, but downloads only what it allows; the job
/// page does not offer an archive they cannot download.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn artifacts_access_limits_who_downloads(pool: sqlx::PgPool) {
    let job = |name: &str, extra: &str| format!("{name}:\n  script: [make]\n  artifacts:\n    paths: [out/]\n{extra}");
    let ci =
        [job("open", ""), job("team", "    access: developer\n"), job("older", "    public: false\n"), job("nobody", "    access: none\n")]
            .concat();
    let fx = fixture(pool, &[(".gitlab-ci.yml", &ci)]).await;
    for _ in 0..4 {
        let j = request(&fx).await.expect("a job");
        upload_archive(&fx, &j).await;
        finish(&fx, &j, "success").await;
    }
    let rita = fx.srv.user("rita", false).await;
    let dave = fx.srv.user("dave", false).await;
    for (who, level) in [("rita", "reporter"), ("dave", "developer")] {
        fx.owner.ok_post(&format!("/api/v1/projects/{}/members", fx.project), json!({ "username": who, "access_level": level })).await;
    }
    let p = pipeline(&fx, 1).await;
    let id = |name: &str| job_named(&p, name)["id"].as_i64().unwrap();
    for (name, reporter, developer, owner) in
        [("open", 200, 200, 200), ("team", 403, 200, 200), ("older", 403, 200, 200), ("nobody", 403, 403, 403)]
    {
        assert_eq!(artifacts_status(&rita, fx.project, id(name)).await, reporter, "{name}, a Reporter");
        assert_eq!(artifacts_status(&dave, fx.project, id(name)).await, developer, "{name}, a Developer");
        assert_eq!(artifacts_status(&fx.owner, fx.project, id(name)).await, owner, "{name}, the Owner");
    }
    let offered = |v: &Value| v["artifacts"].as_array().unwrap().iter().any(|a| a["file_type"] == "archive");
    let page = |name: &str| format!("/api/v1/projects/{}/jobs/{}", fx.project, id(name));
    assert!(offered(&rita.ok_get(&page("open")).await));
    assert!(!offered(&rita.ok_get(&page("team")).await), "not offered to a Reporter");
    assert!(offered(&dave.ok_get(&page("team")).await));
}

async fn finish_with(fx: &Fx, job: &Value, state: &str, exit_code: i32) {
    let r = reqwest::Client::new()
        .put(format!("{}/api/v4/jobs/{}", fx.srv.base, job["id"]))
        .json(&json!({ "token": job["token"], "state": state, "exit_code": exit_code }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    wait_jobs(&fx.srv.state).await;
}

/// A failed attempt that is retried is not the job's failure yet: it cancels
/// nothing (`auto_cancel:on_job_failure`), and what its exit code allowed
/// (`allow_failure:exit_codes`) does not carry over to the next attempt.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_retried_attempt_is_not_the_jobs_failure(pool: sqlx::PgPool) {
    let ci = "workflow:\n  auto_cancel:\n    on_job_failure: all\nstages: [test, later]\nflaky:\n  stage: test\n  script: [x]\n  retry:\n    max: 1\n    exit_codes: [137]\nlater:\n  stage: later\n  script: [y]\n";
    let fx = fixture(pool, &[(".gitlab-ci.yml", ci)]).await;
    let first = request(&fx).await.expect("flaky runs");
    finish_with(&fx, &first, "failed", 137).await;
    let p = pipeline(&fx, 1).await;
    assert_eq!(job_named(&p, "later")["status"], "created", "nothing canceled: {p}");
    let second = request(&fx).await.expect("the retry runs");
    assert_eq!(second["job_info"]["name"], "flaky");
    finish(&fx, &second, "success").await;
    assert_eq!(job_named(&pipeline(&fx, 1).await, "later")["status"], "pending");
    let later = request(&fx).await.expect("later runs");
    assert_eq!(later["job_info"]["name"], "later");
    finish(&fx, &later, "success").await;
    assert_eq!(pipeline(&fx, 1).await["status"], "success");

    // killed (137), allowed to fail and retried; the retry fails otherwise: a failure
    push_ci(&fx, "stages: [test, later]\nflaky:\n  stage: test\n  script: [x]\n  retry:\n    max: 1\n    exit_codes: [137]\n  allow_failure:\n    exit_codes: [137]\nlater:\n  stage: later\n  script: [y]\n").await;
    let first = request(&fx).await.expect("flaky runs");
    finish_with(&fx, &first, "failed", 137).await;
    let second = request(&fx).await.expect("the retry runs");
    assert_eq!(second["job_info"]["name"], "flaky");
    finish_with(&fx, &second, "failed", 1).await;
    let p = pipeline(&fx, 2).await;
    let flaky = job_named(&p, "flaky");
    assert_eq!((flaky["status"].as_str(), flaky["allow_failure"].as_bool()), (Some("failed"), Some(false)), "{p}");
    assert_eq!(job_named(&p, "later")["status"], "skipped", "{p}");
    assert_eq!(p["status"], "failed", "{p}");
}

/// A group's list says how each project is doing in one request: its open
/// merge requests and the latest pipeline of its default branch (not another
/// branch's); an archived project is left out.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_groups_project_states_come_in_one_request(pool: sqlx::PgPool) {
    let fx = fixture(pool, &[(".gitlab-ci.yml", "build:\n  script: [make]\n")]).await;
    must(git(&fx.work, &["checkout", "-q", "-b", "feature"]).await);
    commit_file(&fx.work, "f.txt", "f\n", "feature").await;
    must(git(&fx.work, &["push", "-q", &fx.srv.http_url("olivia", REPO), "feature"]).await);
    wait_jobs(&fx.srv.state).await;
    fx.owner
        .ok_post(&format!("/api/v1/projects/{}/merge_requests", fx.project), json!({ "source_branch": "feature", "title": "Add f" }))
        .await;
    let group = fx.owner.ok_get("/api/v1/groups/acme%2Fplatform").await;
    let old = fx.owner.ok_post("/api/v1/projects", json!({ "name": "Old", "path": "old", "namespace_id": group["id"] })).await;
    fx.owner.ok_post(&format!("/api/v1/projects/{}/archive", old["id"]), json!({})).await;

    let states = fx.owner.ok_get("/api/v1/groups/acme%2Fplatform/project_states").await;
    let states = states.as_array().unwrap();
    assert_eq!(states.len(), 1, "{states:?}");
    let s = &states[0];
    assert_eq!(s["project_id"], fx.project);
    assert_eq!(s["open_merge_requests"], 1);
    assert_eq!((s["pipeline_iid"].as_i64(), s["pipeline_ref"].as_str()), (Some(1), Some("main")), "{s}");
    // someone who may not see the projects learns nothing of them
    let stranger = fx.srv.user("stranger", false).await;
    let (code, body) = stranger.get("/api/v1/groups/acme%2Fplatform/project_states").await;
    assert!(code == 404 || body.as_array().is_some_and(|a| a.is_empty()), "{code} {body}");
}

/// Your projects page says how each of your projects is doing in one request, as
/// a group's list does; an archived project is left out, and so is everyone else's.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn your_project_states_come_in_one_request(pool: sqlx::PgPool) {
    let fx = fixture(pool, &[(".gitlab-ci.yml", "build:\n  script: [make]\n")]).await;
    must(git(&fx.work, &["checkout", "-q", "-b", "feature"]).await);
    commit_file(&fx.work, "f.txt", "f\n", "feature").await;
    must(git(&fx.work, &["push", "-q", &fx.srv.http_url("olivia", REPO), "feature"]).await);
    wait_jobs(&fx.srv.state).await;
    fx.owner
        .ok_post(&format!("/api/v1/projects/{}/merge_requests", fx.project), json!({ "source_branch": "feature", "title": "Add f" }))
        .await;
    let group = fx.owner.ok_get("/api/v1/groups/acme%2Fplatform").await;
    let old = fx.owner.ok_post("/api/v1/projects", json!({ "name": "Old", "path": "old", "namespace_id": group["id"] })).await;
    fx.owner.ok_post(&format!("/api/v1/projects/{}/archive", old["id"]), json!({})).await;

    let states = fx.owner.ok_get("/api/v1/user/project_states").await;
    let states = states.as_array().unwrap();
    assert_eq!(states.len(), 1, "{states:?}");
    let s = &states[0];
    assert_eq!(s["project_id"], fx.project);
    assert_eq!(s["open_merge_requests"], 1);
    assert_eq!((s["pipeline_iid"].as_i64(), s["pipeline_ref"].as_str()), (Some(1), Some("main")), "{s}");
    // a user with no project of theirs gets none of anyone else's
    let stranger = fx.srv.user("stranger", false).await;
    assert_eq!(stranger.ok_get("/api/v1/user/project_states").await, json!([]));
}

/// Blocking someone cancels the jobs they started: no runner gets one (their
/// variables and tokens with it), and none is left holding a resource group.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_blocked_users_jobs_are_canceled(pool: sqlx::PgPool) {
    let fx = fixture(pool, &[(".gitlab-ci.yml", "job:\n  script: [x]\n")]).await;
    let first = request(&fx).await.expect("the owner's job");
    finish(&fx, &first, "success").await;
    srv_member(&fx, "dave", "maintainer").await;
    commit_file(&fx.work, "x.txt", "x\n", "dave's").await;
    must(git(&fx.work, &["push", "-q", &fx.srv.http_url("dave", REPO), "main"]).await);
    wait_jobs(&fx.srv.state).await;
    let admin = fx.srv.user("root", true).await;
    let users = admin.ok_get("/api/v1/admin/users").await;
    let dave = users.as_array().unwrap().iter().find(|u| u["username"] == "dave").unwrap()["id"].as_i64().unwrap();
    admin.ok_put(&format!("/api/v1/admin/users/{dave}"), json!({ "state": "blocked" })).await;
    assert!(request(&fx).await.is_none(), "a blocked user's job is handed to no runner");
    let p = pipeline(&fx, 2).await;
    assert_eq!((job_named(&p, "job")["status"].as_str(), p["status"].as_str()), (Some("canceled"), Some("canceled")), "{p}");
    // one that slips past the cancellation still waits for its user
    sqlx::query("UPDATE users SET state = 'active' WHERE id = $1").bind(dave).execute(&fx.srv.state.db).await.unwrap();
    commit_file(&fx.work, "y.txt", "y\n", "dave's again").await;
    must(git(&fx.work, &["push", "-q", &fx.srv.http_url("dave", REPO), "main"]).await);
    wait_jobs(&fx.srv.state).await;
    sqlx::query("UPDATE users SET state = 'blocked' WHERE id = $1").bind(dave).execute(&fx.srv.state.db).await.unwrap();
    assert!(request(&fx).await.is_none());
    sqlx::query("UPDATE users SET state = 'active' WHERE id = $1").bind(dave).execute(&fx.srv.state.db).await.unwrap();
    assert!(request(&fx).await.is_some());
}
