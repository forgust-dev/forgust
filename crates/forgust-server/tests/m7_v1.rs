//! M7: a real v1.

mod common;

use std::path::Path;

use common::*;
use serde_json::json;

const REPO: &str = "acme/platform/api";

/// Owner, a Developer (dave), a Reporter (rita), a pushed `main`.
async fn setup(srv: &TestServer) -> (Client, Client, Client, i64, std::path::PathBuf) {
    let owner = srv.user("olivia", false).await;
    let dev = srv.user("dave", false).await;
    let rep = srv.user("rita", false).await;
    let (org, _sub, proj) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "rita", "access_level": "reporter" })).await;
    let work = srv.work_dir("m7");
    seed_repo(&work).await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&srv.state).await;
    (owner, dev, rep, proj, work)
}

async fn push_branch(srv: &TestServer, work: &Path, branch: &str, file: &str) {
    must(git(work, &["checkout", "-q", "-B", branch, "main"]).await);
    commit_file(work, file, "x\n", branch).await;
    must(git(work, &["push", "-q", "-f", &srv.http_url("dave", REPO), branch]).await);
    wait_jobs(&srv.state).await;
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn unknown_api_addresses_say_not_found_in_json(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    // signed in or not, v1 and v4: GitLab's answer, not the app's page
    for c in [&owner, &Client::new(&srv.base)] {
        for path in ["/api/v1/no-such-thing", "/api/v4/no/such/thing", "/api/graphql", "/api"] {
            let (s, v) = c.get(path).await;
            assert_eq!((s, v), (404, json!({ "message": "404 Not Found" })), "{path}");
        }
    }
    // the app's own addresses are still the app's (here without its files: the server says so)
    let (s, body) = owner.get_bytes("/no-such-group").await;
    assert_eq!(s, 404);
    assert!(String::from_utf8_lossy(&body).starts_with("Forgust web UI is not built"));
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn source_branch_deletion_is_chosen_when_opening(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, _rep, proj, work) = setup(&srv).await;
    let mrs = format!("/api/v1/projects/{proj}/merge_requests");
    let branches = || async { owner.ok_get(&format!("/api/v1/projects/{proj}/repository/branches")).await.to_string() };

    // chosen at creation (the web form ticks it; the API default is off, as GitLab's)
    push_branch(&srv, &work, "goes", "goes.txt").await;
    let m = dev.ok_post(&mrs, json!({ "source_branch": "goes", "title": "Goes", "remove_source_branch": true })).await;
    assert_eq!(m["remove_source_branch"], true);
    let st = owner.ok_get(&format!("{mrs}/1/merge_status")).await;
    owner.ok_post(&format!("{mrs}/1/merge"), json!({ "sha": st["head_sha"] })).await;
    assert!(!branches().await.contains("\"goes\""));

    // not chosen: kept, unless the merge says otherwise
    push_branch(&srv, &work, "stays", "stays.txt").await;
    let m = dev.ok_post(&mrs, json!({ "source_branch": "stays", "title": "Stays" })).await;
    assert_eq!(m["remove_source_branch"], false);
    let st = owner.ok_get(&format!("{mrs}/2/merge_status")).await;
    owner.ok_post(&format!("{mrs}/2/merge"), json!({ "sha": st["head_sha"] })).await;
    assert!(branches().await.contains("\"stays\""));

    // changed later, and seen by /api/v4
    push_branch(&srv, &work, "later", "later.txt").await;
    dev.ok_post(&mrs, json!({ "source_branch": "later", "title": "Later", "remove_source_branch": false })).await;
    assert_eq!(dev.put(&format!("{mrs}/3"), json!({ "remove_source_branch": true })).await.0, 200);
    let tok = owner.ok_post("/api/v1/user/tokens", json!({ "name": "t", "scopes": ["api"] })).await["token"].as_str().unwrap().to_string();
    let v4: serde_json::Value = reqwest::Client::new()
        .get(format!("{}/api/v4/projects/{proj}/merge_requests/3", srv.base))
        .header("PRIVATE-TOKEN", &tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v4["force_remove_source_branch"], true);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn description_templates(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, rep, proj, work) = setup(&srv).await;
    let tpl = |kind: &str| format!("/api/v1/projects/{proj}/templates/{kind}");
    assert_eq!(dev.ok_get(&tpl("merge_request")).await, json!([]));
    must(git(&work, &["checkout", "-q", "main"]).await);
    commit_file(&work, ".gitlab/merge_request_templates/Feature.md", "## What\n\n## Why\n", "tpl").await;
    commit_file(&work, ".gitlab/merge_request_templates/Default.md", "Closes #\n", "tpl").await;
    commit_file(&work, ".gitlab/merge_request_templates/notes.txt", "not a template", "tpl").await;
    commit_file(&work, ".github/ISSUE_TEMPLATE/bug.md", "Steps:\n", "tpl").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&srv.state).await;
    let list = dev.ok_get(&tpl("merge_request")).await;
    let names: Vec<&str> = list.as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["Default", "Feature"]);
    assert_eq!(list[1]["content"], "## What\n\n## Why\n");
    // issue templates are for anyone who can open issues
    assert_eq!(rep.ok_get(&tpl("issue")).await[0]["name"], "bug");
    assert_eq!(owner.get(&tpl("nope")).await.0, 400);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn editing_in_the_browser(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, rep, proj, _work) = setup(&srv).await;
    let repo = format!("/api/v1/projects/{proj}/repository");
    let raw = |r: &str, path: &str| format!("{repo}/raw?ref={r}&path={path}");
    let main = owner.ok_get(&format!("{repo}/branches")).await.as_array().unwrap().iter().find(|b| b["name"] == "main").unwrap()["commit"]
        ["id"]
        .as_str()
        .unwrap()
        .to_string();

    // a branch, then a commit on it touching several files
    assert_eq!(rep.post(&format!("{repo}/branches"), json!({ "branch": "docs", "ref": "main" })).await.0, 403);
    dev.ok_post(&format!("{repo}/branches"), json!({ "branch": "docs", "ref": "main" })).await;
    assert_eq!(dev.post(&format!("{repo}/branches"), json!({ "branch": "docs", "ref": "main" })).await.0, 409);
    assert_eq!(dev.post(&format!("{repo}/branches"), json!({ "branch": "bad..name", "ref": "main" })).await.0, 400);
    let c = dev
        .ok_post(
            &format!("{repo}/commits"),
            json!({ "branch": "docs", "commit_message": "Docs", "expected_head": main, "actions": [
                { "action": "update", "file_path": "README.md", "content": "# Updated\n" },
                { "action": "create", "file_path": "docs/guide.md", "content": "Guide\n" },
                { "action": "create", "file_path": "bin.dat", "content": "AAEC", "encoding": "base64" },
            ] }),
        )
        .await;
    assert_eq!(c["branch"], "docs");
    assert_eq!(c["created_branch"], false);
    assert_eq!(dev.get_bytes(&raw("docs", "README.md")).await.1, b"# Updated\n");
    assert_eq!(dev.get_bytes(&raw("docs", "bin.dat")).await.1, vec![0u8, 1, 2]);
    let info = dev.ok_get(&format!("{repo}/commits/{}", c["id"].as_str().unwrap())).await;
    assert_eq!(info["subject"], "Docs");
    assert_eq!(info["author"]["name"], "dave");

    // the editor's view is stale: refused
    let stale = dev
        .post(
            &format!("{repo}/commits"),
            json!({ "branch": "docs", "commit_message": "x", "expected_head": main, "actions": [{ "action": "update", "file_path": "README.md", "content": "y" }] }),
        )
        .await;
    assert_eq!(stale.0, 409, "{}", stale.1);
    // actions that do not fit the tree
    let commits = format!("{repo}/commits");
    let bad = |a: serde_json::Value| dev.post(&commits, json!({ "branch": "docs", "commit_message": "x", "actions": [a] }));
    assert_eq!(bad(json!({ "action": "create", "file_path": "README.md", "content": "x" })).await.0, 409);
    assert_eq!(bad(json!({ "action": "update", "file_path": "nope.md", "content": "x" })).await.0, 409);
    assert_eq!(bad(json!({ "action": "update", "file_path": "../etc/passwd", "content": "x" })).await.0, 400);
    assert_eq!(bad(json!({ "action": "update", "file_path": "README.md", "content": "# Updated\n" })).await.0, 400); // nothing changed

    // a move and a delete, onto a new branch started from docs
    let c = dev
        .ok_post(
            &format!("{repo}/commits"),
            json!({ "branch": "tidy", "start_branch": "docs", "commit_message": "Tidy", "actions": [
                { "action": "move", "file_path": "docs/handbook.md", "previous_path": "docs/guide.md" },
                { "action": "delete", "file_path": "bin.dat" },
            ] }),
        )
        .await;
    assert_eq!(c["created_branch"], true);
    assert_eq!(dev.get_bytes(&raw("tidy", "docs/handbook.md")).await.1, b"Guide\n");
    assert_eq!(dev.get_bytes(&raw("tidy", "bin.dat")).await.0, 404);
    // "a new branch" onto a name that exists: refused, unless replacing it
    let again = json!({ "branch": "tidy", "start_branch": "main", "commit_message": "Again", "actions": [{ "action": "create", "file_path": "again.md", "content": "a" }] });
    let (code, body) = dev.post(&commits, again.clone()).await;
    assert_eq!(code, 400, "{body}");
    let mut forced = again;
    forced["force"] = json!(true);
    dev.ok_post(&commits, forced).await;
    assert_eq!(dev.get_bytes(&raw("tidy", "docs/handbook.md")).await.0, 404); // started over from main
    assert_eq!(dev.get_bytes(&raw("tidy", "again.md")).await.1, b"a");
    wait_jobs(&srv.state).await;

    // main is protected (Maintainers push): a Developer commits elsewhere
    owner
        .ok_post(
            &format!("/api/v1/projects/{proj}/protected_branches"),
            json!({ "name": "main", "push_access_level": "maintainer", "merge_access_level": "maintainer" }),
        )
        .await;
    let (code, body) = dev
        .post(
            &format!("{repo}/commits"),
            json!({ "branch": "main", "commit_message": "x", "actions": [{ "action": "create", "file_path": "z.md", "content": "z" }] }),
        )
        .await;
    assert_eq!(code, 403, "{body}");
    // deleting: not the default branch; others go
    assert_eq!(owner.delete(&format!("{repo}/branches/main")).await.0, 400);
    assert_eq!(dev.delete(&format!("{repo}/branches/tidy")).await.0, 204);
    assert!(!owner.ok_get(&format!("{repo}/branches")).await.to_string().contains("\"tidy\""));

    // /api/v4: GitLab's commit API (Renovate's platformCommit)
    let tok = owner.ok_post("/api/v1/user/tokens", json!({ "name": "t", "scopes": ["api"] })).await["token"].as_str().unwrap().to_string();
    let r = reqwest::Client::new()
        .post(format!("{}/api/v4/projects/{proj}/repository/commits", srv.base))
        .header("PRIVATE-TOKEN", &tok)
        .json(&json!({ "branch": "renovate/x", "start_branch": "main", "commit_message": "Update x", "actions": [{ "action": "create", "file_path": "x.lock", "content": "1" }] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let v: serde_json::Value = r.json().await.unwrap();
    assert_eq!(v["title"], "Update x");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn tags_uploads_and_releases(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, rep, proj, work) = setup(&srv).await;
    let repo = format!("/api/v1/projects/{proj}/repository");
    let rels = format!("/api/v1/projects/{proj}/releases");

    // tags: Developers create them, lightweight or annotated
    assert_eq!(rep.post(&format!("{repo}/tags"), json!({ "tag_name": "v1.0", "ref": "main" })).await.0, 403);
    let t = dev.ok_post(&format!("{repo}/tags"), json!({ "tag_name": "v1.0", "ref": "main" })).await;
    assert_eq!(t["annotated"], false);
    let t = dev.ok_post(&format!("{repo}/tags"), json!({ "tag_name": "v1.1", "ref": "main", "message": "One point one" })).await;
    assert_eq!(t["annotated"], true);
    assert_ne!(t["target"], t["commit"]);
    assert_eq!(dev.post(&format!("{repo}/tags"), json!({ "tag_name": "v1.1", "ref": "main" })).await.0, 409);
    // an annotated tag is deleted by its own value, not its commit's
    assert_eq!(dev.delete(&format!("{repo}/tags/v1.1")).await.0, 204);
    assert!(!dev.ok_get(&format!("{repo}/tags")).await.to_string().contains("v1.1"));

    // uploads: who can see the project may add files; served with safe headers
    let (code, up) = rep.upload(&format!("/api/v1/projects/{proj}/uploads"), "../shot.png", b"\x89PNG fake").await;
    assert_eq!(code, 201, "{up}");
    assert_eq!(up["alt"], "shot.png");
    assert!(up["markdown"].as_str().unwrap().starts_with("![shot.png](/-/project/"), "{up}");
    let png = up["full_path"].as_str().unwrap().to_string();
    let r = rep.req(reqwest::Method::GET, &png).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["content-type"], "image/png");
    assert_eq!(r.headers()["x-content-type-options"], "nosniff");
    assert!(r.headers()["content-disposition"].to_str().unwrap().starts_with("inline"));
    let (_, bin) = dev.upload(&format!("/api/v1/projects/{proj}/uploads"), "app.html", b"<script>alert(1)</script>").await;
    let file = bin["full_path"].as_str().unwrap().to_string();
    let r = dev.req(reqwest::Method::GET, &file).send().await.unwrap();
    assert_eq!(r.headers()["content-type"], "application/octet-stream");
    assert!(r.headers()["content-disposition"].to_str().unwrap().starts_with("attachment"));
    // a private project's files are not for strangers; the name must match
    assert!(matches!(Client::new(&srv.base).get_bytes(&file).await.0, 401 | 404));
    assert_eq!(dev.get_bytes(&file.replace("app.html", "other.html")).await.0, 404);

    // a release on a new tag (with `/`), with an uploaded file and an outside link
    let body = json!({
        "tag_name": "release/v2.0", "ref": "main", "tag_message": "Two", "name": "Two point oh", "description": "Fixes #1",
        "links": [
            { "name": "app", "url": file, "direct_asset_path": "bin/app", "link_type": "package" },
            { "name": "docs", "url": "https://example.com/docs" },
        ],
    });
    assert_eq!(rep.post(&rels, body.clone()).await.0, 403);
    let r = dev.ok_post(&rels, body.clone()).await;
    assert_eq!(r["name"], "Two point oh");
    assert_eq!(r["author_username"], "dave");
    assert_eq!(r["links"].as_array().unwrap().len(), 2);
    assert!(r["links"][0]["href"].as_str().unwrap().starts_with("http"), "{r}");
    assert!(r["commit"]["id"].is_string());
    assert_eq!(dev.post(&rels, body).await.0, 409);
    assert_eq!(dev.post(&rels, json!({ "tag_name": "nope" })).await.0, 400); // no tag, no ref
    let bad = json!({ "tag_name": "v1.0", "links": [{ "name": "x", "url": "javascript:alert(1)" }] });
    assert_eq!(dev.post(&rels, bad).await.0, 400);
    // on an existing tag; listed newest first; addressed by the encoded tag
    dev.ok_post(&rels, json!({ "tag_name": "v1.0", "released_at": "2020-01-01T00:00:00Z" })).await;
    let list = rep.ok_get(&rels).await;
    let tags: Vec<&str> = list.as_array().unwrap().iter().map(|r| r["tag_name"].as_str().unwrap()).collect();
    assert_eq!(tags, vec!["release/v2.0", "v1.0"]);
    let enc = "release%2Fv2.0";
    // a Guest sees releases but not code: no commit, no source archives
    let guest = srv.user("gus", false).await;
    owner.ok_post(&format!("/api/v1/projects/{proj}/members"), json!({ "username": "gus", "access_level": "guest" })).await;
    let seen = guest.ok_get(&format!("{rels}/{enc}")).await;
    assert!(seen["commit"].is_null() && seen["sources"] == json!([]), "{seen}");
    assert!(rep.ok_get(&format!("{rels}/{enc}")).await["commit"].is_object());
    assert_eq!(rep.ok_get(&format!("{rels}/{enc}")).await["description"], "Fixes #1");
    assert_eq!(dev.put(&format!("{rels}/{enc}"), json!({ "description": "Notes" })).await.0, 200);
    assert!(rep.ok_get(&format!("{repo}/tags")).await.to_string().contains("Two point oh"));
    // the asset's permanent URL redirects to the file
    let r = rep.req(reqwest::Method::GET, &format!("/acme/platform/api/-/releases/{enc}/downloads/bin/app")).send().await.unwrap();
    assert_eq!(r.status(), 302);
    assert!(r.headers()["location"].to_str().unwrap().ends_with(&file));

    // removing the link keeps the file (it may be used elsewhere)
    let app = "app";
    let shown = dev.ok_get(&format!("{rels}/{enc}")).await;
    let link_id = shown["links"].as_array().unwrap().iter().find(|l| l["name"] == app).unwrap()["id"].as_i64().unwrap();
    assert_eq!(dev.delete(&format!("{rels}/{enc}/links/{link_id}")).await.0, 204);
    assert_eq!(dev.get_bytes(&file).await.0, 200);

    // a tag deleted by a push takes its release with it
    must(git(&work, &["fetch", "-q", &srv.http_url("dave", REPO), "+refs/tags/*:refs/tags/*"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), ":refs/tags/v1.0"]).await);
    wait_jobs(&srv.state).await;
    assert_eq!(rep.get(&format!("{rels}/v1.0")).await.0, 404);

    // /api/v4, as glab: a token, then a CI job token (JOB-TOKEN)
    let tok = owner.ok_post("/api/v1/user/tokens", json!({ "name": "t", "scopes": ["api"] })).await["token"].as_str().unwrap().to_string();
    let v4 = Client::with_token(&srv.base, &tok);
    let (code, up) = v4.upload(&format!("/api/v4/projects/{proj}/uploads"), "tool.tar.gz", b"tarball").await;
    assert_eq!(code, 201, "{up}");
    let url = format!("{}{}", srv.base, up["full_path"].as_str().unwrap());
    let created = v4
        .ok_post(
            &format!("/api/v4/projects/{proj}/releases"),
            json!({ "tag_name": "v3.0", "ref": "main", "description": "Three", "assets": { "links": [{ "name": "tool", "url": url, "direct_asset_path": "/tool.tar.gz" }] } }),
        )
        .await;
    assert_eq!(
        created["assets"]["links"][0]["direct_asset_url"],
        format!("{}/acme/platform/api/-/releases/v3.0/downloads/tool.tar.gz", srv.state.cfg.server.external_url.trim_end_matches('/'))
    );
    assert_eq!(created["assets"]["sources"].as_array().unwrap().len(), 2);
    assert_eq!(v4.ok_get(&format!("/api/v4/projects/{proj}/repository/tags/v3.0")).await["release"]["tag_name"], "v3.0");
    assert_eq!(v4.ok_get(&format!("/api/v4/projects/{proj}/releases/v3.0/assets/links")).await.as_array().unwrap().len(), 1);
    let dave = dev.ok_get("/api/v1/user").await["id"].as_i64().unwrap();
    let rita = rep.ok_get("/api/v1/user").await["id"].as_i64().unwrap();
    let job = |user: i64| {
        let state = srv.state.clone();
        async move {
            let t = format!("fgcbt-test{user}{}", rand_suffix());
            forgust_db::tokens::create_job_token(
                &state.db,
                &forgust_server::crypto::token_hash(&t),
                proj,
                user,
                chrono::Utc::now() + chrono::Duration::hours(1),
            )
            .await
            .unwrap();
            t
        }
    };
    let jt = job(dave).await;
    let r = reqwest::Client::new()
        .post(format!("{}/api/v4/projects/{proj}/releases", srv.base))
        .header("JOB-TOKEN", &jt)
        .json(&json!({ "tag_name": "v4.0", "ref": "main" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    // on a protected tag, none of a pipeline that is not protected, whoever ran it (m10 has one that is)
    owner.ok_post(&format!("/api/v1/projects/{proj}/protected_tags"), json!({ "name": "p*", "create_access_level": "maintainer" })).await;
    let olivia = owner.ok_get("/api/v1/user").await["id"].as_i64().unwrap();
    let release = async |user: i64, method: reqwest::Method, path: &str, body: serde_json::Value| {
        let url = format!("{}/api/v4/projects/{proj}/releases{path}", srv.base);
        reqwest::Client::new().request(method, url).header("JOB-TOKEN", job(user).await).json(&body).send().await.unwrap().status().as_u16()
    };
    use reqwest::Method;
    assert_eq!(release(dave, Method::POST, "", json!({ "tag_name": "p1", "ref": "main" })).await, 403);
    assert_eq!(release(olivia, Method::POST, "", json!({ "tag_name": "p1", "ref": "main" })).await, 403);
    v4.ok_post(&format!("/api/v4/projects/{proj}/releases"), json!({ "tag_name": "p1", "ref": "main" })).await;
    let link = json!({ "name": "app", "url": "https://example.com/app" });
    assert_eq!(release(dave, Method::POST, "/p1/assets/links", link.clone()).await, 403);
    assert_eq!(release(olivia, Method::POST, "/p1/assets/links", link).await, 403);
    assert_eq!(release(dave, Method::PUT, "/p1", json!({ "description": "Mine" })).await, 403);
    assert_eq!(release(olivia, Method::PUT, "/p1", json!({ "description": "Ours" })).await, 403);
    assert_eq!(release(dave, Method::DELETE, "/p1", json!({})).await, 403);
    let jt = job(rita).await; // a Reporter's job cannot
    let r = reqwest::Client::new()
        .post(format!("{}/api/v4/projects/{proj}/releases", srv.base))
        .header("JOB-TOKEN", &jt)
        .json(&json!({ "tag_name": "v5.0", "ref": "main" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    // GitLab answers a deleted release with its last state
    let gone = reqwest::Client::new()
        .delete(format!("{}/api/v4/projects/{proj}/releases/v3.0", srv.base))
        .header("PRIVATE-TOKEN", &tok)
        .send()
        .await
        .unwrap();
    assert_eq!(gone.status(), 200);

    // deleting the project leaves no file behind in the blob store
    let key = format!("uploads/{proj}/{}", png.split('/').nth(5).unwrap());
    assert!(srv.state.blobs.size(&key).await.unwrap().is_some(), "{key}");
    assert!(matches!(owner.delete(&format!("/api/v1/projects/{proj}")).await.0, 200 | 204));
    forgust_server::services::uploads::drain_deletions(&srv.state).await.unwrap();
    assert!(srv.state.blobs.size(&key).await.unwrap().is_none());
}

/// An immutable release keeps its tag and its links, whoever asks and however; its words may change.
/// Deleted, its tag may go, and never comes back.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn immutable_releases(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, _rep, proj, work) = setup(&srv).await;
    let base = format!("/api/v1/projects/{proj}");
    let (setting, releases) = (format!("{base}/immutable_releases"), format!("{base}/releases"));
    let url = srv.http_url("olivia", REPO);
    let link = |name: &str| json!({ "name": name, "url": format!("https://example.com/{name}") });

    // off at first; a Maintainer's to turn on; what was made before stays as it is
    owner.ok_post(&releases, json!({ "tag_name": "v0", "ref": "main" })).await;
    assert_eq!(owner.ok_get(&setting).await["enabled"], false);
    assert_eq!(dev.put(&setting, json!({ "enabled": true })).await.0, 403);
    for _ in 0..2 {
        assert_eq!(owner.ok_put(&setting, json!({ "enabled": true })).await["enabled"], true);
    }
    assert_eq!(srv.audit_events("immutable_releases_enabled").await.len(), 1, "said once");
    assert_eq!(owner.ok_get(&format!("{releases}/v0")).await["immutable"], false);
    owner.ok_post(&format!("{releases}/v0/links"), link("late")).await;

    // made with its links, which stay; its words change
    let made = owner.ok_post(&releases, json!({ "tag_name": "v1", "ref": "main", "links": [link("app")] })).await;
    assert_eq!((made["immutable"].as_bool(), made["links"].as_array().unwrap().len()), (Some(true), 1), "{made}");
    let v1 = format!("{releases}/v1");
    assert_eq!(owner.post(&format!("{v1}/links"), link("more")).await.0, 403);
    assert_eq!(owner.delete(&format!("{v1}/links/{}", made["links"][0]["id"])).await.0, 403);
    let v4 = format!("/api/v4/projects/{proj}");
    assert_eq!(owner.post(&format!("{v4}/releases/v1/assets/links"), link("more")).await.0, 403);
    assert_eq!(owner.ok_put(&v1, json!({ "description": "Better said" })).await["description"], "Better said");

    // its tag neither moves nor goes: by a push, by either API, with the setting off again
    assert_eq!(owner.ok_put(&setting, json!({ "enabled": false })).await["enabled"], false);
    commit_file(&work, "next.txt", "next\n", "next").await;
    let moved = git(&work, &["push", "-f", &url, "HEAD:refs/tags/v1"]).await;
    assert!(!moved.ok && moved.stderr.contains("its release is immutable"), "{}", moved.stderr);
    let gone = git(&work, &["push", &url, ":refs/tags/v1"]).await;
    assert!(!gone.ok && gone.stderr.contains("its release is immutable"), "{}", gone.stderr);
    let tag = format!("{base}/repository/tags/v1");
    assert_eq!(owner.delete(&tag).await.0, 403);
    assert_eq!(owner.delete(&format!("{v4}/repository/tags/v1")).await.0, 403);
    // nor once a rule protects it, which lets Maintainers delete the others
    owner.ok_post(&format!("{base}/protected_tags"), json!({ "name": "v*", "create_access_level": "maintainer" })).await;
    assert_eq!(owner.delete(&tag).await.0, 403);
    let tags = owner.ok_get(&format!("{base}/repository/tags")).await;
    let of = |name: &str| tags.as_array().unwrap().iter().find(|t| t["name"] == name).unwrap()["immutable"].as_bool().unwrap();
    assert!(of("v1") && !of("v0"), "{tags}");

    // deleted: the tag has no other release, does not move, may go, and does not come back
    assert_eq!(owner.delete(&v1).await.0, 204);
    let tags = owner.ok_get(&format!("{base}/repository/tags")).await;
    let left = tags.as_array().unwrap().iter().find(|t| t["name"] == "v1").unwrap();
    assert_eq!((left["immutable"].as_bool(), left["can_release"].as_bool()), (Some(false), Some(false)), "{left}");
    assert_eq!(owner.post(&releases, json!({ "tag_name": "v1" })).await.0, 409);
    assert!(!git(&work, &["push", "-f", &url, "HEAD:refs/tags/v1"]).await.ok);
    assert!(matches!(owner.delete(&tag).await.0, 200 | 204));
    wait_jobs(&srv.state).await;
    let again = git(&work, &["push", &url, "HEAD:refs/tags/v1"]).await;
    assert!(!again.ok && again.stderr.contains("cannot be used again"), "{}", again.stderr);
    assert_eq!(owner.post(&releases, json!({ "tag_name": "v1", "ref": "main" })).await.0, 409);
    assert!(owner.post(&format!("{base}/repository/tags"), json!({ "tag_name": "v1", "ref": "main" })).await.0 >= 400);
    // the others do as before
    must(git(&work, &["push", "-q", &url, "HEAD:refs/tags/w1"]).await);
    must(git(&work, &["push", "-q", "-f", &url, "main~1:refs/tags/w1"]).await);
}

fn rand_suffix() -> String {
    format!("{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn milestones_and_due_dates(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, rep, proj, work) = setup(&srv).await;
    let ms = format!("/api/v1/projects/{proj}/milestones");
    let issues = format!("/api/v1/projects/{proj}/issues");

    assert_eq!(rep.post(&ms, json!({ "title": "v1" })).await.0, 403);
    let v1 = dev.ok_post(&ms, json!({ "title": "v1", "due_date": "2030-01-31", "description": "**First**, with #1" })).await;
    assert_eq!(v1["state"], "active");
    assert_eq!(v1["iid"], 1);
    assert_eq!(dev.post(&ms, json!({ "title": "v1" })).await.0, 409);
    assert_eq!(dev.post(&ms, json!({ "title": "bad", "due_date": "31/01/2030" })).await.0, 400);
    let v1id = v1["id"].as_i64().unwrap();

    // on issues: Developers set it, with a note; the author may set a due date
    let a = rep.ok_post(&issues, json!({ "title": "A" })).await;
    assert_eq!(rep.put(&format!("{issues}/1"), json!({ "milestone_id": v1id })).await.0, 403);
    let a2 = rep.ok_post(&issues, json!({ "title": "B" })).await;
    let (code, b) = rep.put(&format!("{issues}/2"), json!({ "due_date": "2030-01-15" })).await;
    assert_eq!(code, 200, "{b}");
    assert_eq!(b["due_date"], "2030-01-15");
    assert_eq!(a["iid"], 1);
    assert_eq!(a2["iid"], 2);
    let (_, a) = dev.put(&format!("{issues}/1"), json!({ "milestone_id": v1id })).await;
    assert_eq!(a["milestone_title"], "v1");
    let notes = dev.ok_get(&format!("{issues}/1/notes")).await;
    assert!(notes.to_string().contains("changed milestone to %\\\"v1\\\""), "{notes}");
    // a milestone of another project is refused
    assert_eq!(dev.put(&format!("{issues}/2"), json!({ "milestone_id": 999_999 })).await.0, 400);
    // filters
    let on = dev.ok_get(&format!("{issues}?milestone=v1")).await;
    assert_eq!(on["issues"].as_array().unwrap().len(), 1);
    let none = dev.ok_get(&format!("{issues}?milestone=None")).await;
    assert_eq!(none["issues"][0]["iid"], 2);
    assert_eq!(dev.ok_get(&format!("{issues}?milestone=nope")).await["issues"], json!([]));
    // progress
    dev.put(&format!("{issues}/1"), json!({ "state_event": "close" })).await;
    let shown = rep.ok_get(&format!("{ms}/{v1id}")).await;
    assert_eq!((shown["open_issues"].as_i64(), shown["closed_issues"].as_i64()), (Some(0), Some(1)));
    // its description as it is read, its references as links
    let html = shown["description_html"].as_str().unwrap();
    assert!(html.contains("<strong>First</strong>") && html.contains("/-/issues/1\""), "{html}");

    // on merge requests
    must(git(&work, &["checkout", "-q", "-B", "topic", "main"]).await);
    std::fs::write(work.join("t.txt"), "t\n").unwrap();
    must(git(&work, &["add", "t.txt"]).await);
    must(git(&work, &["commit", "-q", "-m", "t"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), "topic"]).await);
    wait_jobs(&srv.state).await;
    let m = dev
        .ok_post(
            &format!("/api/v1/projects/{proj}/merge_requests"),
            json!({ "source_branch": "topic", "title": "T", "milestone_id": v1id }),
        )
        .await;
    assert_eq!(m["milestone_title"], "v1");
    assert_eq!(dev.ok_get(&format!("/api/v1/projects/{proj}/merge_requests?milestone=v1")).await.as_array().unwrap().len(), 1);
    // who has what is left: an issue its assignees, a merge request too, else its author; and what nobody has
    let who = async |c: &Client| {
        let m = c.ok_get(&format!("{ms}/{v1id}")).await;
        let people: Vec<String> =
            m["holders"].as_array().unwrap().iter().map(|h| format!("{} {}", h["username"].as_str().unwrap(), h["left"])).collect();
        (people, m["unassigned"].as_i64().unwrap())
    };
    assert_eq!(who(&rep).await, (vec!["dave 1".to_string()], 0), "the closed issue is nobody's any more");
    let (rita, dave) = (srv.user_id("rita").await, srv.user_id("dave").await);
    for (title, people) in [("C", vec![rita, dave]), ("D", vec![rita]), ("E", vec![])] {
        dev.ok_post(&issues, json!({ "title": title, "milestone_id": v1id, "assignee_ids": people })).await;
    }
    assert_eq!(who(&rep).await, (vec!["dave 2".to_string(), "rita 2".to_string()], 1));
    let mr = format!("/api/v1/projects/{proj}/merge_requests/{}", m["iid"]);
    dev.ok_put(&mr, json!({ "assignee_ids": [rita] })).await;
    assert_eq!(who(&rep).await, (vec!["rita 3".to_string(), "dave 1".to_string()], 1));
    dev.ok_put(&mr, json!({ "assignee_ids": [] })).await;
    // changes show in the timeline, as on issues
    assert_eq!(dev.put(&mr, json!({ "milestone_id": 0 })).await.0, 200);
    let notes = dev.ok_get(&format!("{mr}/notes")).await.to_string();
    assert!(notes.contains("removed milestone %\\\"v1\\\""), "{notes}");

    // /api/v4: milestones, and issues carrying them; null clears
    let tok = owner.ok_post("/api/v1/user/tokens", json!({ "name": "t", "scopes": ["api"] })).await["token"].as_str().unwrap().to_string();
    let v4 = Client::with_token(&srv.base, &tok);
    let list = v4.ok_get(&format!("/api/v4/projects/{proj}/milestones?title=v1")).await;
    assert_eq!(list[0]["due_date"], "2030-01-31");
    let i = v4.ok_get(&format!("/api/v4/projects/{proj}/issues/1")).await;
    assert_eq!(i["milestone"]["title"], "v1");
    let (code, i) = v4.put(&format!("/api/v4/projects/{proj}/issues/2"), json!({ "due_date": null, "milestone_id": v1id })).await;
    assert_eq!(code, 200, "{i}");
    assert!(i["due_date"].is_null());
    assert_eq!(i["milestone"]["id"], v1id);
    let (_, i) = v4.put(&format!("/api/v4/projects/{proj}/issues/2"), json!({ "milestone_id": null })).await;
    assert!(i["milestone"].is_null());
    let closed = v4.put(&format!("/api/v4/projects/{proj}/milestones/{v1id}"), json!({ "state_event": "close" })).await.1;
    assert_eq!(closed["state"], "closed");

    // refused before anything is created: no stray issue
    let count = || async { dev.ok_get(&format!("{issues}?state=all")).await["issues"].as_array().unwrap().len() };
    let n = count().await;
    assert_eq!(rep.post(&issues, json!({ "title": "X", "milestone_id": v1id })).await.0, 403);
    assert_eq!(rep.post(&issues, json!({ "title": "X", "due_date": "soon" })).await.0, 400);
    assert_eq!(count().await, n);

    // deleting it takes it off everything
    assert_eq!(dev.delete(&format!("{ms}/{v1id}")).await.0, 204);
    assert!(dev.ok_get(&format!("{issues}/1")).await["milestone_id"].is_null());
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn emoji_reactions(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, rep, proj, _work) = setup(&srv).await;
    let issue = format!("/api/v1/projects/{proj}/issues/1");
    rep.ok_post(&format!("/api/v1/projects/{proj}/issues"), json!({ "title": "A" })).await;
    let note = rep.ok_post(&format!("{issue}/notes"), json!({ "body": "Me too" })).await;
    let note_id = note["id"].as_i64().unwrap();

    // toggled on, then off; counted per emoji with who
    assert_eq!(dev.ok_post(&format!("{issue}/reactions"), json!({ "name": "thumbsup" })).await["awarded"], true);
    assert_eq!(rep.ok_post(&format!("{issue}/reactions"), json!({ "name": "thumbsup" })).await["awarded"], true);
    assert_eq!(rep.ok_post(&format!("{issue}/reactions"), json!({ "name": "rocket", "note_id": note_id })).await["awarded"], true);
    let r = dev.ok_get(&format!("{issue}/reactions")).await;
    assert_eq!(r["target"][0]["name"], "thumbsup");
    assert_eq!(r["target"][0]["count"], 2);
    assert_eq!(r["target"][0]["me"], true);
    assert_eq!(r["notes"][note_id.to_string()][0]["name"], "rocket");
    assert_eq!(r["notes"][note_id.to_string()][0]["me"], false);
    assert_eq!(dev.ok_post(&format!("{issue}/reactions"), json!({ "name": "thumbsup" })).await["awarded"], false);
    assert_eq!(dev.ok_get(&format!("{issue}/reactions")).await["target"][0]["count"], 1);
    // only the eight; a comment of another issue is not this one's
    assert_eq!(dev.post(&format!("{issue}/reactions"), json!({ "name": "poop" })).await.0, 400);
    assert_eq!(dev.post(&format!("{issue}/reactions"), json!({ "name": "eyes", "note_id": 999_999 })).await.0, 404);
    // anonymous people see, but do not react (private project: not even see)
    assert!(matches!(Client::new(&srv.base).get(&format!("{issue}/reactions")).await.0, 401 | 404));

    // /api/v4 award_emoji, as GitLab
    let tok = owner.ok_post("/api/v1/user/tokens", json!({ "name": "t", "scopes": ["api"] })).await["token"].as_str().unwrap().to_string();
    let v4 = Client::with_token(&srv.base, &tok);
    let base = format!("/api/v4/projects/{proj}/issues/1/award_emoji");
    let a = v4.ok_post(&base, json!({ "name": "heart" })).await;
    assert_eq!(a["awardable_type"], "Issue");
    assert_eq!(a["user"]["username"], "olivia");
    assert_eq!(v4.post(&base, json!({ "name": "heart" })).await.0, 400);
    let list = v4.ok_get(&base).await;
    assert_eq!(list.as_array().unwrap().len(), 2, "{list}"); // rita's 👍 and this ❤
    let theirs = list.as_array().unwrap().iter().find(|x| x["name"] == "thumbsup").unwrap()["id"].as_i64().unwrap();
    assert_eq!(v4.delete(&format!("{base}/{theirs}")).await.0, 403);
    assert_eq!(v4.delete(&format!("{base}/{}", a["id"])).await.0, 204);
    // the merge request routes are there too (none open here)
    assert_eq!(v4.get(&format!("/api/v4/projects/{proj}/merge_requests/1/award_emoji")).await.0, 404);
}

/// Emails sent so far to `who` whose subject or body contains `text`.
fn mails_to(srv: &TestServer, who: &str, text: &str) -> usize {
    let addr = format!("{who}@example.com");
    srv.state.mailer.sent().iter().filter(|m| m.to.contains(&addr) && (m.subject.contains(text) || m.body.contains(text))).count()
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn notification_levels_and_watching(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, rep, proj, _work) = setup(&srv).await;
    let stranger = srv.user("sam", false).await;
    let settings = format!("/api/v1/projects/{proj}/notification_settings");
    let issues = format!("/api/v1/projects/{proj}/issues");

    // dave watches; sam cannot see the (private) project, whatever he chooses
    assert_eq!(dev.put(&settings, json!({ "level": "watch" })).await.0, 200);
    assert_eq!(dev.ok_get(&settings).await["effective"], "watch");
    assert_eq!(stranger.put(&settings, json!({ "level": "watch" })).await.0, 404);
    assert_eq!(rep.put(&settings, json!({ "level": "loud" })).await.0, 400);

    // a new issue reaches watchers only
    owner.ok_post(&issues, json!({ "title": "First" })).await;
    wait_jobs(&srv.state).await;
    assert_eq!(mails_to(&srv, "dave", "opened issue #1"), 1);
    assert_eq!(mails_to(&srv, "rita", "opened issue #1"), 0);
    let mail = srv.state.mailer.sent().into_iter().find(|m| m.body.contains("opened issue #1")).unwrap();
    assert!(mail.body.contains("/profile/notifications"), "{}", mail.body);

    // rita takes part: closing it reaches her (participating) and dave (watch), not olivia (the actor)
    rep.ok_post(&format!("{issues}/1/notes"), json!({ "body": "Seen it" })).await;
    wait_jobs(&srv.state).await;
    assert_eq!(mails_to(&srv, "olivia", "rita commented"), 1, "the author takes part");
    owner.put(&format!("{issues}/1"), json!({ "state_event": "close" })).await;
    wait_jobs(&srv.state).await;
    assert_eq!(mails_to(&srv, "rita", "closed issue #1"), 1);
    assert_eq!(mails_to(&srv, "dave", "closed issue #1"), 1);
    assert_eq!(mails_to(&srv, "olivia", "closed issue #1"), 0);

    // mention only: activity is quiet, a mention is not
    rep.put(&settings, json!({ "level": "mention" })).await;
    owner.put(&format!("{issues}/1"), json!({ "state_event": "reopen" })).await;
    owner.ok_post(&format!("{issues}/1/notes"), json!({ "body": "@rita can you check?" })).await;
    wait_jobs(&srv.state).await;
    assert_eq!(mails_to(&srv, "rita", "reopened issue #1"), 0);
    assert_eq!(mails_to(&srv, "rita", "mentioned you"), 1);
    // disabled: nothing at all
    rep.put(&settings, json!({ "level": "disabled" })).await;
    owner.ok_post(&format!("{issues}/1/notes"), json!({ "body": "@rita again" })).await;
    wait_jobs(&srv.state).await;
    assert_eq!(mails_to(&srv, "rita", "mentioned you"), 1);

    // a default of watch covers projects one is a member of
    assert_eq!(rep.put(&settings, json!({ "level": "global" })).await.1["effective"], "participating");
    assert_eq!(rep.put("/api/v1/user/notification_settings", json!({ "level": "watch" })).await.0, 200);
    stranger.put("/api/v1/user/notification_settings", json!({ "level": "watch" })).await;
    owner.ok_post(&issues, json!({ "title": "Second" })).await;
    wait_jobs(&srv.state).await;
    assert_eq!(mails_to(&srv, "rita", "opened issue #2"), 1);
    assert_eq!(mails_to(&srv, "sam", "opened issue #2"), 0);

    // someone removed from the project stops hearing about it, watch or not
    let members = owner.ok_get(&format!("/api/v1/projects/{proj}/members")).await.to_string();
    assert!(!members.contains("\"dave\""), "dave is a group member");
    let org = owner.ok_get("/api/v1/groups/acme").await["id"].as_i64().unwrap();
    let dave = dev.ok_get("/api/v1/user").await["id"].as_i64().unwrap();
    assert!(matches!(owner.delete(&format!("/api/v1/groups/{org}/members/{dave}")).await.0, 200 | 204));
    owner.ok_post(&issues, json!({ "title": "Third" })).await;
    wait_jobs(&srv.state).await;
    assert_eq!(mails_to(&srv, "dave", "opened issue #3"), 0);

    // one message per person: their reason in a header and the footer, threads, unsubscribe
    let sent = srv.state.mailer.sent();
    assert!(sent.iter().all(|m| m.to.len() == 1), "one recipient each");
    let opened = sent.iter().find(|m| m.body.contains("opened issue #2") && m.to[0] == "rita@example.com").unwrap();
    assert!(opened.body.contains("You get this because you watch acme/platform/api."), "{}", opened.body);
    let header = |m: &forgust_server::services::notify::Email, k: &str| m.headers.iter().find(|(h, _)| h == k).map(|(_, v)| v.clone());
    assert_eq!(header(opened, "X-Forgust-Notification-Reason").as_deref(), Some("watching"));
    let thread = opened.message_id.clone().unwrap();
    assert!(thread.starts_with("<issue-"), "{thread}");
    let closed = sent.iter().find(|m| m.body.contains("closed issue #1")).unwrap();
    assert!(closed.references.as_deref().unwrap().starts_with("<issue-") && closed.message_id != closed.references);
    let unsub = header(opened, "List-Unsubscribe").unwrap();
    let path = unsub.trim_matches(['<', '>']).split_once("/api/v1/").map(|(_, p)| format!("/api/v1/{p}")).unwrap();
    let anon = Client::new(&srv.base);
    // looking changes nothing (mail scanners follow links); a forged link is refused
    assert_eq!(anon.ok_get(&path).await["emails"], true);
    assert_eq!(anon.get(&format!("{}x", path)).await.0, 404);
    assert_eq!(rep.ok_get(&settings).await["effective"], "watch");
    let r = anon.http.post(format!("{}{path}", srv.base)).body("List-Unsubscribe=One-Click").send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(anon.ok_get(&path).await["emails"], false);
    let own = rep.ok_get(&settings).await;
    assert_eq!((&own["effective"], &own["emails"]), (&json!("watch"), &json!(false)));
    owner.ok_post(&issues, json!({ "title": "Fourth" })).await;
    wait_jobs(&srv.state).await;
    assert_eq!(mails_to(&srv, "rita", "opened issue #4"), 0);
    // the bell goes on, and a level chosen again sends them again
    assert!(rep.ok_get("/api/v1/user/notifications").await.to_string().contains("Fourth"));
    assert_eq!(rep.put(&settings, json!({ "level": "global" })).await.1["emails"], true);
    owner.ok_post(&issues, json!({ "title": "Fifth" })).await;
    wait_jobs(&srv.state).await;
    assert_eq!(mails_to(&srv, "rita", "opened issue #5"), 1);

    // /api/v4, as GitLab
    let tok = owner.ok_post("/api/v1/user/tokens", json!({ "name": "t", "scopes": ["api"] })).await["token"].as_str().unwrap().to_string();
    let v4 = Client::with_token(&srv.base, &tok);
    assert_eq!(v4.ok_get("/api/v4/notification_settings").await["level"], "participating");
    assert_eq!(v4.put(&format!("/api/v4/projects/{proj}/notification_settings"), json!({ "level": "watch" })).await.1["level"], "watch");
}

/// Someone who sees a project without being a member hears of a mention: email, inbox and to-do.
/// An external user does not see an internal one. What a merge closes tells who took part.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn who_sees_a_project_hears_of_it(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, rep, proj, work) = setup(&srv).await;
    let base = format!("/api/v1/projects/{proj}");
    let (sam, eve) = (srv.user("sam", false).await, srv.user("eve", false).await);
    sqlx::query("UPDATE users SET is_external = true WHERE username = 'eve'").execute(&srv.state.db).await.unwrap();
    let heard = |c: &Client| {
        let c = c.clone();
        async move {
            let todos = c.ok_get("/api/v1/user/todos").await.to_string().matches("\"mentioned\"").count();
            let count = c.ok_get("/api/v1/user/notifications").await["items"].as_array().unwrap().len();
            (todos, count)
        }
    };
    let mut expected = [0, 0];
    for (n, (visibility, eve_too)) in [(0, false), (10, false), (20, true)].into_iter().enumerate() {
        sqlx::query("UPDATE namespaces SET visibility = 20").execute(&srv.state.db).await.unwrap();
        sqlx::query("UPDATE projects SET visibility = $1").bind(visibility as i16).execute(&srv.state.db).await.unwrap();
        owner.ok_post(&format!("{base}/issues"), json!({ "title": format!("I{n}"), "description": "@sam @eve look" })).await;
        wait_jobs(&srv.state).await;
        expected[0] += usize::from(visibility > 0);
        expected[1] += usize::from(eve_too);
        assert_eq!(heard(&sam).await, (expected[0], expected[0]), "sam, visibility {visibility}");
        assert_eq!(heard(&eve).await, (expected[1], expected[1]), "eve, visibility {visibility}");
        assert_eq!(mails_to(&srv, "sam", "mentioned you"), expected[0]);
    }
    // private again: neither shows any more
    sqlx::query("UPDATE projects SET visibility = 0").execute(&srv.state.db).await.unwrap();
    assert_eq!(heard(&sam).await, (0, 0));

    // someone who cannot be assigned: no issue is left behind
    let before = owner.ok_get(&format!("{base}/issues")).await["issues"].as_array().unwrap().len();
    let sam_id = srv.user_id("sam").await;
    assert_eq!(owner.post(&format!("{base}/issues"), json!({ "title": "Orphan", "assignee_ids": [sam_id] })).await.0, 400);
    assert_eq!(owner.ok_get(&format!("{base}/issues")).await["issues"].as_array().unwrap().len(), before);

    // a Guest previews what they write, without the titles of merge requests
    push_branch(&srv, &work, "fix", "fix.txt").await;
    dev.ok_post(&format!("{base}/merge_requests"), json!({ "source_branch": "fix", "title": "Secret fix", "description": "Closes #1" }))
        .await;
    owner.ok_post(&format!("{base}/members"), json!({ "username": "sam", "access_level": "guest" })).await;
    let preview = json!({ "text": "**bold** !1" });
    let html = sam.ok_post(&format!("{base}/markdown"), preview.clone()).await.to_string();
    assert!(html.contains("<strong>bold</strong>") && !html.contains("Secret fix"), "{html}");
    assert!(dev.ok_post(&format!("{base}/markdown"), preview).await.to_string().contains("Secret fix"));
    assert_eq!(sam.get(&format!("{base}/templates/issue")).await.0, 200);
    assert!(matches!(sam.get(&format!("{base}/templates/merge_request")).await.0, 403 | 404));

    // closed by a merge: who took part hears
    rep.ok_post(&format!("{base}/issues/1/notes"), json!({ "body": "Seen it" })).await;
    owner.ok_post(&format!("{base}/merge_requests/1/merge"), json!({ "method": "merge" })).await;
    wait_jobs(&srv.state).await;
    assert_eq!(mails_to(&srv, "rita", "closed issue #1"), 1);
    // archived: nobody is assigned
    assert_eq!(owner.ok_get(&format!("{base}/issues/2")).await["can_assign"], true);
    owner.ok_post(&format!("{base}/archive"), json!({})).await;
    assert_eq!(owner.ok_get(&format!("{base}/issues/2")).await["can_assign"], false);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn inbox_and_a_switch_per_kind_and_channel(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, rep, proj, work) = setup(&srv).await;
    let inbox = "/api/v1/user/notifications";
    let channels = "/api/v1/user/notification_channels";
    let of = |v: &serde_json::Value, kind: &str| {
        v["items"].as_array().unwrap().iter().filter(|n| n["kind"] == kind).cloned().collect::<Vec<_>>()
    };

    // everything goes to the app and by email, but the email of a pipeline that passes again
    let all = dev.ok_get(channels).await;
    assert_eq!(all.as_array().unwrap().len(), 7, "{all}");
    assert!(
        all.as_array()
            .unwrap()
            .iter()
            .all(|c| c["web"] == true && c["screen"] == true && (c["email"] == true) == (c["kind"] != "pipeline_fixed")),
        "{all}"
    );
    assert_eq!(dev.ok_put(channels, json!({ "kind": "activity", "channel": "screen", "enabled": false })).await[2]["screen"], false);
    assert!(matches!(dev.put(channels, json!({ "kind": "loud", "channel": "web", "enabled": false })).await.0, 400 | 422));
    assert!(matches!(dev.put(channels, json!({ "kind": "review", "channel": "pager", "enabled": false })).await.0, 400 | 422));
    // every kind the server knows is one the database takes
    for c in all.as_array().unwrap() {
        dev.ok_put(channels, json!({ "kind": c["kind"], "channel": "web", "enabled": true })).await;
    }

    // an approval reaches the author: the bell and an email
    push_branch(&srv, &work, "feature", "a.txt").await;
    let mrs = format!("/api/v1/projects/{proj}/merge_requests");
    dev.ok_post(&mrs, json!({ "source_branch": "feature", "target_branch": "main", "title": "Add a" })).await;
    rep.ok_post(&format!("{mrs}/1/approve"), json!({})).await;
    wait_jobs(&srv.state).await;
    let mine = dev.ok_get(inbox).await;
    let reviews = of(&mine, "review");
    assert_eq!(reviews.len(), 1, "{mine}");
    assert_eq!(mine["unread"], 1, "{mine}");
    let n = &reviews[0];
    assert_eq!((n["summary"].as_str(), n["title"].as_str(), n["actor_username"].as_str()), (Some("approved"), Some("Add a"), Some("rita")));
    assert_eq!((n["target_type"].as_str(), n["target_iid"].as_i64(), n["read"].as_bool()), (Some("merge_request"), Some(1), Some(false)));
    assert_eq!(mails_to(&srv, "dave", "rita approved merge request !1"), 1);
    // approving again says nothing new
    rep.ok_post(&format!("{mrs}/1/approve"), json!({})).await;
    wait_jobs(&srv.state).await;
    assert_eq!(of(&dev.ok_get(inbox).await, "review").len(), 1);
    // not who approved, and nobody reads another's inbox
    assert_eq!(rep.ok_get(inbox).await["unread"], 0);
    let id = n["id"].as_i64().unwrap();
    assert_eq!(rep.post(&format!("{inbox}/{id}/read"), json!({})).await.0, 404);

    // read it; then all
    assert_eq!(dev.ok_post(&format!("{inbox}/{id}/read"), json!({})).await["unread"], 0);
    assert_eq!(dev.post(&format!("{inbox}/{id}/read"), json!({})).await.0, 200, "reading it again is not an error");
    assert_eq!(of(&dev.ok_get(inbox).await, "review")[0]["read"], true);

    // email off for reviews: the bell only; then the bell off too
    let set = dev.ok_put(channels, json!({ "kind": "review", "channel": "email", "enabled": false })).await;
    assert!(set.as_array().unwrap().iter().any(|c| c["kind"] == "review" && c["web"] == true && c["email"] == false), "{set}");
    rep.ok_post(&format!("{mrs}/1/request_changes"), json!({})).await;
    wait_jobs(&srv.state).await;
    assert_eq!(of(&dev.ok_get(inbox).await, "review").len(), 2);
    assert_eq!(mails_to(&srv, "dave", "rita requested changes"), 0);
    dev.ok_put(channels, json!({ "kind": "review", "channel": "web", "enabled": false })).await;
    rep.ok_post(&format!("{mrs}/1/approve"), json!({})).await;
    wait_jobs(&srv.state).await;
    assert_eq!(of(&dev.ok_get(inbox).await, "review").len(), 2);
    assert_eq!(mails_to(&srv, "dave", "rita approved merge request !1"), 1);

    // the other kinds are untouched: a comment is activity, a mention a mention
    owner.ok_post(&format!("{mrs}/1/notes"), json!({ "body": "Looks fine @dave" })).await;
    wait_jobs(&srv.state).await;
    let mine = dev.ok_get(inbox).await;
    assert_eq!(of(&mine, "mention")[0]["summary"], "mentioned you", "{mine}");
    assert_eq!(mails_to(&srv, "dave", "mentioned you"), 1);
    assert_eq!(dev.ok_post(&format!("{inbox}/read"), json!({})).await["unread"], 0);

    // a pipeline that fails tells who started it and the author of its merge request
    let broken = "on: [push, merge_request]\njobs:\n  job:\n    image: alpine\n    stepz: []\n";
    std::fs::create_dir_all(work.join(".forgust/workflows")).unwrap();
    std::fs::write(work.join(".forgust/workflows/ci.yml"), broken).unwrap();
    must(git(&work, &["add", "."]).await);
    must(git(&work, &["commit", "-qm", "ci"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "feature"]).await);
    wait_jobs(&srv.state).await;
    for who in [&owner, &dev] {
        let got = who.ok_get(inbox).await;
        let failed = of(&got, "pipeline_failed");
        // the branch's pipeline and the merge request's: a broken config fails both
        assert_eq!(failed.len(), 2, "{got}");
        assert_eq!((failed[0]["target_type"].as_str(), failed[0]["summary"].as_str()), (Some("pipeline"), Some("failed")), "{got}");
        assert!(failed[0]["title"].as_str().unwrap().ends_with("on feature"), "{got}");
    }
    assert_eq!(mails_to(&srv, "olivia", "failed on feature"), 2);
    assert!(of(&rep.ok_get(inbox).await, "pipeline_failed").is_empty(), "rita has nothing to do with it");

    // a level of disabled for the project: nothing, in the app either
    dev.put(&format!("/api/v1/projects/{proj}/notification_settings"), json!({ "level": "disabled" })).await;
    owner.ok_post(&format!("{mrs}/1/notes"), json!({ "body": "@dave again" })).await;
    wait_jobs(&srv.state).await;
    assert_eq!(of(&dev.ok_get(inbox).await, "mention").len(), 1);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn instance_search_sees_only_what_it_may(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, rep, proj, work) = setup(&srv).await;
    let stranger = srv.user("sam", false).await;
    let guest = srv.user("gus", false).await;
    owner.ok_post(&format!("/api/v1/projects/{proj}/members"), json!({ "username": "gus", "access_level": "guest" })).await;
    // private project: an issue and an MR with a telling title
    owner.ok_post(&format!("/api/v1/projects/{proj}/issues"), json!({ "title": "Secret launch plan" })).await;
    must(git(&work, &["checkout", "-q", "-B", "launch", "main"]).await);
    std::fs::write(work.join("l.txt"), "l\n").unwrap();
    must(git(&work, &["add", "l.txt"]).await);
    must(git(&work, &["commit", "-q", "-m", "l"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), "launch"]).await);
    wait_jobs(&srv.state).await;
    dev.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), json!({ "source_branch": "launch", "title": "Secret launch code" }))
        .await;
    // a public project with an open issue
    let pubg =
        owner.ok_post("/api/v1/groups", json!({ "name": "Open", "path": "open", "visibility": "public" })).await["id"].as_i64().unwrap();
    let open =
        owner.ok_post("/api/v1/projects", json!({ "name": "Site", "path": "site", "namespace_id": pubg, "visibility": "public" })).await;
    owner.ok_post(&format!("/api/v1/projects/{}/issues", open["id"]), json!({ "title": "Public launch page" })).await;
    owner.ok_post(&format!("/api/v1/projects/{}/issues", open["id"]), json!({ "title": "100% coverage_goal" })).await;

    // members see both; a Reporter the MR too
    let r = rep.ok_get("/api/v1/search?q=launch").await;
    assert_eq!(r["counts"]["issues"], 2, "{r}");
    assert_eq!(r["counts"]["merge_requests"], 1);
    assert_eq!(r["merge_requests"][0]["title"], "Secret launch code");
    // a Guest sees the private issue, not the code (no MR, not even counted)
    let g = guest.ok_get("/api/v1/search?q=launch").await;
    assert_eq!(g["counts"]["issues"], 2);
    assert_eq!(g["counts"]["merge_requests"], 0, "{g}");
    assert_eq!(g["merge_requests"], json!([]));
    // a stranger and anonymous people: the public project only
    for c in [&stranger, &Client::new(&srv.base)] {
        let s = c.ok_get("/api/v1/search?q=launch").await;
        assert_eq!(s["counts"]["issues"], 1, "{s}");
        assert_eq!(s["issues"][0]["title"], "Public launch page");
        assert_eq!(s["counts"]["merge_requests"], 0);
        assert!(!s.to_string().contains("Secret"));
        assert_eq!(s["counts"]["projects"], 0);
    }
    // a project comes with what its row shows in any list: its picture, its stars, whether it is archived
    let path = format!("/api/v1/projects/{}", open["id"]);
    let site = async || stranger.ok_get("/api/v1/search?q=site&scope=projects").await["projects"][0].clone();
    let found = site().await;
    assert_eq!((&found["full_path"], &found["visibility"]), (&json!("open/site"), &json!(20)), "{found}");
    assert_eq!((&found["avatar_url"], &found["star_count"], &found["archived"]), (&json!(null), &json!(0), &json!(false)), "{found}");
    stranger.ok_put(&format!("{path}/star"), json!({})).await;
    sqlx::query("UPDATE projects SET avatar_at = now(), archived_at = now() WHERE id = $1")
        .bind(open["id"].as_i64())
        .execute(&srv.state.db)
        .await
        .unwrap();
    let found = site().await;
    assert!(found["avatar_url"].as_str().unwrap().starts_with(&format!("{path}/avatar?v=")), "{found}");
    assert_eq!((&found["star_count"], &found["archived"]), (&json!(1), &json!(true)), "{found}");
    // LIKE characters match themselves
    assert_eq!(stranger.ok_get("/api/v1/search?q=100%25").await["counts"]["issues"], 1);
    assert_eq!(stranger.ok_get("/api/v1/search?q=e_g").await["counts"]["issues"], 1);
    assert_eq!(stranger.ok_get("/api/v1/search?q=%25").await["counts"]["issues"], 1);
    assert_eq!(stranger.ok_get("/api/v1/search?q=_").await["counts"]["issues"], 1);
    // paging one scope, states
    let p = rep.ok_get("/api/v1/search?q=launch&scope=issues&state=opened&per_page=1&page=2").await;
    assert_eq!(p["issues"].as_array().unwrap().len(), 1);
    assert_eq!(p["projects"], json!([]));
    assert_eq!(rep.get("/api/v1/search?q=").await.0, 400);
    // first: the first kind that finds something, a page of it, and which it was
    let f = rep.ok_get("/api/v1/search?q=launch&scope=first").await;
    assert_eq!(f["scope"], "issues", "{f}");
    assert_eq!(f["issues"].as_array().unwrap().len(), 2);
    assert_eq!(f["merge_requests"], json!([]));
    assert_eq!(rep.ok_get("/api/v1/search?q=site&scope=first").await["scope"], "projects");
    // merged: issues have none, the merge requests answer
    let m = rep.ok_get("/api/v1/search?q=launch&scope=first&state=merged").await;
    assert_eq!(m["scope"], "merge_requests", "{m}");
    // nothing found: the first tab
    assert_eq!(rep.ok_get("/api/v1/search?q=zzzz&scope=first").await["scope"], "issues");
    assert_eq!(rep.ok_get("/api/v1/search?q=launch").await["scope"], "all");
}

/// The same search in one project, or in one group and its subgroups: only what is there, and only
/// for who may see the place.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_search_looks_in_one_project_or_one_group(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, rep, proj, work) = setup(&srv).await;
    let (guest, stranger) = (srv.user("gus", false).await, srv.user("sam", false).await);
    owner.ok_post(&format!("/api/v1/projects/{proj}/members"), json!({ "username": "gus", "access_level": "guest" })).await;
    push_branch(&srv, &work, "vat", "vat.txt").await;
    dev.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), json!({ "source_branch": "vat", "title": "VAT here" })).await;
    // an issue in each: the project, one in a subgroup of its organization, one in an organization
    // whose path starts the same, one whose path a LIKE would take for the subgroup's
    let detail = owner.ok_get(&format!("/api/v1/projects/{proj}")).await;
    let org = detail["ancestors"][0].clone();
    assert_eq!((&org["kind"], &org["full_path"]), (&json!("group"), &json!("acme")), "{detail}");
    let group = async |path: &str, parent: &serde_json::Value| {
        owner.ok_post("/api/v1/groups", json!({ "name": path, "path": path, "parent_id": parent })).await["id"].clone()
    };
    let project = async |group: &serde_json::Value, name: &str| {
        let p = owner.ok_post("/api/v1/projects", json!({ "name": name, "path": "vat-api", "namespace_id": group })).await;
        owner.ok_post(&format!("/api/v1/projects/{}/issues", p["id"]), json!({ "title": format!("VAT in {name}") })).await;
    };
    owner.ok_post(&format!("/api/v1/projects/{proj}/issues"), json!({ "title": "VAT in the project" })).await;
    project(&group("back_end", &org["id"]).await, "the subgroup").await;
    project(&group("backxend", &org["id"]).await, "its neighbour").await;
    project(&group("acme-labs", &json!(null)).await, "another organization").await;
    let titles = |r: &serde_json::Value| -> Vec<String> {
        let mut found: Vec<_> =
            r["issues"].as_array().unwrap().iter().map(|i| i["title"].as_str().unwrap()["VAT in ".len()..].to_owned()).collect();
        found.sort();
        found
    };
    let counts = |r: &serde_json::Value| ["issues", "merge_requests", "projects"].map(|k| r["counts"][k].as_i64().unwrap());

    // the project, by its path or its id: no project is found in a project, even by its own name
    for id in [REPO.replace('/', "%2F"), proj.to_string()] {
        let r = owner.ok_get(&format!("/api/v1/search?q=vat&project_id={id}")).await;
        assert_eq!((titles(&r), counts(&r)), (vec!["the project".into()], [1, 1, 0]), "{r}");
        let named = owner.ok_get(&format!("/api/v1/search?q={}&scope=first&project_id={id}", REPO.rsplit('/').next().unwrap())).await;
        assert_eq!((&named["scope"], &named["counts"]["projects"]), (&json!("issues"), &json!(0)), "{named}");
        assert!(
            owner.ok_get(&format!("/api/v1/search?q=a&scope=projects&project_id={id}")).await["projects"].as_array().unwrap().is_empty()
        );
    }
    // its organization, subgroups included; one of these; everywhere
    let r = owner.ok_get("/api/v1/search?q=vat&group_id=acme").await;
    assert_eq!((titles(&r), counts(&r)), (vec!["its neighbour".into(), "the project".into(), "the subgroup".into()], [3, 1, 2]), "{r}");
    assert_eq!(r["projects"].as_array().unwrap().len(), 2, "{r}");
    let r = owner.ok_get("/api/v1/search?q=vat&group_id=ACME%2Fback_end").await;
    assert_eq!((titles(&r), counts(&r)), (vec!["the subgroup".into()], [1, 0, 1]), "{r}");
    assert_eq!(counts(&owner.ok_get("/api/v1/search?q=vat").await), [4, 1, 3]);

    // what a Guest of the project may read there: its issues, not its merge requests
    let here = format!("/api/v1/search?q=vat&project_id={proj}");
    assert_eq!(counts(&guest.ok_get(&here).await), [1, 0, 0]);
    assert_eq!(counts(&rep.ok_get(&here).await), [1, 1, 0]);
    assert_eq!(counts(&guest.ok_get("/api/v1/search?q=vat&group_id=acme").await), [1, 0, 0]);
    // a place one may not see is not there
    for (who, at) in
        [(&stranger, "group_id=acme".to_owned()), (&stranger, format!("project_id={proj}")), (&guest, "group_id=acme-labs".into())]
    {
        assert_eq!(who.get(&format!("/api/v1/search?q=vat&{at}")).await.0, 404, "{at}");
    }
    assert_eq!(owner.get("/api/v1/search?q=vat&project_id=acme%2Fgone").await.0, 404);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn protected_tags(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, _rep, proj, work) = setup(&srv).await;
    let repo = format!("/api/v1/projects/{proj}/repository");
    let rels = format!("/api/v1/projects/{proj}/releases");
    assert_eq!(dev.post(&format!("/api/v1/projects/{proj}/protected_tags"), json!({ "name": "v*" })).await.0, 403);
    let list = owner
        .ok_post(&format!("/api/v1/projects/{proj}/protected_tags"), json!({ "name": "v*", "create_access_level": "maintainer" }))
        .await;
    assert_eq!(list[0]["create_access_level"], "maintainer");

    // creating: Maintainers only for v*, anyone who pushes for the rest
    let (code, body) = dev.post(&format!("{repo}/tags"), json!({ "tag_name": "v1.0", "ref": "main" })).await;
    assert_eq!(code, 403, "{body}");
    dev.ok_post(&format!("{repo}/tags"), json!({ "tag_name": "nightly", "ref": "main" })).await;
    owner.ok_post(&format!("{repo}/tags"), json!({ "tag_name": "v1.0", "ref": "main" })).await;
    // a release on a new protected tag creates the tag: refused for a Developer
    assert_eq!(dev.post(&rels, json!({ "tag_name": "v2.0", "ref": "main" })).await.0, 403);
    // on the existing one too: its release is as protected as the tag
    let first = json!({ "tag_name": "v1.0", "description": "First", "links": [{ "name": "app", "url": "https://example.com/app" }] });
    let (code, body) = dev.post(&rels, first.clone()).await;
    assert!(code == 403 && body.to_string().contains("maintainer"), "{code} {body}");
    let made = owner.ok_post(&rels, first).await;
    assert_eq!(made["can_change"], true);
    let link = format!("{rels}/v1.0/links/{}", made["links"][0]["id"]);
    let swap = json!({ "name": "app2", "url": "https://evil.example/app" });
    assert_eq!(dev.put(&format!("{rels}/v1.0"), json!({ "description": "Mine" })).await.0, 403);
    assert_eq!(dev.post(&format!("{rels}/v1.0/links"), swap.clone()).await.0, 403);
    assert_eq!(dev.delete(&link).await.0, 403);
    assert_eq!(dev.delete(&format!("{rels}/v1.0")).await.0, 403);
    let seen = dev.ok_get(&format!("{rels}/v1.0")).await;
    assert_eq!((&seen["description"], &seen["links"][0]["name"], &seen["can_change"]), (&json!("First"), &json!("app"), &json!(false)));
    let tags = dev.ok_get(&format!("{repo}/tags")).await;
    let can = |n: &str| tags.as_array().unwrap().iter().find(|t| t["name"] == n).unwrap()["can_release"].clone();
    assert_eq!((can("v1.0"), can("nightly")), (json!(false), json!(true)));
    // a tag no rule matches: any Developer
    dev.ok_post(&rels, json!({ "tag_name": "nightly" })).await;
    assert_eq!(dev.put(&format!("{rels}/nightly"), json!({ "description": "Tonight" })).await.0, 200);
    // what a Maintainer changes is kept by the audit log, with what it was
    assert_eq!(owner.put(&format!("{rels}/v1.0"), json!({ "description": "Second" })).await.0, 200);
    owner.ok_post(&format!("{rels}/v1.0/links"), swap).await;
    assert_eq!(owner.delete(&link).await.0, 204);
    let kept = async |action| {
        let rows = srv.audit_events(action).await;
        rows.into_iter().map(|(_, _, details)| details).find(|d| d["tag"] == "v1.0").unwrap()
    };
    let d = kept("release_updated").await;
    assert_eq!((&d["description"], &d["previous"]), (&json!("Second"), &json!({ "description": "First" })), "{d}");
    assert_eq!(kept("release_link_added").await["url"], "https://evil.example/app");
    assert_eq!(kept("release_link_deleted").await["url"], "https://example.com/app");

    // pushes: no creating (Developer), no moving or deleting (anyone)
    let url = |u: &str| srv.http_url(u, REPO);
    must(git(&work, &["tag", "v9"]).await);
    let out = git(&work, &["push", &url("dave"), "v9"]).await;
    assert!(!out.ok && out.stderr.contains("protected tag v9"), "{}", out.stderr);
    must(git(&work, &["fetch", "-q", &url("olivia"), "+refs/tags/*:refs/tags/*"]).await);
    let out = git(&work, &["push", &url("olivia"), ":refs/tags/v1.0"]).await;
    assert!(!out.ok && out.stderr.contains("cannot delete the protected tag"), "{}", out.stderr);
    must(git(&work, &["commit", "-q", "--allow-empty", "-m", "moved"]).await);
    must(git(&work, &["tag", "-f", "v1.0"]).await);
    let out = git(&work, &["push", "-f", &url("olivia"), "v1.0"]).await;
    assert!(!out.ok && out.stderr.contains("cannot update the protected tag"), "{}", out.stderr);
    // unprotected tags behave as before
    must(git(&work, &["tag", "other"]).await);
    must(git(&work, &["push", "-q", &url("dave"), "other"]).await);

    // deleting in Forgust: Maintainers only, and the release goes with it
    assert_eq!(dev.delete(&format!("{repo}/tags/v1.0")).await.0, 403);
    assert_eq!(owner.delete(&format!("{repo}/tags/v1.0")).await.0, 204);
    wait_jobs(&srv.state).await;
    assert_eq!(owner.get(&format!("{rels}/v1.0")).await.0, 404);

    // /api/v4, as GitLab
    let tok = owner.ok_post("/api/v1/user/tokens", json!({ "name": "t", "scopes": ["api"] })).await["token"].as_str().unwrap().to_string();
    let v4 = Client::with_token(&srv.base, &tok);
    let l = v4.ok_get(&format!("/api/v4/projects/{proj}/protected_tags")).await;
    assert_eq!(l[0]["create_access_levels"][0]["access_level"], 40);
    assert_eq!(v4.delete(&format!("/api/v4/projects/{proj}/protected_tags/v*")).await.0, 204);
    dev.ok_post(&format!("{repo}/tags"), json!({ "tag_name": "v3.0", "ref": "main" })).await;
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn upload_limits_and_storage(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| {
        c.limits.max_upload_bytes = 2 << 20;
        c.limits.max_upload_bytes_non_member = 1 << 20;
        c.limits.uploads_per_hour = 3;
    })
    .await;
    let owner = srv.user("olivia", false).await;
    let visitor = srv.user("vic", false).await;
    let g =
        owner.ok_post("/api/v1/groups", json!({ "name": "Open", "path": "open", "visibility": "public" })).await["id"].as_i64().unwrap();
    let proj =
        owner.ok_post("/api/v1/projects", json!({ "name": "Site", "path": "site", "namespace_id": g, "visibility": "public" })).await["id"]
            .as_i64()
            .unwrap();
    let up = format!("/api/v1/projects/{proj}/uploads");
    let mb = |n: usize| vec![7u8; n << 20];

    // a visitor of a public project gets the smaller size; a member the full one
    assert_eq!(visitor.upload(&up, "big.bin", &[mb(1), vec![1]].concat()).await.0, 413);
    assert_eq!(visitor.upload(&up, "small.bin", &mb(0)).await.0, 201);
    assert_eq!(owner.upload(&up, "big.bin", &mb(1)).await.0, 201);
    assert_eq!(owner.upload(&up, "huge.bin", &[mb(2), vec![1]].concat()).await.0, 413);
    // so many files an hour, then 429
    assert_eq!(owner.upload(&up, "two.txt", b"2").await.0, 201);
    assert_eq!(owner.upload(&up, "three.txt", b"3").await.0, 201);
    let (code, body) = owner.upload(&up, "four.txt", b"4").await;
    assert_eq!(code, 429, "{body}");

    // what the project stores, for its Maintainers
    let s = owner.ok_get(&format!("/api/v1/projects/{proj}/storage")).await;
    assert_eq!(s["uploads_count"], 4);
    assert_eq!(s["uploads_bytes"], (1 << 20) + 2);
    assert_eq!(visitor.get(&format!("/api/v1/projects/{proj}/storage")).await.0, 403);
}

/// Pushes write branches and tags only, a tag cannot take a branch's name (or
/// the reverse), and what Forgust reads ignores refs/replace and prefers branches.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn only_branches_and_tags_are_pushed(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, _rep, proj, work) = setup(&srv).await;
    let url = srv.http_url("dave", REPO);
    let main = must(git(&work, &["rev-parse", "main"]).await).trim().to_string();
    let readme = must(git(&work, &["rev-parse", "main:README.md"]).await).trim().to_string();

    // an evil README on a side branch, then refs/replace/<main's README> pointing at it
    must(git(&work, &["checkout", "-q", "-b", "side"]).await);
    commit_file(&work, "README.md", "evil\n", "evil").await;
    let evil = must(git(&work, &["rev-parse", "side:README.md"]).await).trim().to_string();
    must(git(&work, &["push", "-q", &url, "side"]).await);
    let out = git(&work, &["push", &url, &format!("{evil}:refs/replace/{readme}")]).await;
    assert!(!out.ok && out.stderr.contains("only branches and tags"), "{}", out.stderr);
    let out = git(&work, &["push", &url, "side:refs/notes/commits"]).await;
    assert!(!out.ok && out.stderr.contains("only branches and tags"), "{}", out.stderr);

    // a tag named like a branch, by API or push, and a branch named like a tag
    let repo = format!("/api/v1/projects/{proj}/repository");
    let (code, body) = dev.post(&format!("{repo}/tags"), json!({ "tag_name": "main", "ref": "side" })).await;
    assert_eq!(code, 403, "{body}");
    let out = git(&work, &["push", &url, "side:refs/tags/main"]).await;
    assert!(!out.ok && out.stderr.contains("already uses that name"), "{}", out.stderr);
    dev.ok_post(&format!("{repo}/tags"), json!({ "tag_name": "nightly", "ref": "side" })).await;
    let (code, body) = dev.post(&format!("{repo}/branches"), json!({ "branch": "nightly", "ref": "main" })).await;
    assert_eq!(code, 403, "{body}");

    // refs written behind Forgust's back (older versions allowed both) change nothing it reads
    srv.state.storage.update_ref(proj, &format!("refs/replace/{readme}"), &evil, None).await.unwrap();
    srv.state.storage.update_ref(proj, "refs/tags/main", must(git(&work, &["rev-parse", "side"]).await).trim(), None).await.unwrap();
    let commit = owner.ok_get(&format!("/api/v4/projects/{proj}/repository/commits/main")).await;
    assert_eq!(commit["id"], main.as_str());
    let (code, raw) = owner.get_bytes(&format!("/api/v4/projects/{proj}/repository/files/README.md/raw?ref=main")).await;
    assert_eq!(code, 200);
    assert!(String::from_utf8_lossy(&raw).starts_with("# Demo"), "{}", String::from_utf8_lossy(&raw));
    // blame runs a fresh git process (the long-lived readers loaded refs before the plant)
    let blame = owner.ok_get(&format!("/api/v1/projects/{proj}/repository/blame?ref=main&path=README.md")).await;
    let lines: Vec<&str> =
        blame["hunks"].as_array().unwrap().iter().flat_map(|h| h["lines"].as_array().unwrap()).map(|l| l.as_str().unwrap()).collect();
    assert_eq!(lines.first(), Some(&"# Demo"), "{lines:?}");
    // and a reader opened after the plant (gix, then cat-file), as the CI config is read
    use forgust_storage::Storage as _;
    let fresh = forgust_server::app::storage_for(&srv.state.cfg);
    let blob = fresh.blob(proj, &main, "README.md", 1 << 20).await.unwrap();
    assert!(String::from_utf8_lossy(&blob.data).starts_with("# Demo"), "{}", String::from_utf8_lossy(&blob.data));
    let by_id = fresh.blob_by_id(proj, &readme, 1 << 20).await.unwrap();
    assert!(String::from_utf8_lossy(&by_id).starts_with("# Demo"));
}

/// Internal projects are not for external users or bots, in search and
/// contributions too; a Guest does not learn merge request titles.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn internal_and_guest_visibility(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, _rep, proj, work) = setup(&srv).await;
    let ext = srv.user("ext", false).await;
    let plain = srv.user("plain", false).await;
    let guest = srv.user("gina", false).await;
    sqlx::query("UPDATE users SET is_external = true WHERE username = 'ext'").execute(&srv.state.db).await.unwrap();
    // (straight in the table: the groups above are private)
    sqlx::query("UPDATE projects SET visibility = 10 WHERE id = $1").bind(proj).execute(&srv.state.db).await.unwrap();
    owner.ok_post(&format!("/api/v1/projects/{proj}/issues"), json!({ "title": "Quarterly secret plan" })).await;
    let found = |c: &Client| {
        let c = c.clone();
        async move { c.ok_get("/api/v1/search?q=secret%20plan&scope=issues").await["counts"]["issues"].as_i64().unwrap() }
    };
    assert_eq!(found(&plain).await, 1);
    assert_eq!(found(&ext).await, 0);
    let contrib = ext.ok_get("/api/v1/users/olivia/contributions").await;
    assert_eq!(contrib["activity"].as_array().unwrap().len(), 0, "{contrib}");

    // back to private, with a Guest: `!1` in an issue does not show the MR's title to them
    sqlx::query("UPDATE projects SET visibility = 0 WHERE id = $1").bind(proj).execute(&srv.state.db).await.unwrap();
    owner.ok_post(&format!("/api/v1/projects/{proj}/members"), json!({ "username": "gina", "access_level": "guest" })).await;
    push_branch(&srv, &work, "topic", "t.txt").await;
    dev.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), json!({ "source_branch": "topic", "title": "Hidden acquisition" }))
        .await;
    let issue =
        owner.ok_post(&format!("/api/v1/projects/{proj}/issues"), json!({ "title": "See", "description": "see !1 and @gina" })).await;
    let path = format!("/api/v1/projects/{proj}/issues/{}", issue["iid"]);
    assert!(dev.ok_get(&path).await["description_html"].as_str().unwrap().contains("Hidden acquisition"));
    assert!(!guest.ok_get(&path).await["description_html"].as_str().unwrap().contains("Hidden acquisition"));
}

/// Over git HTTP an anonymous caller cannot tell a private project from a missing one.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn git_http_hides_private_paths(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (_owner, _dev, _rep, _proj, _work) = setup(&srv).await;
    let status = |path: &str| {
        let url = format!("{}/{path}.git/info/refs?service=git-upload-pack", srv.base);
        async move { reqwest::get(url).await.unwrap().status().as_u16() }
    };
    assert_eq!(status(REPO).await, 401);
    assert_eq!(status("acme/platform/nope").await, 401);
    assert_eq!(status("nobody/nothing").await, 401);
}

/// Stars: a person's own mark on a project they may read; its count for everyone; the list of
/// one's starred projects, the latest first, without those one may no longer read.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn project_stars(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, _rep, proj, _work) = setup(&srv).await;
    let stranger = srv.user("sam", false).await;
    let anon = Client::new(&srv.base);
    let star = format!("/api/v1/projects/{proj}/star");
    let detail = format!("/api/v1/projects/{proj}");
    let ids = |v: serde_json::Value| v.as_array().unwrap().iter().map(|p| p["id"].as_i64().unwrap()).collect::<Vec<_>>();

    // none yet; dave stars it, twice: one star, his own
    let d = owner.ok_get(&detail).await;
    assert_eq!((&d["star_count"], &d["starred"]), (&json!(0), &json!(false)));
    assert_eq!(dev.put(&star, json!({})).await.1, json!({ "starred": true, "star_count": 1 }));
    assert_eq!(dev.put(&star, json!({})).await.1["star_count"], 1);
    assert_eq!(dev.ok_get(&detail).await["starred"], true);
    let d = owner.ok_get(&detail).await;
    assert_eq!((&d["star_count"], &d["starred"]), (&json!(1), &json!(false)));
    // a private project: a stranger cannot star it, nor tell it exists; signed out, no star at all
    assert_eq!(stranger.put(&star, json!({})).await.0, 404);
    assert_eq!(anon.put(&star, json!({})).await.0, 401);

    // a public project: anyone signed in stars it, anyone sees the count
    let pubg =
        owner.ok_post("/api/v1/groups", json!({ "name": "Open", "path": "open", "visibility": "public" })).await["id"].as_i64().unwrap();
    let open = owner
        .ok_post("/api/v1/projects", json!({ "name": "Site", "path": "site", "namespace_id": pubg, "visibility": "public" }))
        .await["id"]
        .as_i64()
        .unwrap();
    assert_eq!(stranger.put(&format!("/api/v1/projects/{open}/star"), json!({})).await.0, 200);
    dev.ok_put(&format!("/api/v1/projects/{open}/star"), json!({})).await;
    let d = anon.ok_get(&format!("/api/v1/projects/{open}")).await;
    assert_eq!((&d["star_count"], &d["starred"]), (&json!(2), &json!(false)));
    // and every list of projects says it, each its own
    let count_in = |v: serde_json::Value, id: i64| v.as_array().unwrap().iter().find(|p| p["id"] == id).map(|p| p["star_count"].clone());
    assert_eq!(count_in(anon.ok_get("/api/v1/projects").await, open), Some(json!(2)));
    assert_eq!(count_in(anon.ok_get(&format!("/api/v1/groups/{pubg}/projects")).await, open), Some(json!(2)));
    assert_eq!(count_in(owner.ok_get("/api/v1/user/projects").await, proj), Some(json!(1)));
    assert_eq!(count_in(owner.ok_get("/api/v1/user/projects").await, open), Some(json!(2)));
    assert_eq!(count_in(dev.ok_get("/api/v1/user/starred").await, open), Some(json!(2)));

    // one's starred projects, the latest first
    assert_eq!(ids(dev.ok_get("/api/v1/user/starred").await), vec![open, proj]);
    assert_eq!(ids(stranger.ok_get("/api/v1/user/starred").await), vec![open]);
    // made private: out of the lists of those who may no longer read it
    owner.ok_put(&format!("/api/v1/projects/{open}"), json!({ "name": "Site", "description": "", "visibility": "private" })).await;
    assert_eq!(ids(stranger.ok_get("/api/v1/user/starred").await), Vec::<i64>::new());
    assert_eq!(ids(dev.ok_get("/api/v1/user/starred").await), vec![proj]);
    assert_eq!(anon.get("/api/v1/user/starred").await.0, 401);
    // dave in a group that now requires two-factor he has not set up: that project is left out
    // of his list, the list itself still answers
    let other = owner
        .ok_post("/api/v1/projects", json!({ "name": "Docs", "path": "docs", "namespace_id": pubg, "visibility": "public" }))
        .await["id"]
        .as_i64()
        .unwrap();
    dev.ok_put(&format!("/api/v1/projects/{other}/star"), json!({})).await;
    owner.ok_post(&format!("/api/v1/groups/{pubg}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    owner
        .ok_put(
            &format!("/api/v1/groups/{pubg}/policy"),
            json!({ "require_two_factor": true, "project_creation_level": "maintainer", "subgroup_creation_level": "owner" }),
        )
        .await;
    assert_eq!(dev.get(&format!("/api/v1/projects/{other}")).await.1["error"], "two_factor_required");
    assert_eq!(ids(dev.ok_get("/api/v1/user/starred").await), vec![proj]);

    // taken back
    assert_eq!(dev.delete(&star).await.1, json!({ "starred": false, "star_count": 0 }));
    assert_eq!(ids(dev.ok_get("/api/v1/user/starred").await), Vec::<i64>::new());
}

/// What a project has not released yet is brought up to whoever may push, until each puts it away
/// for themselves: until the next release, or for good.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_release_reminder_put_away(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, rep, proj, _work) = setup(&srv).await;
    let url = format!("/api/v1/projects/{proj}/release_reminder");
    let hidden = async |c: &Client| c.ok_get(&format!("/api/v1/projects/{proj}/attention")).await["release_reminder_hidden"].clone();
    let release = async |tag: &str| {
        owner.ok_post(&format!("/api/v1/projects/{proj}/releases"), json!({ "tag_name": tag, "ref": "main" })).await;
    };
    release("v1.0").await;
    assert_eq!(hidden(&dev).await, json!(false));

    // until the next release: for this person alone, and a tag alone does not bring it back
    assert_eq!(dev.put(&url, json!({})).await.0, 204);
    assert_eq!((hidden(&dev).await, hidden(&owner).await), (json!(true), json!(false)));
    owner.ok_post(&format!("/api/v1/projects/{proj}/repository/tags"), json!({ "tag_name": "v1.1-rc1", "ref": "main" })).await;
    assert_eq!(hidden(&dev).await, json!(true));
    release("v1.1").await;
    assert_eq!(hidden(&dev).await, json!(false));

    // for good, whatever is released
    assert_eq!(dev.put(&url, json!({ "for_good": true })).await.0, 204);
    release("v1.2").await;
    assert_eq!(hidden(&dev).await, json!(true));
    // shown again; asked twice changes nothing
    for _ in 0..2 {
        assert_eq!(dev.delete(&url).await.0, 204);
        assert_eq!(hidden(&dev).await, json!(false));
    }

    // whoever may not push is never asked to release, nor anyone signed out
    assert_eq!(rep.put(&url, json!({})).await.0, 403);
    assert_eq!(Client::new(&srv.base).put(&url, json!({})).await.0, 401);
}

/// What needs attention, for the menu's notes: each part only for whoever may read its own list
/// (code and CI: Reporters; findings: Developers; schedules: members who may push, not an
/// administrator's bypass, which that list audits), the personal counts for the signed-in.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn project_attention(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, rep, proj, work) = setup(&srv).await;
    let stranger = srv.user("sam", false).await;
    let admin = srv.user("ada", true).await;
    let anon = Client::new(&srv.base);
    let db = &srv.state.db;
    let url = format!("/api/v1/projects/{proj}/attention");
    let dave = dev.ok_get("/api/v1/user").await["id"].as_i64().unwrap();

    // nothing yet
    let a = dev.ok_get(&url).await;
    assert_eq!(a["default_branch_failed"], false);
    assert_eq!((&a["production"], &a["milestones"]), (&json!(null), &json!([])));
    assert_eq!((&a["assigned_issues"], &a["review_requests"], &a["failed_schedules"]), (&json!(0), &json!(0), &json!([])));

    // main's latest pipeline failed; a high finding on the default branch; production waits on
    // a manual job; a schedule whose last run failed
    sqlx::query("INSERT INTO ci_pipelines (project_id, iid, ref, sha, source, status, workflow, workflow_file) VALUES ($1, 1000, 'main', 'abc', 'push', 'failed', 'ci', '.forgust/workflows/ci.yml')")
        .bind(proj)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO security_findings (project_id, fingerprint, report_type, scanner, severity, title, rule_id, on_default) VALUES ($1, 'f1', 'sast', 'semgrep', 'high', 'Injection', 'r1', true)")
        .bind(proj)
        .execute(db)
        .await
        .unwrap();
    let env: i64 = sqlx::query_scalar(
        "INSERT INTO environments (project_id, name, slug, tier) VALUES ($1, 'production', 'production', 'production') RETURNING id",
    )
    .bind(proj)
    .fetch_one(db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO deployments (project_id, iid, environment_id, ref, sha, status) VALUES ($1, 1, $2, 'main', 'abc', 'blocked')")
        .bind(proj)
        .bind(env)
        .execute(db)
        .await
        .unwrap();
    // a pipeline for each of its workflows: the first one passed
    let nightly: i64 = sqlx::query_scalar(
        "INSERT INTO ci_pipeline_schedules (project_id, description, ref, cron) VALUES ($1, 'Nightly', 'main', '0 3 * * *') RETURNING id",
    )
    .bind(proj)
    .fetch_one(db)
    .await
    .unwrap();
    sqlx::query(
        "WITH ran AS (INSERT INTO ci_pipelines (project_id, iid, ref, sha, source, status, workflow, workflow_file, schedule_id)
           VALUES ($1, 1001, 'main', 'abc', 'schedule', 'success', 'docs', '.forgust/workflows/docs.yml', $2),
                  ($1, 1002, 'main', 'abc', 'schedule', 'failed', 'ci', '.forgust/workflows/ci.yml', $2) RETURNING id)
         UPDATE ci_pipeline_schedules SET last_pipeline_id = (SELECT min(id) FROM ran) WHERE id = $2",
    )
    .bind(proj)
    .bind(nightly)
    .execute(db)
    .await
    .unwrap();
    // three dated milestones, listed soonest first (the reader picks the next in their own days),
    // with what is left in each; an issue for dave, in the late one; dave asked to review
    let day = |n: i64| (chrono::Utc::now().date_naive() + chrono::Duration::days(n)).to_string();
    owner.ok_post(&format!("/api/v1/projects/{proj}/milestones"), json!({ "title": "v2.0", "due_date": day(40) })).await;
    owner.ok_post(&format!("/api/v1/projects/{proj}/milestones"), json!({ "title": "v1.1", "due_date": day(3) })).await;
    let late = owner.ok_post(&format!("/api/v1/projects/{proj}/milestones"), json!({ "title": "v0.9", "due_date": day(-200) })).await;
    owner
        .ok_post(
            &format!("/api/v1/projects/{proj}/issues"),
            json!({ "title": "Fix it", "assignee_ids": [dave], "milestone_id": late["id"] }),
        )
        .await;
    push_branch(&srv, &work, "feat", "feat.txt").await;
    let mrs = format!("/api/v1/projects/{proj}/merge_requests");
    let mr =
        owner.ok_post(&mrs, json!({ "source_branch": "feat", "title": "Feat", "reviewer_ids": [dave] })).await["iid"].as_i64().unwrap();

    // a developer: all of it
    let a = dev.ok_get(&url).await;
    assert_eq!(a["default_branch_failed"], true);
    // production with the deployment that waits, the one the Overview's For you offers to start
    let prod = &a["production"];
    assert_eq!((&prod["name"], &prod["status"]), (&json!("production"), &json!("blocked")));
    assert_eq!((&prod["deployment"]["status"], &prod["deployment"]["ref"]), (&json!("blocked"), &json!("main")));
    assert_eq!(a["findings"], json!({ "critical": 0, "high": 1 }));
    let titles = |a: &serde_json::Value| {
        a["milestones"].as_array().unwrap().iter().map(|m| m["title"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(titles(&a), ["v0.9", "v1.1", "v2.0"]);
    assert_eq!(a["milestones"][1], json!({ "title": "v1.1", "due_date": day(3), "left": 0, "done": 0 }));
    assert_eq!((&a["milestones"][0]["left"], &a["milestones"][0]["done"]), (&json!(1), &json!(0)));
    assert_eq!((&a["assigned_issues"], &a["review_requests"]), (&json!(1), &json!(1)));
    assert_eq!(a["failed_schedules"], json!(["Nightly"]));
    // the owner: the same, without dave's own work
    let a = owner.ok_get(&url).await;
    assert_eq!((&a["findings"], &a["failed_schedules"]), (&json!({ "critical": 0, "high": 1 }), &json!(["Nightly"])));
    assert_eq!((&a["assigned_issues"], &a["review_requests"]), (&json!(0), &json!(0)));
    // a reporter reads the code and CI, not the findings nor the schedules
    let a = rep.ok_get(&url).await;
    assert_eq!((&a["default_branch_failed"], &a["production"]["status"]), (&json!(true), &json!("blocked")));
    assert_eq!((&a["findings"], &a["failed_schedules"]), (&json!(null), &json!([])));
    assert_eq!(titles(&a), ["v0.9", "v1.1", "v2.0"]);
    // an administrator, no member: the findings (a read), not the schedules (their list audits it)
    let a = admin.ok_get(&url).await;
    assert_eq!((&a["findings"]["high"], &a["failed_schedules"]), (&json!(1), &json!([])));
    // the private project is not there for the others
    assert_eq!(stranger.get(&url).await.0, 404);
    assert_eq!(anon.get(&url).await.0, 404);

    // dave's comment is his review: it no longer waits for him
    dev.ok_post(&format!("{mrs}/{mr}/notes"), json!({ "body": "Looked at it." })).await;
    assert_eq!(dev.ok_get(&url).await["review_requests"], 0);

    // signed out, on a public project: what anyone may read, no personal counts
    let open =
        owner.ok_post("/api/v1/groups", json!({ "name": "Open", "path": "open", "visibility": "public" })).await["id"].as_i64().unwrap();
    let site = owner
        .ok_post("/api/v1/projects", json!({ "name": "Site", "path": "site", "namespace_id": open, "visibility": "public" }))
        .await["id"]
        .as_i64()
        .unwrap();
    let a = anon.ok_get(&format!("/api/v1/projects/{site}/attention")).await;
    assert_eq!((&a["findings"], &a["assigned_issues"], &a["review_requests"]), (&json!(null), &json!(0), &json!(0)));
}

/// The branches you just pushed that no merge request follows: your own, the latest two, and
/// only while there is something to merge. The pusher's open pages hear of it.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn pushed_branches_wait_for_their_merge_request(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, rep, proj, work) = setup(&srv).await;
    let url = format!("/api/v1/projects/{proj}/attention");
    let mrs = format!("/api/v1/projects/{proj}/merge_requests");
    let told = |c: &Client| {
        let (c, url) = (c.clone(), url.clone());
        async move {
            let a = c.ok_get(&url).await;
            a["pushed_branches"].as_array().unwrap().iter().map(|b| b["name"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
        }
    };
    let dave = dev.ok_get("/api/v1/user").await["id"].as_i64().unwrap();

    // dave's push is told to him alone, as it is kept; the owner pushed main, the default branch
    let mut heard = srv.state.events.subscribe();
    push_branch(&srv, &work, "feat", "feat.txt").await;
    let mut events = Vec::new();
    while let Ok(e) = heard.try_recv() {
        events.push(e);
    }
    assert!(events.contains(&forgust_server::events::Event::Pushed { user_id: dave, project_id: proj }), "{events:?}");
    assert_eq!(told(&dev).await, ["feat"]);
    assert_eq!((told(&owner).await, told(&rep).await), (vec![], vec![]));

    // a merge request follows it, whoever opened it; closed, only another push brings it back
    let m = owner.ok_post(&mrs, json!({ "source_branch": "feat", "title": "Feat" })).await["iid"].as_i64().unwrap();
    assert!(told(&dev).await.is_empty());
    dev.ok_post(&format!("{mrs}/{m}/close"), json!({})).await;
    assert!(told(&dev).await.is_empty());
    push_branch(&srv, &work, "feat", "feat2.txt").await;
    assert_eq!(told(&dev).await, ["feat"]);

    // the latest two; not one that is gone, nor one with nothing main has not
    push_branch(&srv, &work, "two", "two.txt").await;
    push_branch(&srv, &work, "three", "three.txt").await;
    assert_eq!(told(&dev).await, ["three", "two"]);
    must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), ":three", "main:same"]).await);
    wait_jobs(&srv.state).await;
    assert_eq!(told(&dev).await, ["two", "feat"]);

    // merged elsewhere than in the default branch, by rebase (it moves the branch, which stays):
    // it is merged all the same, and the branch it went into is not a push to follow
    push_branch(&srv, &work, "develop", "develop.txt").await;
    must(git(&work, &["checkout", "-q", "-B", "late", "main"]).await);
    commit_file(&work, "late.txt", "x\n", "Late").await;
    must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), "late"]).await);
    wait_jobs(&srv.state).await;
    assert_eq!(told(&dev).await, ["late", "develop"]);
    let m = dev.ok_post(&mrs, json!({ "source_branch": "late", "target_branch": "develop", "title": "Late" })).await;
    let m = format!("{mrs}/{}", m["iid"]);
    assert_eq!(told(&dev).await, ["two", "feat"]);
    let st = dev.ok_get(&format!("{m}/merge_status")).await;
    dev.ok_post(&format!("{m}/merge"), json!({ "sha": st["head_sha"], "method": "rebase", "remove_source_branch": false })).await;
    wait_jobs(&srv.state).await;
    assert_eq!(told(&dev).await, ["two", "feat"]);

    // pushed too long ago
    sqlx::query("UPDATE push_events SET created_at = created_at - interval '5 hours'").execute(&srv.state.db).await.unwrap();
    assert!(told(&dev).await.is_empty());
}

/// A branch's pipeline is its own: one Forgust ran itself (an SBOM's) doesn't stand for the
/// branch, in the list of the branch's pipelines, in the menu's note or on the Branches page.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_branch_pipeline_is_its_own(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (_owner, dev, _rep, proj, _work) = setup(&srv).await;
    // main's scheduled pipeline failed, then the SBOM's run passed
    for (iid, source, status) in [(1000, "schedule", "failed"), (1002, "sbom", "success")] {
        sqlx::query(
            "INSERT INTO ci_pipelines (project_id, iid, ref, sha, source, status, workflow, workflow_file)
             VALUES ($1, $2, 'main', 'abc', $3, $4, 'ci', '.forgust/workflows/ci.yml')",
        )
        .bind(proj)
        .bind(iid)
        .bind(source)
        .bind(status)
        .execute(&srv.state.db)
        .await
        .unwrap();
    }
    let first = |v: serde_json::Value| (v[0]["iid"].as_i64(), v[0]["status"].as_str().map(str::to_owned));
    let list = format!("/api/v1/projects/{proj}/pipelines?ref=main&per_page=1");
    // main's own latest: the scheduled one, which failed
    assert_eq!(first(dev.ok_get(&list).await), (Some(1000), Some("failed".to_owned())));
    // the menu's note and the Branches page say so too
    assert_eq!(dev.ok_get(&format!("/api/v1/projects/{proj}/attention")).await["default_branch_failed"], true);
    let branches = dev.ok_get(&format!("/api/v1/projects/{proj}/repository/branches?details=true")).await;
    let main = branches.as_array().unwrap().iter().find(|b| b["name"] == "main").unwrap();
    assert_eq!((&main["pipeline"]["iid"], &main["pipeline"]["status"]), (&json!(1000), &json!("failed")), "{main}");
}
