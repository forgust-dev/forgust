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
