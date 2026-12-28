//! The Smart View: off until a Maintainer turns it on for a project; then the server maps each
//! new commit of the default branch and of open merge requests itself, in a job of its own (its
//! binary run as `forgust smart-view-map` on a working copy, in a limited process), and keeps the
//! latest map of each: older ones, and those nothing shows any more, go.

mod common;

use common::*;
use forgust_server::events::Event;
use serde_json::{Value, json};
use tokio::sync::broadcast::{Receiver, error::TryRecvError};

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

/// A script in the place of the server's binary: `first`, then the binary itself (git's hooks run
/// it too).
fn in_its_place(dir: &std::path::Path, first: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let script = dir.join("forgust");
    std::fs::write(&script, format!("#!/bin/sh\n{first}\nexec '{}' \"$@\"\n", env!("CARGO_BIN_EXE_forgust"))).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

async fn maps_kept(srv: &TestServer) -> Vec<(Option<i64>, String, String)> {
    sqlx::query_as("SELECT merge_request_id, sha, state FROM smart_view_maps ORDER BY id").fetch_all(&srv.state.db).await.unwrap()
}

/// Off by default; turned on, the server maps the default branch's head, then each new one: the
/// blocks, their links, the people linked to their accounts; an assay.toml that cannot be read
/// says why; only the latest map is kept; turned off, the maps go.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_server_maps_the_default_branch(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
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

    // off: no map, and a file is in no block
    let base = format!("/api/v1/projects/{p}/repository/map");
    assert_eq!(owner.ok_get(&base).await, json!({ "enabled": false, "available": true, "map": null, "run": null }));
    assert!(owner.ok_get(&format!("{base}/block?path=crates/api")).await["block"].is_null());
    assert!(maps_kept(&srv).await.is_empty());

    // the administrator sets the time and the memory a map may take
    let status = admin.ok_get("/api/v1/admin/smart_view").await;
    assert_eq!(status, json!({ "settings": { "enabled": true, "timeout_secs": 600, "memory_mb": 2048 }, "enabled_projects": 0 }));
    assert_eq!(owner.get("/api/v1/admin/smart_view").await.0, 403);
    assert_eq!(owner.put("/api/v1/admin/smart_view", json!({ "enabled": true, "timeout_secs": 300, "memory_mb": 1024 })).await.0, 403);
    let set = |timeout_secs: u64, memory_mb: u64| json!({ "enabled": true, "timeout_secs": timeout_secs, "memory_mb": memory_mb });
    assert_eq!(admin.put("/api/v1/admin/smart_view", set(30, 1024)).await.0, 400, "less than a minute");
    assert_eq!(admin.put("/api/v1/admin/smart_view", set(7_201, 1024)).await.0, 400, "more than two hours");
    assert_eq!(admin.put("/api/v1/admin/smart_view", set(300, 100)).await.0, 400, "less than 256 MiB");
    assert_eq!(admin.put("/api/v1/admin/smart_view", set(300, 70_000)).await.0, 400, "more than 64 GiB");
    let saved = admin.ok_put("/api/v1/admin/smart_view", set(300, 1024)).await;
    assert_eq!(saved["settings"], set(300, 1024));
    assert_eq!(admin.ok_get("/api/v1/admin/smart_view").await["settings"], set(300, 1024));

    // a Maintainer turns it on: the server maps the default branch's head, with no bot
    let settings = format!("/api/v1/projects/{p}/smart_view");
    assert_eq!(dev.put(&settings, json!({ "enabled": true })).await.0, 403);
    assert_eq!(owner.ok_get(&settings).await, json!({ "available": true, "enabled": false }));
    assert_eq!(owner.ok_put(&settings, json!({ "enabled": true })).await, json!({ "available": true, "enabled": true }));
    wait_jobs(&srv.state).await;
    assert!(told(&mut events, p) >= 2, "turned on, then mapped: its pages hear both");
    let head = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let members = owner.ok_get(&format!("/api/v1/projects/{p}/members")).await;
    assert!(members.as_array().unwrap().iter().all(|m| !m["username"].as_str().unwrap().starts_with("smart-view-bot")), "{members}");
    assert_eq!(admin.ok_get("/api/v1/admin/smart_view").await["enabled_projects"], 1);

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

    // an assay.toml with a mistake: nothing is mapped, and the page can say why
    std::fs::write(work.join("assay.toml"), "[blocks.api]\nrenamed = \"API\"\n").unwrap();
    must(git(&work, &["add", "assay.toml"]).await);
    must(git(&work, &["commit", "-q", "-m", "name the blocks"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let second = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    assert!(told(&mut events, p) >= 1, "a new head mapped: its pages hear it");
    let broken = owner.ok_get(&base).await;
    assert_eq!(broken["map"]["commit"], second.as_str());
    assert!(broken["map"]["config_error"].as_str().unwrap().contains("renamed"), "{broken}");
    assert!(broken["map"]["blocks"].as_array().unwrap().is_empty());
    assert_eq!(broken["map"]["config_file"], true);
    // only the latest is kept
    assert_eq!(maps_kept(&srv).await, [(None, second.clone(), "ready".to_string())]);

    // two pushes in a row: the second's map is the one kept, whether the first's was made
    // before it or given up
    must(git(&work, &["rm", "-q", "assay.toml"]).await);
    must(git(&work, &["commit", "-q", "-m", "no assay.toml"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    std::fs::write(work.join("README.md"), "# Demo\n\nMore.\n").unwrap();
    must(git(&work, &["commit", "-q", "-am", "more"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let fourth = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    assert_eq!(maps_kept(&srv).await, [(None, fourth.clone(), "ready".to_string())]);
    let now = owner.ok_get(&base).await;
    assert_eq!((&now["map"]["commit"], &now["run"]), (&json!(fourth), &Value::Null));
    assert_eq!(now["map"]["blocks"].as_array().unwrap().len(), 3, "{now}");

    // who cannot read the code sees none of it
    let other = srv.user("mallory", false).await;
    assert_eq!(other.get(&base).await.0, 404);
    assert_eq!(other.get(&format!("{base}/block?path=crates/api")).await.0, 404);

    // turned off: the maps go
    told(&mut events, p);
    owner.ok_put(&settings, json!({ "enabled": false })).await;
    assert_eq!(told(&mut events, p), 1, "turned off: its pages hear it");
    assert_eq!(owner.ok_get(&base).await, json!({ "enabled": false, "available": true, "map": null, "run": null }));
    assert!(maps_kept(&srv).await.is_empty());
    assert_eq!(srv.audit_events("smart_view_enabled").await.len(), 1);
    assert_eq!(srv.audit_events("smart_view_disabled").await.len(), 1);

    // the administrator turns it off on the instance: no project turns it on
    admin.ok_put("/api/v1/admin/smart_view", json!({ "enabled": false, "timeout_secs": 600, "memory_mb": 2048 })).await;
    assert_eq!(owner.ok_get(&settings).await, json!({ "available": false, "enabled": false }));
    assert_eq!(owner.put(&settings, json!({ "enabled": true })).await.0, 409);
    assert_eq!(owner.ok_get(&base).await["available"], false, "and the page offers no button");
}

/// A map that cannot be made says why, and the last one made stays shown; a link out of the
/// repository is not read, and the map is made all the same. A map is given up when its job
/// began long ago, not while it waits for the others; one made as the Smart View was turned off
/// keeps nothing, its history neither.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_map_that_fails_says_why(pool: sqlx::PgPool) {
    // the server's binary, but for the maps once `fail` exists
    let bin = tempfile::tempdir().unwrap();
    let fail = bin.path().join("fail");
    let (hold, held) = (bin.path().join("hold"), bin.path().join("held"));
    let script = in_its_place(
        bin.path(),
        &format!(
            "if [ \"$1\" = smart-view-map ] && [ -e '{}' ]; then echo 'Error: the map failed on purpose' >&2; exit 1; fi\n\
             if [ \"$1\" = smart-view-map ] && [ -e '{hold}' ]; then touch '{}'; while [ -e '{hold}' ]; do sleep 0.1; done; fi",
            fail.display(),
            held.display(),
            hold = hold.display(),
        ),
    );
    let srv = TestServer::start_with(pool, |c| c.server.hooks_exe = Some(script.clone())).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, p) = org_project(&owner).await;
    let mut events = srv.state.events.subscribe();
    // a web app whose manifest is a link to a file out of the repository, one assay would read
    // as a package of its own
    let outside = bin.path().join("secret.json");
    std::fs::write(&outside, "{\"name\": \"leaked-secret\", \"description\": \"TOPSECRET\"}\n").unwrap();
    let work = srv.work_dir("map-fails");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    for (path, text) in [("api/Cargo.toml", "[package]\nname = \"api\"\n"), ("api/src/main.rs", "fn main() {}\n"), ("web/index.js", "\n")] {
        std::fs::create_dir_all(work.join(path).parent().unwrap()).unwrap();
        std::fs::write(work.join(path), text).unwrap();
    }
    std::os::unix::fs::symlink(&outside, work.join("web/package.json")).unwrap();
    must(git(&work, &["add", "."]).await);
    must(git(&work, &["commit", "-q", "-m", "first"]).await);
    let url = srv.http_url("olivia", "acme/platform/api");
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let settings = format!("/api/v1/projects/{p}/smart_view");
    owner.ok_put(&settings, json!({ "enabled": true })).await;
    wait_jobs(&srv.state).await;

    // the link is not read: nothing of its target in the map, which is made all the same
    let first = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let base = format!("/api/v1/projects/{p}/repository/map");
    let view = owner.ok_get(&base).await;
    assert_eq!((&view["map"]["commit"], &view["run"]), (&json!(first), &Value::Null), "{view}");
    let text = view.to_string();
    assert!(!text.contains("TOPSECRET") && !text.contains("leaked-secret"), "{view}");
    assert!(view["map"]["blocks"].as_array().unwrap().iter().any(|b| b["id"] == "api"), "{view}");
    assert_eq!(maps_kept(&srv).await, [(None, first.clone(), "ready".to_string())]);

    // the next commit cannot be mapped: the page says why, the last map stays shown
    std::fs::write(&fail, "").unwrap();
    told(&mut events, p);
    std::fs::write(work.join("api/src/main.rs"), "fn main() { println!(\"hi\"); }\n").unwrap();
    must(git(&work, &["commit", "-q", "-am", "greet"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let second = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let failed = owner.ok_get(&base).await;
    assert_eq!(failed["map"]["commit"], first.as_str(), "{failed}");
    assert_eq!(failed["run"], json!({ "commit": second, "state": "failed", "error": "the map failed on purpose" }));
    assert!(told(&mut events, p) >= 1, "it could not be mapped: its pages hear it");

    // the next one can: it takes the place of both
    std::fs::remove_file(&fail).unwrap();
    std::fs::write(work.join("api/src/main.rs"), "fn main() { println!(\"hello\"); }\n").unwrap();
    must(git(&work, &["commit", "-q", "-am", "greet more"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let third = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let view = owner.ok_get(&base).await;
    assert_eq!((&view["map"]["commit"], &view["run"]), (&json!(third), &Value::Null), "{view}");
    assert_eq!(maps_kept(&srv).await, [(None, third.clone(), "ready".to_string())]);

    // one taken two hours ago waits for the others: kept; its job began two hours ago: given up
    let waits: i64 = sqlx::query_scalar(
        "INSERT INTO smart_view_maps (project_id, git_ref, sha, created_at) VALUES ($1, 'main', $2, now() - interval '2 hours') RETURNING id",
    )
    .bind(p)
    .bind("a".repeat(40))
    .fetch_one(&srv.state.db)
    .await
    .unwrap();
    forgust_server::services::smart_view::sweep(&srv.state).await.unwrap();
    let state: (String, Option<String>) =
        sqlx::query_as("SELECT state, error FROM smart_view_maps WHERE id = $1").bind(waits).fetch_one(&srv.state.db).await.unwrap();
    assert_eq!(state, ("pending".to_string(), None));
    sqlx::query("UPDATE smart_view_maps SET started_at = now() - interval '2 hours' WHERE id = $1")
        .bind(waits)
        .execute(&srv.state.db)
        .await
        .unwrap();
    forgust_server::services::smart_view::sweep(&srv.state).await.unwrap();
    let state: (String, Option<String>) =
        sqlx::query_as("SELECT state, error FROM smart_view_maps WHERE id = $1").bind(waits).fetch_one(&srv.state.db).await.unwrap();
    assert_eq!(state, ("failed".to_string(), Some("its job never finished".to_string())));

    // turned off while its first map, which reads the history, is made: nothing is kept
    owner.ok_put(&settings, json!({ "enabled": false })).await;
    std::fs::write(&hold, "").unwrap();
    owner.ok_put(&settings, json!({ "enabled": true })).await;
    for _ in 0..600 {
        if held.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(held.exists(), "the map never began");
    owner.ok_put(&settings, json!({ "enabled": false })).await;
    std::fs::remove_file(&hold).unwrap();
    wait_jobs(&srv.state).await;
    let kept: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM smart_view_maps), (SELECT count(*) FROM smart_view_history), (SELECT count(*) FROM smart_view_chapters)",
    )
    .fetch_one(&srv.state.db)
    .await
    .unwrap();
    assert_eq!(kept, (0, 0, 0));
}

/// The Smart View and merge requests: the blocks one changes and who could review it, from its
/// own head's map, the latest only; once merged, its map goes and its reviewer is
/// among the people to ask.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn merge_requests_get_their_own_map(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let dev = srv.user("dave", false).await;
    let (org, _sub, p) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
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
    wait_jobs(&srv.state).await;
    let map = format!("/api/v1/projects/{p}/repository/map");
    let main_head = owner.ok_get(&map).await["map"]["commit"].as_str().unwrap().to_string();

    // Dave changes the API and opens a merge request: its head is mapped, once (its opening and
    // its push both ask), and the blocks it touches are its own map's, with who knows them to
    // review it, not him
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
    assert_eq!(touched["commit"], mr_head.as_str());
    let blocks: Vec<(&str, i64)> =
        touched["blocks"].as_array().unwrap().iter().map(|t| (t["block"]["id"].as_str().unwrap(), t["files"].as_i64().unwrap())).collect();
    assert_eq!(blocks, [("api", 1)], "{touched}");
    assert_eq!(touched["unassigned"], 0);
    let suggested: Vec<&str> = touched["suggested_reviewers"].as_array().unwrap().iter().map(|u| u["username"].as_str().unwrap()).collect();
    assert_eq!(suggested, ["olivia"]);
    assert_eq!(srv.user("mallory", false).await.get(&format!("{mr}/blocks")).await.0, 404);
    // the merge request's page of the Smart View: its own map
    let of_mr = owner.ok_get(&format!("{map}?merge_request=1")).await;
    assert_eq!((&of_mr["map"]["commit"], &of_mr["map"]["ref"]), (&json!(mr_head), &json!("feature/hello")));
    // the main parts are the default branch's alone: the page opens on its blocks
    assert!(of_mr["map"]["parts"].is_null(), "{}", of_mr["map"]["parts"]);
    assert!(owner.ok_get(&map).await["map"]["parts"].is_object());
    // its folder says what it needs, and what needs that
    let near = async |path: &str, side: &str| {
        let at = owner.ok_get(&format!("{map}/folder?path={path}")).await;
        (at["block"]["id"].clone(), at[side]["blocks"].as_array().unwrap().iter().map(|b| b["id"].clone()).collect::<Vec<_>>())
    };
    assert_eq!(near("crates/api/src", "needs").await, (json!("api"), vec![json!("core")]));
    assert_eq!(near("crates/core", "used_by").await, (json!("core"), vec![json!("api")]));
    assert!(of_mr["run"].is_null(), "{of_mr}");
    assert_eq!(owner.ok_get(&map).await["map"]["commit"], main_head.as_str(), "the default branch keeps its own");
    let both = maps_kept(&srv).await;
    assert_eq!(both.len(), 2);

    // open before the Smart View is on: mapped with the default branch, without another push
    let settings = format!("/api/v1/projects/{p}/smart_view");
    owner.ok_put(&settings, json!({ "enabled": false })).await;
    assert!(maps_kept(&srv).await.is_empty());
    owner.ok_put(&settings, json!({ "enabled": true })).await;
    wait_jobs(&srv.state).await;
    assert_eq!(maps_kept(&srv).await, both);
    // closed, its map goes; reopened, the sweep has it made again, once
    let swept = async || -> Vec<i64> {
        forgust_server::services::smart_view::sweep(&srv.state).await.unwrap();
        wait_jobs(&srv.state).await;
        sqlx::query_scalar("SELECT id FROM smart_view_maps WHERE state = 'ready' ORDER BY id").fetch_all(&srv.state.db).await.unwrap()
    };
    dev.ok_post(&format!("{mr}/close"), json!({})).await;
    assert_eq!(swept().await.len(), 1);
    dev.ok_post(&format!("{mr}/reopen"), json!({})).await;
    let again = swept().await;
    assert_eq!(again.len(), 2);
    assert_eq!(swept().await, again, "once");

    // pushed further, then back to a commit mapped before: each time the head's map, and only it
    let dave = [("GIT_AUTHOR_NAME", "Dave"), ("GIT_AUTHOR_EMAIL", "dave@example.com")];
    let dave_url = srv.http_url("dave", "acme/platform/api");
    std::fs::write(work.join("crates/api/src/main.rs"), "fn main() { println!(\"hello, world\"); }\n").unwrap();
    must(git_env(&work, &["commit", "-q", "-am", "say more"], &dave).await);
    must(git(&work, &["push", "-q", &dave_url, "feature/hello"]).await);
    wait_jobs(&srv.state).await;
    let further = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    assert_eq!(owner.ok_get(&format!("{map}?merge_request=1")).await["map"]["commit"], further.as_str());
    must(git(&work, &["reset", "-q", "--hard", &mr_head]).await);
    must(git(&work, &["push", "-q", "-f", &dave_url, "feature/hello"]).await);
    wait_jobs(&srv.state).await;
    let of_mr = owner.ok_get(&format!("{map}?merge_request=1")).await;
    assert_eq!(of_mr["map"]["commit"], mr_head.as_str());
    assert!(of_mr["run"].is_null(), "{of_mr}");
    let mr_id: i64 = sqlx::query_scalar("SELECT id FROM merge_requests WHERE project_id = $1 AND iid = 1")
        .bind(p)
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    let kept = maps_kept(&srv).await;
    assert_eq!(
        kept.iter().filter(|(m, ..)| *m == Some(mr_id)).collect::<Vec<_>>(),
        [&(Some(mr_id), mr_head.clone(), "ready".to_string())],
        "{kept:?}"
    );

    // a file assay leaves out of every block (a fixture) is in none, whatever folder holds it
    std::fs::create_dir_all(work.join("crates/api/tests/fixtures")).unwrap();
    std::fs::write(work.join("crates/api/tests/fixtures/sample.txt"), "x\n").unwrap();
    must(git(&work, &["add", "."]).await);
    must(git_env(&work, &["commit", "-q", "-m", "a fixture"], &dave).await);
    must(git(&work, &["push", "-q", &dave_url, "feature/hello"]).await);
    wait_jobs(&srv.state).await;
    let fixture = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let touched = dev.ok_get(&format!("{mr}/blocks")).await;
    assert_eq!(touched["commit"], fixture.as_str());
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
    let merged = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let after = owner.ok_get(&map).await["map"].clone();
    assert_eq!(after["commit"], merged.as_str());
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
    assert_eq!(owner.ok_get(&map).await["map"]["days"], 4_000_000_000u64);
}

/// A merge request whose assay.toml cannot be read says why, be it the repository's first: merged,
/// nothing would be mapped. Not one into another branch than the default, nor one that only took
/// the mistake from its base; and no block is said to go, or to come back, for that.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_merge_request_that_breaks_the_map_says_so(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, p) = org_project(&owner).await;
    let work = srv.work_dir("map-broken");
    let write = |path: &str, text: &str| {
        std::fs::create_dir_all(work.join(path).parent().unwrap()).unwrap();
        std::fs::write(work.join(path), text).unwrap();
    };
    let api = |version: u32| write("api/Cargo.toml", &format!("[package]\nname = \"api\"\nversion = \"{version}.0.0\"\n"));
    let url = srv.http_url("olivia", "acme/platform/api");
    // all that was written, on `branch`, and what it starts (a merge request's map)
    let push = async |branch: &str| {
        must(git(&work, &["add", "."]).await);
        must(git(&work, &["commit", "-q", "-m", branch]).await);
        must(git(&work, &["push", "-q", &url, branch]).await);
        wait_jobs(&srv.state).await;
    };
    let open = async |source: &str, target: &str| {
        let body = json!({ "source_branch": source, "target_branch": target, "title": source });
        let mr = owner.ok_post(&format!("/api/v1/projects/{p}/merge_requests"), body).await;
        wait_jobs(&srv.state).await;
        format!("/api/v1/projects/{p}/merge_requests/{}", mr["iid"])
    };
    // why its assay.toml cannot be read, once nothing else is said of the map
    let error = async |mr: &str| {
        let said = owner.ok_get(&format!("{mr}/blocks")).await;
        assert!(said["changes"].as_object().is_none_or(|c| c.values().all(|x| x == &json!([]))), "{said}");
        said["config_error"].as_str().map(str::to_string)
    };
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    api(1);
    write("api/src/main.rs", "fn main() {}\n");
    push("main").await;
    must(git(&work, &["push", "-q", &url, "main:next"]).await);
    owner.ok_put(&format!("/api/v1/projects/{p}/smart_view"), json!({ "enabled": true })).await;
    wait_jobs(&srv.state).await;

    // the first assay.toml, with a mistake, and the API's manifest changed with it
    must(git(&work, &["checkout", "-q", "-b", "names"]).await);
    write("assay.toml", "[blocks.api]\nrenamed = \"API\"\n");
    api(2);
    push("names").await;
    let names = open("names", "main").await;
    assert!(error(&names).await.unwrap().contains("unknown field `renamed`"));
    // in the list too
    let lines = owner.ok_get(&format!("/api/v1/projects/{p}/merge_requests_blocks?iids=1")).await;
    assert_eq!(lines[0]["blocks"], owner.ok_get(&format!("{names}/blocks")).await, "{lines}");
    // into another branch, the project keeps its map
    let next = open("names", "next").await;
    assert_eq!(error(&next).await, None);

    // merged all the same, the mistake is the default branch's: a merge request that does not touch
    // it says nothing of it
    let st = owner.ok_get(&format!("{names}/merge_status")).await;
    owner.ok_post(&format!("{names}/merge"), json!({ "method": "merge", "sha": st["head_sha"] })).await;
    wait_jobs(&srv.state).await;
    let map = owner.ok_get(&format!("/api/v1/projects/{p}/repository/map")).await;
    assert!(map["map"]["config_error"].as_str().unwrap().contains("renamed"), "{map}");
    assert_eq!(error(&names).await, None);
    must(git(&work, &["checkout", "-q", "main"]).await);
    must(git(&work, &["pull", "-q", "--ff-only", &url, "main"]).await);
    must(git(&work, &["checkout", "-q", "-b", "code"]).await);
    api(3);
    push("code").await;
    assert_eq!(error(&open("code", "main").await).await, None);

    // one meant to fix it says that it does not, until it does
    must(git(&work, &["checkout", "-q", "-b", "fix", "main"]).await);
    write("assay.toml", "[blocks.api]\nnamed = \"API\"\n");
    push("fix").await;
    let fix = open("fix", "main").await;
    assert!(error(&fix).await.unwrap().contains("unknown field `named`"));
    write("assay.toml", "[blocks.api]\nname = \"API\"\n");
    push("fix").await;
    assert_eq!(error(&fix).await, None);
}

fn titles(history: &Value) -> Vec<&str> {
    history["chapters"].as_array().unwrap().iter().map(|c| c["title"].as_str().unwrap()).collect()
}

/// The default branch's history: the first map reads all of it, the next ones what came after the
/// last commit read. Each commit that changed the map is told with its author's account and the
/// merge request merged as it; a merge request's own map reads none; a revert and what it
/// undid are left out; turned off, the history goes.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_default_branch_keeps_its_history(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let dev = srv.user("dave", false).await;
    let (org, _sub, p) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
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

    // the first map reads the whole history
    let settings = format!("/api/v1/projects/{p}/smart_view");
    owner.ok_put(&settings, json!({ "enabled": true })).await;
    wait_jobs(&srv.state).await;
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
    let of_mr = owner.ok_get(&format!("/api/v1/projects/{p}/repository/map?merge_request=1")).await;
    assert_eq!(of_mr["map"]["commit"], worker.as_str(), "{of_mr}");
    let h = owner.ok_get(&history).await;
    assert_eq!((&h["head"], titles(&h)), (&json!(first), vec!["an api on a core"]));
    let chapters = || async {
        let rows: Vec<(i64, String)> =
            sqlx::query_as("SELECT id, sha FROM smart_view_chapters ORDER BY id").fetch_all(&srv.state.db).await.unwrap();
        rows
    };
    let read = chapters().await;
    assert_eq!(read.len(), 1, "{read:?}");

    // Olivia merges it: the next map reads on from the last commit read (the chapter kept stays
    // as it was, the new ones come after it), and the worker's commit is told with the merge
    // request merged as its merge
    let mr = format!("/api/v1/projects/{p}/merge_requests/1");
    owner.ok_post(&format!("{mr}/notes"), json!({ "body": "Looks good" })).await;
    let st = owner.ok_get(&format!("{mr}/merge_status")).await;
    owner.ok_post(&format!("{mr}/merge"), json!({ "method": "merge", "sha": st["head_sha"] })).await;
    wait_jobs(&srv.state).await;
    must(git(&work, &["checkout", "-q", "main"]).await);
    must(git(&work, &["pull", "-q", "--ff-only", &url, "main"]).await);
    let merge = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let h = owner.ok_get(&history).await;
    assert_eq!(h["head"], merge.as_str());
    let now = chapters().await;
    assert_eq!(now[0], read[0], "the first chapter not read again: {now:?}");
    assert_eq!(now[1].1, worker);
    assert_eq!(titles(&h), ["an api on a core", "a worker"]);
    let c = &h["chapters"][1];
    assert_eq!((&c["commit"], &c["merge_commit"]), (&json!(worker), &json!(merge)));
    assert_eq!(
        c["merge_request"],
        json!({ "iid": 1, "title": "Add a worker", "description": "Runs the slow jobs off the request path.", "comments": 1 })
    );
    assert_eq!(c["author"], json!({ "name": "Dave", "username": "dave" }));
    assert_eq!(c["changes"]["links_added"][0]["from"], "worker");
    // the commits page says it of the commits the branch has: the worker's by the merge that brought it
    let blocks = format!("/api/v1/projects/{p}/repository/graph/blocks?commits");
    let one = |commit: &str, chapter: usize, names: Value| {
        let c = &h["chapters"][chapter];
        json!({ "commit": commit, "chapter": c["commit"], "changes": c["changes"], "names": names })
    };
    let (start, came) =
        (one(&first, 0, json!({ "api": "api", "core": "core" })), one(&merge, 1, json!({ "core": "core", "worker": "worker" })));
    assert_eq!(owner.ok_get(&format!("{blocks}={merge},{first}")).await["map_changes"], json!([start, came]), "oldest first");
    assert_eq!(
        owner.ok_get(&format!("{blocks}={worker}")).await["map_changes"],
        json!([one(&worker, 1, json!({ "core": "core", "worker": "worker" }))])
    );
    // one the repository no longer has takes nothing from the others
    let gone = "f".repeat(merge.len());
    let known = owner.ok_get(&format!("{blocks}={merge},{first}")).await;
    assert_eq!(owner.ok_get(&format!("{blocks}={gone},{merge},{first}")).await, known);
    assert_eq!(owner.ok_get(&format!("{blocks}={gone}")).await["changed"], json!([]));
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
    let h = owner.ok_get(&history).await;
    assert_eq!(titles(&h), ["an api on a core"], "{h}");
    let revert = must(git(&work, &["rev-parse", "HEAD"]).await);
    let told = owner.ok_get(&format!("{blocks}={revert},{merge},{first}")).await["map_changes"].clone();
    assert_eq!(told.as_array().unwrap().iter().map(|c| &c["commit"]).collect::<Vec<_>>(), [&json!(first)], "{told}");

    // turned off: it goes
    owner.ok_put(&settings, json!({ "enabled": false })).await;
    assert_eq!(owner.ok_get(&history).await["chapters"], json!([]));
    let left: (i64,) = sqlx::query_as("SELECT count(*) FROM smart_view_chapters").fetch_one(&srv.state.db).await.unwrap();
    assert_eq!(left.0, 0);
}

/// After an upgrade whose engine maps otherwise, the maps and the history an older one left are
/// made again, shown as they were until then, and an older map compared with no newer one; a
/// history too long to read again whole goes on, and a map that cannot be made again stays.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn what_an_older_engine_mapped_is_mapped_again(pool: sqlx::PgPool) {
    // the server's binary, but for the histories read whole once `long` exists
    let bin = tempfile::tempdir().unwrap();
    let long = bin.path().join("long");
    let script = in_its_place(
        bin.path(),
        &format!(
            "case \"$*\" in\nsmart-view-map*--since*) ;;\n\
             smart-view-map*--history*) if [ -e '{}' ]; then echo 'Error: too long' >&2; exit 1; fi ;;\nesac",
            long.display(),
        ),
    );
    let srv = TestServer::start_with(pool, |c| c.server.hooks_exe = Some(script.clone())).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, p) = org_project(&owner).await;
    let work = srv.work_dir("map-engine");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let push = async |branch: &str, files: Vec<String>, text: &str, msg: &str| {
        let files: Vec<(&str, &str)> = files.iter().map(|f| (f.as_str(), text)).collect();
        push_files(&srv, &work, "olivia", "acme/platform/api", branch, &files, msg).await;
    };
    std::fs::write(work.join("pom.xml"), "<project/>\n").unwrap();
    push("main", (0..8).map(|n| format!("src/Cart{n}.java")).collect(), "class Cart {}\n", "a shop").await;
    owner.ok_put(&format!("/api/v1/projects/{p}/smart_view"), json!({ "enabled": true })).await;
    wait_jobs(&srv.state).await;
    push("feature/mobile", (0..6).map(|n| format!("mobile/View{n}.swift")).collect(), "struct View {}\n", "an app").await;
    owner.ok_post(&format!("/api/v1/projects/{p}/merge_requests"), json!({ "source_branch": "feature/mobile", "title": "An app" })).await;
    wait_jobs(&srv.state).await;
    let view = format!("/api/v1/projects/{p}/repository/map");
    let blocks = |v: &Value| -> Vec<(String, String)> {
        let name = |b: &Value, k: &str| b[k].as_str().unwrap().to_string();
        v.as_array().unwrap().iter().map(|b| (name(b, "name"), name(b, "kind"))).collect()
    };
    let one = |name: &str| (name.to_string(), "code".to_string());
    let now = owner.ok_get(&view).await;
    assert_eq!(blocks(&now["map"]["blocks"]), [one("api")], "a pom.xml that names nothing: the project's name, told by its Java");
    assert_eq!(now["map"]["blocks"][0]["languages"][0], json!({ "name": "Java", "files": 8, "color": "#b07219" }));
    let changes = format!("/api/v1/projects/{p}/merge_requests/1/blocks");
    assert_eq!(blocks(&owner.ok_get(&changes).await["changes"]["blocks_added"]), [one("mobile")], "the whole folder is its own");

    // as an older engine left them: the default branch had no block at all
    let run = async |sql: &'static str| sqlx::query(sql).execute(&srv.state.db).await.unwrap();
    run(
        "UPDATE smart_view_maps SET engine = 0, tried = 0, report = jsonb_set(report, '{map,blocks}', '[]') WHERE merge_request_id IS NULL",
    )
    .await;
    run("UPDATE smart_view_history SET engine = 0").await;
    run("DELETE FROM smart_view_chapters").await;
    assert_eq!(blocks(&owner.ok_get(&view).await["map"]["blocks"]), [], "shown as it was made");
    assert!(owner.ok_get(&changes).await["changes"].is_null(), "two engines' maps are not compared");

    // the sweep has it made again in its place, its history read again whole
    let mut events = srv.state.events.subscribe();
    let sweep = || forgust_server::services::smart_view::sweep(&srv.state);
    sweep().await.unwrap();
    wait_jobs(&srv.state).await;
    assert_eq!(told(&mut events, p), 1, "its pages read it again");
    assert_eq!(blocks(&owner.ok_get(&view).await["map"]["blocks"]), [one("api")]);
    assert_eq!(titles(&owner.ok_get(&format!("{view}/history")).await), ["a shop"]);
    assert_eq!(blocks(&owner.ok_get(&changes).await["changes"]["blocks_added"]), [one("mobile")]);
    sweep().await.unwrap();
    wait_jobs(&srv.state).await;
    assert_eq!(told(&mut events, p), 0, "once");

    // its history too long to read again whole: the map is made again, and the story goes on
    let older = async || {
        run("UPDATE smart_view_maps SET engine = -1, tried = -1 WHERE merge_request_id IS NULL").await;
        run("UPDATE smart_view_history SET engine = -1").await;
    };
    let engines = async || -> (i32, i32, i32) {
        let sql = "SELECT m.engine, m.tried, h.engine FROM smart_view_maps m JOIN smart_view_history h USING (project_id) WHERE m.merge_request_id IS NULL";
        sqlx::query_as(sql).fetch_one(&srv.state.db).await.unwrap()
    };
    let now = engines().await;
    assert!(now.0 > 0 && now == (now.0, now.0, now.0), "{now:?}");
    older().await;
    std::fs::write(&long, "").unwrap();
    sweep().await.unwrap();
    wait_jobs(&srv.state).await;
    assert_eq!(engines().await, now);
    assert_eq!(titles(&owner.ok_get(&format!("{view}/history")).await), ["a shop"]);

    // one whose commit can no longer be read: the older map stays, still compared with no newer
    // one, and is not tried again
    older().await;
    run("UPDATE smart_view_maps SET sha = repeat('a', 40) WHERE merge_request_id IS NULL").await;
    sweep().await.unwrap();
    wait_jobs(&srv.state).await;
    let kept = owner.ok_get(&view).await;
    assert_eq!((blocks(&kept["map"]["blocks"]), &kept["run"]), (vec![one("api")], &Value::Null));
    assert!(owner.ok_get(&changes).await["changes"].is_null());
    assert_eq!(engines().await, (-1, now.0, -1));
    assert!(forgust_db::smart_view::outdated(&srv.state.db, now.0, 5).await.unwrap().is_empty());
}

/// A merge request from the default branch (main into production) tells what it changes to an
/// API all the same, though the default branch's map is of its own head.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_merge_request_from_the_default_branch_tells_what_it_changes_to_an_api(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, p) = org_project(&owner).await;
    let work = srv.work_dir("map-release");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let spec = |paths: Value| {
        let doc = json!({ "openapi": "3.1.0", "info": { "title": "Pets", "version": "1" }, "paths": paths });
        serde_json::to_string_pretty(&doc).unwrap()
    };
    for (path, text) in [
        ("api/Cargo.toml", "[package]\nname = \"api\"\n".to_string()),
        ("api/src/main.rs", "fn main() {}\n".to_string()),
        ("api/openapi.json", spec(json!({ "/pets/{id}": { "get": {}, "delete": {} } }))),
    ] {
        std::fs::create_dir_all(work.join(path).parent().unwrap()).unwrap();
        std::fs::write(work.join(path), text).unwrap();
    }
    must(git(&work, &["add", "."]).await);
    must(git(&work, &["commit", "-q", "-m", "an api"]).await);
    let url = srv.http_url("olivia", "acme/platform/api");
    must(git(&work, &["push", "-q", &url, "main", "main:production"]).await);
    wait_jobs(&srv.state).await;
    owner.ok_put(&format!("/api/v1/projects/{p}/smart_view"), json!({ "enabled": true })).await;
    wait_jobs(&srv.state).await;

    // main stops pets being deleted, is mapped, then goes to production
    std::fs::write(work.join("api/openapi.json"), spec(json!({ "/pets/{id}": { "get": {} } }))).unwrap();
    must(git(&work, &["commit", "-q", "-am", "pets stay"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let body = json!({ "source_branch": "main", "target_branch": "production", "title": "Release" });
    owner.ok_post(&format!("/api/v1/projects/{p}/merge_requests"), body).await;
    wait_jobs(&srv.state).await;
    let changes = owner.ok_get(&format!("/api/v1/projects/{p}/merge_requests/1/blocks")).await["changes"].clone();
    assert_eq!(
        changes["contracts"][0]["removed"],
        json!([{ "kind": "operation", "name": "DELETE /pets/{id}", "schema": null }]),
        "{changes}"
    );
}

/// A merge request that changes an API's description says what it changes to it, against its
/// base: not what the default branch changed since. Merged, the history tells it, while the map's
/// history leaves out the commits that changed no block nor link.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_merge_request_tells_what_it_changes_to_an_api(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let dev = srv.user("dave", false).await;
    let (org, _sub, p) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    let work = srv.work_dir("map-contracts");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    // the paths and the schemas far apart in the file: the branch's change and main's merge
    let spec = |paths: &Value, schemas: &Value| {
        let doc = json!({ "openapi": "3.1.0", "info": { "title": "Pets", "version": "1" }, "paths": paths, "components": { "schemas": schemas } });
        serde_json::to_string_pretty(&doc).unwrap()
    };
    let pets = json!({ "/pets": { "get": {} }, "/pets/{id}": { "get": {}, "delete": {} } });
    let pet = json!({ "Pet": { "type": "object", "properties": { "id": {} } } });
    for (path, text) in [
        ("crates/api/Cargo.toml", "[package]\nname = \"api\"\n".to_string()),
        ("crates/api/src/main.rs", "fn main() {}\n".to_string()),
        ("crates/api/openapi.json", spec(&pets, &pet)),
        (
            "web/package.json",
            "{\"name\": \"web\", \"scripts\": {\"gen\": \"openapi-typescript ../crates/api/openapi.json -o src/api.d.ts\"}}\n".to_string(),
        ),
    ] {
        std::fs::create_dir_all(work.join(path).parent().unwrap()).unwrap();
        std::fs::write(work.join(path), text).unwrap();
    }
    must(git(&work, &["add", "."]).await);
    let olivia = [("GIT_AUTHOR_NAME", "Olivia"), ("GIT_AUTHOR_EMAIL", "olivia@example.com")];
    must(git_env(&work, &["commit", "-q", "-m", "an api and its web app"], &olivia).await);
    let url = srv.http_url("olivia", "acme/platform/api");
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    owner.ok_put(&format!("/api/v1/projects/{p}/smart_view"), json!({ "enabled": true })).await;
    wait_jobs(&srv.state).await;

    // Dave adds owners and stops pets being deleted; then main gets a health schema
    must(git(&work, &["checkout", "-q", "-b", "feature/owners"]).await);
    let mut owned = pets.clone();
    owned["/owners"] = json!({ "get": {} });
    owned["/pets/{id}"] = json!({ "get": {} });
    std::fs::write(work.join("crates/api/openapi.json"), spec(&owned, &pet)).unwrap();
    let dave = [("GIT_AUTHOR_NAME", "Dave"), ("GIT_AUTHOR_EMAIL", "dave@example.com")];
    must(git_env(&work, &["commit", "-q", "-am", "owners, and pets stay"], &dave).await);
    must(git(&work, &["push", "-q", &srv.http_url("dave", "acme/platform/api"), "feature/owners"]).await);
    must(git(&work, &["checkout", "-q", "main"]).await);
    let mut health = pet.clone();
    health["Health"] = json!({ "type": "object", "properties": { "ok": {} } });
    std::fs::write(work.join("crates/api/openapi.json"), spec(&pets, &health)).unwrap();
    must(git_env(&work, &["commit", "-q", "-am", "a health schema"], &olivia).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;

    // its map compares it with where it left main, as its diff does: main's schema is not its
    must(git(&work, &["checkout", "-q", "feature/owners"]).await);
    dev.ok_post(&format!("/api/v1/projects/{p}/merge_requests"), json!({ "source_branch": "feature/owners", "title": "Owners" })).await;
    wait_jobs(&srv.state).await;
    let mr = format!("/api/v1/projects/{p}/merge_requests/1");
    let told = json!([{
        "path": "crates/api/openapi.json", "kind": "openapi", "how": "changed", "readers": ["web"],
        "removed": [{ "kind": "operation", "name": "DELETE /pets/{id}", "schema": null }],
        "added": [{ "kind": "operation", "name": "GET /owners", "schema": null }],
        "more_removed": 0, "more_added": 0,
    }]);
    let blocks = dev.ok_get(&format!("{mr}/blocks")).await;
    let changes = &blocks["changes"];
    assert_eq!(changes["contracts"], told, "{changes}");
    assert_eq!(changes["blocks_added"], json!([]), "its map changes no block");
    // the web app reads the file it takes DELETE /pets/{id} from: Olivia, who wrote it, could
    // review it for them
    let readers = &blocks["readers"];
    let named: Vec<(&str, Vec<&str>)> = readers
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let who = r["suggested_reviewers"].as_array().unwrap().iter().map(|u| u["username"].as_str().unwrap()).collect();
            (r["block"]["id"].as_str().unwrap(), who)
        })
        .collect();
    assert_eq!(named, [("web", vec!["olivia"])], "{readers}");

    // its line in the list says the same, but for who could review it; who approved it comes along
    let lines = format!("/api/v1/projects/{p}/merge_requests_blocks?iids=1,7,x");
    let mut same = blocks.clone();
    same["suggested_reviewers"] = json!([]);
    same["readers"][0]["suggested_reviewers"] = json!([]);
    let line = owner.ok_get(&lines).await;
    assert_eq!(line, json!([{ "iid": 1, "approved_by": [], "blocks": same }]));
    owner.ok_post(&format!("{mr}/approve"), json!({})).await;
    assert_eq!(owner.ok_get(&lines).await[0]["approved_by"], json!(["olivia"]));
    assert_eq!(srv.user("mallory", false).await.get(&lines).await.0, 404);

    // merged: the history tells the same, its commits as one; the map's history shows only what
    // changed a block or a link
    let st = owner.ok_get(&format!("{mr}/merge_status")).await;
    owner.ok_post(&format!("{mr}/merge"), json!({ "method": "merge", "sha": st["head_sha"] })).await;
    wait_jobs(&srv.state).await;
    must(git(&work, &["checkout", "-q", "main"]).await);
    must(git(&work, &["pull", "-q", "--ff-only", &url, "main"]).await);
    forgust_server::services::smart_view::sweep(&srv.state).await.unwrap();
    let blocks = owner.ok_get(&format!("{mr}/blocks")).await;
    assert_eq!(blocks["changes"]["contracts"], told, "{blocks}");
    assert_eq!(blocks["readers"], json!([]), "merged, it names no block that reads it: nothing to ask");
    assert_eq!(owner.ok_get(&lines).await, json!([]), "its line neither");
    let h = owner.ok_get(&format!("/api/v1/projects/{p}/repository/map/history")).await;
    assert_eq!(titles(&h), ["an api and its web app"], "{h}");
    let kept: (i64,) = sqlx::query_as("SELECT count(*) FROM smart_view_chapters").fetch_one(&srv.state.db).await.unwrap();
    assert_eq!(kept.0, 3, "the schema's and the owners' kept, for the merge requests");
}

/// A merge request adding SQL migrations says what they do to the database, net, against its
/// base: a table its first commit creates and its second changes is created; a column dropped
/// comes first; a migration already there it changes is said apart. Merged, the history tells the
/// same, and the map's history leaves it out.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_merge_request_tells_what_it_does_to_a_database(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let dev = srv.user("dave", false).await;
    let (org, _sub, p) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    let work = srv.work_dir("map-migrations");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let write = |path: &str, text: &str| {
        std::fs::create_dir_all(work.join(path).parent().unwrap()).unwrap();
        std::fs::write(work.join(path), text).unwrap();
    };
    let pets = "crates/db/migrations/20260101000000_pets.sql";
    write("crates/db/Cargo.toml", "[package]\nname = \"db\"\n");
    write("crates/db/src/lib.rs", "");
    write(pets, "CREATE TABLE pets (id bigint PRIMARY KEY, tag text);\n");
    must(git(&work, &["add", "."]).await);
    let olivia = [("GIT_AUTHOR_NAME", "Olivia"), ("GIT_AUTHOR_EMAIL", "olivia@example.com")];
    must(git_env(&work, &["commit", "-q", "-m", "a database"], &olivia).await);
    let url = srv.http_url("olivia", "acme/platform/api");
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    owner.ok_put(&format!("/api/v1/projects/{p}/smart_view"), json!({ "enabled": true })).await;
    wait_jobs(&srv.state).await;

    // Dave adds owners, drops the pets' tag and changes the first migration; then names owners;
    // main gets a table of its own meanwhile
    must(git(&work, &["checkout", "-q", "-b", "feature/owners"]).await);
    write("crates/db/migrations/20260102000000_owners.sql", "CREATE TABLE owners (id bigint);\nALTER TABLE pets DROP COLUMN tag;\n");
    write(pets, "CREATE TABLE pets (id bigint PRIMARY KEY, tag text NOT NULL);\n");
    must(git(&work, &["add", "."]).await);
    let dave = [("GIT_AUTHOR_NAME", "Dave"), ("GIT_AUTHOR_EMAIL", "dave@example.com")];
    must(git_env(&work, &["commit", "-q", "-m", "owners"], &dave).await);
    write("crates/db/migrations/20260103000000_owner_name.sql", "ALTER TABLE owners ADD COLUMN name text;\n");
    must(git(&work, &["add", "."]).await);
    must(git_env(&work, &["commit", "-q", "-m", "owners have a name"], &dave).await);
    must(git(&work, &["push", "-q", &srv.http_url("dave", "acme/platform/api"), "feature/owners"]).await);
    must(git(&work, &["checkout", "-q", "main"]).await);
    write("crates/db/migrations/20260102500000_health.sql", "CREATE TABLE health (ok boolean);\n");
    must(git(&work, &["add", "."]).await);
    must(git_env(&work, &["commit", "-q", "-m", "a health table"], &olivia).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;

    // its map compares it with where it left main: main's table is not its
    must(git(&work, &["checkout", "-q", "feature/owners"]).await);
    dev.ok_post(&format!("/api/v1/projects/{p}/merge_requests"), json!({ "source_branch": "feature/owners", "title": "Owners" })).await;
    wait_jobs(&srv.state).await;
    let mr = format!("/api/v1/projects/{p}/merge_requests/1");
    let told = json!([{
        "path": "crates/db/migrations", "how": "changed", "readers": ["db"],
        "done": [
            { "what": "create_table", "name": "owners", "column": null, "to": null, "takes_away": false },
            { "what": "drop_column", "name": "pets", "column": "tag", "to": null, "takes_away": true },
        ],
        "more": 0, "unread": 0,
        "added": ["crates/db/migrations/20260102000000_owners.sql", "crates/db/migrations/20260103000000_owner_name.sql"],
        "edited": [pets], "removed": [], "more_edited": 0, "more_removed": 0,
    }]);
    let changes = dev.ok_get(&format!("{mr}/blocks")).await["changes"].clone();
    assert_eq!(changes["migrations"], told, "{changes}");
    assert_eq!(changes["contracts"], json!([]));

    // merged: its merge's chapter tells the same; the map's history, only what changed a block
    let st = owner.ok_get(&format!("{mr}/merge_status")).await;
    owner.ok_post(&format!("{mr}/merge"), json!({ "method": "merge", "sha": st["head_sha"] })).await;
    wait_jobs(&srv.state).await;
    must(git(&work, &["checkout", "-q", "main"]).await);
    must(git(&work, &["pull", "-q", "--ff-only", &url, "main"]).await);
    forgust_server::services::smart_view::sweep(&srv.state).await.unwrap();
    let changes = owner.ok_get(&format!("{mr}/blocks")).await["changes"].clone();
    assert_eq!(changes["migrations"], told, "{changes}");
    let h = owner.ok_get(&format!("/api/v1/projects/{p}/repository/map/history")).await;
    assert_eq!(titles(&h), ["a database"], "{h}");
}

/// What the CI says of each block, by the files the reports name: the coverage a pipeline's
/// reports give its files (of the map's commit, else of its branch's newest pipeline with some; a
/// line two jobs report counts once), and, for Developers and above, the default branch's open
/// findings in them.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn each_block_has_its_coverage_and_its_findings(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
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
            ".forgust/workflows/ci.yml",
            "on: push\ndefaults: { image: alpine }\njobs:\n  test:\n    steps: [{ run: make test }]\n    artifacts:\n      reports: { coverage: coverage.xml, sast: sast.json, container-scanning: image.sarif }\n  \
             slow-test:\n    steps: [{ run: make slow-test }]\n    artifacts: { reports: { coverage: coverage.xml } }\n",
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
        json!({ "commit": "", "pipelines": [], "coverage": null, "tests": null, "findings": null }),
        "no map: nothing to tell"
    );

    // the tests: api's file, core's two, and a script in no block; the scan: two findings in api,
    // one in the script; the slow tests: two lines of api's file the first job reported too, one of
    // them run
    let mut runner = project_runner_of(&srv, &owner, p, &[], true).await;
    let job = runner.next().await;
    assert_eq!(job.job.name, "test");
    let coverage = r#"<?xml version="1.0" ?><coverage><sources><source>/workspace</source></sources><packages><package name="."><classes>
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
    let (sast, trivy) = (serde_json::to_vec(&sast).unwrap(), serde_json::to_vec(&trivy).unwrap());
    let reports: [(&str, &[u8]); 3] = [("coverage_report", coverage.as_bytes()), ("sast", &sast), ("container_scanning", &trivy)];
    job.complete(&srv, &reports, Outcome::Success).await;
    let slow = runner.next().await;
    assert_eq!(slow.job.name, "slow-test");
    let more = r#"<?xml version="1.0" ?><coverage><sources><source>/workspace</source></sources><packages><package name="."><classes>
<class name="main" filename="crates/api/src/main.rs"><lines><line number="2" hits="5"/><line number="4" hits="0"/></lines></class>
</classes></package></packages></coverage>"#;
    slow.complete(&srv, &[("coverage_report", more.as_bytes())], Outcome::Success).await;

    // then the Smart View maps the commit
    owner.ok_put(&format!("/api/v1/projects/{p}/smart_view"), json!({ "enabled": true })).await;
    wait_jobs(&srv.state).await;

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
    // its list says the block of each: the script's is in none, the image's neither
    let list = dev.ok_get(&format!("/api/v1/projects/{p}/security/findings")).await;
    assert_eq!(list["findings"].as_array().unwrap().len(), 4);
    let of: Vec<(&Value, &Value)> = list["blocks"].as_array().unwrap().iter().map(|b| (&b["block"]["id"], &b["findings"])).collect();
    assert_eq!(of, [(&json!("api"), &json!([id, api[0]["first"][1]["id"]]))], "{list}");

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
    let second = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let later = dev.ok_get(&base).await;
    assert_eq!(later["commit"], second.as_str());
    assert_eq!(later["coverage"], ci["coverage"], "{later}");

    // then a job of its pipeline reports on core's changed file alone (as when only the tests of
    // what changed run): core is read from that pipeline, its file only; api keeps the first's
    let job = runner.next().await;
    let iid: i64 = job.get("CI_PIPELINE_IID").unwrap().parse().unwrap();
    assert_ne!(iid, 1);
    let core = r#"<?xml version="1.0" ?><coverage><sources><source>/workspace</source></sources><packages><package name="."><classes>
<class name="lib" filename="crates/core/src/lib.rs"><lines><line number="1" hits="1"/><line number="2" hits="0"/></lines></class>
</classes></package></packages></coverage>"#;
    job.complete(&srv, &[("coverage_report", core.as_bytes())], Outcome::Success).await;
    let now = dev.ok_get(&base).await;
    assert_eq!(
        now["coverage"]["blocks"],
        json!([first("api", 1, 4, 3), { "block": "core", "pipeline_iid": iid, "commit": second, "files": 1, "lines": 2, "covered": 1 }]),
        "{now}"
    );
    assert_eq!(now["coverage"]["elsewhere"], ci["coverage"]["elsewhere"], "the script, from the first pipeline still");

    // that pipeline still runs its other job; then a commit without a pipeline of its own (its
    // workflow gone) is mapped, and the next one runs its tests unmapped: the map's
    // coverage is from a pipeline before it that went through, never from a later commit's
    let running = runner.next().await;
    assert_eq!((running.get("CI_PIPELINE_IID"), running.job.name.as_str()), (Some(iid.to_string()), "slow-test"));
    let workflow = work.join(".forgust/workflows/ci.yml");
    std::fs::rename(&workflow, work.join("ci.off")).unwrap();
    must(git(&work, &["add", "-A"]).await);
    must(git(&work, &["commit", "-q", "-m", "no ci"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let third = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    std::fs::create_dir_all(workflow.parent().unwrap()).unwrap();
    std::fs::rename(work.join("ci.off"), &workflow).unwrap();
    // the Smart View off on the instance meanwhile: that commit is not mapped
    let admin = srv.user("root", true).await;
    let instance = |enabled: bool| json!({ "enabled": enabled, "timeout_secs": 600, "memory_mb": 2048 });
    admin.ok_put("/api/v1/admin/smart_view", instance(false)).await;
    must(git(&work, &["add", "-A"]).await);
    must(git(&work, &["commit", "-q", "-m", "ci again"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let job = runner.next().await;
    assert_ne!(job.get("CI_PIPELINE_IID"), running.get("CI_PIPELINE_IID"), "a job of the last commit's pipeline");
    let all = r#"<?xml version="1.0" ?><coverage><sources><source>/workspace</source></sources><packages><package name="."><classes>
<class name="main" filename="crates/api/src/main.rs"><lines><line number="1" hits="1"/><line number="2" hits="1"/><line number="3" hits="1"/><line number="4" hits="1"/></lines></class>
</classes></package></packages></coverage>"#;
    job.complete(&srv, &[("coverage_report", all.as_bytes())], Outcome::Success).await;
    admin.ok_put("/api/v1/admin/smart_view", instance(true)).await;
    let unpiped = dev.ok_get(&base).await;
    assert_eq!(unpiped["commit"], third.as_str());
    assert_eq!(unpiped["coverage"], ci["coverage"], "the first pipeline's, the second running still: {unpiped}");

    // who cannot read the code sees none of it
    let other = srv.user("mallory", false).await;
    assert_eq!(other.get(&base).await.0, 404);
}

/// Each block's jobs as they last ran: every workflow has its own pipeline, and a job runs only
/// when its paths change. By their workflow's file and their key, whatever they are called: two
/// workflows have a `test`, one of them a matrix with a `name:`.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn each_block_has_its_jobs_last_run(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, p) = org_project(&owner).await;
    let work = srv.work_dir("block-jobs");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let ci = |toolchains: &str| {
        format!(
            "name: Everything\non: push\ndefaults: {{ image: alpine }}\njobs:\n  \
             test:\n    name: Tests on ${{{{ matrix.toolchain }}}}\n    matrix: {{ toolchain: [{toolchains}] }}\n    paths: [\"crates/core/**\"]\n    steps: [{{ run: cargo test }}]\n  \
             web:\n    paths: [\"web/**\"]\n    steps: [{{ run: npm test }}]\n"
        )
    };
    let api = "on:\n  push: { paths: [\"crates/api/**\"] }\ndefaults: { image: alpine }\njobs:\n  test:\n    steps: [{ run: cargo test -p api }]\n";
    let write = |path: &str, text: &str| {
        std::fs::create_dir_all(work.join(path).parent().unwrap()).unwrap();
        std::fs::write(work.join(path), text).unwrap();
    };
    write("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n");
    write("crates/api/Cargo.toml", "[package]\nname = \"api\"\n");
    write("crates/api/src/main.rs", "fn main() {}\n");
    write("crates/core/Cargo.toml", "[package]\nname = \"core\"\n");
    write("crates/core/src/lib.rs", "\n");
    write("web/package.json", "{\"name\": \"web\"}\n");
    write(".forgust/workflows/ci.yml", &ci("stable, beta"));
    write(".forgust/workflows/api.yml", api);
    // another forge's, which runs no job here
    write(".github/workflows/site.yml", "on:\n  push:\n    paths: [\"web/**\"]\njobs:\n  deploy:\n    runs-on: ubuntu-latest\n");
    // a job named as its pipeline names it
    write("assay.toml", "[blocks.web]\njobs = [\"Tests on beta\"]\n");
    must(git(&work, &["add", "."]).await);
    must(git(&work, &["commit", "-q", "-m", "first"]).await);
    let url = srv.http_url("olivia", "acme/platform/api");
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let first = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();

    owner.ok_put(&format!("/api/v1/projects/{p}/smart_view"), json!({ "enabled": true })).await;
    wait_jobs(&srv.state).await;

    let map = owner.ok_get(&format!("/api/v1/projects/{p}/repository/map")).await;
    let jobs_of = |id: &str| map["map"]["blocks"].as_array().unwrap().iter().find(|b| b["id"] == id).unwrap()["jobs"].clone();
    assert_eq!(jobs_of("api"), json!(["api/test"]), "{map}");
    assert_eq!(jobs_of("core"), json!(["ci/test"]));
    assert_eq!(jobs_of("web"), json!(["ci/web", "site/deploy", "Tests on beta"]));

    // (workflow, commit, pipeline's status, [(block's name of the job, its name, status)])
    let base = format!("/api/v1/projects/{p}/repository/map/ci");
    type Run = (String, String, String, Vec<(String, String, String)>);
    let runs = |ci: &Value| -> Vec<Run> {
        let text = |v: &Value| v.as_str().unwrap().to_string();
        let job = |j: &Value| (text(&j["job"]), text(&j["name"]), text(&j["status"]));
        ci["pipelines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                let mut jobs: Vec<_> = p["jobs"].as_array().unwrap().iter().map(job).collect();
                jobs.sort();
                (text(&p["workflow"]), text(&p["commit"]), text(&p["status"]), jobs)
            })
            .collect()
    };
    let run = |workflow: &str, commit: &str, status: &str, jobs: &[(&str, &str, &str)]| -> Run {
        let jobs = jobs.iter().map(|(j, n, s)| (j.to_string(), n.to_string(), s.to_string())).collect();
        (workflow.to_string(), commit.to_string(), status.to_string(), jobs)
    };
    let sorted = |mut r: Vec<Run>| {
        r.sort();
        r
    };
    // they wait for a runner
    let waiting = owner.ok_get(&base).await;
    assert_eq!(waiting["pipelines"].as_array().unwrap().len(), 2, "{waiting}");
    assert!(runs(&waiting).iter().flat_map(|r| &r.3).all(|j| j.2 == "pending"), "{waiting}");

    // the first push runs them all; the matrix's beta fails
    let mut runner = project_runner_of(&srv, &owner, p, &[], true).await;
    for _ in 0..4 {
        let job = runner.next().await;
        let ok = job.job.name != "Tests on beta";
        job.complete(&srv, &[], if ok { Outcome::Success } else { Outcome::Failed }).await;
    }
    let ci_first = [
        ("Tests on beta", "Tests on beta", "failed"),
        ("ci/test", "Tests on beta", "failed"),
        ("ci/test", "Tests on stable", "success"),
        ("ci/web", "web", "success"),
    ];
    let now = owner.ok_get(&base).await;
    assert_eq!(now["commit"], first.as_str());
    assert_eq!(
        sorted(runs(&now)),
        [run("Everything", &first, "failed", &ci_first), run("api", &first, "success", &[("api/test", "test", "success")])],
        "site/deploy never ran: {now}"
    );
    assert!(now["pipelines"][0]["jobs"][0]["duration"].is_number(), "{now}");

    // a commit that changes the web alone runs its job alone: the others keep their last run
    write("web/index.html", "<p>\n");
    must(git(&work, &["add", "."]).await);
    must(git(&work, &["commit", "-q", "-m", "web"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let job = runner.next().await;
    assert_eq!(job.job.name, "web");
    let second = job.get("CI_COMMIT_SHA").unwrap();
    job.complete(&srv, &[], Outcome::Failed).await;
    let now = owner.ok_get(&base).await;
    assert_eq!(now["commit"], second.as_str());
    let newest = runs(&now).remove(0);
    assert_eq!(newest, run("Everything", &second, "failed", &[("ci/web", "web", "failed")]), "the newest first: {now}");
    assert_eq!(
        sorted(runs(&now).split_off(1)),
        [run("Everything", &first, "failed", &ci_first[..3]), run("api", &first, "success", &[("api/test", "test", "success")])],
        "{now}"
    );

    // the matrix loses a value: its job is no longer there, though an earlier pipeline ran it
    write(".forgust/workflows/ci.yml", &ci("stable"));
    write("crates/core/src/lib.rs", "pub fn run() {}\n");
    must(git(&work, &["add", "."]).await);
    must(git(&work, &["commit", "-q", "-m", "core"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let job = runner.next().await;
    assert_eq!(job.job.name, "Tests on stable");
    let third = job.get("CI_COMMIT_SHA").unwrap();
    job.complete(&srv, &[], Outcome::Success).await;
    let now = owner.ok_get(&base).await;
    assert_eq!(
        sorted(runs(&now)),
        sorted(vec![
            run("Everything", &third, "success", &[("ci/test", "Tests on stable", "success")]),
            run("Everything", &second, "failed", &[("ci/web", "web", "failed")]),
            run("api", &first, "success", &[("api/test", "test", "success")]),
        ]),
        "{now}"
    );

    let api_first = run("api", &first, "success", &[("api/test", "test", "success")]);

    // a job that did not run on the commit (canceled, as one whose `needs` failed is skipped)
    // is as it last went through: the matrix's beta, and the web
    let both = ci("stable, beta");
    let files =
        [(".forgust/workflows/ci.yml", both.as_str()), ("crates/core/src/lib.rs", "pub fn run() { }\n"), ("web/index.html", "<p>4\n")];
    push_files(&srv, &work, "olivia", "acme/platform/api", "main", &files, "core and web").await;
    let fourth = must(git(&work, &["rev-parse", "HEAD"]).await);
    cancel(&srv, &owner, p, &fourth, "main", &["Tests on beta", "web"]).await;
    let job = runner.next().await;
    assert_eq!(job.job.name, "Tests on stable");
    job.complete(&srv, &[], Outcome::Success).await;
    let now = owner.ok_get(&base).await;
    assert_eq!(now["commit"], fourth.as_str());
    let fourth_run = runs(&now).remove(0);
    assert_eq!(fourth_run.3, [("ci/test".to_string(), "Tests on stable".to_string(), "success".to_string())], "{now}");
    assert_eq!(
        sorted(runs(&now)),
        sorted(vec![
            fourth_run.clone(),
            run("Everything", &second, "failed", &[("ci/web", "web", "failed")]),
            run("Everything", &first, "failed", &ci_first[..2]),
            api_first.clone(),
        ]),
        "{now}"
    );

    // and in a pipeline before the commit's: the matrix's beta canceled there is as it last went through
    push_files(&srv, &work, "olivia", "acme/platform/api", "main", &[("web/index.html", "<p>5\n")], "web").await;
    let fifth = must(git(&work, &["rev-parse", "HEAD"]).await);
    let job = runner.next().await;
    assert_eq!(job.job.name, "web");
    job.complete(&srv, &[], Outcome::Success).await;
    let now = owner.ok_get(&base).await;
    assert_eq!(now["commit"], fifth.as_str());
    assert_eq!(
        sorted(runs(&now)),
        sorted(vec![
            run("Everything", &fifth, "success", &[("ci/web", "web", "success")]),
            fourth_run,
            run("Everything", &first, "failed", &ci_first[..2]),
            api_first.clone(),
        ]),
        "{now}"
    );

    // a commit that ran on another branch first, then lands after its parent: the branch's
    // pipeline of the parent, though newer than the other branch's, is before it
    commit_file(&work, "crates/api/src/lib.rs", "pub fn serve() {}\n", "api").await;
    let parent = must(git(&work, &["rev-parse", "HEAD"]).await);
    push_files(&srv, &work, "olivia", "acme/platform/api", "feature", &[("web/index.html", "<p>6\n")], "web on api").await;
    let landed = must(git(&work, &["rev-parse", "HEAD"]).await);
    cancel(&srv, &owner, p, &landed, "feature", &[]).await;
    must(git(&work, &["checkout", "-q", "--detach", &parent]).await);
    must(git(&work, &["push", "-q", &url, "HEAD:refs/heads/main"]).await);
    wait_jobs(&srv.state).await;
    let job = runner.next().await;
    assert_eq!((job.job.name.as_str(), job.get("CI_COMMIT_SHA").unwrap()), ("test", parent.clone()));
    job.complete(&srv, &[], Outcome::Failed).await;
    must(git(&work, &["checkout", "-q", "main"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let job = runner.next().await;
    assert_eq!((job.job.name.as_str(), job.get("CI_COMMIT_SHA").unwrap()), ("web", landed.clone()));
    job.complete(&srv, &[], Outcome::Success).await;
    let now = owner.ok_get(&base).await;
    assert_eq!(now["commit"], landed.as_str());
    let api = runs(&now).into_iter().find(|r| r.0 == "api");
    assert_eq!(api, Some(run("api", &parent, "failed", &[("api/test", "test", "failed")])), "{now}");
}

/// The default branch's map comes with its main parts: a package.json that only says how the
/// files beside it are read is its package's, and a published package needs not what it only
/// develops with, both read from the repository at the commit mapped.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_main_parts_come_with_the_default_branchs_map(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, p) = org_project(&owner).await;
    let work = srv.work_dir("parts");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let files = [
        ("web/package.json", r#"{"name": "@acme/web", "dependencies": {"@acme/ui": "*"}}"#),
        ("web/src/app.ts", "export {}\n"),
        ("web/src/cart.ts", "export {}\n"),
        ("web/src/pay.ts", "export {}\n"),
        ("web/src/list.ts", "export {}\n"),
        ("web/src/esm/package.json", r#"{"type": "module"}"#),
        ("web/src/esm/load.js", "export {}\n"),
        ("web/Dockerfile", "FROM node:22\nCOPY . .\n"),
        ("ui/package.json", r#"{"name": "@acme/ui", "files": ["dist"], "devDependencies": {"@acme/kit": "*"}}"#),
        ("ui/src/button.ts", "export {}\n"),
        ("ui/src/input.ts", "export {}\n"),
        ("kit/package.json", r#"{"name": "@acme/kit"}"#),
        ("kit/src/check.ts", "export {}\n"),
        ("compose.yaml", "services:\n  web:\n    build: ./web\n    depends_on: [db]\n  db:\n    image: postgres:16\n"),
    ];
    push_files(&srv, &work, "olivia", "acme/platform/api", "main", &files, "first").await;
    let base = format!("/api/v1/projects/{p}");
    owner.ok_put(&format!("{base}/smart_view"), json!({ "enabled": true })).await;
    wait_jobs(&srv.state).await;

    let map = owner.ok_get(&format!("{base}/repository/map")).await["map"].clone();
    let id = |name: &str| map["blocks"].as_array().unwrap().iter().find(|b| b["name"] == name).map(|b| b["id"].clone()).unwrap();
    let parts = &map["parts"];
    assert_eq!(parts["says"], "biggest", "{parts}");
    let shown: Vec<&Value> = parts["parts"].as_array().unwrap().iter().map(|p| &p["id"]).collect();
    assert_eq!(shown, [&id("@acme/web"), &id("@acme/ui"), &id("@acme/kit")]);
    // the web app stands for its manifest of ES modules, its image and its service
    let web: Vec<&str> = parts["parts"][0]["blocks"].as_array().unwrap().iter().map(|b| b.as_str().unwrap()).collect();
    assert_eq!(web.len(), 4, "{web:?}");
    assert_eq!(parts["parts"][0]["language"], "TypeScript");
    // the web app needs the kit of components; the kit, published, only develops with the other
    assert_eq!(parts["needs"], json!([{ "from": id("@acme/web"), "to": id("@acme/ui"), "kind": "uses", "via": "web/package.json" }]));
    assert_eq!(
        parts["runs_with"].as_array().unwrap().iter().map(|r| (&r["name"], &r["what"])).collect::<Vec<_>>(),
        [(&json!("PostgreSQL"), &json!("Database"))]
    );
    assert_eq!((&parts["smaller"], &parts["not_counted"], &parts["deployed_with"]), (&json!(0), &json!(true), &json!([])));

    // the same alone, with the blocks they name and none else: the Overview's
    let alone = owner.ok_get(&format!("{base}/repository/map/parts")).await;
    assert_eq!(alone["parts"], *parts);
    let named: Vec<&Value> = alone["blocks"].as_array().unwrap().iter().map(|b| &b["id"]).collect();
    let db = &parts["runs_with"][0]["id"];
    assert_eq!(named.len(), 4, "{named:?}");
    for want in [&id("@acme/web"), &id("@acme/ui"), &id("@acme/kit"), db] {
        assert!(named.contains(&want), "{want} in {named:?}");
    }
    // nothing while the Smart View is off
    owner.ok_put(&format!("{base}/smart_view"), json!({ "enabled": false })).await;
    assert_eq!(owner.ok_get(&format!("{base}/repository/map/parts")).await, json!({ "parts": null, "blocks": [] }));
}

/// The commits page read for one block: the commits that change its files, not those of the blocks
/// inside it.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_branch_is_read_for_a_block(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, p) = org_project(&owner).await;
    let work = srv.work_dir("graph");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let push = async |files: &[(&str, &str)], msg: &str| push_files(&srv, &work, "olivia", "acme/platform/api", "main", files, msg).await;
    let first = [
        ("web/package.json", "{\"name\": \"web\"}"),
        ("web/index.js", "0"),
        ("web/api/Cargo.toml", "[package]\nname = \"api\"\n"),
        ("web/api/src/main.rs", "fn main() {}\n"),
    ];
    push(&first, "first").await;
    let graph = format!("/api/v1/projects/{p}/repository/graph");
    let nothing = json!({ "all": [], "changed": [], "map_changes": [] });
    let start = must(git(&work, &["rev-parse", "HEAD"]).await);
    assert_eq!(owner.ok_get(&format!("{graph}/blocks?commits={start}")).await, nothing, "the Smart View is off");
    owner.ok_put(&format!("/api/v1/projects/{p}/smart_view"), json!({ "enabled": true })).await;
    owner.ok_post(&format!("/api/v1/projects/{p}/releases"), json!({ "tag_name": "v1", "ref": "main", "name": "v1" })).await;
    push(&[("web/index.js", "1")], "feat!: a page").await;
    push(&[("web/api/src/main.rs", "fn main() { }\n")], "the api").await;
    push(&[("web/index.js", "2"), ("web/a.js", ""), ("web/api/build.rs", "")], "both").await;
    push(&[("README.md", "x")], "words").await;

    let map = owner.ok_get(&format!("/api/v1/projects/{p}/repository/map")).await["map"].clone();
    let id = |name: &str| map["blocks"].as_array().unwrap().iter().find(|b| b["name"] == name).unwrap()["id"].as_str().unwrap().to_string();
    let (web, api) = (id("web"), id("api"));
    let read = async |query: &str| {
        let g = owner.ok_get(&format!("{graph}?{query}")).await;
        let subjects: Vec<String> = g["commits"].as_array().unwrap().iter().map(|c| c["subject"].as_str().unwrap().into()).collect();
        (subjects, g["ahead"].clone())
    };
    let (commits, ahead) = read(&format!("block={web}")).await;
    assert_eq!(commits, ["both", "feat!: a page", "first"]);
    assert_eq!((&ahead["commits"], &ahead["in_block"], &ahead["breaking"]), (&json!(4), &json!(2), &json!(1)));
    let (commits, ahead) = read(&format!("block={api}")).await;
    assert_eq!((commits.join(", "), &ahead["in_block"]), ("both, the api, first".to_string(), &json!(2)));
    assert_eq!(read(&format!("block={api}&q=both")).await.0, ["both"]);
    assert_eq!(read(&format!("block={api}&q=page")).await.0, [""; 0]);
    let sha = must(git(&work, &["rev-parse", "HEAD~3"]).await);
    assert_eq!(read(&format!("block={web}&q={}", &sha[..9])).await.0, ["feat!: a page"]);
    assert_eq!(read(&format!("block={api}&q={}", &sha[..9])).await.0, [""; 0]);
    // the branch has it, whatever the block
    let named = async |block: &str| owner.ok_get(&format!("{graph}?block={block}&q={}", &sha[..9])).await["named"].clone();
    assert_eq!((named(&web).await, named(&api).await), (json!("here"), json!("outside")));
    assert_eq!(owner.get(&format!("{graph}?block=nowhere")).await.0, 404);

    // what each commit changes, and the blocks to choose from
    let ids: Vec<Value> = owner.ok_get(&graph).await["commits"].as_array().unwrap().iter().map(|c| c["id"].clone()).collect();
    let asked: Vec<&str> = ids.iter().map(|i| i.as_str().unwrap()).collect();
    let blocks = owner.ok_get(&format!("{graph}/blocks?commits={}", asked.join(","))).await;
    let choice = |b: &str, name: &str, kind: &str| json!({ "id": b, "name": name, "kind": kind, "language": null });
    assert_eq!(blocks["all"], json!([choice(&api, "api", "rust"), choice(&web, "web", "node")]));
    let of = |block: &str| {
        let b = blocks["changed"].as_array().unwrap().iter().find(|b| b["block"]["id"] == block).unwrap();
        b["commits"].as_array().unwrap().iter().map(|c| (c["sha"].clone(), c["files"].as_i64().unwrap())).collect::<Vec<_>>()
    };
    let at = |i: usize| ids[i].clone();
    assert_eq!(of(&web), [(at(1), 2), (at(3), 1), (at(4), 2)]);
    assert_eq!(of(&api), [(at(1), 1), (at(2), 1), (at(4), 2)]);
    // the first one brought them; the others changed what is in them, not the map
    let on_map: Vec<_> = blocks["map_changes"].as_array().unwrap().iter().map(|c| (&c["commit"], &c["names"])).collect();
    assert_eq!(on_map, [(&at(4), &json!({ &api: "api", &web: "web" }))]);

    // of two merge requests, one commit alone changes the block: the rebased one has its other on the branch
    // all the same, only the squashed one is several in one
    let mrs = format!("/api/v1/projects/{p}/merge_requests");
    for (name, method) in [("rebased", "rebase"), ("squashed", "squash")] {
        must(git(&work, &["checkout", "-q", "-b", name]).await);
        for file in ["web/a.js", "web/api/build.rs"] {
            push_files(&srv, &work, "olivia", "acme/platform/api", name, &[(file, name)], &format!("{name}: {file}")).await;
        }
        let head = must(git(&work, &["rev-parse", "HEAD"]).await);
        let mr = owner.ok_post(&mrs, json!({ "source_branch": name, "title": name })).await;
        must(git(&work, &["checkout", "-q", "main"]).await);
        push(&[("README.md", name)], "words").await;
        owner.ok_post(&format!("{mrs}/{}/merge", mr["iid"]), json!({ "method": method, "sha": head })).await;
        wait_jobs(&srv.state).await;
        must(git(&work, &["pull", "-q", "--ff-only", &srv.http_url("olivia", "acme/platform/api"), "main"]).await);
    }
    let of_api = owner.ok_get(&format!("{graph}?block={api}")).await;
    assert_eq!(
        (&of_api["commits"][0]["subject"], &of_api["commits"][1]["subject"]),
        (&json!("squashed"), &json!("rebased: web/api/build.rs"))
    );
    let its: Vec<_> = of_api["merge_requests"].as_array().unwrap().iter().map(|m| (&m["title"], &m["commits_count"])).collect();
    assert_eq!(its, [(&json!("squashed"), &json!(2)), (&json!("rebased"), &json!(null))]);
}

/// The parts that are broken now, with who to ask: by the tests that fail in their files, or by a
/// job of their own, at its last run on the branch. Told on the Smart View's page, on the pipeline
/// while nothing ran after it, and at the top of the work of who knows the part.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_parts_that_are_broken_are_told_with_who_to_ask(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let frank = srv.user("frank", false).await;
    let (org, _sub, p) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "frank", "access_level": "developer" })).await;
    let work = srv.work_dir("broken");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let files = [
        ("CODEOWNERS", "/worker/ @nobody @frank\n"),
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
        ("crates/api/Cargo.toml", "[package]\nname = \"api\"\n"),
        ("crates/api/src/main.rs", "fn main() {}\n"),
        ("crates/core/Cargo.toml", "[package]\nname = \"core\"\n"),
        ("crates/core/src/lib.rs", "pub fn run() {}\n"),
        ("worker/go.mod", "module gitlab.com/acme/worker\n\ngo 1.23\n"),
        ("worker/orders/retry.go", "package orders\n"),
        ("worker/orders/retry_test.go", "package orders\n"),
        (
            ".forgust/workflows/ci.yml",
            "on: { push: { branches: [main, release] }, merge_request: {} }\ndefaults: { image: alpine }\njobs:\n  \
             crates:\n    paths: [\"crates/**\"]\n    steps: [{ run: cargo test }]\n  \
             core:\n    paths: [\"crates/core/**\"]\n    steps: [{ run: cargo test -p core }]\n  \
             worker:\n    paths: [\"worker/**\"]\n    steps: [{ run: gotestsum }]\n    artifacts: { when: always, reports: { junit: worker/report.xml } }\n",
        ),
    ];
    let path = "acme/platform/api";
    push_files(&srv, &work, "olivia", path, "main", &files, "first").await;
    let base = format!("/api/v1/projects/{p}");
    let broken = format!("{base}/repository/map/broken");
    let none = json!({ "blocks": [], "more": 0 });
    assert_eq!(owner.ok_get(&broken).await, none, "the Smart View is off");
    owner.ok_put(&format!("{base}/smart_view"), json!({ "enabled": true })).await;
    wait_jobs(&srv.state).await;
    assert_eq!(owner.ok_get(&broken).await, none, "nothing has run");

    // a job of both crates fails, and tells of neither; the core's own does; the worker's by its test
    let report = br#"<testsuites><testsuite name="gitlab.com/acme/worker/orders" tests="2" failures="1">
<testcase classname="gitlab.com/acme/worker/orders" name="TestRetry"/>
<testcase classname="gitlab.com/acme/worker/orders" name="TestRetryBackoff"><failure message="Failed">backoff 2s, want 4s</failure></testcase></testsuite></testsuites>"#;
    let mut runner = project_runner_of(&srv, &owner, p, &[], true).await;
    for _ in 0..3 {
        let job = runner.next().await;
        let reports: &[(&str, &[u8])] = if job.job.name == "worker" { &[("junit", report)] } else { &[] };
        job.complete(&srv, reports, Outcome::Failed).await;
    }
    wait_jobs(&srv.state).await;
    // (block, job, pipeline, tests failing, the first of them, who to ask)
    let told = |v: &Value| -> Vec<Value> {
        let one = |b: &Value| json!([b["block"]["id"], b["job"], b["pipeline_iid"], b["tests"], b["first"], b["ask"]["username"]]);
        let mut all: Vec<Value> = v["blocks"].as_array().unwrap_or_else(|| panic!("{v}")).iter().map(one).collect();
        all.sort_by_key(Value::to_string);
        all
    };
    let core = json!(["core", "core", 1, 0, [], null]);
    let worker = json!(["worker", "worker", 1, 1, ["TestRetryBackoff"], "frank"]);
    let now = owner.ok_get(&broken).await;
    assert_eq!(told(&now), [core.clone(), worker.clone()], "Ada, who wrote it, has no account: {now}");
    assert!(now["blocks"][0]["at"].is_string() && now["blocks"][0]["job_id"].is_number(), "{now}");
    let of_pipeline = |iid: i64| format!("{base}/pipelines/{iid}/broken_blocks");
    assert_eq!(owner.ok_get(&of_pipeline(1)).await, now);
    // who knows the part is not told to ask anyone, and finds it on their own page
    let franks = frank.ok_get(&broken).await;
    assert_eq!(told(&franks)[1], json!(["worker", "worker", 1, 1, ["TestRetryBackoff"], null]), "{franks}");
    let mine = frank.ok_get("/api/v1/user/broken_blocks").await;
    assert_eq!(mine.as_array().unwrap().len(), 1, "{mine}");
    assert_eq!((&mine[0]["project_path"], &mine[0]["broken"]["block"]["id"]), (&json!(path), &json!("worker")));
    assert_eq!(owner.ok_get("/api/v1/user/broken_blocks").await, json!([]), "named for none, and wrote none");

    // the page of its folder says the same of it; one that holds several parts, nothing
    let folder = |path: &str| format!("{base}/repository/map/folder?path={path}");
    let at = owner.ok_get(&folder("worker/orders")).await;
    let same = now["blocks"].as_array().unwrap().iter().find(|b| b["block"]["id"] == "worker").unwrap();
    assert_eq!((&at["block"], &at["broken"]), (&same["block"], same));
    assert!(owner.ok_get(&folder("crates")).await["block"].is_null());

    // a merge request's pipeline tells by itself; the branch is as it was
    must(git(&work, &["checkout", "-q", "-b", "core"]).await);
    push_files(&srv, &work, "olivia", path, "core", &[("crates/core/src/lib.rs", "pub fn run() { }\n")], "core").await;
    owner.ok_post(&format!("{base}/merge_requests"), json!({ "source_branch": "core", "title": "Core" })).await;
    wait_jobs(&srv.state).await;
    for _ in 0..2 {
        let job = runner.next().await;
        let outcome = if job.job.name == "core" { Outcome::Failed } else { Outcome::Success };
        job.complete(&srv, &[], outcome).await;
    }
    assert_eq!(told(&owner.ok_get(&of_pipeline(2)).await), [json!(["core", "core", 2, 0, [], null])]);
    assert_eq!(told(&owner.ok_get(&broken).await), [core.clone(), worker]);

    // the worker fixed: its job passes, and nothing says it broken any more, its old pipeline included
    must(git(&work, &["checkout", "-q", "main"]).await);
    push_files(&srv, &work, "olivia", path, "main", &[("worker/orders/retry.go", "package orders // fixed\n")], "fixed").await;
    let job = runner.next().await;
    assert_eq!(job.job.name, "worker");
    job.complete(&srv, &[], Outcome::Success).await;
    let left = [core];
    assert_eq!(told(&owner.ok_get(&broken).await), left);
    assert_eq!(told(&owner.ok_get(&of_pipeline(1)).await), left, "the core has not run since");
    assert_eq!(owner.ok_get(&of_pipeline(3)).await, none);
    assert_eq!(frank.ok_get("/api/v1/user/broken_blocks").await, json!([]));

    // another branch fails at the same commit: the worker is as the default one's own pipeline says,
    // the core, which did not run there, as the other's does
    must(git(&work, &["push", "-q", &srv.http_url("olivia", path), "main:refs/heads/release"]).await);
    wait_jobs(&srv.state).await;
    for _ in 0..3 {
        let job = runner.next().await;
        let reports: &[(&str, &[u8])] = if job.job.name == "worker" { &[("junit", report)] } else { &[] };
        job.complete(&srv, reports, Outcome::Failed).await;
    }
    wait_jobs(&srv.state).await;
    assert_eq!(told(&owner.ok_get(&of_pipeline(4)).await).len(), 2);
    assert_eq!(told(&owner.ok_get(&broken).await), [json!(["core", "core", 4, 0, [], null])]);

    // it breaks again, then its job has another name: the old one's last run says nothing any more;
    // nor does a job whose checkout failed
    push_files(&srv, &work, "olivia", path, "main", &[("worker/orders/retry.go", "package orders\n")], "as before").await;
    runner.next().await.complete(&srv, &[("junit", report)], Outcome::Failed).await;
    wait_jobs(&srv.state).await;
    assert_eq!(told(&owner.ok_get(&broken).await).len(), 2);
    let renamed = std::fs::read_to_string(work.join(".forgust/workflows/ci.yml")).unwrap().replace("  worker:\n", "  go:\n");
    push_files(&srv, &work, "olivia", path, "main", &[(".forgust/workflows/ci.yml", &renamed)], "rename").await;
    assert_eq!(told(&owner.ok_get(&broken).await), left);
    push_files(&srv, &work, "olivia", path, "main", &[("worker/orders/retry.go", "package orders // again\n")], "again").await;
    let job = runner.next().await;
    assert_eq!(job.job.name, "go");
    job.complete(&srv, &[], Outcome::ExitCode(128)).await;
    assert_eq!(told(&owner.ok_get(&broken).await), left);

    // who cannot read the code sees none of it, and a guest's own page is no error for that
    let guest = srv.user("gina", false).await;
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "gina", "access_level": "guest" })).await;
    assert_eq!(guest.ok_get("/api/v1/user/broken_blocks").await, json!([]));
    let other = srv.user("mallory", false).await;
    assert_eq!((other.get(&broken).await.0, other.get(&of_pipeline(1)).await.0, other.get(&folder("worker")).await.0), (404, 404, 404));
    assert_eq!(owner.get(&of_pipeline(99)).await.0, 404);
}

/// Cancel the jobs named `names` (all when none) of the commit's pipelines on `git_ref` that have
/// not ended, and wait until the server is done with them (a runner given one says it stopped).
async fn cancel(srv: &TestServer, owner: &Client, p: i64, sha: &str, git_ref: &str, names: &[&str]) {
    let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT b.id FROM ci_builds b JOIN ci_pipelines pl ON pl.id = b.pipeline_id
          WHERE pl.project_id = $1 AND pl.sha = $2 AND pl.ref = $3 AND NOT is_system_source(pl.source) AND b.status NOT IN ('success', 'failed', 'canceled', 'skipped')
            AND (cardinality($4::text[]) = 0 OR b.name = ANY ($4))",
    )
    .bind(p)
    .bind(sha)
    .bind(git_ref)
    .bind(&names)
    .fetch_all(&srv.state.db)
    .await
    .unwrap();
    assert!(!ids.is_empty() && (names.is_empty() || ids.len() == names.len()), "pending {names:?} of {sha} on {git_ref}: {ids:?}");
    for id in &ids {
        owner.ok_post(&format!("/api/v1/projects/{p}/jobs/{id}/cancel"), json!({})).await;
    }
    for id in &ids {
        job_settled(srv, *id).await;
    }
}

/// What the test reports say of each block: a test is in the block of the file it is written in,
/// read from what its report writes (a crate's binary for cargo-nextest, a Go package by its
/// go.mod, a path; the folder the job writes its report in tells apart two files of one name),
/// each block from the newest pipeline with tests in its files, its first failures named; the
/// newest pipeline's others are in no block.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn each_block_has_its_tests(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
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
            ".forgust/workflows/ci.yml",
            "on: push\ndefaults: { image: alpine }\njobs:\n  \
             test:\n    steps: [{ run: cargo nextest run }]\n    artifacts: { when: always, reports: { junit: target/nextest/ci/junit.xml } }\n  \
             worker-test:\n    steps: [{ run: gotestsum }]\n    artifacts: { when: always, reports: { junit: services/worker/report.xml } }\n  \
             web-test:\n    steps: [{ run: npx vitest }]\n    artifacts: { when: always, reports: { junit: web/reports/junit.xml } }\n",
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

    let mut runner = project_runner_of(&srv, &owner, p, &[], true).await;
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
        let job = runner.next().await;
        let report = match job.job.name.as_str() {
            "test" => nextest,
            "worker-test" => gotestsum,
            _ => vitest,
        };
        job.complete(&srv, &[("junit", report.as_bytes())], Outcome::Failed).await;
    }
    // the Smart View maps the commit
    owner.ok_put(&format!("/api/v1/projects/{p}/smart_view"), json!({ "enabled": true })).await;
    wait_jobs(&srv.state).await;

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
    let second = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let removes = r#"<testsuites name="vitest tests"><testsuite name="src/cart.test.ts"><testcase classname="src/cart.test.ts" name="cart &gt; adds"/><testcase classname="src/cart.test.ts" name="cart &gt; removes"><failure message="expected 0">got 1</failure></testcase></testsuite></testsuites>"#;
    let mut iid = 0;
    for _ in 0..3 {
        let job = runner.next().await;
        if job.job.name == "web-test" {
            iid = job.get("CI_PIPELINE_IID").unwrap().parse().unwrap();
            job.complete(&srv, &[("junit", removes.as_bytes())], Outcome::Failed).await;
        } else {
            job.complete(&srv, &[], Outcome::Success).await;
        }
    }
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
    // its own (its workflow gone) is mapped, and the next one goes through unmapped:
    // the map's tests are from the pipelines before it that went through, never a later commit's
    let adds = r#"<testsuites name="vitest tests"><testsuite name="src/cart.test.ts"><testcase classname="src/cart.test.ts" name="cart &gt; adds"><failure message="expected 1">got 0</failure></testcase></testsuite></testsuites>"#;
    std::fs::write(work.join("web/src/cart.test.ts"), "test('adds', () => {})\n").unwrap();
    must(git(&work, &["commit", "-q", "-am", "adds only"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let mut running = Vec::new();
    for _ in 0..3 {
        let job = runner.next().await;
        if job.job.name == "web-test" {
            job.complete(&srv, &[("junit", adds.as_bytes())], Outcome::Failed).await;
        } else {
            running.push(job);
        }
    }
    let workflow = work.join(".forgust/workflows/ci.yml");
    std::fs::rename(&workflow, work.join("ci.off")).unwrap();
    must(git(&work, &["add", "-A"]).await);
    must(git(&work, &["commit", "-q", "-m", "no ci"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let unpiped = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    std::fs::create_dir_all(workflow.parent().unwrap()).unwrap();
    std::fs::rename(work.join("ci.off"), &workflow).unwrap();
    // the Smart View off on the instance meanwhile: that commit is not mapped
    let admin = srv.user("root", true).await;
    let instance = |enabled: bool| json!({ "enabled": enabled, "timeout_secs": 600, "memory_mb": 2048 });
    admin.ok_put("/api/v1/admin/smart_view", instance(false)).await;
    must(git(&work, &["add", "-A"]).await);
    must(git(&work, &["commit", "-q", "-m", "ci again"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    for _ in 0..3 {
        let job = runner.next().await;
        if job.job.name == "web-test" {
            job.complete(&srv, &[("junit", adds.as_bytes())], Outcome::Failed).await;
        } else {
            job.complete(&srv, &[], Outcome::Success).await;
        }
    }
    admin.ok_put("/api/v1/admin/smart_view", instance(true)).await;
    let then = rep.ok_get(&base).await;
    assert_eq!(then["commit"], unpiped.as_str());
    assert_eq!(then["tests"], now["tests"], "the second pipeline's and the first's, the third running still: {then}");

    // who cannot read the code sees none of it
    let other = srv.user("mallory", false).await;
    assert_eq!(other.get(&base).await.0, 404);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn assistants_read_the_smart_view_over_mcp(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, p) = org_project(&owner).await;
    let work = srv.work_dir("map-mcp");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    for (path, text) in [
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
        (
            "crates/api/Cargo.toml",
            "[package]\nname = \"api\"\ndescription = \"Serves the shop\"\n\n[dependencies]\ncore = { path = \"../core\" }\n",
        ),
        ("crates/api/src/main.rs", "fn main() {}\n"),
        ("crates/core/Cargo.toml", "[package]\nname = \"core\"\n"),
        ("crates/core/src/lib.rs", "\n"),
    ] {
        std::fs::create_dir_all(work.join(path).parent().unwrap()).unwrap();
        std::fs::write(work.join(path), text).unwrap();
    }
    must(git(&work, &["add", "."]).await);
    must(git(&work, &["commit", "-q", "-m", "first"]).await);
    let url = srv.http_url("olivia", "acme/platform/api");
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let token =
        owner.ok_post("/api/v1/user/tokens", json!({ "name": "mcp", "scopes": ["mcp"] })).await["token"].as_str().unwrap().to_string();
    let mcp = Mcp::new(&srv, Some(&token));
    let structured = |r: Value| r["structuredContent"].clone();

    // off: it says so, rather than an empty map
    let off = structured(mcp.tool("get_smart_view", json!({ "project_id": p })).await);
    assert_eq!((&off["enabled"], &off["map"]), (&json!(false), &Value::Null), "{off}");

    owner.ok_put(&format!("/api/v1/projects/{p}/smart_view"), json!({ "enabled": true })).await;
    wait_jobs(&srv.state).await;
    // the map: its blocks with their folders and roles, and the links between them
    let map = structured(mcp.tool("get_smart_view", json!({ "project_id": p })).await);
    let api = map["map"]["blocks"].as_array().unwrap().iter().find(|b| b["id"] == "api").expect("the api block");
    assert_eq!((&api["description"], &api["roots"][0]["path"]), (&json!("Serves the shop"), &json!("crates/api")), "{map}");
    assert!(map["map"]["links"].as_array().unwrap().iter().any(|l| l["from"] == "api" && l["to"] == "core"), "{map}");
    // a file's block
    let block = structured(mcp.tool("get_block", json!({ "project_id": p, "path": "crates/api/src/main.rs" })).await);
    assert_eq!(block["block"]["id"], "api", "{block}");

    // a merge request's blocks
    must(git(&work, &["checkout", "-q", "-b", "feature/hello"]).await);
    std::fs::write(work.join("crates/api/src/main.rs"), "fn main() { println!(\"hello\"); }\n").unwrap();
    must(git(&work, &["commit", "-q", "-am", "say hello"]).await);
    must(git(&work, &["push", "-q", &url, "feature/hello"]).await);
    owner.ok_post(&format!("/api/v1/projects/{p}/merge_requests"), json!({ "source_branch": "feature/hello", "title": "Say hello" })).await;
    wait_jobs(&srv.state).await;
    let touched = structured(mcp.tool("get_merge_request_blocks", json!({ "project_id": p, "merge_request_iid": 1 })).await);
    assert_eq!(touched["blocks"][0]["block"]["id"], "api", "{touched}");
    let at_mr = structured(mcp.tool("get_smart_view", json!({ "project_id": p, "merge_request_iid": 1 })).await);
    let head = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    assert_eq!(at_mr["map"]["commit"], head.as_str());

    // no pipeline broke anything; CI and history answer for the project
    let broken = structured(mcp.tool("get_broken_blocks", json!({ "project_id": p })).await);
    assert!(broken["blocks"].as_array().is_some_and(|b| b.is_empty()), "{broken}");
    mcp.ok("get_smart_view_ci", json!({ "project_id": p })).await;
    mcp.ok("get_smart_view_history", json!({ "project_id": p })).await;

    // a stranger's token reads none of it
    let sam = srv.user("sam", false).await;
    let theirs = sam.ok_post("/api/v1/user/tokens", json!({ "name": "s", "scopes": ["mcp"] })).await["token"].as_str().unwrap().to_string();
    let (err, _) = Mcp::new(&srv, Some(&theirs)).call("get_smart_view", json!({ "project_id": p })).await;
    assert!(err);
}
