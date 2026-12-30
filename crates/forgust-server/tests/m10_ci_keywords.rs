//! CI keywords of workflow jobs, driven by a scripted Forgust runner:
//! environments and deployments, protected environments, resource groups
//! (`concurrency` on a job), delayed jobs, coverage, `release:`, Pages,
//! `id-tokens`, retries, and a blocked user's jobs.

mod common;

use common::*;
use serde_json::{Value, json};

const REPO: &str = "acme/platform/api";
const CI_FILE: &str = ".forgust/workflows/ci.yml";

/// A workflow run on every push to a branch, with `jobs` (YAML indented by
/// two spaces, as under `jobs:`).
fn workflow(jobs: &str) -> String {
    format!("on: push\ndefaults: {{ image: alpine }}\njobs:\n{jobs}")
}

struct Fx {
    srv: TestServer,
    owner: Client,
    project: i64,
    work: std::path::PathBuf,
    /// The project's runner, connected when a test first asks for a job: until
    /// then the jobs stay pending.
    runner: Option<ScriptedRunner>,
}

impl Fx {
    async fn runner(&mut self) -> &mut ScriptedRunner {
        if self.runner.is_none() {
            self.runner = Some(project_runner_of(&self.srv, &self.owner, self.project, &[], true).await);
        }
        self.runner.as_mut().unwrap()
    }

    /// The next job a runner gets.
    async fn next(&mut self) -> RunningJob {
        self.runner().await.next().await
    }

    /// Whether no runner gets a job for a moment.
    async fn idle(&mut self) -> bool {
        self.runner().await.idle().await
    }

    /// Disconnect the runner: jobs stay pending until the next one connects.
    async fn disconnect(&mut self) {
        if let Some(r) = self.runner.take() {
            r.stop().await;
        }
    }
}

async fn fixture(pool: sqlx::PgPool, files: &[(&str, &str)]) -> Fx {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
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
    Fx { srv, owner, project, work, runner: None }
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

fn status(p: &Value, name: &str) -> String {
    job_named(p, name)["status"].as_str().unwrap().to_string()
}

/// The owner plays or retries (`action`) a job of pipeline `iid`.
async fn job_action(fx: &Fx, iid: i64, name: &str, action: &str) {
    let id = job_named(&pipeline(fx, iid).await, name)["id"].as_i64().unwrap();
    fx.owner.ok_post(&format!("/api/v1/projects/{}/jobs/{id}/{action}", fx.project), json!({})).await;
}

async fn srv_member(fx: &Fx, user: &str, role: &str) {
    fx.srv.user(user, false).await;
    fx.owner.ok_post(&format!("/api/v1/projects/{}/members", fx.project), json!({ "username": user, "access_level": role })).await;
}

async fn protect_production_and_main(fx: &Fx) {
    fx.owner
        .ok_post(
            &format!("/api/v1/projects/{}/protected_environments", fx.project),
            json!({ "name": "production", "deploy_access_level": "maintainer" }),
        )
        .await;
    srv_member(fx, "dave", "developer").await;
    fx.owner
        .ok_post(
            &format!("/api/v1/projects/{}/protected_branches", fx.project),
            json!({ "name": "main", "push_access_level": "developer" }),
        )
        .await;
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn environments_deployments_and_stopping(pool: sqlx::PgPool) {
    let ci = workflow(
        r#"  deploy:
    environment: { name: "review/${{ ref }}", url: "https://${{ ref }}.example.com", on-stop: stop, auto-stop-in: 1 week }
    steps: [{ run: deploy }]
  stop:
    environment: { name: "review/${{ ref }}", action: stop }
    when: manual
    steps: [{ run: teardown }]
"#,
    );
    let mut fx = fixture(pool, &[(CI_FILE, &ci)]).await;
    let job = fx.next().await;
    assert_eq!(job.job.name, "deploy");
    assert_eq!(job.value("CI_ENVIRONMENT_NAME"), Some("review/main"));
    assert_eq!(job.value("CI_ENVIRONMENT_URL"), Some("https://main.example.com"));
    assert_eq!(job.value("CI_ENVIRONMENT_TIER"), Some("development"));
    assert_eq!(job.value("CI_ENVIRONMENT_ACTION"), Some("start"));
    let envs_path = format!("/api/v1/projects/{}/environments", fx.project);
    eventually("the deployment to run", std::time::Duration::from_secs(10), || async {
        let envs = fx.owner.ok_get(&envs_path).await;
        (envs[0]["name"] == "review/main" && envs[0]["last_deployment"]["status"] == "running").then_some(())
    })
    .await;
    let id = job.job.id.0;
    job.complete(&fx.srv, &[], Outcome::Success).await;
    let envs = fx.owner.ok_get(&envs_path).await;
    let env = &envs[0];
    assert_eq!(env["last_deployment"]["status"], "success", "{env}");
    assert_eq!((env["state"].as_str(), env["external_url"].as_str()), (Some("available"), Some("https://main.example.com")));
    assert!(env["auto_stop_at"].is_string() && env["stop_build_id"].is_i64(), "{env}");
    // the job leads to its environment, the deployment to its pipeline
    let eid = env["id"].as_i64().unwrap();
    let j = fx.owner.ok_get(&format!("/api/v1/projects/{}/jobs/{id}", fx.project)).await;
    assert_eq!(j["environment"]["id"], eid, "{j}");
    let detail = fx.owner.ok_get(&format!("{envs_path}/{eid}")).await;
    assert_eq!(
        (detail["deployments"][0]["pipeline_iid"].as_i64(), &detail["deployments"][0]["merge_request"]),
        (Some(1), &Value::Null),
        "{detail}"
    );
    // how long it took is its job's run
    assert!(detail["deployments"][0]["job_duration"].as_f64().is_some_and(|s| s >= 0.0), "{detail}");
    // stopping it runs the stop job
    fx.owner.ok_post(&format!("{envs_path}/{eid}/stop"), json!({})).await;
    let detail = fx.owner.ok_get(&format!("{envs_path}/{eid}")).await;
    assert_eq!(detail["state"], "stopping");
    let stop = fx.next().await;
    assert_eq!((stop.job.name.as_str(), stop.value("CI_ENVIRONMENT_ACTION")), ("stop", Some("stop")));
    stop.complete(&fx.srv, &[], Outcome::Success).await;
    let detail = fx.owner.ok_get(&format!("{envs_path}/{eid}")).await;
    assert_eq!(detail["state"], "stopped");
    assert_eq!(detail["deployments"].as_array().unwrap().len(), 1);
    // a stopped environment can be deleted
    assert_eq!(fx.owner.delete(&format!("{envs_path}/{eid}")).await.0, 200);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn protected_environments_and_resource_groups(pool: sqlx::PgPool) {
    let ci = workflow("  deploy:\n    environment: production\n    concurrency: production\n    steps: [{ run: deploy }]\n");
    let mut fx = fixture(pool, &[("README.md", "x\n")]).await;
    // only Maintainers deploy to production
    protect_production_and_main(&fx).await;
    commit_file(&fx.work, CI_FILE, &ci, "ci").await;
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
    let deploy = fx.next().await;
    assert_eq!(deploy.job.pipeline_id, p3["id"].as_i64().unwrap(), "pipeline 3's deploy");
    deploy.complete(&fx.srv, &[], Outcome::Success).await;
    let mut dave = Client::new(&fx.srv.base);
    dave.login("dave", &password("dave")).await;
    let path = format!("/api/v1/projects/{}/environments", fx.project);
    let envs = dave.ok_get(&path).await;
    let eid = envs[0]["id"].as_i64().unwrap();
    assert_eq!(envs[0]["can_stop"], false, "{envs}");
    let detail = dave.ok_get(&format!("{path}/{eid}")).await;
    // and which role it asks for
    assert_eq!(
        (&detail["can_stop"], &detail["protected"], &detail["deploy_role"]),
        (&json!(false), &json!(true), &json!("maintainer")),
        "{detail}"
    );
    assert_eq!(dave.post(&format!("{path}/{eid}/stop"), json!({})).await.0, 403);
    assert_eq!(fx.owner.ok_get(&path).await[0]["can_stop"], true);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_resource_group_runs_one_job_at_a_time(pool: sqlx::PgPool) {
    let ci = workflow(
        "  a: { concurrency: db, steps: [{ run: x }] }\n  b: { concurrency: db, steps: [{ run: y }] }\n  c: { steps: [{ run: z }] }\n",
    );
    let mut fx = fixture(pool, &[(CI_FILE, &ci)]).await;
    let p = pipeline(&fx, 1).await;
    assert_eq!(job_named(&p, "a")["status"], "pending");
    assert_eq!(job_named(&p, "b")["status"], "waiting_for_resource");
    assert_eq!(job_named(&p, "c")["status"], "pending");
    let first = fx.next().await;
    let second = fx.next().await;
    let mut names = [first.job.name.clone(), second.job.name.clone()];
    names.sort();
    assert_eq!(names, ["a", "c"]);
    assert!(fx.idle().await, "b waits");
    let a = if first.job.name == "a" { first } else { second };
    a.complete(&fx.srv, &[], Outcome::Success).await;
    let b = fx.next().await;
    assert_eq!(b.job.name, "b", "b runs now");
}

/// `cancel-in-progress` on a job's `concurrency`: the newest pipeline wins,
/// whatever the order its jobs get ready in, and never two jobs run at once.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_newer_job_cancels_the_older_ones_of_its_group(pool: sqlx::PgPool) {
    let ci = workflow(
        "  deploy: { concurrency: { group: prod, cancel-in-progress: true }, steps: [{ run: x }] }\n  again: { when: manual, concurrency: { group: prod, cancel-in-progress: true }, steps: [{ run: y }] }\n  lint: { steps: [{ run: z }] }\n",
    );
    let mut fx = fixture(pool, &[(CI_FILE, &ci)]).await;
    // not the project's setting, which cancels whole pipelines
    keep_redundant(&fx).await;
    // kept: a job let go of here is one its runner lost
    let _older = [fx.next().await, fx.next().await];
    // one that waits its turn is canceled as well as the one that runs
    job_action(&fx, 1, "again", "play").await;
    let p = pipeline(&fx, 1).await;
    assert_eq!((status(&p, "deploy"), status(&p, "again")), ("running".into(), "waiting_for_resource".into()), "{p}");
    push_files(&fx.srv, &fx.work, "olivia", REPO, "main", &[("a.txt", "a")], "more").await;
    let (a, b) = (fx.next().await, fx.next().await);
    let (newer, _lint) = if a.job.name == "deploy" { (a, b) } else { (b, a) };
    assert_eq!(newer.job.name, "deploy");
    let (p1, p2) = (pipeline(&fx, 1).await, pipeline(&fx, 2).await);
    assert_eq!((status(&p1, "deploy"), status(&p1, "again")), ("canceled".into(), "canceled".into()), "{p1}");
    assert_eq!(status(&p1, "lint"), "running", "not of the group: {p1}");
    let time = |j: &Value, k: &str| chrono::DateTime::parse_from_rfc3339(j[k].as_str().unwrap()).unwrap();
    let (stopped, started) = (time(job_named(&p1, "deploy"), "finished_at"), time(job_named(&p2, "deploy"), "started_at"));
    assert!(stopped <= started, "one at a time: {stopped} {started}");

    // an older pipeline's job that gets ready later cancels nothing: it waits
    job_action(&fx, 1, "deploy", "retry").await;
    let (p1, p2) = (pipeline(&fx, 1).await, pipeline(&fx, 2).await);
    assert_eq!((status(&p1, "deploy"), status(&p2, "deploy")), ("waiting_for_resource".into(), "running".into()), "{p1} {p2}");
    // nor does one of the same pipeline, but it takes the older one's turn
    job_action(&fx, 2, "again", "play").await;
    let (p1, p2) = (pipeline(&fx, 1).await, pipeline(&fx, 2).await);
    assert_eq!((status(&p2, "deploy"), status(&p2, "again")), ("running".into(), "waiting_for_resource".into()), "{p2}");
    assert_eq!(status(&p1, "deploy"), "canceled", "{p1}");
    newer.complete(&fx.srv, &[], Outcome::Success).await;
    assert_eq!(fx.next().await.job.name, "again");
}

/// Pushes cancel no older pipeline of the branch: only `concurrency` does.
async fn keep_redundant(fx: &Fx) {
    let url = format!("/api/v1/projects/{}/ci/settings", fx.project);
    let mut settings = fx.owner.ok_get(&url).await;
    settings["auto_cancel_redundant"] = json!(false);
    fx.owner.ok_put(&url, settings).await;
}

/// The group goes to the newer job that waits for it, not to what the older
/// pipeline still has: a job made ready by the cancel, or the next attempt of
/// one that failed as the newer one came.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_newer_job_goes_before_what_the_older_pipeline_has_left(pool: sqlx::PgPool) {
    let ci = workflow(
        "  deploy: { concurrency: { group: prod, cancel-in-progress: true }, retry: 1, steps: [{ run: x }] }\n  cleanup: { needs: [deploy], when: always, concurrency: prod, steps: [{ run: y }] }\n",
    );
    let mut fx = fixture(pool, &[(CI_FILE, &ci)]).await;
    keep_redundant(&fx).await;
    push_files(&fx.srv, &fx.work, "olivia", REPO, "main", &[("a.txt", "a")], "second").await;
    let (p1, p2) = (pipeline(&fx, 1).await, pipeline(&fx, 2).await);
    assert_eq!((status(&p1, "deploy"), status(&p1, "cleanup")), ("canceled".into(), "canceled".into()), "{p1}");
    assert_eq!(status(&p2, "deploy"), "pending", "{p2}");

    // the second one's deploy failed, and the third one's comes before its next
    // attempt is there: as if, since no test can hold it there
    let older = fx.next().await;
    let set = async |status: &str| {
        sqlx::query("UPDATE ci_builds SET status = $2 WHERE id = $1")
            .bind(older.job.id.0)
            .bind(status)
            .execute(&fx.srv.state.db)
            .await
            .unwrap();
    };
    set("failed").await;
    push_files(&fx.srv, &fx.work, "olivia", REPO, "main", &[("b.txt", "b")], "third").await;
    set("running").await;
    older.complete(&fx.srv, &[], Outcome::ExitCode(1)).await;
    stopped_before_its_retry(&pipeline(&fx, 2).await, "deploy");
}

/// What `cancel-in-progress` leaves alone: a job its user could not cancel by
/// hand, and one that stops an environment. It waits for them.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_newer_job_waits_for_those_it_may_not_cancel(pool: sqlx::PgPool) {
    let ci = workflow(
        "  deploy: { concurrency: { group: prod, cancel-in-progress: true }, environment: { name: review, on-stop: stop }, steps: [{ run: x }] }\n  stop: { when: manual, concurrency: prod, environment: { name: review, action: stop }, steps: [{ run: y }] }\n",
    );
    let mut fx = fixture(pool, &[(CI_FILE, &ci)]).await;
    keep_redundant(&fx).await;
    srv_member(&fx, "dave", "developer").await;
    let protected = json!({ "name": "main", "push_access_level": "maintainer", "merge_access_level": "maintainer" });
    fx.owner.ok_post(&format!("/api/v1/projects/{}/protected_branches", fx.project), protected).await;
    let deploy = fx.next().await;
    push_files(&fx.srv, &fx.work, "dave", REPO, "feature", &[("a.txt", "a")], "mine now").await;
    let (p1, p2) = (pipeline(&fx, 1).await, pipeline(&fx, 2).await);
    assert_eq!((status(&p1, "deploy"), status(&p2, "deploy")), ("running".into(), "waiting_for_resource".into()), "{p1} {p2}");
    deploy.complete(&fx.srv, &[], Outcome::Success).await;
    fx.next().await.complete(&fx.srv, &[], Outcome::Success).await;

    job_action(&fx, 1, "stop", "play").await;
    let stop = fx.next().await;
    assert_eq!(stop.job.name, "stop");
    push_files(&fx.srv, &fx.work, "olivia", REPO, "main", &[("b.txt", "b")], "newer").await;
    let (p1, p3) = (pipeline(&fx, 1).await, pipeline(&fx, 3).await);
    assert_eq!((status(&p1, "stop"), status(&p3, "deploy")), ("running".into(), "waiting_for_resource".into()), "{p1} {p3}");
    stop.complete(&fx.srv, &[], Outcome::Success).await;
    assert_eq!(fx.next().await.job.name, "deploy");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn delayed_jobs_wait_then_run(pool: sqlx::PgPool) {
    let ci = workflow(
        "  later: { when: delayed, start-in: 1h, steps: [{ run: x }] }\n  later2: { when: delayed, start-in: 10m, steps: [{ run: y }] }\n  later3: { when: delayed, start-in: 5m, steps: [{ run: z }] }\n",
    );
    let mut fx = fixture(pool, &[(CI_FILE, &ci)]).await;
    let p = pipeline(&fx, 1).await;
    assert_eq!(p["status"], "scheduled");
    let later = job_named(&p, "later");
    assert_eq!(later["status"], "scheduled");
    let at = chrono::DateTime::parse_from_rfc3339(later["scheduled_at"].as_str().unwrap()).unwrap();
    let wait = at.signed_duration_since(chrono::Utc::now()).num_minutes();
    assert!((58..=60).contains(&wait), "{wait} minutes");
    assert!(fx.idle().await);
    // its time comes
    sqlx::query("UPDATE ci_builds SET scheduled_at = now() - interval '1 second' WHERE name = 'later'")
        .execute(&fx.srv.state.db)
        .await
        .unwrap();
    forgust_server::ci::sweep(&fx.srv.state).await.unwrap();
    assert_eq!(fx.next().await.job.name, "later");
    // someone runs one now, and holds the other
    let base = format!("/api/v1/projects/{}/jobs", fx.project);
    fx.owner.ok_post(&format!("{base}/{}/play", job_named(&p, "later2")["id"]), json!({})).await;
    assert_eq!(fx.next().await.job.name, "later2");
    let held = fx.owner.ok_post(&format!("{base}/{}/unschedule", job_named(&p, "later3")["id"]), json!({})).await;
    assert_eq!(held["status"], "manual");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn coverage_and_release(pool: sqlx::PgPool) {
    // branches only: the tag the release makes starts nothing
    let ci = workflow(
        r#"  test:
    coverage: '/TOTAL.*\s(\d+(?:\.\d+)?)%/'
    steps: [{ run: make test }]
  release:
    needs: [test]
    release:
      tag-name: v1.0
      name: Release ${{ ref }}
      description: Built by the release job
    steps: [{ run: echo }]
"#,
    )
    .replace("on: push\n", "on: { push: { branches: ['**'] } }\n");
    let mut fx = fixture(pool, &[(CI_FILE, &ci)]).await;
    let test = fx.next().await;
    assert_eq!(test.job.name, "test");
    test.line("running tests");
    test.line("TOTAL    120    18    85.50%");
    test.complete(&fx.srv, &[], Outcome::Success).await;
    // the release job runs once the test job's log was read
    let rel = fx.next().await;
    assert_eq!(rel.job.name, "release");
    let p = pipeline(&fx, 1).await;
    assert_eq!(job_named(&p, "test")["coverage"], 85.5);
    assert_eq!(p["coverage"], 85.5);
    rel.complete(&fx.srv, &[], Outcome::Success).await;
    let r = fx.owner.ok_get(&format!("/api/v1/projects/{}/releases/v1.0", fx.project)).await;
    assert_eq!((r["name"].as_str(), r["description"].as_str()), (Some("Release main"), Some("Built by the release job")), "{r}");
    assert!(fx.srv.state.storage.resolve(fx.project, "refs/tags/v1.0").await.unwrap().is_some(), "the tag was created");
    let pipelines = fx.owner.ok_get(&format!("/api/v1/projects/{}/pipelines", fx.project)).await;
    assert_eq!(pipelines.as_array().unwrap().len(), 1, "no pipeline for the tag: {pipelines}");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn coverage_change_on_merge_requests(pool: sqlx::PgPool) {
    let ci = workflow("  test:\n    coverage: '/TOTAL.*\\s(\\d+(?:\\.\\d+)?)%/'\n    steps: [{ run: make test }]\n");
    let mut fx = fixture(pool, &[(CI_FILE, &ci)]).await;
    let main = fx.next().await;
    main.line("TOTAL    120    19    84.20%");
    main.complete(&fx.srv, &[], Outcome::Success).await;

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

    let topic = fx.next().await;
    topic.line("TOTAL    120    18    85.10%");
    topic.complete(&fx.srv, &[], Outcome::Success).await;
    let c = fx.owner.ok_get(&url).await;
    assert_eq!(c, json!({ "head": { "pipeline_iid": 2, "coverage": 85.1 }, "base": { "pipeline_iid": 1, "coverage": 84.2 } }));
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn coverage_badge(pool: sqlx::PgPool) {
    let ci = workflow(
        "  test:\n    coverage: '/TOTAL.*\\s(\\d+(?:\\.\\d+)?)%/'\n    steps: [{ run: make test }]\n  lint:\n    steps: [{ run: make lint }]\n",
    );
    let mut fx = fixture(pool, &[(CI_FILE, &ci), ("docs/badges/main/coverage.svg", "<svg>mine</svg>")]).await;
    let owner = fx.owner.clone();
    let badge = |path: &str| {
        let owner = owner.clone();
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
        let job = fx.next().await;
        if job.job.name == "test" {
            job.line("TOTAL    120    19    84.20%");
        }
        job.complete(&fx.srv, &[], Outcome::Success).await;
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
async fn id_tokens_are_signed_jwts(pool: sqlx::PgPool) {
    use base64::Engine;
    let ci = workflow(
        "  deploy:\n    environment: production\n    id-tokens:\n      AWS_TOKEN:\n        aud: https://sts.amazonaws.com\n    steps: [{ run: x }]\n",
    );
    let mut fx = fixture(pool, &[(CI_FILE, &ci)]).await;
    let job = fx.next().await;
    let jwt = job.get("AWS_TOKEN").expect("the token variable");
    assert!(job.masked("AWS_TOKEN"));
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

/// Pages: a passing `pages:` job's `public/` becomes the project's
/// site on `<namespace>.<pages domain>`, for public projects, with its own
/// headers and nothing outside the published folder.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn pages_sites(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| {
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
    let work = srv.work_dir("pages");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(
        &work,
        CI_FILE,
        &workflow("  pages:\n    pages: true\n    artifacts: { paths: [public], expire-in: 1 day }\n    steps: [{ run: make site }]\n"),
        "ci",
    )
    .await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&srv.state).await;
    let mut fx = Fx { srv, owner, project, work, runner: None };

    let job = fx.next().await;
    assert_eq!(job.value("CI_PAGES_URL"), Some("http://acme.pages.test/platform/api"));
    let id = job.job.id.0;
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
    job.complete(&fx.srv, &[("archive", &zip)], Outcome::Success).await;
    let info = fx.owner.ok_get(&format!("/api/v1/projects/{project}/pages")).await;
    assert_eq!(
        (info["url"].as_str(), info["deployment"]["publish"].as_str()),
        (Some("http://acme.pages.test/platform/api/"), Some("public")),
        "{info}"
    );
    let kept: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT expire_at FROM ci_job_artifacts WHERE build_id = $1 AND file_type = 'archive'")
            .bind(id)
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
    let ci = workflow(
        "  deploy: { environment: production, steps: [{ run: deploy }] }\n  smoke: { needs: [deploy], steps: [{ run: smoke }] }\n  alert: { needs: [deploy], when: on_failure, steps: [{ run: alert }] }\n",
    );
    let mut fx = fixture(pool, &[("README.md", "x\n")]).await;
    protect_production_and_main(&fx).await;
    commit_file(&fx.work, CI_FILE, &ci, "ci").await;
    must(git(&fx.work, &["push", "-q", &fx.srv.http_url("dave", REPO), "main"]).await);
    wait_jobs(&fx.srv.state).await;
    let p = pipeline(&fx, 1).await;
    assert_eq!(job_named(&p, "deploy")["failure_reason"], "protected_environment_failure", "{p}");
    assert_eq!(job_named(&p, "smoke")["status"], "skipped", "{p}");
    assert_eq!(job_named(&p, "alert")["status"], "pending", "{p}");
    assert_eq!(p["status"], "running", "{p}");
    // and it ends with the last of them
    let alert = fx.next().await;
    assert_eq!(alert.job.name, "alert", "the on_failure job runs");
    alert.complete(&fx.srv, &[], Outcome::Success).await;
    assert_eq!(pipeline(&fx, 1).await["status"], "failed");
}

/// What a failure skipped gives nothing to the jobs after it: they are skipped too, from one to the
/// next, a manual one as well, and run once what failed is retried. A `when: on_failure` job runs
/// for what it needs itself (no rollback of a deploy that never ran), and keeps no job from running
/// when it had nothing to do.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn what_a_failure_skipped_skips_the_jobs_after_it(pool: sqlx::PgPool) {
    // written last first: what counts is who needs whom
    let ci = workflow(
        "  report: { needs: [image], when: always, steps: [{ run: report }] }\n  alert: { needs: [lint], when: on_failure, steps: [{ run: alert }] }\n  after: { needs: [rollback], steps: [{ run: after }] }\n  rollback: { needs: [image], when: on_failure, steps: [{ run: rollback }] }\n  deploy: { needs: [build], when: manual, steps: [{ run: deploy }] }\n  image: { needs: [build], steps: [{ run: image }] }\n  build: { needs: [lint], steps: [{ run: make }] }\n  lint: { steps: [{ run: lint }] }\n",
    );
    let mut fx = fixture(pool, &[(CI_FILE, &ci)]).await;
    let lint = fx.next().await;
    assert_eq!(lint.job.name, "lint");
    lint.complete(&fx.srv, &[], Outcome::ExitCode(1)).await;
    let p = pipeline(&fx, 1).await;
    for name in ["build", "image", "deploy", "rollback", "after"] {
        assert_eq!(status(&p, name), "skipped", "{name}: {p}");
    }
    let mut ran = Vec::new();
    for _ in 0..2 {
        let job = fx.next().await;
        ran.push(job.job.name.clone());
        job.complete(&fx.srv, &[], Outcome::Success).await;
    }
    ran.sort();
    assert_eq!(ran, ["alert", "report"]);
    assert_eq!(pipeline(&fx, 1).await["status"], "failed", "nothing is left to run");

    // lint alone is run again, and passes: what it had skipped runs, and there is nothing to roll back
    let lint = job_named(&p, "lint")["id"].as_i64().unwrap();
    fx.owner.ok_post(&format!("/api/v1/projects/{}/jobs/{lint}/retry", fx.project), json!({})).await;
    for name in ["lint", "build", "image", "after"] {
        let job = fx.next().await;
        assert_eq!(job.job.name, name);
        job.complete(&fx.srv, &[], Outcome::Success).await;
    }
    let p = pipeline(&fx, 1).await;
    assert_eq!((status(&p, "deploy").as_str(), status(&p, "rollback").as_str()), ("manual", "skipped"), "{p}");
}

/// The job next in a resource group's queue may be refused when its turn
/// comes (its user may no longer deploy there): the group passes on to the
/// job after it rather than staying with nobody.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_refused_job_passes_its_resource_group_on(pool: sqlx::PgPool) {
    let ci = workflow("  deploy:\n    environment: production\n    concurrency: production\n    steps: [{ run: deploy }]\n");
    let mut fx = fixture(pool, &[(CI_FILE, &ci)]).await;
    let first = fx.next().await;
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
    first.complete(&fx.srv, &[], Outcome::Success).await;
    let next = fx.next().await;
    assert_eq!(next.job.pipeline_id, pipeline(&fx, 3).await["id"].as_i64().unwrap(), "the group went on to the next job");
    let p2 = pipeline(&fx, 2).await;
    assert_eq!(job_named(&p2, "deploy")["failure_reason"], "protected_environment_failure", "{p2}");
}

/// A failed attempt that is retried is not the job's failure yet: the jobs
/// after it wait for the retry, and what its exit code allowed
/// (`allow-failure: { exit-codes }`) does not carry over to the next attempt.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_retried_attempt_is_not_the_jobs_failure(pool: sqlx::PgPool) {
    let ci = workflow(
        "  flaky:\n    retry: { max: 1, exit-codes: [137] }\n    steps: [{ run: x }]\n  later:\n    needs: [flaky]\n    steps: [{ run: y }]\n",
    );
    let mut fx = fixture(pool, &[(CI_FILE, &ci)]).await;
    let first = fx.next().await;
    assert_eq!(first.job.name, "flaky");
    first.complete(&fx.srv, &[], Outcome::ExitCode(137)).await;
    let p = pipeline(&fx, 1).await;
    assert_eq!(job_named(&p, "later")["status"], "created", "nothing skipped: {p}");
    let second = fx.next().await;
    assert_eq!(second.job.name, "flaky", "the retry runs");
    second.complete(&fx.srv, &[], Outcome::Success).await;
    let later = fx.next().await;
    assert_eq!(later.job.name, "later");
    later.complete(&fx.srv, &[], Outcome::Success).await;
    assert_eq!(pipeline(&fx, 1).await["status"], "success");

    // killed (137), allowed to fail and retried; the retry fails otherwise: a failure
    let ci = workflow(
        "  flaky:\n    retry: { max: 1, exit-codes: [137] }\n    allow-failure: { exit-codes: [137] }\n    steps: [{ run: x }]\n  later:\n    needs: [flaky]\n    steps: [{ run: y }]\n",
    );
    push_files(&fx.srv, &fx.work, "olivia", REPO, "main", &[(CI_FILE, &ci)], "ci change").await;
    let first = fx.next().await;
    assert_eq!(first.job.name, "flaky");
    first.complete(&fx.srv, &[], Outcome::ExitCode(137)).await;
    let second = fx.next().await;
    assert_eq!(second.job.name, "flaky", "the retry runs");
    second.complete(&fx.srv, &[], Outcome::ExitCode(1)).await;
    let p = pipeline(&fx, 2).await;
    let flaky = job_named(&p, "flaky");
    assert_eq!((flaky["status"].as_str(), flaky["allow_failure"].as_bool()), (Some("failed"), Some(false)), "{p}");
    assert_eq!(job_named(&p, "later")["status"], "skipped", "{p}");
    assert_eq!(p["status"], "failed", "{p}");
}

/// `matrix: { fail-fast: true }`: a job of the matrix that fails for good
/// cancels the others, running or waiting, and no job outside the matrix.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_failed_matrix_job_cancels_the_others(pool: sqlx::PgPool) {
    let ci = workflow(
        "  t:\n    matrix: { shard: [1, 2, 3], fail-fast: true }\n    retry: { max: 1, exit-codes: [137] }\n    steps: [{ run: x }]\n  lint: { steps: [{ run: lint }] }\n  later: { needs: [t], steps: [{ run: y }] }\n",
    );
    let mut fx = fixture(pool, &[(CI_FILE, &ci)]).await;
    let mut jobs = std::collections::BTreeMap::new();
    for _ in 0..4 {
        let j = fx.next().await;
        jobs.insert(j.job.name.clone(), j);
    }
    // a failure that is retried cancels nothing
    jobs.remove("t (1)").unwrap().complete(&fx.srv, &[], Outcome::ExitCode(137)).await;
    let again = fx.next().await;
    assert_eq!(again.job.name, "t (1)", "the retry runs");
    let p = pipeline(&fx, 1).await;
    assert_eq!((status(&p, "t (2)").as_str(), status(&p, "t (3)").as_str()), ("running", "running"), "{p}");
    // the last attempt's does
    again.complete(&fx.srv, &[], Outcome::ExitCode(1)).await;
    let p = pipeline(&fx, 1).await;
    // `canceling` until the runner says they stopped
    for name in ["t (2)", "t (3)"] {
        assert!(jobs[name].canceled(&fx.srv).await, "{name}: {p}");
    }
    assert_eq!(status(&p, "lint"), "running", "not of the matrix: {p}");
    for (_, j) in jobs {
        j.complete(&fx.srv, &[], Outcome::Success).await;
    }
    let p = pipeline(&fx, 1).await;
    let ended = ["t (1)", "t (2)", "t (3)", "lint", "later"].map(|n| status(&p, n));
    assert_eq!(ended, ["failed", "canceled", "canceled", "success", "skipped"], "{p}");
    assert_eq!(p["status"], "failed", "{p}");

    // jobs that have not started are canceled at once; one run again on its own runs
    let ci = workflow("  t:\n    matrix: { shard: [1, 2, 3], fail-fast: true }\n    concurrency: one\n    steps: [{ run: x }]\n");
    push_files(&fx.srv, &fx.work, "olivia", REPO, "main", &[(CI_FILE, &ci)], "one at a time").await;
    let first = fx.next().await;
    let failed = first.job.name.clone();
    first.complete(&fx.srv, &[], Outcome::ExitCode(1)).await;
    let p = pipeline(&fx, 2).await;
    let others: Vec<&str> = ["t (1)", "t (2)", "t (3)"].into_iter().filter(|n| *n != failed).collect();
    assert_eq!((status(&p, others[0]).as_str(), status(&p, others[1]).as_str()), ("canceled", "canceled"), "{p}");
    assert_eq!(p["status"], "failed", "{p}");
    let id = job_named(&p, others[0])["id"].as_i64().unwrap();
    fx.owner.ok_post(&format!("/api/v1/projects/{}/jobs/{id}/retry", fx.project), json!({})).await;
    let alone = fx.next().await;
    assert_eq!(alone.job.name, others[0]);
    alone.complete(&fx.srv, &[], Outcome::Success).await;
    assert_eq!(status(&pipeline(&fx, 2).await, others[0]), "success", "the failure of before does not cancel it");

    // an allowed failure cancels nothing, nor does any without `fail-fast`
    for (iid, keys) in [(3, "matrix: { shard: [1, 2], fail-fast: true }\n    allow-failure: true"), (4, "matrix: { shard: [1, 2] }")] {
        let ci = workflow(&format!("  t:\n    {keys}\n    steps: [{{ run: x }}]\n"));
        push_files(&fx.srv, &fx.work, "olivia", REPO, "main", &[(CI_FILE, &ci)], "no cancel").await;
        let (one, two) = (fx.next().await, fx.next().await);
        let left = two.job.name.clone();
        one.complete(&fx.srv, &[], Outcome::ExitCode(1)).await;
        assert_eq!(status(&pipeline(&fx, iid).await, &left), "running", "{keys}");
        two.complete(&fx.srv, &[], Outcome::Success).await;
    }
}

/// A job that its protected environment refuses never reaches a runner: its
/// failure cancels the others of its matrix all the same.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_refused_matrix_job_cancels_the_others(pool: sqlx::PgPool) {
    let mut fx = fixture(pool, &[(CI_FILE, &workflow("  build: { steps: [{ run: make }] }\n"))]).await;
    fx.next().await.complete(&fx.srv, &[], Outcome::Success).await;
    protect_production_and_main(&fx).await;
    let ci = workflow(
        "  deploy:\n    matrix: { to: [staging, production], fail-fast: true }\n    environment: '${{ matrix.to }}'\n    steps: [{ run: deploy }]\n",
    );
    push_files(&fx.srv, &fx.work, "dave", REPO, "main", &[(CI_FILE, &ci)], "deploy").await;
    // the runner waits for a job all along, and never gets staging's; nor when
    // the whole pipeline is run again, by someone who may not deploy either
    for attempt in 1..=2 {
        let p = pipeline(&fx, 2).await;
        let (production, staging) = (job_named(&p, "deploy (production)"), job_named(&p, "deploy (staging)"));
        assert_eq!(production["failure_reason"], "protected_environment_failure", "{p}");
        assert_eq!((staging["status"].as_str(), staging["started_at"].is_null()), (Some("canceled"), true), "{p}");
        assert_eq!((&production["attempt"], &staging["attempt"]), (&json!(attempt), &json!(attempt)), "{p}");
        assert_eq!(p["status"], "failed", "{p}");
        if attempt == 1 {
            let mut dave = Client::new(&fx.srv.base);
            dave.login("dave", &password("dave")).await;
            dave.ok_post(&format!("/api/v1/projects/{}/pipelines/2/retry", fx.project), json!({})).await;
        }
    }
}

/// A job refused as someone starts it stops its matrix too.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_refused_played_job_cancels_the_others(pool: sqlx::PgPool) {
    let ci = workflow(
        "  deploy:\n    when: manual\n    matrix: { to: [staging, production], fail-fast: true }\n    environment: '${{ matrix.to }}'\n    steps: [{ run: deploy }]\n",
    );
    let mut fx = fixture(pool, &[(CI_FILE, &ci)]).await;
    protect_production_and_main(&fx).await;
    let mut dave = Client::new(&fx.srv.base);
    dave.login("dave", &password("dave")).await;
    let p = pipeline(&fx, 1).await;
    for name in ["deploy (staging)", "deploy (production)"] {
        let id = job_named(&p, name)["id"].as_i64().unwrap();
        dave.ok_post(&format!("/api/v1/projects/{}/jobs/{id}/play", fx.project), json!({})).await;
    }
    // no runner was there yet: staging waited for one, and none gets it
    let p = pipeline(&fx, 1).await;
    assert_eq!(status(&p, "deploy (production)"), "failed", "{p}");
    assert_eq!(status(&p, "deploy (staging)"), "canceled", "{p}");
    assert!(fx.idle().await);
}

/// What `fail-fast` leaves alone, and what it does not miss: a manual job
/// nobody started stays, and a job that retries itself just as another of its
/// matrix fails for good does not run again.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn fail_fast_with_manual_and_retried_jobs(pool: sqlx::PgPool) {
    let ci = workflow("  t:\n    when: manual\n    matrix: { shard: [1, 2], fail-fast: true }\n    steps: [{ run: x }]\n");
    let mut fx = fixture(pool, &[(CI_FILE, &ci)]).await;
    let id = job_named(&pipeline(&fx, 1).await, "t (1)")["id"].as_i64().unwrap();
    fx.owner.ok_post(&format!("/api/v1/projects/{}/jobs/{id}/play", fx.project), json!({})).await;
    fx.next().await.complete(&fx.srv, &[], Outcome::ExitCode(1)).await;
    let p = pipeline(&fx, 1).await;
    assert_eq!((status(&p, "t (1)").as_str(), status(&p, "t (2)").as_str()), ("failed", "manual"), "{p}");

    let ci = workflow(
        "  t:\n    matrix: { shard: [1, 2], fail-fast: true }\n    retry: { max: 1, exit-codes: [137] }\n    steps: [{ run: x }]\n",
    );
    push_files(&fx.srv, &fx.work, "olivia", REPO, "main", &[(CI_FILE, &ci)], "retried").await;
    let (one, two) = (fx.next().await, fx.next().await);
    // `one` failed for good and stopped its matrix while `two` was between its
    // failure and its next attempt: as if, since no test can hold it there
    sqlx::query(
        "UPDATE ci_builds SET status = 'failed', exit_code = 1, failure_reason = 'script_failure', finished_at = now() WHERE id = $1",
    )
    .bind(one.job.id.0)
    .execute(&fx.srv.state.db)
    .await
    .unwrap();
    let name = two.job.name.clone();
    two.complete(&fx.srv, &[], Outcome::ExitCode(137)).await;
    let p = pipeline(&fx, 2).await;
    stopped_before_its_retry(&p, &name);
    assert_eq!(p["status"], "failed", "{p}");

    // `retry: 1` retries any failure, but not a refusal: that one is for good
    let ci = workflow("  t:\n    matrix: { shard: [1, 2], fail-fast: true }\n    retry: 1\n    steps: [{ run: x }]\n");
    push_files(&fx.srv, &fx.work, "olivia", REPO, "main", &[(CI_FILE, &ci)], "refused").await;
    let (one, two) = (fx.next().await, fx.next().await);
    sqlx::query(
        "UPDATE ci_builds SET status = 'failed', failure_reason = 'protected_environment_failure', finished_at = now() WHERE id = $1",
    )
    .bind(one.job.id.0)
    .execute(&fx.srv.state.db)
    .await
    .unwrap();
    let name = two.job.name.clone();
    two.complete(&fx.srv, &[], Outcome::ExitCode(1)).await;
    let p = pipeline(&fx, 3).await;
    stopped_before_its_retry(&p, &name);
    assert_eq!(p["status"], "failed", "{p}");
}

/// The job's second attempt was canceled before any runner got it.
fn stopped_before_its_retry(p: &Value, name: &str) {
    let again = job_named(p, name);
    assert_eq!(
        (again["attempt"].as_i64(), again["status"].as_str(), again["started_at"].is_null()),
        (Some(2), Some("canceled"), true),
        "{p}"
    );
}

/// A group's list says how each project is doing in one request: its open
/// merge requests and the latest pipeline of its default branch (not another
/// branch's); an archived project is left out.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_groups_project_states_come_in_one_request(pool: sqlx::PgPool) {
    let fx = fixture(pool, &[(CI_FILE, &workflow("  build: { steps: [{ run: make }] }\n"))]).await;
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
    let fx = fixture(pool, &[(CI_FILE, &workflow("  build: { steps: [{ run: make }] }\n"))]).await;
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

/// A default branch fails while one of its jobs failed at its last run there, as the Smart View
/// says its part is broken: a newer pipeline that did not run it (another workflow's, or its files
/// did not change) does not mend it, and the pipeline told is the one where it failed, in a list of
/// projects and on the project's own page alike. Else its newest commit's pipelines tell it
/// together: one still running, not a newer one that passed. Once the job passes, or its workflow
/// has it no more, the newest tells.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_branch_fails_while_a_job_failed_at_its_last_run(pool: sqlx::PgPool) {
    const SCAN: &str = ".forgust/workflows/scan.yml";
    let jobs = |worker: bool| {
        let worker = if worker { "  worker:\n    paths: [\"worker/**\"]\n    steps: [{ run: make worker }]\n" } else { "" };
        workflow(&format!("  api:\n    paths: [\"api/**\"]\n    steps: [{{ run: make api }}]\n{worker}"))
    };
    let files = [
        (CI_FILE, jobs(true)),
        (SCAN, workflow("  scan:\n    paths: [\"docs/**\"]\n    steps: [{ run: scan }]\n")),
        ("api/main.go", "package main\n".into()),
        ("worker/main.go", "package main\n".into()),
        ("docs/index.md", "# Docs\n".into()),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(p, c)| (*p, c.as_str())).collect();
    let mut fx = fixture(pool, &files).await;
    let url = fx.srv.http_url("olivia", REPO);
    let own = format!("/api/v1/projects/{}/state", fx.project);
    // every page says the same: (pipeline, status, ref)
    async fn told(fx: &Fx, own: &str) -> Value {
        let mine = fx.owner.ok_get("/api/v1/user/project_states").await;
        let group = fx.owner.ok_get("/api/v1/groups/acme%2Fplatform/project_states").await;
        let page = fx.owner.ok_get(own).await;
        let one = |s: &Value| json!([s["pipeline_iid"], s["pipeline_status"], s["pipeline_ref"]]);
        assert_eq!((one(&mine[0]), one(&group[0])), (one(&page), one(&page)), "{mine} {group} {page}");
        // and its menu
        let menu = fx.owner.ok_get(&format!("/api/v1/projects/{}/attention", fx.project)).await;
        assert_eq!(menu["default_branch_failed"], page["pipeline_status"] == "failed", "{menu} {page}");
        one(&page)
    }
    // runs the jobs that wait (the runner, once connected, takes them at once), failing those named;
    // the one named `hold` is kept running, given back
    async fn run(fx: &mut Fx, failing: &[&str], hold: Option<&str>) -> Option<RunningJob> {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM ci_builds b JOIN ci_pipelines p ON p.id = b.pipeline_id
              WHERE p.project_id = $1 AND b.status IN ('pending', 'running')",
        )
        .bind(fx.project)
        .fetch_one(&fx.srv.state.db)
        .await
        .unwrap();
        let mut held = None;
        for _ in 0..waiting {
            let job = fx.next().await;
            let name = job.job.name.clone();
            if Some(name.as_str()) == hold {
                held = Some(job);
                continue;
            }
            job.complete(&fx.srv, &[], if failing.contains(&name.as_str()) { Outcome::Failed } else { Outcome::Success }).await;
        }
        wait_jobs(&fx.srv.state).await;
        held
    }
    // the newest pipeline of a workflow
    async fn newest(fx: &Fx, file: &str) -> i64 {
        let list = fx.owner.ok_get(&format!("/api/v1/projects/{}/pipelines?per_page=50", fx.project)).await;
        let found = list.as_array().unwrap().iter().find(|p| p["workflow_file"] == file);
        found.unwrap_or_else(|| panic!("no pipeline of {file}: {list}"))["iid"].as_i64().unwrap()
    }
    async fn push(fx: &Fx, url: &str, changes: &[(&str, &str)]) {
        for (path, content) in changes {
            commit_file(&fx.work, path, content, path).await;
        }
        must(git(&fx.work, &["push", "-q", url, "main"]).await);
        wait_jobs(&fx.srv.state).await;
    }

    // the first push runs both workflows: the worker's job fails, the scan, newer, passes
    run(&mut fx, &["worker"], None).await;
    let (ci, scan) = (newest(&fx, CI_FILE).await, newest(&fx, SCAN).await);
    assert!(scan > ci, "{ci} {scan}");
    assert_eq!(told(&fx, &own).await, json!([ci, "failed", "main"]));
    assert_eq!(fx.owner.ok_get(&own).await["pipeline_created_at"], pipeline(&fx, ci).await["created_at"]);
    // a change to the API alone runs its job alone, which passes; one to the docs, the scan alone:
    // the branch still fails, told by the pipeline where the worker's job did
    push(&fx, &url, &[("api/main.go", "package main // 2\n")]).await;
    let api = newest(&fx, CI_FILE).await;
    assert_eq!(pipeline(&fx, api).await["jobs"].as_array().unwrap().len(), 1);
    run(&mut fx, &[], None).await;
    push(&fx, &url, &[("docs/index.md", "# Docs, again\n")]).await;
    run(&mut fx, &[], None).await;
    assert!(newest(&fx, SCAN).await > api);
    assert_eq!(told(&fx, &own).await, json!([ci, "failed", "main"]));

    // the worker mended, its job still running while the scan passes: still going, told by the
    // workflow that runs, then the newest once both passed
    push(&fx, &url, &[("worker/main.go", "package main // fixed\n"), ("docs/index.md", "# Docs, fixed\n")]).await;
    let worker = run(&mut fx, &[], Some("worker")).await.expect("the worker's job");
    let (ci, scan) = (newest(&fx, CI_FILE).await, newest(&fx, SCAN).await);
    assert_eq!(told(&fx, &own).await, json!([ci, "running", "main"]));
    worker.complete(&fx.srv, &[], Outcome::Success).await;
    wait_jobs(&fx.srv.state).await;
    assert_eq!(told(&fx, &own).await, json!([ci.max(scan), "success", "main"]));

    // it fails again, then its workflow has it no more: its last run says nothing any more
    push(&fx, &url, &[("worker/main.go", "package main // again\n")]).await;
    run(&mut fx, &["worker"], None).await;
    let again = newest(&fx, CI_FILE).await;
    assert_eq!(told(&fx, &own).await, json!([again, "failed", "main"]));
    push(&fx, &url, &[(CI_FILE, &jobs(false)), ("api/main.go", "package main // 3\n")]).await;
    run(&mut fx, &[], None).await;
    assert_eq!(told(&fx, &own).await, json!([newest(&fx, CI_FILE).await, "success", "main"]));

    // who may not read the code learns nothing of it
    let stranger = fx.srv.user("stranger", false).await;
    assert_eq!(stranger.get(&own).await.0, 404);
}

/// Blocking someone cancels the jobs they started: no runner gets one (their
/// variables and tokens with it), and none is left holding a resource group.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_blocked_users_jobs_are_canceled(pool: sqlx::PgPool) {
    let mut fx = fixture(pool, &[(CI_FILE, &workflow("  job: { steps: [{ run: x }] }\n"))]).await;
    let first = fx.next().await;
    first.complete(&fx.srv, &[], Outcome::Success).await;
    // no runner connected while dave's job waits: it stays pending
    fx.disconnect().await;
    srv_member(&fx, "dave", "maintainer").await;
    commit_file(&fx.work, "x.txt", "x\n", "dave's").await;
    must(git(&fx.work, &["push", "-q", &fx.srv.http_url("dave", REPO), "main"]).await);
    wait_jobs(&fx.srv.state).await;
    let admin = fx.srv.user("root", true).await;
    let users = admin.ok_get("/api/v1/admin/users").await;
    let dave = users.as_array().unwrap().iter().find(|u| u["username"] == "dave").unwrap()["id"].as_i64().unwrap();
    admin.ok_put(&format!("/api/v1/admin/users/{dave}"), json!({ "state": "blocked" })).await;
    assert!(fx.idle().await, "a blocked user's job is handed to no runner");
    let p = pipeline(&fx, 2).await;
    assert_eq!((job_named(&p, "job")["status"].as_str(), p["status"].as_str()), (Some("canceled"), Some("canceled")), "{p}");
    // one that slips past the cancellation still waits for its user
    fx.disconnect().await;
    sqlx::query("UPDATE users SET state = 'active' WHERE id = $1").bind(dave).execute(&fx.srv.state.db).await.unwrap();
    commit_file(&fx.work, "y.txt", "y\n", "dave's again").await;
    must(git(&fx.work, &["push", "-q", &fx.srv.http_url("dave", REPO), "main"]).await);
    wait_jobs(&fx.srv.state).await;
    sqlx::query("UPDATE users SET state = 'blocked' WHERE id = $1").bind(dave).execute(&fx.srv.state.db).await.unwrap();
    assert!(fx.idle().await);
    sqlx::query("UPDATE users SET state = 'active' WHERE id = $1").bind(dave).execute(&fx.srv.state.db).await.unwrap();
    // the runner looks again within its periodic check
    assert_eq!(fx.next().await.job.pipeline_id, pipeline(&fx, 3).await["id"].as_i64().unwrap());
}

/// A deployment that waits says whether someone has to start it, or it starts by itself when its turn comes:
/// in the environments, and in how far the commit it would bring got.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_deployment_says_whether_someone_has_to_start_it(pool: sqlx::PgPool) {
    let ci = workflow(
        "  hold: { concurrency: prod, steps: [{ run: x }] }\n  deploy: { when: manual, concurrency: prod, environment: production, steps: [{ run: y }] }\n  try: { when: manual, environment: staging, steps: [{ run: z }] }\n",
    );
    let fx = fixture(pool, &[(CI_FILE, &ci)]).await;
    let sha = must(git(&fx.work, &["rev-parse", "main"]).await);
    let waits = async |name: &str| {
        let named = |list: &Value| list.as_array().unwrap().iter().find(|e| e["name"] == name).unwrap().clone();
        let env = named(&fx.owner.ok_get(&format!("/api/v1/projects/{}/environments", fx.project)).await);
        let reach = fx.owner.ok_get(&format!("/api/v1/projects/{}/repository/graph/reach?commit={sha}", fx.project)).await;
        json!([env["last_deployment"]["status"], env["to_start"], named(&reach["environments"])["next"]])
    };
    // its turn comes once another job is done, or as soon as a runner is free
    for (env, job, then) in [("production", "deploy", "waiting_for_resource"), ("staging", "try", "pending")] {
        assert_eq!(waits(env).await, json!(["blocked", true, "to_start"]), "{env}");
        job_action(&fx, 1, job, "play").await;
        assert_eq!(status(&pipeline(&fx, 1).await, job), then);
        assert_eq!(waits(env).await, json!(["blocked", false, "queued"]), "{env}");
    }
}

/// What waits for production says what it brings, where it runs already and what is asked first; what ran there before is
/// deployed again by the job that did it (a roll back), and so is what that took away.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn an_older_deployment_is_put_back(pool: sqlx::PgPool) {
    let ci = workflow(
        "  try: { environment: staging, steps: [{ run: x }] }\n  deploy: { when: manual, manual-confirmation: \"Is the team there?\", environment: production, steps: [{ run: y }] }\n",
    );
    let mut fx = fixture(pool, &[(CI_FILE, &ci)]).await;
    protect_production_and_main(&fx).await;
    let mut dave = Client::new(&fx.srv.base);
    dave.login("dave", &password("dave")).await;
    let envs = format!("/api/v1/projects/{}/environments", fx.project);
    let production = async |who: &Client| {
        let list = who.ok_get(&format!("{envs}?details=true")).await;
        list.as_array().unwrap().iter().find(|e| e["name"] == "production").unwrap().clone()
    };
    let done = async |fx: &mut Fx, name: &str| {
        let job = fx.next().await;
        assert_eq!(job.job.name, name);
        job.complete(&fx.srv, &[], Outcome::Success).await;
    };
    let mut shas = vec![must(git(&fx.work, &["rev-parse", "main"]).await)];
    for (i, title) in ["", "feat: one", "fix!: two"].into_iter().enumerate() {
        if i > 0 {
            commit_file(&fx.work, "a.txt", title, title).await;
            must(git(&fx.work, &["push", "-q", &fx.srv.http_url("olivia", REPO), "main"]).await);
            wait_jobs(&fx.srv.state).await;
            shas.push(must(git(&fx.work, &["rev-parse", "main"]).await));
        }
        done(&mut fx, "try").await;
        // staging has it: production waits for someone who may
        let next = production(&fx.owner).await["next"].clone();
        let (commits, breaking) = if i == 0 { (json!(null), 0) } else { (json!(1), i - 1) };
        assert_eq!((&next["commits"], &next["breaking"]), (&commits, &json!(breaking)), "{next}");
        assert_eq!((&next["confirmation"], &next["can_start"]), (&json!("Is the team there?"), &json!(true)), "{next}");
        assert!(next["already"]["name"] == "staging" && next["already"]["since"].is_string(), "{next}");
        assert_eq!(production(&dave).await["next"]["can_start"], false);
        job_action(&fx, i as i64 + 1, "deploy", "play").await;
        done(&mut fx, "deploy").await;
        assert_eq!(production(&fx.owner).await["next"], Value::Null);
    }

    // which ones may be put back, by whom
    let page = format!("{envs}/{}", production(&fx.owner).await["id"]);
    let ways = async |who: &Client| {
        let detail = who.ok_get(&page).await;
        let of = |d: &Value| (d["iid"].as_i64().unwrap(), d["again"].as_str().map(String::from));
        detail["deployments"].as_array().unwrap().iter().map(of).collect::<Vec<_>>()
    };
    let way = |iid: i64, way: Option<&str>| (iid, way.map(String::from));
    let (first, second, third) = (2, 4, 6);
    assert_eq!(ways(&fx.owner).await, [way(third, None), way(second, Some("back")), way(first, Some("back"))]);
    assert_eq!(ways(&dave).await, [way(third, None), way(second, None), way(first, None)]);
    for (who, may) in [(&fx.owner, true), (&dave, false)] {
        assert!(who.ok_get(&page).await["deployments"].as_array().unwrap().iter().all(|d| d["can_run"] == may));
    }
    let again = |iid: i64| format!("{page}/deployments/{iid}/again");
    assert_eq!(dave.post(&again(first), json!({})).await.0, 403);
    assert_eq!(fx.srv.user("sam", false).await.post(&again(first), json!({})).await.0, 404);
    // what runs there, one of another environment, one that never was
    for (iid, refused) in [(third, 409), (1, 404), (99, 404)] {
        assert_eq!(fx.owner.post(&again(iid), json!({})).await.0, refused, "#{iid}");
    }

    // back to the first: its job, as whoever asked; one at a time
    let job = fx.owner.ok_post(&again(first), json!({})).await;
    assert_eq!((&job["name"], &job["pipeline_id"]), (&json!("deploy"), &pipeline(&fx, 1).await["id"]));
    assert_eq!(fx.owner.ok_get(&page).await["busy"], true);
    assert_eq!(fx.owner.post(&again(second), json!({})).await.0, 409);
    done(&mut fx, "deploy").await;
    let detail = fx.owner.ok_get(&page).await;
    let newest = &detail["deployments"][0];
    assert_eq!((&newest["iid"], &newest["sha"], &detail["live"], &detail["busy"]), (&json!(7), &json!(shas[0]), &json!(7), &json!(false)));
    let brought = &newest["brought"];
    assert_eq!(
        (&brought["since"], &brought["commits"], &brought["back"], &brought["breaking"]),
        (&json!(third), &json!(2), &json!(true), &json!(1))
    );
    // what it took away may come back; the first is what runs now
    let expected = [way(7, None), way(third, Some("forward")), way(second, Some("forward")), way(first, None)];
    assert_eq!(ways(&fx.owner).await, expected);
    let sql = "SELECT details FROM audit_events WHERE action = 'deployed_again'";
    let audited: Vec<Value> = sqlx::query_scalar(sql).fetch_all(&fx.srv.state.db).await.unwrap();
    assert_eq!(audited, [json!({ "environment": "production", "version": shas[0][..8], "sha": shas[0], "previous": shas[2] })]);
}

/// What an administrator deploys past an environment's rule is in the audit log once, as the job
/// starts, and never from the address of whoever made way for it.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn an_administrators_deployment_is_recorded_once(pool: sqlx::PgPool) {
    let ci = workflow(
        r#"  hold: { concurrency: prod, steps: [{ run: x }] }
  deploy: { when: manual, concurrency: prod, environment: { name: production, on-stop: stop }, steps: [{ run: y }] }
  stop: { when: manual, environment: { name: production, action: stop }, steps: [{ run: z }] }
"#,
    );
    let mut fx = fixture(pool, &[(CI_FILE, &ci)]).await;
    protect_production_and_main(&fx).await;
    let root = fx.srv.user("root", true).await;
    fx.owner.ok_post(&format!("/api/v1/projects/{}/members", fx.project), json!({ "username": "root", "access_level": "developer" })).await;
    let db = fx.srv.state.db.clone();
    let rows = || async {
        let sql = "SELECT details ->> 'action', ip IS NOT NULL FROM audit_events WHERE action = 'admin_bypass' ORDER BY id";
        sqlx::query_as::<_, (String, bool)>(sql).fetch_all(&db).await.unwrap()
    };
    let deploy = job_named(&pipeline(&fx, 1).await, "deploy")["id"].as_i64().unwrap();
    root.ok_post(&format!("/api/v1/projects/{}/jobs/{deploy}/play", fx.project), json!({})).await;
    assert_eq!(status(&pipeline(&fx, 1).await, "deploy"), "waiting_for_resource");
    assert_eq!(rows().await, [], "nothing deployed yet");
    // the owner's request lets it start
    job_action(&fx, 1, "hold", "cancel").await;
    assert_eq!(status(&pipeline(&fx, 1).await, "deploy"), "pending");
    assert_eq!(rows().await, [("Deploy".to_string(), false)]);

    // stopping it runs its job: one more, theirs
    let job = fx.next().await;
    assert_eq!(job.job.name, "deploy");
    job.complete(&fx.srv, &[], Outcome::Success).await;
    let envs = format!("/api/v1/projects/{}/environments", fx.project);
    let id = root.ok_get(&envs).await[0]["id"].as_i64().unwrap();
    root.ok_post(&format!("{envs}/{id}/stop"), json!({})).await;
    assert_eq!(rows().await[1..], [("Deploy".to_string(), true)]);
}

/// A job runs what its commit says as whoever started it: a Maintainer's, on a branch anyone may
/// push to, makes no protected tag (which would run that commit with the protected variables),
/// by `release:` or with its token. One on a protected branch does.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn only_protected_pipelines_release_protected_tags(pool: sqlx::PgPool) {
    let ci = workflow("  release:\n    release: { tag-name: \"v-${{ ref }}\" }\n    steps: [{ run: echo }]\n")
        .replace("on: push\n", "on: { push: { branches: ['**'] } }\n");
    let mut fx = fixture(pool, &[(CI_FILE, &ci)]).await;
    let project = fx.project;
    fx.owner
        .ok_post(&format!("/api/v1/projects/{project}/protected_tags"), json!({ "name": "v*", "create_access_level": "maintainer" }))
        .await;
    let tag = async |fx: &Fx, name: &str| fx.srv.state.storage.resolve(project, &format!("refs/tags/{name}")).await.unwrap().is_some();
    let url = format!("{}/api/v4/projects/{project}/releases", fx.srv.base);
    let by_token = async |job: &RunningJob, tag: &str| {
        let body = json!({ "tag_name": tag, "ref": "main" });
        reqwest::Client::new().post(&url).header("JOB-TOKEN", &job.job.token).json(&body).send().await.unwrap().status().as_u16()
    };
    let main = fx.next().await;
    assert_eq!(by_token(&main, "v-token").await, 201);
    main.complete(&fx.srv, &[], Outcome::Success).await;
    assert!(tag(&fx, "v-main").await);

    must(git(&fx.work, &["push", "-q", &fx.srv.http_url("olivia", REPO), "main:topic"]).await);
    wait_jobs(&fx.srv.state).await;
    let topic = fx.next().await;
    assert_eq!(by_token(&topic, "v-stolen").await, 403);
    assert_eq!(by_token(&topic, "nightly").await, 201, "a tag no rule protects");
    topic.complete(&fx.srv, &[], Outcome::Success).await;
    assert!(!tag(&fx, "v-topic").await && !tag(&fx, "v-stolen").await);
}
