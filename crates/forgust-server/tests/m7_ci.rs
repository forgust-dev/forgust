//! M7: the CI gaps left from M4, driven by a scripted Forgust runner.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use reqwest::StatusCode;
use serde_json::{Value, json};

struct Fixture {
    srv: TestServer,
    owner: Client,
    project: i64,
    work: std::path::PathBuf,
}

type Received = Arc<Mutex<Vec<(String, String, Value)>>>;

/// A webhook receiver on loopback: (x-forgust-event, x-gitlab-event, body).
async fn listener() -> (String, Received) {
    use axum::body::Bytes;
    use axum::http::HeaderMap;
    let got: Received = Arc::new(Mutex::new(Vec::new()));
    let g = got.clone();
    let app = axum::Router::new().route(
        "/hook",
        axum::routing::post(move |headers: HeaderMap, body: Bytes| {
            let g = g.clone();
            async move {
                let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                g.lock().unwrap().push((h("x-forgust-event"), h("x-gitlab-event"), serde_json::from_slice(&body).unwrap_or(Value::Null)));
                "ok"
            }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (format!("http://{addr}/hook"), got)
}

/// A project (with `before` run on it first) whose `main` gets the workflow `ci`.
async fn fixture<F, Fut>(pool: sqlx::PgPool, ci: &str, before: F) -> Fixture
where
    F: FnOnce(Client, i64) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    fixture_with(pool, ci, |_| {}, before).await
}

async fn fixture_with<F, Fut>(pool: sqlx::PgPool, ci: &str, tweak: impl FnOnce(&mut forgust_server::config::Config), before: F) -> Fixture
where
    F: FnOnce(Client, i64) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let srv = TestServer::start_with(pool, |c| {
        c.ci.max_trace_bytes = 1 << 20;
        c.features.webhooks_allow_local = true;
        tweak(c);
    })
    .await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    before(owner.clone(), project).await;
    let work = srv.work_dir("ci7");
    push_ci(&srv, &work, "acme/platform/api", ci, "sha1").await;
    Fixture { srv, owner, project, work }
}

/// A workflow of one job `name` (`make`), on every push.
fn one_job(name: &str) -> String {
    format!("on: push\ndefaults: {{ image: alpine }}\njobs:\n  {name}: {{ steps: [{{ run: make }}] }}\n")
}

fn gzip(data: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(data).unwrap();
    gz.finish().unwrap()
}

/// GitHub's `GET /repos/{owner}/{repo}`, all there is of its API: what an
/// action asks with the job's token, or none.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_job_reads_its_repository_as_github_describes_it(pool: sqlx::PgPool) {
    let f = fixture(pool, &one_job("build"), |_, _| async {}).await;
    let mut runner = project_runner_of(&f.srv, &f.owner, f.project, &[], true).await;
    let job = runner.next().await;
    let http = reqwest::Client::new();
    let ask = async |path: &str, auth: Option<String>| {
        let mut r = http.get(format!("{}/api/{path}", f.srv.base));
        if let Some(a) = auth {
            r = r.header("authorization", a);
        }
        let r = r.send().await.unwrap();
        (r.status().as_u16(), r.json::<Value>().await.unwrap())
    };
    let token = Some(format!("token {}", job.job.token));

    // GitHub's clients cut a subgroup's path after two levels: the job's own project
    for path in ["v1/repos/acme/platform", "v3/repos/acme/platform"] {
        let (s, v) = ask(path, token.clone()).await;
        assert_eq!((s, &v["full_name"], &v["default_branch"]), (200, &json!("acme/platform/api"), &json!("main")), "{v}");
        assert_eq!((&v["name"], &v["private"], &v["license"]), (&json!("api"), &json!(true), &Value::Null), "{v}");
        assert_eq!(v["html_url"], format!("{}/acme/platform/api", f.srv.base));
    }
    // private: not said to exist without a token, nor to another project's job
    let (s, v) = ask("v1/repos/acme/platform", None).await;
    assert_eq!(s, 404, "{v}");
    assert!(v["message"].as_str().unwrap().contains("give the action the job's token"), "{v}");
    let secret = f.owner.ok_post("/api/v1/projects", json!({ "name": "secret", "visibility": "private" })).await;
    let stranger = f.srv.user("mallory", false).await;
    let pat = async |c: &Client, scope: &str| {
        let t = c.ok_post("/api/v1/user/tokens", json!({ "name": scope, "scopes": [scope] })).await;
        Some(format!("bearer {}", t["token"].as_str().unwrap()))
    };
    let path = format!("v1/repos/{}", secret["full_path"].as_str().unwrap());
    assert_eq!(ask(&path, token.clone()).await.0, 404);
    assert_eq!(ask(&path, pat(&stranger, "read_api").await).await.0, 404);
    assert_eq!(ask(&path, pat(&f.owner, "read_api").await).await.0, 200);
    assert_eq!(ask(&path, pat(&f.owner, "read_repository").await).await.0, 403);
    assert_eq!(ask(&path, Some("token not-given".into())).await.0, 401);
    // a public one is anyone's to read
    f.owner
        .ok_put(&format!("/api/v1/projects/{}", secret["id"]), json!({ "name": "secret", "description": "Open", "visibility": "public" }))
        .await;
    let (s, v) = ask(&path, None).await;
    assert_eq!((s, &v["description"], &v["private"]), (200, &json!("Open"), &json!(false)), "{v}");
    // nothing else is there, a change to it included
    assert_eq!(ask(&format!("{path}/issues"), token.clone()).await.0, 501);
    let r = http.patch(format!("{}/api/{path}", f.srv.base)).send().await.unwrap();
    assert_eq!(r.status(), 501);
    // GitHub's clients say what they are; anyone else's mistake is a 404
    for (accept, status) in [("application/vnd.github.v3+json", 501), ("*/*", 404)] {
        for path in ["v1/search/issues?q=x", "graphql"] {
            let r = http.get(format!("{}/api/{path}", f.srv.base)).header("accept", accept).send().await.unwrap();
            assert_eq!(r.status(), status, "{path}, {accept}");
        }
    }
    job.complete(&f.srv, &[], Outcome::Success).await;
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn pipeline_and_job_webhooks(pool: sqlx::PgPool) {
    let (url, got) = listener().await;
    let f = fixture(pool, &one_job("build"), |owner, project| async move {
        owner.ok_post(&format!("/api/v1/projects/{project}/hooks"), json!({ "url": url, "events": ["pipeline", "build"] })).await;
    })
    .await;
    let mut runner = project_runner_of(&f.srv, &f.owner, f.project, &[], true).await;
    let job = runner.next().await;
    job.complete(&f.srv, &[], Outcome::Success).await;
    wait_jobs(&f.srv.state).await;

    let got = got.lock().unwrap().clone();
    let builds: Vec<&Value> = got.iter().filter(|(e, _, _)| e == "build").map(|(_, _, b)| b).collect();
    let statuses: Vec<&str> = builds.iter().map(|b| b["build_status"].as_str().unwrap()).collect();
    for s in ["pending", "running", "success"] {
        assert!(statuses.contains(&s), "job hook for {s}: {statuses:?}");
    }
    let done = builds.iter().find(|b| b["build_status"] == "success").unwrap();
    assert_eq!(done["object_kind"], "build");
    assert_eq!(done["build_name"], "build");
    assert_eq!(done["ref"], "main");
    assert_eq!(done["project_name"], "acme/platform/api");
    let pipelines: Vec<&Value> = got.iter().filter(|(e, _, _)| e == "pipeline").map(|(_, _, b)| b).collect();
    let last = pipelines.iter().find(|p| p["object_attributes"]["status"] == "success").expect("a pipeline hook on success");
    assert_eq!(last["object_kind"], "pipeline");
    assert_eq!(last["builds"][0]["name"], "build");
    assert_eq!(last["commit"]["title"], "add ci");
    assert!(got.iter().all(|(e, g, _)| (e == "pipeline" && g == "Pipeline Hook") || (e == "build" && g == "Job Hook")));
    // each transition once
    assert_eq!(statuses.iter().filter(|s| **s == "success").count(), 1);
}

/// A pipeline lasts as long as it ran: not the hours before a job was retried, nor those before
/// someone started one by hand, nor those that one then waited for a runner that keeps it.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_pipeline_lasts_as_long_as_it_ran(pool: sqlx::PgPool) {
    let (url, got) = listener().await;
    let ci = "on: push
defaults: { image: alpine }
jobs:
  build: { steps: [{ run: make }] }
  deploy: { needs: [build], when: manual, steps: [{ run: ship }] }
";
    let f = fixture(pool, ci, |owner, project| async move {
        owner.ok_post(&format!("/api/v1/projects/{project}/hooks"), json!({ "url": url, "events": ["pipeline"] })).await;
    })
    .await;
    let base = format!("/api/v1/projects/{}", f.project);
    // time passes: what happened so far was that much earlier
    let later = |secs: i32| {
        let db = f.srv.state.db.clone();
        async move {
            for sql in [
                "UPDATE ci_pipelines SET created_at = created_at - make_interval(secs => $1), started_at = started_at - make_interval(secs => $1),
                        finished_at = finished_at - make_interval(secs => $1), running_since = running_since - make_interval(secs => $1)",
                "UPDATE ci_builds SET created_at = created_at - make_interval(secs => $1), queued_at = queued_at - make_interval(secs => $1),
                        started_at = started_at - make_interval(secs => $1), finished_at = finished_at - make_interval(secs => $1)",
            ] {
                sqlx::query(sql).bind(f64::from(secs)).execute(&db).await.unwrap();
            }
        }
    };
    const HOURS: i32 = 10_000;
    // how long it lasted so far, and whether it goes up (from when it would have started in one go)
    let lasted = async || {
        let one = f.owner.ok_get(&format!("{base}/pipelines/1")).await;
        let list = f.owner.ok_get(&format!("{base}/pipelines")).await;
        for p in [&one, &list[0]] {
            let secs = p["duration"].as_f64().unwrap();
            if let Some(from) = p["counts_from"].as_str() {
                let from: chrono::DateTime<chrono::Utc> = from.parse().unwrap();
                let since = (chrono::Utc::now() - from).num_milliseconds() as f64 / 1000.0;
                assert!((secs..secs + 5.0).contains(&since), "{since} s since it counts, {secs} s said");
            }
        }
        assert_eq!(one["counts_from"], list[0]["counts_from"]);
        (one["status"].as_str().unwrap().to_string(), one["duration"].as_f64().unwrap(), !one["counts_from"].is_null())
    };
    let is = |(status, secs, up): (String, f64, bool), (want, about, goes_up): (&str, f64, bool)| {
        assert!(
            status == want && (about..about + 20.0).contains(&secs) && up == goes_up,
            "{status}, {secs} s, {up}: not {want}, {about} s, {goes_up}"
        );
    };

    let mut runner = project_runner_of(&f.srv, &f.owner, f.project, &[], true).await;
    let build = runner.next().await;
    // the runner has the job a moment before its pipeline says it runs
    eventually("the pipeline to start", Duration::from_secs(10), || async {
        let p = f.owner.ok_get(&format!("{base}/pipelines/1")).await;
        (p["status"] == "running").then_some(())
    })
    .await;
    later(40).await;
    is(lasted().await, ("running", 40.0, true));
    build.complete(&f.srv, &[], Outcome::Success).await;
    let p = f.owner.ok_get(&format!("{base}/pipelines/1")).await;
    let job = |name: &str| p["jobs"].as_array().unwrap().iter().find(|j| j["name"] == name).unwrap()["id"].as_i64().unwrap();

    // hours before someone starts the deploy
    later(HOURS).await;
    is(lasted().await, ("manual", 40.0, false));
    let one = forgust_db::ci::runner(&f.srv.state.db, runner.runner_id).await.unwrap().unwrap();
    runner.stop().await;
    f.owner.ok_post(&format!("{base}/jobs/{}/play", job("deploy")), json!({})).await;
    later(HOURS).await;
    is(lasted().await, ("running", 40.0, false));
    // a runner takes it and gives it back, hours before another runs it
    let mut c = f.srv.state.db.acquire().await.unwrap();
    let taken = forgust_db::ci::claim(&mut c, &one, true, false).await.unwrap().unwrap();
    is(lasted().await, ("running", 40.0, true));
    assert!(forgust_db::ci::requeue(&mut c, taken.id).await.unwrap());
    drop(c);
    later(HOURS).await;
    is(lasted().await, ("running", 40.0, false));
    let mut runner = project_runner_of(&f.srv, &f.owner, f.project, &[], true).await;
    let deploy = runner.next().await;
    later(100).await;
    is(lasted().await, ("running", 140.0, true));
    deploy.complete(&f.srv, &[], Outcome::Success).await;
    later(HOURS).await;
    is(lasted().await, ("success", 140.0, false));

    // the next day, the build runs again
    f.owner.ok_post(&format!("{base}/jobs/{}/retry", job("build")), json!({})).await;
    let again = runner.next().await;
    later(60).await;
    again.complete(&f.srv, &[], Outcome::Success).await;
    is(lasted().await, ("success", 200.0, false));

    // the webhook and GitLab's API say the same
    wait_jobs(&f.srv.state).await;
    let hooks = got.lock().unwrap().clone();
    let ended = hooks.iter().rev().find(|(_, _, b)| b["object_attributes"]["status"] == "success").unwrap();
    let v4 = f.owner.ok_get(&format!("/api/v4/projects/{}/pipelines/{}", f.project, p["id"])).await;
    for secs in [&ended.2["object_attributes"]["duration"], &v4["duration"]] {
        assert!((200.0..220.0).contains(&secs.as_f64().unwrap()), "{secs}");
    }
}

/// Upgrading: a pipeline that ran in one go took what it took, its waits for a runner included; one
/// whose job was retried hours later, the time it ran; one that runs goes on from there.
#[sqlx::test(migrations = false)]
async fn older_pipelines_say_how_long_they_ran(pool: sqlx::PgPool) {
    forgust_db::MIGRATOR.run_to(20261219119999, &pool).await.unwrap();
    let project: i64 = sqlx::query_scalar(
        "WITH ns AS (INSERT INTO namespaces (kind, name, path) VALUES ('user', 'ada', 'ada') RETURNING id)
         INSERT INTO projects (namespace_id, name, path) SELECT id, 'app', 'app' FROM ns RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    // its jobs' times in seconds, a day ago: queued, started, finished
    type Times = (f64, Option<f64>, Option<f64>);
    let pipeline = |iid: i64, status: &'static str, started: f64, finished: Option<f64>, jobs: &'static [Times]| {
        let pool = pool.clone();
        async move {
            let at = |n: u8| format!("now() - interval '1 day' + make_interval(secs => ${n})");
            let id: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "INSERT INTO ci_pipelines (project_id, iid, ref, sha, source, status, workflow, workflow_file, started_at, finished_at)
                 VALUES ($1, $2, 'main', 'abc', 'push', $3, 'ci', '.forgust/workflows/ci.yml', {}, {}) RETURNING id",
                at(4),
                at(5)
            )))
            .bind(project)
            .bind(iid)
            .bind(status)
            .bind(started)
            .bind(finished)
            .fetch_one(&pool)
            .await
            .unwrap();
            for (n, (queued, started, finished)) in jobs.iter().enumerate() {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "INSERT INTO ci_builds (pipeline_id, project_id, name, depth, spec, status, queued_at, started_at, finished_at)
                     VALUES ($1, $2, $3, 0, '{{}}', CASE WHEN $6::float8 IS NULL THEN 'running' ELSE 'success' END, {}, {}, {})",
                    at(4),
                    at(5),
                    at(6)
                )))
                .bind(id)
                .bind(project)
                .bind(format!("job{n}"))
                .bind(queued)
                .bind(started)
                .bind(finished)
                .execute(&pool)
                .await
                .unwrap();
            }
            id
        }
    };
    // the second waited 30 s for a runner
    let one_go = pipeline(1, "success", 5.0, Some(100.0), &[(0.0, Some(5.0), Some(60.0)), (60.2, Some(90.0), Some(100.0))]).await;
    // run again hours later, a minute after it was asked; another, canceled, never ran
    let again = &[(0.0, Some(0.0), Some(10.0)), (20_000.0, Some(20_060.0), Some(20_070.0)), (40_000.0, None, Some(40_100.0))];
    let again = pipeline(2, "canceled", 0.0, Some(40_100.0), again).await;
    let no_job = pipeline(3, "failed", 0.0, Some(50.0), &[]).await;
    let runs =
        pipeline(4, "running", 86_000.0, None, &[(85_990.0, Some(86_000.0), Some(86_300.0)), (86_300.0, Some(86_310.0), None)]).await;
    forgust_db::MIGRATOR.run(&pool).await.unwrap();
    for (id, secs, counts) in [(one_go, 95.0, false), (again, 20.0, false), (no_job, 50.0, false), (runs, 400.0, true)] {
        let p = forgust_db::ci::pipeline(&pool, id).await.unwrap().unwrap();
        assert!((secs - 1.0..secs + 20.0).contains(&p.duration().unwrap()), "#{}: {:?} s, not {secs}", p.iid, p.duration());
        assert_eq!(p.counts_from().is_some(), counts, "#{}", p.iid);
    }
}

/// Pipeline statuses, oldest first.
async fn pipeline_statuses(f: &Fixture) -> Vec<String> {
    let list = f.owner.ok_get(&format!("/api/v1/projects/{}/pipelines", f.project)).await;
    let mut out: Vec<(i64, String)> =
        list.as_array().unwrap().iter().map(|p| (p["iid"].as_i64().unwrap(), p["status"].as_str().unwrap().to_string())).collect();
    out.sort();
    out.into_iter().map(|(_, s)| s).collect()
}

const STAGED: &str = "on: push
defaults: { image: alpine }
jobs:
  build: { steps: [{ run: make }] }
  deploy: { needs: [build], steps: [{ run: ship }] }
";

/// A new commit's pipeline cancels the branch's older ones none of whose
/// jobs started; the project setting turns it off.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn redundant_pipelines_are_canceled(pool: sqlx::PgPool) {
    let f = fixture(pool, STAGED, |_, _| async {}).await;

    // nothing started: the older pipeline goes
    push_files(&f.srv, &f.work, "olivia", "acme/platform/api", "main", &[("a", "a\n")], "a").await;
    assert_eq!(pipeline_statuses(&f).await, vec!["canceled", "pending"]);
    // its job waited until then, not until it is looked at
    let gone = f.owner.ok_get(&format!("/api/v1/projects/{}/pipelines/1", f.project)).await;
    let build = gone["jobs"].as_array().unwrap().iter().find(|j| j["name"] == "build").unwrap();
    let at = |k: &str| build[k].as_str().unwrap().parse::<chrono::DateTime<chrono::Utc>>().unwrap();
    assert_eq!(build["queued_duration"], json!((at("finished_at") - at("queued_at")).num_milliseconds() as f64 / 1000.0));

    // the project setting turns it off
    let s = f.owner.ok_get(&format!("/api/v1/projects/{}/ci/settings", f.project)).await;
    assert_eq!(s["auto_cancel_redundant"], true);
    let mut off = s.clone();
    off["auto_cancel_redundant"] = json!(false);
    assert_eq!(f.owner.put(&format!("/api/v1/projects/{}/ci/settings", f.project), off).await.0, 200);
    push_files(&f.srv, &f.work, "olivia", "acme/platform/api", "main", &[("b", "b\n")], "b").await;
    assert_eq!(pipeline_statuses(&f).await, vec!["canceled", "pending", "pending"], "the previous pipeline is left alone");
    assert_eq!(f.owner.put(&format!("/api/v1/projects/{}/ci/settings", f.project), s).await.0, 200);

    // a pipeline one of whose jobs started is kept
    let mut runner = project_runner_of(&f.srv, &f.owner, f.project, &[], true).await;
    let (one, two) = (runner.next().await, runner.next().await);
    assert_eq!((one.job.name.as_str(), two.job.name.as_str()), ("build", "build"));
    push_files(&f.srv, &f.work, "olivia", "acme/platform/api", "main", &[("c", "c\n")], "c").await;
    let st = pipeline_statuses(&f).await;
    assert_eq!(st[..3], ["canceled", "running", "running"], "{st:?}");
    assert_eq!(st.len(), 4);
    let three = runner.next().await;
    for job in [one, two, three] {
        job.complete(&f.srv, &[], Outcome::Success).await;
    }
}

const DOTENV_CI: &str = "on: push
defaults: { image: alpine }
jobs:
  build:
    steps: [{ run: make }]
    artifacts: { reports: { dotenv: build.env } }
  use:
    needs: [build]
    env: { VERSION: from-yaml }
    steps: [{ run: echo $VERSION }]
  blind:
    needs: [{ job: build, artifacts: false }]
    steps: [{ run: echo $VERSION }]
";

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn dotenv_reports_pass_variables_on(pool: sqlx::PgPool) {
    let f = fixture(pool, DOTENV_CI, |owner, project| async move {
        owner.ok_post(&format!("/api/v1/projects/{project}/variables"), json!({ "key": "REGION", "value": "from-project" })).await;
    })
    .await;
    let mut runner = project_runner_of(&f.srv, &f.owner, f.project, &[], true).await;
    let build = runner.next().await;
    assert_eq!(build.job.name, "build");
    // refused as GitLab refuses them
    for bad in [&b"A=1\n\nB=2\n"[..], b"# note\nA=1\n", b"BAD-NAME=1\n", &vec![b'x'; 6000]] {
        assert_eq!(build.upload("dotenv", bad).await, 400, "{}", String::from_utf8_lossy(&bad[..bad.len().min(20)]));
    }
    build.complete(&f.srv, &[("dotenv", b"VERSION=1.2.3\nREGION=from-dotenv\nURL=https://x/?a=b\n")], Outcome::Success).await;

    let (a, b) = (runner.next().await, runner.next().await);
    let (used, blind) = if a.job.name == "use" { (a, b) } else { (b, a) };
    // over the job's own variables, under project ones
    assert_eq!(used.value("VERSION"), Some("1.2.3"));
    assert_eq!(used.value("URL"), Some("https://x/?a=b"));
    assert_eq!(used.value("REGION"), Some("from-project"));
    // `needs: artifacts: false` gets none of it
    assert_eq!(blind.value("VERSION"), None);
}

fn junit(cases: &[(&str, bool)]) -> String {
    let body: String = cases
        .iter()
        .map(|(n, ok)| {
            if *ok {
                format!(r#"<testcase classname="cart" name="{n}" time="0.1"/>"#)
            } else {
                format!(r#"<testcase classname="cart" name="{n}"><failure message="{n} broke">trace of {n}</failure></testcase>"#)
            }
        })
        .collect();
    format!(r#"<?xml version="1.0"?><testsuite name="unit">{body}</testsuite>"#)
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn junit_reports_in_pipelines_and_merge_requests(pool: sqlx::PgPool) {
    let ci = "on: push\ndefaults: { image: alpine }\njobs:\n  test:\n    steps: [{ run: make test }]\n    artifacts: { reports: { junit: [a.xml, b.xml] } }\n";
    let f = fixture(pool, ci, |_, _| async {}).await;
    let mut runner = project_runner_of(&f.srv, &f.owner, f.project, &[], true).await;

    // main: `adds` passes, `removes` fails; two files, as the runner sends them (gzip members)
    let job = runner.next().await;
    let mut both = gzip(junit(&[("adds", true), ("removes", false)]).as_bytes());
    both.extend(gzip(junit(&[("totals", true)]).as_bytes()));
    assert_eq!(job.upload_with("junit", "gzip", both, None).await.0, 201);
    job.complete(&f.srv, &[], Outcome::Failed).await;
    let t = f.owner.ok_get(&format!("/api/v1/projects/{}/pipelines/1/test_report", f.project)).await;
    assert_eq!((t["total"].as_i64(), t["failed"].as_i64(), t["success"].as_i64()), (Some(3), Some(1), Some(2)), "{t}");
    assert_eq!(t["jobs"][0]["failures"][0]["name"], "removes");
    assert_eq!(t["jobs"][0]["failures"][0]["message"], "removes broke");
    // every case, for the list of tests
    let all = f.owner.ok_get(&format!("/api/v1/projects/{}/pipelines/1/test_cases", f.project)).await;
    assert_eq!(all[0]["job_name"], "test");
    assert_eq!(all[0]["cases"][0], json!({ "suite": "unit", "classname": "cart", "name": "adds", "status": "success", "time": 0.1 }));
    assert_eq!((all[0]["cases"][1]["name"].as_str(), all[0]["cases"][1]["status"].as_str()), (Some("removes"), Some("failed")));
    assert_eq!(all[0]["cases"].as_array().unwrap().len(), 3);

    // a merge request breaks `adds` and fixes `removes`
    must(git(&f.work, &["checkout", "-q", "-b", "topic"]).await);
    std::fs::write(f.work.join("t.txt"), "t\n").unwrap();
    must(git(&f.work, &["add", "t.txt"]).await);
    must(git(&f.work, &["commit", "-q", "-m", "topic"]).await);
    must(git(&f.work, &["push", "-q", &f.srv.http_url("olivia", "acme/platform/api"), "topic"]).await);
    wait_jobs(&f.srv.state).await;
    f.owner.ok_post(&format!("/api/v1/projects/{}/merge_requests", f.project), json!({ "source_branch": "topic", "title": "Topic" })).await;
    let job = runner.next().await;
    let report = junit(&[("adds", false), ("removes", true), ("totals", true)]);
    job.complete(&f.srv, &[("junit", report.as_bytes())], Outcome::Failed).await;
    wait_jobs(&f.srv.state).await;
    let s = f.owner.ok_get(&format!("/api/v1/projects/{}/merge_requests/1/test_summary", f.project)).await;
    assert_eq!(s["head"]["failed"], 1, "{s}");
    assert_eq!(s["base"]["failed"], 1);
    assert_eq!(s["base_pipeline_iids"], json!([1]));
    assert_eq!(s["new_failures"].as_array().unwrap().len(), 1);
    assert_eq!(s["new_failures"][0]["case"]["name"], "adds");
    assert_eq!(s["existing_failures"], json!([]));
    assert_eq!(s["resolved"], json!(["cart::removes"]));
    // a pipeline of the branch leads to its merge request; main's to none
    let list = f.owner.ok_get(&format!("/api/v1/projects/{}/pipelines", f.project)).await;
    let topic = list.as_array().unwrap().iter().find(|p| p["ref"] == "topic").expect("the topic pipeline")["iid"].as_i64().unwrap();
    let p = f.owner.ok_get(&format!("/api/v1/projects/{}/pipelines/{topic}", f.project)).await;
    assert_eq!(p["merge_request"], json!({ "iid": 1, "title": "Topic", "state": "opened" }), "{p}");
    assert_eq!(f.owner.ok_get(&format!("/api/v1/projects/{}/pipelines/1", f.project)).await["merge_request"], Value::Null);

    // a broken report is recorded as such, not fatal
    must(git(&f.work, &["checkout", "-q", "main"]).await);
    push_files(&f.srv, &f.work, "olivia", "acme/platform/api", "main", &[("c", "c\n")], "c").await;
    let job = runner.next().await;
    job.complete(&f.srv, &[("junit", b"<testsuite><testcase name=\"x\"><fail")], Outcome::Success).await;
    wait_jobs(&f.srv.state).await;
    let list = f.owner.ok_get(&format!("/api/v1/projects/{}/pipelines", f.project)).await;
    let last = list.as_array().unwrap().iter().map(|p| p["iid"].as_i64().unwrap()).max().unwrap();
    let t = f.owner.ok_get(&format!("/api/v1/projects/{}/pipelines/{last}/test_report", f.project)).await;
    assert!(t["jobs"][0]["error"].is_string() || t["total"] == 0, "{t}");
}

/// With several workflows, a merge request's test summary reads each one's
/// newest pipeline, on its head and on its target.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn test_summary_of_every_workflow(pool: sqlx::PgPool) {
    let workflow = |job: &str| {
        format!(
            "on: push\ndefaults: {{ image: alpine }}\njobs:\n  {job}:\n    steps: [{{ run: make {job} }}]\n    artifacts: {{ reports: {{ junit: t.xml }} }}\n"
        )
    };
    let f = fixture(pool, &workflow("unit"), |_, _| async {}).await;
    let mut runner = project_runner_of(&f.srv, &f.owner, f.project, &[], true).await;
    let url = f.srv.http_url("olivia", "acme/platform/api");
    runner.next().await.complete(&f.srv, &[("junit", junit(&[("adds", true)]).as_bytes())], Outcome::Success).await;

    // main: a second workflow, whose `login` fails
    commit_file(&f.work, ".forgust/workflows/e2e.yml", &workflow("e2e"), "e2e").await;
    must(git(&f.work, &["push", "-q", &url, "main"]).await);
    let report = |j: &RunningJob, fixed: bool| {
        if j.job.name == "e2e" { junit(&[("login", fixed)]) } else { junit(&[("adds", true)]) }
    };
    for _ in 0..2 {
        let j = runner.next().await;
        let (r, outcome) = (report(&j, false), if j.job.name == "e2e" { Outcome::Failed } else { Outcome::Success });
        j.complete(&f.srv, &[("junit", r.as_bytes())], outcome).await;
    }
    wait_jobs(&f.srv.state).await;

    // a merge request fixes `login`
    must(git(&f.work, &["checkout", "-q", "-b", "topic"]).await);
    commit_file(&f.work, "t.txt", "t\n", "topic").await;
    must(git(&f.work, &["push", "-q", &url, "topic"]).await);
    wait_jobs(&f.srv.state).await;
    f.owner.ok_post(&format!("/api/v1/projects/{}/merge_requests", f.project), json!({ "source_branch": "topic", "title": "Topic" })).await;
    for _ in 0..2 {
        let j = runner.next().await;
        let r = report(&j, true);
        j.complete(&f.srv, &[("junit", r.as_bytes())], Outcome::Success).await;
    }
    wait_jobs(&f.srv.state).await;
    let s = f.owner.ok_get(&format!("/api/v1/projects/{}/merge_requests/1/test_summary", f.project)).await;
    assert_eq!(s["head_pipeline_iids"].as_array().unwrap().len(), 2, "{s}");
    assert_eq!((s["head"]["total"].as_i64(), s["head"]["failed"].as_i64()), (Some(2), Some(0)), "{s}");
    assert_eq!(s["base_pipeline_iids"].as_array().unwrap().len(), 2, "{s}");
    assert_eq!(s["base"]["failed"], 1, "{s}");
    assert_eq!(s["new_failures"], json!([]));
    assert_eq!(s["resolved"], json!(["cart::login"]));
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn coverage_reports_on_merge_request_diffs(pool: sqlx::PgPool) {
    let ci = "on: push\ndefaults: { image: alpine }\njobs:\n  test:\n    steps: [{ run: make test }]\n    artifacts: { reports: { coverage: coverage.xml } }\n";
    let f = fixture(pool, ci, |_, _| async {}).await;
    let mut runner = project_runner_of(&f.srv, &f.owner, f.project, &[], true).await;
    runner.next().await.complete(&f.srv, &[], Outcome::Success).await;

    must(git(&f.work, &["checkout", "-q", "-b", "topic"]).await);
    std::fs::create_dir_all(f.work.join("src")).unwrap();
    std::fs::write(f.work.join("src/cart.py"), "a = 1\nb = 2\nc = 3\n").unwrap();
    must(git(&f.work, &["add", "."]).await);
    must(git(&f.work, &["commit", "-q", "-m", "cart"]).await);
    must(git(&f.work, &["push", "-q", &f.srv.http_url("olivia", "acme/platform/api"), "topic"]).await);
    wait_jobs(&f.srv.state).await;
    f.owner.ok_post(&format!("/api/v1/projects/{}/merge_requests", f.project), json!({ "source_branch": "topic", "title": "Cart" })).await;
    let base = format!("/api/v1/projects/{}/merge_requests/1/coverage", f.project);
    let none = f.owner.ok_get(&base).await;
    assert_eq!((none["pipeline_iid"].clone(), none["files"].clone()), (Value::Null, json!([])), "{none}");

    // the report names files from its source, the runner's checkout; one is not in the repository
    let job = runner.next().await;
    let id = job.job.id.0;
    let xml = r#"<?xml version="1.0" ?><coverage><sources><source>/builds/acme/platform/api/src</source></sources><packages><package name="."><classes>
<class name="cart" filename="cart.py"><lines><line number="1" hits="2"/><line number="2" hits="0"/></lines></class>
<class name="gen" filename="generated.py"><lines><line number="1" hits="1"/></lines></class>
</classes></package></packages></coverage>"#;
    job.complete(&f.srv, &[("coverage_report", xml.as_bytes())], Outcome::Success).await;
    wait_jobs(&f.srv.state).await;
    let c = f.owner.ok_get(&base).await;
    assert_eq!(c["pipeline_iid"], 2, "{c}");
    assert_eq!(c["files"], json!([{ "path": "src/cart.py", "lines": [1, 2], "hits": [2, 0] }]));
    let detail = f.owner.ok_get(&format!("/api/v1/projects/{}/jobs/{id}", f.project)).await;
    assert_eq!(detail["coverage_report"], json!({ "files": 1, "unresolved": 1, "truncated": false, "error": null }));
    assert_eq!(f.owner.get(&format!("{base}?version=9")).await.0, 404);

    // a new commit: its lines are not the report's until its own pipeline reports
    std::fs::write(f.work.join("src/cart.py"), "z = 0\na = 1\nb = 2\nc = 3\n").unwrap();
    must(git(&f.work, &["commit", "-q", "-am", "more"]).await);
    must(git(&f.work, &["push", "-q", &f.srv.http_url("olivia", "acme/platform/api"), "topic"]).await);
    wait_jobs(&f.srv.state).await;
    let later = f.owner.ok_get(&base).await;
    assert_eq!(later["files"], json!([]), "{later}");
    assert_ne!(later["sha"], c["sha"]);
    // the first version still shows its own
    assert_eq!(f.owner.ok_get(&format!("{base}?version=1")).await["files"], c["files"]);

    // a report that is not one is recorded as such
    let job = runner.next().await;
    let id = job.job.id.0;
    job.complete(&f.srv, &[("coverage_report", b"<testsuite/>")], Outcome::Success).await;
    wait_jobs(&f.srv.state).await;
    let detail = f.owner.ok_get(&format!("/api/v1/projects/{}/jobs/{id}", f.project)).await;
    assert!(detail["coverage_report"]["error"].is_string(), "{detail}");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn browse_job_artifacts(pool: sqlx::PgPool) {
    let ci = "on: push\ndefaults: { image: alpine }\njobs:\n  build:\n    steps: [{ run: make }]\n    artifacts: { paths: [out/] }\n";
    let f = fixture(pool, ci, |_, _| async {}).await;
    let mut runner = project_runner_of(&f.srv, &f.owner, f.project, &[], true).await;
    let job = runner.next().await;
    let id = job.job.id.0;
    // a real zip (deflate), as `git archive` writes it
    let dir = f.srv.work_dir("zip");
    must(git(&dir, &["init", "-q", "-b", "main"]).await);
    std::fs::create_dir_all(dir.join("out/sub")).unwrap();
    let text = "built\n".repeat(200);
    std::fs::write(dir.join("out/r.txt"), &text).unwrap();
    std::fs::write(dir.join("out/page.html"), "<script>alert(1)</script>").unwrap();
    std::fs::write(dir.join("out/sub/data.bin"), [0u8, 1, 2, 3]).unwrap();
    must(git(&dir, &["add", "."]).await);
    must(git(&dir, &["commit", "-q", "-m", "z"]).await);
    let zip = dir.join("a.zip");
    must(git(&dir, &["archive", "--format=zip", "-o", zip.to_str().unwrap(), "HEAD"]).await);
    job.complete(&f.srv, &[("archive", &std::fs::read(&zip).unwrap())], Outcome::Success).await;
    let base = format!("/api/v1/projects/{}/jobs/{id}/artifacts", f.project);

    let root = f.owner.ok_get(&format!("{base}/tree")).await;
    assert_eq!(root["entries"][0]["name"], "out", "{root}");
    assert_eq!(root["entries"][0]["dir"], true);
    let out = f.owner.ok_get(&format!("{base}/tree?path=out/")).await;
    let names: Vec<&str> = out["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["sub", "page.html", "r.txt"]);
    assert_eq!(f.owner.get(&format!("{base}/tree?path=nope/")).await.0, 404);

    // text is shown (inflated), never as HTML; other files download
    let r = f.owner.req(reqwest::Method::GET, &format!("{base}/file?path=out/r.txt")).send().await.unwrap();
    assert_eq!(r.headers()["content-type"], "text/plain; charset=utf-8");
    assert_eq!(r.text().await.unwrap(), text);
    let r = f.owner.req(reqwest::Method::GET, &format!("{base}/file?path=out/page.html")).send().await.unwrap();
    assert_eq!(r.headers()["content-type"], "text/plain; charset=utf-8");
    assert_eq!(r.headers()["x-content-type-options"], "nosniff");
    let r = f.owner.req(reqwest::Method::GET, &format!("{base}/file?path=out/sub/data.bin")).send().await.unwrap();
    assert_eq!(r.headers()["content-type"], "application/octet-stream");
    assert!(r.headers()["content-disposition"].to_str().unwrap().starts_with("attachment"));
    assert_eq!(r.bytes().await.unwrap().as_ref(), &[0u8, 1, 2, 3]);
    // names are matched exactly
    for p in ["out/../out/r.txt", "out/", "/etc/passwd", "out/R.txt"] {
        assert_eq!(f.owner.get(&format!("{base}/file?path={p}")).await.0, 404, "{p}");
    }
    // strangers do not see it (private project)
    assert!(matches!(Client::new(&f.srv.base).get(&format!("{base}/tree")).await.0, 401 | 404));
    // /api/v4, as GitLab
    let tok =
        f.owner.ok_post("/api/v1/user/tokens", json!({ "name": "t", "scopes": ["api"] })).await["token"].as_str().unwrap().to_string();
    let r = reqwest::Client::new()
        .get(format!("{}/api/v4/projects/{}/jobs/{id}/artifacts/out/r.txt", f.srv.base, f.project))
        .header("PRIVATE-TOKEN", &tok)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(r.text().await.unwrap(), text);
}

/// The job `id` as the API shows it, once `ok` says so.
async fn job_shown(f: &Fixture, id: i64, what: &str, ok: impl Fn(&Value) -> bool) -> Value {
    eventually(what, Duration::from_secs(20), || async {
        let j = f.owner.ok_get(&format!("/api/v1/projects/{}/jobs/{id}", f.project)).await;
        ok(&j).then_some(j)
    })
    .await
}

/// A job log stops at `ci.max_trace_bytes`, and the job fails.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn job_logs_are_capped(pool: sqlx::PgPool) {
    let f = fixture(pool, &one_job("build"), |_, _| async {}).await;
    let mut runner = project_runner_of(&f.srv, &f.owner, f.project, &[], true).await;
    let job = runner.next().await;
    let id = job.job.id.0;
    job.line(&"x".repeat(600_000));
    job.line(&"x".repeat(600_000));
    let shown = job_shown(&f, id, "the job to fail", |j| j["status"] == "failed").await;
    assert_eq!(shown["failure_reason"], "trace_size_exceeded", "{shown}");
    let b = forgust_db::ci::build(&f.srv.state.db, id).await.unwrap().unwrap();
    let kept = forgust_server::ci::trace::read(&f.srv.state, &b, 0, 4 << 20).await.unwrap();
    assert!(kept.len() as u64 <= 1 << 20, "{} bytes kept", kept.len());
    // the runner is told to stop it; what it says then changes nothing
    job.finish(Outcome::Success);
    wait_jobs(&f.srv.state).await;
    let shown = f.owner.ok_get(&format!("/api/v1/projects/{}/jobs/{id}", f.project)).await;
    assert_eq!((shown["status"].as_str(), shown["failure_reason"].as_str()), (Some("failed"), Some("trace_size_exceeded")));
}

/// Someone else's schedule: a Developer sees its variable names, not their
/// values, and cannot run it (it would run as its owner).
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn others_schedules_are_the_owners(pool: sqlx::PgPool) {
    let ci = "on: [push, manual]\ndefaults: { image: alpine }\njobs:\n  build: { steps: [{ run: make }] }\n";
    let f = fixture(pool, ci, |_, _| async {}).await;
    let dev = f.srv.user("dave", false).await;
    let base = format!("/api/v1/projects/{}/pipeline_schedules", f.project);
    f.owner.ok_post(&format!("/api/v1/projects/{}/members", f.project), json!({ "username": "dave", "access_level": "developer" })).await;
    let sched = f
        .owner
        .ok_post(&base, json!({ "ref": "main", "cron": "0 3 * * *", "variables": [{ "key": "DEPLOY_KEY", "value": "s3cret" }] }))
        .await;
    let theirs = dev.ok_get(&base).await;
    assert_eq!(theirs[0]["variables"][0]["key"], "DEPLOY_KEY");
    assert_eq!(theirs[0]["variables"][0]["value"], "");
    assert_eq!(f.owner.ok_get(&base).await[0]["variables"][0]["value"], "s3cret");
    let (s, body) = dev.post(&format!("{base}/{}/play", sched["id"]), json!({})).await;
    assert_eq!(s, 403, "{body}");
    // their own schedule they run (on a branch they may push)
    must(git(&f.work, &["push", "-q", &f.srv.http_url("olivia", "acme/platform/api"), "main:dev-branch"]).await);
    wait_jobs(&f.srv.state).await;
    let mine = dev.ok_post(&base, json!({ "ref": "dev-branch", "cron": "0 3 * * *" })).await;
    dev.ok_post(&format!("{base}/{}/play", mine["id"]), json!({})).await;
    // they leave the project: their schedule stops (it would run as them)
    let dave = dev.ok_get("/api/v1/user").await["id"].as_i64().unwrap();
    let (s, body) = f.owner.delete(&format!("/api/v1/projects/{}/members/{dave}", f.project)).await;
    assert_eq!(s, 200, "{body}");
    let (s, body) = f.owner.post(&format!("{base}/{}/play", mine["id"]), json!({})).await;
    assert_eq!(s, 400, "{body}");
    let after = f.owner.ok_get(&base).await;
    let theirs = after.as_array().unwrap().iter().find(|x| x["id"] == mine["id"]).unwrap();
    assert_eq!(theirs["active"], false, "{theirs}");
}

/// A project's artifacts have a quota: an upload past it is refused (413).
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn artifact_storage_has_a_quota(pool: sqlx::PgPool) {
    let ci = "on: push\ndefaults: { image: alpine }\njobs:\n  a: { steps: [{ run: make }] }\n  b: { steps: [{ run: make }] }\n  c: { steps: [{ run: make }] }\n";
    let f = fixture_with(pool, ci, |c| c.ci.max_artifact_bytes_per_project = 1000, |_, _| async {}).await;
    let mut runner = project_runner_of(&f.srv, &f.owner, f.project, &[], true).await;
    let (a, b, c) = (runner.next().await, runner.next().await, runner.next().await);
    assert_eq!(a.upload("archive", &[b'z'; 600]).await, 201);
    assert_eq!(b.upload("archive", &[b'z'; 600]).await, 413, "600 + 600 > 1000");
    assert_eq!(c.upload("archive", &[b'z'; 300]).await, 201, "600 + 300 fits");
    assert_eq!(forgust_db::ci::artifact_bytes(&f.srv.state.db, f.project).await.unwrap(), 900);
}

/// The project's storage quota caps artifacts too.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn artifacts_stop_at_the_storage_quota(pool: sqlx::PgPool) {
    let ci = "on: push\ndefaults: { image: alpine }\njobs:\n  a: { steps: [{ run: make }] }\n  b: { steps: [{ run: make }] }\n";
    let f = fixture_with(pool, ci, |_| {}, |_, _| async {}).await;
    let db = &f.srv.state.db;
    let used = forgust_db::quotas::project_used(db, f.project).await.unwrap();
    sqlx::query("UPDATE projects SET quota_bytes = $2 WHERE id = $1").bind(f.project).bind(used + 500).execute(db).await.unwrap();
    let mut runner = project_runner_of(&f.srv, &f.owner, f.project, &[], true).await;
    let (a, b) = (runner.next().await, runner.next().await);
    assert_eq!(a.upload_with("archive", "zip", vec![b'z'; 600], None).await.0, 413, "more than the 500 left");
    assert_eq!(a.upload_with("archive", "zip", vec![b'z'; 500], None).await.0, 201, "exactly what is left");
    let (s, body) = b.upload_with("archive", "zip", vec![b'z'; 10], None).await;
    assert_eq!(s, 413);
    assert!(body.contains("Storage quota reached: this project"), "{body}");
    // the jobs themselves still finish
    a.complete(&f.srv, &[], Outcome::Success).await;
    b.complete(&f.srv, &[], Outcome::Success).await;
}

/// A long log is read in pieces of at most 1 MB, live and once archived.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn long_logs_are_read_in_pieces(pool: sqlx::PgPool) {
    let f = fixture_with(pool, &one_job("build"), |c| c.ci.max_trace_bytes = 4 << 20, |_, _| async {}).await;
    let mut runner = project_runner_of(&f.srv, &f.owner, f.project, &[], true).await;
    let job = runner.next().await;
    let id = job.job.id.0;
    // 1.3 MB of lines
    let lines: Vec<String> = (0..13_000).map(|i| format!("{i:05} {}", (b'a' + (i % 26) as u8) as char).repeat(10)).collect();
    for l in &lines {
        job.line(l);
    }
    let b = forgust_db::ci::build(&f.srv.state.db, id).await.unwrap().unwrap();
    let log = eventually("the whole log", Duration::from_secs(20), || async {
        let log = forgust_server::ci::trace::read(&f.srv.state, &b, 0, 8 << 20).await.unwrap();
        plain_log(&String::from_utf8_lossy(&log)).contains(lines.last().unwrap()).then_some(log)
    })
    .await;
    assert!(log.len() > (1 << 20) + 200_000, "{} bytes", log.len());
    let read_all = |done: bool| {
        let (owner, project, log) = (f.owner.clone(), f.project, log.clone());
        async move {
            let first = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{id}/trace?offset=0")).await;
            assert_eq!(first["size"], 1 << 20, "a first piece of 1 MB");
            assert_eq!((first["more"].as_bool(), first["complete"].as_bool()), (Some(true), Some(false)));
            let rest = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{id}/trace?offset={}", first["size"])).await;
            assert_eq!(rest["more"], false);
            assert_eq!(rest["complete"], done);
            let text = format!("{}{}", first["content"].as_str().unwrap(), rest["content"].as_str().unwrap());
            assert_eq!(text.as_bytes(), &log[..]);
        }
    };
    read_all(false).await;
    job.complete(&f.srv, &[], Outcome::Success).await;
    forgust_server::ci::trace::archive(&f.srv.state, id).await.unwrap();
    read_all(true).await;
}

/// A merge request from a protected branch the author cannot push gets no
/// pipeline (it would carry the protected variables).
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn merge_request_pipelines_need_the_source(pool: sqlx::PgPool) {
    let ci = "on: merge_request\ndefaults: { image: alpine }\njobs:\n  mr: { steps: [{ run: make }] }\n";
    let f = fixture(pool, ci, |_, _| async {}).await;
    let dev = f.srv.user("dave", false).await;
    f.owner.ok_post(&format!("/api/v1/projects/{}/members", f.project), json!({ "username": "dave", "access_level": "developer" })).await;
    let url = f.srv.http_url("dave", "acme/platform/api");
    must(git(&f.work, &["push", "-q", &url, "main:other"]).await);
    must(git(&f.work, &["push", "-q", &url, "main:topic"]).await);
    wait_jobs(&f.srv.state).await;
    let mrs = format!("/api/v1/projects/{}/merge_requests", f.project);
    dev.ok_post(&mrs, json!({ "source_branch": "main", "target_branch": "other", "title": "From main" })).await;
    dev.ok_post(&mrs, json!({ "source_branch": "topic", "target_branch": "other", "title": "From topic" })).await;
    wait_jobs(&f.srv.state).await;
    let list = f.owner.ok_get(&format!("/api/v1/projects/{}/pipelines", f.project)).await;
    let refs: Vec<&str> =
        list.as_array().unwrap().iter().filter(|p| p["source"] == "merge_request_event").map(|p| p["ref"].as_str().unwrap()).collect();
    assert_eq!(refs, ["topic"]);
}

/// A SHA-256 project's jobs check out its 64-character commit, and its
/// first pipeline's previous commit is the 64-zero null id.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_sha256_project_runs_jobs(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let p = owner.ok_post("/api/v1/projects", json!({ "name": "sha", "object_format": "sha256" })).await;
    let project = p["id"].as_i64().unwrap();
    let work = srv.work_dir("ci256");
    push_ci(&srv, &work, p["full_path"].as_str().unwrap(), &one_job("build"), "sha256").await;
    let sha = must(git(&work, &["rev-parse", "HEAD"]).await);
    assert_eq!(sha.len(), 64);
    let f = Fixture { srv, owner, project, work };

    let mut runner = project_runner_of(&f.srv, &f.owner, f.project, &[], true).await;
    let job = runner.next().await;
    assert_eq!(job.checkout().expect("a checkout").sha, sha);
    assert_eq!(job.value("CI_COMMIT_SHA"), Some(sha.as_str()));
    assert_eq!(job.get("CI_COMMIT_BEFORE_SHA"), Some("0".repeat(64)));
    job.complete(&f.srv, &[], Outcome::Success).await;
    // the commit's status is found by its 64-character id
    let st = f.owner.ok_get(&format!("/api/v1/projects/{project}/commit_statuses?shas={sha}")).await;
    assert_eq!(st[0]["status"], "success", "{st}");
}

// ------------------------------------------------------------ SCIP, by hand

fn pb_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn pb_bytes(out: &mut Vec<u8>, tag: u64, bytes: &[u8]) {
    pb_varint(out, (tag << 3) | 2);
    pb_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn pb_int(out: &mut Vec<u8>, tag: u64, v: u64) {
    pb_varint(out, tag << 3);
    pb_varint(out, v);
}

/// A document of a SCIP index: (path, occurrences (symbol, [line, start, end],
/// defines it), symbols (symbol, documentation, kind)).
type ScipDoc<'a> = (&'a str, &'a [(&'a str, [u64; 3], bool)], &'a [(&'a str, &'a str, u64)]);

/// A SCIP index, as an indexer writes one (UTF-8 columns).
fn scip_index(project_root: &str, docs: &[ScipDoc]) -> Vec<u8> {
    let mut tool = Vec::new();
    pb_bytes(&mut tool, 1, b"scip-test");
    pb_bytes(&mut tool, 2, b"1.0");
    let mut meta = Vec::new();
    pb_bytes(&mut meta, 2, &tool);
    pb_bytes(&mut meta, 3, project_root.as_bytes());
    let mut out = Vec::new();
    pb_bytes(&mut out, 1, &meta);
    for (path, occs, syms) in docs {
        let mut d = Vec::new();
        pb_bytes(&mut d, 1, path.as_bytes());
        for (symbol, range, def) in *occs {
            let mut packed = Vec::new();
            range.iter().for_each(|n| pb_varint(&mut packed, *n));
            let mut o = Vec::new();
            pb_bytes(&mut o, 1, &packed);
            pb_bytes(&mut o, 2, symbol.as_bytes());
            if *def {
                pb_int(&mut o, 3, 1);
            }
            pb_bytes(&mut d, 2, &o);
        }
        for (symbol, doc, kind) in *syms {
            let mut sig = Vec::new();
            pb_bytes(&mut sig, 4, b"rust");
            pb_bytes(&mut sig, 5, b"pub fn helper(x: u32) -> u32");
            let mut s = Vec::new();
            pb_bytes(&mut s, 1, symbol.as_bytes());
            pb_bytes(&mut s, 3, doc.as_bytes());
            pb_int(&mut s, 5, *kind);
            pb_bytes(&mut s, 7, &sig);
            pb_bytes(&mut d, 3, &s);
        }
        pb_bytes(&mut d, 4, b"rust");
        pb_int(&mut d, 6, 1);
        pb_bytes(&mut out, 2, &d);
    }
    out
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn exact_code_navigation_from_a_scip_report(pool: sqlx::PgPool) {
    // a job per language, each with its index
    let ci = "on: push\ndefaults: { image: alpine }\njobs:\n  index:\n    steps: [{ run: scip }]\n    artifacts: { reports: { scip: index.scip } }\n  index-other:\n    steps: [{ run: scip }]\n    artifacts: { reports: { scip: index.scip } }\n";
    let f = fixture(pool, ci, |_, _| async {}).await;
    let mut runner = project_runner_of(&f.srv, &f.owner, f.project, &[], true).await;
    for _ in 0..2 {
        runner.next().await.complete(&f.srv, &[], Outcome::Success).await;
    }

    std::fs::create_dir_all(f.work.join("src")).unwrap();
    std::fs::write(f.work.join("src/util.rs"), "// helpers\npub fn helper(x: u32) -> u32 {\n    let y = x + 1;\n    y\n}\n").unwrap();
    std::fs::write(f.work.join("src/main.rs"), "mod util;\nfn main() {\n    let n = util::helper(2);\n}\n").unwrap();
    std::fs::write(f.work.join("src/other.rs"), "fn other() {}\nfn more() { other() }\n").unwrap();
    must(git(&f.work, &["add", "."]).await);
    must(git(&f.work, &["commit", "-q", "-m", "helper"]).await);
    must(git(&f.work, &["push", "-q", &f.srv.http_url("olivia", "acme/platform/api"), "HEAD:main"]).await);
    wait_jobs(&f.srv.state).await;
    let first = must(git(&f.work, &["rev-parse", "HEAD"]).await).trim().to_string();

    // the runner checked out under /builds: the index's paths are relative to it
    const HELPER: &str = "rust-analyzer cargo api 0.1.0 util/helper().";
    let index = scip_index(
        "file:///builds/acme/platform/api",
        &[
            (
                "src/util.rs",
                &[(HELPER, [1, 7, 13], true), ("local 0", [2, 8, 9], true), ("local 0", [3, 4, 5], false)],
                &[(HELPER, "Adds one.", 17)],
            ),
            ("src/main.rs", &[(HELPER, [2, 18, 24], false)], &[]),
        ],
    );
    const OTHER: &str = "rust-analyzer cargo api 0.1.0 other/other().";
    let other_index =
        scip_index("file:///builds/acme/platform/api", &[("src/other.rs", &[(OTHER, [0, 3, 8], true), (OTHER, [1, 12, 17], false)], &[])]);
    let mut index_job = 0;
    for _ in 0..2 {
        let job = runner.next().await;
        let data = if job.job.name == "index" { &index } else { &other_index };
        if job.job.name == "index" {
            index_job = job.job.id.0;
        }
        job.complete(&f.srv, &[("scip", data)], Outcome::Success).await;
    }
    wait_jobs(&f.srv.state).await;

    let base = format!("/api/v1/projects/{}/code_nav", f.project);
    let at = |what: &str, path: &str, line: u32, column: u32| format!("{base}/{what}?ref=main&path={path}&line={line}&column={column}");

    // exact: the definition the index names, with what it says of it
    let d = f.owner.ok_get(&at("definitions", "src/main.rs", 3, 20)).await;
    assert_eq!(d["precision"], "exact", "{d}");
    assert_eq!(d["name"], "helper");
    assert_eq!(d["index"], json!({ "commit": first, "pipeline_iid": 2, "tool": "scip-test 1.0" }));
    let mut def = d["definitions"][0].clone();
    let html = def.as_object_mut().unwrap().remove("html").unwrap();
    assert_eq!(
        def,
        json!({ "path": "src/util.rs", "line": 2, "kind": "function", "text": "pub fn helper(x: u32) -> u32 {", "place": "directory", "commit": null }),
        "{d}"
    );
    assert!(html.as_str().unwrap().contains("<span class=\"hl-"), "highlighted: {html}");
    let signature = d["hover"]["signature_html"].as_str().unwrap_or_default();
    assert!(signature.contains("<span class=\"hl-") && signature.contains("helper"), "highlighted: {d}");
    assert_eq!(d["hover"]["documentation_html"].as_str().map(str::trim), Some("<p>Adds one.</p>"));
    let refs = f.owner.ok_get(&at("references", "src/main.rs", 3, 20)).await;
    assert_eq!(refs["precision"], "exact", "{refs}");
    // each line highlighted, the name in it marked
    for r in refs["references"].as_array().unwrap() {
        assert!(r["html"].as_str().unwrap().contains("helper</mark>"), "{r}");
    }
    let listed: Vec<String> = refs["references"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| format!("{}:{}:{}", r["path"].as_str().unwrap(), r["line"], r["definition"]))
        .collect();
    assert_eq!(listed, ["src/main.rs:3:false", "src/util.rs:2:true"]);

    // a local: defined in its file
    let d = f.owner.ok_get(&at("definitions", "src/util.rs", 4, 4)).await;
    assert_eq!((d["precision"].as_str(), d["name"].as_str()), (Some("exact"), Some("y")), "{d}");
    assert_eq!(d["definitions"][0]["line"], 3);
    assert_eq!(d["definitions"][0]["kind"], "local");
    // what the index does not name: search-based
    let d = f.owner.ok_get(&at("definitions", "src/main.rs", 2, 4)).await;
    assert_eq!((d["precision"].as_str(), d["name"].as_str()), (Some("search"), Some("main")), "{d}");
    assert_eq!(f.owner.ok_get(&at("references", "src/main.rs", 2, 4)).await["precision"], "search");
    // the other job's index answers for its own files
    let d = f.owner.ok_get(&at("definitions", "src/other.rs", 2, 14)).await;
    assert_eq!((d["precision"].as_str(), d["definitions"][0]["line"].as_i64()), (Some("exact"), Some(1)), "{d}");

    // the job again, with an index that cannot be read: the good one stays
    f.owner.ok_post(&format!("/api/v1/projects/{}/jobs/{index_job}/retry", f.project), json!({})).await;
    let job = runner.next().await;
    assert_eq!(job.job.name, "index");
    let retried = job.job.id.0;
    job.complete(&f.srv, &[("scip", b"\xff\xff\xff not an index")], Outcome::Success).await;
    wait_jobs(&f.srv.state).await;
    assert_eq!(f.owner.ok_get(&at("definitions", "src/main.rs", 3, 20)).await["precision"], "exact");
    // again, with an index read whole but of none of the repository's files: the same
    f.owner.ok_post(&format!("/api/v1/projects/{}/jobs/{retried}/retry", f.project), json!({})).await;
    let job = runner.next().await;
    let elsewhere = scip_index("file:///builds/acme/platform/api", &[("nowhere/x.rs", &[(HELPER, [0, 0, 6], true)], &[])]);
    job.complete(&f.srv, &[("scip", &elsewhere)], Outcome::Success).await;
    wait_jobs(&f.srv.state).await;
    assert_eq!(f.owner.ok_get(&at("definitions", "src/main.rs", 3, 20)).await["precision"], "exact");

    // a later commit changes util.rs only: main.rs is still the index's, and the
    // definition opens where its line is right
    std::fs::write(f.work.join("src/util.rs"), "// helpers\n// more\npub fn helper(x: u32) -> u32 {\n    let y = x + 1;\n    y\n}\n")
        .unwrap();
    must(git(&f.work, &["commit", "-q", "-am", "more"]).await);
    must(git(&f.work, &["push", "-q", &f.srv.http_url("olivia", "acme/platform/api"), "HEAD:main"]).await);
    wait_jobs(&f.srv.state).await;
    // one of its indexes cannot be read: recorded; the other holds other.rs only: the
    // older index, which holds main.rs, still answers for it
    for _ in 0..2 {
        let job = runner.next().await;
        let data: &[u8] = if job.job.name == "index" { b"\xff\xff\xff not an index" } else { &other_index };
        job.complete(&f.srv, &[("scip", data)], Outcome::Success).await;
    }
    wait_jobs(&f.srv.state).await;
    let second = must(git(&f.work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let d = f.owner.ok_get(&at("definitions", "src/other.rs", 2, 14)).await;
    assert_eq!((d["precision"].as_str(), d["index"]["commit"].as_str()), (Some("exact"), Some(second.as_str())), "{d}");
    let d = f.owner.ok_get(&at("definitions", "src/main.rs", 3, 20)).await;
    assert_eq!(d["precision"], "exact", "{d}");
    assert_eq!(d["index"]["commit"], first.as_str());
    assert_eq!((d["definitions"][0]["line"].clone(), d["definitions"][0]["commit"].clone()), (json!(2), json!(first)));
    let refs = f.owner.ok_get(&at("references", "src/main.rs", 3, 20)).await;
    assert_eq!(refs["references"][1]["commit"], first.as_str(), "{refs}");
    // util.rs changed since the index: search-based there
    assert_eq!(f.owner.ok_get(&at("definitions", "src/util.rs", 3, 9)).await["precision"], "search");

    // only for those who read the code
    assert!(matches!(Client::new(&f.srv.base).get(&at("references", "src/main.rs", 3, 20)).await.0, 401 | 404));
    assert_eq!(f.owner.get(&at("references", "src/main.rs", 0, 20)).await.0, 400);
}
