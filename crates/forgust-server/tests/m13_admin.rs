//! Admin tools. Read-only views: counts and CI activity, storage by
//! kind and project, a scan of the blob store, health, the job queue.

mod common;

use common::*;
use serde_json::json;

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn admin_views_are_for_admins(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let admin = srv.user("root", true).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    for path in ["/api/v1/admin/overview", "/api/v1/admin/storage", "/api/v1/admin/health", "/api/v1/admin/jobs"] {
        assert_eq!(owner.get(path).await.0, 403, "{path}");
    }
    assert_eq!(owner.post("/api/v1/admin/storage/scan", json!({})).await.0, 403);

    // a pushed repository is measured after the push
    let work = srv.work_dir("adm");
    seed_repo(&work).await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "main"]).await);
    wait_jobs(&srv.state).await;

    let o = admin.ok_get("/api/v1/admin/overview").await;
    assert_eq!((o["counts"]["users_active"].as_i64(), o["counts"]["projects"].as_i64()), (Some(2), Some(1)), "{o}");
    assert_eq!(o["counts"]["groups"], 2);
    assert_eq!(o["counts"]["users_admins"], 1);
    assert_eq!(o["ci"]["pipelines_per_day"].as_array().unwrap().len(), 30);

    let s = admin.ok_get("/api/v1/admin/storage").await;
    let repo = s["kinds"]["repositories"].as_i64().unwrap();
    assert!(repo > 0, "{s}");
    assert_eq!(s["projects"][0]["project_id"], project);
    assert_eq!(s["projects"][0]["full_path"], "acme/platform/api");
    assert_eq!(s["projects"][0]["repository"], repo);
    assert_eq!(s["namespaces"][0]["full_path"], "acme", "top-level groups: {s}");
    assert_eq!(s["repositories_unmeasured"], 0);
    assert!(s["scan"].is_null());

    // the blob store, listed in the background; one scan at a time
    srv.state.blobs.put_bytes("uploads/x/y.txt", bytes::Bytes::from_static(b"hello")).await.unwrap();
    admin.ok_post("/api/v1/admin/storage/scan", json!({})).await;
    wait_jobs(&srv.state).await;
    let s = admin.ok_get("/api/v1/admin/storage").await;
    let scan = &s["scan"];
    assert_eq!(scan["complete"], true, "{scan}");
    let up = scan["prefixes"].as_array().unwrap().iter().find(|p| p["prefix"] == "uploads").unwrap_or_else(|| panic!("{scan}"));
    assert_eq!((up["objects"].as_i64(), up["bytes"].as_i64()), (Some(1), Some(5)));

    // health: every part answers
    let h = admin.ok_get("/api/v1/admin/health").await;
    let status =
        |n: &str| h["checks"].as_array().unwrap().iter().find(|c| c["name"] == n).unwrap_or_else(|| panic!("{h}"))["status"].clone();
    assert_eq!(status("Database"), "ok");
    assert_eq!(status("Blob store"), "ok");
    assert_eq!(status("Git"), "ok");
    assert_eq!(status("Email"), "ok", "the tests' in-memory mailer");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_scan_reports_what_nothing_references(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let admin = srv.user("root", true).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let db = &srv.state.db;
    let sql = |q: &'static str| sqlx::query(q);
    let (oid_used, oid_unused, oid_gone) = ("a".repeat(64), "b".repeat(64), "c".repeat(64));
    // what the database accounts for
    for oid in [&oid_used, &oid_unused] {
        sql("INSERT INTO lfs_objects (oid, size) VALUES ($1, 2)").bind(oid).execute(db).await.unwrap();
    }
    sql("INSERT INTO lfs_objects_projects (project_id, oid) VALUES ($1, $2)").bind(project).bind(&oid_used).execute(db).await.unwrap();
    sql("INSERT INTO uploads (project_id, secret, filename, size, content_type, blob_key) VALUES ($1, 's', 'f', 2, 'text/plain', 'uploads/1/kept')")
        .bind(project)
        .execute(db)
        .await
        .unwrap();
    sql("UPDATE projects SET avatar_at = now() WHERE id = $1").bind(project).execute(db).await.unwrap();
    sql("INSERT INTO blob_deletions (blob_key) VALUES ('ci/artifacts/9/9/queued'), ('misc/queued')").execute(db).await.unwrap();
    sql("INSERT INTO ci_caches (project_id, key, blob_key, size, sha256) VALUES ($1, 'npm', 'ci/caches/1/kept', 2, '00')")
        .bind(project)
        .execute(db)
        .await
        .unwrap();
    // one action the server has a copy of, one whose copy was dropped
    let action = "https://code.example.com/actions/checkout";
    sql("INSERT INTO ci_action_repos (url, sha, bytes) VALUES ($1, 'aa11', 2), ($1, 'bb22', NULL)").bind(action).execute(db).await.unwrap();
    let action_key = |sha: &str| forgust_server::ci::actions::store_key(action, sha);

    // the bucket: old objects (a day and more), and a recent one
    let dir = srv.state.cfg.blobs_dir();
    let put = |key: &str, old: bool| {
        let p = dir.join(key);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, b"xy").unwrap();
        if old {
            let then = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 86400);
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(then).unwrap();
        }
    };
    let kept = [
        format!("lfs/aa/aa/{oid_used}"),
        "uploads/1/kept".into(),
        format!("avatars/project/{project}.png"),
        "ci/artifacts/9/9/queued".into(),
        "ci/caches/1/kept".into(),
        action_key("aa11"),
        "misc/queued".into(),
    ];
    for k in &kept {
        put(k, true);
    }
    let recent = ["uploads/1/recent", "ci/caches/1/recent"];
    for k in recent {
        put(k, false);
    }
    let gone = [
        ("lfs", format!("lfs/cc/cc/{oid_gone}")),
        ("lfs_unused", format!("lfs/bb/bb/{oid_unused}")),
        ("registry", format!("registry/blobs/sha256/{}", "d".repeat(64))),
        ("registry_uploads", "registry/uploads/6f1c2a52-6e3b-4b1f-9a51-0c6a2a7e1f00/0".into()),
        ("ci", "ci/traces/9/8.log".into()),
        ("ci", "ci/caches/1/lost".into()),
        ("ci", action_key("bb22")),
        ("packages", "packages/1/lost".into()),
        ("uploads", "uploads/1/lost".into()),
        ("avatars", "avatars/user/987654.png".into()),
        ("tmp", "tmp/lfs-x-y".into()),
        ("unrecognized", "misc/thing".into()),
    ];
    for (_, k) in &gone {
        put(k, true);
    }

    admin.ok_post("/api/v1/admin/storage/scan", json!({})).await;
    wait_jobs(&srv.state).await;
    let s = admin.ok_get("/api/v1/admin/storage").await;
    // the total counts every kind, CI caches too
    assert_eq!(s["kinds"]["ci_caches"], 2, "{s}");
    let kinds: i64 = s["kinds"].as_object().unwrap().values().map(|v| v.as_i64().unwrap()).sum();
    assert_eq!(s["total"].as_i64().unwrap(), kinds + s["code_index"]["bytes"].as_i64().unwrap_or(0), "{s}");
    let scan = s["scan"].clone();
    assert_eq!(scan["complete"], true, "{scan}");
    let orphans = scan["orphans"].as_array().unwrap();
    for (family, key) in &gone {
        let g = orphans.iter().find(|g| g["family"] == *family).unwrap_or_else(|| panic!("{family}: {scan}"));
        let n = gone.iter().filter(|(f, _)| f == family).count() as i64;
        assert_eq!((g["objects"].as_i64(), g["bytes"].as_i64()), (Some(n), Some(2 * n)), "{family}: {g}");
        assert!(g["sample"].as_array().unwrap().contains(&json!(key)), "{key}: {g}");
    }
    let families: std::collections::HashSet<_> = gone.iter().map(|(f, _)| f).collect();
    assert_eq!(orphans.len(), families.len(), "nothing else: {scan}");
    let listed = scan.to_string();
    for k in kept.iter().map(String::as_str).chain(recent) {
        assert!(!listed.contains(k), "{k} is accounted for: {scan}");
    }

    // an avatar goes with its project (it used to stay behind)
    let (s, b) = owner.delete(&format!("/api/v1/projects/{project}")).await;
    assert!(s < 300, "{s} {b}");
    wait_jobs(&srv.state).await;
    let queued: Vec<String> = sqlx::query_scalar("SELECT blob_key FROM blob_deletions").fetch_all(db).await.unwrap();
    let avatar = format!("avatars/project/{project}.png");
    assert!(queued.contains(&avatar) || !dir.join(&avatar).exists(), "{queued:?}");
}

/// A blob that can't be deleted stays queued, and holds back none of the others.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_failed_deletion_is_tried_again(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let db = &srv.state.db;
    let dir = srv.state.cfg.blobs_dir();
    // folders in the place of files: the store refuses to delete them. As many as
    // stop a turn (5) and one more, all before the one that can go
    let stuck: Vec<String> = (0..6).map(|n| format!("uploads/1/stuck{n}")).collect();
    for k in &stuck {
        std::fs::create_dir_all(dir.join(k).join("inside")).unwrap();
    }
    std::fs::write(dir.join("uploads/1/fine"), b"xy").unwrap();
    for k in stuck.iter().map(String::as_str).chain(["uploads/1/fine"]) {
        sqlx::query("INSERT INTO blob_deletions (blob_key) VALUES ($1)").bind(k).execute(db).await.unwrap();
    }
    let queued =
        || async { sqlx::query_scalar::<_, String>("SELECT blob_key FROM blob_deletions ORDER BY blob_key").fetch_all(db).await.unwrap() };
    let drain = || forgust_server::services::uploads::drain_deletions(&srv.state);

    drain().await.unwrap();
    assert!(dir.join("uploads/1/fine").exists(), "the turn stopped before it");
    drain().await.unwrap();
    assert!(!dir.join("uploads/1/fine").exists());
    assert_eq!(queued().await, stuck);

    for k in &stuck {
        std::fs::remove_dir_all(dir.join(k)).unwrap();
        std::fs::write(dir.join(k), b"xy").unwrap();
    }
    drain().await.unwrap();
    assert!(stuck.iter().all(|k| !dir.join(k).exists()));
    assert!(queued().await.is_empty());
}

/// The server stopped during a scan: it doesn't read as running for ever.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn an_interrupted_scan_ends(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let admin = srv.user("root", true).await;
    let started = |ago: &'static str| {
        sqlx::query("INSERT INTO admin_blob_scans (id, started_at) VALUES (true, now() - $1::interval) ON CONFLICT (id) DO UPDATE SET started_at = excluded.started_at")
            .bind(ago)
            .execute(&srv.state.db)
    };
    started("10 minutes").await.unwrap();
    let scan = admin.ok_get("/api/v1/admin/storage").await["scan"].clone();
    assert!(scan["finished_at"].is_null() && scan["error"].is_null(), "still running: {scan}");
    assert_eq!(admin.post("/api/v1/admin/storage/scan", json!({})).await.0, 409);

    started("2 hours").await.unwrap();
    let scan = admin.ok_get("/api/v1/admin/storage").await["scan"].clone();
    assert!(scan["finished_at"].is_string(), "{scan}");
    assert_eq!((&scan["complete"], &scan["error"]), (&json!(false), &json!("the scan was interrupted")));
    admin.ok_post("/api/v1/admin/storage/scan", json!({})).await;
    wait_jobs(&srv.state).await;
    let scan = admin.ok_get("/api/v1/admin/storage").await["scan"].clone();
    assert_eq!((&scan["complete"], &scan["error"]), (&json!(true), &json!(null)), "{scan}");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn failed_jobs_show_without_secrets(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let admin = srv.user("root", true).await;
    // a job out of attempts, its error carrying a URL with credentials
    sqlx::query("SELECT graphile_worker.add_job('ping', '{}'::json, run_at => now() + interval '1 day', max_attempts => 1)")
        .execute(&srv.state.db)
        .await
        .unwrap();
    sqlx::query("UPDATE graphile_worker._private_jobs SET attempts = 1, last_error = $1 WHERE task_id = (SELECT id FROM graphile_worker._private_tasks WHERE identifier = 'ping')")
        .bind("clone failed: https://oauth2:glpat-secret@gitlab.example.com/a.git\nstack trace")
        .execute(&srv.state.db)
        .await
        .unwrap();
    let j = admin.ok_get("/api/v1/admin/jobs").await;
    let ping = j["queues"].as_array().unwrap().iter().find(|q| q["task"] == "ping").unwrap_or_else(|| panic!("{j}"));
    assert_eq!(ping["failed"], 1);
    assert_eq!(j["failed"][0]["task"], "ping");
    assert_eq!(j["failed"][0]["error"], "clone failed: https://***@gitlab.example.com/a.git");
    assert!(!j.to_string().contains("glpat-secret"));
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn failed_jobs_are_grouped_and_retried_or_dropped_together(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let admin = srv.user("root", true).await;
    let db = &srv.state.db;
    // three jobs out of attempts: two whose data could not be read, one that failed otherwise
    // (the jobs themselves are well formed: the one retried runs through)
    let add = r#"SELECT (graphile_worker.add_job('ping', '{"marker": "grouped"}'::json, max_attempts => 1, run_at => now() + interval '1 day')).id"#;
    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(sqlx::query_scalar::<_, i64>(add).fetch_one(db).await.unwrap());
    }
    let null = r#"TaskError("Error(\"invalid type: null, expected struct Ping\", line: 0, column: 0)")"#;
    for (id, error) in [(ids[0], null), (ids[1], null), (ids[2], "boom")] {
        sqlx::query("UPDATE graphile_worker._private_jobs SET attempts = 1, last_error = $2 WHERE id = $1")
            .bind(id)
            .bind(error)
            .execute(db)
            .await
            .unwrap();
    }
    let groups = || async { admin.ok_get("/api/v1/admin/jobs").await["failed_groups"].as_array().unwrap().clone() };
    let mut g = groups().await;
    g.sort_by_key(|x| -x["count"].as_i64().unwrap());
    assert_eq!(
        (g.len(), &g[0]["count"], &g[0]["says"], &g[1]["count"], &g[1]["says"]),
        (2, &json!(2), &json!("the job had no data"), &json!(1), &json!("boom"))
    );
    let jobs_check = || async {
        let h = admin.ok_get("/api/v1/admin/health").await;
        h["checks"].as_array().unwrap().iter().find(|c| c["name"] == "Background jobs").unwrap()["detail"].as_str().unwrap().to_string()
    };
    assert!(jobs_check().await.ends_with("3 failed in the last 7 days"), "{}", jobs_check().await);
    // a failure older than a week does not warn any more: fixed since, or forgotten
    sqlx::query("UPDATE graphile_worker._private_jobs SET updated_at = now() - interval '8 days' WHERE id = ANY($1)")
        .bind(&ids)
        .execute(db)
        .await
        .unwrap();
    assert!(!jobs_check().await.contains("failed"), "{}", jobs_check().await);

    // a group dropped or retried whole; another task or key takes nothing
    let (task, nodata, boom) = ("ping", g[0]["key"].as_str().unwrap(), g[1]["key"].as_str().unwrap());
    let done = admin.ok_post("/api/v1/admin/jobs/failed/drop", json!({ "task": "other", "key": nodata })).await;
    assert_eq!(done["count"], 0);
    assert_eq!(admin.ok_post("/api/v1/admin/jobs/failed/drop", json!({ "task": task, "key": nodata })).await["count"], 2);
    assert_eq!(admin.ok_post("/api/v1/admin/jobs/failed/retry", json!({ "task": task, "key": boom })).await["count"], 1);
    wait_jobs(&srv.state).await;
    assert_eq!(groups().await, Vec::<serde_json::Value>::new(), "dropped, and the other ran again");
    let audit = admin.ok_get("/api/v1/admin/audit").await.to_string();
    assert!(audit.contains("failed_jobs_dropped") && audit.contains("failed_jobs_retried"), "{audit}");
}

/// A worker counts an attempt as it takes a job: one on its last attempt has not failed while it
/// runs, a first run is no retry, and a backup that runs is said to.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_job_on_its_last_attempt_runs_until_its_worker_lets_go(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let admin = srv.user("root", true).await;
    let db = &srv.state.db;
    // run_at ahead: the worker of the test leaves them alone
    let add = "SELECT (graphile_worker.add_job($1, '{}'::json, max_attempts => $2, run_at => now() + interval '1 day')).id";
    let mut ids = Vec::new();
    for (task, max) in [("backup", 1), ("ping", 1), ("ping", 25), ("ping", 25), ("ping", 25)] {
        ids.push(sqlx::query_scalar::<_, i64>(add).bind(task).bind(max).fetch_one(db).await.unwrap());
    }
    let set = |id: i64, attempts: i16, held: bool| {
        sqlx::query("UPDATE graphile_worker._private_jobs SET attempts = $2, locked_at = CASE WHEN $3 THEN now() END, locked_by = CASE WHEN $3 THEN 'test' END WHERE id = $1")
            .bind(id)
            .bind(attempts)
            .bind(held)
            .execute(db)
    };
    // held: the backup and a ping on their only attempt, a ping on its first of 25; then one that
    // failed once and waits; the last never ran
    for (id, attempts, held) in [(ids[0], 1, true), (ids[1], 1, true), (ids[2], 1, true), (ids[3], 1, false)] {
        set(id, attempts, held).await.unwrap();
    }
    let j = admin.ok_get("/api/v1/admin/jobs").await;
    let of = |j: &serde_json::Value, task: &str| {
        let q = j["queues"].as_array().unwrap().iter().find(|q| q["task"] == task).unwrap_or_else(|| panic!("{j}")).clone();
        ["queued", "running", "retrying", "failed"].map(|k| q[k].as_i64().unwrap())
    };
    assert_eq!(of(&j, "ping"), [1, 2, 1, 0], "{j}");
    assert_eq!(of(&j, "backup"), [0, 1, 0, 0], "{j}");
    assert_eq!((&j["failed"], &j["failed_groups"]), (&json!([]), &json!([])));
    assert_eq!(admin.ok_get("/api/v1/admin/backups").await["running"], true);
    let health = admin.ok_get("/api/v1/admin/health").await.to_string();
    assert!(!health.contains("failed in the last 7 days") && !health.contains("the last one failed"), "{health}");

    // let go on its last attempt: now it failed
    set(ids[0], 1, false).await.unwrap();
    let j = admin.ok_get("/api/v1/admin/jobs").await;
    assert_eq!(of(&j, "backup"), [0, 0, 0, 1], "{j}");
    assert_eq!(j["failed_groups"][0]["task"], "backup");
    assert_eq!(admin.ok_get("/api/v1/admin/backups").await["running"], false);

    // what runs on its own says when, what does not says nothing
    let tasks = admin.ok_get("/api/v1/admin/tasks").await;
    let schedule = |t: &str| tasks.as_array().unwrap().iter().find(|x| x["task"] == t).unwrap()["schedule"].clone();
    assert_eq!((schedule("mirror_sweep"), schedule("reindex_code")), (json!("*/5 * * * *"), json!(null)));
}

/// Slice 2: actions on people, jobs, scheduled tasks, the banner.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn admin_actions(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let admin = srv.user("root", true).await;
    let rita = srv.user("rita", false).await;
    let rid = rita.ok_get("/api/v1/user").await["id"].as_i64().unwrap();
    let u = format!("/api/v1/admin/users/{rid}");
    let find = |list: &serde_json::Value| list.as_array().unwrap().iter().find(|x| x["username"] == "rita").cloned();

    // the list: the last sign-in, sessions, tokens; filters
    let tok = rita.ok_post("/api/v1/user/tokens", json!({ "name": "cli", "scopes": ["api"] })).await["token"].as_str().unwrap().to_string();
    let r = find(&admin.ok_get("/api/v1/admin/users").await).unwrap();
    assert!(r["last_sign_in_at"].is_string(), "{r}");
    assert_eq!((r["sessions"].as_i64(), r["tokens"].as_i64()), (Some(1), Some(1)), "{r}");
    assert_eq!(admin.ok_get("/api/v1/admin/users?filter=admins").await.as_array().unwrap().len(), 1);
    assert!(find(&admin.ok_get("/api/v1/admin/users?filter=external").await).is_none());
    assert_eq!(rita.get("/api/v1/admin/users").await.0, 403);

    // external: not for administrators
    assert_eq!(admin.put(&u, json!({ "is_external": true })).await.0, 200);
    assert!(find(&admin.ok_get("/api/v1/admin/users?filter=external").await).is_some());
    let root_id = admin.ok_get("/api/v1/user").await["id"].as_i64().unwrap();
    assert_eq!(admin.put(&format!("/api/v1/admin/users/{root_id}"), json!({ "is_external": true })).await.0, 400);

    // two-factor reset, tokens revoked, sessions ended
    sqlx::query("UPDATE users SET totp_enabled = true WHERE id = $1").bind(rid).execute(&srv.state.db).await.unwrap();
    admin.ok_post(&format!("{u}/reset_two_factor"), json!({})).await;
    assert_eq!(find(&admin.ok_get("/api/v1/admin/users").await).unwrap()["two_factor_enabled"], false);
    assert_eq!(admin.ok_post(&format!("{u}/revoke_tokens"), json!({})).await["revoked"], 1);
    assert_eq!(Client::with_token(&srv.base, &tok).get("/api/v1/user").await.0, 401);
    admin.ok_post(&format!("{u}/sign_out"), json!({})).await;
    assert_eq!(rita.get("/api/v1/user").await.0, 401);
    assert_eq!(admin.post(&format!("/api/v1/admin/users/{root_id}/sign_out"), json!({})).await.0, 400, "not yourself");

    // confirmation: only for an address waiting for it
    assert_eq!(admin.post(&format!("{u}/resend_confirmation"), json!({})).await.0, 409);
    sqlx::query("UPDATE users SET email_verified_at = NULL WHERE id = $1").bind(rid).execute(&srv.state.db).await.unwrap();
    admin.ok_post(&format!("{u}/resend_confirmation"), json!({})).await;
    wait_jobs(&srv.state).await;
    assert!(srv.state.mailer.sent().iter().any(|m| m.to == vec!["rita@example.com".to_string()] && m.subject.contains("Confirm")));

    // an administrator vouches for an address: confirmed with no link, or changed (confirmed too)
    let confirm = format!("{u}/confirm_email");
    assert_eq!(admin.post(&confirm, json!({ "email": "other@example.com" })).await.0, 409, "not the address they have now");
    admin.ok_post(&confirm, json!({ "email": "rita@example.com" })).await;
    assert_eq!(find(&admin.ok_get("/api/v1/admin/users").await).unwrap()["email_verified"], true);
    assert_eq!(admin.post(&confirm, json!({ "email": "rita@example.com" })).await.0, 409);
    assert_eq!(admin.put(&u, json!({ "email": "not-an-address" })).await.0, 400);
    assert_eq!(admin.put(&u, json!({ "email": "root@example.com" })).await.0, 409, "someone else's");
    sqlx::query("UPDATE users SET email_verified_at = NULL, unconfirmed_email = 'waiting@example.com' WHERE id = $1")
        .bind(rid)
        .execute(&srv.state.db)
        .await
        .unwrap();
    let (code, body) = admin.put(&u, json!({ "email": "rita@new.example" })).await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(body["email"], "rita@new.example");
    assert_eq!(body["email_verified"], true);
    assert!(body["unconfirmed_email"].is_null(), "{body}");
    wait_jobs(&srv.state).await;
    assert!(srv.state.mailer.sent().iter().any(|m| m.to == vec!["rita@example.com".to_string()] && m.subject.contains("was changed")));

    // failed jobs: retried (it runs again) or dropped; not running ones
    let add = r#"SELECT (graphile_worker.add_job('ping', '{"marker": "admin-test"}'::json, max_attempts => 1, run_at => now() + interval '1 day')).id"#;
    let a: i64 = sqlx::query_scalar(add).fetch_one(&srv.state.db).await.unwrap();
    let b: i64 = sqlx::query_scalar(add).fetch_one(&srv.state.db).await.unwrap();
    assert_eq!(admin.post(&format!("/api/v1/admin/jobs/{a}/retry"), json!({})).await.0, 409, "not failed");
    sqlx::query("UPDATE graphile_worker._private_jobs SET attempts = 1, last_error = 'boom' WHERE id = ANY($1)")
        .bind(vec![a, b])
        .execute(&srv.state.db)
        .await
        .unwrap();
    admin.ok_post(&format!("/api/v1/admin/jobs/{a}/retry"), json!({})).await;
    assert_eq!(admin.delete(&format!("/api/v1/admin/jobs/{b}")).await.0, 204);
    wait_jobs(&srv.state).await;
    let jobs = admin.ok_get("/api/v1/admin/jobs").await;
    assert!(jobs["failed"].as_array().unwrap().is_empty(), "a ran again, b is gone: {jobs}");

    // scheduled tasks run now
    assert!(admin.ok_get("/api/v1/admin/tasks").await.as_array().unwrap().iter().any(|t| t["task"] == "ci_sweep"));
    for t in ["cleanup", "measure_repositories", "ci_sweep", "maintenance_sweep", "mirror_sweep", "refresh_project_metrics"] {
        admin.ok_post(&format!("/api/v1/admin/tasks/{t}"), json!({})).await;
    }
    wait_jobs(&srv.state).await;
    let jobs = admin.ok_get("/api/v1/admin/jobs").await;
    assert!(jobs["failed"].as_array().unwrap().is_empty(), "the tasks ran: {jobs}");
    assert_eq!(admin.post("/api/v1/admin/tasks/drop_database", json!({})).await.0, 404);
    // a test email leaves at once (here: into the tests' in-memory mailer)
    admin.ok_post("/api/v1/admin/health/email", json!({})).await;
    assert!(srv.state.mailer.sent().iter().any(|m| m.subject == "Forgust test email"));

    // the banner: everyone sees it, signed out too, until it ends
    let anon = Client::new(&srv.base);
    assert!(anon.ok_get("/api/v1/banner").await.is_null());
    assert_eq!(admin.put("/api/v1/admin/banner", json!({ "text": "two\nlines", "tone": "info", "until": null })).await.0, 400);
    assert_eq!(rita.put("/api/v1/admin/banner", json!({ "text": "x", "tone": "info", "until": null })).await.0, 401, "signed out above");
    assert_eq!(
        admin.put("/api/v1/admin/banner", json!({ "text": "Maintenance at 18:00 <b>UTC</b>", "tone": "warn", "until": null })).await.0,
        200
    );
    let b = anon.ok_get("/api/v1/banner").await;
    assert_eq!((b["text"].as_str(), b["tone"].as_str()), (Some("Maintenance at 18:00 <b>UTC</b>"), Some("warn")), "stored as text");
    assert_eq!(admin.put("/api/v1/admin/banner", json!({ "text": "old", "tone": "info", "until": "2020-01-01T00:00:00Z" })).await.0, 200);
    assert!(anon.ok_get("/api/v1/banner").await.is_null(), "ended");
    assert_eq!(admin.ok_get("/api/v1/admin/banner").await["text"], "old");
}

/// Slice 2b: every project and group, repacking, backups.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn projects_groups_and_backups(pool: sqlx::PgPool) {
    let pg = (std::env::var("FORGUST_TEST_PG_DUMP"), std::env::var("FORGUST_TEST_PG_URL"));
    let db_name: String = sqlx::query_scalar("SELECT current_database()").fetch_one(&pool).await.unwrap();
    let dump = pg.0.clone();
    let srv = TestServer::start_with(pool, move |c| {
        if let Ok(d) = dump {
            c.backup.pg_dump = d;
        }
    })
    .await;
    let admin = srv.user("root", true).await;
    let owner = srv.user("olivia", false).await;
    let (org, _sub, project) = org_project(&owner).await;
    owner.ok_post("/api/v1/projects", json!({ "name": "Zeta", "path": "zeta", "namespace_id": org })).await;
    let work = srv.work_dir("pb");
    seed_repo(&work).await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "main"]).await);
    wait_jobs(&srv.state).await;

    assert_eq!(owner.get("/api/v1/admin/projects").await.0, 403);
    let by_size = admin.ok_get("/api/v1/admin/projects?sort=size").await;
    assert_eq!(by_size[0]["full_path"], "acme/platform/api", "{by_size}");
    assert!(by_size[0]["total"].as_i64().unwrap() > 0);
    let by_name = admin.ok_get("/api/v1/admin/projects?sort=name").await;
    assert_eq!(by_name[1]["full_path"], "acme/zeta");
    assert_eq!(admin.ok_get("/api/v1/admin/projects?search=zet").await.as_array().unwrap().len(), 1);
    let groups = admin.ok_get("/api/v1/admin/groups").await;
    let acme = groups.as_array().unwrap().iter().find(|g| g["full_path"] == "acme").unwrap();
    assert_eq!((acme["projects"].as_i64(), acme["subgroups"].as_i64(), acme["members"].as_i64()), (Some(2), Some(1), Some(1)), "{acme}");
    admin.ok_post(&format!("/api/v1/admin/projects/{project}/maintenance"), json!({})).await;

    // backups: the database and the repositories, listed, deleted
    assert_eq!(admin.delete("/api/v1/admin/backups/..%2Fdata").await.0, 404);
    if let (Ok(_), Ok(url)) = pg {
        // SAFETY: only this test in this binary reads the variable.
        unsafe { std::env::set_var("FORGUST_BACKUP_DATABASE_URL", format!("{url}/{db_name}")) };
        admin.ok_post("/api/v1/admin/backups", json!({})).await;
        wait_jobs(&srv.state).await;
        let b = admin.ok_get("/api/v1/admin/backups").await;
        assert_eq!(b["running"], false);
        let first = &b["backups"][0];
        assert_eq!((first["complete"].as_bool(), first["repositories"].as_i64()), (Some(true), Some(2)), "{b}");
        assert!(first["bytes"].as_u64().unwrap() > 0);
        let name = first["name"].as_str().unwrap();
        assert_eq!(admin.delete(&format!("/api/v1/admin/backups/{name}")).await.0, 204);
        assert!(admin.ok_get("/api/v1/admin/backups").await["backups"].as_array().unwrap().is_empty());
    } else {
        eprintln!("backup itself not run: FORGUST_TEST_PG_DUMP / FORGUST_TEST_PG_URL not set");
    }
}

/// Slice 3: deleting a person. Their work stays without its author.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn deleting_a_user(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let admin = srv.user("root", true).await;
    let owner = srv.user("olivia", false).await;
    let dave = srv.user("dave", false).await;
    let did = dave.ok_get("/api/v1/user").await["id"].as_i64().unwrap();
    let (_org, _sub, project) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    let issue = dave.ok_post(&format!("/api/v1/projects/{project}/issues"), json!({ "title": "From dave" })).await;
    let solo = dave.ok_post("/api/v1/groups", json!({ "name": "Solo", "path": "solo" })).await["id"].as_i64().unwrap();
    let mine = dave.ok_post("/api/v1/projects", json!({ "name": "Mine", "path": "mine" })).await["id"].as_i64().unwrap();
    let u = format!("/api/v1/admin/users/{did}");

    assert_eq!(owner.delete(&u).await.0, 403);
    let root_id = admin.ok_get("/api/v1/user").await["id"].as_i64().unwrap();
    assert_eq!(admin.delete(&format!("/api/v1/admin/users/{root_id}")).await.0, 400, "not yourself");
    // the only Owner of a group: someone else first
    let (s, b) = admin.delete(&u).await;
    assert_eq!(s, 409);
    assert!(b.to_string().contains("only Owner of solo"), "{b}");
    dave.ok_post(&format!("/api/v1/groups/{solo}/members"), json!({ "username": "olivia", "access_level": "owner" })).await;
    // personal projects: transferred, or deleted with the account
    let (s, b) = admin.delete(&u).await;
    assert_eq!(s, 409);
    assert!(b.to_string().contains("dave/mine"), "{b}");
    let (s, r) = admin.delete(&format!("{u}?delete_projects=true")).await;
    assert_eq!(s, 200, "{r}");
    assert_eq!((r["deleted"].as_str(), r["projects_deleted"].as_i64()), (Some("dave"), Some(1)));

    // gone: their session, their project, their name is free again
    assert_eq!(dave.get("/api/v1/user").await.0, 401);
    assert_eq!(admin.get(&format!("/api/v1/projects/{mine}")).await.0, 404);
    assert_eq!(admin.get("/api/v1/users/dave").await.0, 404);
    let again = srv.user("dave", false).await;
    again.ok_post("/api/v1/projects", json!({ "name": "Mine", "path": "mine" })).await;
    // what they wrote stays, without its author; the group keeps its other Owner
    let i = owner.ok_get(&format!("/api/v1/projects/{project}/issues/{}", issue["iid"])).await;
    assert_eq!(i["title"], "From dave");
    assert!(i["author_username"].is_null(), "{i}");
    assert_eq!(owner.get(&format!("/api/v1/groups/{solo}")).await.0, 200);
    let audit = admin.ok_get("/api/v1/admin/audit").await.to_string();
    assert!(audit.contains("user_deleted"), "{audit}");
}

/// Slice 3c: an administrator signs in as someone else, audited, without
/// minting credentials, then comes back.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn impersonation(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let admin = srv.user("root", true).await;
    let other_admin = srv.user("ada", true).await;
    let owner = srv.user("olivia", false).await;
    let dave = srv.user("dave", false).await;
    let did = dave.ok_get("/api/v1/user").await["id"].as_i64().unwrap();
    let ada = other_admin.ok_get("/api/v1/user").await["id"].as_i64().unwrap();
    let (_org, _sub, project) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/members"), json!({ "username": "dave", "access_level": "maintainer" })).await;

    assert_eq!(owner.post(&format!("/api/v1/admin/users/{did}/impersonate"), json!({})).await.0, 403);
    assert_eq!(admin.post(&format!("/api/v1/admin/users/{ada}/impersonate"), json!({})).await.0, 400, "not an admin");
    let tok = admin.ok_post("/api/v1/user/tokens", json!({ "name": "t", "scopes": ["api"] })).await["token"].as_str().unwrap().to_string();
    assert_eq!(
        Client::with_token(&srv.base, &tok).post(&format!("/api/v1/admin/users/{did}/impersonate"), json!({})).await.0,
        403,
        "a browser session only"
    );

    // signed in as dave: the session says so; the admin's own session ended
    let old = admin.clone();
    let resp = admin.req(reqwest::Method::POST, &format!("/api/v1/admin/users/{did}/impersonate")).json(&json!({})).send().await.unwrap();
    let mut as_dave = admin.clone();
    let r = as_dave.take_session(resp).await;
    assert_eq!(r["impersonating"], "dave");
    let s = as_dave.ok_get("/api/v1/session").await;
    as_dave.csrf = Some(s["csrf_token"].as_str().unwrap().into());
    assert_eq!((s["user"]["username"].as_str(), s["impersonator"]["username"].as_str()), (Some("dave"), Some("root")));
    assert_eq!(old.get("/api/v1/user").await.0, 401);

    // dave's rights, audited as the admin's
    let issue = as_dave.ok_post(&format!("/api/v1/projects/{project}/issues"), json!({ "title": "Checked as dave" })).await;
    assert_eq!(issue["author_username"], "dave");
    // nothing that outlives the impersonation, nothing about the account
    for (path, body) in [
        ("/api/v1/user/tokens".to_string(), json!({ "name": "x", "scopes": ["api"] })),
        (
            "/api/v1/user/keys".to_string(),
            json!({ "title": "k", "key": "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl x" }),
        ),
        (format!("/api/v1/projects/{project}/deploy_tokens"), json!({ "name": "d", "scopes": ["read_repository"] })),
        (format!("/api/v1/projects/{project}/access_tokens"), json!({ "name": "b", "access_level": "developer", "scopes": ["api"] })),
        (format!("/api/v1/projects/{project}/runners"), json!({ "description": "r" })),
        ("/api/v1/user/webauthn/register/start".to_string(), json!({ "kind": "passkey", "password": "" })),
        ("/api/v1/user/webauthn/1/remove".to_string(), json!({ "password": "" })),
    ] {
        let (st, b) = as_dave.post(&path, body).await;
        assert_eq!(st, 403, "POST {path} while impersonating: {b}");
    }
    assert_eq!(as_dave.put("/api/v1/user", json!({ "name": "Hacked", "email": "evil@example.com" })).await.0, 403);
    assert_eq!(as_dave.put("/api/v1/user/password", json!({ "current": "x", "new": "whatever-long-1" })).await.0, 403);
    assert_eq!(as_dave.get("/api/v1/admin/users").await.0, 403, "dave is no admin");
    // nor dave's sessions; dave sees the administrator's among his (and could end it)
    assert_eq!(as_dave.get("/api/v1/user/sessions").await.0, 403);
    assert_eq!(as_dave.delete("/api/v1/user/sessions").await.0, 403);
    let theirs = dave.ok_get("/api/v1/user/sessions").await;
    assert_eq!(theirs.as_array().unwrap().iter().filter(|s| s["impersonator_id"].is_i64()).count(), 1, "{theirs}");

    // every change made meanwhile is audited, with the admin
    let audit = other_admin.ok_get("/api/v1/admin/audit").await;
    assert!(
        audit.as_array().unwrap().iter().any(|e| e["action"] == "impersonated_request"
            && e["details"]["path"] == "/api/v1/projects/{id}/issues"
            && e["details"]["method"] == "POST"),
        "{audit}"
    );

    // back as root, in a new session
    let resp = as_dave.req(reqwest::Method::POST, "/api/v1/auth/stop_impersonating").json(&json!({})).send().await.unwrap();
    let mut back = as_dave.clone();
    assert_eq!(back.take_session(resp).await["back_as"], "root");
    let s = back.ok_get("/api/v1/session").await;
    back.csrf = Some(s["csrf_token"].as_str().unwrap().into());
    assert_eq!((s["user"]["username"].as_str(), s["impersonator"].is_null()), (Some("root"), true));
    assert_eq!(as_dave.get("/api/v1/user").await.0, 401, "the impersonation session is gone");
    let audit = back.ok_get("/api/v1/admin/audit").await;
    let root_id = back.ok_get("/api/v1/user").await["id"].as_i64().unwrap();
    // that session is no fresh sign-in (changes needing one ask again)
    let fresh: bool = sqlx::query_scalar("SELECT max(authenticated_at) > now() - interval '10 minutes' FROM sessions WHERE user_id = $1")
        .bind(root_id)
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert!(!fresh);
    let started = audit.as_array().unwrap().iter().find(|e| e["action"] == "impersonation_started").unwrap();
    assert_eq!(started["target_id"], did);
    let stopped = audit.as_array().unwrap().iter().find(|e| e["action"] == "impersonation_stopped").unwrap();
    assert_eq!(stopped["details"]["impersonated_by"], root_id, "{stopped}");
}

/// An impersonation ends when its administrator stops being one.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn impersonation_ends_with_the_admins_rights(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let admin = srv.user("root", true).await;
    let other = srv.user("ada", true).await;
    let dave = srv.user("dave", false).await;
    let did = dave.ok_get("/api/v1/user").await["id"].as_i64().unwrap();
    let root_id = admin.ok_get("/api/v1/user").await["id"].as_i64().unwrap();
    let resp = admin.req(reqwest::Method::POST, &format!("/api/v1/admin/users/{did}/impersonate")).json(&json!({})).send().await.unwrap();
    let mut as_dave = admin.clone();
    as_dave.take_session(resp).await;
    assert_eq!(as_dave.ok_get("/api/v1/user").await["username"], "dave");
    // another admin takes root's rights away: the impersonation stops working
    assert_eq!(other.put(&format!("/api/v1/admin/users/{root_id}"), json!({ "is_admin": false })).await.0, 200);
    assert_eq!(as_dave.get("/api/v1/user").await.0, 401);
}

/// An administrator's token reaches the admin API only with `admin_mode`
/// (an `api` token handed to some application must not create admins), and
/// tokens never mint lasting credentials (deploy keys, runners).
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn tokens_need_admin_mode_and_cannot_mint_credentials(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let admin = srv.user("root", true).await;
    let user = srv.user("ursula", false).await;
    let tok = |c: &Client, scopes: serde_json::Value| {
        let c = c.clone();
        async move { c.ok_post("/api/v1/user/tokens", json!({ "name": "t", "scopes": scopes })).await["token"].as_str().unwrap().to_string() }
    };
    let api_token = tok(&admin, json!(["api"])).await;
    let api = Client::with_token(&srv.base, &api_token);
    let new_admin = json!({ "username": "eve", "email": "eve@example.com", "name": "", "password": "eve-password-123", "is_admin": true });
    assert_eq!(api.post("/api/v1/admin/users", new_admin.clone()).await.0, 403);
    assert_eq!(api.get("/api/v1/admin/users").await.0, 403);
    let admin_mode_token = tok(&admin, json!(["api", "admin_mode"])).await;
    let admin_mode = Client::with_token(&srv.base, &admin_mode_token);
    admin_mode.ok_post("/api/v1/admin/users", new_admin).await;
    assert_eq!(
        user.post("/api/v1/user/tokens", json!({ "name": "t", "scopes": ["api", "admin_mode"] })).await.0,
        400,
        "admin_mode is for administrators"
    );

    let p = user.ok_post("/api/v1/projects", json!({ "name": "P", "path": "p", "visibility": "private" })).await["id"].as_i64().unwrap();
    // nor do an administrator's other tokens get Owner on every project
    assert_eq!(api.get(&format!("/api/v1/projects/{p}")).await.0, 404, "an api token: the administrator's memberships only");
    assert_eq!(api.delete(&format!("/api/v1/projects/{p}")).await.0, 404);
    admin_mode.ok_get(&format!("/api/v1/projects/{p}")).await;
    admin.ok_get(&format!("/api/v1/projects/{p}")).await;
    // over git too: an api token reads only what the administrator is a member of
    let probe = srv.work_dir("admin-git");
    assert!(!git(&probe, &["ls-remote", &srv.http_url_token(&api_token, "ursula/p")]).await.ok, "an api token");
    assert!(git(&probe, &["ls-remote", &srv.http_url_token(&admin_mode_token, "ursula/p")]).await.ok, "an admin_mode token");
    let user_api = Client::with_token(&srv.base, &tok(&user, json!(["api"])).await);
    let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl x";
    assert_eq!(
        user_api.post(&format!("/api/v1/projects/{p}/deploy_keys"), json!({ "title": "k", "key": key, "can_push": true })).await.0,
        403
    );
    assert_eq!(
        user_api.post(&format!("/api/v1/projects/{p}/deploy_keys/generate"), json!({ "title": "k", "can_push": true })).await.0,
        403
    );
    assert_eq!(
        user_api.post(&format!("/api/v1/projects/{p}/deploy_tokens"), json!({ "name": "d", "scopes": ["read_repository"] })).await.0,
        403
    );
    assert_eq!(user_api.post(&format!("/api/v1/projects/{p}/runners"), json!({ "description": "r" })).await.0, 403);
    // from the browser session, fine
    let runner = user.ok_post(&format!("/api/v1/projects/{p}/runners"), json!({ "description": "r" })).await;
    // a new token for a runner is a credential too
    let reset = format!("/api/v1/runners/{}/reset_token", runner["id"]);
    assert_eq!(user_api.post(&reset, json!({})).await.0, 403, "not with a token");
    assert_ne!(user.ok_post(&reset, json!({})).await["token"], runner["token"]);
    // nor an instance runner with an administrator's admin_mode token
    assert_eq!(admin_mode.post("/api/v1/admin/runners", json!({ "description": "i" })).await.0, 403);
    admin.ok_post("/api/v1/admin/runners", json!({ "description": "i" })).await;
    // nor change the administrator's own ways in: those need their browser session
    let me = format!("/api/v1/admin/users/{}", admin.ok_get("/api/v1/user").await["id"]);
    assert_eq!(admin_mode.put(&me, json!({ "password": "taken-over-by-a-token-1" })).await.0, 403);
    assert_eq!(admin_mode.put(&me, json!({ "email": "elsewhere@example.com" })).await.0, 403);
    assert_eq!(admin_mode.post(&format!("{me}/reset_two_factor"), json!({})).await.0, 403);
    assert_eq!(admin_mode.post(&format!("{me}/identities"), json!({ "provider": "corp", "subject": "someone-else" })).await.0, 403);
    admin.ok_post(&format!("{me}/reset_two_factor"), json!({})).await;
    let them = format!("/api/v1/admin/users/{}", user.ok_get("/api/v1/user").await["id"]);
    admin_mode.ok_put(&them, json!({ "password": "an-administrator-set-it-1" })).await;
}

/// A deleted project's access tokens stop working: their bots are blocked.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_deleted_projects_access_tokens_stop_working(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let t = owner
        .ok_post(
            &format!("/api/v1/projects/{project}/access_tokens"),
            json!({ "name": "deploy", "access_level": "developer", "scopes": ["api"] }),
        )
        .await;
    let bot = Client::with_token(&srv.base, t["token"].as_str().unwrap());
    assert_eq!(bot.get("/api/v1/user").await.0, 200, "{t}");
    assert_eq!(owner.delete(&format!("/api/v1/projects/{project}")).await.0, 200);
    assert_eq!(bot.get("/api/v1/user").await.0, 401, "the token went with its project");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM members WHERE source_type = 'project' AND source_id = $1")
        .bind(project)
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(left, 0, "no memberships of the deleted project are left");
}

/// A membership with an end date ends on that date (access is materialised,
/// so the cleanup task removes it and recomputes), and so does a share.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn memberships_and_shares_expire(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let temp = srv.user("tim", false).await;
    let (org, _sub, p) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/projects/{p}/members"), json!({ "username": "tim", "access_level": "developer" })).await;
    let other = owner.ok_post("/api/v1/groups", json!({ "name": "Partners", "path": "partners" })).await["id"].as_i64().unwrap();
    let pat = srv.user("pat", false).await;
    owner.ok_post(&format!("/api/v1/groups/{other}/members"), json!({ "username": "pat", "access_level": "developer" })).await;
    owner.ok_post(&format!("/api/v1/groups/{org}/shares"), json!({ "group_id": other, "max_access_level": "reporter" })).await;
    assert_eq!(temp.get(&format!("/api/v1/projects/{p}")).await.0, 200);
    assert_eq!(pat.get(&format!("/api/v1/projects/{p}")).await.0, 200);
    // their end dates pass
    sqlx::query(
        "UPDATE members SET expires_at = now() - interval '1 second' WHERE user_id = (SELECT id FROM users WHERE username = 'tim')",
    )
    .execute(&srv.state.db)
    .await
    .unwrap();
    sqlx::query("UPDATE group_group_links SET expires_at = now() - interval '1 second'").execute(&srv.state.db).await.unwrap();
    let mut conn = srv.state.db.acquire().await.unwrap();
    let ended = forgust_db::members::expire(&mut conn).await.unwrap();
    assert!(ended.len() >= 2, "tim, and the partners group's members: {ended:?}");
    assert_eq!(temp.get(&format!("/api/v1/projects/{p}")).await.0, 404);
    assert_eq!(pat.get(&format!("/api/v1/projects/{p}")).await.0, 404);
    assert!(forgust_db::members::expire(&mut conn).await.unwrap().is_empty(), "once");
}

/// A role changed without an end keeps the one there is (a share's too); null takes it away.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_role_change_keeps_the_end(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    srv.user("tim", false).await;
    let (org, _sub, p) = org_project(&owner).await;
    let other = owner.ok_post("/api/v1/groups", json!({ "name": "Partners", "path": "partners" })).await["id"].as_i64().unwrap();
    for base in [format!("/api/v1/groups/{org}"), format!("/api/v1/projects/{p}")] {
        for (list, who, role) in
            [("members", json!({ "username": "tim" }), "access_level"), ("shares", json!({ "group_id": other }), "max_access_level")]
        {
            let url = format!("{base}/{list}");
            let set = |level: &str, end: Option<serde_json::Value>| {
                let mut b = who.clone();
                b[role] = level.into();
                if let Some(end) = end {
                    b["expires_at"] = end;
                }
                b
            };
            let end = || async {
                let l = owner.ok_get(&url).await;
                let of = |x: &&serde_json::Value| x["username"] == "tim" || x["group_id"] == other;
                l.as_array().unwrap().iter().find(of).unwrap()["expires_at"].clone()
            };
            owner.ok_post(&url, set("reporter", Some("2099-01-01T00:00:00Z".into()))).await;
            owner.ok_post(&url, set("developer", None)).await;
            assert_eq!(end().await, "2099-01-01T00:00:00Z", "{url}");
            owner.ok_post(&url, set("developer", Some(serde_json::Value::Null))).await;
            assert!(end().await.is_null(), "{url}");
        }
    }
}

/// A group keeps an Owner whose access does not end.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_group_keeps_a_lasting_owner(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let temp = srv.user("tim", false).await;
    let (org, sub, _p) = org_project(&owner).await;
    let members = format!("/api/v1/groups/{org}/members");
    let until = |who: &str| json!({ "username": who, "access_level": "owner", "expires_at": "2099-01-01T00:00:00Z" });
    owner.ok_post(&members, until("tim")).await;
    // tim's access ends: olivia neither leaves, nor steps down, nor gets an end
    let olivia = srv.user_id("olivia").await;
    assert_eq!(owner.delete(&format!("{members}/{olivia}")).await.0, 409);
    assert_eq!(owner.post(&members, json!({ "username": "olivia", "access_level": "developer" })).await.0, 409);
    assert_eq!(owner.post(&members, until("olivia")).await.0, 409);

    // Owners with an end, in a group whose organization has one without: their end moves, and they go
    let inner = format!("/api/v1/groups/{sub}/members");
    srv.user("pat", false).await;
    owner.ok_post(&inner, until("tim")).await;
    owner.ok_post(&inner, until("pat")).await;
    owner.ok_post(&inner, json!({ "username": "tim", "access_level": "owner", "expires_at": "2098-01-01T00:00:00Z" })).await;
    assert_eq!(owner.delete(&format!("{inner}/{}", srv.user_id("pat").await)).await.0, 200);
    // the organization's own temporary Owner too, while it keeps olivia
    owner.ok_post(&members, json!({ "username": "tim", "access_level": "owner", "expires_at": "2098-01-01T00:00:00Z" })).await;

    // a group left with such Owners only (before that was refused) keeps the one who ends last
    sqlx::query("UPDATE members SET expires_at = now() - interval '2 hours'").execute(&srv.state.db).await.unwrap();
    sqlx::query("UPDATE members SET expires_at = now() - interval '1 hour' WHERE user_id = $1")
        .bind(srv.user_id("tim").await)
        .execute(&srv.state.db)
        .await
        .unwrap();
    let mut conn = srv.state.db.acquire().await.unwrap();
    forgust_db::members::expire(&mut conn).await.unwrap();
    let left: Vec<(i64, bool)> = sqlx::query_as("SELECT source_id, expires_at IS NULL FROM members WHERE source_type = 'namespace'")
        .fetch_all(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(left, [(org, true)], "the subgroup has the organization's");
    assert_eq!(temp.get(&members).await.0, 200);
    assert_eq!(owner.get(&members).await.0, 404);
}

/// An external user makes no organization, nor turns a group into one.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn external_users_make_no_organization(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let ext = srv.user("ext", false).await;
    let (org, sub, _p) = org_project(&owner).await;
    sqlx::query("UPDATE users SET is_external = true WHERE username = 'ext'").execute(&srv.state.db).await.unwrap();
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "ext", "access_level": "owner" })).await;
    assert_eq!(ext.post("/api/v1/groups", json!({ "name": "Mine", "path": "mine" })).await.0, 403);
    assert_eq!(ext.post(&format!("/api/v1/groups/{sub}/transfer"), json!({ "parent_id": null })).await.0, 403);
    ext.ok_post("/api/v1/groups", json!({ "name": "Under", "path": "under", "parent_id": org })).await;
}

/// A lost secret.key is not replaced once something is sealed with it.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_lost_secret_key_stops_the_start(pool: sqlx::PgPool) {
    use forgust_server::services::data_keys;
    let fresh = |dir: &std::path::Path| {
        let mut c = forgust_server::config::Config::default();
        c.server.data_dir = dir.into();
        c
    };
    let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    data_keys::load(&fresh(first.path()), &pool, None).await.unwrap();
    assert!(first.path().join("secret.key").exists(), "made on the first start");

    let srv = TestServer::start(pool.clone()).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, p) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/projects/{p}/variables"), json!({ "key": "TOKEN", "value": "kept-all-along" })).await;
    let e = data_keys::load(&fresh(second.path()), &pool, None).await.unwrap_err().to_string();
    assert!(e.contains("is missing") && e.contains("forget-secrets"), "{e}");
    assert!(!second.path().join("secret.key").exists());

    // lost for good: what a new key cannot open is listed, then forgotten
    let tess = srv.user("tess", false).await;
    let secret = tess.ok_post("/api/v1/user/two_factor/setup", json!({ "password": password("tess") })).await["secret"].clone();
    let code = totp_code(secret.as_str().unwrap());
    tess.ok_post("/api/v1/user/two_factor/enable", json!({ "code": code, "password": password("tess") })).await;
    assert_eq!(owner.get("/oauth/discovery/keys").await.0, 200);
    sqlx::query(
        "INSERT INTO ci_pipeline_schedules (project_id, description, ref, cron, active, variables_enc)
         VALUES ($1, 'nightly', 'main', '0 0 * * *', true, 'v1:lost')",
    )
    .bind(p)
    .execute(&pool)
    .await
    .unwrap();
    let hooks = format!("/api/v1/projects/{p}/hooks");
    owner.ok_post(&hooks, json!({ "url": "https://8.8.8.8/signed", "secret": "s3cret", "events": ["push"] })).await;
    owner.ok_post(&hooks, json!({ "url": "https://8.8.8.8/plain", "events": ["push"] })).await;
    let new = forgust_server::crypto::SecretBox::from_base64(&forgust_server::crypto::SecretBox::generate_key()).unwrap();
    // entered since, with the new key
    sqlx::query("INSERT INTO ci_variables (project_id, key, value_enc) VALUES ($1, 'NEW', $2)")
        .bind(p)
        .bind(new.encrypt(b"entered since").unwrap())
        .execute(&pool)
        .await
        .unwrap();
    let found = data_keys::unreadable(&pool, &new, false).await.unwrap();
    for what in ["acme/platform/api: CI/CD variable TOKEN", "acme/platform/api: schedule \"nightly\"", "@tess: two-factor", "ci_id_tokens"]
    {
        assert!(found.what.iter().any(|w| w.contains(what)), "{what}: {:?}", found.what);
    }
    assert_eq!(found.readable, 1);
    assert_eq!(data_keys::unreadable(&pool, &new, false).await.unwrap().what, found.what, "only listed so far");
    data_keys::unreadable(&pool, &new, true).await.unwrap();
    let left = data_keys::unreadable(&pool, &new, false).await.unwrap();
    assert!(left.is_empty() && left.readable == 1);
    let (codes, recovery, active): (bool, i64, bool) = sqlx::query_as(
        "SELECT (SELECT totp_enabled FROM users WHERE username = 'tess'), (SELECT count(*) FROM recovery_codes),
                (SELECT active FROM ci_pipeline_schedules)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((codes, recovery, active), (false, 0, false));
    // a webhook sends nothing unsigned, not even what was queued: off until it has another secret
    let list = owner.ok_get(&hooks).await;
    assert_eq!((&list[0]["enabled"], &list[1]["enabled"]), (&json!(false), &json!(true)));
    let id = list[0]["id"].as_i64().unwrap();
    let queued = forgust_db::webhooks::create_delivery(&pool, id, "push", &json!({})).await.unwrap();
    forgust_server::services::webhooks::deliver(&srv.state, queued).await.unwrap();
    let log = owner.ok_get(&format!("{hooks}/{id}/deliveries")).await;
    assert_eq!((log[0]["status"].as_str(), log[0]["error"].as_str()), (Some("failed"), Some("not sent: the webhook is off")));
    let secret = format!("{hooks}/{id}/secret");
    assert_eq!(owner.put(&secret, json!({ "secret": "" })).await.0, 400);
    assert_eq!(tess.put(&secret, json!({ "secret": "theirs" })).await.0, 404);
    assert_eq!(owner.put(&format!("{hooks}/999999/secret"), json!({ "secret": "other" })).await.0, 404);
    assert_eq!(owner.ok_put(&secret, json!({ "secret": "another" })).await["enabled"], true);

    // every sealed column can be described and forgotten: a row goes when the value cannot be null
    for column in forgust_db::data_keys::SEALED {
        let mut conn = pool.acquire().await.unwrap();
        forgust_db::data_keys::describe(&mut *conn, *column, "(0,999)").await.unwrap();
        forgust_db::data_keys::forget(&mut conn, *column, "(0,999)", "none").await.unwrap();
        let nullable: String =
            sqlx::query_scalar("SELECT is_nullable::text FROM information_schema.columns WHERE table_name = $1 AND column_name = $2")
                .bind(column.0)
                .bind(column.1)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(nullable == "NO", forgust_db::data_keys::is_the_row(column.0), "{column:?}");
    }
}

/// Every task Admin > Jobs can run now actually runs, and the scheduled ones
/// run with the payloads the queue gives them (they take no arguments; cron
/// hands them `{}`, which a unit struct used to refuse).
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn run_now_tasks_run(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let admin = srv.user("root", true).await;
    let tasks = admin.ok_get("/api/v1/admin/tasks").await;
    for t in tasks.as_array().unwrap() {
        let name = t["task"].as_str().unwrap();
        admin.ok_post(&format!("/api/v1/admin/tasks/{name}"), json!({})).await;
    }
    wait_jobs(&srv.state).await;
    // as the queue really hands them over: cron jobs without a payload get
    // `{}` (the cause of "invalid type: map, expected unit struct CiSweep")
    for task in ["ci_sweep", "cleanup", "maintenance_sweep", "measure_repositories", "blob_scan"] {
        for payload in [json!({}), json!({ "_cron": { "ts": "2026-11-12T16:54:00Z", "backfilled": false } })] {
            sqlx::query("SELECT graphile_worker.add_job($1, $2::json, max_attempts => 1)")
                .bind(task)
                .bind(&payload)
                .execute(&srv.state.db)
                .await
                .unwrap();
        }
    }
    wait_jobs(&srv.state).await;
    let failed: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT t.identifier, j.last_error FROM graphile_worker._private_jobs j JOIN graphile_worker._private_tasks t ON t.id = j.task_id
          WHERE j.last_error IS NOT NULL",
    )
    .fetch_all(&srv.state.db)
    .await
    .unwrap();
    assert!(failed.is_empty(), "{failed:?}");
}

/// A server whose port is taken stops there: no worker of its own stays behind, taking the jobs
/// of the one that runs.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_server_whose_port_is_taken_takes_no_jobs(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let mut cfg = srv.state.cfg.clone();
    cfg.server.data_dir = srv.tmp.path().join("second");
    let second = forgust_server::app::build_state(cfg, srv.state.db.clone(), None).await.unwrap();
    assert!(forgust_server::app::start(second).await.is_err(), "its port is the first one's");
    for i in 0..20 {
        forgust_server::services::notify::send_to(&srv.state, &format!("{i}@example.com"), "Hello", "Hello").await;
    }
    wait_jobs(&srv.state).await;
    assert_eq!(srv.state.mailer.sent().len(), 20);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn administrators_hear_of_new_releases(pool: sqlx::PgPool) {
    // the check is on; nothing listens on port 1, so the one at start finds nothing
    let srv = TestServer::start_with(pool, |c| c.server.release_check_url = "http://127.0.0.1:1/releases/latest".into()).await;
    let admin = srv.user("root", true).await;
    let owner = srv.user("olivia", false).await;
    assert_eq!(owner.get("/api/v1/admin/update").await.0, 403);

    let u = admin.ok_get("/api/v1/admin/update").await;
    assert_eq!(u["current"], env!("CARGO_PKG_VERSION"));
    assert!(u["available"].is_null(), "nothing checked yet: {u}");

    // what the worker keeps from GitHub
    forgust_db::settings::set_latest_release(&srv.state.db, "99.0.0", Some("https://example.com/v99")).await.unwrap();
    let u = admin.ok_get("/api/v1/admin/update").await;
    assert_eq!(u["available"], "99.0.0");
    assert_eq!(u["url"], "https://example.com/v99");

    // turned off: nothing to tell
    let mut settings = admin.ok_get("/api/v1/admin/settings").await;
    assert_eq!(settings["update_check_enabled"], true);
    settings["update_check_enabled"] = json!(false);
    admin.ok_put("/api/v1/admin/settings", settings.clone()).await;
    assert!(admin.ok_get("/api/v1/admin/update").await["available"].is_null());

    // a client that does not know the switch leaves it off
    let older = json!({
        "signup_enabled": settings["signup_enabled"],
        "allow_personal_projects": settings["allow_personal_projects"],
        "default_branch_name": settings["default_branch_name"],
    });
    let saved = admin.ok_put("/api/v1/admin/settings", older).await;
    assert_eq!(saved["update_check_enabled"], false);
    assert_eq!(saved["mcp_enabled"], settings["mcp_enabled"]);
}

/// An empty `server.release_check_url` turns the check off as Admin > Settings
/// does: what an earlier check kept is never refreshed, so it is not shown.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_release_check_off_in_the_config_tells_nothing(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let admin = srv.user("root", true).await;
    forgust_db::settings::set_latest_release(&srv.state.db, "99.0.0", Some("https://example.com/v99")).await.unwrap();
    assert_eq!(admin.ok_get("/api/v1/admin/settings").await["update_check_enabled"], true);
    let u = admin.ok_get("/api/v1/admin/update").await;
    assert!(u["available"].is_null(), "{u}");
    assert!(u["url"].is_null(), "{u}");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_version_is_hidden_from_people_not_signed_in(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let admin = srv.user("root", true).await;
    let rita = srv.user("rita", false).await;
    let tok =
        rita.ok_post("/api/v1/user/tokens", json!({ "name": "cli", "scopes": ["read_api"] })).await["token"].as_str().unwrap().to_string();
    let token = Client::with_token(&srv.base, &tok);
    let narrow = rita.ok_post("/api/v1/user/tokens", json!({ "name": "git", "scopes": ["read_repository"] })).await["token"]
        .as_str()
        .unwrap()
        .to_string();
    let narrow = Client::with_token(&srv.base, &narrow);
    let anon = Client::new(&srv.base);
    let bogus = Client::with_token(&srv.base, "bogus");
    let release = env!("CARGO_PKG_VERSION");

    assert_eq!(admin.ok_get("/api/v1/admin/settings").await["show_version_signed_out"], false);
    for path in ["/api/v1/version", "/api/v4/version", "/api/v4/metadata"] {
        assert_eq!(anon.get(path).await.0, 401, "{path}");
        assert_eq!(rita.get(path).await.0, 200, "{path}");
        assert_eq!(token.get(path).await.0, 200, "{path}");
        assert_eq!(narrow.get(path).await.0, 200, "{path}");
        assert_eq!(bogus.get(path).await.0, 401, "{path}");
    }
    assert_eq!(rita.ok_get("/api/v1/version").await["version"], release);
    assert!(anon.ok_get("/api/v1/setup").await["version"].is_null());
    assert_eq!(anon.ok_get("/api/v1/openapi.json").await["info"]["version"], "v1");

    let mut settings = admin.ok_get("/api/v1/admin/settings").await;
    settings["show_version_signed_out"] = json!(true);
    admin.ok_put("/api/v1/admin/settings", settings.clone()).await;
    assert_eq!(anon.ok_get("/api/v1/version").await["version"], release);
    assert_eq!(anon.ok_get("/api/v4/version").await["revision"], release);
    assert_eq!(anon.ok_get("/api/v1/setup").await["version"], release);
    assert_eq!(bogus.get("/api/v1/version").await.0, 200);

    let older = json!({
        "signup_enabled": settings["signup_enabled"],
        "allow_personal_projects": settings["allow_personal_projects"],
        "default_branch_name": settings["default_branch_name"],
    });
    assert_eq!(admin.ok_put("/api/v1/admin/settings", older).await["show_version_signed_out"], true);
}

/// A GitHub stand-in answering `releases/latest` with `tag`.
async fn releases(tag: &'static str) -> String {
    let app = axum::Router::new().route(
        "/releases/latest",
        axum::routing::get(move || async move {
            axum::Json(json!({ "tag_name": tag, "html_url": format!("https://github.com/forgust-dev/forgust/releases/tag/{tag}") }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/releases/latest")
}

/// The worker asks at start (no 6 hours to wait), keeps the release's own page,
/// and asks again when the check is turned back on.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_release_check_asks_at_start_and_when_turned_on(pool: sqlx::PgPool) {
    let url = releases("v99.0.0").await;
    let srv = TestServer::start_with(pool, |c| c.server.release_check_url = url).await;
    let admin = srv.user("root", true).await;
    wait_jobs(&srv.state).await;
    let u = admin.ok_get("/api/v1/admin/update").await;
    assert_eq!(u["available"], "99.0.0", "{u}");
    assert_eq!(u["url"], "https://github.com/forgust-dev/forgust/releases/tag/v99.0.0");

    let mut settings = admin.ok_get("/api/v1/admin/settings").await;
    settings["update_check_enabled"] = json!(false);
    admin.ok_put("/api/v1/admin/settings", settings.clone()).await;
    sqlx::query("UPDATE instance_settings SET latest_version = NULL, latest_release_url = NULL").execute(&srv.state.db).await.unwrap();
    settings["update_check_enabled"] = json!(true);
    admin.ok_put("/api/v1/admin/settings", settings).await;
    wait_jobs(&srv.state).await;
    assert_eq!(admin.ok_get("/api/v1/admin/update").await["available"], "99.0.0");
}

/// A release check an administrator runs from Admin > Jobs fails when it
/// cannot reach GitHub; the one at start only logs it.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_release_check_run_now_reports_failure(pool: sqlx::PgPool) {
    // nothing listens on port 1
    let srv = TestServer::start_with(pool, |c| c.server.release_check_url = "http://127.0.0.1:1/releases/latest".into()).await;
    let admin = srv.user("root", true).await;
    wait_jobs(&srv.state).await;
    let failed = || async {
        sqlx::query_scalar::<_, String>(
            "SELECT j.last_error FROM graphile_worker._private_jobs j JOIN graphile_worker._private_tasks t ON t.id = j.task_id
              WHERE t.identifier = 'update_check' AND j.last_error IS NOT NULL",
        )
        .fetch_all(&srv.state.db)
        .await
        .unwrap()
    };
    assert!(failed().await.is_empty(), "the check at start only logs");

    admin.ok_post("/api/v1/admin/tasks/update_check", json!({})).await;
    wait_jobs(&srv.state).await;
    let errors = failed().await;
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("release check failed"), "{errors:?}");
}

/// An LFS object no project uses any more is deleted a day later, record and
/// file; one that is used again meanwhile stays.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn unused_lfs_objects_are_deleted_after_a_day(pool: sqlx::PgPool) {
    use forgust_server::lfs::{UNUSED_KEPT, sweep_unused};
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let org = owner.ok_post("/api/v1/groups", json!({ "name": "Acme", "path": "acme" })).await;
    let project = |path: &'static str| {
        let (owner, org) = (&owner, &org);
        async move {
            owner.ok_post("/api/v1/projects", json!({ "name": path, "path": path, "namespace_id": org["id"] })).await["id"]
                .as_i64()
                .unwrap()
        }
    };
    let (one, two, three) = (project("one").await, project("two").await, project("three").await);
    let data = b"an lfs object".to_vec();
    let oid = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&data));
    let put = |path: &'static str| {
        let url = format!("{}/acme/{path}.git/info/lfs/objects/{oid}", srv.base);
        let data = data.clone();
        async move {
            let r = reqwest::Client::new()
                .put(url)
                .basic_auth("olivia", Some(password("olivia")))
                .header("content-type", "application/octet-stream")
                .body(data)
                .send()
                .await
                .unwrap();
            assert!(r.status().is_success(), "{}", r.status());
        }
    };
    let file = srv.state.cfg.blobs_dir().join(format!("lfs/{}/{}/{oid}", &oid[..2], &oid[2..4]));
    let record = || async { sqlx::query_scalar::<_, i64>("SELECT count(*) FROM lfs_objects").fetch_one(&srv.state.db).await.unwrap() };
    let remove = |id: i64| {
        let (owner, srv) = (&owner, &srv);
        async move {
            let (s, b) = owner.delete(&format!("/api/v1/projects/{id}")).await;
            assert!(s < 300, "{s} {b}");
            wait_jobs(&srv.state).await;
        }
    };

    // two projects use the object: deleting one changes nothing
    put("one").await;
    put("two").await;
    assert!(file.exists(), "{}", file.display());
    remove(one).await;
    assert_eq!(sweep_unused(&srv.state, std::time::Duration::ZERO).await.unwrap(), 0);
    assert!(file.exists());

    // no project left: kept for a day
    remove(two).await;
    assert_eq!(sweep_unused(&srv.state, UNUSED_KEPT).await.unwrap(), 0);
    assert!(file.exists() && record().await == 1, "still there the first day");

    // used again meanwhile: no longer a candidate
    put("three").await;
    assert_eq!(sweep_unused(&srv.state, std::time::Duration::ZERO).await.unwrap(), 0);
    assert!(file.exists() && record().await == 1);

    // unused for long enough: the record and the file go
    remove(three).await;
    assert_eq!(sweep_unused(&srv.state, std::time::Duration::ZERO).await.unwrap(), 1);
    assert!(!file.exists() && record().await == 0);
}

/// Health's Backups: none yet, then the newest (a warning once over a week old), and a failure
/// said with its error until a backup works again.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn health_says_how_backups_go(pool: sqlx::PgPool) {
    // a pg_dump that fails at once
    let srv = TestServer::start_with(pool, |c| c.backup.pg_dump = "false".into()).await;
    let admin = srv.user("root", true).await;
    let backups = || async {
        let h = admin.ok_get("/api/v1/admin/health").await;
        let c = h["checks"].as_array().unwrap().iter().find(|c| c["name"] == "Backups").unwrap_or_else(|| panic!("{h}")).clone();
        (c["status"].as_str().unwrap().to_string(), c["detail"].as_str().unwrap().to_string())
    };
    assert_eq!(backups().await, ("warn".into(), "none yet: start one in Admin > Backups, or run `forgust backup`".into()));

    // one made (its manifest is its last step), then left too long
    let made = |name: &str, at: chrono::DateTime<chrono::Utc>| {
        let dir = srv.state.cfg.backups_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = json!({ "version": 1, "forgust_version": "0", "created_at": at, "projects": [] });
        std::fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
    };
    let old = chrono::Utc::now() - chrono::Duration::days(10);
    made("forgust-20200101T000000Z", old);
    assert_eq!(backups().await, ("warn".into(), format!("the newest is 10 days old ({})", old.format("%Y-%m-%d %H:%M UTC"))));
    let recent = chrono::Utc::now() - chrono::Duration::hours(2);
    made("forgust-20200102T000000Z", recent);
    let (status, detail) = backups().await;
    assert_eq!(status, "ok");
    assert!(detail.starts_with(&format!("the newest is from {}, ", recent.format("%Y-%m-%d %H:%M UTC"))), "{detail}");

    // a backup that fails: said with why, and the newest that worked
    admin.ok_post("/api/v1/admin/backups", json!({})).await;
    wait_jobs(&srv.state).await;
    let (status, detail) = backups().await;
    assert_eq!(status, "fail");
    assert!(detail.starts_with("the last one failed, ") && detail.contains("pg_dump failed"), "{detail}");
    assert!(detail.ends_with(&format!(" · the newest that worked is from {}", recent.format("%Y-%m-%d %H:%M UTC"))), "{detail}");
}

/// A registry that asks for a token, and gives its tags in pages: `(host, the Authorization headers its token endpoint got)`.
async fn tags_registry() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use axum::extract::{Query, Request};
    use axum::http::{StatusCode, header};
    use axum::response::IntoResponse;
    type Params = std::collections::HashMap<String, String>;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = l.local_addr().unwrap().to_string();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (log, realm) = (seen.clone(), format!("http://{host}/token"));
    let app = axum::Router::new()
        .route(
            "/token",
            axum::routing::get(move |r: Request| async move {
                let who = r.headers().get(header::AUTHORIZATION).map(|v| v.to_str().unwrap().to_owned());
                log.lock().unwrap().push(who.unwrap_or_default());
                axum::Json(json!({ "token": "pull-token" }))
            }),
        )
        .route(
            "/v2/mirror/renovate/tags/list",
            axum::routing::get(move |Query(q): Query<Params>, r: Request| async move {
                if r.headers().get(header::AUTHORIZATION).is_none_or(|v| v != "Bearer pull-token") {
                    let challenge = format!(r#"Bearer realm="{realm}",service="fake""#);
                    return (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, challenge)]).into_response();
                }
                // no page larger than its own
                if q.get("n").is_some_and(|n| n != "2") {
                    return StatusCode::BAD_REQUEST.into_response();
                }
                match q.get("last").map(String::as_str) {
                    None => (
                        [(header::LINK, r#"</v2/mirror/renovate/tags/list?last=44.10.0&n=2>; rel="next""#)],
                        axum::Json(json!({ "name": "mirror/renovate", "tags": ["44.10.0", "44.10.0-full", "44.9.1"] })),
                    )
                        .into_response(),
                    Some("44.10.0") => axum::Json(json!({ "tags": ["45.0.0", "latest", "sha256-ab.sig"] })).into_response(),
                    Some(other) => panic!("page after {other}"),
                }
            }),
        );
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (host, seen)
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_versions_of_an_image_come_from_the_registry_it_names(pool: sqlx::PgPool) {
    let (host, tokens) = tags_registry().await;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let admin = srv.user("root", true).await;
    let url = "/api/v1/admin/image_versions";
    let image = format!("{host}/mirror/renovate:44.9.1");
    assert_eq!(owner.post(url, json!({ "image": image })).await.0, 403);
    assert_eq!(admin.post(url, json!({ "image": "not an image" })).await.0, 400);

    // every page, the newest first, of the same variant
    let v = admin.ok_post(url, json!({ "image": image })).await;
    assert_eq!(v, json!({ "versions": ["45.0.0", "44.10.0", "44.9.1"], "more": false }));
    let v = admin.ok_post(url, json!({ "image": format!("{host}/mirror/renovate:44.0.0-full") })).await;
    assert_eq!(v["versions"], json!(["44.10.0-full"]));

    // the credentials saved to pull Renovate's image: for its registry, when it is its image
    let mut r = admin.ok_get("/api/v1/admin/renovate").await;
    r["image_pull_username"] = json!("puller");
    r["image_pull_password"] = json!("s3cret");
    admin.ok_put("/api/v1/admin/renovate", r.clone()).await;
    admin.ok_post(url, json!({ "image": image, "renovate": true })).await;
    assert!(tokens.lock().unwrap().iter().all(String::is_empty), "saved for Docker Hub: not sent to another registry");
    r["image"] = json!(image);
    r.as_object_mut().unwrap().remove("image_pull_password");
    admin.ok_put("/api/v1/admin/renovate", r).await;
    admin.ok_post(url, json!({ "image": image })).await;
    assert!(tokens.lock().unwrap().iter().all(String::is_empty), "another image's versions are asked without them");
    admin.ok_post(url, json!({ "image": image, "renovate": true })).await;
    assert!(tokens.lock().unwrap().last().unwrap().starts_with("Basic "));

    // no registry there, as without the internet: said, and the image can still be saved
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let gone = format!("127.0.0.1:{port}/mirror/trivy:0.76.2");
    let (s, e) = admin.post(url, json!({ "image": gone })).await;
    assert_eq!(s, 400);
    assert!(e.to_string().contains("did not give its versions"), "{e}");
    let mut c = admin.ok_get("/api/v1/admin/security/scanning").await["settings"].clone();
    c["trivy_image"] = json!(gone);
    assert_eq!(admin.ok_put("/api/v1/admin/security/scanning", c).await["settings"]["trivy_image"], gone);
}
