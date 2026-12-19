//! Analytics (FOR-32): a project's health from its issues, merge requests and
//! releases. Things happen through the API; their dates are then moved back
//! in SQL, so the durations are exact.

mod common;

use common::*;
use serde_json::{Value, json};

const REPO: &str = "open/site";
const HOUR: f64 = 3600.0;

/// Move a row's `created_at` to `hours` ago.
async fn created(srv: &TestServer, table: &str, id: i64, hours: f64) {
    let sql = match table {
        "issues" => "UPDATE issues SET created_at = now() - make_interval(secs => $2) WHERE id = $1",
        "issue_notes" => "UPDATE issue_notes SET created_at = now() - make_interval(secs => $2) WHERE id = $1",
        "merge_requests" => "UPDATE merge_requests SET created_at = now() - make_interval(secs => $2) WHERE id = $1",
        "notes" => "UPDATE notes SET created_at = now() - make_interval(secs => $2) WHERE id = $1",
        _ => unreachable!("{table}"),
    };
    sqlx::query(sql).bind(id).bind(hours * HOUR).execute(&srv.state.db).await.unwrap();
}

async fn id_of(srv: &TestServer, sql: &'static str, bind: &str) -> i64 {
    sqlx::query_scalar(sql).bind(bind).fetch_one(&srv.state.db).await.unwrap()
}

/// The id of a project's issue or merge request by its iid.
async fn by_iid(srv: &TestServer, table: &str, project: i64, iid: i64) -> i64 {
    let sql = match table {
        "issues" => "SELECT id FROM issues WHERE project_id = $1 AND iid = $2",
        "merge_requests" => "SELECT id FROM merge_requests WHERE project_id = $1 AND iid = $2",
        _ => unreachable!("{table}"),
    };
    sqlx::query_scalar(sql).bind(project).bind(iid).fetch_one(&srv.state.db).await.unwrap()
}

fn secs(t: &Value, key: &str) -> f64 {
    t[key].as_f64().unwrap_or_else(|| panic!("{key} in {t}"))
}

/// A date `days` ago, as git takes it.
fn ago(days: i64) -> String {
    (chrono::Utc::now() - chrono::Duration::days(days)).to_rfc3339()
}

/// A commit in `work` as someone else, dated `date`.
async fn commit_as(work: &std::path::Path, name: &str, email: &str, date: &str, file: &str) {
    std::fs::write(work.join(file), format!("{name} {date}\n")).unwrap();
    must(git(work, &["add", file]).await);
    let env = [("GIT_AUTHOR_NAME", name), ("GIT_AUTHOR_EMAIL", email), ("GIT_AUTHOR_DATE", date)];
    must(git_env(work, &["commit", "-q", "-m", file], &env).await);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn project_health(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let rita = srv.user("rita", false).await;
    let stranger = srv.user("sam", false).await;
    let anon = Client::new(&srv.base);
    let g = owner.ok_post("/api/v1/groups", json!({ "name": "Open", "path": "open", "visibility": "public" })).await;
    let proj =
        owner.ok_post("/api/v1/projects", json!({ "name": "Site", "path": "site", "namespace_id": g["id"], "visibility": "public" })).await;
    let proj = proj["id"].as_i64().unwrap();
    let base = format!("/api/v1/projects/{proj}");
    owner.ok_post(&format!("{base}/members"), json!({ "username": "rita", "access_level": "developer" })).await;
    let work = srv.work_dir("site");
    seed_repo(&work).await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    for b in ["one", "two", "three"] {
        must(git(&work, &["checkout", "-q", "-b", b, "main"]).await);
        commit_file(&work, &format!("{b}.txt"), "x\n", b).await;
        must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), b]).await);
    }
    wait_jobs(&srv.state).await;

    // a bot: what it writes is never an answer
    let bot: i64 = sqlx::query_scalar(
        "INSERT INTO users (username, name, email, user_type) VALUES ('renovate', 'Renovate', 'renovate@bots.invalid', 'renovate_bot') RETURNING id",
    )
    .fetch_one(&srv.state.db)
    .await
    .unwrap();

    // issues: #1 answered after 2 h; #2 the author talks to themself, a member closes it after 4 h;
    // #3 confidential (left out); #4 only an internal note and a bot's comment: waiting;
    // #5 open for 200 days (only in the ages)
    for t in ["Answered", "Closed by a member", "Secret", "Waiting", "Old"] {
        owner.ok_post(&format!("{base}/issues"), json!({ "title": t, "confidential": t == "Secret" })).await;
    }
    rita.ok_post(&format!("{base}/issues/1/notes"), json!({ "body": "on it" })).await;
    owner.ok_post(&format!("{base}/issues/2/notes"), json!({ "body": "me again" })).await;
    rita.ok_put(&format!("{base}/issues/2"), json!({ "state_event": "close" })).await;
    rita.ok_post(&format!("{base}/issues/3/notes"), json!({ "body": "secret answer" })).await;
    rita.ok_post(&format!("{base}/issues/4/notes"), json!({ "body": "between us", "internal": true })).await;
    let i4 = by_iid(&srv, "issues", proj, 4).await;
    sqlx::query("INSERT INTO issue_notes (issue_id, author_id, body) VALUES ($1, $2, 'bump')")
        .bind(i4)
        .bind(bot)
        .execute(&srv.state.db)
        .await
        .unwrap();
    for (iid, h) in [(1, 10.0), (2, 10.0), (3, 10.0), (4, 10.0), (5, 200.0 * 24.0)] {
        created(&srv, "issues", by_iid(&srv, "issues", proj, iid).await, h).await;
    }
    created(&srv, "issue_notes", id_of(&srv, "SELECT id FROM issue_notes WHERE body = $1", "on it").await, 8.0).await;
    created(&srv, "issue_notes", id_of(&srv, "SELECT id FROM issue_notes WHERE body = $1", "me again").await, 9.0).await;
    sqlx::query("UPDATE issues SET closed_at = now() - interval '6 hours' WHERE id = $1")
        .bind(by_iid(&srv, "issues", proj, 2).await)
        .execute(&srv.state.db)
        .await
        .unwrap();

    // merge requests: !1 a comment after 1 h, approved after 3 h, merged after 5 h;
    // !2 only the author comments: waiting for a review; !3 a bot's (left out)
    owner.ok_post(&format!("{base}/merge_requests"), json!({ "source_branch": "one", "title": "One" })).await;
    owner.ok_post(&format!("{base}/merge_requests"), json!({ "source_branch": "two", "title": "Two" })).await;
    owner.ok_post(&format!("{base}/merge_requests"), json!({ "source_branch": "three", "title": "Three" })).await;
    rita.ok_post(&format!("{base}/merge_requests/1/notes"), json!({ "body": "looks good so far" })).await;
    rita.ok_post(&format!("{base}/merge_requests/1/approve"), json!({})).await;
    owner.ok_post(&format!("{base}/merge_requests/2/notes"), json!({ "body": "note to self" })).await;
    let olivia = srv.user_id("olivia").await;
    sqlx::query("UPDATE merge_requests SET state = 'merged', merged_by = $2, merged_at = now() - interval '7 hours' WHERE id = $1")
        .bind(by_iid(&srv, "merge_requests", proj, 1).await)
        .bind(olivia)
        .execute(&srv.state.db)
        .await
        .unwrap();
    sqlx::query("UPDATE merge_requests SET author_id = $2 WHERE id = $1")
        .bind(by_iid(&srv, "merge_requests", proj, 3).await)
        .bind(bot)
        .execute(&srv.state.db)
        .await
        .unwrap();
    for iid in [1, 2, 3] {
        created(&srv, "merge_requests", by_iid(&srv, "merge_requests", proj, iid).await, 12.0).await;
    }
    created(&srv, "notes", id_of(&srv, "SELECT id FROM notes WHERE body = $1", "looks good so far").await, 11.0).await;
    created(&srv, "notes", id_of(&srv, "SELECT id FROM notes WHERE body = $1 AND system", "approved").await, 9.0).await;

    // releases: three in the period, 10 and 20 days apart, and one long before
    for (tag, days) in [("v0.1", 400), ("v1.0", 40), ("v1.1", 30), ("v1.2", 10)] {
        sqlx::query(
            "INSERT INTO releases (project_id, tag_name, name, released_at) VALUES ($1, $2, $2, now() - make_interval(days => $3))",
        )
        .bind(proj)
        .bind(tag)
        .bind(days)
        .execute(&srv.state.db)
        .await
        .unwrap();
    }

    let h = anon.ok_get(&format!("{base}/analytics/health")).await;

    let i = &h["issues"];
    assert_eq!((i["opened"].as_i64(), i["closed"].as_i64(), i["waiting"].as_i64()), (Some(3), Some(1), Some(1)), "{i}");
    let fr = &i["first_response"];
    assert_eq!(fr["count"], 2, "{fr}");
    // 2 h and 4 h: interpolated
    assert!((secs(fr, "p50") - 3.0 * HOUR).abs() < 60.0, "{fr}");
    assert!((secs(fr, "p90") - 3.8 * HOUR).abs() < 60.0, "{fr}");
    // open: #1, #4 (this week) and #5 (200 days); #3 is confidential
    assert_eq!(i["open_age"], json!({ "week": 2, "month": 0, "quarter": 0, "year": 1, "older": 0 }));

    let m = &h["merge_requests"];
    assert_eq!(
        (m["opened"].as_i64(), m["merged"].as_i64(), m["closed"].as_i64(), m["waiting_review"].as_i64()),
        (Some(2), Some(1), Some(0), Some(1)),
        "{m}"
    );
    assert_eq!(m["first_response"]["count"], 1, "{m}");
    assert!((secs(&m["first_response"], "p50") - HOUR).abs() < 60.0, "{m}");
    assert!((secs(&m["first_review"], "p50") - 3.0 * HOUR).abs() < 60.0, "{m}");
    assert!((secs(&m["time_to_merge"], "p50") - 5.0 * HOUR).abs() < 60.0, "{m}");
    assert_eq!(m["open_age"]["week"], 1, "{m}");

    let weeks = h["weeks"].as_array().unwrap();
    assert!((13..=15).contains(&weeks.len()), "{} weeks", weeks.len());
    let sum = |k: &str| weeks.iter().map(|w| w[k].as_i64().unwrap()).sum::<i64>();
    assert_eq!((sum("issues_opened"), sum("merge_requests_merged")), (3, 1));

    let r = &h["releases"];
    assert_eq!(r["count"], 3, "{r}");
    assert!((secs(r, "interval_p50") - 15.0 * 24.0 * HOUR).abs() < 60.0, "{r}");
    assert_eq!(r["latest"]["tag_name"], "v1.2");
    let tags: Vec<&str> = r["releases"].as_array().unwrap().iter().map(|x| x["tag_name"].as_str().unwrap()).collect();
    assert_eq!(tags, ["v1.2", "v1.1", "v1.0"]);

    // a short period: none of the releases, but the latest is still said
    let short = anon.ok_get(&format!("{base}/analytics/health?days=7")).await;
    assert_eq!((short["releases"]["count"].as_i64(), short["releases"]["latest"]["tag_name"].as_str()), (Some(0), Some("v1.2")));
    assert!(short["releases"]["interval_p50"].is_null());

    // a private project: not found for someone outside it, never forbidden
    owner.ok_put(&base, json!({ "name": "Site", "visibility": "private" })).await;
    assert_eq!(stranger.get(&format!("{base}/analytics/health")).await.0, 404);
    assert_eq!(anon.get(&format!("{base}/analytics/health")).await.0, 404);
    rita.ok_get(&format!("{base}/analytics/health")).await;
}

/// What counts as a response and as a review, written straight in SQL: a merge by someone
/// else, a comment on a line of the diff, changes asked for, a general comment (a response,
/// not a review), and imported people (their name on the source forge tells them apart).
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn responses_and_reviews(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    srv.user("rita", false).await;
    let proj = owner.ok_post("/api/v1/projects", json!({ "name": "Rules", "path": "rules" })).await["id"].as_i64().unwrap();
    let (olivia, rita) = (srv.user_id("olivia").await, srv.user_id("rita").await);
    let db = &srv.state.db;
    let mr = |iid: i64, author: Option<i64>, imported: Option<&'static str>| async move {
        sqlx::query_scalar::<_, i64>(
            "INSERT INTO merge_requests (project_id, iid, title, author_id, imported_author, source_branch, target_branch, created_at)
             VALUES ($1, $2, 'mr', $3, $4, 'b' || $2, 'main', now() - interval '10 hours') RETURNING id",
        )
        .bind(proj)
        .bind(iid)
        .bind(author)
        .bind(imported)
        .fetch_one(db)
        .await
        .unwrap()
    };
    let note = |mr: i64, author: Option<i64>, imported: Option<&'static str>, body: &'static str, system: bool, line: bool, hours: i32| async move {
        sqlx::query(
            "INSERT INTO notes (merge_request_id, author_id, imported_author, body, system, head_sha, new_line, created_at)
             VALUES ($1, $2, $3, $4, $5, CASE WHEN $6 THEN 'abc' END, CASE WHEN $6 THEN 1 END, now() - make_interval(hours => $7))",
        )
        .bind(mr)
        .bind(author)
        .bind(imported)
        .bind(body)
        .bind(system)
        .bind(line)
        .bind(hours)
        .execute(db)
        .await
        .unwrap();
    };
    // !1 merged by someone else after 4 h: a response and a review
    let m1 = mr(1, Some(olivia), None).await;
    sqlx::query("UPDATE merge_requests SET state = 'merged', merged_by = $2, merged_at = now() - interval '6 hours' WHERE id = $1")
        .bind(m1)
        .bind(rita)
        .execute(db)
        .await
        .unwrap();
    // !2 a comment on a line of the diff after 2 h
    let m2 = mr(2, Some(olivia), None).await;
    note(m2, Some(rita), None, "nit", false, true, 8).await;
    // !3 changes asked for after 3 h
    let m3 = mr(3, Some(olivia), None).await;
    note(m3, Some(rita), None, "requested changes", true, false, 7).await;
    // !4 a general comment after 1 h: a response only
    let m4 = mr(4, Some(olivia), None).await;
    note(m4, Some(rita), None, "thanks", false, false, 9).await;
    // !5 imported: its author again after 1 h (not an answer), someone else after 5 h
    let m5 = mr(5, None, Some("Ann (@ann)")).await;
    note(m5, None, Some("Ann (@ann)"), "bump", false, false, 9).await;
    note(m5, None, Some("Bob (@bob)"), "seen", false, false, 5).await;

    // issues: one imported, its author alone; one answered by a deleted account after 2 h
    for (iid, imported) in [(1, Some("Ann (@ann)")), (2, None)] {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO issues (project_id, iid, title, author_id, imported_author, created_at)
             VALUES ($1, $2, 'i', $3, $4, now() - interval '10 hours') RETURNING id",
        )
        .bind(proj)
        .bind(iid)
        .bind(imported.is_none().then_some(olivia))
        .bind(imported)
        .fetch_one(db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO issue_notes (issue_id, author_id, imported_author, body, created_at) VALUES ($1, NULL, $2, 'x', now() - interval '8 hours')")
            .bind(id)
            .bind(imported)
            .execute(db)
            .await
            .unwrap();
    }

    let h = owner.ok_get(&format!("/api/v1/projects/{proj}/analytics/health")).await;
    let m = &h["merge_requests"];
    // responses: 4, 2, 3, 1 and 5 h
    assert_eq!(m["first_response"]["count"], 5, "{m}");
    assert!((secs(&m["first_response"], "p50") - 3.0 * HOUR).abs() < 60.0, "{m}");
    // reviews: 4, 2 and 3 h; !4 and !5 still wait for one
    assert_eq!(m["first_review"]["count"], 3, "{m}");
    assert!((secs(&m["first_review"], "p50") - 3.0 * HOUR).abs() < 60.0, "{m}");
    assert_eq!(m["waiting_review"], 2, "{m}");
    assert!((secs(&m["time_to_merge"], "p50") - 4.0 * HOUR).abs() < 60.0, "{m}");
    let i = &h["issues"];
    assert_eq!((i["first_response"]["count"].as_i64(), i["waiting"].as_i64()), (Some(1), Some(1)), "{i}");
    assert!((secs(&i["first_response"], "p50") - 2.0 * HOUR).abs() < 60.0, "{i}");
    // the weeks add up to the totals
    let weeks = h["weeks"].as_array().unwrap();
    let sum = |k: &str| weeks.iter().map(|w| w[k].as_i64().unwrap()).sum::<i64>();
    assert_eq!((sum("merge_requests_opened"), sum("merge_requests_merged"), sum("issues_opened")), (5, 1, 2));
}

/// CI analytics and coverage history (FOR-41), from pipelines written in SQL: a
/// default-branch pipeline that passed and one that failed, a tag's, a merge
/// request's, and Forgust's own (left out); a retried job, an allowed failure,
/// runners with and without tags; coverage from logs and from reports.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn ci_and_coverage(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let proj = owner.ok_post("/api/v1/projects", json!({ "name": "Ci", "path": "ci" })).await["id"].as_i64().unwrap();
    let base = format!("/api/v1/projects/{proj}");
    let db = &srv.state.db;
    sqlx::query("UPDATE projects SET default_branch = 'main' WHERE id = $1").bind(proj).execute(db).await.unwrap();
    let runner = owner.ok_post(&format!("{base}/runners"), json!({ "description": "r", "tags": ["docker"] })).await["id"].as_i64().unwrap();
    let mr: i64 = sqlx::query_scalar(
        "INSERT INTO merge_requests (project_id, iid, title, author_id, source_branch, target_branch) VALUES ($1, 1, 'mr', NULL, 'topic', 'main') RETURNING id",
    )
    .bind(proj)
    .fetch_one(db)
    .await
    .unwrap();
    // a pipeline that ran `secs` and finished `days` ago
    let pipeline = |iid: i64, git_ref: &'static str, tag: bool, source: &'static str, status: &'static str, secs: f64, days: i32| async move {
        sqlx::query_scalar::<_, i64>(
            "INSERT INTO ci_pipelines (project_id, iid, ref, tag, sha, source, status, merge_request_id, created_at, started_at, finished_at,
                                       ran_secs, workflow, workflow_file)
             VALUES ($1, $2, $3, $4, 'abc', $5, $6, CASE WHEN $5 = 'merge_request_event' THEN $9::bigint END,
                     now() - make_interval(days => $8) - make_interval(secs => $7 + 60),
                     now() - make_interval(days => $8) - make_interval(secs => $7), now() - make_interval(days => $8),
                     $7, 'ci', '.forgust/workflows/ci.yml')
             RETURNING id",
        )
        .bind(proj)
        .bind(iid)
        .bind(git_ref)
        .bind(tag)
        .bind(source)
        .bind(status)
        .bind(secs)
        .bind(days)
        .bind(mr)
        .fetch_one(db)
        .await
        .unwrap()
    };
    let p1 = pipeline(1, "main", false, "push", "success", 600.0, 0).await;
    let p2 = pipeline(2, "main", false, "push", "failed", 300.0, 2).await;
    let p3 = pipeline(3, "v1.0", true, "push", "success", 200.0, 1).await;
    let p4 = pipeline(4, "topic", false, "merge_request_event", "success", 100.0, 1).await;
    // run again the next day: the hours between are no part of how long it took
    sqlx::query("UPDATE ci_pipelines SET finished_at = finished_at + interval '1 day' WHERE id = $1").bind(p2).execute(db).await.unwrap();
    pipeline(5, "main", false, "renovate", "failed", 900.0, 0).await;
    // a job: `wait` seconds for a runner, then `secs` running
    struct Job {
        pl: i64,
        name: &'static str,
        idx: i32,
        status: &'static str,
        allow: bool,
        retried: bool,
        tags: &'static [&'static str],
        wait: f64,
        secs: f64,
        coverage: Option<f64>,
    }
    let job = |j: Job| async move {
        sqlx::query_scalar::<_, i64>(
            "INSERT INTO ci_builds (pipeline_id, project_id, name, depth, spec, status, allow_failure, retried, tags, runner_id,
                                    coverage, created_at, queued_at, started_at, finished_at)
             VALUES ($1, $2, $3, $4, '{}', $5, $6, $7, $8, $9, $10, now() - interval '1 hour', now() - interval '1 hour',
                     now() - interval '1 hour' + make_interval(secs => $11), now() - interval '1 hour' + make_interval(secs => $11 + $12))
             RETURNING id",
        )
        .bind(j.pl)
        .bind(proj)
        .bind(j.name)
        .bind(j.idx)
        .bind(j.status)
        .bind(j.allow)
        .bind(j.retried)
        .bind(j.tags.iter().map(|t| t.to_string()).collect::<Vec<_>>())
        .bind(runner)
        .bind(j.coverage)
        .bind(j.wait)
        .bind(j.secs)
        .fetch_one(db)
        .await
        .unwrap()
    };
    let j = |pl, name, idx, status, secs| Job {
        pl,
        name,
        idx,
        status,
        allow: false,
        retried: false,
        tags: &[],
        wait: 30.0,
        secs,
        coverage: None,
    };
    let b1 = job(Job { coverage: Some(90.0), ..j(p1, "build", 0, "success", 120.0) }).await;
    let t1 = job(Job { coverage: Some(80.0), tags: &["docker"], wait: 60.0, ..j(p1, "test", 1, "success", 300.0) }).await;
    job(Job { retried: true, ..j(p1, "test", 1, "failed", 999.0) }).await;
    job(j(p2, "build", 0, "success", 100.0)).await;
    job(Job { coverage: Some(70.0), tags: &["docker"], wait: 60.0, ..j(p2, "test", 1, "failed", 150.0) }).await;
    job(Job { allow: true, ..j(p2, "lint", 1, "failed", 10.0) }).await;
    job(Job { coverage: Some(60.0), ..j(p3, "build", 0, "success", 80.0) }).await;
    job(j(p4, "build", 0, "success", 90.0)).await;
    // coverage reports of p1: two jobs, one file; line 2 is covered by the build job only
    for (b, lines, hits) in [(t1, vec![1, 2, 3, 4], vec![1, 0, 2, 0]), (b1, vec![2], vec![5])] {
        sqlx::query("INSERT INTO ci_build_coverage_reports (build_id, pipeline_id, files) VALUES ($1, $2, 1)")
            .bind(b)
            .bind(p1)
            .execute(db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO ci_build_coverage_files (build_id, pipeline_id, path, lines, hits) VALUES ($1, $2, 'src/a.rs', $3, $4)")
            .bind(b)
            .bind(p1)
            .bind(lines)
            .bind(hits)
            .execute(db)
            .await
            .unwrap();
    }
    forgust_db::analytics_ci::refresh_pipeline_coverage(db, p1).await.unwrap();

    let all = owner.ok_get(&format!("{base}/analytics/ci")).await;
    let pl = &all["pipelines"];
    assert_eq!((pl["total"].as_i64(), pl["success"].as_i64(), pl["failed"].as_i64()), (Some(4), Some(3), Some(1)), "{pl}");
    // ranked on the server: the slowest (all three ran) and the failing (allowed failures after)
    let jobs = all["slowest"].as_array().unwrap();
    let named = |n: &str| jobs.iter().find(|x| x["name"] == n).unwrap_or_else(|| panic!("{n} in {jobs:?}")).clone();
    let failing: Vec<&str> = all["failing"].as_array().unwrap().iter().map(|j| j["name"].as_str().unwrap()).collect();
    assert_eq!(failing, ["test", "lint"]);
    let slowest: Vec<&str> = jobs.iter().map(|j| j["name"].as_str().unwrap()).collect();
    assert_eq!(slowest, ["test", "build", "lint"]);
    // the retried attempt is not counted; the allowed failure is told apart
    assert_eq!(
        (named("build")["runs"].as_i64(), named("test")["runs"].as_i64(), named("test")["failed"].as_i64()),
        (Some(4), Some(2), Some(1))
    );
    assert_eq!((named("lint")["failed"].as_i64(), named("lint")["allowed_failures"].as_i64()), (Some(0), Some(1)));
    assert!((secs(&named("test")["duration"], "p50") - 225.0).abs() < 1.0, "{}", named("test"));
    // no Forgust runner's job, no phases; then one: a phase lasts until the next,
    // the last until the job ends, and a job's steps count together
    assert_eq!(all["phases"], json!([]));
    sqlx::query(
        "UPDATE ci_builds SET phases = jsonb_build_array(
             jsonb_build_object('kind', 'step', 'id', 'a', 'at', (EXTRACT(EPOCH FROM finished_at) * 1000)::bigint - 20000),
             jsonb_build_object('kind', 'step', 'id', 'b', 'at', (EXTRACT(EPOCH FROM finished_at) * 1000)::bigint - 5000),
             jsonb_build_object('kind', 'image_pull', 'at', (EXTRACT(EPOCH FROM finished_at) * 1000)::bigint - 30000))
         WHERE id = (SELECT min(id) FROM ci_builds WHERE NOT retried AND finished_at IS NOT NULL)",
    )
    .execute(db)
    .await
    .unwrap();
    let phases = owner.ok_get(&format!("{base}/analytics/ci")).await["phases"].clone();
    // whole seconds (the job's end has microseconds, the phases milliseconds)
    let got: Vec<(&str, f64)> =
        phases.as_array().unwrap().iter().map(|p| (p["phase"].as_str().unwrap(), secs(&p["duration"], "p50").round())).collect();
    assert_eq!(got, [("image_pull", 10.0), ("step", 20.0)], "{phases}");
    let queue = all["queue"].as_array().unwrap();
    let docker = queue.iter().find(|q| q["tags"] == json!(["docker"])).unwrap();
    assert!((secs(&docker["wait"], "p50") - 60.0).abs() < 1.0, "{queue:?}");
    assert!(queue.iter().any(|q| q["tags"] == json!([])), "{queue:?}");
    assert_eq!(all["latest_default_pipeline_iid"], 1);

    let default = owner.ok_get(&format!("{base}/analytics/ci?ref_kind=default")).await;
    let pl = &default["pipelines"];
    assert_eq!((pl["total"].as_i64(), pl["failed"].as_i64()), (Some(2), Some(1)), "{pl}");
    assert!((secs(&pl["duration"], "p50") - 450.0).abs() < 1.0, "{pl}");
    for (kind, n) in [("tag", 1), ("merge_request", 1), ("other", 0)] {
        assert_eq!(owner.ok_get(&format!("{base}/analytics/ci?ref_kind={kind}")).await["pipelines"]["total"], n, "{kind}");
    }
    assert_eq!(owner.get(&format!("{base}/analytics/ci?ref_kind=nope")).await.0, 400);

    let cov = owner.ok_get(&format!("{base}/analytics/coverage")).await;
    let days = cov["days"].as_array().unwrap();
    assert_eq!(days.len(), 2, "{cov}");
    assert_eq!((days[0]["pipeline_iid"].as_i64(), days[0]["coverage"].as_f64()), (Some(2), Some(70.0)));
    assert_eq!((days[1]["pipeline_iid"].as_i64(), days[1]["coverage"].as_f64()), (Some(1), Some(85.0)));
    assert_eq!((days[1]["lines"].as_i64(), days[1]["covered"].as_i64()), (Some(4), Some(3)));
    // the reports' lines first: 3 of 4
    assert_eq!(days[1]["percent"], 75.0);
    let names: Vec<&str> = cov["jobs"].as_array().unwrap().iter().map(|j| j["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["build", "test"]);
    assert_eq!(
        cov["tags"],
        json!([{ "tag": "v1.0", "pipeline_iid": 3, "finished_at": cov["tags"][0]["finished_at"], "percent": 60.0, "coverage": 60.0, "lines": null, "covered": null }])
    );

    // the instance's wait times, for administrators
    let root = srv.user("root", true).await;
    let o = root.ok_get("/api/v1/admin/overview").await;
    assert!(o["ci"]["queue_by_tags"].as_array().unwrap().iter().any(|q| q["tags"] == json!(["docker"])), "{}", o["ci"]);
}

/// Contributors (FOR-32): the commits of the default branch counted in the
/// background after a push (merges left out), new and returning authors, a
/// commit email linked to its account, reviewers, merged work linked to the
/// release that ships it, and a force push counted again from scratch.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn contributors(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let rita = srv.user("rita", false).await;
    let proj = owner.ok_post("/api/v1/projects", json!({ "name": "People", "path": "people" })).await["id"].as_i64().unwrap();
    let base = format!("/api/v1/projects/{proj}");
    owner.ok_post(&format!("{base}/members"), json!({ "username": "rita", "access_level": "developer" })).await;
    // nothing pushed yet: counted all the same once the job ran (a visit asks for it, unless a job
    // already did), so the page stops waiting
    owner.ok_get(&format!("{base}/analytics/contributors")).await;
    wait_jobs(&srv.state).await;
    let empty = owner.ok_get(&format!("{base}/analytics/contributors")).await;
    assert_eq!((empty["counted"].as_bool(), empty["commits"].as_i64()), (Some(true), Some(0)), "{empty}");
    let remote = srv.http_url("olivia", "olivia/people");
    let work = srv.work_dir("people");
    // Ada (the seed's two commits, today): new; Bob 200 days ago and today: returning;
    // Cy three times today, with an address Olivia confirmed
    seed_repo(&work).await;
    commit_as(&work, "Bob", "bob@example.com", &ago(200), "old.txt").await;
    commit_as(&work, "Bob", "bob@example.com", &ago(1), "bob.txt").await;
    for f in ["c1", "c2", "c3"] {
        commit_as(&work, "Cy", "OLIVIA@example.com", &ago(2), f).await;
    }
    // a merge commit: not counted
    must(git(&work, &["checkout", "-q", "-b", "side"]).await);
    commit_as(&work, "Cy", "olivia@example.com", &ago(2), "side.txt").await;
    must(git(&work, &["checkout", "-q", "main"]).await);
    must(git(&work, &["merge", "-q", "--no-ff", "-m", "merge side", "side"]).await);
    must(git(&work, &["push", "-q", &remote, "main"]).await);
    wait_jobs(&srv.state).await;

    let c = owner.ok_get(&format!("{base}/analytics/contributors")).await;
    assert_eq!(c["counted"], true, "{c}");
    assert_eq!((c["commits"].as_i64(), c["authors"].as_i64()), (Some(7), Some(3)), "{c}");
    assert_eq!((c["new_authors"].as_i64(), c["returning_authors"].as_i64(), c["bus_factor"].as_i64()), (Some(2), Some(1), Some(1)), "{c}");
    assert_eq!(
        (c["top"][0]["name"].as_str(), c["top"][0]["commits"].as_i64(), c["top"][0]["username"].as_str()),
        (Some("Cy"), Some(4), Some("olivia"))
    );
    let weeks = c["weeks"].as_array().unwrap();
    assert_eq!(weeks.iter().map(|w| w["new"].as_i64().unwrap()).sum::<i64>(), 2, "{weeks:?}");
    // no email in the answer
    assert!(!c.to_string().contains("@example.com"), "{c}");

    // a merge request Rita approves, then merged and released
    must(git(&work, &["checkout", "-q", "-b", "fix-typo", "main"]).await);
    commit_file(&work, "typo.txt", "fixed\n", "typo").await;
    must(git(&work, &["push", "-q", &remote, "fix-typo"]).await);
    wait_jobs(&srv.state).await;
    let path = format!("{base}/merge_requests/1");
    owner.ok_post(&format!("{base}/merge_requests"), json!({ "source_branch": "fix-typo", "title": "fix: a typo" })).await;
    rita.ok_post(&format!("{path}/approve"), json!({})).await;
    let st = owner.ok_get(&format!("{path}/merge_status")).await;
    owner.ok_post(&format!("{path}/merge"), json!({ "method": "merge", "sha": st["head_sha"] })).await;
    wait_jobs(&srv.state).await;
    owner.ok_post(&format!("{base}/releases"), json!({ "tag_name": "v1.0", "ref": "main" })).await;
    wait_jobs(&srv.state).await;
    let c = owner.ok_get(&format!("{base}/analytics/contributors")).await;
    assert_eq!((c["merge_to_release"]["count"].as_i64(), c["fix_to_release"]["count"].as_i64()), (Some(1), Some(1)), "{c}");
    assert_eq!((c["reviewers"].as_i64(), c["top_reviewers"][0]["username"].as_str()), (Some(1), Some("rita")), "{c}");
    // the merge request's own commit is Ada's: one more
    assert_eq!(c["commits"], 8, "{c}");

    // another default branch, shorter: counted again from scratch, as soon as the page asks
    must(git(&work, &["checkout", "-q", "main"]).await);
    must(git(&work, &["fetch", "-q", &remote, "main"]).await);
    must(git(&work, &["push", "-q", &remote, "FETCH_HEAD~6:refs/heads/short"]).await);
    wait_jobs(&srv.state).await;
    owner.ok_put(&base, json!({ "name": "People", "visibility": "private", "default_branch": "short" })).await;
    owner.ok_get(&format!("{base}/analytics/contributors")).await;
    wait_jobs(&srv.state).await;
    let c = owner.ok_get(&format!("{base}/analytics/contributors")).await;
    // the seed's two commits and Bob's old one, out of the period
    assert_eq!((c["commits"].as_i64(), c["authors"].as_i64(), c["new_authors"].as_i64()), (Some(2), Some(1), Some(1)), "{c}");
}

/// Contributors are people: an account's emails are one, so are emails
/// sharing a name (never two accounts), the `.mailmap` names them (a
/// `.mailmap` pushed later counts the history again), and bots are apart;
/// the weeks' commits add up to the period's.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn contributors_are_people(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    srv.user("rita", false).await;
    srv.user("sam", false).await;
    let proj = owner.ok_post("/api/v1/projects", json!({ "name": "Ids", "path": "ids" })).await["id"].as_i64().unwrap();
    let base = format!("/api/v1/projects/{proj}");
    let remote = srv.http_url("olivia", "olivia/ids");
    let work = srv.work_dir("ids");
    // Ada: the seed's two commits, and one from home
    seed_repo(&work).await;
    commit_as(&work, "Ada", "ada@home.example.com", &ago(3), "a.txt").await;
    // Robert, whom a .mailmap will name Bob
    commit_as(&work, "Robert", "robert@example.com", &ago(3), "r.txt").await;
    commit_as(&work, "Bob", "bob@example.com", &ago(2), "b.txt").await;
    // two people named Alex, each with an account
    commit_as(&work, "Alex", "rita@example.com", &ago(2), "x1.txt").await;
    commit_as(&work, "Alex", "sam@example.com", &ago(2), "x2.txt").await;
    commit_as(&work, "dependabot[bot]", "49699333+dependabot[bot]@users.noreply.github.com", &ago(1), "dep.txt").await;
    must(git(&work, &["push", "-q", &remote, "main"]).await);
    wait_jobs(&srv.state).await;

    let people = |c: &Value| -> Vec<(String, Option<String>, i64)> {
        let top = c["top"].as_array().unwrap();
        top.iter()
            .map(|p| (p["name"].as_str().unwrap().into(), p["username"].as_str().map(Into::into), p["commits"].as_i64().unwrap()))
            .collect()
    };
    let c = owner.ok_get(&format!("{base}/analytics/contributors")).await;
    assert_eq!((c["commits"].as_i64(), c["authors"].as_i64()), (Some(7), Some(5)), "{c}");
    let alex = |u: &str| ("Alex".to_string(), Some(u.to_string()), 1);
    let one = |n: &str| (n.to_string(), None, 1);
    assert_eq!(people(&c), [("Ada".into(), None, 3), alex("rita"), alex("sam"), one("Bob"), one("Robert")]);
    assert_eq!((c["bots"][0]["name"].as_str(), c["bots"][0]["commits"].as_i64()), (Some("dependabot[bot]"), Some(1)), "{c}");
    let first = (chrono::Utc::now() - chrono::Duration::days(3)).date_naive().to_string();
    assert_eq!(c["first_day"].as_str(), Some(first.as_str()), "{c}");
    let weeks = c["weeks"].as_array().unwrap();
    assert_eq!(weeks.iter().map(|w| w["commits"].as_i64().unwrap()).sum::<i64>(), 7, "{weeks:?}");

    // a .mailmap: Robert is Bob, all along
    std::fs::write(work.join(".mailmap"), "Bob <bob@example.com> <robert@example.com>\n").unwrap();
    must(git(&work, &["add", ".mailmap"]).await);
    must(git(&work, &["commit", "-q", "-m", "who is who"]).await);
    must(git(&work, &["push", "-q", &remote, "main"]).await);
    wait_jobs(&srv.state).await;
    let c = owner.ok_get(&format!("{base}/analytics/contributors")).await;
    assert_eq!((c["commits"].as_i64(), c["authors"].as_i64()), (Some(8), Some(4)), "{c}");
    assert_eq!(people(&c), [("Ada".into(), None, 4), ("Bob".into(), None, 2), alex("rita"), alex("sam")]);
}

/// A generic name (`root`) never makes two people one; a bot's name on a person's address is
/// the bot's commits, not the person's; a commit dated 1970 is not the project's start.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn contributors_generic_names_and_bots_on_a_person(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let proj = owner.ok_post("/api/v1/projects", json!({ "name": "Who", "path": "who" })).await["id"].as_i64().unwrap();
    let remote = srv.http_url("olivia", "olivia/who");
    let work = srv.work_dir("who");
    seed_repo(&work).await;
    commit_as(&work, "Ada", "ada@old.example.com", "1970-01-01T00:00:00Z", "old.txt").await;
    commit_as(&work, "root", "root@build-1.example.com", &ago(2), "r1.txt").await;
    commit_as(&work, "root", "root@build-2.example.com", &ago(2), "r2.txt").await;
    // a self-hosted Renovate committing with its maintainer's email
    commit_as(&work, "Maya", "maya@corp.example.com", &ago(3), "m.txt").await;
    commit_as(&work, "Renovate Bot", "maya@corp.example.com", &ago(1), "dep.txt").await;
    must(git(&work, &["push", "-q", &remote, "main"]).await);
    wait_jobs(&srv.state).await;

    let c = owner.ok_get(&format!("/api/v1/projects/{proj}/analytics/contributors")).await;
    let names = |list: &Value| -> Vec<(String, i64)> {
        list.as_array().unwrap().iter().map(|p| (p["name"].as_str().unwrap().into(), p["commits"].as_i64().unwrap())).collect()
    };
    let n = |name: &str, commits| (name.to_string(), commits);
    assert_eq!(names(&c["top"]), [n("Ada", 2), n("Maya", 1), n("root", 1), n("root", 1)], "{c}");
    assert_eq!(names(&c["bots"]), [n("Renovate Bot", 1)], "{c}");
    let first = (chrono::Utc::now() - chrono::Duration::days(3)).date_naive().to_string();
    assert_eq!(c["first_day"].as_str(), Some(first.as_str()), "{c}");
}

/// A group's analytics (FOR-32, FOR-41): its projects and those of its
/// subgroups, only those whose code the viewer may read.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn group_analytics(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let rita = srv.user("rita", false).await;
    let sam = srv.user("sam", false).await;
    let (org, sub, api) = org_project(&owner).await;
    let web = owner.ok_post("/api/v1/projects", json!({ "name": "Web", "path": "web", "namespace_id": org })).await["id"].as_i64().unwrap();
    let secret =
        owner.ok_post("/api/v1/projects", json!({ "name": "Secret", "path": "secret", "namespace_id": sub })).await["id"].as_i64().unwrap();
    for p in [api, web] {
        owner.ok_post(&format!("/api/v1/projects/{p}/members"), json!({ "username": "rita", "access_level": "developer" })).await;
    }
    let db = &srv.state.db;
    // a merge request merged in each project, after 2 h, 4 h and 6 h; a pipeline in Web
    for (p, h) in [(api, 2), (web, 4), (secret, 6)] {
        sqlx::query(
            "INSERT INTO merge_requests (project_id, iid, title, source_branch, target_branch, state, created_at, merged_at)
             VALUES ($1, 1, 'mr', 'b', 'main', 'merged', now() - make_interval(hours => $2 + 1), now() - interval '1 hour')",
        )
        .bind(p)
        .bind(h)
        .execute(db)
        .await
        .unwrap();
    }
    sqlx::query("INSERT INTO ci_pipelines (project_id, iid, ref, sha, source, status, workflow, workflow_file) VALUES ($1, 1, 'main', 'abc', 'push', 'success', 'ci', '.forgust/workflows/ci.yml')")
        .bind(web)
        .execute(db)
        .await
        .unwrap();

    let h = rita.ok_get("/api/v1/groups/acme/analytics/health").await;
    let m = &h["merge_requests"];
    // Api and Web only: 2 h and 4 h
    assert_eq!(m["merged"], 2, "{m}");
    assert!((secs(&m["time_to_merge"], "p50") - 3.0 * HOUR).abs() < 60.0, "{m}");
    let all = owner.ok_get("/api/v1/groups/acme/analytics/health").await;
    assert_eq!(all["merge_requests"]["merged"], 3);
    // the subgroup alone
    assert_eq!(owner.ok_get(&format!("/api/v1/groups/{sub}/analytics/health")).await["merge_requests"]["merged"], 2);

    let ci = rita.ok_get("/api/v1/groups/acme/analytics/ci").await;
    assert_eq!((ci["pipelines"]["total"].as_i64(), ci["latest_default_pipeline_iid"].is_null()), (Some(1), true), "{ci}");

    let list = rita.ok_get("/api/v1/groups/acme/analytics/projects").await;
    let paths: Vec<&str> = list["projects"].as_array().unwrap().iter().map(|p| p["full_path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["acme/platform/api", "acme/web"]);
    assert_eq!((list["projects"][1]["pipelines_success"].as_i64(), list["truncated"].as_bool()), (Some(1), Some(false)));

    // no commit yet: a visit counts each project not counted yet, in the background (or a job already
    // did), then it shows counted, with nothing
    rita.ok_get("/api/v1/groups/acme/analytics/contributors").await;
    wait_jobs(&srv.state).await;
    let c = rita.ok_get("/api/v1/groups/acme/analytics/contributors").await;
    assert_eq!((c["counted"].as_bool(), c["commits"].as_i64()), (Some(true), Some(0)), "{c}");

    // a private group: not there for someone outside it
    assert_eq!(sam.get("/api/v1/groups/acme/analytics/health").await.0, 404);
    assert_eq!(sam.get("/api/v1/groups/acme/analytics/projects").await.0, 404);
}

/// A project's analytics in the instance's Prometheus metrics: off by default,
/// turned on by its Maintainers (audited), worked out by a job, gone when off.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn metrics_export(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let rita = srv.user("rita", false).await;
    let proj = owner.ok_post("/api/v1/projects", json!({ "name": "Gauge", "path": "gauge" })).await["id"].as_i64().unwrap();
    let base = format!("/api/v1/projects/{proj}");
    owner.ok_post(&format!("{base}/members"), json!({ "username": "rita", "access_level": "developer" })).await;
    owner.ok_post(&format!("{base}/issues"), json!({ "title": "One" })).await;

    assert_eq!(owner.ok_get(&format!("{base}/analytics/metrics")).await, json!({ "enabled": false, "available": false }));
    // Maintainers only
    assert_eq!(rita.put(&format!("{base}/analytics/metrics"), json!({ "enabled": true })).await.0, 403);
    owner.ok_put(&format!("{base}/analytics/metrics"), json!({ "enabled": true })).await;
    wait_jobs(&srv.state).await;
    assert_eq!(srv.audit_events("analytics_metrics_enabled").await.len(), 1);
    let rows = forgust_db::project_metrics::all(&srv.state.db).await.unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].0, "olivia/gauge");
    let open = rows[0].1.iter().find(|s| s.name == "open_issues").unwrap();
    assert_eq!(open.value, 1.0);
    let text = forgust_server::services::project_metrics::render(&rows);
    assert!(text.contains("forgust_project_open_issues{project=\"olivia/gauge\"} 1\n"), "{text}");

    // its commits were never counted: the first run asks for a count, the next one has it
    assert!(!rows[0].1.iter().any(|s| s.name == "contributors_30d"), "{rows:?}");
    wait_jobs(&srv.state).await;

    // the scheduled run works out every project that exports
    forgust_server::services::project_metrics::refresh(&srv.state, None).await.unwrap();
    let rows = forgust_db::project_metrics::all(&srv.state.db).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1.iter().find(|s| s.name == "contributors_30d").map(|s| s.value), Some(0.0), "{rows:?}");

    owner.ok_put(&format!("{base}/analytics/metrics"), json!({ "enabled": false })).await;
    assert!(forgust_db::project_metrics::all(&srv.state.db).await.unwrap().is_empty());
    assert_eq!(srv.audit_events("analytics_metrics_disabled").await.len(), 1);
}
