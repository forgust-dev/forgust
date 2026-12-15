//! The Smart View: off until a Maintainer turns it on for a project; then Forgust runs a job
//! of its own (the assay image, on the instance's runners, as a Reporter bot) on each new
//! commit of the default branch and of open merge requests, reads the report it uploads, and
//! keeps the latest map of each: older ones, and those nothing shows any more, go.

mod common;

use std::path::Path;

use common::*;
use forgust_server::events::Event;
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::sync::broadcast::{Receiver, error::TryRecvError};

async fn request(srv: &TestServer, token: &str) -> Option<Value> {
    let r = reqwest::Client::new()
        .post(format!("{}/api/v4/jobs/request", srv.base))
        .json(&json!({ "token": token, "system_id": "s_map", "info": { "version": "19.5.3", "executor": "docker" } }))
        .send()
        .await
        .unwrap();
    if r.status() == StatusCode::CREATED { Some(r.json().await.unwrap()) } else { None }
}

fn var(job: &Value, k: &str) -> Option<String> {
    job["variables"].as_array().unwrap().iter().rev().find(|v| v["key"] == k).map(|v| v["value"].as_str().unwrap().to_string())
}

/// Upload `report` (when some) as the job's Smart View report, and end the job.
async fn report_and_finish(srv: &TestServer, job: &Value, report: Option<Value>, state: &str) {
    if let Some(r) = report {
        let form = reqwest::multipart::Form::new()
            .part("file", reqwest::multipart::Part::bytes(serde_json::to_vec(&r).unwrap()).file_name("assay-report.json"));
        let res = reqwest::Client::new()
            .post(format!("{}/api/v4/jobs/{}/artifacts?artifact_format=raw&artifact_type=smart_view", srv.base, job["id"]))
            .header("JOB-TOKEN", job["token"].as_str().unwrap())
            .multipart(form)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CREATED);
    }
    let res = reqwest::Client::new()
        .put(format!("{}/api/v4/jobs/{}", srv.base, job["id"]))
        .json(&json!({ "token": job["token"], "state": state, "exit_code": if state == "success" { 0 } else { 1 } }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    wait_jobs(&srv.state).await;
}

/// What the assay image writes for `work`, a clone at the job's commit: with the history when the
/// job asks for it (`--history`), after the commit it names.
async fn assay_report(job: &Value, work: &Path) -> Value {
    assert_eq!(
        must(git(work, &["rev-parse", "HEAD"]).await).trim(),
        var(job, "CI_COMMIT_SHA").unwrap(),
        "the clone is at the job's commit"
    );
    let opts = forgust_assay::Options { name: var(job, "FORGUST_SMART_VIEW_NAME"), ..Default::default() };
    let mut report = forgust_assay::report::report(work, &opts).unwrap();
    if job.to_string().contains("--history") {
        let asked = forgust_assay::HistoryOptions { since: var(job, "FORGUST_SMART_VIEW_SINCE"), ..Default::default() };
        report.history = Some(forgust_assay::history(work, &opts, &asked).unwrap());
    }
    serde_json::to_value(report).unwrap()
}

/// The runner takes the map job waiting, runs assay on `work`, and uploads its report.
async fn run_map_job(srv: &TestServer, runner: &str, work: &Path) -> Value {
    let job = request(srv, runner).await.expect("a map job waits");
    let report = assay_report(&job, work).await;
    report_and_finish(srv, &job, Some(report), "success").await;
    job
}

/// How many times the project's open pages were told its map changed, since last asked.
fn told(events: &mut Receiver<Event>, project_id: i64) -> usize {
    let mut n = 0;
    loop {
        match events.try_recv() {
            Ok(Event::SmartView { project_id: id }) if id == project_id => n += 1,
            Ok(_) | Err(TryRecvError::Lagged(_)) => {}
            Err(_) => return n,
        }
    }
}

async fn maps_kept(srv: &TestServer) -> Vec<(Option<i64>, String, String)> {
    sqlx::query_as("SELECT merge_request_id, sha, state FROM smart_view_maps ORDER BY id").fetch_all(&srv.state.db).await.unwrap()
}

/// Off by default; turned on, a job maps the default branch's head, then each new one: the
/// blocks, their links, the people linked to their accounts; an assay.toml that cannot be read
/// says why; a report of another commit is refused; turned off, the maps go.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_job_maps_the_default_branch(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.ci.long_poll_secs = 1).await;
    let owner = srv.user("olivia", false).await;
    let dev = srv.user("dave", false).await;
    let (_org, _sub, p) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/projects/{p}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    // what the project's open pages hear: each change of its map, so they need no reload
    let mut events = srv.state.events.subscribe();
    let work = srv.work_dir("map");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    for (path, text) in [
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
        (
            "crates/api/Cargo.toml",
            "[package]\nname = \"api\"\ndescription = \"Serves the shop\"\n\n[dependencies]\naxum = \"0.8\"\ncore = { path = \"../core\" }\n",
        ),
        ("crates/api/src/main.rs", "fn main() {}\n"),
        ("crates/core/Cargo.toml", "[package]\nname = \"core\"\n"),
        ("crates/core/src/lib.rs", "\n"),
        ("Dockerfile", "FROM rust\nCOPY crates crates\nRUN cargo build -p api\n"),
        ("README.md", "# Demo\n"),
    ] {
        std::fs::create_dir_all(work.join(path).parent().unwrap()).unwrap();
        std::fs::write(work.join(path), text).unwrap();
    }
    must(git(&work, &["add", "."]).await);
    must(git(&work, &["commit", "-q", "-m", "first"]).await);
    // Olivia's commits, under her verified address, link her account
    let olivia = [("GIT_AUTHOR_NAME", "Olivia"), ("GIT_AUTHOR_EMAIL", "olivia@example.com")];
    for n in 1..=2 {
        std::fs::write(work.join("crates/api/src/main.rs"), format!("fn main() {{ println!(\"{n}\"); }}\n")).unwrap();
        must(git_env(&work, &["commit", "-q", "-am", "greet"], &olivia).await);
    }
    let url = srv.http_url("olivia", "acme/platform/api");
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let admin = srv.user("root", true).await;
    let runner = admin.ok_post("/api/v1/admin/runners", json!({ "description": "shared", "tags": ["maps"], "run_untagged": false })).await
        ["token"]
        .as_str()
        .unwrap()
        .to_string();

    // off: no map, no job, and a file is in no block
    let base = format!("/api/v1/projects/{p}/repository/map");
    assert_eq!(owner.ok_get(&base).await, json!({ "enabled": false, "map": null, "run": null }));
    assert!(owner.ok_get(&format!("{base}/block?path=crates/api")).await["block"].is_null());
    assert!(request(&srv, &runner).await.is_none());

    // the administrator sets the image and the runners' tags
    let status = admin.ok_get("/api/v1/admin/smart_view").await;
    let default_image = format!("ghcr.io/forgust-dev/forgust-assay:{}", env!("CARGO_PKG_VERSION"));
    assert_eq!(status["default_image"], default_image.as_str());
    assert_eq!(status["settings"], json!({ "enabled": true, "image": "", "tags": [], "timeout_secs": 600 }));
    assert_eq!(owner.get("/api/v1/admin/smart_view").await.0, 403);
    let set = |image: &str| json!({ "enabled": true, "image": image, "tags": ["maps"], "timeout_secs": 300 });
    assert_eq!(admin.put("/api/v1/admin/smart_view", set("an image")).await.0, 400);
    let saved = admin.ok_put("/api/v1/admin/smart_view", set("registry.local/assay:1")).await;
    assert_eq!(saved["settings"]["image"], "registry.local/assay:1");

    // a Maintainer turns it on: the default branch's head is taken to map, by a Reporter bot
    let settings = format!("/api/v1/projects/{p}/smart_view");
    assert_eq!(dev.put(&settings, json!({ "enabled": true })).await.0, 403);
    assert_eq!(owner.ok_get(&settings).await, json!({ "available": true, "enabled": false }));
    assert_eq!(owner.ok_put(&settings, json!({ "enabled": true })).await, json!({ "available": true, "enabled": true }));
    assert!(told(&mut events, p) >= 1, "turned on: its pages hear the head is being mapped");
    let head = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let waiting = owner.ok_get(&base).await;
    assert_eq!((&waiting["enabled"], &waiting["map"]), (&json!(true), &Value::Null));
    assert_eq!((&waiting["run"]["commit"], &waiting["run"]["state"]), (&json!(head), &json!("pending")), "{waiting}");
    assert!(waiting["run"]["pipeline_iid"].is_i64());
    let bot = format!("smart-view-bot-{p}");
    let members = owner.ok_get(&format!("/api/v1/projects/{p}/members")).await;
    let m = members.as_array().unwrap().iter().find(|m| m["username"] == bot.as_str()).expect("the bot is a member");
    assert_eq!(m["access_level"], "reporter");

    // the job: the image set, a full clone, the project's name, a report to upload
    let job = request(&srv, &runner).await.expect("a map job waits");
    assert_eq!(job["image"]["name"], "registry.local/assay:1");
    assert_eq!(job["git_info"]["depth"], 0, "a full clone: the history tells who knows each block");
    assert_eq!(var(&job, "FORGUST_SMART_VIEW_NAME").as_deref(), Some("api"));
    assert_eq!(var(&job, "GITLAB_USER_LOGIN").as_deref(), Some(bot.as_str()));
    assert!(job.to_string().contains("assay report --name"), "{job}");
    let report = assay_report(&job, &work).await;
    report_and_finish(&srv, &job, Some(report), "success").await;
    assert_eq!(told(&mut events, p), 1, "the map kept: its pages hear it once");

    let view = owner.ok_get(&base).await;
    assert!(view["run"].is_null(), "{view}");
    let m = &view["map"];
    assert_eq!((&m["commit"], &m["ref"]), (&json!(head), &json!("main")));
    let ids: Vec<&str> = m["blocks"].as_array().unwrap().iter().map(|b| b["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["api", "core", "image"]);
    let api = &m["blocks"][0];
    assert_eq!((&api["kind"], &api["role"], &api["description"]), (&json!("rust"), &json!("api"), &json!("Serves the shop")));
    assert_eq!(
        (&api["roots"][0], &api["manifests"][0]),
        (&json!({ "path": "crates/api", "dir": true }), &json!({ "path": "crates/api/Cargo.toml", "dir": false }))
    );
    assert_eq!(api["languages"][0], json!({ "name": "Rust", "files": 1, "color": "#dea584" }));
    let people: Vec<(&str, Option<&str>, i64)> = api["people"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| (x["name"].as_str().unwrap(), x["username"].as_str(), x["commits"].as_i64().unwrap()))
        .collect();
    assert_eq!(people, [("Olivia", Some("olivia"), 2), ("Ada", None, 1)]);
    assert_eq!(api["bus_factor"], 2);
    let links: Vec<(&str, &str, &str)> = m["links"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| (l["from"].as_str().unwrap(), l["to"].as_str().unwrap(), l["kind"].as_str().unwrap()))
        .collect();
    assert_eq!(links, [("api", "core", "uses"), ("image", "api", "builds")], "the image builds only what its cargo build names");
    assert_eq!((&m["unassigned"], &m["days"], &m["config_file"]), (&json!(2), &json!(365), &json!(false)));
    assert!(m["config_error"].is_null() && m["warnings"].as_array().unwrap().is_empty(), "{m}");
    // the block of a file, of a folder
    let b = owner.ok_get(&format!("{base}/block?path=crates/api/src/main.rs")).await;
    assert_eq!(b["block"]["id"], "api");
    assert_eq!(owner.ok_get(&format!("{base}/block?path=crates/core")).await["block"]["id"], "core");
    assert!(owner.ok_get(&format!("{base}/block?path=README.md")).await["block"].is_null());

    // an assay.toml with a mistake: the last map stays shown while the new head is mapped, then
    // nothing is mapped, and the page can say why
    std::fs::write(work.join("assay.toml"), "[blocks.api]\nrenamed = \"API\"\n").unwrap();
    must(git(&work, &["add", "assay.toml"]).await);
    must(git(&work, &["commit", "-q", "-m", "name the blocks"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let second = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    assert_eq!(told(&mut events, p), 1, "a new head: its pages hear it is being mapped");
    let during = owner.ok_get(&base).await;
    assert_eq!(
        (&during["map"]["commit"], &during["run"]["commit"], &during["run"]["state"]),
        (&json!(head), &json!(second), &json!("pending"))
    );
    run_map_job(&srv, &runner, &work).await;
    let broken = owner.ok_get(&base).await;
    assert!(broken["map"]["config_error"].as_str().unwrap().contains("renamed"), "{broken}");
    assert!(broken["map"]["blocks"].as_array().unwrap().is_empty());
    assert_eq!(broken["map"]["config_file"], true);
    // only the latest is kept
    assert_eq!(maps_kept(&srv).await, [(None, second.clone(), "ready".to_string())]);

    // a push over a commit still being mapped: that run is given up
    must(git(&work, &["rm", "-q", "assay.toml"]).await);
    must(git(&work, &["commit", "-q", "-m", "no assay.toml"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    std::fs::write(work.join("README.md"), "# Demo\n\nMore.\n").unwrap();
    must(git(&work, &["commit", "-q", "-am", "more"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let fourth = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    assert_eq!(maps_kept(&srv).await, [(None, second.clone(), "ready".to_string()), (None, fourth.clone(), "pending".to_string())]);
    // a report of another commit is not this run's: the last map stays, and the page says why
    let job = request(&srv, &runner).await.expect("the newest commit's job waits");
    assert_eq!(var(&job, "CI_COMMIT_SHA").as_deref(), Some(fourth.as_str()));
    let mut wrong = assay_report(&job, &work).await;
    wrong["commit"] = json!(second);
    report_and_finish(&srv, &job, Some(wrong), "success").await;
    let failed = owner.ok_get(&base).await;
    assert_eq!((&failed["map"]["commit"], &failed["run"]["state"]), (&json!(second), &json!("failed")));
    assert!(told(&mut events, p) >= 1, "it could not be mapped: its pages hear it");
    assert!(failed["run"]["error"].as_str().unwrap().contains("not of this commit"), "{failed}");
    assert!(request(&srv, &runner).await.is_none(), "the run given up was canceled");

    // who cannot read the code sees none of it
    let other = srv.user("mallory", false).await;
    assert_eq!(other.get(&base).await.0, 404);

    // turned off: the maps go
    told(&mut events, p);
    owner.ok_put(&settings, json!({ "enabled": false })).await;
    assert_eq!(told(&mut events, p), 1, "turned off: its pages hear it");
    assert_eq!(owner.ok_get(&base).await, json!({ "enabled": false, "map": null, "run": null }));
    assert!(maps_kept(&srv).await.is_empty());
    assert_eq!(srv.audit_events("smart_view_enabled").await.len(), 1);
    assert_eq!(srv.audit_events("smart_view_disabled").await.len(), 1);

    // the administrator turns it off on the instance: no project turns it on
    admin.ok_put("/api/v1/admin/smart_view", json!({ "enabled": false, "image": "", "tags": [], "timeout_secs": 600 })).await;
    assert_eq!(owner.ok_get(&settings).await, json!({ "available": false, "enabled": false }));
    assert_eq!(owner.put(&settings, json!({ "enabled": true })).await.0, 409);
}

/// The Smart View and merge requests: the blocks one changes and who could review it, from the
/// default branch's map then from its own head's; once merged, its map goes and its reviewer is
/// among the people to ask.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn merge_requests_get_their_own_map(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.ci.long_poll_secs = 1).await;
    let owner = srv.user("olivia", false).await;
    let dev = srv.user("dave", false).await;
    let (org, _sub, p) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    let admin = srv.user("root", true).await;
    let runner = admin.ok_post("/api/v1/admin/runners", json!({ "description": "shared" })).await["token"].as_str().unwrap().to_string();
    let work = srv.work_dir("map-mr");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    for (path, text) in [
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
        ("crates/api/Cargo.toml", "[package]\nname = \"api\"\n\n[dependencies]\ncore = { path = \"../core\" }\n"),
        ("crates/api/src/main.rs", "fn main() {}\n"),
        ("crates/core/Cargo.toml", "[package]\nname = \"core\"\n"),
        ("crates/core/src/lib.rs", "\n"),
        ("README.md", "# Demo\n"),
    ] {
        std::fs::create_dir_all(work.join(path).parent().unwrap()).unwrap();
        std::fs::write(work.join(path), text).unwrap();
    }
    must(git(&work, &["add", "."]).await);
    // Olivia made it, under her verified address
    must(
        git_env(&work, &["commit", "-q", "-m", "first"], &[("GIT_AUTHOR_NAME", "Olivia"), ("GIT_AUTHOR_EMAIL", "olivia@example.com")])
            .await,
    );
    let url = srv.http_url("olivia", "acme/platform/api");
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    owner.ok_put(&format!("/api/v1/projects/{p}/smart_view"), json!({ "enabled": true })).await;
    run_map_job(&srv, &runner, &work).await;
    let map = format!("/api/v1/projects/{p}/repository/map");
    let main_head = owner.ok_get(&map).await["map"]["commit"].as_str().unwrap().to_string();

    // Dave changes the API: until its head is mapped, the blocks it touches are the default
    // branch's, with who knows them to review it, not him
    must(git(&work, &["checkout", "-q", "-b", "feature/hello"]).await);
    std::fs::write(work.join("crates/api/src/main.rs"), "fn main() { println!(\"hello\"); }\n").unwrap();
    must(
        git_env(&work, &["commit", "-q", "-am", "say hello"], &[("GIT_AUTHOR_NAME", "Dave"), ("GIT_AUTHOR_EMAIL", "dave@example.com")])
            .await,
    );
    must(git(&work, &["push", "-q", &srv.http_url("dave", "acme/platform/api"), "feature/hello"]).await);
    dev.ok_post(&format!("/api/v1/projects/{p}/merge_requests"), json!({ "source_branch": "feature/hello", "title": "Say hello" })).await;
    wait_jobs(&srv.state).await;
    let mr_head = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let mr = format!("/api/v1/projects/{p}/merge_requests/1");
    let touched = dev.ok_get(&format!("{mr}/blocks")).await;
    assert_eq!(touched["commit"], main_head.as_str());
    let blocks: Vec<(&str, i64)> =
        touched["blocks"].as_array().unwrap().iter().map(|t| (t["block"]["id"].as_str().unwrap(), t["files"].as_i64().unwrap())).collect();
    assert_eq!(blocks, [("api", 1)], "{touched}");
    assert_eq!(touched["unassigned"], 0);
    let suggested: Vec<&str> = touched["suggested_reviewers"].as_array().unwrap().iter().map(|u| u["username"].as_str().unwrap()).collect();
    assert_eq!(suggested, ["olivia"]);
    assert_eq!(srv.user("mallory", false).await.get(&format!("{mr}/blocks")).await.0, 404);
    // the merge request's page of the Smart View: the default branch's map, its own on the way
    let of_mr = owner.ok_get(&format!("{map}?merge_request=1")).await;
    assert_eq!((&of_mr["map"]["commit"], &of_mr["run"]["commit"]), (&json!(main_head), &json!(mr_head)), "{of_mr}");

    // its head is mapped, once (its opening and its push both ask): its own map now
    let job = run_map_job(&srv, &runner, &work).await;
    assert_eq!(var(&job, "CI_COMMIT_SHA").as_deref(), Some(mr_head.as_str()));
    assert!(request(&srv, &runner).await.is_none());
    assert_eq!(dev.ok_get(&format!("{mr}/blocks")).await["commit"], mr_head.as_str());
    let of_mr = owner.ok_get(&format!("{map}?merge_request=1")).await;
    assert_eq!((&of_mr["map"]["commit"], &of_mr["map"]["ref"]), (&json!(mr_head), &json!("feature/hello")));
    assert!(of_mr["run"].is_null());
    assert_eq!(owner.ok_get(&map).await["map"]["commit"], main_head.as_str(), "the default branch keeps its own");
    assert_eq!(maps_kept(&srv).await.len(), 2);

    // pushed further, then back to the commit already mapped: the run of the commit it left is
    // given up, and would not put its map over the head's
    let dave = [("GIT_AUTHOR_NAME", "Dave"), ("GIT_AUTHOR_EMAIL", "dave@example.com")];
    let dave_url = srv.http_url("dave", "acme/platform/api");
    std::fs::write(work.join("crates/api/src/main.rs"), "fn main() { println!(\"hello, world\"); }\n").unwrap();
    must(git_env(&work, &["commit", "-q", "-am", "say more"], &dave).await);
    must(git(&work, &["push", "-q", &dave_url, "feature/hello"]).await);
    wait_jobs(&srv.state).await;
    assert_eq!(owner.ok_get(&format!("{map}?merge_request=1")).await["run"]["state"], "pending");
    must(git(&work, &["reset", "-q", "--hard", &mr_head]).await);
    must(git(&work, &["push", "-q", "-f", &dave_url, "feature/hello"]).await);
    wait_jobs(&srv.state).await;
    let of_mr = owner.ok_get(&format!("{map}?merge_request=1")).await;
    assert_eq!(of_mr["map"]["commit"], mr_head.as_str());
    assert!(of_mr["run"].is_null(), "{of_mr}");
    assert!(request(&srv, &runner).await.is_none(), "the run of the commit it left was canceled");

    // a job that fails says so at once; a file assay leaves out of every block (a fixture) is
    // in none, whatever folder holds it
    std::fs::create_dir_all(work.join("crates/api/tests/fixtures")).unwrap();
    std::fs::write(work.join("crates/api/tests/fixtures/sample.txt"), "x\n").unwrap();
    must(git(&work, &["add", "."]).await);
    must(git_env(&work, &["commit", "-q", "-m", "a fixture"], &dave).await);
    must(git(&work, &["push", "-q", &dave_url, "feature/hello"]).await);
    wait_jobs(&srv.state).await;
    let job = request(&srv, &runner).await.expect("the new head's job waits");
    report_and_finish(&srv, &job, None, "failed").await;
    let of_mr = owner.ok_get(&format!("{map}?merge_request=1")).await;
    assert_eq!((&of_mr["map"]["commit"], &of_mr["run"]["state"]), (&json!(mr_head), &json!("failed")), "{of_mr}");
    assert!(of_mr["run"]["error"].as_str().unwrap().contains("failed"), "{of_mr}");
    let touched = dev.ok_get(&format!("{mr}/blocks")).await;
    let blocks: Vec<(&str, i64)> =
        touched["blocks"].as_array().unwrap().iter().map(|t| (t["block"]["id"].as_str().unwrap(), t["files"].as_i64().unwrap())).collect();
    assert_eq!((blocks, &touched["unassigned"]), (vec![("api", 1)], &json!(1)), "{touched}");
    assert!(owner.ok_get(&format!("{map}/block?path=crates/api/tests/fixtures/sample.txt")).await["block"].is_null());

    // Olivia approves it and merges it: its map goes, the default branch's new head is mapped,
    // and she has reviewed the API
    owner.ok_post(&format!("{mr}/approve"), json!({})).await;
    let st = owner.ok_get(&format!("{mr}/merge_status")).await;
    owner.ok_post(&format!("{mr}/merge"), json!({ "method": "merge", "sha": st["head_sha"] })).await;
    wait_jobs(&srv.state).await;
    forgust_server::services::smart_view::sweep(&srv.state).await.unwrap();
    assert!(maps_kept(&srv).await.iter().all(|(mr, ..)| mr.is_none()), "a merged merge request's map is not kept");
    must(git(&work, &["checkout", "-q", "main"]).await);
    must(git(&work, &["pull", "-q", "--ff-only", &url, "main"]).await);
    run_map_job(&srv, &runner, &work).await;
    let after = owner.ok_get(&map).await["map"].clone();
    let of = |id: &str| after["blocks"].as_array().unwrap().iter().find(|b| b["id"] == id).unwrap();
    let reviewers: Vec<(&str, i64)> = of("api")["reviewers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["username"].as_str().unwrap(), r["reviews"].as_i64().unwrap()))
        .collect();
    assert_eq!(reviewers, [("olivia", 1)], "{after}");
    assert!(of("core")["reviewers"].as_array().unwrap().is_empty(), "the merge request did not change it");

    // Olivia opts out by her name: she is left out of who changed it and of who reviewed it
    std::fs::write(work.join("assay.toml"), "[people]\nexclude = [\"Olivia\"]\n").unwrap();
    must(git(&work, &["add", "assay.toml"]).await);
    must(git(&work, &["commit", "-q", "-m", "leave Olivia out"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    run_map_job(&srv, &runner, &work).await;
    let out = owner.ok_get(&map).await["map"].clone();
    assert_eq!(out["config_file"], true);
    let api = out["blocks"].as_array().unwrap().iter().find(|b| b["id"] == "api").unwrap();
    assert!(api["reviewers"].as_array().unwrap().is_empty(), "{api}");
    assert!(api["people"].as_array().unwrap().iter().all(|x| x["name"] != "Olivia"), "{api}");

    // a huge `days` in assay.toml is a number like another: nothing breaks
    std::fs::write(work.join("assay.toml"), "[people]\ndays = 4000000000\n").unwrap();
    must(git(&work, &["commit", "-q", "-am", "all of history"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    run_map_job(&srv, &runner, &work).await;
    assert_eq!(owner.ok_get(&map).await["map"]["days"], 4_000_000_000u64);
}

fn titles(history: &Value) -> Vec<&str> {
    history["chapters"].as_array().unwrap().iter().map(|c| c["title"].as_str().unwrap()).collect()
}

/// The default branch's history: the first job reads all of it, the next ones what came after the
/// last commit read. Each commit that changed the map is told with its author's account and the
/// merge request merged as it; a merge request's own map job reads none; a revert and what it
/// undid are left out; turned off, the history goes.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_default_branch_keeps_its_history(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.ci.long_poll_secs = 1).await;
    let owner = srv.user("olivia", false).await;
    let dev = srv.user("dave", false).await;
    let (org, _sub, p) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    let admin = srv.user("root", true).await;
    let runner = admin.ok_post("/api/v1/admin/runners", json!({ "description": "shared" })).await["token"].as_str().unwrap().to_string();
    let work = srv.work_dir("map-history");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    for (path, text) in [
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
        ("crates/api/Cargo.toml", "[package]\nname = \"api\"\n\n[dependencies]\ncore = { path = \"../core\" }\n"),
        ("crates/api/src/main.rs", "fn main() {}\n"),
        ("crates/core/Cargo.toml", "[package]\nname = \"core\"\n"),
        ("crates/core/src/lib.rs", "\n"),
    ] {
        std::fs::create_dir_all(work.join(path).parent().unwrap()).unwrap();
        std::fs::write(work.join(path), text).unwrap();
    }
    must(git(&work, &["add", "."]).await);
    let olivia = [("GIT_AUTHOR_NAME", "Olivia"), ("GIT_AUTHOR_EMAIL", "olivia@example.com")];
    must(git_env(&work, &["commit", "-q", "-m", "an api on a core"], &olivia).await);
    let url = srv.http_url("olivia", "acme/platform/api");
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let first = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let history = format!("/api/v1/projects/{p}/repository/map/history");
    assert_eq!(owner.ok_get(&history).await, json!({ "head": null, "start": null, "chapters": [] }), "off: none");

    // the first job reads the whole history
    let settings = format!("/api/v1/projects/{p}/smart_view");
    owner.ok_put(&settings, json!({ "enabled": true })).await;
    let job = request(&srv, &runner).await.expect("a map job waits");
    assert!(job.to_string().contains("--history"), "{job}");
    assert_eq!(var(&job, "FORGUST_SMART_VIEW_SINCE"), None, "nothing read yet");
    let report = assay_report(&job, &work).await;
    report_and_finish(&srv, &job, Some(report), "success").await;
    let h = owner.ok_get(&history).await;
    assert_eq!((&h["head"], &h["start"]), (&json!(first), &Value::Null), "from the first commit: {h}");
    assert_eq!(titles(&h), ["an api on a core"]);
    let c = &h["chapters"][0];
    assert_eq!((&c["commit"], &c["merge_commit"], &c["merge_request"]), (&json!(first), &Value::Null, &Value::Null));
    assert_eq!(c["author"], json!({ "name": "Olivia", "username": "olivia" }));
    let added: Vec<&str> = c["changes"]["blocks_added"].as_array().unwrap().iter().map(|b| b["id"].as_str().unwrap()).collect();
    assert_eq!(added, ["api", "core"]);
    assert_eq!(
        c["changes"]["links_added"][0],
        json!({ "from": "api", "to": "core", "kind": "uses", "inferred": false, "via": "crates/api/Cargo.toml" })
    );
    assert_eq!(srv.user("mallory", false).await.get(&history).await.0, 404, "who cannot read the code sees none of it");

    // Dave adds a worker in a merge request: its own map reads no history
    must(git(&work, &["checkout", "-q", "-b", "feature/worker"]).await);
    std::fs::create_dir_all(work.join("crates/worker/src")).unwrap();
    std::fs::write(
        work.join("crates/worker/Cargo.toml"),
        "[package]\nname = \"worker\"\n\n[dependencies]\ncore = { path = \"../core\" }\n",
    )
    .unwrap();
    std::fs::write(work.join("crates/worker/src/main.rs"), "fn main() {}\n").unwrap();
    must(git(&work, &["add", "."]).await);
    must(
        git_env(&work, &["commit", "-q", "-m", "a worker"], &[("GIT_AUTHOR_NAME", "Dave"), ("GIT_AUTHOR_EMAIL", "dave@example.com")]).await,
    );
    let worker = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    must(git(&work, &["push", "-q", &srv.http_url("dave", "acme/platform/api"), "feature/worker"]).await);
    dev.ok_post(
        &format!("/api/v1/projects/{p}/merge_requests"),
        json!({ "source_branch": "feature/worker", "title": "Add a worker", "description": "Runs the slow jobs off the request path.\n\nMore below." }),
    )
    .await;
    wait_jobs(&srv.state).await;
    let job = request(&srv, &runner).await.expect("the merge request's map job waits");
    assert!(!job.to_string().contains("--history"), "{job}");
    let report = assay_report(&job, &work).await;
    report_and_finish(&srv, &job, Some(report), "success").await;
    assert_eq!(titles(&owner.ok_get(&history).await), ["an api on a core"]);

    // Olivia merges it: the next job reads on from the last commit read, and the worker's commit
    // is told with the merge request merged as its merge
    let mr = format!("/api/v1/projects/{p}/merge_requests/1");
    owner.ok_post(&format!("{mr}/notes"), json!({ "body": "Looks good" })).await;
    let st = owner.ok_get(&format!("{mr}/merge_status")).await;
    owner.ok_post(&format!("{mr}/merge"), json!({ "method": "merge", "sha": st["head_sha"] })).await;
    wait_jobs(&srv.state).await;
    must(git(&work, &["checkout", "-q", "main"]).await);
    must(git(&work, &["pull", "-q", "--ff-only", &url, "main"]).await);
    let merge = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let job = request(&srv, &runner).await.expect("the default branch's new head waits");
    assert_eq!(var(&job, "FORGUST_SMART_VIEW_SINCE").as_deref(), Some(first.as_str()));
    let report = assay_report(&job, &work).await;
    report_and_finish(&srv, &job, Some(report), "success").await;
    let h = owner.ok_get(&history).await;
    assert_eq!(h["head"], merge.as_str());
    assert_eq!(titles(&h), ["an api on a core", "a worker"]);
    let c = &h["chapters"][1];
    assert_eq!((&c["commit"], &c["merge_commit"]), (&json!(worker), &json!(merge)));
    assert_eq!(
        c["merge_request"],
        json!({ "iid": 1, "title": "Add a worker", "description": "Runs the slow jobs off the request path.", "comments": 1 })
    );
    assert_eq!(c["author"], json!({ "name": "Dave", "username": "dave" }));
    assert_eq!(c["changes"]["links_added"][0]["from"], "worker");
    // merged, its own map gone: what it changed to the map, as the history tells it
    forgust_server::services::smart_view::sweep(&srv.state).await.unwrap();
    let changes = owner.ok_get(&format!("{mr}/blocks")).await["changes"].clone();
    let added: Vec<&str> = changes["blocks_added"].as_array().unwrap().iter().map(|b| b["id"].as_str().unwrap()).collect();
    assert_eq!(added, ["worker"], "{changes}");
    assert_eq!((&changes["links_added"][0]["from"], &changes["links_added"][0]["to"]), (&json!("worker"), &json!("core")));

    // reverted: the revert and what it undid tell nothing
    must(git(&work, &["revert", "--no-edit", "-m", "1", &merge]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    run_map_job(&srv, &runner, &work).await;
    let h = owner.ok_get(&history).await;
    assert_eq!(titles(&h), ["an api on a core"], "{h}");

    // turned off: it goes
    owner.ok_put(&settings, json!({ "enabled": false })).await;
    assert_eq!(owner.ok_get(&history).await["chapters"], json!([]));
    let left: (i64,) = sqlx::query_as("SELECT count(*) FROM smart_view_chapters").fetch_one(&srv.state.db).await.unwrap();
    assert_eq!(left.0, 0);
}

/// What the CI says of each block, by the files the reports name: the coverage a pipeline's
/// reports give its files (of the map's commit, else of its branch's newest pipeline with some; a
/// line two jobs report counts once), and, for Developers and above, the default branch's open
/// findings in them.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn each_block_has_its_coverage_and_its_findings(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.ci.long_poll_secs = 1).await;
    let owner = srv.user("olivia", false).await;
    let dev = srv.user("dave", false).await;
    let rep = srv.user("rita", false).await;
    let (_org, _sub, p) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/projects/{p}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    owner.ok_post(&format!("/api/v1/projects/{p}/members"), json!({ "username": "rita", "access_level": "reporter" })).await;
    let work = srv.work_dir("ci-layer");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    for (path, text) in [
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
        ("crates/api/Cargo.toml", "[package]\nname = \"api\"\n\n[dependencies]\ncore = { path = \"../core\" }\n"),
        ("crates/api/src/main.rs", "fn main() {\n    let a = 1;\n    run(a);\n}\n"),
        ("crates/core/Cargo.toml", "[package]\nname = \"core\"\n"),
        ("crates/core/src/lib.rs", "pub fn run(_: i32) {}\n"),
        ("crates/core/src/util.rs", "pub fn two() -> i32 {\n    2\n}\n"),
        ("scripts/gen.py", "import yaml\n"),
        (
            ".gitlab-ci.yml",
            "test:\n  script: [make test]\n  artifacts:\n    reports:\n      coverage_report:\n        coverage_format: cobertura\n        path: coverage.xml\n      sast: gl-sast-report.json\n\
             slow-test:\n  script: [make slow-test]\n  artifacts:\n    reports:\n      coverage_report:\n        coverage_format: cobertura\n        path: coverage.xml\n",
        ),
    ] {
        std::fs::create_dir_all(work.join(path).parent().unwrap()).unwrap();
        std::fs::write(work.join(path), text).unwrap();
    }
    must(git(&work, &["add", "."]).await);
    must(git(&work, &["commit", "-q", "-m", "first"]).await);
    let url = srv.http_url("olivia", "acme/platform/api");
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let head = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let base = format!("/api/v1/projects/{p}/repository/map/ci");
    assert_eq!(
        owner.ok_get(&base).await,
        json!({ "commit": "", "coverage": null, "tests": null, "findings": null }),
        "no map: nothing to tell"
    );

    // the tests: api's file, core's two, and a script in no block; the scan: two findings in api,
    // one in the script; the slow tests: two lines of api's file the first job reported too, one of
    // them run
    let runner =
        owner.ok_post(&format!("/api/v1/projects/{p}/runners"), json!({ "description": "r" })).await["token"].as_str().unwrap().to_string();
    let upload = async |job: &Value, kind: &str, data: Vec<u8>| {
        let form = reqwest::multipart::Form::new().part("file", reqwest::multipart::Part::bytes(data).file_name("report"));
        let r = reqwest::Client::new()
            .post(format!("{}/api/v4/jobs/{}/artifacts?artifact_format=raw&artifact_type={kind}", srv.base, job["id"]))
            .header("JOB-TOKEN", job["token"].as_str().unwrap())
            .multipart(form)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::CREATED, "{kind}");
    };
    let job = request(&srv, &runner).await.expect("the test job waits");
    let coverage = r#"<?xml version="1.0" ?><coverage><sources><source>/builds/acme/platform/api</source></sources><packages><package name="."><classes>
<class name="main" filename="crates/api/src/main.rs"><lines><line number="1" hits="3"/><line number="2" hits="0"/><line number="3" hits="1"/><line number="4" hits="0"/></lines></class>
<class name="lib" filename="crates/core/src/lib.rs"><lines><line number="1" hits="1"/></lines></class>
<class name="util" filename="crates/core/src/util.rs"><lines><line number="2" hits="0"/></lines></class>
<class name="gen" filename="scripts/gen.py"><lines><line number="1" hits="0"/></lines></class>
</classes></package></packages></coverage>"#;
    let finding = |name: &str, severity: &str, file: &str, line: u32| {
        json!({
            "id": name, "category": "sast", "name": name, "description": name, "severity": severity,
            "scanner": { "id": "semgrep", "name": "Semgrep" },
            "location": { "file": file, "start_line": line, "end_line": line },
            "identifiers": [{ "type": "semgrep_id", "name": name, "value": name }]
        })
    };
    let semgrep = json!({ "id": "semgrep", "name": "Semgrep", "version": "1.86.0", "vendor": { "name": "GitLab" } });
    let sast = json!({
        "version": "15.1.4",
        "scan": { "analyzer": semgrep, "scanner": semgrep, "type": "sast", "start_time": "2026-11-10T10:00:00", "end_time": "2026-11-10T10:00:30", "status": "success" },
        "vulnerabilities": [
            finding("Weak random", "Low", "crates/api/src/main.rs", 2),
            finding("Command injection", "Critical", "crates/api/src/main.rs", 3),
            finding("Unsafe YAML load", "Medium", "scripts/gen.py", 1),
        ]
    });
    // and an image's scan: its paths are the image's, whatever they look like (here one of api's,
    // the repository's files copied in it)
    let trivy = json!({
        "version": "2.1.0",
        "runs": [{
            "tool": { "driver": { "name": "Trivy", "rules": [{ "id": "CVE-2026-0001", "name": "OpenSSL", "properties": { "security-severity": "7.5" } }] } },
            "results": [{
                "ruleId": "CVE-2026-0001", "level": "error", "message": { "text": "openssl 3.0.1" },
                "locations": [{ "physicalLocation": { "artifactLocation": { "uri": "crates/api/Cargo.toml" } } }]
            }]
        }]
    });
    upload(&job, "coverage_report", coverage.as_bytes().to_vec()).await;
    upload(&job, "sast", serde_json::to_vec(&sast).unwrap()).await;
    upload(&job, "container_scanning", serde_json::to_vec(&trivy).unwrap()).await;
    report_and_finish(&srv, &job, None, "success").await;
    let slow = request(&srv, &runner).await.expect("the slow tests wait");
    let more = r#"<?xml version="1.0" ?><coverage><sources><source>/builds/acme/platform/api</source></sources><packages><package name="."><classes>
<class name="main" filename="crates/api/src/main.rs"><lines><line number="2" hits="5"/><line number="4" hits="0"/></lines></class>
</classes></package></packages></coverage>"#;
    upload(&slow, "coverage_report", more.as_bytes().to_vec()).await;
    report_and_finish(&srv, &slow, None, "success").await;

    // then the Smart View maps the commit
    let admin = srv.user("root", true).await;
    let maps =
        admin.ok_post("/api/v1/admin/runners", json!({ "description": "maps", "tags": ["maps"], "run_untagged": false })).await["token"]
            .as_str()
            .unwrap()
            .to_string();
    admin.ok_put("/api/v1/admin/smart_view", json!({ "enabled": true, "image": "", "tags": ["maps"], "timeout_secs": 300 })).await;
    owner.ok_put(&format!("/api/v1/projects/{p}/smart_view"), json!({ "enabled": true })).await;
    run_map_job(&srv, &maps, &work).await;

    let ci = dev.ok_get(&base).await;
    assert_eq!(ci["commit"], head.as_str());
    // api's lines 2 and 4 in both reports, counted once: line 2 run by the slow tests, 4 by none
    let first = |block: &str, files: usize, lines: i64, covered: i64| json!({ "block": block, "pipeline_iid": 1, "commit": head, "files": files, "lines": lines, "covered": covered });
    assert_eq!(ci["coverage"]["blocks"], json!([first("api", 1, 4, 3), first("core", 2, 2, 1)]), "{ci}");
    assert_eq!(ci["coverage"]["elsewhere"], json!({ "pipeline_iid": 1, "files": 1 }), "the script is in no block");
    let api = &ci["findings"]["blocks"];
    assert_eq!(api.as_array().unwrap().len(), 1, "{ci}");
    assert_eq!(api[0]["block"], "api");
    assert_eq!(api[0]["severities"], json!([{ "severity": "critical", "count": 1 }, { "severity": "low", "count": 1 }]));
    let named: Vec<(&str, &str, &str)> = api[0]["first"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (f["severity"].as_str().unwrap(), f["title"].as_str().unwrap(), f["file"].as_str().unwrap()))
        .collect();
    assert_eq!(named, [("critical", "Command injection", "crates/api/src/main.rs"), ("low", "Weak random", "crates/api/src/main.rs")]);
    assert_eq!(ci["findings"]["elsewhere"], 2, "the script's finding and the image's are in no block");
    // what the Security page says of the same finding
    let id = api[0]["first"][0]["id"].as_i64().unwrap();
    let detail = dev.ok_get(&format!("/api/v1/projects/{p}/security/findings/{id}")).await;
    assert_eq!((&detail["title"], &detail["state"]), (&json!("Command injection"), &json!("detected")), "{detail}");

    // a Reporter sees the coverage, not the findings
    let seen = rep.ok_get(&base).await;
    assert_eq!(seen["coverage"], ci["coverage"]);
    assert!(seen["findings"].is_null(), "{seen}");
    // a finding dismissed is no longer open
    let low = api[0]["first"][1]["id"].as_i64().unwrap();
    dev.ok_post(&format!("/api/v1/projects/{p}/security/findings/{low}/dismiss"), json!({ "reason": "used_in_tests" })).await;
    let after = dev.ok_get(&base).await;
    assert_eq!(after["findings"]["blocks"][0]["severities"], json!([{ "severity": "critical", "count": 1 }]));
    assert_eq!(after["findings"]["blocks"][0]["first"].as_array().unwrap().len(), 1);

    // a new commit, its tests not run yet: each block's coverage is still the commit before's
    std::fs::write(work.join("crates/core/src/lib.rs"), "pub fn run(_: i32) {}\npub fn stop() {}\n").unwrap();
    must(git(&work, &["commit", "-q", "-am", "stop"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    run_map_job(&srv, &maps, &work).await;
    let second = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let later = dev.ok_get(&base).await;
    assert_eq!(later["commit"], second.as_str());
    assert_eq!(later["coverage"], ci["coverage"], "{later}");

    // then a job of its pipeline reports on core's changed file alone (as when only the tests of
    // what changed run): core is read from that pipeline, its file only; api keeps the first's
    let job = request(&srv, &runner).await.expect("a job of the new pipeline waits");
    let iid: i64 = var(&job, "CI_PIPELINE_IID").unwrap().parse().unwrap();
    assert_ne!(iid, 1);
    let core = r#"<?xml version="1.0" ?><coverage><sources><source>/builds/acme/platform/api</source></sources><packages><package name="."><classes>
<class name="lib" filename="crates/core/src/lib.rs"><lines><line number="1" hits="1"/><line number="2" hits="0"/></lines></class>
</classes></package></packages></coverage>"#;
    upload(&job, "coverage_report", core.as_bytes().to_vec()).await;
    report_and_finish(&srv, &job, None, "success").await;
    let now = dev.ok_get(&base).await;
    assert_eq!(
        now["coverage"]["blocks"],
        json!([first("api", 1, 4, 3), { "block": "core", "pipeline_iid": iid, "commit": second, "files": 1, "lines": 2, "covered": 1 }]),
        "{now}"
    );
    assert_eq!(now["coverage"]["elsewhere"], ci["coverage"]["elsewhere"], "the script, from the first pipeline still");

    // that pipeline still runs its other job; then a commit without a pipeline of its own (its CI
    // configuration gone) is mapped, and the next one runs its tests before its map: the map's
    // coverage is from a pipeline before it that went through, never from a later commit's
    let _running = request(&srv, &runner).await.expect("the second pipeline's other job");
    std::fs::rename(work.join(".gitlab-ci.yml"), work.join("ci.off")).unwrap();
    must(git(&work, &["add", "-A"]).await);
    must(git(&work, &["commit", "-q", "-m", "no ci"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    run_map_job(&srv, &maps, &work).await;
    let third = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    std::fs::rename(work.join("ci.off"), work.join(".gitlab-ci.yml")).unwrap();
    must(git(&work, &["add", "-A"]).await);
    must(git(&work, &["commit", "-q", "-m", "ci again"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let job = request(&srv, &runner).await.expect("a job of the last commit's pipeline");
    let all = r#"<?xml version="1.0" ?><coverage><sources><source>/builds/acme/platform/api</source></sources><packages><package name="."><classes>
<class name="main" filename="crates/api/src/main.rs"><lines><line number="1" hits="1"/><line number="2" hits="1"/><line number="3" hits="1"/><line number="4" hits="1"/></lines></class>
</classes></package></packages></coverage>"#;
    upload(&job, "coverage_report", all.as_bytes().to_vec()).await;
    report_and_finish(&srv, &job, None, "success").await;
    let unpiped = dev.ok_get(&base).await;
    assert_eq!(unpiped["commit"], third.as_str());
    assert_eq!(unpiped["coverage"], ci["coverage"], "the first pipeline's, the second running still: {unpiped}");

    // who cannot read the code sees none of it
    let other = srv.user("mallory", false).await;
    assert_eq!(other.get(&base).await.0, 404);
}

/// What the test reports say of each block: a test is in the block of the file it is written in,
/// read from what its report writes (a crate's binary for cargo-nextest, a Go package by its
/// go.mod, a path; the folder the job writes its report in tells apart two files of one name),
/// each block from the newest pipeline with tests in its files, its first failures named; the
/// newest pipeline's others are in no block.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn each_block_has_its_tests(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.ci.long_poll_secs = 1).await;
    let owner = srv.user("olivia", false).await;
    let rep = srv.user("rita", false).await;
    let (_org, _sub, p) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/projects/{p}/members"), json!({ "username": "rita", "access_level": "reporter" })).await;
    let work = srv.work_dir("block-tests");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    for (path, text) in [
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
        ("crates/api/Cargo.toml", "[package]\nname = \"api\"\n"),
        ("crates/api/src/main.rs", "fn main() {}\n"),
        ("crates/core/Cargo.toml", "[package]\nname = \"core\"\n"),
        ("crates/core/src/lib.rs", "pub fn run() {}\n"),
        ("services/worker/go.mod", "module gitlab.com/acme/worker\n\ngo 1.23\n"),
        ("services/worker/orders/retry.go", "package orders\n"),
        ("services/worker/orders/retry_test.go", "package orders\n"),
        ("web/package.json", "{\"name\": \"web\", \"scripts\": {\"test\": \"vitest\"}}\n"),
        ("web/src/cart.test.ts", "test('adds', () => {})\n"),
        // a file of the same name in no block, and a script's tests
        ("admin/src/cart.test.ts", "test('adds', () => {})\n"),
        ("scripts/test_gen.py", "def test_gen(): pass\n"),
        (
            ".gitlab-ci.yml",
            "test:\n  script: [cargo nextest run]\n  artifacts:\n    reports:\n      junit: target/nextest/ci/junit.xml\n\
             worker-test:\n  script: [gotestsum]\n  artifacts:\n    reports:\n      junit: services/worker/report.xml\n\
             web-test:\n  script: [npx vitest]\n  artifacts:\n    reports:\n      junit: web/reports/junit.xml\n",
        ),
    ] {
        std::fs::create_dir_all(work.join(path).parent().unwrap()).unwrap();
        std::fs::write(work.join(path), text).unwrap();
    }
    must(git(&work, &["add", "."]).await);
    must(git(&work, &["commit", "-q", "-m", "first"]).await);
    let url = srv.http_url("olivia", "acme/platform/api");
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let head = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let base = format!("/api/v1/projects/{p}/repository/map/ci");

    let runner =
        owner.ok_post(&format!("/api/v1/projects/{p}/runners"), json!({ "description": "r" })).await["token"].as_str().unwrap().to_string();
    let upload = async |job: &Value, data: &str| {
        let form =
            reqwest::multipart::Form::new().part("file", reqwest::multipart::Part::bytes(data.as_bytes().to_vec()).file_name("junit.xml"));
        let r = reqwest::Client::new()
            .post(format!("{}/api/v4/jobs/{}/artifacts?artifact_format=raw&artifact_type=junit", srv.base, job["id"]))
            .header("JOB-TOKEN", job["token"].as_str().unwrap())
            .multipart(form)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::CREATED);
    };
    // cargo-nextest (with a pytest report beside it), gotestsum, vitest: one test of the last
    // names no file (a title, as jest writes by default)
    let nextest = r#"<?xml version="1.0" encoding="UTF-8"?><testsuites name="nextest-run" tests="3" failures="1" errors="0">
<testsuite name="api::bin/api" tests="2" failures="1"><testcase name="tests::starts" classname="api::bin/api"/>
<testcase name="tests::serves" classname="api::bin/api"><failure message="assertion failed">left: 1, right: 2</failure></testcase></testsuite>
<testsuite name="core" tests="1"><testcase name="run::works" classname="core"/></testsuite></testsuites>
<?xml version="1.0"?><testsuites name="pytest tests"><testsuite name="pytest"><testcase classname="scripts.test_gen" name="test_gen"/></testsuite></testsuites>"#;
    let gotestsum = r#"<?xml version="1.0" encoding="UTF-8"?><testsuites><testsuite name="gitlab.com/acme/worker/orders" tests="2" failures="1">
<testcase classname="gitlab.com/acme/worker/orders" name="TestRetry"/>
<testcase classname="gitlab.com/acme/worker/orders" name="TestRetryBackoff"><failure message="Failed">backoff 2s, want 4s</failure></testcase></testsuite></testsuites>"#;
    let vitest = r#"<?xml version="1.0" encoding="UTF-8"?><testsuites name="vitest tests"><testsuite name="src/cart.test.ts">
<testcase classname="src/cart.test.ts" name="cart &gt; adds"/><testcase classname="src/cart.test.ts" name="cart &gt; later"><skipped/></testcase></testsuite>
<testsuite name="totals"><testcase classname="totals sums" name="sums"/></testsuite></testsuites>"#;
    for _ in 0..3 {
        let job = request(&srv, &runner).await.expect("a test job waits");
        let report = match job["job_info"]["name"].as_str().unwrap() {
            "test" => nextest,
            "worker-test" => gotestsum,
            _ => vitest,
        };
        upload(&job, report).await;
        report_and_finish(&srv, &job, None, "failed").await;
    }
    // the Smart View maps the commit
    let admin = srv.user("root", true).await;
    let maps =
        admin.ok_post("/api/v1/admin/runners", json!({ "description": "maps", "tags": ["maps"], "run_untagged": false })).await["token"]
            .as_str()
            .unwrap()
            .to_string();
    admin.ok_put("/api/v1/admin/smart_view", json!({ "enabled": true, "image": "", "tags": ["maps"], "timeout_secs": 300 })).await;
    owner.ok_put(&format!("/api/v1/projects/{p}/smart_view"), json!({ "enabled": true })).await;
    run_map_job(&srv, &maps, &work).await;

    let ci = rep.ok_get(&base).await;
    assert_eq!(ci["commit"], head.as_str());
    let block = |iid: i64, commit: &str, b: &str, (total, failed, skipped): (i64, i64, i64), failures: Value| json!({ "block": b, "pipeline_iid": iid, "commit": commit, "total": total, "failed": failed, "skipped": skipped, "jobs": 1, "failures": failures });
    let failure = |job: &str, classname: &str, name: &str, message: &str, output: &str, path: &str| json!({ "job": job, "classname": classname, "name": name, "status": "failed", "message": message, "output": output, "path": path });
    let api = block(
        1,
        &head,
        "api",
        (2, 1, 0),
        json!([failure("test", "api::bin/api", "tests::serves", "assertion failed", "left: 1, right: 2", "crates/api")]),
    );
    let core = block(1, &head, "core", (1, 0, 0), json!([]));
    let worker = block(
        1,
        &head,
        "worker",
        (2, 1, 0),
        json!([failure(
            "worker-test",
            "gitlab.com/acme/worker/orders",
            "TestRetryBackoff",
            "Failed",
            "backoff 2s, want 4s",
            "services/worker/orders"
        )]),
    );
    let web = block(1, &head, "web", (2, 0, 1), json!([]));
    let mut blocks = ci["tests"]["blocks"].as_array().unwrap().clone();
    blocks.sort_by_key(|b| b["block"].as_str().unwrap().to_string());
    assert_eq!(blocks, [api.clone(), core.clone(), web.clone(), worker.clone()], "{ci}");
    // the script's test, in no block, and the title naming no file
    assert_eq!(ci["tests"]["elsewhere"], json!({ "pipeline_iid": 1, "tests": 2 }), "{ci}");

    // a new commit whose pipeline runs only the web tests: web is read from it, the others keep
    // the first pipeline's; the newest pipeline has none in no block
    std::fs::write(work.join("web/src/cart.test.ts"), "test('adds', () => {})\ntest('removes', () => {})\n").unwrap();
    must(git(&work, &["commit", "-q", "-am", "removes"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    run_map_job(&srv, &maps, &work).await;
    let second = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let job = loop {
        let job = request(&srv, &runner).await.expect("a job of the new pipeline waits");
        if job["job_info"]["name"] == "web-test" {
            break job;
        }
        report_and_finish(&srv, &job, None, "success").await;
    };
    let iid: i64 = var(&job, "CI_PIPELINE_IID").unwrap().parse().unwrap();
    upload(&job, r#"<testsuites name="vitest tests"><testsuite name="src/cart.test.ts"><testcase classname="src/cart.test.ts" name="cart &gt; adds"/><testcase classname="src/cart.test.ts" name="cart &gt; removes"><failure message="expected 0">got 1</failure></testcase></testsuite></testsuites>"#).await;
    report_and_finish(&srv, &job, None, "failed").await;
    let now = rep.ok_get(&base).await;
    assert_eq!(now["commit"], second.as_str());
    let mut blocks = now["tests"]["blocks"].as_array().unwrap().clone();
    blocks.sort_by_key(|b| b["block"].as_str().unwrap().to_string());
    let web = block(
        iid,
        &second,
        "web",
        (2, 1, 0),
        json!([failure("web-test", "src/cart.test.ts", "cart > removes", "expected 0", "got 1", "web/src/cart.test.ts")]),
    );
    assert_eq!(blocks, [api, core, web, worker], "{now}");
    assert!(now["tests"]["elsewhere"].is_null(), "{now}");

    // a commit whose pipeline still runs (its web tests reported), then one without a pipeline of
    // its own (its CI configuration gone) is mapped, and the next one goes through before its map:
    // the map's tests are from the pipelines before it that went through, never a later commit's
    let adds = r#"<testsuites name="vitest tests"><testsuite name="src/cart.test.ts"><testcase classname="src/cart.test.ts" name="cart &gt; adds"><failure message="expected 1">got 0</failure></testcase></testsuite></testsuites>"#;
    std::fs::write(work.join("web/src/cart.test.ts"), "test('adds', () => {})\n").unwrap();
    must(git(&work, &["commit", "-q", "-am", "adds only"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    run_map_job(&srv, &maps, &work).await;
    let mut running = Vec::new();
    for _ in 0..3 {
        let job = request(&srv, &runner).await.expect("a job of the third pipeline");
        if job["job_info"]["name"] == "web-test" {
            upload(&job, adds).await;
            report_and_finish(&srv, &job, None, "failed").await;
        } else {
            running.push(job);
        }
    }
    std::fs::rename(work.join(".gitlab-ci.yml"), work.join("ci.off")).unwrap();
    must(git(&work, &["add", "-A"]).await);
    must(git(&work, &["commit", "-q", "-m", "no ci"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    run_map_job(&srv, &maps, &work).await;
    let unpiped = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    std::fs::rename(work.join("ci.off"), work.join(".gitlab-ci.yml")).unwrap();
    must(git(&work, &["add", "-A"]).await);
    must(git(&work, &["commit", "-q", "-m", "ci again"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    for _ in 0..3 {
        let job = request(&srv, &runner).await.expect("a job of the last commit's pipeline");
        if job["job_info"]["name"] == "web-test" {
            upload(&job, adds).await;
            report_and_finish(&srv, &job, None, "failed").await;
        } else {
            report_and_finish(&srv, &job, None, "success").await;
        }
    }
    let then = rep.ok_get(&base).await;
    assert_eq!(then["commit"], unpiped.as_str());
    assert_eq!(then["tests"], now["tests"], "the second pipeline's and the first's, the third running still: {then}");

    // who cannot read the code sees none of it
    let other = srv.user("mallory", false).await;
    assert_eq!(other.get(&base).await.0, 404);
}
