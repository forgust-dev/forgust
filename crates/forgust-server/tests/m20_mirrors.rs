//! Repository mirrors: a project pulled from another repository (read-only
//! here: every way to change its branches and tags is refused, the rest of the
//! project stays open), and a project pushed to another one after every change.
//! The "other forge" is a project on the test server itself.

mod common;

use common::*;
use serde_json::{Value, json};

async fn token(c: &Client, scopes: &[&str]) -> String {
    c.ok_post("/api/v1/user/tokens", json!({ "name": "mirror", "scopes": scopes })).await["token"].as_str().unwrap().to_string()
}

fn branches(list: &Value) -> Vec<String> {
    let mut v: Vec<String> = list.as_array().unwrap().iter().map(|b| b["name"].as_str().unwrap().to_string()).collect();
    v.sort();
    v
}

async fn mirror(owner: &Client, p: i64) -> Value {
    owner.ok_get(&format!("/api/v1/projects/{p}/mirrors")).await[0].clone()
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_pull_mirror_follows_its_source_and_is_read_only(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.features.imports_allow_local = true).await;
    let owner = srv.user("olivia", false).await;
    let dev = srv.user("dave", false).await;
    let org = owner.ok_post("/api/v1/groups", json!({ "name": "Acme", "path": "acme" })).await;
    let ns = org["id"].clone();
    owner.ok_post("/api/v1/projects", json!({ "name": "Upstream", "path": "upstream", "namespace_id": ns })).await;
    let copy =
        owner.ok_post("/api/v1/projects", json!({ "name": "Copy", "path": "copy", "namespace_id": ns })).await["id"].as_i64().unwrap();
    owner.ok_post(&format!("/api/v1/projects/{copy}/members"), json!({ "username": "dave", "access_level": "developer" })).await;

    // the source: main, topic and a tag
    let work = srv.work_dir("upstream");
    seed_repo(&work).await;
    let up = srv.http_url("olivia", "acme/upstream");
    must(git(&work, &["push", "-q", &up, "main"]).await);
    must(git(&work, &["checkout", "-q", "-b", "topic"]).await);
    commit_file(&work, "t.txt", "t\n", "topic").await;
    must(git(&work, &["tag", "v1"]).await);
    must(git(&work, &["push", "-q", &up, "topic", "v1"]).await);
    must(git(&work, &["checkout", "-q", "main"]).await);
    // the copy has a branch of its own, which the mirror replaces
    let mine = srv.work_dir("mine");
    must(git(&mine, &["init", "-q", "-b", "local"]).await);
    commit_file(&mine, "l.txt", "l\n", "local").await;
    must(git(&mine, &["push", "-q", &srv.http_url("olivia", "acme/copy"), "local"]).await);
    wait_jobs(&srv.state).await;

    // only Maintainers manage mirrors; the address gets the SSRF check
    let base = format!("/api/v1/projects/{copy}");
    let read = token(&owner, &["read_repository"]).await;
    let pull = json!({ "direction": "pull", "url": format!("{}/acme/upstream.git", srv.base), "username": "olivia", "token": read });
    assert_eq!(dev.post(&format!("{base}/mirrors"), pull.clone()).await.0, 403);
    let creds =
        owner.post(&format!("{base}/mirrors"), json!({ "direction": "pull", "url": srv.http_url("olivia", "acme/upstream") })).await;
    assert_eq!(creds.0, 400, "credentials go in the token field, not the address: {}", creds.1);
    let listed = owner.ok_post(&format!("{base}/mirrors"), pull.clone()).await;
    assert_eq!(listed[0]["has_token"], true);
    assert!(!listed.to_string().contains(&read), "the token is never shown");
    assert_eq!(owner.post(&format!("{base}/mirrors"), pull).await.0, 409, "one pull mirror");
    wait_jobs(&srv.state).await;

    let m = mirror(&owner, copy).await;
    assert!(m["last_error"].is_null() && m["last_success_at"].is_string(), "{m}");
    // pipelines run as whoever turns them on, not as the mirror's creator
    let max = srv.user("max", false).await;
    owner.ok_post(&format!("{base}/members"), json!({ "username": "max", "access_level": "maintainer" })).await;
    let on = max.ok_put(&format!("{base}/mirrors/{}", m["id"]), json!({ "trigger_pipelines": true })).await;
    assert_eq!((on[0]["trigger_pipelines"].as_bool(), on[0]["created_by"].as_i64()), (Some(true), Some(srv.user_id("max").await)), "{on}");
    owner.ok_put(&format!("{base}/mirrors/{}", m["id"]), json!({ "trigger_pipelines": false })).await;
    assert_eq!(branches(&owner.ok_get(&format!("{base}/repository/branches")).await), ["main", "topic"], "the source's, not `local`");
    assert_eq!(owner.ok_get(&format!("{base}/repository/tags")).await[0]["name"], "v1");
    assert!(srv.state.storage.refs(copy, "refs/mirror/").await.unwrap().is_empty(), "nothing left in staging");

    // the default branch was `local`, which the source does not have: it follows;
    // the page offers no way to change the repository
    let shown = owner.ok_get(&base).await;
    assert_eq!((shown["default_branch"].as_str(), shown["can_write_repository"].as_bool()), (Some("main"), Some(false)), "{shown}");
    // a new tag alone upstream is a change here too (for webhooks and push mirrors)
    must(git(&work, &["tag", "v1.1"]).await);
    must(git(&work, &["push", "-q", &up, "v1.1"]).await);
    wait_jobs(&srv.state).await;
    let project = forgust_db::projects::find(&srv.state.db, copy).await.unwrap().unwrap();
    let row = forgust_db::project_mirrors::find(&srv.state.db, m["id"].as_i64().unwrap()).await.unwrap().unwrap();
    let (updates, outcome) = forgust_server::services::repo_mirrors::pull(&srv.state, &project, &row).await;
    outcome.unwrap();
    let names: Vec<&str> = updates.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(names, ["refs/tags/v1.1"]);

    // the source moves on: a new commit, a branch gone and one named like it (`topic/v2`)
    commit_file(&work, "n.txt", "n\n", "next").await;
    let head = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    must(git(&work, &["push", "-q", &up, "main", ":topic"]).await);
    must(git(&work, &["push", "-q", &up, "main:refs/heads/topic/v2"]).await);
    wait_jobs(&srv.state).await;
    owner.ok_post(&format!("{base}/mirrors/{}/update", m["id"]), json!({})).await;
    wait_jobs(&srv.state).await;
    let after = owner.ok_get(&format!("{base}/repository/branches")).await;
    assert_eq!(branches(&after), ["main", "topic/v2"]);
    assert!(mirror(&owner, copy).await["last_error"].is_null());
    let main = after.as_array().unwrap().iter().find(|b| b["name"] == "main").unwrap();
    assert_eq!(main["commit"]["id"].as_str().or(main["sha"].as_str()), Some(head.as_str()), "{main}");

    // every write to its branches and tags: refused, whoever tries
    let writes: Vec<(&Client, String, Value)> = vec![
        (&dev, format!("{base}/repository/branches"), json!({ "branch": "new", "ref": "main" })),
        (&dev, format!("{base}/repository/tags"), json!({ "tag_name": "v2", "ref": "main" })),
        (&owner, format!("{base}/releases"), json!({ "tag_name": "v3", "ref": "main" })),
        (
            &dev,
            format!("{base}/repository/commits"),
            json!({ "branch": "main", "commit_message": "web edit", "actions": [{ "action": "create", "file_path": "w.txt", "content": "w" }] }),
        ),
    ];
    for (who, path, body) in writes {
        let (s, b) = who.post(&path, body).await;
        assert_eq!(s, 403, "POST {path} should be refused: {b}");
        assert!(b.to_string().contains("pull mirror"), "POST {path}: {b}");
    }
    for path in [format!("{base}/repository/branches/main"), format!("{base}/repository/tags/v1")] {
        let (s, b) = dev.delete(&path).await;
        assert_eq!(s, 403, "DELETE {path}: {b}");
    }
    commit_file(&mine, "late.txt", "late\n", "late").await;
    let pushed = git(&mine, &["push", "-q", &srv.http_url("olivia", "acme/copy"), "local:refs/heads/late"]).await;
    assert!(!pushed.ok && pushed.stderr.contains("pull mirror"), "{}", pushed.stderr);
    // the rest of the project is open: issues and comments
    let issue = dev.ok_post(&format!("{base}/issues"), json!({ "title": "Found a bug" })).await;
    dev.ok_post(&format!("{base}/issues/{}/notes", issue["iid"]), json!({ "body": "here" })).await;

    // an immutable release keeps its tag, wherever the source puts its own: the rest follows, and the update says so
    owner.ok_put(&format!("{base}/immutable_releases"), json!({ "enabled": true })).await;
    owner.ok_post(&format!("{base}/releases"), json!({ "tag_name": "v1" })).await;
    let v1 = srv.state.storage.resolve(copy, "refs/tags/v1").await.unwrap();
    for (pushed, came) in [(vec!["+main:refs/tags/v1", "main:refs/tags/v7"], "v7"), (vec![":refs/tags/v1", "main:refs/tags/v8"], "v8")] {
        must(git(&work, &[&["push", "-q", up.as_str()], pushed.as_slice()].concat()).await);
        wait_jobs(&srv.state).await;
        owner.ok_post(&format!("{base}/mirrors/{}/update", m["id"]), json!({})).await;
        wait_jobs(&srv.state).await;
        assert_eq!(srv.state.storage.resolve(copy, "refs/tags/v1").await.unwrap(), v1);
        assert!(srv.state.storage.resolve(copy, &format!("refs/tags/{came}")).await.unwrap().is_some(), "{came}");
        let said = mirror(&owner, copy).await["last_error"].to_string();
        assert!(said.contains("immutable releases keep: v1 stayed"), "{said}");
    }
    assert_eq!(owner.ok_get(&format!("{base}/releases/v1")).await["immutable"], true);
    // nor does one of the source's stand where git can't have both
    must(git(&work, &["push", "-q", &up, "main:refs/tags/v1/x", "main:refs/tags/v9"]).await);
    wait_jobs(&srv.state).await;
    owner.ok_post(&format!("{base}/mirrors/{}/update", m["id"]), json!({})).await;
    wait_jobs(&srv.state).await;
    assert_eq!(srv.state.storage.resolve(copy, "refs/tags/v1").await.unwrap(), v1);
    assert!(srv.state.storage.resolve(copy, "refs/tags/v9").await.unwrap().is_some());

    // removed: the repository is writable again
    let (s, _) = owner.delete(&format!("{base}/mirrors/{}", m["id"])).await;
    assert_eq!(s, 200);
    must(git(&mine, &["push", "-q", &srv.http_url("olivia", "acme/copy"), "local:refs/heads/late"]).await);
    for e in ["mirror_added", "mirror_removed"] {
        assert_eq!(srv.audit_events(e).await.len(), 1, "{e}");
    }
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_pull_mirror_blocks_merges(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.features.imports_allow_local = true).await;
    let owner = srv.user("olivia", false).await;
    let (_, _, p) = org_project(&owner).await;
    let work = srv.work_dir("m");
    seed_repo(&work).await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "main"]).await);
    must(git(&work, &["checkout", "-q", "-b", "topic"]).await);
    commit_file(&work, "t.txt", "t\n", "topic").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "topic"]).await);
    wait_jobs(&srv.state).await;
    let base = format!("/api/v1/projects/{p}");
    owner.ok_post(&format!("{base}/merge_requests"), json!({ "source_branch": "topic", "title": "Topic" })).await;
    // pulled from itself: the branches stay as they are
    let read = token(&owner, &["read_repository"]).await;
    owner
        .ok_post(
            &format!("{base}/mirrors"),
            json!({ "direction": "pull", "url": format!("{}/acme/platform/api.git", srv.base), "username": "olivia", "token": read }),
        )
        .await;
    wait_jobs(&srv.state).await;
    let status = owner.ok_get(&format!("{base}/merge_requests/1/merge_status")).await;
    assert!(status["blockers"].to_string().contains("pull mirror"), "{status}");
    let (s, b) = owner.post(&format!("{base}/merge_requests/1/merge"), json!({})).await;
    assert!(s == 403 || s == 409, "{s} {b}");
    for path in ["rebase", "stack/rebase"] {
        let (s, b) = owner.post(&format!("{base}/merge_requests/1/{path}"), json!({})).await;
        assert!(s == 403 || s == 409, "{path}: {s} {b}");
    }
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_push_mirror_sends_every_change(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.features.imports_allow_local = true).await;
    let owner = srv.user("olivia", false).await;
    let org = owner.ok_post("/api/v1/groups", json!({ "name": "Acme", "path": "acme" })).await;
    let src =
        owner.ok_post("/api/v1/projects", json!({ "name": "Src", "path": "src", "namespace_id": org["id"] })).await["id"].as_i64().unwrap();
    let dst =
        owner.ok_post("/api/v1/projects", json!({ "name": "Dst", "path": "dst", "namespace_id": org["id"] })).await["id"].as_i64().unwrap();
    let write = token(&owner, &["write_repository"]).await;
    let base = format!("/api/v1/projects/{src}");
    let target = format!("{}/acme/dst.git", srv.base);
    // the target already has branches, and nothing is here yet: an empty
    // repository sends nothing, and above all deletes nothing there
    let work = srv.work_dir("src");
    seed_repo(&work).await;
    let there = srv.http_url("olivia", "acme/dst");
    must(git(&work, &["push", "-q", &there, "main", "main:keep"]).await);
    owner.ok_post(&format!("{base}/mirrors"), json!({ "direction": "push", "url": target, "token": write })).await;
    wait_jobs(&srv.state).await;
    assert_eq!(branches(&owner.ok_get(&format!("/api/v1/projects/{dst}/repository/branches")).await), ["keep", "main"]);
    assert!(mirror(&owner, src).await["last_error"].is_null());
    // the same address in the other direction: refused (a push after each pull)
    let (s, b) = owner.post(&format!("{base}/mirrors"), json!({ "direction": "pull", "url": target })).await;
    assert_eq!(s, 409, "{b}");

    let url = srv.http_url("olivia", "acme/src");
    must(git(&work, &["push", "-q", &url, "main"]).await);
    must(git(&work, &["checkout", "-q", "-b", "feature"]).await);
    commit_file(&work, "f.txt", "f\n", "feature").await;
    must(git(&work, &["push", "-q", &url, "feature"]).await);
    wait_jobs(&srv.state).await;
    assert_eq!(branches(&owner.ok_get(&format!("/api/v1/projects/{dst}/repository/branches")).await), ["feature", "main"]);
    assert!(mirror(&owner, src).await["last_error"].is_null());

    // a web commit and a deleted branch reach it too (pruned there)
    owner
        .ok_post(
            &format!("{base}/repository/commits"),
            json!({ "branch": "main", "commit_message": "web", "actions": [{ "action": "create", "file_path": "w.txt", "content": "w" }] }),
        )
        .await;
    owner.delete(&format!("{base}/repository/branches/feature")).await;
    wait_jobs(&srv.state).await;
    assert_eq!(branches(&owner.ok_get(&format!("/api/v1/projects/{dst}/repository/branches")).await), ["main"]);
    let here = srv.state.storage.resolve(src, "refs/heads/main").await.unwrap();
    assert_eq!(srv.state.storage.resolve(dst, "refs/heads/main").await.unwrap(), here);

    // protected branches only: other branches stay here, nothing is deleted there
    let m = mirror(&owner, src).await;
    owner.ok_put(&format!("{base}/mirrors/{}", m["id"]), json!({ "only_protected": true })).await;
    must(git(&work, &["push", "-q", &url, "feature"]).await);
    wait_jobs(&srv.state).await;
    assert_eq!(branches(&owner.ok_get(&format!("/api/v1/projects/{dst}/repository/branches")).await), ["main"]);

    // a token that no longer works: the failure is on the mirror, the push here went through
    owner.ok_put(&format!("{base}/mirrors/{}", m["id"]), json!({ "token": "wrong" })).await;
    wait_jobs(&srv.state).await;
    let failed = mirror(&owner, src).await;
    assert!(failed["last_error"].is_string(), "{failed}");
    assert_eq!(srv.audit_events("mirror_changed").await.len(), 2);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn mirrors_refuse_internal_addresses_by_default(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_, _, p) = org_project(&owner).await;
    for url in ["http://127.0.0.1:9/a.git", "file:///etc/passwd", "ssh://git@example.com/a.git"] {
        let (s, b) = owner.post(&format!("/api/v1/projects/{p}/mirrors"), json!({ "direction": "push", "url": url })).await;
        assert_eq!(s, 400, "{url}: {b}");
    }
}

/// git can't mirror between SHA-1 and SHA-256: a mirror across them says so
/// plainly, and one between two SHA-256 repositories works.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn mirrors_and_object_formats(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.features.imports_allow_local = true).await;
    let owner = srv.user("olivia", false).await;
    let org = owner.ok_post("/api/v1/groups", json!({ "name": "Acme", "path": "acme" })).await;
    let new = |path: &str, format: &str| json!({ "name": path, "path": path, "namespace_id": org["id"], "object_format": format });
    for (path, format) in [("up1", "sha1"), ("up256", "sha256")] {
        owner.ok_post("/api/v1/projects", new(path, format)).await;
        let work = srv.work_dir(path);
        seed_repo_as(&work, format).await;
        must(git(&work, &["push", "-q", &srv.http_url("olivia", &format!("acme/{path}")), "main"]).await);
    }
    let read = token(&owner, &["read_repository"]).await;
    let write = token(&owner, &["write_repository"]).await;
    let add = |p: i64, direction: &str, from: &str, token: &str| {
        let body = json!({ "direction": direction, "url": format!("{}/acme/{from}.git", srv.base), "username": "olivia", "token": token });
        let c = &owner;
        async move { c.ok_post(&format!("/api/v1/projects/{p}/mirrors"), body).await }
    };
    let mismatch = "the remote uses the other object format (SHA-1 or SHA-256): git can't mirror between them";

    // pull: SHA-1 into SHA-256 is refused, SHA-256 into SHA-256 works
    let pulls_1 = owner.ok_post("/api/v1/projects", new("pulls1", "sha256")).await["id"].as_i64().unwrap();
    add(pulls_1, "pull", "up1", &read).await;
    let pulls_256 = owner.ok_post("/api/v1/projects", new("pulls256", "sha256")).await["id"].as_i64().unwrap();
    add(pulls_256, "pull", "up256", &read).await;
    // push: SHA-256 to SHA-1 is refused
    let pushes = owner.ok_post("/api/v1/projects", new("pushes", "sha256")).await["id"].as_i64().unwrap();
    let work = srv.work_dir("pushes");
    seed_repo_as(&work, "sha256").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/pushes"), "main"]).await);
    add(pushes, "push", "up1", &write).await;
    wait_jobs(&srv.state).await;

    assert_eq!(mirror(&owner, pulls_1).await["last_error"], mismatch);
    let ok = mirror(&owner, pulls_256).await;
    assert!(ok["last_error"].is_null(), "{ok}");
    assert_eq!(branches(&owner.ok_get(&format!("/api/v1/projects/{pulls_256}/repository/branches")).await), ["main"]);
    assert_eq!(mirror(&owner, pushes).await["last_error"], mismatch);
}
