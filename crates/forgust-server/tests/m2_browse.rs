//! M2: code browsing, LFS, archives; plus backup/restore from M1.

mod common;

use common::*;
use serde_json::{Value, json};

async fn pushed_project(srv: &TestServer) -> (Client, i64, std::path::PathBuf) {
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, proj) = org_project(&owner).await;
    let work = srv.work_dir("browse");
    seed_repo(&work).await;
    must(git(&work, &["checkout", "-q", "-b", "feature/x"]).await);
    std::fs::write(work.join("NOTES.md"), "# Notes\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n<script>alert(1)</script>\n").unwrap();
    must(git(&work, &["add", "."]).await);
    must(git(&work, &["commit", "-q", "-m", "add notes"]).await);
    must(git(&work, &["tag", "-a", "v1.0", "-m", "release 1.0", "main"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "main", "feature/x", "v1.0"]).await);
    wait_jobs(&srv.state).await;
    (owner, proj, work)
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn browse_tree_blob_history(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (c, p, _work) = pushed_project(&srv).await;
    let base = format!("/api/v1/projects/{p}/repository");

    // ref + path resolution with slashes in the ref
    let r = c.ok_get(&format!("{base}/resolve?path=feature/x/src/main.rs")).await;
    assert_eq!(r["ref"], "feature/x");
    assert_eq!(r["path"], "src/main.rs");
    // the same with the address of its project, and the project: all a page needs to know where it is
    let at = c.ok_get("/api/v1/resolve?path=acme/platform/api&detail=true&code=feature/x/src/main.rs").await;
    assert_eq!(at["code"], r);
    assert_eq!(at["project"], c.ok_get(&format!("/api/v1/projects/{p}")).await);
    // asked for alone, the address is as it was; no such ref is not an error of the address
    let at = c.ok_get("/api/v1/resolve?path=acme/platform/api").await;
    assert_eq!(at, json!({ "kind": "project", "id": p, "full_path": "acme/platform/api", "redirected": false }));
    let at = c.ok_get("/api/v1/resolve?path=acme/platform/api&code=nowhere/src").await;
    assert!(at["id"] == p && at.get("code").is_none());
    // a guest reads the project, not its code: no word of its refs; someone else, nothing
    let guest = srv.user("gus", false).await;
    let address = "/api/v1/resolve?path=acme/platform/api&detail=true&code=main/src";
    assert_eq!(guest.get(address).await.0, 404);
    c.ok_post(&format!("/api/v1/projects/{p}/members"), json!({ "username": "gus", "access_level": "guest" })).await;
    let at = guest.ok_get(address).await;
    assert_eq!(at["project"]["can_read_code"], false);
    assert!(at.get("code").is_none(), "{at}");

    // tree: directories first, last commit for the directory
    let t = c.ok_get(&format!("{base}/tree?ref=feature/x")).await;
    let names: Vec<_> = t["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names, vec!["src", "NOTES.md", "README.md"]);
    assert_eq!(t["last_commit"]["subject"], "add notes");
    let sub = c.ok_get(&format!("{base}/tree?ref=main&path=src")).await;
    assert_eq!(sub["entries"][0]["path"], "src/main.rs");

    // blob: highlighted, language detected; markdown rendered and sanitized
    let b = c.ok_get(&format!("{base}/blob?ref=main&path=src/main.rs")).await;
    assert_eq!(b["language"], "Rust");
    assert_eq!(b["lines"].as_array().unwrap().len(), 3);
    assert!(b["lines"][1].as_str().unwrap().contains("hl-"));
    let md = c.ok_get(&format!("{base}/blob?ref=feature/x&path=NOTES.md")).await;
    let html = md["markdown_html"].as_str().unwrap();
    assert!(html.contains("<table>") && !html.contains("<script"));
    let readme = c.ok_get(&format!("{base}/readme?ref=main")).await;
    assert!(readme["html"].as_str().unwrap().contains("/acme/platform/api/-/blob/main/src/main.rs"));

    // raw is never served as HTML
    let (s, body) = c.get_bytes(&format!("{base}/raw?ref=feature/x&path=NOTES.md")).await;
    assert_eq!(s, 200);
    assert!(String::from_utf8_lossy(&body).contains("<script>"));
    let r = c
        .http
        .get(format!("{}/acme/platform/api/-/raw/feature/x/NOTES.md", srv.base))
        .header("cookie", c.cookie.clone().unwrap())
        .send()
        .await
        .unwrap();
    assert!(r.headers()["content-type"].to_str().unwrap().starts_with("text/plain"));

    // history, single commit, diff
    let log = c.ok_get(&format!("{base}/commits?ref=main")).await;
    assert_eq!(log.as_array().unwrap().len(), 2);
    assert_eq!(log[0]["subject"], "greet the world");
    let sha = log[0]["id"].as_str().unwrap();
    let commit = c.ok_get(&format!("{base}/commits/{}", &sha[..8])).await;
    assert_eq!(commit["id"], sha);
    let diff = c.ok_get(&format!("{base}/commits/{sha}/diff")).await;
    assert_eq!(diff["total_files"], 1);
    assert_eq!(diff["files"][0]["additions"], 1);
    assert_eq!(diff["files"][0]["deletions"], 1);
    let root = c.ok_get(&format!("{base}/commits/{}/diff", log[1]["id"].as_str().unwrap())).await;
    assert_eq!(root["files"][0]["status"], "added");
    let path_log = c.ok_get(&format!("{base}/commits?ref=feature/x&path=NOTES.md")).await;
    assert_eq!(path_log.as_array().unwrap().len(), 1);

    // compare from the merge base
    let cmp = c.ok_get(&format!("{base}/compare?from=main&to=feature/x")).await;
    assert_eq!(cmp["commits"].as_array().unwrap().len(), 1);
    assert_eq!(cmp["diff"]["files"][0]["new_path"], "NOTES.md");

    // branches and tags
    let branches = c.ok_get(&format!("{base}/branches")).await;
    let main = branches.as_array().unwrap().iter().find(|b| b["name"] == "main").unwrap();
    assert_eq!(main["default"], true);
    assert_eq!(main["protected"], true);
    let tags = c.ok_get(&format!("{base}/tags")).await;
    assert_eq!(tags[0]["name"], "v1.0");
    assert_eq!(tags[0]["annotated"], true);

    // blame
    let blame = c.ok_get(&format!("{base}/blame?ref=main&path=src/main.rs")).await;
    assert_eq!(blame["lines"].as_array().unwrap().len(), 3);
    let hunks = blame["hunks"].as_array().unwrap();
    assert!(hunks.iter().any(|h| h["commit"]["subject"] == "greet the world"));
    assert!(hunks.iter().any(|h| h["commit"]["subject"] == "initial commit"));

    // archives
    let (s, tgz) = c.get_bytes(&format!("{base}/archive?ref=main&format=tar.gz")).await;
    assert_eq!(s, 200);
    assert_eq!(&tgz[..2], &[0x1f, 0x8b]);
    let (s, zip) = c.get_bytes(&format!("{base}/archive?ref=v1.0&format=zip")).await;
    assert_eq!(s, 200);
    assert_eq!(&zip[..2], b"PK");

    // results are cached by object id: a second read is a cache hit
    srv.state.cache.sync().await;
    let before = srv.state.cache.entry_count();
    assert!(before > 0);
    c.ok_get(&format!("{base}/blob?ref=main&path=src/main.rs")).await;
    srv.state.cache.sync().await;
    assert_eq!(srv.state.cache.entry_count(), before);

    // unknown refs and paths are 404; traversal is refused
    assert_eq!(c.get(&format!("{base}/tree?ref=nope")).await.0, 404);
    assert_eq!(c.get(&format!("{base}/blob?ref=main&path=missing.txt")).await.0, 404);
    assert_eq!(c.get(&format!("{base}/blob?ref=main&path=../etc/passwd")).await.0, 400);
    assert_eq!(c.get(&format!("{base}/tree?ref=--upload-pack=x")).await.0, 400);

    // other users cannot browse a private project
    let other = srv.user("otto", false).await;
    assert_eq!(other.get(&format!("{base}/tree?ref=main")).await.0, 404);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn blob_says_which_preview_the_browser_draws(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let p = owner.ok_post("/api/v1/projects", json!({ "name": "previews" })).await;
    let work = srv.work_dir("previews");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let files: &[(&str, &[u8])] = &[
        ("models/tetra.STL", b"solid t\nendsolid t\n"),
        ("part.glb", b"glTF\x02\x00\x00\x00\x00\xff"),
        ("scene.gltf", b"{}"),
        ("ring.obj", b"v 0 0 0\n"),
        ("data.csv", b"a,b\n1,2\n"),
        ("data.tsv", b"a\tb\n"),
        ("empty.csv", b""),
        ("obj", b"no extension\n"),
        (".csv", b"a dotfile\n"),
        ("notes.txt", b"text\n"),
        ("binary.csv", b"a\x00b"),
    ];
    for (name, data) in files {
        let f = work.join(name);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, data).unwrap();
    }
    must(git(&work, &["add", "."]).await);
    must(git(&work, &["commit", "-q", "-m", "files"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("olivia", p["full_path"].as_str().unwrap()), "main"]).await);
    let preview = async |path: &str| {
        owner.ok_get(&format!("/api/v1/projects/{}/repository/blob?ref=main&path={path}", p["id"])).await["preview"].clone()
    };
    // a model by its extension, in any case; text or binary
    assert_eq!(preview("models/tetra.STL").await, json!({ "kind": "model", "format": "stl" }));
    assert_eq!(preview("part.glb").await, json!({ "kind": "model", "format": "glb" }));
    assert_eq!(preview("scene.gltf").await, json!({ "kind": "model", "format": "gltf" }));
    assert_eq!(preview("ring.obj").await, json!({ "kind": "model", "format": "obj" }));
    // a table of text only
    assert_eq!(preview("data.csv").await, json!({ "kind": "table", "delimiter": "comma" }));
    assert_eq!(preview("data.tsv").await, json!({ "kind": "table", "delimiter": "tab" }));
    assert_eq!(preview("binary.csv").await, json!(null));
    // nothing to draw, an extension that is a whole name, any other file: none
    for path in ["empty.csv", "obj", ".csv", "notes.txt"] {
        assert_eq!(preview(path).await, json!(null), "{path}");
    }
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn reftable_project_browses_through_git_processes(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let p = owner.ok_post("/api/v1/projects", json!({ "name": "refs", "ref_format": "reftable" })).await;
    assert_eq!(p["ref_format"], "reftable");
    let work = srv.work_dir("reftable");
    seed_repo(&work).await;
    let path = p["full_path"].as_str().unwrap();
    must(git(&work, &["push", "-q", &srv.http_url("olivia", path), "main"]).await);
    let t = owner.ok_get(&format!("/api/v1/projects/{}/repository/tree?ref=main", p["id"])).await;
    assert_eq!(t["entries"].as_array().unwrap().len(), 2);
    let b = owner.ok_get(&format!("/api/v1/projects/{}/repository/blob?ref=main&path=src/main.rs", p["id"])).await;
    assert_eq!(b["lines"].as_array().unwrap().len(), 3);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn lfs_push_and_download(pool: sqlx::PgPool) {
    if !has("git-lfs") {
        eprintln!("skipping: git-lfs not installed");
        return;
    }
    let srv = TestServer::start(pool).await;
    let (c, p, work) = pushed_project(&srv).await;
    must(git(&work, &["checkout", "-q", "main"]).await);
    must(git(&work, &["lfs", "install", "--local"]).await);
    must(git(&work, &["lfs", "track", "*.bin"]).await);
    let data: Vec<u8> = (0..200_000u32).map(|i| (i * 7 % 251) as u8).collect();
    std::fs::write(work.join("model.bin"), &data).unwrap();
    must(git(&work, &["add", ".gitattributes", "model.bin"]).await);
    must(git(&work, &["commit", "-q", "-m", "add model"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "main:lfs"]).await);

    // the blob view shows the pointer's object; raw serves the real content
    let b = c.ok_get(&format!("/api/v1/projects/{p}/repository/blob?ref=lfs&path=model.bin")).await;
    assert_eq!(b["lfs"]["size"], 200_000);
    assert_eq!(b["lfs"]["stored"], true);
    let (s, raw) = c.get_bytes(&format!("/api/v1/projects/{p}/repository/raw?ref=lfs&path=model.bin")).await;
    assert_eq!(s, 200);
    assert_eq!(raw, data);

    // a fresh clone gets the object through the batch API
    let clone = srv.work_dir("lfs-clone");
    must(git(&clone, &["lfs", "install"]).await);
    must(git(&clone, &["clone", "-q", "-b", "lfs", &srv.http_url("olivia", "acme/platform/api"), "c"]).await);
    assert_eq!(std::fs::read(clone.join("c/model.bin")).unwrap(), data);

    // a wrong hash is refused
    let r = c
        .http
        .put(format!("{}/acme/platform/api.git/info/lfs/objects/{}", srv.base, "a".repeat(64)))
        .basic_auth("olivia", Some(password("olivia")))
        .body("not matching")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 422);
}

/// Backup then restore into an empty database and repos dir: identical refs.
/// Needs `pg_dump`/`pg_restore` (set FORGUST_TEST_PG_DUMP / FORGUST_TEST_PG_RESTORE,
/// e.g. `docker exec -i forgust-pg pg_dump`) and the URL they reach the database at
/// (FORGUST_TEST_PG_URL, e.g. postgres://forgust:forgust@localhost:5432).
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn backup_and_restore(pool: sqlx::PgPool) {
    let (Ok(dump), Ok(restore), Ok(url_base)) =
        (std::env::var("FORGUST_TEST_PG_DUMP"), std::env::var("FORGUST_TEST_PG_RESTORE"), std::env::var("FORGUST_TEST_PG_URL"))
    else {
        eprintln!("skipping: FORGUST_TEST_PG_DUMP / FORGUST_TEST_PG_RESTORE / FORGUST_TEST_PG_URL not set");
        return;
    };
    let db_name: String = sqlx::query_scalar("SELECT current_database()").fetch_one(&pool).await.unwrap();
    let srv = TestServer::start(pool.clone()).await;
    let (_c, _p, work) = pushed_project(&srv).await;
    let empty = srv.user("eve", false).await;
    empty.ok_post("/api/v1/projects", json!({ "name": "empty" })).await;
    let before = must(git(&work, &["ls-remote", &srv.http_url("olivia", "acme/platform/api")]).await);

    let mut cfg = srv.state.cfg.clone();
    cfg.backup.pg_dump = dump;
    cfg.backup.pg_restore = restore;
    let out = srv.tmp.path().join("backups");
    // SAFETY: tests in this binary that read this variable run sequentially here.
    unsafe { std::env::set_var("FORGUST_BACKUP_DATABASE_URL", format!("{url_base}/{db_name}")) };
    let dir = forgust_server::backup::backup(&cfg, srv.state.storage.as_ref(), &pool, &out).await.unwrap();

    // restore into a brand-new database and repos dir
    let fresh = format!("forgust_restore_{}", std::process::id());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{fresh}\""))).execute(&pool).await.unwrap();
    // SAFETY: as above
    unsafe { std::env::set_var("FORGUST_BACKUP_DATABASE_URL", format!("{url_base}/{fresh}")) };
    cfg.storage.repos_dir = Some(srv.tmp.path().join("restored-repos"));
    let storage = forgust_server::app::storage_for(&cfg);
    let n = forgust_server::backup::restore(&cfg, storage.as_ref(), &dir).await.unwrap();
    assert_eq!(n, 2);

    // start a second server on the restored data and compare refs
    let local = std::env::var("DATABASE_URL").unwrap();
    let restored_url = format!("{}/{fresh}", local.rsplit_once('/').unwrap().0);
    let pool2 = sqlx::PgPool::connect(&restored_url).await.unwrap();
    let repos = srv.tmp.path().join("restored-repos");
    let srv2 = TestServer::start_with(pool2.clone(), |c| c.storage.repos_dir = Some(repos)).await;
    let after = must(git(&work, &["ls-remote", &srv2.http_url("olivia", "acme/platform/api")]).await);
    assert_eq!(before, after);
    pool2.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE \"{fresh}\" WITH (FORCE)"))).execute(&pool).await.unwrap();
}

/// M3.5: file list for the finder, Markdown preview, highlighted diff lines.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn file_finder_markdown_preview_and_highlighted_diffs(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (c, p, _work) = pushed_project(&srv).await;
    let base = format!("/api/v1/projects/{p}/repository");

    let f = c.ok_get(&format!("{base}/files?ref=feature/x")).await;
    let paths: Vec<_> = f["paths"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(paths, vec!["NOTES.md", "README.md", "src/main.rs"]);
    assert_eq!(f["truncated"], false);
    assert_eq!(c.get(&format!("{base}/files?ref=nope")).await.0, 404);

    // preview: same renderer and sanitizer as saved notes, links resolved in the project
    let md = c.ok_post(&format!("/api/v1/projects/{p}/markdown"), json!({ "text": "**hi** [code](src/main.rs) <script>x</script>" })).await;
    let html = md["html"].as_str().unwrap();
    assert!(html.contains("<strong>hi</strong>") && !html.contains("<script"), "{html}");

    // commit diff: every line carries highlighted HTML from its side's blob
    let head = c.ok_get(&format!("{base}/resolve?path=main")).await;
    let d = c.ok_get(&format!("{base}/commits/{}/diff", head["commit"].as_str().unwrap())).await;
    let file = &d["files"][0];
    assert_eq!(file["new_path"], "src/main.rs");
    assert!(file["old_oid"].is_string() && file["new_oid"].is_string());
    let lines = file["hunks"][0]["lines"].as_array().unwrap();
    let del = lines.iter().find(|l| l["kind"] == "del").unwrap();
    let add = lines.iter().find(|l| l["kind"] == "add").unwrap();
    assert!(del["html"].as_str().unwrap().contains("hl-") && del["html"].as_str().unwrap().contains("hello"));
    assert!(add["html"].as_str().unwrap().contains("hello, world"));

    // neither endpoint leaks to outsiders
    let other = srv.user("mallory", false).await;
    assert_eq!(other.get(&format!("{base}/files?ref=main")).await.0, 404);
    assert_eq!(other.post(&format!("/api/v1/projects/{p}/markdown"), json!({ "text": "x" })).await.0, 404);
}

/// The last commit of each tree entry, and size / language stats.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn tree_last_commits_and_repo_stats(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (c, p, _work) = pushed_project(&srv).await;
    let base = format!("/api/v1/projects/{p}/repository");
    // the commits' author has an account (ada@example.com)
    srv.user("ada", false).await;

    let lc = c.ok_get(&format!("{base}/last_commits?ref=feature/x")).await;
    assert_eq!(lc["complete"], true);
    assert_eq!(lc["entries"][0]["commit"]["author"]["username"], "ada", "{lc}");
    let log = c.ok_get(&format!("{base}/commits?ref=main")).await;
    assert_eq!(log[0]["committer"]["username"], "ada");
    assert_eq!(c.ok_get(&format!("{base}/tree?ref=main")).await["last_commit"]["author"]["username"], "ada");
    let by: std::collections::HashMap<String, String> = lc["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["path"].as_str().unwrap().to_string(), e["commit"]["subject"].as_str().unwrap().to_string()))
        .collect();
    assert_eq!(by["src"], "greet the world");
    assert_eq!(by["NOTES.md"], "add notes");
    assert_eq!(by["README.md"], "initial commit");
    // a subdirectory, and the cached answer is the same
    let sub = c.ok_get(&format!("{base}/last_commits?ref=main&path=src")).await;
    assert_eq!(sub["entries"][0]["path"], "src/main.rs");
    assert_eq!(sub["entries"][0]["commit"]["subject"], "greet the world");
    assert_eq!(c.ok_get(&format!("{base}/last_commits?ref=main&path=src")).await, sub);

    let st = c.ok_get(&format!("{base}/stats?ref=main")).await;
    assert!(st["repository_bytes"].as_u64().unwrap() > 0, "{st}");
    assert_eq!(st["lfs_objects"], 0);
    let main_rs = "fn main() {\n    println!(\"hello, world\");\n}\n".len() as u64;
    assert_eq!(st["languages"], json!([{ "name": "Rust", "color": "#dea584", "bytes": main_rs }]));
    assert_eq!(st["languages_truncated"], false);
    assert_eq!(st["commit_count"], 2);
    assert_eq!(c.ok_get(&format!("{base}/stats?ref=feature/x")).await["commit_count"], 3);

    // lines of code: the files the bar counts (the README is prose), and the cached answer the same
    let lines = c.ok_get(&format!("{base}/lines")).await;
    assert_eq!(lines["lines"], 3, "{lines}");
    assert_eq!(lines["languages"], json!([{ "name": "Rust", "lines": 3 }]));
    assert_eq!(lines["too_large"], false);
    assert_eq!(c.ok_get(&format!("{base}/lines")).await, lines);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn sha256_project_browses_through_git_processes(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    assert_eq!(owner.post("/api/v1/projects", json!({ "name": "bad", "object_format": "md5" })).await.0, 400);
    let p = owner.ok_post("/api/v1/projects", json!({ "name": "sha", "object_format": "sha256" })).await;
    assert_eq!(p["object_format"], "sha256");
    let plain = owner.ok_post("/api/v1/projects", json!({ "name": "plain" })).await;
    assert_eq!(plain["object_format"], "sha1");

    let work = srv.work_dir("sha256");
    seed_repo_as(&work, "sha256").await;
    let path = p["full_path"].as_str().unwrap();
    must(git(&work, &["push", "-q", &srv.http_url("olivia", path), "main"]).await);
    // a SHA-1 history can't go into it
    let sha1 = srv.work_dir("sha1");
    seed_repo(&sha1).await;
    assert!(!git(&sha1, &["push", "-q", &srv.http_url("olivia", path), "main:other"]).await.ok);
    wait_jobs(&srv.state).await;

    let base = format!("/api/v1/projects/{}/repository", p["id"]);
    let t = owner.ok_get(&format!("{base}/tree?ref=main")).await;
    assert_eq!(t["entries"].as_array().unwrap().len(), 2);
    let b = owner.ok_get(&format!("{base}/blob?ref=main&path=src/main.rs")).await;
    assert_eq!(b["lines"].as_array().unwrap().len(), 3);

    let log = owner.ok_get(&format!("{base}/commits?ref=main")).await;
    let (head, root) = (log[0]["id"].as_str().unwrap(), log[1]["id"].as_str().unwrap());
    assert_eq!((head.len(), root.len()), (64, 64));
    assert_eq!(owner.ok_get(&format!("{base}/commits/{}", &head[..8])).await["id"], head);
    let root_diff = owner.ok_get(&format!("{base}/commits/{root}/diff")).await;
    assert_eq!(root_diff["files"].as_array().unwrap().len(), 2);
    // a full SHA-256 id in a path
    let r = owner.ok_get(&format!("{base}/resolve?path={head}/src/main.rs")).await;
    assert_eq!((r["commit"].as_str(), r["path"].as_str()), (Some(head), Some("src/main.rs")));

    let blame = owner.ok_get(&format!("{base}/blame?ref=main&path=src/main.rs")).await;
    assert_eq!(blame["lines"].as_array().unwrap().len(), 3);
    let blamed: Vec<&str> = blame["hunks"].as_array().unwrap().iter().map(|h| h["commit"]["id"].as_str().unwrap()).collect();
    assert!(blamed.contains(&head) && blamed.contains(&root), "{blame}");

    // a branch deleted by push, whose old id is 64 zeros
    must(git(&work, &["push", "-q", &srv.http_url("olivia", path), "main:gone"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("olivia", path), ":gone"]).await);
    wait_jobs(&srv.state).await;
    let branches = owner.ok_get(&format!("{base}/branches")).await;
    assert_eq!(branches.as_array().unwrap().len(), 1, "{branches}");
}

/// Lists that go past a page: the tag of exactly the name searched comes first, and a comparison
/// counts the commits it does not list.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn long_lists_are_told_whole(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let c = srv.user("olivia", false).await;
    let (_org, _sub, proj) = org_project(&c).await;
    let work = srv.work_dir("long");
    seed_repo(&work).await;
    // 260 commits, and a tag on each, in one go
    let mut stream = String::new();
    for n in 1..=260 {
        let from = if n == 1 { "from refs/heads/main^0\n" } else { "" };
        stream.push_str(&format!(
            "commit refs/heads/long\nmark :{n}\ncommitter T <t@example.com> {} +0000\ndata 1\nx\n{from}\n",
            1_800_000_000 + n
        ));
        stream.push_str(&format!("reset refs/tags/v{n}\nfrom :{n}\n\n"));
    }
    std::fs::write(work.join(".git/stream"), stream).unwrap();
    let out = std::process::Command::new("sh").arg("-c").arg("git fast-import --quiet < .git/stream").current_dir(&work).status().unwrap();
    assert!(out.success());
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "main", "long", "--tags"]).await);
    let base = format!("/api/v1/projects/{proj}/repository");
    let cmp = c.ok_get(&format!("{base}/compare?from=main&to=long&limit=1")).await;
    assert_eq!((cmp["commits"].as_array().unwrap().len(), &cmp["commit_count"]), (250, &serde_json::json!(260)));
    let short = c.ok_get(&format!("{base}/compare?from=v1&to=v3&limit=1")).await;
    assert_eq!(short["commit_count"], 2);
    let found = c.ok_get(&format!("{base}/tags?search=v1&per_page=5")).await;
    assert_eq!((&found[0]["name"], found.as_array().unwrap().len()), (&serde_json::json!("v1"), 5));
    assert_eq!(c.ok_get(&format!("{base}/tags?per_page=100&page=3")).await.as_array().unwrap().len(), 60);
    // a menu's: whole, in one request; with what each one takes to work out, a hundred
    assert_eq!(c.ok_get(&format!("{base}/tags?per_page=1000")).await.as_array().unwrap().len(), 260);
    assert_eq!(c.ok_get(&format!("{base}/tags?per_page=1000&details=true")).await.as_array().unwrap().len(), 100);
}

const REPO: &str = "acme/platform/api";

/// The names of a list of refs, by name.
fn names(list: &Value) -> Vec<String> {
    let mut out: Vec<String> = list.as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap().to_string()).collect();
    out.sort();
    out
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn branches_are_sorted_for_whoever_looks(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, rep) = (srv.user("olivia", false).await, srv.user("dana", false).await, srv.user("rita", false).await);
    let (_org, _sub, proj) = org_project(&owner).await;
    let api = format!("/api/v1/projects/{proj}");
    for (user, role) in [("dana", "developer"), ("rita", "reporter")] {
        owner.ok_post(&format!("{api}/members"), json!({ "username": user, "access_level": role })).await;
    }
    let work = srv.work_dir("branches");
    seed_repo(&work).await;
    let send = async |who: &str, what: &str| {
        must(git(&work, &["push", "-q", &srv.http_url(who, REPO), what]).await);
        wait_jobs(&srv.state).await;
    };
    send("olivia", "main").await;
    // a branch of one commit, by Ada, whom nobody here knows
    let commit = async |name: &str, from: &str, env: &[(&str, &str)]| {
        must(git(&work, &["checkout", "-q", "-B", name, from]).await);
        let file = format!("{}.md", name.replace('/', "-"));
        let before = std::fs::read_to_string(work.join(&file)).unwrap_or_default();
        std::fs::write(work.join(&file), format!("{before}{name}\n")).unwrap();
        must(git(&work, &["add", "."]).await);
        must(git_env(&work, &["commit", "-q", "-m", name], env).await);
    };
    let merged = async |name: &str, into: &str, method: &str| {
        let m =
            owner.ok_post(&format!("{api}/merge_requests"), json!({ "source_branch": name, "target_branch": into, "title": name })).await;
        owner.ok_post(&format!("{api}/merge_requests/{}/merge", m["iid"]), json!({ "method": method })).await;
        wait_jobs(&srv.state).await;
    };
    let long_ago = [("GIT_AUTHOR_DATE", "2024-01-10T10:00:00Z"), ("GIT_COMMITTER_DATE", "2024-01-10T10:00:00Z")];
    let wrote = [("GIT_AUTHOR_EMAIL", "Olivia@example.com")];

    commit("feat/pushed", "main", &[]).await;
    send("olivia", "feat/pushed").await;
    commit("feat/wrote", "main", &wrote).await;
    send("dana", "feat/wrote").await;
    for name in ["feat/theirs", "feat/opened", "feat/merged", "feat/squashed", "feat/again", "feat/kept", "epic", "develop", "feat/by-hand"]
    {
        commit(name, "main", &[]).await;
        send("dana", name).await;
    }
    commit("old/spike", "main", &long_ago).await;
    send("dana", "old/spike").await;
    commit("stacked", "epic", &[]).await;
    send("dana", "stacked").await;
    owner.ok_post(&format!("{api}/merge_requests"), json!({ "source_branch": "feat/opened", "title": "Opened" })).await;
    merged("feat/merged", "main", "merge").await;
    merged("feat/squashed", "main", "squash").await;
    merged("feat/again", "main", "squash").await;
    merged("feat/kept", "main", "merge").await;
    merged("stacked", "epic", "squash").await;
    // merged by hand, one of them a branch that goes on by its name
    must(git(&work, &["fetch", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    must(git(&work, &["checkout", "-q", "-B", "main", "FETCH_HEAD"]).await);
    must(git(&work, &["merge", "-q", "--no-ff", "-m", "By hand", "feat/by-hand", "develop"]).await);
    send("olivia", "main").await;
    // pushed to since it was merged; protected; made here a moment ago, with nothing yet
    commit("feat/again", "feat/again", &[]).await;
    send("dana", "feat/again").await;
    owner.ok_post(&format!("{api}/protected_branches"), json!({ "name": "feat/kept" })).await;
    dev.ok_post(&format!("{api}/repository/branches"), json!({ "branch": "feat/new", "ref": "main" })).await;

    let groups = async |c: &Client| {
        let g = c.ok_get(&format!("{api}/repository/branch_groups")).await;
        assert_eq!((&g["default"]["name"], &g["default"]["protected"]), (&json!("main"), &json!(true)), "{g}");
        for of in ["mine", "active", "merged"] {
            assert_eq!(g[of]["total"].as_u64(), g[of]["branches"].as_array().map(|l| l.len() as u64), "{of}: {g}");
        }
        (names(&g["mine"]["branches"]), names(&g["active"]["branches"]), names(&g["merged"]["branches"]), g["quiet"].as_u64().unwrap())
    };
    // main has their work; not what is in `epic` alone
    let done = ["feat/by-hand", "feat/merged", "feat/squashed"].map(String::from).to_vec();
    let list = |l: &[&str]| l.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    // the owner pushed one, wrote one, opened the merge request of one
    assert_eq!(
        groups(&owner).await,
        (
            list(&["feat/opened", "feat/pushed", "feat/wrote"]),
            list(&["develop", "epic", "feat/again", "feat/kept", "feat/new", "feat/theirs", "stacked"]),
            done.clone(),
            1
        )
    );
    // what one pushed is one's own, however old its commit is, until it is merged or somebody else asks for its merge;
    // the branches everybody merges into are nobody's
    assert_eq!(
        groups(&dev).await,
        (
            list(&["feat/again", "feat/new", "feat/theirs", "feat/wrote", "old/spike"]),
            list(&["develop", "epic", "feat/kept", "feat/opened", "feat/pushed", "stacked"]),
            done.clone(),
            0
        )
    );
    let (mine, active, ..) = groups(&rep).await;
    assert_eq!((mine.len(), active.len()), (0, 10));

    // a group whole, a page at a time, searched
    let of = async |c: &Client, which: &str| names(&c.ok_get(&format!("{api}/repository/branches?{which}")).await);
    assert_eq!(of(&owner, "group=merged").await, done);
    assert_eq!(of(&owner, "group=quiet").await, ["old/spike"]);
    assert_eq!(of(&owner, "group=merged&search=squash").await, done[2..]);
    assert_eq!(of(&owner, "group=merged&per_page=2&page=2").await.len(), 1);
    let seen = owner.ok_get(&format!("{api}/repository/branches?group=merged&details=true")).await;
    let by = |name: &str| seen.as_array().unwrap().iter().find(|b| b["name"] == name).unwrap().clone();
    assert_eq!(
        (by("feat/squashed")["merged"]["title"].as_str(), by("feat/by-hand")["merged"].clone()),
        (Some("feat/squashed"), Value::Null)
    );

    // deleted together, but for what changed since they were seen, one that was pushed to; one whose work is in another
    // branch than main; and one that never was merged
    commit("feat/by-hand", "feat/by-hand", &[]).await;
    send("dana", "feat/by-hand").await;
    let mut asked: Vec<Value> =
        seen.as_array().unwrap().iter().map(|b| json!({ "name": b["name"], "commit": b["commit"]["id"] })).collect();
    for name in ["feat/theirs", "stacked"] {
        asked.push(json!({ "name": name, "commit": must(git(&work, &["rev-parse", name]).await) }));
    }
    let delete = format!("{api}/repository/merged_branches/delete");
    assert_eq!(rep.post(&delete, json!({ "branches": asked })).await.0, 403);
    let answer = dev.ok_post(&delete, json!({ "branches": asked })).await;
    let sorted = |l: &Value| {
        let mut l: Vec<String> = serde_json::from_value(l.clone()).unwrap();
        l.sort();
        l
    };
    assert_eq!(sorted(&answer["deleted"]), ["feat/merged", "feat/squashed"]);
    assert_eq!(sorted(&answer["kept"]), ["feat/by-hand", "feat/theirs", "stacked"]);
    wait_jobs(&srv.state).await;
    assert_eq!(of(&owner, "group=merged").await, Vec::<String>::new());
    let left = of(&owner, "per_page=100").await;
    assert!(!left.contains(&"feat/merged".to_string()) && left.contains(&"stacked".to_string()), "{left:?}");
    let told = srv.audit_events("merged_branches_deleted").await;
    assert_eq!((told.len(), told[0].1, &told[0].2["count"]), (1, Some(proj), &json!(2)));
    assert_eq!(sorted(&told[0].2["branches"]), ["feat/merged", "feat/squashed"]);
    // nothing left of them: nothing done, nothing said
    let again = dev.ok_post(&delete, json!({ "branches": asked })).await;
    assert_eq!(sorted(&again["deleted"]), Vec::<String>::new());
    assert_eq!(srv.audit_events("merged_branches_deleted").await.len(), 1);
}

/// Whether `main` has a branch's work is asked of git, whatever a merge request says: where that one went, what became
/// of the branch it went into since, and how it was merged.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_branch_is_done_once_main_has_its_work(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, proj) = org_project(&owner).await;
    let api = format!("/api/v1/projects/{proj}");
    let work = srv.work_dir("landed");
    seed_repo(&work).await;
    let push = async |args: &[&str]| {
        let url = srv.http_url("olivia", REPO);
        must(git(&work, &[&["push", "-q", &url], args].concat()).await);
        wait_jobs(&srv.state).await;
    };
    let commit = async |name: &str, from: &str| {
        must(git(&work, &["checkout", "-q", "-B", name, from]).await);
        std::fs::write(work.join(format!("{}.md", name.replace('/', "-"))), name).unwrap();
        must(git(&work, &["add", "."]).await);
        must(git(&work, &["commit", "-q", "-m", name]).await);
    };
    let merge = async |name: &str, into: &str, method: &str| {
        let m =
            owner.ok_post(&format!("{api}/merge_requests"), json!({ "source_branch": name, "target_branch": into, "title": name })).await;
        owner.ok_post(&format!("{api}/merge_requests/{}/merge", m["iid"]), json!({ "method": method })).await;
        wait_jobs(&srv.state).await;
    };
    // a branch: whether it is among those main has the work of, how far ahead of main it is, where it was merged
    let of = async |name: &str| {
        let list = async |which: &str| owner.ok_get(&format!("{api}/repository/branches?details=true&search={name}{which}")).await;
        let (b, done) = (list("").await[0].clone(), !list("&group=merged").await.as_array().unwrap().is_empty());
        assert_eq!(b["name"], name);
        (done, b["ahead"].as_u64().unwrap(), b["merged"]["into"].as_str().map(String::from))
    };
    let into = |name: &str| Some(name.to_string());

    let made = ["develop", "feat/staged", "feat/reset", "feat/lost", "feat/rebased", "feat/scheduled"];
    for name in made {
        commit(name, "main").await;
    }
    push(&[&["main", "main:staging", "main:preview"], &made[..]].concat()).await;
    merge("feat/reset", "staging", "squash").await;
    merge("feat/staged", "staging", "squash").await;
    merge("feat/lost", "preview", "merge").await;
    // in another branch: said, but main does not have it
    assert_eq!(of("feat/staged").await, (false, 1, into("staging")));
    assert_eq!(of("feat/lost").await, (false, 1, into("preview")));
    // then in main too, by a second merge request: that one counts
    merge("feat/staged", "main", "squash").await;
    assert_eq!(of("feat/staged").await, (true, 0, into("main")));
    // the branch it went into is gone, or went back to what it was: its work is nowhere else
    push(&[":preview"]).await;
    push(&["-f", "main:staging"]).await;
    assert_eq!(of("feat/lost").await, (false, 1, None));
    assert_eq!(of("feat/reset").await, (false, 1, None));

    // rebased as it was merged, main having gone on: the branch is where that left it
    merge("feat/rebased", "main", "rebase").await;
    assert_eq!(of("feat/rebased").await, (true, 0, into("main")));

    // a schedule still runs it, even paused
    merge("feat/scheduled", "main", "merge").await;
    assert!(of("feat/scheduled").await.0);
    let schedule = json!({ "ref": "feat/scheduled", "cron": "0 3 * * *", "active": false });
    owner.ok_post(&format!("{api}/pipeline_schedules"), schedule).await;
    assert_eq!(of("feat/scheduled").await, (false, 0, into("main")));

    // made from a branch that stays, and nothing done yet: main has all it is made of, and yet nothing of it was merged
    merge("develop", "main", "merge").await;
    push(&["develop:feat/begun"]).await;
    assert_eq!(of("feat/begun").await, (false, 0, None));
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_version_says_what_it_brought(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, proj) = org_project(&owner).await;
    let repo = format!("/api/v1/projects/{proj}/repository");
    let work = srv.work_dir("versions");
    let day = std::cell::Cell::new(1);
    // a commit a day
    let commit = async |title: &str| {
        let at = format!("2026-03-{:02}T10:00:00Z", day.replace(day.get() + 1));
        std::fs::write(work.join("log.md"), &at).unwrap();
        must(git(&work, &["add", "."]).await);
        must(git_env(&work, &["commit", "-q", "-m", title], &[("GIT_AUTHOR_DATE", &at), ("GIT_COMMITTER_DATE", &at)]).await);
    };
    let tag = async |names: &[&str]| {
        for name in names {
            must(git(&work, &["tag", name]).await);
        }
    };
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit("start").await;
    commit("feat: zero").await;
    tag(&["v0.1.0"]).await;
    for title in ["feat: one", "fix: two", "docs: three", "feat!: four"] {
        commit(title).await;
    }
    tag(&["v0.2.0"]).await;
    // a patch, on a branch of its own
    must(git(&work, &["checkout", "-q", "-b", "release/0.2"]).await);
    commit("fix: five").await;
    tag(&["v0.2.1"]).await;
    must(git(&work, &["checkout", "-q", "main"]).await);
    commit("feat: six").await;
    tag(&["v0.3.0-rc.1"]).await;
    commit("fix: seven").await;
    // a name for the last version of its number, and one that is no version
    tag(&["v0.3.0", "v0", "stable"]).await;
    commit("chore: eight").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main", "--tags"]).await);
    wait_jobs(&srv.state).await;

    let versions = async |which: &str| owner.ok_get(&format!("{repo}/graph/versions{which}")).await;
    let read = |v: &Value| {
        let n = |k: &str| v[k].as_u64().unwrap();
        (
            v["name"].as_str().unwrap().to_string(),
            v["since"].as_str().map(String::from),
            [n("commits"), n("features"), n("fixes"), n("others"), n("breaking")],
        )
    };
    let says = |name: &str, since: Option<&str>, counts: [u64; 5]| (name.to_string(), since.map(String::from), counts);
    let all = versions("").await;
    let mut told: Vec<_> = all["versions"].as_array().unwrap().iter().map(read).collect();
    told.sort();
    assert_eq!(
        told,
        [
            says("v0", Some("v0.2.1"), [2, 1, 1, 0, 0]),
            // the first: how many there were, nothing of what they are
            says("v0.1.0", None, [2, 0, 0, 0, 0]),
            says("v0.2.0", Some("v0.1.0"), [4, 2, 1, 1, 1]),
            says("v0.2.1", Some("v0.2.0"), [1, 0, 1, 0, 0]),
            // what is not out yet is passed over by the version it was for
            says("v0.3.0", Some("v0.2.1"), [2, 1, 1, 0, 0]),
            says("v0.3.0-rc.1", Some("v0.2.1"), [1, 1, 0, 0, 0]),
        ]
    );
    assert_eq!(read(&all["next"]), says("main", Some("v0.3.0"), [1, 0, 0, 1, 0]));
    // its Compare, a click away, says the same, for two that each went their own way too
    let compared = async |name: &str, since: &str| owner.ok_get(&format!("{repo}/graph?ref={name}&not={since}")).await["against"].clone();
    for v in all["versions"].as_array().unwrap().iter().chain([&all["next"]]).filter(|v| v["since"].is_string()) {
        let (name, since) = (v["name"].as_str().unwrap(), v["since"].as_str().unwrap());
        let there = compared(name, since).await;
        assert_eq!((&there["commits"], &there["breaking"]), (&v["commits"], &v["breaking"]), "{name} since {since}");
    }
    assert_eq!(compared("v0.3.0", "v0.2.1").await["behind"], 1);
    assert_eq!(versions("?search=v0.2").await["next"], Value::Null);
    assert_eq!(versions("?page=2&per_page=2").await["next"], Value::Null);

    // which one is the last, which are waited for, and where one runs
    let sha = must(git(&work, &["rev-parse", "v0.2.0"]).await);
    let env: i64 = sqlx::query_scalar(
        "INSERT INTO environments (project_id, name, slug, tier) VALUES ($1, 'live', 'live', 'production') RETURNING id",
    )
    .bind(proj)
    .fetch_one(&srv.state.db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO deployments (project_id, iid, environment_id, ref, tag, sha, status, finished_at) VALUES ($1, 1, $2, 'v0.2.0', true, $3, 'success', now())")
        .bind(proj)
        .bind(env)
        .bind(&sha)
        .execute(&srv.state.db)
        .await
        .unwrap();
    let tags = owner.ok_get(&format!("{repo}/tags?details=true")).await;
    let with = |k: &str| names(&tags.as_array().unwrap().iter().filter(|t| t[k] == json!(true)).cloned().collect());
    assert_eq!(with("latest"), ["v0.3.0"]);
    assert_eq!(with("notable"), ["v0", "v0.1.0", "v0.2.0", "v0.3.0"]);
    let live: Vec<_> =
        tags.as_array().unwrap().iter().filter(|t| t["environments"][0]["name"] == "live").map(|t| t["name"].clone()).collect();
    assert_eq!(live, ["v0.2.0"]);
    // the last made first; those made together, by their number
    let order: Vec<&str> = tags.as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(order[..3], ["v0.3.0", "v0", "stable"], "{order:?}");
    assert_eq!(tags[0]["created_at"], "2026-03-09T10:00:00Z");
    // a picker's list says none of it
    let plain = owner.ok_get(&format!("{repo}/tags")).await;
    assert!(plain.as_array().unwrap().iter().all(|t| t["latest"].is_null() && t["environments"].is_null()), "{plain}");

    // nothing since the last version: said, not left out
    tag(&["v0.4.0"]).await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "v0.4.0"]).await);
    wait_jobs(&srv.state).await;
    assert_eq!(read(&versions("").await["next"]), says("main", Some("v0.4.0"), [0; 5]));

    // the releases say the same, beside the release before: of those alone that were released
    let releases = format!("/api/v1/projects/{proj}/releases");
    for (tag, day) in [("v0.1.0", 1), ("v0.3.0", 9), ("stable", 10), ("v0.2.1", 11), ("v0.3.0-rc.1", 12)] {
        let at = format!("2026-03-{day:02}T12:00:00Z");
        owner.ok_post(&releases, json!({ "tag_name": tag, "name": format!("Release {tag}"), "released_at": at })).await;
    }
    let told = |r: &Value| {
        let b = &r["brought"];
        let titles: Vec<_> = b["changes"].as_array()?.iter().map(|c| c["title"].as_str().unwrap().to_string()).collect();
        Some((b["since"].as_str().map(String::from), b["commits"].as_u64()?, b["breaking"].as_u64()?, titles))
    };
    let brought = |since: Option<&str>, commits: u64, breaking: u64, first: &[&str]| {
        Some((since.map(String::from), commits, breaking, first.iter().map(|t| t.to_string()).collect::<Vec<_>>()))
    };
    let list = owner.ok_get(&format!("{releases}?details=true")).await;
    let list = list.as_array().unwrap();
    assert_eq!(names_of(list, "tag_name"), ["v0.3.0-rc.1", "v0.2.1", "stable", "v0.3.0", "v0.1.0"]);
    let all: Vec<_> = list.iter().map(told).collect();
    let expected = [
        brought(Some("v0.2.1"), 1, 0, &["feat: six"]),
        brought(Some("v0.1.0"), 5, 1, &["feat!: four", "feat: one"]),
        None,
        brought(Some("v0.2.1"), 2, 0, &["feat: six", "fix: seven"]),
        brought(None, 0, 0, &[]),
    ];
    assert_eq!(all, expected, "nothing of a name that is no version");
    // the last one by its number: neither a patch of an older one nor what is not out yet, though they came later
    let latest = |list: &[Value]| names_of(&list.iter().filter(|r| r["latest"] == true).cloned().collect::<Vec<_>>(), "tag_name");
    assert_eq!(latest(list), ["v0.3.0"]);
    // without the details, no more than that
    let plain = owner.ok_get(&releases).await;
    let plain = plain.as_array().unwrap();
    assert_eq!(latest(plain), ["v0.3.0"]);
    assert!(plain.iter().all(|r| r["brought"].is_null() && r["environments"] == json!([])));
    // one that is dated for later is first in the list, and not the last one until then
    owner.ok_post(&releases, json!({ "tag_name": "v0.4.0", "name": "Later", "released_at": "2099-01-01T12:00:00Z" })).await;
    let later = owner.ok_get(&format!("{releases}?details=true")).await;
    let later = later.as_array().unwrap();
    assert_eq!(
        (&later[0]["name"], &later[0]["upcoming_release"], latest(later)),
        (&json!("Later"), &json!(true), vec!["v0.3.0".to_string()])
    );
    assert_eq!(told(&later[0]), brought(Some("v0.3.0"), 1, 0, &["chore: eight"]));
    assert_eq!(owner.delete(&format!("{releases}/v0.4.0")).await.0, 204);
    // where one runs, and the ones beside it in the list
    let sha = must(git(&work, &["rev-parse", "v0.2.1"]).await);
    sqlx::query("UPDATE deployments SET sha = $1").bind(&sha).execute(&srv.state.db).await.unwrap();
    let one = owner.ok_get(&format!("{releases}/v0.2.1?details=true")).await;
    assert_eq!(
        (&one["environments"][0]["name"], &one["older"]["name"], &one["newer"]["tag_name"]),
        (&json!("live"), &json!("Release stable"), &json!("v0.3.0-rc.1"))
    );
    assert_eq!(told(&one), expected[1]);
    let first = owner.ok_get(&format!("{releases}/v0.1.0")).await;
    assert_eq!((&first["older"], &first["newer"]["tag_name"], &first["brought"]), (&json!(null), &json!("v0.3.0"), &json!(null)));
    // a guest reads the notes, not the code: which one is the last, and nothing of what they changed
    let guest = srv.user("gus", false).await;
    owner.ok_post(&format!("/api/v1/projects/{proj}/members"), json!({ "username": "gus", "access_level": "guest" })).await;
    let read = guest.ok_get(&format!("{releases}?details=true")).await;
    let read = read.as_array().unwrap();
    assert_eq!(latest(read), ["v0.3.0"]);
    assert!(read.iter().all(|r| r["brought"].is_null() && r["environments"] == json!([]) && r["commit"].is_null()));
}

fn names_of(list: &[Value], key: &str) -> Vec<String> {
    list.iter().map(|x| x[key].as_str().unwrap().to_string()).collect()
}
