//! M4: pipelines, their jobs and what they may reach, played by a scripted
//! Forgust runner (no Docker needed). The real-runner tests live in
//! `m27_forgust_runner.rs`.

mod common;

use std::time::Duration;

use common::*;
use forgust_runner_protocol::job::StepKind;
use serde_json::{Value, json};

const CI: &str = r#"on: [push, manual]
env:
  GREETING: hello
defaults: { image: "alpine:3.20" }
jobs:
  build:
    steps:
      - run: echo $GREETING > out.txt
    artifacts:
      paths: [out.txt]
      expire-in: 1 week
  test:
    needs: [build]
    steps:
      - run: cat out.txt
    after:
      - run: echo after
  tagged:
    needs: [build]
    runs-on: [gpu]
    steps:
      - run: nvidia-smi
"#;

const WORKFLOW: &str = ".forgust/workflows/ci.yml";

struct Fixture {
    srv: TestServer,
    owner: Client,
    project: i64,
    sha: String,
}

async fn fixture(pool: sqlx::PgPool) -> Fixture {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let work = srv.work_dir("ci");
    push_ci(&srv, &work, "acme/platform/api", CI, "sha1").await;
    let sha = must(git(&work, &["rev-parse", "HEAD"]).await);
    Fixture { srv, owner, project, sha }
}

/// A runner of the fixture's project with `body`'s settings, connected.
async fn new_runner(f: &Fixture, body: Value) -> ScriptedRunner {
    let r = f.owner.ok_post(&format!("/api/v1/projects/{}/runners", f.project), body).await;
    ScriptedRunner::from_api(&f.srv, &r).await
}

/// The ref the job checks out (`refs/heads/main`).
fn git_ref(job: &RunningJob) -> String {
    job.checkout().expect("a checkout").git_ref.clone()
}

/// An HTTP URL of `path` that authenticates with the job token `token`.
fn job_url(srv: &TestServer, token: &str, path: &str) -> String {
    format!("http://gitlab-ci-token:{token}@{}/{path}.git", srv.host())
}

/// The jobs of pipeline `iid` (latest tries): (name, status).
async fn jobs_of(c: &Client, project: i64, iid: i64) -> Vec<(String, String)> {
    let p = c.ok_get(&format!("/api/v1/projects/{project}/pipelines/{iid}")).await;
    p["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|j| j["retried"] == false)
        .map(|j| (j["name"].as_str().unwrap().into(), j["status"].as_str().unwrap().into()))
        .collect()
}

/// A job's status, as the API gives it.
async fn job_status(f: &Fixture, id: i64) -> String {
    f.owner.ok_get(&format!("/api/v1/projects/{}/jobs/{id}", f.project)).await["status"].as_str().unwrap().to_string()
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn jobs_end_to_end(pool: sqlx::PgPool) {
    let f = fixture(pool).await;
    let pipelines = f.owner.ok_get(&format!("/api/v1/projects/{}/pipelines", f.project)).await;
    assert_eq!(pipelines.as_array().unwrap().len(), 1, "a push creates one pipeline");
    assert_eq!(pipelines[0]["source"], "push");
    assert_eq!(pipelines[0]["status"], "pending");
    assert_eq!(pipelines[0]["protected"], true, "main is the protected default branch");

    // the build job comes first (test and tagged need it)
    let mut runner = new_runner(&f, json!({ "description": "scripted" })).await;
    let build = runner.next().await;
    assert_eq!(build.job.name, "build");
    let id = build.job.id.0;
    let jt = build.job.token.clone();
    let pipeline_id = build.job.pipeline_id;
    let checkout = build.checkout().expect("a checkout").clone();
    assert_eq!((checkout.sha.as_str(), checkout.git_ref.as_str()), (f.sha.as_str(), "refs/heads/main"));
    assert!(build.job.image.as_ref().unwrap().name.starts_with("alpine:3.20"), "{}", build.job.image.as_ref().unwrap().name);
    assert!(build.masked("CI_JOB_TOKEN"));
    assert_eq!(build.value("CI_PROJECT_PATH"), Some("acme/platform/api"));
    assert_eq!(build.value("CI_COMMIT_BRANCH"), Some("main"));
    assert_eq!(build.value("CI_COMMIT_REF_PROTECTED"), Some("true"));
    assert_eq!(build.value("GREETING"), Some("hello"));
    assert_eq!(build.value("GITLAB_USER_LOGIN"), Some("olivia"));
    assert!(build.value("CI_REPOSITORY_URL").unwrap().contains(&jt));

    // the job token clones, including the pipeline's pinned commit by id
    let url = job_url(&f.srv, &jt, "acme/platform/api");
    let clone = f.srv.work_dir("clone");
    must(git(&clone, &["init", "-q"]).await);
    must(git(&clone, &["fetch", "-q", &url, &format!("+{}:{}", f.sha, forgust_server::ci::pipeline_ref(pipeline_id))]).await);

    // its log and its artifacts
    build.line("hello world");
    let zip = zip_of(&f.srv.work_dir("zip"), &[("out.txt", "hello\n")]).await;
    build.complete(&f.srv, &[("archive", &zip)], Outcome::Success).await;
    // the token dies with the job
    let clone2 = f.srv.work_dir("clone2");
    must(git(&clone2, &["init", "-q"]).await);
    assert!(!git(&clone2, &["ls-remote", &url]).await.ok, "job token still works after the job");
    // the finished log moves to the blob store and still reads the same, also for a
    // reader that loaded the job before (its chunks are gone)
    let before = forgust_db::ci::build(&f.srv.state.db, id).await.unwrap().unwrap();
    forgust_server::ci::trace::archive(&f.srv.state, id).await.unwrap();
    let read = forgust_server::ci::trace::read(&f.srv.state, &before, 0, 1 << 20).await.unwrap();
    assert!(String::from_utf8_lossy(&read).contains("hello world\n"), "{}", String::from_utf8_lossy(&read));
    let t = f.owner.ok_get(&format!("/api/v1/projects/{}/jobs/{id}/trace", f.project)).await;
    assert!(plain_log(t["content"].as_str().unwrap()).contains("hello world\n"), "{t}");
    assert_eq!(t["complete"], true);
    let chunks: i64 = sqlx::query_scalar("SELECT count(*) FROM ci_job_trace_chunks WHERE build_id = $1")
        .bind(id)
        .fetch_one(&f.srv.state.db)
        .await
        .unwrap();
    assert_eq!(chunks, 0);
    // an assistant reads what the job kept, over MCP
    let token =
        f.owner.ok_post("/api/v1/user/tokens", json!({ "name": "mcp", "scopes": ["api"] })).await["token"].as_str().unwrap().to_string();
    let mcp = Mcp::new(&f.srv, Some(&token));
    let listed = mcp.ok("list_job_artifacts", json!({ "project_id": f.project, "job_id": id })).await;
    assert!(listed.contains("out.txt"), "{listed}");
    let file = mcp.tool("get_job_artifact", json!({ "project_id": f.project, "job_id": id, "path": "out.txt" })).await;
    assert_eq!(file["structuredContent"]["text"], "hello\n", "{file}");
    let (err, _) = mcp.call("get_job_artifact", json!({ "project_id": f.project, "job_id": id, "path": "missing.txt" })).await;
    assert!(err);

    // next: `test` (the gpu job needs a tagged runner), with build's artifacts
    let test = runner.next().await;
    assert_eq!(test.job.name, "test");
    let tid = test.job.id.0;
    let from: Vec<(i64, String)> = test
        .job
        .steps
        .iter()
        .filter_map(|s| match &s.kind {
            StepKind::DownloadArtifacts { from } => Some(from.iter().map(|a| (a.id, a.name.clone()))),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(from, [(id, "build".to_string())]);
    assert!(
        test.job.steps.iter().any(|s| matches!(&s.kind, StepKind::Run { script, .. } if script.as_plain() == Some("echo after"))),
        "its after: step"
    );
    // the untagged runner never gets the gpu job
    assert!(runner.idle().await);

    // cancel from the API: the runner hears it and ends the job canceled
    f.owner.ok_post(&format!("/api/v1/projects/{}/jobs/{tid}/cancel", f.project), json!({})).await;
    eventually("the job to be canceled", Duration::from_secs(20), || async { (job_status(&f, tid).await == "canceled").then_some(()) })
        .await;
    drop(test);

    // a tagged runner takes the gpu job; then the pipeline finishes
    let mut gpu = new_runner(&f, json!({ "tags": ["gpu", "cuda"], "run_untagged": false })).await;
    let g = gpu.next().await;
    assert_eq!(g.job.name, "tagged");
    g.complete(&f.srv, &[], Outcome::ExitCode(127)).await;
    let p = f.owner.ok_get(&format!("/api/v1/projects/{}/pipelines/1", f.project)).await;
    assert_eq!(p["status"], "failed");
    let statuses = jobs_of(&f.owner, f.project, 1).await;
    assert!(statuses.contains(&("build".into(), "success".into())), "{statuses:?}");
    assert!(statuses.contains(&("test".into(), "canceled".into())), "{statuses:?}");
    assert!(statuses.contains(&("tagged".into(), "failed".into())), "{statuses:?}");

    // the finished pipeline no longer pins its commit; a retry pins it again
    let pin = forgust_server::ci::pipeline_ref(pipeline_id);
    assert!(f.srv.state.storage.resolve(f.project, &pin).await.unwrap().is_none());

    // retry the canceled job: a new attempt, queued again
    let retry = f.owner.ok_post(&format!("/api/v1/projects/{}/jobs/{tid}/retry", f.project), json!({})).await;
    assert_eq!(retry["attempt"], 2);
    let again = runner.next().await;
    assert_eq!(again.job.name, "test");
    assert_eq!(f.srv.state.storage.resolve(f.project, &pin).await.unwrap().as_deref(), Some(f.sha.as_str()));
    again.complete(&f.srv, &[], Outcome::Success).await;

    // over MCP: the failed job runs again with the pipeline's retry, then the pipeline is canceled
    let retried = mcp.tool("retry_pipeline", json!({ "project_id": f.project, "pipeline_iid": 1 })).await;
    let status = retried["structuredContent"]["status"].as_str().unwrap();
    assert!(["pending", "running"].contains(&status), "{retried}");
    mcp.ok("cancel_pipeline", json!({ "project_id": f.project, "pipeline_iid": 1 })).await;
    eventually("the pipeline canceled", std::time::Duration::from_secs(10), || async {
        let p = mcp.tool("get_pipeline", json!({ "project_id": f.project, "pipeline_iid": 1 })).await;
        (p["structuredContent"]["status"] == "canceled").then_some(())
    })
    .await;
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn runner_scopes(pool: sqlx::PgPool) {
    let f = fixture(pool).await;
    // a runner of another organization never sees this project's jobs
    let other = f.owner.ok_post("/api/v1/groups", json!({ "name": "Other", "path": "other" })).await;
    let r = f.owner.ok_post(&format!("/api/v1/groups/{}/runners", other["id"]), json!({})).await;
    let mut stranger = ScriptedRunner::from_api(&f.srv, &r).await;
    // a paused runner gets nothing
    let mut paused = new_runner(&f, json!({ "paused": true })).await;
    assert_eq!(tokio::join!(stranger.idle(), paused.idle()), (true, true));

    // instance runners need an admin to create, and can be turned off per project
    let admin = f.srv.user("root", true).await;
    assert_eq!(f.owner.post("/api/v1/admin/runners", json!({})).await.0, 403);
    let mut settings = f.owner.ok_get(&format!("/api/v1/projects/{}/ci/settings", f.project)).await;
    settings["instance_runners_enabled"] = json!(false);
    let (s, _) = f.owner.put(&format!("/api/v1/projects/{}/ci/settings", f.project), settings).await;
    assert_eq!(s, 200);
    // the setting applies to jobs queued from now on: retry to requeue
    f.owner.ok_post(&format!("/api/v1/projects/{}/pipelines/1/cancel", f.project), json!({})).await;
    f.owner.ok_post(&format!("/api/v1/projects/{}/pipelines/1/retry", f.project), json!({})).await;
    let mut inst = instance_runner(&f.srv, &admin, &[], true).await;
    assert!(inst.idle().await);

    // the parent group's runner works for the project in the subgroup; protected_only too (main is protected)
    let groups = f.owner.ok_get("/api/v1/groups").await;
    let acme = groups.as_array().unwrap().iter().find(|g| g["path"] == "acme").unwrap()["id"].clone();
    let g = f.owner.ok_post(&format!("/api/v1/groups/{acme}/runners"), json!({ "protected_only": true })).await;
    let mut group = ScriptedRunner::from_api(&f.srv, &g).await;
    let job = group.next().await;
    assert_eq!(job.job.name, "build");

    // the runner's machine is recorded, and the runner shows online
    let group_runner = eventually("the group runner to show online", Duration::from_secs(20), || async {
        let list = f.owner.ok_get(&format!("/api/v1/projects/{}/runners", f.project)).await;
        list.as_array().unwrap().iter().find(|r| r["kind"] == "group" && r["status"] == "online").cloned()
    })
    .await;
    assert_eq!(group_runner["machine"]["version"], env!("CARGO_PKG_VERSION"), "{group_runner}");
    job.complete(&f.srv, &[], Outcome::Success).await;
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn variables_and_config_errors(pool: sqlx::PgPool) {
    let f = fixture(pool).await;
    let base = format!("/api/v1/projects/{}/variables", f.project);
    // masked values must be maskable; masked values are write-only
    let (s, _) = f.owner.post(&base, json!({ "key": "SHORT", "value": "abc", "masked": true })).await;
    assert_eq!(s, 400);
    f.owner.ok_post(&base, json!({ "key": "SECRET", "value": "s3cr3t-value", "masked": true })).await;
    f.owner.ok_post(&base, json!({ "key": "GREETING", "value": "from-project" })).await;
    f.owner.ok_post(&base, json!({ "key": "DEPLOY_KEY", "value": "only-protected", "protected": true })).await;
    let list = f.owner.ok_get(&base).await;
    let secret = list.as_array().unwrap().iter().find(|v| v["key"] == "SECRET").unwrap();
    assert!(secret["value"].is_null());
    // stored encrypted
    let raw: String =
        sqlx::query_scalar("SELECT value_enc FROM ci_variables WHERE key = 'SECRET'").fetch_one(&f.srv.state.db).await.unwrap();
    assert!(!raw.contains("s3cr3t"));

    let mut runner = new_runner(&f, json!({})).await;
    let job = runner.next().await;
    // project variables override the workflow's; masked stays masked
    assert_eq!(job.value("GREETING"), Some("from-project"));
    assert!(job.masked("SECRET"));
    assert_eq!(job.value("SECRET"), Some("s3cr3t-value"));
    // main is protected, so protected variables are there
    assert_eq!(job.value("DEPLOY_KEY"), Some("only-protected"));

    // an unprotected branch gets no protected variables
    let work = f.srv.work_dir("ci");
    must(git(&work, &["checkout", "-q", "-b", "feature"]).await);
    must(git(&work, &["push", "-q", &f.srv.http_url("olivia", "acme/platform/api"), "feature"]).await);
    wait_jobs(&f.srv.state).await;
    let feature_job = runner.next().await;
    assert_eq!(git_ref(&feature_job), "refs/heads/feature");
    assert!(feature_job.var("DEPLOY_KEY").is_none());
    assert_eq!(feature_job.value("CI_COMMIT_REF_PROTECTED"), Some("false"));

    // a broken workflow makes a failed pipeline that says why
    must(git(&work, &["checkout", "-q", "-b", "broken"]).await);
    std::fs::write(work.join(WORKFLOW), "on: push\njobs:\n  job:\n    image: alpine\n    stepz: []\n").unwrap();
    must(git(&work, &["commit", "-qam", "broken"]).await);
    must(git(&work, &["push", "-q", &f.srv.http_url("olivia", "acme/platform/api"), "broken"]).await);
    wait_jobs(&f.srv.state).await;
    let list = f.owner.ok_get(&format!("/api/v1/projects/{}/pipelines?ref=broken", f.project)).await;
    assert_eq!(list[0]["status"], "failed");
    assert!(list[0]["yaml_errors"].as_str().unwrap().contains("stepz"), "{}", list[0]);

    // run a pipeline from the API with a variable
    let p = f
        .owner
        .ok_post(
            &format!("/api/v1/projects/{}/pipelines", f.project),
            json!({ "ref": "feature", "variables": [{ "key": "EXTRA", "value": "1" }] }),
        )
        .await;
    assert_eq!(p["source"], "web");
    for j in [job, feature_job] {
        j.finish(Outcome::Success);
    }
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn pipeline_engine(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let ci = r#"on: push
defaults: { image: alpine }
jobs:
  build:
    steps: [{ run: build }]
  lint:
    needs: [build]
    steps: [{ run: lint }]
  test:
    needs: [build]
    matrix: { n: [1, 2] }
    steps: [{ run: "test ${{ matrix.n }}" }]
  docs:
    paths: ["docs/**"]
    steps: [{ run: docs }]
  deploy:
    needs: [lint, test]
    when: manual
    allow-failure: true
    steps: [{ run: deploy }]
  flaky:
    needs: [lint, test]
    retry: { max: 1, exit-codes: [137] }
    allow-failure: { exit-codes: [3] }
    steps: [{ run: flaky }]
"#;
    let mr = "on: merge_request\ndefaults: { image: alpine }\njobs:\n  mr-only: { steps: [{ run: mr }] }\n";
    let dir = srv.work_dir("app");
    must(git(&dir, &["init", "-q", "-b", "main"]).await);
    push_files(&srv, &dir, "olivia", "acme/platform/api", "main", &[(WORKFLOW, ci), (".forgust/workflows/mr.yml", mr)], "init").await;
    let mut names: Vec<String> = jobs_of(&owner, project, 1).await.into_iter().map(|(n, _)| n).collect();
    names.sort();
    // a new branch: the changes aren't known, so docs runs too
    assert_eq!(names, vec!["build", "deploy", "docs", "flaky", "lint", "test (1)", "test (2)"]);

    // a later push that touches no docs: no docs job
    push_files(&srv, &dir, "olivia", "acme/platform/api", "main", &[("src/a.rs", "fn a() {}")], "code").await;
    let names: Vec<String> = jobs_of(&owner, project, 2).await.into_iter().map(|(n, _)| n).collect();
    assert!(!names.contains(&"docs".to_string()), "{names:?}");
    assert!(!names.contains(&"mr-only".to_string()));

    // a merge request runs the merge request workflow only
    must(git(&dir, &["checkout", "-q", "-b", "feature", "main"]).await);
    push_files(&srv, &dir, "olivia", "acme/platform/api", "feature", &[("src/c.rs", "fn c() {}")], "feature").await;
    let mr = owner
        .ok_post(
            &format!("/api/v1/projects/{project}/merge_requests"),
            json!({ "source_branch": "feature", "target_branch": "main", "title": "Feature" }),
        )
        .await;
    wait_jobs(&srv.state).await;
    let pipes = owner.ok_get(&format!("/api/v1/projects/{project}/merge_requests/{}/pipelines", mr["iid"])).await;
    let mr_pipes: Vec<&Value> = pipes.as_array().unwrap().iter().filter(|p| p["source"] == "merge_request_event").collect();
    assert_eq!(mr_pipes.len(), 1, "{pipes}");
    assert!(mr_pipes[0]["yaml_errors"].is_null(), "{}", mr_pipes[0]["yaml_errors"]);
    let names: Vec<String> = jobs_of(&owner, project, mr_pipes[0]["iid"].as_i64().unwrap()).await.into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, vec!["mr-only"]);

    // run pipeline 2: cancel the others first
    for p in owner.ok_get(&format!("/api/v1/projects/{project}/pipelines")).await.as_array().unwrap() {
        if p["iid"] != 2 {
            let _ = owner.post(&format!("/api/v1/projects/{project}/pipelines/{}/cancel", p["iid"]), json!({})).await;
        }
    }
    let r = owner.ok_post(&format!("/api/v1/projects/{project}/runners"), json!({})).await;
    let mut runner = ScriptedRunner::from_api(&srv, &r).await;
    let build = runner.next().await;
    assert_eq!(build.job.name, "build");
    build.complete(&srv, &[], Outcome::Success).await;
    // build done: lint and test (1), (2) (all need build) run at once
    let mut running = vec![runner.next().await, runner.next().await, runner.next().await];
    running.sort_by(|a, b| a.job.name.cmp(&b.job.name));
    let names: Vec<&str> = running.iter().map(|j| j.job.name.as_str()).collect();
    assert_eq!(names, ["lint", "test (1)", "test (2)"]);
    assert_eq!(running[1].value("CI_NODE_INDEX"), Some("1"));
    assert_eq!(running[2].value("CI_NODE_TOTAL"), Some("2"));
    for j in running.into_iter().rev() {
        j.complete(&srv, &[], Outcome::Success).await;
    }
    // deploy is manual (waits); flaky runs, fails with 137 → retried once, then 3 → allowed
    let f1 = runner.next().await;
    assert_eq!(f1.job.name, "flaky");
    f1.complete(&srv, &[], Outcome::ExitCode(137)).await;
    let f2 = runner.next().await;
    assert_eq!(f2.job.name, "flaky");
    f2.complete(&srv, &[], Outcome::ExitCode(3)).await;
    let p = owner.ok_get(&format!("/api/v1/projects/{project}/pipelines/2")).await;
    assert_eq!(p["status"], "success", "{p}");
    let flaky: Vec<&Value> = p["jobs"].as_array().unwrap().iter().filter(|j| j["name"] == "flaky").collect();
    assert_eq!(flaky.len(), 2, "one automatic retry");
    let latest = flaky.iter().find(|j| j["retried"] == false).unwrap();
    assert_eq!(latest["allow_failure"], true, "exit code 3 is allowed");
    let deploy = p["jobs"].as_array().unwrap().iter().find(|j| j["name"] == "deploy").unwrap().clone();
    assert_eq!(deploy["status"], "manual");
    // allowed failure + optional manual job (it may fail): success
    // play the manual job
    owner.ok_post(&format!("/api/v1/projects/{project}/jobs/{}/play", deploy["id"]), json!({})).await;
    let d = runner.next().await;
    assert_eq!(d.job.name, "deploy");
    d.complete(&srv, &[], Outcome::Success).await;
    let p = owner.ok_get(&format!("/api/v1/projects/{project}/pipelines/2")).await;
    assert_eq!(p["status"], "success", "{p}");
    assert!(p["jobs"].as_array().unwrap().iter().any(|j| j["name"] == "deploy" && j["status"] == "success"), "{p}");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn job_token_scope(pool: sqlx::PgPool) {
    let f = fixture(pool).await;
    // a second project the same user owns
    let lib = f
        .owner
        .ok_post(
            "/api/v1/projects",
            json!({ "name": "lib", "path": "lib", "namespace_id": f.owner.ok_get("/api/v1/groups").await[0]["id"] }),
        )
        .await;
    let ldir = f.srv.work_dir("lib");
    seed_repo(&ldir).await;
    must(git(&ldir, &["push", "-q", &f.srv.http_url("olivia", lib["full_path"].as_str().unwrap()), "main"]).await);

    let mut runner = new_runner(&f, json!({})).await;
    let job = runner.next().await;
    let lib_url = job_url(&f.srv, &job.job.token, lib["full_path"].as_str().unwrap());
    let dir = f.srv.work_dir("probe");
    must(git(&dir, &["init", "-q"]).await);
    assert!(!git(&dir, &["ls-remote", &lib_url]).await.ok, "other projects are closed to job tokens by default");
    f.owner.ok_post(&format!("/api/v1/projects/{}/job_token_allowlist", lib["id"]), json!({ "project": "acme/platform/api" })).await;
    must(git(&dir, &["ls-remote", &lib_url]).await);
    // read-only: a job token never pushes
    must(git(&dir, &["fetch", "-q", &lib_url, "main"]).await);
    assert!(!git(&dir, &["push", "-q", &lib_url, "FETCH_HEAD:refs/heads/evil"]).await.ok);
    job.complete(&f.srv, &[], Outcome::Success).await;
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn schedules_and_merge_check(pool: sqlx::PgPool) {
    let f = fixture(pool).await;
    let base = format!("/api/v1/projects/{}/pipeline_schedules", f.project);
    let (s, _) = f.owner.post(&base, json!({ "ref": "main", "cron": "0 0 3 * * *" })).await;
    assert_eq!(s, 400, "seconds field refused");
    let (s, _) = f.owner.post(&base, json!({ "ref": "nope", "cron": "0 3 * * *" })).await;
    assert_eq!(s, 400);
    let sched = f.owner.ok_post(&base, json!({ "ref": "main", "cron": "0 3 * * *", "cron_timezone": "Europe/Paris", "variables": [{ "key": "NIGHTLY", "value": "1" }] })).await;
    assert!(sched["next_run_at"].is_string());
    let sid = sched["id"].as_i64().unwrap();

    // a due schedule runs once from the sweep, then moves to its next slot
    sqlx::query("UPDATE ci_pipeline_schedules SET next_run_at = now() - interval '3 days' WHERE id = $1")
        .bind(sid)
        .execute(&f.srv.state.db)
        .await
        .unwrap();
    forgust_server::ci::sweep(&f.srv.state).await.unwrap();
    forgust_server::ci::sweep(&f.srv.state).await.unwrap();
    let list = f.owner.ok_get(&format!("/api/v1/projects/{}/pipelines", f.project)).await;
    let scheduled: Vec<&Value> = list.as_array().unwrap().iter().filter(|p| p["source"] == "schedule").collect();
    assert_eq!(scheduled.len(), 1, "missed slots run once");
    let after = f.owner.ok_get(&base).await;
    assert!(after[0]["next_run_at"].as_str().unwrap() > chrono_now().as_str());
    assert_eq!(after[0]["last_pipeline"][0], scheduled[0]["iid"]);

    // the schedule's variables reach its jobs (the push's build runs too)
    let mut runner = new_runner(&f, json!({})).await;
    let mut held = Vec::new();
    let mut found = false;
    for _ in 0..2 {
        let job = runner.next().await;
        if job.var("NIGHTLY").is_some() {
            assert_eq!(job.value("CI_PIPELINE_SOURCE"), Some("schedule"));
            found = true;
        }
        held.push(job);
    }
    assert!(found, "a job of the scheduled pipeline carries NIGHTLY");

    // play now
    let r = f.owner.ok_post(&format!("{base}/{sid}/play"), json!({})).await;
    assert!(r["pipeline_iid"].is_number());

    // "pipelines must succeed" blocks the merge while the pipeline is not green
    let work = f.srv.work_dir("ci");
    must(git(&work, &["checkout", "-q", "-b", "topic"]).await);
    std::fs::write(work.join("x.txt"), "x").unwrap();
    must(git(&work, &["add", "."]).await);
    must(git(&work, &["commit", "-q", "-m", "topic"]).await);
    must(git(&work, &["push", "-q", &f.srv.http_url("olivia", "acme/platform/api"), "topic"]).await);
    wait_jobs(&f.srv.state).await;
    let mut settings = f.owner.ok_get(&format!("/api/v1/projects/{}/ci/settings", f.project)).await;
    settings["only_merge_if_pipeline_succeeds"] = json!(true);
    f.owner.put(&format!("/api/v1/projects/{}/ci/settings", f.project), settings).await;
    let mr = f
        .owner
        .ok_post(
            &format!("/api/v1/projects/{}/merge_requests", f.project),
            json!({ "source_branch": "topic", "target_branch": "main", "title": "t" }),
        )
        .await;
    let st = f.owner.ok_get(&format!("/api/v1/projects/{}/merge_requests/{}/merge_status", f.project, mr["iid"])).await;
    assert_eq!(st["can_merge"], false);
    assert_eq!(st["pipeline_required"], true);
    assert!(st["blockers"].to_string().contains("pipeline must succeed"), "{st}");
    for j in held {
        j.finish(Outcome::Success);
    }
}

fn chrono_now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

/// Regressions from the M4 review.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn review_regressions(pool: sqlx::PgPool) {
    let f = fixture(pool).await;
    let pid = f.project;
    let dev = f.srv.user("dave", false).await;
    f.owner.ok_post(&format!("/api/v1/projects/{pid}/members"), json!({ "username": "dave", "access_level": "developer" })).await;

    // "no one" may push to main, maintainers may merge: a developer may not run pipelines there
    f.owner
        .ok_post(
            &format!("/api/v1/projects/{pid}/protected_branches"),
            json!({ "name": "main", "push_access_level": "no_one", "merge_access_level": "maintainer" }),
        )
        .await;
    let (s, _) = dev.post(&format!("/api/v1/projects/{pid}/pipelines"), json!({ "ref": "main" })).await;
    assert_eq!(s, 403, "level 0 must not let developers through");
    assert_eq!(f.owner.post(&format!("/api/v1/projects/{pid}/pipelines"), json!({ "ref": "main" })).await.0, 200);

    // a developer cannot take over a maintainer's schedule by editing it
    let sched = f.owner.ok_post(&format!("/api/v1/projects/{pid}/pipeline_schedules"), json!({ "ref": "main", "cron": "0 3 * * *" })).await;
    let work = f.srv.work_dir("ci");
    must(git(&work, &["checkout", "-q", "-b", "dev-branch"]).await);
    must(git(&work, &["push", "-q", &f.srv.http_url("olivia", "acme/platform/api"), "dev-branch"]).await);
    wait_jobs(&f.srv.state).await;
    let (s, _) = dev
        .put(&format!("/api/v1/projects/{pid}/pipeline_schedules/{}", sched["id"]), json!({ "ref": "dev-branch", "cron": "* * * * *" }))
        .await;
    assert_eq!(s, 403);

    // a manual job that was never played stays manual after cancel + retry
    let manual = "on: [push, manual]\ndefaults: { image: alpine }\njobs:\n  build: { steps: [{ run: x }] }\n  \
                  deploy: { needs: [build], when: manual, steps: [{ run: x }] }\n";
    std::fs::write(work.join(WORKFLOW), manual).unwrap();
    must(git(&work, &["commit", "-qam", "manual"]).await);
    must(git(&work, &["push", "-q", &f.srv.http_url("olivia", "acme/platform/api"), "dev-branch"]).await);
    wait_jobs(&f.srv.state).await;
    let list = f.owner.ok_get(&format!("/api/v1/projects/{pid}/pipelines?ref=dev-branch")).await;
    let iid = list[0]["iid"].as_i64().unwrap();
    let pipeline_id = list[0]["id"].as_i64().unwrap();
    let mut runner = new_runner(&f, json!({})).await;
    // finish build so deploy becomes manual (the other pipelines' jobs pass too)
    let build = runner.next_where(&f.srv, |j| j.job.pipeline_id == pipeline_id && j.job.name == "build").await;
    build.complete(&f.srv, &[], Outcome::Success).await;
    let p = f.owner.ok_get(&format!("/api/v1/projects/{pid}/pipelines/{iid}")).await;
    assert_eq!(p["status"], "manual", "{p}");
    assert!(p["jobs"].as_array().unwrap().iter().any(|j| j["name"] == "deploy" && j["status"] == "manual"), "{p}");
    f.owner.ok_post(&format!("/api/v1/projects/{pid}/pipelines/{iid}/cancel"), json!({})).await;
    f.owner.ok_post(&format!("/api/v1/projects/{pid}/pipelines/{iid}/retry"), json!({})).await;
    let p = f.owner.ok_get(&format!("/api/v1/projects/{pid}/pipelines/{iid}")).await;
    let deploy = p["jobs"].as_array().unwrap().iter().find(|j| j["name"] == "deploy" && j["retried"] == false).unwrap();
    assert_eq!(deploy["status"], "manual", "a never-played manual job must not start by itself");

    // a broken workflow makes a failed pipeline without pinning its commit
    std::fs::write(work.join(WORKFLOW), "jobs: [not, a, hash]\n").unwrap();
    must(git(&work, &["commit", "-qam", "broken"]).await);
    must(git(&work, &["push", "-q", &f.srv.http_url("olivia", "acme/platform/api"), "dev-branch"]).await);
    wait_jobs(&f.srv.state).await;
    let list = f.owner.ok_get(&format!("/api/v1/projects/{pid}/pipelines?ref=dev-branch")).await;
    assert_eq!(list[0]["status"], "failed");
    let pin = forgust_server::ci::pipeline_ref(list[0]["id"].as_i64().unwrap());
    assert!(f.srv.state.storage.resolve(pid, &pin).await.unwrap().is_none());

    // an expiry in units the server doesn't know gets the default, not "forever"
    let r = f.owner.ok_post(&format!("/api/v1/projects/{pid}/pipelines"), json!({ "ref": "main" })).await;
    let job = runner.next_where(&f.srv, |j| j.job.pipeline_id == r["id"].as_i64().unwrap()).await;
    let id = job.job.id.0;
    let zip = zip_of(&f.srv.work_dir("zip"), &[("out.txt", "x")]).await;
    assert_eq!(job.upload_with("archive", "zip", zip, Some("2 fortnights")).await.0, 201);
    let days: f64 =
        sqlx::query_scalar("SELECT extract(epoch FROM expire_at - now())::float8 / 86400 FROM ci_job_artifacts WHERE build_id = $1")
            .bind(id)
            .fetch_one(&f.srv.state.db)
            .await
            .unwrap();
    assert!((29.0..31.0).contains(&days), "expected the 30-day default, got {days}");
    job.complete(&f.srv, &[], Outcome::Success).await;
}

/// Caches never cross between protected and unprotected refs, and a blocked
/// user's running jobs lose the user's access.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn cache_scopes_and_blocked_job_tokens(pool: sqlx::PgPool) {
    let f = fixture(pool).await;
    let work = f.srv.work_dir("ci");
    let ci = "on: push\njobs:\n  cached:\n    image: alpine\n    runs-on: [cache]\n    steps: [{ run: \"true\" }]\n    \
              cache:\n      key: deps\n      fallback-keys: [base]\n      paths: [vendor]\n";
    push_files(&f.srv, &work, "olivia", "acme/platform/api", "main", &[(WORKFLOW, ci)], "cache on main").await;
    push_files(&f.srv, &work, "olivia", "acme/platform/api", "feature", &[("x.txt", "x")], "feature").await;
    let mut runner = new_runner(&f, json!({ "tags": ["cache"], "run_untagged": false })).await;
    let mut seen = std::collections::BTreeMap::new();
    let mut held = Vec::new();
    for _ in 0..2 {
        let job = runner.next().await;
        let cache = job.cache().expect("a cache").clone();
        seen.insert(git_ref(&job), (cache.key, cache.fallback_keys));
        held.push(job);
    }
    assert_eq!(seen["refs/heads/main"], ("deps-protected".to_string(), vec!["base".to_string()]));
    assert_eq!(seen["refs/heads/feature"], ("deps-non_protected".to_string(), vec!["base".to_string()]));

    let url = job_url(&f.srv, &held[1].job.token, "acme/platform/api");
    let dir = f.srv.work_dir("probe");
    must(git(&dir, &["init", "-q"]).await);
    must(git(&dir, &["ls-remote", &url]).await);
    let me = f.owner.ok_get("/api/v1/user").await;
    forgust_db::users::set_state(&f.srv.state.db, me["id"].as_i64().unwrap(), "blocked").await.unwrap();
    assert!(!git(&dir, &["ls-remote", &url]).await.ok, "a blocked user's job token must stop working");
    for j in held {
        j.finish(Outcome::Success);
    }
}

/// A tag a rule protects gets the protected variables, and only who may create
/// it runs its pipelines; the other tags stay as they were.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn protected_tags_get_protected_variables(pool: sqlx::PgPool) {
    let f = fixture(pool).await;
    let base = format!("/api/v1/projects/{}", f.project);
    let dev = f.srv.user("dave", false).await;
    f.owner.ok_post(&format!("{base}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    f.owner.ok_post(&format!("{base}/variables"), json!({ "key": "DEPLOY_KEY", "value": "only-protected", "protected": true })).await;
    f.owner.ok_post(&format!("{base}/protected_tags"), json!({ "name": "v*", "create_access_level": "maintainer" })).await;
    let mut runner = new_runner(&f, json!({})).await;
    let work = f.srv.work_dir("ci");
    let url = f.srv.http_url("olivia", "acme/platform/api");
    must(git(&work, &["checkout", "-q", "-b", "release"]).await);
    std::fs::write(work.join(WORKFLOW), CI.replace("[push, manual]", "[tag, manual]")).unwrap();
    must(git(&work, &["commit", "-qam", "tags"]).await);
    for (tag, protected) in [("v1.0", true), ("nightly", false)] {
        must(git(&work, &["tag", tag]).await);
        must(git(&work, &["push", "-q", &url, tag]).await);
        wait_jobs(&f.srv.state).await;
        let list = f.owner.ok_get(&format!("{base}/pipelines?ref={tag}")).await;
        assert_eq!(list[0]["protected"], protected, "{tag}: {list}");
        // past the jobs left of the ref before
        let job = loop {
            let j = runner.next().await;
            if git_ref(&j) == format!("refs/tags/{tag}") {
                break j;
            }
            j.finish(Outcome::Success);
        };
        assert_eq!(job.value("DEPLOY_KEY"), protected.then_some("only-protected"), "{tag}");
        assert_eq!(job.value("CI_COMMIT_REF_PROTECTED"), Some(if protected { "true" } else { "false" }));

        job.finish(Outcome::Success);

        // a Developer may not run, retry or cancel what they may not create
        let want = if protected { 403 } else { 200 };
        assert_eq!(dev.post(&format!("{base}/pipelines"), json!({ "ref": tag })).await.0, want, "{tag}");
        let iid = &list[0]["iid"];
        for what in ["cancel", "retry"] {
            assert_eq!(dev.post(&format!("{base}/pipelines/{iid}/{what}"), json!({})).await.0, want, "{what} {tag}");
        }
        assert_eq!(f.owner.post(&format!("{base}/pipelines"), json!({ "ref": tag })).await.0, 200, "{tag}");
    }
}

/// A job canceled just as a runner takes it: neither waits for the other for good (a deadlock, and
/// a 500 for whoever canceled), and the runner gets the next job.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_job_canceled_as_a_runner_takes_it(pool: sqlx::PgPool) {
    use forgust_db::ci;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let two = "on: push\ndefaults: { image: alpine }\njobs:\n  one: { steps: [{ run: echo }] }\n  two: { steps: [{ run: echo }] }\n";
    push_ci(&srv, &srv.work_dir("ci"), "acme/platform/api", two, "sha1").await;
    let r = owner.ok_post(&format!("/api/v1/projects/{project}/runners"), json!({})).await;
    let db = &srv.state.db;
    let runner = ci::runner(db, r["id"].as_i64().unwrap()).await.unwrap().unwrap();
    let first: i64 = sqlx::query_scalar("SELECT min(build_id) FROM ci_pending_jobs").fetch_one(db).await.unwrap();

    // whoever cancels has the job; the runner has its place in the queue, and waits for the job
    let mut cancel = db.begin().await.unwrap();
    ci::build_for_update(&mut cancel, first).await.unwrap().unwrap();
    let claim = tokio::spawn({
        let db = db.clone();
        async move {
            let mut tx = db.begin().await.unwrap();
            let taken = ci::claim(&mut tx, &runner, true, false).await;
            tx.commit().await.unwrap();
            taken
        }
    });
    eventually("the runner to wait for the job", Duration::from_secs(10), || async {
        let waiting = "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock')";
        sqlx::query_scalar::<_, bool>(waiting).fetch_one(db).await.unwrap().then_some(())
    })
    .await;
    ci::dequeue(&mut *cancel, first).await.expect("canceling doesn't wait for the runner");
    ci::set_build_status(&mut *cancel, first, "canceled", None).await.unwrap();
    cancel.commit().await.unwrap();

    let taken = claim.await.unwrap().expect("the runner doesn't fail either").expect("the other job");
    assert_ne!(taken.id, first);
    assert_eq!(taken.status, "running");
    let canceled = ci::build(db, first).await.unwrap().unwrap();
    assert_eq!((canceled.status.as_str(), canceled.runner_id), ("canceled", None));
    let queued = async || sqlx::query_scalar::<_, i64>("SELECT count(*) FROM ci_pending_jobs").fetch_one(db).await.unwrap();
    assert_eq!(queued().await, 0);

    // one left in the queue, with no other job to take: the next runner that looks clears it
    ci::enqueue(db, first).await.unwrap();
    assert_eq!(queued().await, 1);
    let _runner = ScriptedRunner::from_api(&srv, &r).await;
    eventually("the queue to be empty", Duration::from_secs(20), || async { (queued().await == 0).then_some(()) }).await;
    assert_eq!(ci::build(db, first).await.unwrap().unwrap().status, "canceled");
}

/// A merge request's pipeline is protected only when its source and target
/// branches both are (a merge request from protected `main` into a branch of
/// one's own must not run that branch's config with protected secrets).
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn merge_request_pipelines_are_protected_only_between_protected_branches(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let dev = srv.user("dave", false).await;
    let (_org, _sub, pid) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/projects/{pid}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    let work = srv.work_dir("prot");
    seed_repo(&work).await;
    let ci = "on: [push, merge_request]\njobs:\n  t: { image: alpine, steps: [{ run: echo }] }\n";
    commit_file(&work, WORKFLOW, ci, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "main"]).await);
    wait_jobs(&srv.state).await;
    dev.ok_post(&format!("/api/v1/projects/{pid}/repository/branches"), json!({ "branch": "mine", "ref": "main" })).await;
    // a developer's merge request from main gets no pipeline (they may not run main's);
    // a maintainer's gets one, unprotected: the target is not protected
    let mr = owner
        .ok_post(
            &format!("/api/v1/projects/{pid}/merge_requests"),
            json!({ "source_branch": "main", "target_branch": "mine", "title": "x" }),
        )
        .await;
    wait_jobs(&srv.state).await;
    let list = owner.ok_get(&format!("/api/v1/projects/{pid}/merge_requests/{}/pipelines", mr["iid"])).await;
    let pls: Vec<&serde_json::Value> = list.as_array().unwrap().iter().filter(|p| p["source"] == "merge_request_event").collect();
    assert!(!pls.is_empty(), "{list}");
    assert!(pls.iter().all(|p| p["protected"] == false), "{list}");
    let main = owner.ok_get(&format!("/api/v1/projects/{pid}/pipelines?ref=main")).await;
    assert!(
        main.as_array().unwrap().iter().any(|p| p["protected"] == true && p["source"] == "push"),
        "main's own pipeline stays protected: {main}"
    );
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_failed_pipeline_and_the_one_that_fixes_it_reach_who_started_them(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let work = srv.work_dir("notify");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let r = owner.ok_post(&format!("/api/v1/projects/{project}/runners"), json!({})).await;
    let mut runner = ScriptedRunner::from_api(&srv, &r).await;
    // a push, then its only job ends with `outcome`
    let mut run = async |n: usize, outcome: Outcome| {
        let ci = format!("on: push\njobs:\n  job: {{ image: alpine, steps: [{{ run: make v{n} }}] }}\n");
        push_files(&srv, &work, "olivia", "acme/platform/api", "main", &[(WORKFLOW, &ci)], &format!("v{n}")).await;
        runner.next().await.complete(&srv, &[], outcome).await;
    };
    let inbox = || async {
        let got = owner.ok_get("/api/v1/user/notifications").await;
        got["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| format!("{} {}", n["kind"].as_str().unwrap(), n["title"].as_str().unwrap()))
            .collect::<Vec<_>>()
    };
    let mails = |text: &str| srv.state.mailer.sent().iter().filter(|m| m.subject.contains(text)).count();

    // a pipeline that passes with nothing before it: nothing to say
    run(1, Outcome::Success).await;
    assert!(inbox().await.is_empty(), "{:?}", inbox().await);
    // a job fails: who pushed hears about it, in the app and by email
    run(2, Outcome::Failed).await;
    assert_eq!(inbox().await, ["pipeline_failed Pipeline #2 on main"]);
    assert_eq!(mails("pipeline #2 failed on main"), 1);
    // the next one passes: fixed, in the app only (its email is off by default)
    run(3, Outcome::Success).await;
    assert_eq!(inbox().await, ["pipeline_fixed Pipeline #3 on main", "pipeline_failed Pipeline #2 on main"]);
    assert_eq!(mails("passed again"), 0);
    // and the one after that is just a pipeline that passes
    run(4, Outcome::Success).await;
    assert_eq!(inbox().await.len(), 2, "{:?}", inbox().await);
    // with the email on, the next fix is mailed too
    owner.ok_put("/api/v1/user/notification_channels", json!({ "kind": "pipeline_fixed", "channel": "email", "enabled": true })).await;
    run(5, Outcome::Failed).await;
    run(6, Outcome::Success).await;
    assert_eq!(mails("pipeline #6 passed again on main"), 1);
}

/// Servers that start together on an empty database: one migrates, the others wait.
#[sqlx::test(migrations = false)]
async fn servers_starting_together_migrate_one_at_a_time(pool: sqlx::PgPool) {
    let (a, b, c) = tokio::join!(forgust_db::migrate(&pool), forgust_db::migrate(&pool), forgust_db::migrate(&pool));
    for done in [a, b, c] {
        done.unwrap();
    }
}

/// `sqlx migrate run` and earlier versions take sqlx's lock: they are waited for too.
#[sqlx::test(migrations = false)]
async fn a_migration_waits_for_sqlx_s_own_lock(pool: sqlx::PgPool) {
    use sqlx::migrate::Migrate;
    let mut other = pool.acquire().await.unwrap();
    other.lock().await.unwrap();
    let release = async {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let migrated = sqlx::query_scalar::<_, bool>("SELECT to_regclass('_sqlx_migrations') IS NOT NULL");
        assert!(!migrated.fetch_one(&pool).await.unwrap(), "it waits");
        other.unlock().await.unwrap();
    };
    let (done, ()) = tokio::join!(forgust_db::migrate(&pool), release);
    done.unwrap();
}

/// An index whose concurrent build was cut short is there but unused: it is
/// built again, whether its migration was recorded or not. In a schema whose
/// name needs quotes, too.
#[sqlx::test(migrations = false)]
async fn an_index_cut_short_is_built_again(pool: sqlx::PgPool) {
    use sqlx::ConnectOptions;
    let url = pool.connect_options().to_url_lossy();
    let options: sqlx::postgres::PgConnectOptions = url.as_str().parse().unwrap();
    sqlx::raw_sql("CREATE SCHEMA \"Forgust-Prod\"").execute(&pool).await.unwrap();
    let pool = sqlx::PgPool::connect_with(options.options([("search_path", "\"Forgust-Prod\",public")])).await.unwrap();
    forgust_db::MIGRATOR.run_to(20261224200000, &pool).await.unwrap();
    // as a build cut short leaves them: the first's migration not recorded, the second's is
    sqlx::raw_sql(
        "DELETE FROM _sqlx_migrations WHERE version = 20261224200000;
         CREATE INDEX ci_builds_definition_idx_ccnew ON ci_builds (definition_id);
         CREATE INDEX someone_elses_idx ON ci_builds (name);
         UPDATE pg_index SET indisvalid = false WHERE indexrelid IN ('ci_builds_group_live_idx'::regclass,
             'ci_builds_definition_idx'::regclass, 'ci_builds_definition_idx_ccnew'::regclass, 'someone_elses_idx'::regclass)",
    )
    .execute(&pool)
    .await
    .unwrap();
    forgust_db::migrate(&pool).await.unwrap();
    let valid = |name: &'static str| {
        sqlx::query_scalar::<_, bool>("SELECT indisvalid FROM pg_index WHERE indexrelid = to_regclass($1)").bind(name).fetch_optional(&pool)
    };
    for name in ["ci_builds_group_live_idx", "ci_builds_group_ended_idx", "ci_builds_definition_idx"] {
        assert_eq!(valid(name).await.unwrap(), Some(true), "{name}");
    }
    assert_eq!(valid("ci_builds_definition_idx_ccnew").await.unwrap(), None, "what a rebuild cut short left");
    assert_eq!(valid("someone_elses_idx").await.unwrap(), Some(false), "not ours: left alone");
}

/// Upgrading while jobs run: their 128 KiB chunks become rows starting at
/// chunk_index * 128 KiB, and their logs read and grow as before. An update
/// larger than a chunk is stored in rows of a chunk at most.
#[sqlx::test(migrations = false)]
async fn live_logs_of_running_jobs_survive_the_upgrade(pool: sqlx::PgPool) {
    use forgust_db::ci::{Append, TRACE_CHUNK, append_trace, build_for_update, read_trace};
    forgust_db::MIGRATOR.run_to(20261118100000, &pool).await.unwrap();
    let id = |sql: &'static str| sqlx::query_scalar::<_, i64>(sql);
    let ns = id("INSERT INTO namespaces (kind, name, path) VALUES ('user', 'ada', 'ada') RETURNING id").fetch_one(&pool).await.unwrap();
    let p = id("INSERT INTO projects (namespace_id, name, path) VALUES ($1, 'app', 'app') RETURNING id")
        .bind(ns)
        .fetch_one(&pool)
        .await
        .unwrap();
    let pl = id("INSERT INTO ci_pipelines (project_id, iid, ref, sha, source) VALUES ($1, 1, 'main', 'abc', 'push') RETURNING id")
        .bind(p)
        .fetch_one(&pool)
        .await
        .unwrap();
    // the old layout: chunk 0 full, chunk 1 partly
    let mut log: Vec<u8> = (0..TRACE_CHUNK + 1000).map(|i| b'a' + (i % 26) as u8).collect();
    let b = id("INSERT INTO ci_builds (pipeline_id, project_id, name, stage, stage_idx, spec, status, trace_size)
                VALUES ($1, $2, 'build', 'build', 0, '{}', 'running', $3) RETURNING id")
    .bind(pl)
    .bind(p)
    .bind(log.len() as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    let (first, second) = log.split_at(TRACE_CHUNK as usize);
    sqlx::query("INSERT INTO ci_job_trace_chunks (build_id, chunk_index, data) VALUES ($1, 0, $2), ($1, 1, $3)")
        .bind(b)
        .bind(first)
        .bind(second)
        .execute(&pool)
        .await
        .unwrap();

    // a workflow's pipeline: the upgrade that removed gitlab-runner deletes
    // the others (`20261215100000_remove_gitlab_runner`)
    forgust_db::MIGRATOR.run_to(20261215099999, &pool).await.unwrap();
    sqlx::query("UPDATE ci_pipelines SET workflow = 'ci', workflow_file = '.forgust/workflows/ci.yml' WHERE id = $1")
        .bind(pl)
        .execute(&pool)
        .await
        .unwrap();
    forgust_db::MIGRATOR.run(&pool).await.unwrap();
    assert_eq!(read_trace(&pool, b, 0, i64::MAX).await.unwrap(), log);
    let edge = TRACE_CHUNK as usize - 10;
    assert_eq!(read_trace(&pool, b, edge as i64, 30).await.unwrap(), &log[edge..edge + 30]);

    // appends after the old chunks: a small update, then one of two chunks and a half
    let big: Vec<u8> = (0..TRACE_CHUNK * 5 / 2).map(|i| b'0' + (i % 10) as u8).collect();
    for part in [&b"tail\n"[..], &big[..]] {
        let mut tx = pool.begin().await.unwrap();
        let build = build_for_update(&mut tx, b).await.unwrap().unwrap();
        let Append::Ok(size) = append_trace(&mut tx, &build, build.trace_size, part).await.unwrap() else { panic!("range mismatch") };
        tx.commit().await.unwrap();
        log.extend_from_slice(part);
        assert_eq!(size, log.len() as i64);
    }
    let rows: Vec<(i64, i32)> =
        sqlx::query_as("SELECT byte_offset, length(data) FROM ci_job_trace_chunks WHERE build_id = $1 ORDER BY byte_offset")
            .bind(b)
            .fetch_all(&pool)
            .await
            .unwrap();
    let chunk = TRACE_CHUNK as i32;
    let after = TRACE_CHUNK + 1005;
    assert_eq!(
        rows,
        [
            (0, chunk),
            (TRACE_CHUNK, 1000),
            (TRACE_CHUNK + 1000, 5),
            (after, chunk),
            (after + TRACE_CHUNK, chunk),
            (after + 2 * TRACE_CHUNK, chunk / 2)
        ]
    );
    assert_eq!(read_trace(&pool, b, 0, i64::MAX).await.unwrap(), log);
    // a read inside one row, across rows, and past the end
    for (offset, max) in
        [(TRACE_CHUNK + 1002, 2), (TRACE_CHUNK + 990, 20), (after + TRACE_CHUNK - 3, TRACE_CHUNK + 6), (log.len() as i64 - 4, 100)]
    {
        let o = offset as usize;
        let end = (o + max as usize).min(log.len());
        assert_eq!(read_trace(&pool, b, offset, max).await.unwrap(), &log[o..end], "{offset}+{max}");
    }
    assert!(read_trace(&pool, b, log.len() as i64, 10).await.unwrap().is_empty());
    assert!(read_trace(&pool, b, 5, 0).await.unwrap().is_empty());

    // a log of more than 1 MiB comes back whole, as archiving and the raw log read it
    let more = vec![b'x'; 3 << 20];
    let mut tx = pool.begin().await.unwrap();
    let build = build_for_update(&mut tx, b).await.unwrap().unwrap();
    let Append::Ok(_) = append_trace(&mut tx, &build, build.trace_size, &more).await.unwrap() else { panic!("range mismatch") };
    tx.commit().await.unwrap();
    log.extend_from_slice(&more);
    assert_eq!(read_trace(&pool, b, 0, i64::MAX).await.unwrap().len(), log.len());
}

/// A finished job's log is stored zstd-compressed, in frames: the log page
/// reads it by range and the raw view streams it whole, as before.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn archived_logs_are_compressed_and_read_by_range(pool: sqlx::PgPool) {
    let f = fixture(pool).await;
    let mut runner = new_runner(&f, json!({ "description": "scripted" })).await;
    let job = runner.next().await;
    let id = job.job.id.0;
    // 2.5 MiB of build output
    let mut log = String::new();
    for i in 0.. {
        if log.len() >= 5 << 19 {
            break;
        }
        let line = format!("\x1b[32;1m$ cargo build\x1b[0;m Compiling crate-{} v0.{}.{} (step {i})", i % 211, i % 7, i % 13);
        job.line(&line);
        log.push_str(&line);
        log.push('\n');
    }
    job.complete(&f.srv, &[], Outcome::Success).await;
    forgust_server::ci::trace::archive(&f.srv.state, id).await.unwrap();

    // the raw view: the whole log, as the runner sent it (each line stamped)
    let (s, raw) = f.owner.get_bytes(&format!("/api/v1/projects/{}/jobs/{id}/raw", f.project)).await;
    assert_eq!(s, 200);
    let raw = String::from_utf8(raw).unwrap();
    assert!(plain_log(&raw) == log, "the raw view: {} bytes, {} of them output", raw.len(), log.len());
    let db = &f.srv.state.db;
    let a = forgust_db::ci::artifact(db, id, "trace").await.unwrap().unwrap();
    assert_eq!(a.file_format, "zstd");
    assert!(a.blob_key.ends_with(".log.zst"), "{}", a.blob_key);
    assert!(a.size * 8 < raw.len() as i64, "{} bytes stored for {}", a.size, raw.len());
    let chunks: i64 =
        sqlx::query_scalar("SELECT count(*) FROM ci_job_trace_chunks WHERE build_id = $1").bind(id).fetch_one(db).await.unwrap();
    assert_eq!(chunks, 0);
    // the log page reads it in pieces of at most 1 MiB, from any offset
    let trace = format!("/api/v1/projects/{}/jobs/{id}/trace", f.project);
    let mut read = String::new();
    loop {
        let t = f.owner.ok_get(&format!("{trace}?offset={}", read.len())).await;
        read.push_str(t["content"].as_str().unwrap());
        if t["complete"] == true {
            break;
        }
        assert_eq!(t["more"], true, "{}", read.len());
    }
    assert!(read == raw, "read in pieces: {} bytes of {}", read.len(), raw.len());
    let mid = (1 << 20) - 7;
    let t = f.owner.ok_get(&format!("{trace}?offset={mid}")).await;
    assert!(t["content"].as_str().unwrap() == &raw[mid..mid + (1 << 20)], "a piece across two frames");
}

/// Jobs point to their definition, stored once per project and content: a
/// second pipeline of the same workflow adds none, nor does a retry, and a
/// job made before definitions keeps its spec until the CI sweep moves it.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn job_definitions_are_stored_once(pool: sqlx::PgPool) {
    let f = fixture(pool).await;
    let db = f.srv.state.db.clone();
    let count = |sql: &'static str| {
        let db = db.clone();
        async move { sqlx::query_scalar::<_, i64>(sql).fetch_one(&db).await.unwrap() }
    };
    let jobs = "SELECT count(*) FROM ci_builds";
    let definitions = "SELECT count(*) FROM ci_job_definitions";
    let inline = "SELECT count(*) FROM ci_builds WHERE spec IS NOT NULL";
    assert_eq!((count(jobs).await, count(definitions).await, count(inline).await), (3, 3, 0));

    // the runner gets the job its definition describes
    let mut runner = new_runner(&f, json!({ "description": "scripted" })).await;
    let job = runner.next().await;
    assert_eq!(job.job.name, "build");
    assert!(
        job.job
            .steps
            .iter()
            .any(|s| matches!(&s.kind, StepKind::Run { script, .. } if script.as_plain() == Some("echo $GREETING > out.txt")))
    );
    assert!(job.job.image.as_ref().unwrap().name.starts_with("alpine:3.20"), "{}", job.job.image.as_ref().unwrap().name);
    let id = job.job.id.0;
    job.complete(&f.srv, &[], Outcome::Failed).await;
    // nothing else to run (test and tagged needed build): the runner goes,
    // so the jobs below stay in the queue
    assert!(runner.idle().await);
    runner.stop().await;
    f.owner.ok_post(&format!("/api/v1/projects/{}/pipelines", f.project), json!({ "ref": "main" })).await;
    wait_jobs(&f.srv.state).await;
    assert_eq!((count(jobs).await, count(definitions).await), (6, 3), "the same workflow: no new definition");
    let retried = f.owner.ok_post(&format!("/api/v1/projects/{}/jobs/{id}/retry", f.project), json!({})).await;
    assert_eq!((count(jobs).await, count(definitions).await), (7, 3), "a retry adds no definition");

    // jobs made before definitions hold their spec in their row (here the
    // pipeline's four, the retry included): read the same, then moved by the
    // sweep, without a definition more
    let pipeline = forgust_db::ci::build(&db, id).await.unwrap().unwrap().pipeline_id;
    let page = format!("/api/v1/projects/{}/jobs/{}", f.project, retried["id"]);
    // the job page, but for its time in the queue (it grows while it waits)
    let job_page = || async {
        let mut j = f.owner.ok_get(&page).await;
        j.as_object_mut().unwrap().remove("queued_duration");
        j
    };
    let before = job_page().await;
    sqlx::query(
        "UPDATE ci_builds b SET spec = d.spec, definition_id = NULL FROM ci_job_definitions d
          WHERE d.id = b.definition_id AND b.pipeline_id = $1",
    )
    .bind(pipeline)
    .execute(&db)
    .await
    .unwrap();
    assert_eq!(count(inline).await, 4);
    assert_eq!(job_page().await, before);
    // a sweep leaves the jobs another transaction holds to the next one
    for _ in 0..50 {
        forgust_server::ci::sweep(&f.srv.state).await.unwrap();
        if count(inline).await == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!((count(inline).await, count(definitions).await), (0, 3));
    assert_eq!(job_page().await, before);
    for b in forgust_db::ci::builds_of_pipeline(&db, pipeline).await.unwrap() {
        let planned = forgust_server::ci::workflows::planned_job(&b).expect("a workflow job");
        let greeting = planned.env.iter().rev().find(|v| v.name == "GREETING").map(|v| v.value.as_str());
        assert_eq!(greeting, Some("hello"), "{}", b.name);
    }

    // a new commit adds no definition either: its jobs check it out all the same
    push_files(&f.srv, &f.srv.work_dir("ci"), "olivia", "acme/platform/api", "main", &[("NOTES.md", "notes\n")], "notes").await;
    let sha = must(git(&f.srv.work_dir("ci"), &["rev-parse", "HEAD"]).await);
    assert_eq!((count(jobs).await, count(definitions).await), (10, 3), "the same workflow at another commit");
    let mut runner = new_runner(&f, json!({ "description": "scripted" })).await;
    let job = runner.next_where(&f.srv, |j| j.get("CI_COMMIT_SHA").as_deref() == Some(sha.as_str())).await;
    let checkout = job.checkout().expect("a checkout");
    assert_eq!((checkout.sha.as_str(), checkout.git_ref.as_str()), (sha.as_str(), "refs/heads/main"));
    let id = job.job.id.0;
    job.complete(&f.srv, &[], Outcome::Success).await;

    // a job run again after the project moved clones from where it is now, with the token for this forge only
    let beta = f.owner.ok_post("/api/v1/groups", json!({ "name": "Beta", "path": "beta" })).await;
    f.owner.ok_post(&format!("/api/v1/projects/{}/transfer", f.project), json!({ "namespace_id": beta["id"] })).await;
    let retried = f.owner.ok_post(&format!("/api/v1/projects/{}/jobs/{id}/retry", f.project), json!({})).await;
    assert_eq!(count(definitions).await, 3, "a retry adds no definition");
    let job = runner.next_where(&f.srv, |j| j.job.id.0 == retried["id"].as_i64().unwrap()).await;
    let checkout = job.checkout().expect("a checkout");
    let forge = f.srv.state.cfg.server.external_url.trim_end_matches('/').to_string();
    assert_eq!(checkout.url, format!("{forge}/beta/api.git"));
    assert_eq!(checkout.base.as_deref(), Some(format!("{forge}/").as_str()));
    assert_eq!(checkout.sha, sha);
    job.complete(&f.srv, &[], Outcome::Success).await;
    runner.stop().await;

    // a project's definitions go with it
    let (s, b) = f.owner.delete(&format!("/api/v1/projects/{}", f.project)).await;
    assert!(s < 300, "{s} {b}");
    wait_jobs(&f.srv.state).await;
    assert_eq!((count(jobs).await, count(definitions).await), (0, 0));
}
