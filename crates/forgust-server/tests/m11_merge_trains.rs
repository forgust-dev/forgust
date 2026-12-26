//! Merge trains. Cars are tested on the merge of everything ahead of
//! them and merge in order; a failing car leaves and the train behind it is
//! rebuilt.

mod common;

use std::collections::BTreeMap;

use common::*;
use serde_json::json;

const REPO: &str = "acme/platform/api";
const CI: &str = "on: merge_request\njobs:\n  test: { image: alpine, steps: [{ run: make test }] }\n";

/// The project's runner, and the train jobs it was given before the test
/// asked for them (by merge request).
struct Runner {
    runner: ScriptedRunner,
    early: BTreeMap<i64, RunningJob>,
}

impl Runner {
    async fn start(srv: &TestServer, owner: &Client, project: i64) -> Runner {
        Runner { runner: project_runner_of(srv, owner, project, &[], true).await, early: BTreeMap::new() }
    }
}

/// Take jobs until the train job of MR `iid` comes; other jobs (the MRs' own
/// pipelines) pass, other cars' train jobs wait their turn.
async fn train_job(srv: &TestServer, r: &mut Runner, iid: i64) -> RunningJob {
    if let Some(job) = r.early.remove(&iid)
        && !job.canceled(srv).await
    {
        return job;
    }
    loop {
        let job = r.runner.next_where(srv, |j| j.value("CI_MERGE_REQUEST_EVENT_TYPE") == Some("merge_train")).await;
        let car: i64 = job.value("CI_MERGE_REQUEST_IID").unwrap().parse().unwrap();
        if car == iid {
            return job;
        }
        r.early.insert(car, job);
    }
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn merge_trains_merge_in_order_and_drop_failures(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let mut runner = Runner::start(&srv, &owner, project).await;
    let work = srv.work_dir("mt");
    push_ci(&srv, &work, REPO, CI, "sha1").await;
    let url = srv.http_url("olivia", REPO);
    let settings = |trains: bool| {
        json!({ "instance_runners_enabled": true, "only_merge_if_pipeline_succeeds": true, "job_token_scope_enabled": true, "auto_cancel_redundant": false,
                "merge_trains_enabled": trains })
    };
    let (s, body) = owner
        .put(&format!("/api/v1/projects/{project}/ci/settings"), json!({ "only_merge_if_pipeline_succeeds": false, "merge_trains_enabled": true, "instance_runners_enabled": true, "job_token_scope_enabled": true }))
        .await;
    assert_eq!(s, 400, "trains need pipelines to succeed: {body}");
    let (s, body) = owner.put(&format!("/api/v1/projects/{project}/ci/settings"), settings(true)).await;
    assert_eq!(s, 200, "{body}");

    // four MRs on four files
    for (i, b) in ["a", "b", "c", "d"].iter().enumerate() {
        must(git(&work, &["checkout", "-q", "-b", b, "main"]).await);
        commit_file(&work, &format!("{b}.txt"), &format!("{b}\n"), &format!("add {b}")).await;
        must(git(&work, &["push", "-q", &url, b]).await);
        wait_jobs(&srv.state).await;
        let mr = owner
            .ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": b, "title": format!("Add {b}") }))
            .await;
        assert_eq!(mr["iid"], i as i64 + 1);
    }
    wait_jobs(&srv.state).await;
    let mrp = |iid: i64| format!("/api/v1/projects/{project}/merge_requests/{iid}");

    // joining needs the right to merge into the target
    owner
        .ok_post(
            &format!("/api/v1/projects/{project}/protected_branches"),
            json!({ "name": "main", "push_access_level": "maintainer", "merge_access_level": "maintainer" }),
        )
        .await;
    let dev = srv.user("dave", false).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    assert_eq!(dev.post(&format!("{}/merge_train", mrp(1)), json!({})).await.0, 403);

    // 1 and 2 join (over the v1 and the v4 API)
    owner.ok_post(&format!("{}/merge_train", mrp(1)), json!({})).await;
    let token =
        owner.ok_post("/api/v1/user/tokens", json!({ "name": "v4", "scopes": ["api"] })).await["token"].as_str().unwrap().to_string();
    let v4 = Client::with_token(&srv.base, &token);
    let (s, train) = v4.post(&format!("/api/v4/projects/{project}/merge_trains/merge_requests/2"), json!({})).await;
    assert_eq!(s, 201, "{train}");
    assert_eq!(train.as_array().unwrap().len(), 2);
    assert_eq!(train[0]["merge_request"]["iid"], 1);
    assert_eq!(owner.ok_get(&format!("{}/merge_status", mrp(2))).await["train_position"], 2);
    assert_eq!(owner.post(&format!("{}/merge_train", mrp(1)), json!({})).await.0, 409, "already on it");
    // the page offers to take it off to those who may
    for (who, may) in [(&owner, true), (&dev, false)] {
        assert_eq!(who.ok_get(&format!("{}/merge_status", mrp(2))).await["can_leave_train"], may);
    }

    // car 2 is built on car 1
    let cars = owner.ok_get(&format!("/api/v1/projects/{project}/merge_trains?target_branch=main")).await;
    assert_eq!(cars[1]["base_sha"], cars[0]["train_sha"]);
    let main_before = srv.state.storage.resolve(project, "refs/heads/main").await.unwrap().unwrap();
    assert_eq!(cars[0]["base_sha"], main_before);

    // car 2 passes first: it waits for car 1
    let j1 = train_job(&srv, &mut runner, 1).await;
    let j2 = train_job(&srv, &mut runner, 2).await;
    j2.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(owner.ok_get(&mrp(2)).await["state"], "opened");
    // car 1 passes: both merge, the target moves to exactly the tested commits
    j1.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(owner.ok_get(&mrp(1)).await["state"], "merged");
    assert_eq!(owner.ok_get(&mrp(2)).await["state"], "merged");
    let main_now = srv.state.storage.resolve(project, "refs/heads/main").await.unwrap().unwrap();
    assert_eq!(main_now, cars[1]["train_sha"].as_str().unwrap(), "main is car 2's tested commit");
    assert!(owner.ok_get(&format!("/api/v1/projects/{project}/merge_trains")).await.as_array().unwrap().is_empty());

    // 3 fails: it leaves, and 4 (behind it) is rebuilt on main and merges
    owner.ok_post(&format!("{}/merge_train", mrp(3)), json!({})).await;
    owner.ok_post(&format!("{}/merge_train", mrp(4)), json!({})).await;
    let before = owner.ok_get(&format!("/api/v1/projects/{project}/merge_trains")).await;
    let j3 = train_job(&srv, &mut runner, 3).await;
    j3.complete(&srv, &[], Outcome::Failed).await;
    assert_eq!(owner.ok_get(&mrp(3)).await["state"], "opened");
    let notes = owner.ok_get(&format!("{}/notes", mrp(3))).await;
    assert!(notes.as_array().unwrap().iter().any(|n| n["body"].as_str().unwrap_or("").contains("its pipeline failed")), "{notes}");
    let after = owner.ok_get(&format!("/api/v1/projects/{project}/merge_trains")).await;
    assert_eq!(after.as_array().unwrap().len(), 1);
    assert_eq!(after[0]["base_sha"], main_now.as_str(), "rebuilt on main");
    assert_ne!(after[0]["train_sha"], before[1]["train_sha"]);
    let j4 = train_job(&srv, &mut runner, 4).await;
    j4.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(owner.ok_get(&mrp(4)).await["state"], "merged");

    // the target moves outside the train while a car waits: the car is rebuilt
    // on it, and merging it keeps the pushed commit
    must(git(&work, &["fetch", "-q", &url, "main"]).await);
    must(git(&work, &["checkout", "-q", "-b", "e", "FETCH_HEAD"]).await);
    commit_file(&work, "e.txt", "e\n", "add e").await;
    must(git(&work, &["push", "-q", &url, "e"]).await);
    owner.ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": "e", "title": "Add e" })).await;
    wait_jobs(&srv.state).await;
    owner.ok_post(&format!("{}/merge_train", mrp(5)), json!({})).await;
    must(git(&work, &["checkout", "-q", "-b", "hotfix", "FETCH_HEAD"]).await);
    commit_file(&work, "hotfix.txt", "h\n", "hotfix").await;
    must(git(&work, &["push", "-q", &url, "hotfix:main"]).await);
    wait_jobs(&srv.state).await;
    let pushed = srv.state.storage.resolve(project, "refs/heads/main").await.unwrap().unwrap();
    let cars = owner.ok_get(&format!("/api/v1/projects/{project}/merge_trains")).await;
    assert_eq!(cars[0]["base_sha"], pushed.as_str(), "rebuilt on the pushed commit: {cars}");
    let j5 = train_job(&srv, &mut runner, 5).await;
    j5.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(owner.ok_get(&mrp(5)).await["state"], "merged");
    let main_end = srv.state.storage.resolve(project, "refs/heads/main").await.unwrap().unwrap();
    assert_eq!(main_end, cars[0]["train_sha"].as_str().unwrap());
    assert_eq!(
        srv.state.storage.merge_base(project, &pushed, &main_end).await.unwrap().as_deref(),
        Some(pushed.as_str()),
        "the hotfix stays"
    );

    // squashed: the train tests one commit on top of main, main moves to it,
    // and the source branch goes
    must(git(&work, &["fetch", "-q", &url, "main"]).await);
    must(git(&work, &["checkout", "-q", "-b", "f", "FETCH_HEAD"]).await);
    commit_file(&work, "f.txt", "f\n", "add f").await;
    commit_file(&work, "f.txt", "f2\n", "fix f").await;
    must(git(&work, &["push", "-q", &url, "f"]).await);
    owner.ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": "f", "title": "Add f" })).await;
    wait_jobs(&srv.state).await;
    let car = owner.ok_post(&format!("{}/merge_train", mrp(6)), json!({ "squash": true, "remove_source_branch": true })).await;
    assert_eq!((car["squash"].as_bool(), car["remove_source_branch"].as_bool()), (Some(true), Some(true)), "{car}");
    let tested = car["train_sha"].as_str().unwrap().to_string();
    let c = srv.state.storage.commit(project, &tested).await.unwrap().unwrap();
    assert_eq!((c.parents.clone(), c.subject.as_str()), (vec![main_end.clone()], "Add f"), "one squashed commit on main");
    let j6 = train_job(&srv, &mut runner, 6).await;
    j6.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(owner.ok_get(&mrp(6)).await["state"], "merged");
    assert_eq!(srv.state.storage.resolve(project, "refs/heads/main").await.unwrap().unwrap(), tested);
    assert!(srv.state.storage.resolve(project, "refs/heads/f").await.unwrap().is_none(), "the source branch is deleted");

    // not ready: its pipeline failed, or someone requested changes
    must(git(&work, &["fetch", "-q", &url, "main"]).await);
    must(git(&work, &["checkout", "-q", "-b", "g", "FETCH_HEAD"]).await);
    commit_file(&work, "g.txt", "g\n", "add g").await;
    must(git(&work, &["push", "-q", &url, "g"]).await);
    owner.ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": "g", "title": "Add g" })).await;
    wait_jobs(&srv.state).await;
    let job = runner.runner.next().await;
    job.complete(&srv, &[], Outcome::Failed).await;
    let pipes: i64 =
        sqlx::query_scalar("SELECT count(*) FROM ci_pipelines WHERE merge_request_id = (SELECT id FROM merge_requests WHERE iid = 7)")
            .fetch_one(&srv.state.db)
            .await
            .unwrap();
    assert_eq!(pipes, 1, "one merge request pipeline for the commit, whichever of the push and the MR came first");
    let (s, body) = owner.post(&format!("{}/merge_train", mrp(7)), json!({})).await;
    assert_eq!(s, 409, "{body}");
    assert!(body.to_string().contains("pipeline failed"), "{body}");
    let rita = srv.user("rita", false).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/members"), json!({ "username": "rita", "access_level": "maintainer" })).await;
    let job = {
        must(git(&work, &["commit", "-q", "--allow-empty", "-m", "retry"]).await);
        must(git(&work, &["push", "-q", &url, "g"]).await);
        wait_jobs(&srv.state).await;
        runner.runner.next().await
    };
    job.complete(&srv, &[], Outcome::Success).await;
    rita.ok_post(&format!("{}/request_changes", mrp(7)), json!({ "body": "not yet" })).await;
    let (s, body) = owner.post(&format!("{}/merge_train", mrp(7)), json!({})).await;
    assert_eq!((s, body.to_string().contains("requested changes")), (409, true), "{body}");

    // rebased: each car is its own commits on top of what is ahead,
    // and main moves along them; no merge commit
    let main_now = srv.state.storage.resolve(project, "refs/heads/main").await.unwrap().unwrap();
    for (b, commits) in [("h", vec!["add h", "fix h"]), ("i", vec!["add i"])] {
        // from an older main: they need the rebase
        must(git(&work, &["checkout", "-q", "-b", b, &main_end]).await);
        for (n, msg) in commits.iter().enumerate() {
            commit_file(&work, &format!("{b}.txt"), &format!("{b}{n}\n"), msg).await;
        }
        must(git(&work, &["push", "-q", &url, b]).await);
        wait_jobs(&srv.state).await;
        owner
            .ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": b, "title": format!("Add {b}") }))
            .await;
    }
    wait_jobs(&srv.state).await;
    assert_eq!(owner.post(&format!("{}/merge_train", mrp(8)), json!({ "squash": true, "rebase": true })).await.0, 400);
    let c8 = owner.ok_post(&format!("{}/merge_train", mrp(8)), json!({ "rebase": true })).await;
    assert_eq!(c8["rebase"], true, "{c8}");
    owner.ok_post(&format!("{}/merge_train", mrp(9)), json!({ "rebase": true })).await;
    let cars = owner.ok_get(&format!("/api/v1/projects/{project}/merge_trains?target_branch=main")).await;
    let (t8, t9) = (cars[0]["train_sha"].as_str().unwrap().to_string(), cars[1]["train_sha"].as_str().unwrap().to_string());
    let c = |sha: String| {
        let srv = &srv;
        async move { srv.state.storage.commit(project, &sha).await.unwrap().unwrap() }
    };
    let fix_h = c(t8.clone()).await;
    assert_eq!(fix_h.subject, "fix h");
    let add_h = c(fix_h.parents[0].clone()).await;
    assert_eq!((add_h.subject.as_str(), add_h.parents.clone()), ("add h", vec![main_now.clone()]), "h's two commits on main");
    let add_i = c(t9.clone()).await;
    assert_eq!((add_i.subject.as_str(), add_i.parents.clone()), ("add i", vec![t8.clone()]), "i's commit on h's");
    let j8 = train_job(&srv, &mut runner, 8).await;
    j8.complete(&srv, &[], Outcome::Success).await;
    let j9 = train_job(&srv, &mut runner, 9).await;
    j9.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(
        (owner.ok_get(&mrp(8)).await["state"].as_str(), owner.ok_get(&mrp(9)).await["state"].as_str()),
        (Some("merged"), Some("merged"))
    );
    assert_eq!(srv.state.storage.resolve(project, "refs/heads/main").await.unwrap().unwrap(), t9, "linear: main is i's commit");
}

/// A config without merge request jobs: the train runs no pipeline of its own,
/// so the car waits for the branch pipeline instead of leaving at once.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_car_without_a_train_pipeline_waits_for_the_branch_pipeline(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let mut runner = Runner::start(&srv, &owner, project).await;
    let work = srv.work_dir("mt2");
    let ci = "on: push\njobs:\n  test: { image: alpine, steps: [{ run: make test }] }\n";
    push_ci(&srv, &work, REPO, ci, "sha1").await;
    let url = srv.http_url("olivia", REPO);
    runner.runner.next().await.complete(&srv, &[], Outcome::Success).await;
    let (s, body) = owner
        .put(
            &format!("/api/v1/projects/{project}/ci/settings"),
            json!({ "instance_runners_enabled": true, "only_merge_if_pipeline_succeeds": true, "job_token_scope_enabled": true, "merge_trains_enabled": true }),
        )
        .await;
    assert_eq!(s, 200, "{body}");
    must(git(&work, &["checkout", "-q", "-b", "f", "main"]).await);
    commit_file(&work, "f.txt", "f\n", "add f").await;
    must(git(&work, &["push", "-q", &url, "f"]).await);
    wait_jobs(&srv.state).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": "f", "title": "Add f" })).await;
    let mr = format!("/api/v1/projects/{project}/merge_requests/1");

    owner.ok_post(&format!("{mr}/merge_train"), json!({})).await;
    assert_eq!(owner.ok_get(&format!("{mr}/merge_status")).await["train_position"], 1, "waits on the train");
    assert_eq!(owner.ok_get(&mr).await["state"], "opened");
    let job = runner.runner.next().await;
    assert_eq!(job.value("CI_COMMIT_REF_NAME"), Some("f"));
    job.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(owner.ok_get(&mr).await["state"], "merged");

    // the branch pipeline of a car without a train pipeline fails: the car
    // leaves instead of holding up the train
    must(git(&work, &["fetch", "-q", &url, "main"]).await);
    must(git(&work, &["checkout", "-q", "-b", "h", "FETCH_HEAD"]).await);
    commit_file(&work, "h.txt", "h\n", "add h").await;
    must(git(&work, &["push", "-q", &url, "h"]).await);
    wait_jobs(&srv.state).await;
    let mr_h =
        owner.ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": "h", "title": "Add h" })).await;
    let mrh = format!("/api/v1/projects/{project}/merge_requests/{}", mr_h["iid"]);
    owner.ok_post(&format!("{mrh}/merge_train"), json!({})).await;
    let job = runner.runner.next_where(&srv, |j| j.value("CI_COMMIT_REF_NAME") == Some("h")).await;
    job.complete(&srv, &[], Outcome::Failed).await;
    assert!(owner.ok_get(&format!("{mrh}/merge_status")).await["train_position"].is_null(), "off the train");
    let notes = owner.ok_get(&format!("{mrh}/notes")).await;
    assert!(notes.as_array().unwrap().iter().any(|n| n["body"].as_str().unwrap_or("").contains("its pipeline failed")), "{notes}");

    // a push to a car's source branch takes it off: the new commits were not
    // vetted by who added it
    must(git(&work, &["fetch", "-q", &url, "main"]).await);
    must(git(&work, &["checkout", "-q", "-b", "g", "FETCH_HEAD"]).await);
    commit_file(&work, "g.txt", "g\n", "add g").await;
    must(git(&work, &["push", "-q", &url, "g"]).await);
    wait_jobs(&srv.state).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": "g", "title": "Add g" })).await;
    let mr2 = format!("/api/v1/projects/{project}/merge_requests/3");
    owner.ok_post(&format!("{mr2}/merge_train"), json!({})).await;
    commit_file(&work, "g.txt", "sneaky\n", "more g").await;
    must(git(&work, &["push", "-q", &url, "g"]).await);
    wait_jobs(&srv.state).await;
    assert!(owner.ok_get(&format!("{mr2}/merge_status")).await["train_position"].is_null(), "off the train");
    let notes = owner.ok_get(&format!("{mr2}/notes")).await;
    assert!(notes.as_array().unwrap().iter().any(|n| n["body"].as_str().unwrap_or("").contains("source branch was updated")), "{notes}");
}

/// A car whose merge request is closed leaves the train at once: the car
/// behind it, built on its commit, is rebuilt on the target and merges
/// without it (instead of failing when it comes to merge).
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn closing_a_car_takes_it_off_the_train(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let mut runner = Runner::start(&srv, &owner, project).await;
    let work = srv.work_dir("mt-close");
    push_ci(&srv, &work, REPO, CI, "sha1").await;
    let url = srv.http_url("olivia", REPO);
    let (s, body) = owner
        .put(
            &format!("/api/v1/projects/{project}/ci/settings"),
            json!({ "instance_runners_enabled": true, "only_merge_if_pipeline_succeeds": true, "job_token_scope_enabled": true, "auto_cancel_redundant": false,
                    "merge_trains_enabled": true }),
        )
        .await;
    assert_eq!(s, 200, "{body}");
    for b in ["a", "b"] {
        must(git(&work, &["checkout", "-q", "-b", b, "main"]).await);
        commit_file(&work, &format!("{b}.txt"), &format!("{b}\n"), &format!("add {b}")).await;
        must(git(&work, &["push", "-q", &url, b]).await);
        wait_jobs(&srv.state).await;
        owner
            .ok_post(
                &format!("/api/v1/projects/{project}/merge_requests"),
                json!({ "source_branch": b, "title": format!("Add {b}"), "remove_source_branch": true }),
            )
            .await;
    }
    wait_jobs(&srv.state).await;
    let mrp = |iid: i64| format!("/api/v1/projects/{project}/merge_requests/{iid}");
    // beside the train, nothing merges
    sqlx::query("UPDATE ci_project_settings SET only_merge_if_pipeline_succeeds = false").execute(&srv.state.db).await.unwrap();
    for how in ["merge", "auto_merge"] {
        let (code, e) = owner.post(&format!("{}/{how}", mrp(1)), json!({})).await;
        assert_eq!(code, 409, "{how}: {e}");
        assert!(e.to_string().contains("merge trains"), "{how}: {e}");
    }
    sqlx::query("UPDATE ci_project_settings SET only_merge_if_pipeline_succeeds = true").execute(&srv.state.db).await.unwrap();
    owner.ok_post(&format!("{}/merge_train", mrp(1)), json!({})).await;
    // the box unticked when joining: the branch stays, whatever the MR said
    let car = owner.ok_post(&format!("{}/merge_train", mrp(2)), json!({ "remove_source_branch": false })).await;
    assert_eq!(car["remove_source_branch"], false, "{car}");
    let cars = owner.ok_get(&format!("/api/v1/projects/{project}/merge_trains?target_branch=main")).await;
    assert_eq!(cars[1]["base_sha"], cars[0]["train_sha"], "car 2 is built on car 1");

    // closing 1 takes it off, and 2 is rebuilt on main
    owner.ok_post(&format!("{}/close", mrp(1)), json!({})).await;
    let main = srv.state.storage.resolve(project, "refs/heads/main").await.unwrap().unwrap();
    let after = owner.ok_get(&format!("/api/v1/projects/{project}/merge_trains")).await;
    assert_eq!(after.as_array().unwrap().len(), 1, "{after}");
    assert_eq!(after[0]["iid"], 2, "{after}");
    assert_eq!(after[0]["base_sha"], main.as_str(), "rebuilt on main: {after}");
    let notes = owner.ok_get(&format!("{}/notes", mrp(1))).await;
    assert!(notes.as_array().unwrap().iter().any(|n| n["body"].as_str().unwrap_or("").contains("it was closed")), "{notes}");
    // 2 merges, without 1's changes
    let j2 = train_job(&srv, &mut runner, 2).await;
    j2.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(owner.ok_get(&mrp(2)).await["state"], "merged");
    must(git(&work, &["fetch", "-q", &url, "main"]).await);
    let files = must(git(&work, &["ls-tree", "--name-only", "FETCH_HEAD"]).await);
    assert!(files.lines().any(|f| f == "b.txt") && !files.lines().any(|f| f == "a.txt"), "{files}");
    assert!(srv.state.storage.resolve(project, "refs/heads/b").await.unwrap().is_some(), "its source branch was kept");
}

/// With several workflows, a commit's CI is every workflow's pipeline: the
/// merge check and the train wait for each of them.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn every_workflow_must_pass(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let mut runner = project_runner_of(&srv, &owner, project, &[], true).await;
    let work = srv.work_dir("wf");
    push_ci(&srv, &work, REPO, CI, "sha1").await;
    let url = srv.http_url("olivia", REPO);
    let lint = "on: merge_request\njobs:\n  lint: { image: alpine, steps: [{ run: make lint }] }\n";
    commit_file(&work, ".forgust/workflows/lint.yml", lint, "add lint").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    owner
        .ok_put(
            &format!("/api/v1/projects/{project}/ci/settings"),
            json!({ "instance_runners_enabled": true, "only_merge_if_pipeline_succeeds": true, "job_token_scope_enabled": true,
                    "auto_cancel_redundant": false, "merge_trains_enabled": true }),
        )
        .await;
    must(git(&work, &["checkout", "-q", "-b", "a", "main"]).await);
    commit_file(&work, "a.txt", "a\n", "add a").await;
    must(git(&work, &["push", "-q", &url, "a"]).await);
    wait_jobs(&srv.state).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": "a", "title": "Add a" })).await;
    let mrp = format!("/api/v1/projects/{project}/merge_requests/1");
    let pipeline_blocker = |status: &serde_json::Value| {
        status["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|b| b.as_str())
            .find(|b| b.starts_with("the pipeline must succeed"))
            .map(str::to_owned)
    };

    // the merge request's own pipelines: one per workflow
    let not_train = |j: &RunningJob| j.value("CI_MERGE_REQUEST_EVENT_TYPE") != Some("merge_train");
    let first = runner.next_where(&srv, not_train).await;
    let second = runner.next_where(&srv, not_train).await;
    let mut names = [first.job.name.clone(), second.job.name.clone()];
    names.sort();
    assert_eq!(names, ["lint", "test"]);
    first.complete(&srv, &[], Outcome::Success).await;
    let blocker = pipeline_blocker(&owner.ok_get(&format!("{mrp}/merge_status")).await);
    assert!(blocker.is_some(), "one workflow passed, the other still runs");
    second.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(pipeline_blocker(&owner.ok_get(&format!("{mrp}/merge_status")).await), None, "both passed");

    // on the train, the car merges once both train pipelines passed
    owner.ok_post(&format!("{mrp}/merge_train"), json!({})).await;
    let is_train = |j: &RunningJob| j.value("CI_MERGE_REQUEST_EVENT_TYPE") == Some("merge_train");
    let t1 = runner.next_where(&srv, is_train).await;
    let t2 = runner.next_where(&srv, is_train).await;
    t1.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(owner.ok_get(&mrp).await["state"], "opened", "the other workflow's train pipeline still runs");
    t2.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(owner.ok_get(&mrp).await["state"], "merged");
}

/// A merge that fails for a reason of the server's own (here the database,
/// once the target moved) is tried again: the car stays on the train, isn't
/// rebuilt by what else refreshes it, and its source branch goes at the end.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_merge_the_server_failed_is_tried_again(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let mut runner = Runner::start(&srv, &owner, project).await;
    let work = srv.work_dir("rt");
    push_ci(&srv, &work, REPO, CI, "sha1").await;
    let url = srv.http_url("olivia", REPO);
    owner
        .ok_put(
            &format!("/api/v1/projects/{project}/ci/settings"),
            json!({ "instance_runners_enabled": true, "only_merge_if_pipeline_succeeds": true, "job_token_scope_enabled": true,
                    "merge_trains_enabled": true }),
        )
        .await;
    must(git(&work, &["checkout", "-q", "-b", "a", "main"]).await);
    commit_file(&work, "a.txt", "a\n", "add a").await;
    must(git(&work, &["push", "-q", &url, "a"]).await);
    wait_jobs(&srv.state).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": "a", "title": "Add a" })).await;
    let mrp = format!("/api/v1/projects/{project}/merge_requests/1");
    must(git(&work, &["push", "-q", &url, "main:release/1.0"]).await);
    owner.ok_post(&format!("{mrp}/notes"), json!({ "body": "/backport release/1.0" })).await;
    wait_jobs(&srv.state).await;
    owner.ok_post(&format!("{mrp}/merge_train"), json!({ "remove_source_branch": true })).await;
    let train = srv.state.storage.resolve(project, "refs/merge-requests/1/train").await.unwrap().unwrap();
    let before = srv.state.storage.resolve(project, "refs/heads/main").await.unwrap().unwrap();
    // the first two merges recorded fail; a sequence counts even when rolled back
    sqlx::raw_sql(
        "CREATE SEQUENCE tries;
         CREATE FUNCTION fail_twice() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN IF nextval('tries') < 3 THEN RAISE 'the database is away'; END IF; RETURN NEW; END $$;
         CREATE TRIGGER fail_twice BEFORE UPDATE ON merge_requests FOR EACH ROW
             WHEN (NEW.state = 'merged' AND OLD.state <> 'merged') EXECUTE FUNCTION fail_twice()",
    )
    .execute(&srv.state.db)
    .await
    .unwrap();
    train_job(&srv, &mut runner, 1).await.complete(&srv, &[], Outcome::Success).await;
    must(git(&work, &["push", "-q", &url, "a:refs/heads/other"]).await);
    let merged = eventually("the merge tried again", std::time::Duration::from_secs(60), || async {
        let mr = owner.ok_get(&mrp).await;
        (mr["state"] == "merged").then_some(mr)
    })
    .await;
    let main = srv.state.storage.resolve(project, "refs/heads/main").await.unwrap().unwrap();
    assert_eq!(merged["merge_commit_sha"], main.as_str(), "{merged}");
    assert_eq!(main, train, "no second merge");
    eventually("the source branch to go", std::time::Duration::from_secs(10), || async {
        srv.state.storage.resolve(project, "refs/heads/a").await.unwrap().is_none().then_some(())
    })
    .await;
    let tries: i64 = sqlx::query_scalar("SELECT last_value FROM tries").fetch_one(&srv.state.db).await.unwrap();
    assert_eq!(tries, 3);
    let notes = owner.ok_get(&format!("{mrp}/notes")).await;
    assert!(!notes.to_string().contains("removed this merge request"), "{notes}");
    // its backport is made once, of what the train brought
    let backport = eventually("the backport", std::time::Duration::from_secs(30), || async {
        let all = owner.ok_get(&format!("/api/v1/projects/{project}/merge_requests?state=all")).await;
        let made: Vec<_> = all.as_array().unwrap().iter().filter(|m| m["target_branch"] == "release/1.0").cloned().collect();
        assert!(made.len() < 2, "{all}");
        made.into_iter().next()
    })
    .await;
    assert_eq!(backport["source_branch"], "backport/1/release/1.0", "{backport}");
    let onto = forgust_db::merge_requests::merged_onto(&srv.state.db, merged["id"].as_i64().unwrap()).await.unwrap();
    assert_eq!(onto.as_deref(), Some(before.as_str()), "where the target was before the train");
}

/// With auto-cancel of redundant pipelines on, a car's train pipeline (same
/// merge request and branch, another commit) doesn't cancel the merge
/// request's own pipeline, which would take the car off the train at once.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_train_pipeline_cancels_no_pipeline_of_its_merge_request(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let work = srv.work_dir("ac");
    push_ci(&srv, &work, REPO, CI, "sha1").await;
    let url = srv.http_url("olivia", REPO);
    owner
        .ok_put(
            &format!("/api/v1/projects/{project}/ci/settings"),
            json!({ "instance_runners_enabled": true, "only_merge_if_pipeline_succeeds": true, "job_token_scope_enabled": true,
                    "auto_cancel_redundant": true, "merge_trains_enabled": true }),
        )
        .await;
    must(git(&work, &["checkout", "-q", "-b", "a", "main"]).await);
    commit_file(&work, "a.txt", "a\n", "add a").await;
    must(git(&work, &["push", "-q", &url, "a"]).await);
    wait_jobs(&srv.state).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": "a", "title": "Add a" })).await;
    let mrp = format!("/api/v1/projects/{project}/merge_requests/1");

    // no runner yet: the merge request's own pipeline hasn't started
    owner.ok_post(&format!("{mrp}/merge_train"), json!({})).await;
    wait_jobs(&srv.state).await;
    assert_eq!(owner.ok_get(&format!("{mrp}/merge_status")).await["train_position"], 1, "still on the train");
    let statuses: Vec<String> = sqlx::query_scalar("SELECT status FROM ci_pipelines WHERE project_id = $1 ORDER BY id")
        .bind(project)
        .fetch_all(&srv.state.db)
        .await
        .unwrap();
    assert!(!statuses.iter().any(|s| s == "canceled"), "{statuses:?}");

    let mut runner = Runner::start(&srv, &owner, project).await;
    train_job(&srv, &mut runner, 1).await.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(owner.ok_get(&mrp).await["state"], "merged");
}

/// A car's train pipeline that joins a workflow's `concurrency` group
/// replaces the merge request's own pipeline waiting there (canceled): the
/// car stays on the train (the train follows that cancel in a job of its own,
/// not while it is rebuilt under its lock), and merges once its turn came.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_train_pipeline_replaces_one_waiting_in_its_concurrency_group(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let mut runner = Runner::start(&srv, &owner, project).await;
    let work = srv.work_dir("cg");
    let ci = "on: merge_request\nconcurrency: checks\njobs:\n  test: { image: alpine, steps: [{ run: make test }] }\n";
    push_ci(&srv, &work, REPO, ci, "sha1").await;
    let url = srv.http_url("olivia", REPO);
    owner
        .ok_put(
            &format!("/api/v1/projects/{project}/ci/settings"),
            json!({ "instance_runners_enabled": true, "only_merge_if_pipeline_succeeds": true, "job_token_scope_enabled": true,
                    "merge_trains_enabled": true }),
        )
        .await;
    for b in ["a", "b"] {
        must(git(&work, &["checkout", "-q", "-b", b, "main"]).await);
        commit_file(&work, &format!("{b}.txt"), &format!("{b}\n"), &format!("add {b}")).await;
        must(git(&work, &["push", "-q", &url, b]).await);
        wait_jobs(&srv.state).await;
        owner
            .ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": b, "title": format!("Add {b}") }))
            .await;
        wait_jobs(&srv.state).await;
    }
    // the first merge request's pipeline holds the group, the second one's waits
    let held = runner.runner.next().await;
    assert_eq!(held.value("CI_COMMIT_REF_NAME"), Some("a"));
    let mrp = format!("/api/v1/projects/{project}/merge_requests/2");
    let train = format!("{mrp}/merge_train");
    tokio::time::timeout(std::time::Duration::from_secs(30), owner.ok_post(&train, json!({}))).await.expect("adding the car hung");
    wait_jobs(&srv.state).await;
    assert_eq!(owner.ok_get(&format!("{mrp}/merge_status")).await["train_position"], 1, "still on the train");

    held.complete(&srv, &[], Outcome::Success).await;
    train_job(&srv, &mut runner, 2).await.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(owner.ok_get(&mrp).await["state"], "merged");
}

/// A job's `cancel-in-progress` cancels none of the train's: every car's
/// pipeline has the same jobs, and a car whose pipeline is canceled leaves.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_car_cancels_no_job_of_the_one_ahead(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let mut runner = Runner::start(&srv, &owner, project).await;
    let work = srv.work_dir("cp");
    let ci = "on: merge_request\njobs:\n  test: { image: alpine, concurrency: { group: e2e, cancel-in-progress: true }, steps: [{ run: make test }] }\n";
    push_ci(&srv, &work, REPO, ci, "sha1").await;
    let url = srv.http_url("olivia", REPO);
    owner
        .ok_put(
            &format!("/api/v1/projects/{project}/ci/settings"),
            json!({ "instance_runners_enabled": true, "only_merge_if_pipeline_succeeds": true, "job_token_scope_enabled": true,
                    "merge_trains_enabled": true }),
        )
        .await;
    let mrp = |iid: i64| format!("/api/v1/projects/{project}/merge_requests/{iid}");
    for (iid, b) in [(1, "a"), (2, "b")] {
        must(git(&work, &["checkout", "-q", "-b", b, "main"]).await);
        commit_file(&work, &format!("{b}.txt"), &format!("{b}\n"), &format!("add {b}")).await;
        must(git(&work, &["push", "-q", &url, b]).await);
        wait_jobs(&srv.state).await;
        owner
            .ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": b, "title": format!("Add {b}") }))
            .await;
        wait_jobs(&srv.state).await;
        // its own pipeline, out of the way
        runner.runner.next().await.complete(&srv, &[], Outcome::Success).await;
        assert_eq!(owner.ok_get(&mrp(iid)).await["state"], "opened");
    }
    owner.ok_post(&format!("{}/merge_train", mrp(1)), json!({})).await;
    let first = train_job(&srv, &mut runner, 1).await;
    owner.ok_post(&format!("{}/merge_train", mrp(2)), json!({})).await;
    wait_jobs(&srv.state).await;
    assert!(!first.canceled(&srv).await, "the car ahead goes on");
    first.complete(&srv, &[], Outcome::Success).await;
    train_job(&srv, &mut runner, 2).await.complete(&srv, &[], Outcome::Success).await;
    wait_jobs(&srv.state).await;
    for iid in [1, 2] {
        assert_eq!(owner.ok_get(&mrp(iid)).await["state"], "merged");
    }
}

/// Without merge request workflows a car waits for its head's own pipeline:
/// when the head's message says `[skip ci]`, none will ever run, so the car
/// leaves the train at once instead of holding it up.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_car_whose_head_skips_ci_leaves_the_train(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let work = srv.work_dir("sk");
    let ci = "on: push\njobs:\n  test: { image: alpine, steps: [{ run: make test }] }\n";
    push_ci(&srv, &work, REPO, ci, "sha1").await;
    let url = srv.http_url("olivia", REPO);
    owner
        .ok_put(
            &format!("/api/v1/projects/{project}/ci/settings"),
            json!({ "instance_runners_enabled": true, "only_merge_if_pipeline_succeeds": true, "job_token_scope_enabled": true,
                    "merge_trains_enabled": true }),
        )
        .await;
    must(git(&work, &["checkout", "-q", "-b", "docs", "main"]).await);
    commit_file(&work, "docs.txt", "docs\n", "docs: typo [skip ci]").await;
    must(git(&work, &["push", "-q", &url, "docs"]).await);
    wait_jobs(&srv.state).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": "docs", "title": "Docs" })).await;
    let mrp = format!("/api/v1/projects/{project}/merge_requests/1");
    let (s, body) = owner.post(&format!("{mrp}/merge_train"), json!({})).await;
    assert_eq!(s, 409, "it left at once: {body}");
    let notes = owner.ok_get(&format!("{mrp}/notes")).await;
    assert!(notes.as_array().unwrap().iter().any(|n| n["body"].as_str().unwrap_or("").contains("says to skip ci")), "{notes}");
}

/// A workflow that starts after another one counts too, on the merge request
/// and on the train; until its pipeline is there (here the server fails to
/// make it, twice), nothing merges on the first one's success alone.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_workflow_that_follows_must_pass(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let mut runner = project_runner_of(&srv, &owner, project, &[], true).await;
    let work = srv.work_dir("wf");
    push_ci(&srv, &work, REPO, &format!("name: CI\n{CI}"), "sha1").await;
    let url = srv.http_url("olivia", REPO);
    let after = "name: After\non: { workflow: { workflows: [CI], conclusions: [success] } }\njobs:\n  after: { image: alpine, steps: [{ run: x }] }\n";
    commit_file(&work, ".forgust/workflows/after.yml", after, "add after").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    owner
        .ok_put(
            &format!("/api/v1/projects/{project}/ci/settings"),
            json!({ "instance_runners_enabled": true, "only_merge_if_pipeline_succeeds": true, "job_token_scope_enabled": true,
                    "auto_cancel_redundant": false, "merge_trains_enabled": true }),
        )
        .await;
    sqlx::raw_sql(
        "CREATE SEQUENCE tries;
         CREATE FUNCTION fail_twice() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN IF nextval('tries') < 3 THEN RAISE 'the database is away'; END IF; RETURN NEW; END $$;
         CREATE TRIGGER fail_twice BEFORE INSERT ON ci_pipelines FOR EACH ROW WHEN (NEW.source = 'workflow') EXECUTE FUNCTION fail_twice()",
    )
    .execute(&srv.state.db)
    .await
    .unwrap();
    must(git(&work, &["checkout", "-q", "-b", "a", "main"]).await);
    commit_file(&work, "a.txt", "a\n", "add a").await;
    must(git(&work, &["push", "-q", &url, "a"]).await);
    wait_jobs(&srv.state).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": "a", "title": "Add a" })).await;
    let mrp = format!("/api/v1/projects/{project}/merge_requests/1");
    let status = || async { owner.ok_get(&format!("{mrp}/merge_status")).await["pipeline_status"].clone() };

    runner.next().await.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(status().await, "running", "what follows isn't there yet");
    let of_workflows = || async { owner.ok_get(&format!("{mrp}/merge_status")).await["pipelines"].clone() };
    let first = of_workflows().await;
    assert_eq!((first.as_array().unwrap().len(), &first[0]["status"]), (1, &json!("running")));
    assert_eq!(owner.ok_get(&format!("{mrp}/merge_status")).await["pipeline_iid"], first[0]["iid"]);
    let after = runner.next_within(std::time::Duration::from_secs(60)).await.expect("the following workflow's job");
    assert_eq!(after.job.name, "after");
    assert_eq!((after.value("CI_MERGE_REQUEST_IID"), after.value("CI_COMMIT_BRANCH")), (Some("1"), None));
    after.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(status().await, "success");
    let both = of_workflows().await;
    assert_eq!((&both[0]["workflow"], &both[1]["workflow"], &both[1]["status"]), (&json!("After"), &json!("CI"), &json!("success")));

    owner.ok_post(&format!("{mrp}/merge_train"), json!({})).await;
    let test = runner.next().await;
    assert_eq!(test.value("CI_MERGE_REQUEST_EVENT_TYPE"), Some("merge_train"));
    test.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(owner.ok_get(&mrp).await["state"], "opened", "the following workflow still runs");
    let after = runner.next().await;
    assert_eq!((after.job.name.as_str(), after.value("CI_MERGE_REQUEST_EVENT_TYPE")), ("after", Some("merge_train")));
    after.complete(&srv, &[], Outcome::Success).await;
    eventually("the car to merge", std::time::Duration::from_secs(10), || async {
        (owner.ok_get(&mrp).await["state"] == "merged").then_some(())
    })
    .await;
}

/// A train's pipeline that fails takes its car off, and still starts what follows a failure.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_failure_on_the_train_is_followed(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let mut runner = project_runner_of(&srv, &owner, project, &[], true).await;
    let work = srv.work_dir("wf");
    push_ci(&srv, &work, REPO, &format!("name: CI\n{CI}"), "sha1").await;
    let url = srv.http_url("olivia", REPO);
    let alert = "name: Alert\non: { workflow: { workflows: [CI], conclusions: [failure] } }\njobs:\n  alert: { image: alpine, steps: [{ run: x }] }\n";
    commit_file(&work, ".forgust/workflows/alert.yml", alert, "add alert").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    owner
        .ok_put(
            &format!("/api/v1/projects/{project}/ci/settings"),
            json!({ "instance_runners_enabled": true, "only_merge_if_pipeline_succeeds": true, "job_token_scope_enabled": true,
                    "auto_cancel_redundant": false, "merge_trains_enabled": true }),
        )
        .await;
    must(git(&work, &["checkout", "-q", "-b", "a", "main"]).await);
    commit_file(&work, "a.txt", "a\n", "add a").await;
    must(git(&work, &["push", "-q", &url, "a"]).await);
    wait_jobs(&srv.state).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": "a", "title": "Add a" })).await;
    runner.next().await.complete(&srv, &[], Outcome::Success).await;
    wait_jobs(&srv.state).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/merge_requests/1/merge_train"), json!({})).await;
    let test = runner.next().await;
    assert_eq!(test.value("CI_MERGE_REQUEST_EVENT_TYPE"), Some("merge_train"));
    test.complete(&srv, &[], Outcome::Failed).await;
    let alert = runner.next().await;
    assert_eq!(alert.job.name, "alert");
    let cars: i64 = sqlx::query_scalar("SELECT count(*) FROM merge_train_cars").fetch_one(&srv.state.db).await.unwrap();
    assert_eq!(cars, 0, "it left the train first");
    let id = alert.job.pipeline_id;
    alert.complete(&srv, &[], Outcome::Success).await;
    wait_jobs(&srv.state).await;
    assert_eq!(forgust_db::ci::pipeline(&srv.state.db, id).await.unwrap().unwrap().status, "success", "not canceled as the car left");
}

/// The train tests a merge of both branches, so the workflows of either: only who may run pipelines
/// on the source puts it there (a Developer's branch must not run as protected `main`), and the
/// jobs' tokens name the train, never the branch.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_train_runs_as_no_branch_its_rider_may_not_run(pool: sqlx::PgPool) {
    use base64::Engine;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let dev = srv.user("dave", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    let mut runner = Runner::start(&srv, &owner, project).await;
    let work = srv.work_dir("mt-source");
    push_ci(&srv, &work, REPO, "on: push\njobs: { t: { image: alpine, steps: [{ run: echo }] } }\n", "sha1").await;
    owner
        .ok_put(
            &format!("/api/v1/projects/{project}/ci/settings"),
            json!({ "instance_runners_enabled": true, "only_merge_if_pipeline_succeeds": true, "job_token_scope_enabled": true, "auto_cancel_redundant": false,
                    "merge_trains_enabled": true }),
        )
        .await;
    // the Developer's branch, with a workflow of theirs, and `main` a commit further
    let theirs = "on: merge_request\njobs:\n  steal: { image: alpine, id-tokens: { T: { aud: cloud } }, steps: [{ run: echo }] }\n";
    must(git(&work, &["checkout", "-q", "-b", "mine", "main"]).await);
    commit_file(&work, ".forgust/workflows/mine.yml", theirs, "mine").await;
    must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), "mine"]).await);
    must(git(&work, &["checkout", "-q", "main"]).await);
    commit_file(&work, "more.txt", "more\n", "more").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&srv.state).await;
    let mrs = format!("/api/v1/projects/{project}/merge_requests");
    dev.ok_post(&mrs, json!({ "source_branch": "main", "target_branch": "mine", "title": "Update mine" })).await;
    wait_jobs(&srv.state).await;
    let (s, body) = dev.post(&format!("{mrs}/1/merge_train"), json!({})).await;
    assert_eq!(s, 403, "{body}");
    assert!(body["message"].as_str().unwrap().contains("you may not run pipelines on `main`"), "{body}");

    // who may run main's pipelines puts it there: the token is a train's
    owner.ok_post(&format!("{mrs}/1/merge_train"), json!({})).await;
    let job = train_job(&srv, &mut runner, 1).await;
    let jwt = job.get("T").unwrap();
    let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(jwt.split('.').nth(1).unwrap()).unwrap();
    let claims: serde_json::Value = serde_json::from_slice(&claims).unwrap();
    let train = "refs/merge-requests/1/train";
    assert_eq!((&claims["ref"], &claims["ref_path"], &claims["ref_type"]), (&json!(train), &json!(train), &json!("merge_train")));
    assert_eq!(claims["sub"], format!("project_path:{REPO}:ref_type:merge_train:ref:{train}"));
    assert_eq!(claims["ref_protected"], "false");

    // rights lost since: the car leaves when the train is rebuilt
    must(git(&work, &["checkout", "-q", "-b", "feature"]).await);
    commit_file(&work, "feature.txt", "x\n", "feature").await;
    must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), "main:side", "feature"]).await);
    wait_jobs(&srv.state).await;
    dev.ok_post(&mrs, json!({ "source_branch": "feature", "target_branch": "side", "title": "Feature" })).await;
    dev.ok_post(&format!("{mrs}/2/merge_train"), json!({})).await;
    owner
        .ok_post(
            &format!("/api/v1/projects/{project}/protected_branches"),
            json!({ "name": "feature", "push_access_level": "maintainer", "merge_access_level": "maintainer" }),
        )
        .await;
    must(git(&work, &["checkout", "-q", "main"]).await);
    commit_file(&work, "side.txt", "x\n", "side").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main:side"]).await);
    wait_jobs(&srv.state).await;
    let notes = owner.ok_get(&format!("{mrs}/2/notes")).await;
    assert!(notes.to_string().contains("who added it may no longer run pipelines on its source branch"), "{notes}");
}
