//! M3: merge requests, review, approvals, merges, webhooks, live updates.

mod common;

use common::*;
use serde_json::{Value, json};

const REPO: &str = "acme/platform/api";

/// Owner (Maintainer+), a Developer, the project, and a pushed `main`.
async fn setup(srv: &TestServer) -> (Client, Client, i64, std::path::PathBuf) {
    let owner = srv.user("olivia", false).await;
    let dev = srv.user("dave", false).await;
    let (org, _sub, proj) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    let work = srv.work_dir("mr");
    seed_repo(&work).await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&srv.state).await;
    (owner, dev, proj, work)
}

fn mr_path(proj: i64, iid: i64) -> String {
    format!("/api/v1/projects/{proj}/merge_requests/{iid}")
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn review_approve_and_merge(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.features.webhooks_allow_local = true).await;
    let (owner, dev, proj, work) = setup(&srv).await;

    // a webhook receiver on loopback (allowed by the test config only)
    let (hook_url, received) = webhook_listener().await;
    owner
        .ok_post(
            &format!("/api/v1/projects/{proj}/hooks"),
            json!({ "url": hook_url, "secret": "s3cret", "events": ["merge_request", "note", "push"] }),
        )
        .await;
    owner
        .ok_post(
            &format!("/api/v1/projects/{proj}/approval_rules"),
            json!({ "name": "maintainers", "approvals_required": 1, "min_access_level": "maintainer" }),
        )
        .await;

    // the Developer pushes a feature branch and opens an MR
    must(git(&work, &["checkout", "-q", "-b", "feature/greeting"]).await);
    commit_file(&work, "greeting.txt", "hello\n", "add greeting").await;
    must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), "feature/greeting"]).await);
    let mr = dev
        .ok_post(
            &format!("/api/v1/projects/{proj}/merge_requests"),
            json!({ "source_branch": "feature/greeting", "title": "Add a greeting" }),
        )
        .await;
    assert_eq!(mr["iid"], 1);
    assert_eq!(mr["target_branch"], "main");
    let path = mr_path(proj, 1);
    // the same branches cannot have two open MRs
    assert_eq!(
        dev.post(&format!("/api/v1/projects/{proj}/merge_requests"), json!({ "source_branch": "feature/greeting", "title": "again" }))
            .await
            .0,
        409
    );

    let detail = dev.ok_get(&path).await;
    assert_eq!(detail["versions"].as_array().unwrap().len(), 1);
    assert_eq!(detail["versions"][0]["files_count"], 1);
    let diff = dev.ok_get(&format!("{path}/diff")).await;
    assert_eq!(diff["files"][0]["new_path"], "greeting.txt");
    let commits = dev.ok_get(&format!("{path}/commits")).await;
    assert_eq!(commits[0]["subject"], "add greeting");
    // refs/merge-requests/1/head points at the source head
    let refs = must(git(&work, &["ls-remote", &srv.http_url("dave", REPO), "refs/merge-requests/*"]).await);
    assert!(refs.contains("refs/merge-requests/1/head"));
    // a push doesn't see them (none may be pushed to): they cost it nothing however many there are
    let http = reqwest::Client::new();
    let advertised = |service: &'static str| {
        http.get(format!("{}/{REPO}.git/info/refs?service={service}", srv.base)).basic_auth("dave", Some(password("dave"))).send()
    };
    let fetch = advertised("git-upload-pack").await.unwrap().text().await.unwrap();
    let push = advertised("git-receive-pack").await.unwrap().text().await.unwrap();
    assert!(fetch.contains("refs/merge-requests/1/head"), "{fetch}");
    assert!(push.contains("refs/heads/main") && !push.contains("refs/merge-requests/"), "{push}");
    let pushed = git(&work, &["push", "-q", &srv.http_url("dave", REPO), "HEAD:refs/merge-requests/1/head"]).await;
    assert!(!pushed.ok, "a push to a merge request's ref went through");
    // a push to its branch links to it
    commit_file(&work, "greeting.txt", "hello!\n", "punctuation").await;
    let pushed = git(&work, &["push", &srv.http_url("dave", REPO), "feature/greeting"]).await;
    assert!(pushed.ok, "{}", pushed.stderr);
    let link = format!("{}/{REPO}/-/merge_requests/1", srv.base);
    assert!(pushed.stderr.contains("View merge request !1 for feature/greeting:") && pushed.stderr.contains(&link), "{}", pushed.stderr);

    // blocked: needs a Maintainer approval, and Developers cannot merge into main
    let st = dev.ok_get(&format!("{path}/merge_status")).await;
    assert_eq!(st["can_merge"], false);
    let blockers = st["blockers"].to_string();
    // who may merge, in words: the rule, not a refusal
    assert!(blockers.contains("approval rule") && blockers.contains("Maintainers can merge into `main`"), "{blockers}");
    assert_eq!(dev.post(&format!("{path}/merge"), json!({})).await.0, 409);
    // authors cannot approve their own MR
    assert_eq!(dev.post(&format!("{path}/approve"), json!({})).await.0, 403);

    // review: a comment, a reply, then approval
    let note =
        owner.ok_post(&format!("{path}/notes"), json!({ "body": "Nice", "position": { "new_path": "greeting.txt", "new_line": 1 } })).await;
    dev.ok_post(&format!("{path}/notes"), json!({ "body": "Thanks", "parent_id": note["id"] })).await;
    owner.ok_post(&format!("{path}/notes/{}/resolve", note["id"]), json!({ "resolved": true })).await;
    owner.ok_post(&format!("{path}/approve"), json!({})).await;

    let st = owner.ok_get(&format!("{path}/merge_status")).await;
    assert_eq!(st["can_merge"], true, "{st}");
    // merging what was not reviewed is refused
    let (s, _) = owner.post(&format!("{path}/merge"), json!({ "sha": "0".repeat(40) })).await;
    assert_eq!(s, 409);
    let merged =
        owner.ok_post(&format!("{path}/merge"), json!({ "method": "merge", "sha": st["head_sha"], "remove_source_branch": true })).await;
    assert_eq!(merged["state"], "merged");
    let sha = merged["merge_commit_sha"].as_str().unwrap();
    let c = owner.ok_get(&format!("/api/v1/projects/{proj}/repository/commits/{sha}")).await;
    assert_eq!(c["parents"].as_array().unwrap().len(), 2);
    assert_eq!(c["author"]["name"], "olivia");
    assert_eq!(c["committer"]["name"], "Forgust");
    assert!(c["subject"].as_str().unwrap().starts_with("Merge branch 'feature/greeting' into 'main'"));
    let heads = must(git(&work, &["ls-remote", "--heads", &srv.http_url("olivia", REPO)]).await);
    assert!(heads.contains(sha) && !heads.contains("feature/greeting"), "{heads}");

    // webhooks were delivered and signed; emails went to the other participants
    wait_jobs(&srv.state).await;
    let got = received.lock().unwrap().clone();
    let events: Vec<String> = got.iter().map(|(e, _, _)| e.clone()).collect();
    for ev in ["merge_request", "note", "push"] {
        assert!(events.iter().any(|e| e == ev), "missing {ev} in {events:?}");
    }
    for (_, sig, body) in &got {
        assert_eq!(sig, &forgust_server::services::webhooks::sign("s3cret", body));
    }
    let merge_hook: Value =
        got.iter().filter(|(e, _, _)| e == "merge_request").map(|(_, _, b)| serde_json::from_slice(b).unwrap()).next_back().unwrap();
    assert_eq!(merge_hook["object_attributes"]["action"], "merge");
    let mails = srv.state.mailer.sent();
    assert!(mails.iter().any(|m| m.to == vec!["dave@example.com".to_string()] && m.body.contains("merged into main")), "{mails:?}");

    let deliveries = owner.ok_get(&format!("/api/v1/projects/{proj}/hooks")).await;
    let hook_id = deliveries[0]["id"].as_i64().unwrap();
    let log = owner.ok_get(&format!("/api/v1/projects/{proj}/hooks/{hook_id}/deliveries")).await;
    assert!(log.as_array().unwrap().iter().all(|d| d["status"] == "delivered"), "{log}");
}

/// Exit criterion: rebase-and-merge of a 20-commit MR, no working copy.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn rebase_and_merge_twenty_commits(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, _dev, proj, work) = setup(&srv).await;
    must(git(&work, &["checkout", "-q", "-b", "topic"]).await);
    for i in 0..20 {
        commit_file(&work, "topic.txt", &format!("{i}\n").repeat(i + 1), &format!("topic {i}")).await;
    }
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "topic"]).await);
    // main moves on meanwhile (no conflict)
    must(git(&work, &["checkout", "-q", "main"]).await);
    commit_file(&work, "other.txt", "x\n", "main moves").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    let main_before = must(git(&work, &["rev-parse", "HEAD"]).await);

    owner.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), json!({ "source_branch": "topic", "title": "Twenty commits" })).await;
    let path = mr_path(proj, 1);
    let st = owner.ok_get(&format!("{path}/merge_status")).await;
    assert_eq!(st["fast_forward"], false);
    let merged = owner.ok_post(&format!("{path}/merge"), json!({ "method": "rebase", "sha": st["head_sha"] })).await;
    let new_main = merged["merge_commit_sha"].as_str().unwrap().to_string();

    must(git(&work, &["fetch", "-q", &srv.http_url("olivia", REPO), "main:refs/remotes/o/main", "topic:refs/remotes/o/topic"]).await);
    assert_eq!(must(git(&work, &["rev-parse", "refs/remotes/o/main"]).await), new_main);
    let linear = must(git(&work, &["rev-list", "--count", &format!("{main_before}..{new_main}")]).await);
    assert_eq!(linear, "20");
    let merges = must(git(&work, &["rev-list", "--merges", "--count", &format!("{main_before}..{new_main}")]).await);
    assert_eq!(merges, "0");
    // the source branch follows its rebased commits; authorship is kept
    assert_eq!(must(git(&work, &["rev-parse", "refs/remotes/o/topic"]).await), new_main);
    assert_eq!(must(git(&work, &["log", "-1", "--format=%an %s", &new_main]).await), "Ada topic 19");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn squash_fast_forward_and_conflicts(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, _dev, proj, work) = setup(&srv).await;
    let url = srv.http_url("olivia", REPO);

    // squash: one commit on main with the MR title, authored by the MR author
    must(git(&work, &["checkout", "-q", "-b", "sq"]).await);
    commit_file(&work, "a.txt", "1\n", "wip 1").await;
    commit_file(&work, "a.txt", "1\n2\n", "wip 2").await;
    must(git(&work, &["push", "-q", &url, "sq"]).await);
    owner
        .ok_post(
            &format!("/api/v1/projects/{proj}/merge_requests"),
            json!({ "source_branch": "sq", "title": "Squashed feature", "squash": true }),
        )
        .await;
    let m = owner.ok_post(&format!("{}/merge", mr_path(proj, 1)), json!({})).await;
    let c = owner.ok_get(&format!("/api/v1/projects/{proj}/repository/commits/{}", m["merge_commit_sha"].as_str().unwrap())).await;
    assert_eq!(c["parents"].as_array().unwrap().len(), 1);
    assert_eq!(c["subject"], "Squashed feature");

    // fast-forward: only when main has not moved
    must(git(&work, &["fetch", "-q", &url, "main"]).await);
    must(git(&work, &["checkout", "-q", "-B", "ff", "FETCH_HEAD"]).await);
    commit_file(&work, "b.txt", "b\n", "ff change").await;
    let ff_head = must(git(&work, &["rev-parse", "HEAD"]).await);
    must(git(&work, &["push", "-q", &url, "ff"]).await);
    owner.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), json!({ "source_branch": "ff", "title": "FF" })).await;
    let st = owner.ok_get(&format!("{}/merge_status", mr_path(proj, 2))).await;
    assert_eq!(st["fast_forward"], true);
    let m = owner.ok_post(&format!("{}/merge", mr_path(proj, 2)), json!({ "method": "fast_forward" })).await;
    assert_eq!(m["merge_commit_sha"], ff_head.as_str());

    // conflicts are reported and block the merge
    must(git(&work, &["checkout", "-q", "-B", "clash", "HEAD~1"]).await);
    commit_file(&work, "b.txt", "other\n", "clash").await;
    must(git(&work, &["push", "-q", &url, "clash"]).await);
    owner.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), json!({ "source_branch": "clash", "title": "Clash" })).await;
    let st = owner.ok_get(&format!("{}/merge_status", mr_path(proj, 3))).await;
    assert_eq!(st["conflicts"], json!(["b.txt"]));
    assert_eq!(owner.post(&format!("{}/merge", mr_path(proj, 3)), json!({})).await.0, 409);
    // close and reopen
    assert_eq!(owner.ok_post(&format!("{}/close", mr_path(proj, 3)), json!({})).await["state"], "closed");
    assert_eq!(owner.ok_post(&format!("{}/reopen", mr_path(proj, 3)), json!({})).await["state"], "opened");
    let list = owner.ok_get(&format!("/api/v1/projects/{proj}/merge_requests?state=merged")).await;
    assert_eq!(list.as_array().unwrap().len(), 2);
    // counts per state, with the list's filters
    let c = owner.ok_get(&format!("/api/v1/projects/{proj}/merge_requests_count")).await;
    assert_eq!(c, json!({ "opened": 1, "merged": 2, "closed": 0 }));
    let c = owner.ok_get(&format!("/api/v1/projects/{proj}/merge_requests_count?search=clash")).await;
    assert_eq!(c, json!({ "opened": 1, "merged": 0, "closed": 0 }));
}

/// Exit criterion: a comment stays on the right line after a force push.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn comments_follow_force_pushes(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, proj, work) = setup(&srv).await;
    let url = srv.http_url("dave", REPO);
    let lines: String = (1..=20).map(|i| format!("line {i}\n")).collect();
    must(git(&work, &["checkout", "-q", "-b", "doc"]).await);
    commit_file(&work, "doc.txt", &lines, "add doc").await;
    must(git(&work, &["push", "-q", &url, "doc"]).await);
    dev.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), json!({ "source_branch": "doc", "title": "Doc" })).await;
    let path = mr_path(proj, 1);

    let on5 = owner
        .ok_post(&format!("{path}/notes"), json!({ "body": "about line 5", "position": { "new_path": "doc.txt", "new_line": 5 } }))
        .await;
    let on10 = owner
        .ok_post(&format!("{path}/notes"), json!({ "body": "about line 10", "position": { "new_path": "doc.txt", "new_line": 10 } }))
        .await;
    owner.ok_post(&format!("{path}/approve"), json!({})).await;

    // rewrite history: 3 lines inserted on top, line 10 changed; force push
    let rewritten: String = ["new a\n", "new b\n", "new c\n"].concat()
        + &(1..=20).map(|i| if i == 10 { "line TEN\n".to_string() } else { format!("line {i}\n") }).collect::<String>();
    std::fs::write(work.join("doc.txt"), rewritten).unwrap();
    must(git(&work, &["commit", "-q", "-a", "--amend", "-m", "add doc (rewritten)"]).await);
    must(git(&work, &["push", "-q", "-f", &url, "doc"]).await);
    wait_jobs(&srv.state).await;

    let detail = owner.ok_get(&path).await;
    assert_eq!(detail["versions"].as_array().unwrap().len(), 2);
    // new commits reset approvals
    assert_eq!(detail["approvals"].as_array().unwrap().len(), 0);

    let notes = owner.ok_get(&format!("{path}/notes")).await;
    let find = |id: &Value| notes.as_array().unwrap().iter().find(|n| n["id"] == *id).unwrap().clone();
    let n5 = find(&on5["id"]);
    assert_eq!(n5["version"], 1);
    assert_eq!(n5["position"]["version"], 2);
    assert_eq!(n5["position"]["new_line"], 8, "{n5}");
    assert_eq!(n5["outdated"], false);
    let n10 = find(&on10["id"]);
    assert_eq!(n10["outdated"], true, "{n10}");
    // on version 1 the note is where it was written
    let v1 = owner.ok_get(&format!("{path}/notes?version=1")).await;
    let n5v1 = v1.as_array().unwrap().iter().find(|n| n["id"] == on5["id"]).unwrap().clone();
    assert_eq!(n5v1["position"]["new_line"], 5);
    // the old head is still reachable (keep-around) for the version 1 diff
    assert_eq!(owner.get(&format!("{path}/diff?version=1")).await.0, 200);
    let cmp = owner.ok_get(&format!("{path}/diff?version=2&from_version=1")).await;
    assert_eq!(cmp["files"][0]["new_path"], "doc.txt");
}

/// The activity says who pushed what, in words; another target alone is no push.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_activity_says_who_pushed_what(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, proj, work) = setup(&srv).await;
    let url = srv.http_url("dave", REPO);
    let push = async |args: &[&str]| {
        must(git(&work, &[&["push", "-q", &url], args].concat()).await);
        wait_jobs(&srv.state).await;
    };
    must(git(&work, &["checkout", "-q", "-b", "f"]).await);
    commit_file(&work, "f.txt", "1\n", "one").await;
    push(&["f"]).await;
    owner.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), json!({ "source_branch": "f", "title": "F" })).await;
    let path = mr_path(proj, 1);
    let said = async || -> Vec<(String, String)> {
        let notes = dev.ok_get(&format!("{path}/notes")).await;
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        notes.as_array().unwrap().iter().map(|n| (text(&n["author_username"]), text(&n["body"]))).collect()
    };
    let last = async || said().await.pop().unwrap();
    let by_dave = |body: &str| ("dave".to_owned(), body.to_owned());
    // its first version is the merge request itself
    assert!(said().await.is_empty());

    commit_file(&work, "f.txt", "2\n", "two").await;
    commit_file(&work, "f.txt", "3\n", "three").await;
    push(&["f"]).await;
    assert_eq!(last().await, by_dave("pushed 2 commits (version 2)"));

    // main went on: its commits, merged into the branch, are not the branch's own
    must(git(&work, &["checkout", "-q", "main"]).await);
    commit_file(&work, "m.txt", "1\n", "main one").await;
    commit_file(&work, "m.txt", "2\n", "main two").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    must(git(&work, &["checkout", "-q", "f"]).await);
    must(git(&work, &["merge", "-q", "--no-edit", "main"]).await);
    push(&["f"]).await;
    assert_eq!(last().await, by_dave("pushed 1 commit (version 3)"));
    // nor is what they changed: between the two versions, nothing of the merge request's
    assert_eq!(dev.ok_get(&format!("{path}/diff?version=3&from_version=2")).await["total_files"], 0);
    let since_opened = dev.ok_get(&format!("{path}/diff?version=3&from_version=1")).await;
    assert_eq!((&since_opened["total_files"], &since_opened["files"][0]["new_path"]), (&json!(1), &json!("f.txt")));

    // rewritten, then taken back
    commit_file(&work, "f.txt", "4\n", "four").await;
    push(&["f"]).await;
    must(git(&work, &["commit", "-q", "--amend", "-m", "four, better said"]).await);
    push(&["-f", "f"]).await;
    assert_eq!(last().await, by_dave("force-pushed 1 commit (version 5)"));
    must(git(&work, &["reset", "-q", "--hard", "HEAD~1"]).await);
    push(&["-f", "f"]).await;
    assert_eq!(last().await, by_dave("updated the branch (version 6)"));

    // against another branch: a version more, but nobody pushed
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main~1:refs/heads/next"]).await);
    wait_jobs(&srv.state).await;
    let before = said().await.len();
    owner.ok_put(&path, json!({ "target_branch": "next" })).await;
    assert_eq!(dev.ok_get(&path).await["versions"].as_array().unwrap().len(), 7);
    let notes = said().await;
    assert_eq!(notes[before..], [("olivia".to_owned(), "changed the target branch to `next`".to_owned())]);

    // nobody known pushed (a mirror, a deploy key): a sentence without a name to miss
    commit_file(&work, "f.txt", "5\n", "five").await;
    commit_file(&work, "f.txt", "6\n", "six").await;
    push(&["f:refs/heads/spare"]).await;
    let head = must(git(&work, &["rev-parse", "f"]).await);
    srv.state.storage.update_ref(proj, "refs/heads/f", &head, None).await.unwrap();
    let update = forgust_server::jobs::RefUpdate { old: head.clone(), new: head, name: "refs/heads/f".into() };
    forgust_server::services::mr::on_push(&srv.state, proj, &[update], None).await.unwrap();
    assert_eq!(last().await, (String::new(), "2 commits were pushed (version 8)".to_owned()));
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn live_updates_and_permissions(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, proj, work) = setup(&srv).await;
    must(git(&work, &["checkout", "-q", "-b", "f"]).await);
    commit_file(&work, "f.txt", "f\n", "f").await;
    must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), "f"]).await);
    dev.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), json!({ "source_branch": "f", "title": "F" })).await;

    // an SSE stream for this project receives MR events
    let resp = owner
        .http
        .get(format!("{}/api/v1/events?projects={proj}", srv.base))
        .header("cookie", owner.cookie.clone().unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.headers()["content-type"], "text/event-stream");
    let mut stream = resp.bytes_stream();
    owner.ok_post(&format!("{}/notes", mr_path(proj, 1)), json!({ "body": "ping" })).await;
    let chunk =
        tokio::time::timeout(std::time::Duration::from_secs(5), futures::StreamExt::next(&mut stream)).await.unwrap().unwrap().unwrap();
    let text = String::from_utf8_lossy(&chunk);
    assert!(text.contains("merge_request") && text.contains(&format!("\"project_id\":{proj}")), "{text}");

    // outsiders see nothing, not even through the event stream
    let otto = srv.user("otto", false).await;
    assert_eq!(otto.get(&mr_path(proj, 1)).await.0, 404);
    assert_eq!(otto.get(&format!("/api/v1/projects/{proj}/merge_requests")).await.0, 404);
    // only the author or a Maintainer deletes a comment; authors edit their own
    let n = dev.ok_post(&format!("{}/notes", mr_path(proj, 1)), json!({ "body": "mine" })).await;
    assert_eq!(owner.put(&format!("{}/notes/{}", mr_path(proj, 1), n["id"]), json!({ "body": "edited" })).await.0, 403);
    assert_eq!(dev.put(&format!("{}/notes/{}", mr_path(proj, 1), n["id"]), json!({ "body": "edited" })).await.0, 200);
    assert_eq!(owner.delete(&format!("{}/notes/{}", mr_path(proj, 1), n["id"])).await.0, 200);
    // webhooks to internal addresses are refused when not explicitly allowed
    let (s, _) = owner.post(&format!("/api/v1/projects/{proj}/hooks"), json!({ "url": "ftp://x", "events": ["push"] })).await;
    assert_eq!(s, 400);
}

/// Informative timing: an MR with 1,000 changed files (ADR-0008 targets are for the bench host).
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn thousand_file_merge_request(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, _dev, proj, work) = setup(&srv).await;
    must(git(&work, &["checkout", "-q", "-b", "big"]).await);
    std::fs::create_dir_all(work.join("gen")).unwrap();
    for i in 0..1000 {
        std::fs::write(work.join(format!("gen/f{i:04}.rs")), format!("fn f{i}() -> u32 {{ {i} }}\n")).unwrap();
    }
    must(git(&work, &["add", "gen"]).await);
    must(git(&work, &["commit", "-q", "-m", "1000 files"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "big"]).await);
    owner.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), json!({ "source_branch": "big", "title": "Big" })).await;
    let path = mr_path(proj, 1);
    let time = |p: String| {
        let c = &owner;
        async move {
            let t = std::time::Instant::now();
            let (s, v) = c.get(&p).await;
            assert_eq!(s, 200);
            (t.elapsed().as_secs_f64() * 1000.0, v)
        }
    };
    let (cold_page, v) = time(path.clone()).await;
    assert_eq!(v["versions"][0]["files_count"], 1000);
    let (cold_diff, d) = time(format!("{path}/diff")).await;
    assert_eq!(d["total_files"], 1000);
    assert_eq!(d["files"].as_array().unwrap().len(), 100);
    let (warm_page, _) = time(path.clone()).await;
    let (warm_diff, _) = time(format!("{path}/diff")).await;
    eprintln!(
        "1000-file MR (debug build, informative): page cold {cold_page:.1} ms warm {warm_page:.1} ms; diff page cold {cold_diff:.1} ms warm {warm_diff:.1} ms"
    );
}

/// Collects (event, signature, body) of webhook calls.
async fn webhook_listener() -> (String, std::sync::Arc<std::sync::Mutex<Vec<(String, String, Vec<u8>)>>>) {
    use axum::body::Bytes;
    use axum::http::HeaderMap;
    let got = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let g = got.clone();
    let app = axum::Router::new().route(
        "/hook",
        axum::routing::post(move |headers: HeaderMap, body: Bytes| {
            let g = g.clone();
            async move {
                let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                g.lock().unwrap().push((h("x-forgust-event"), h("x-forgust-signature"), body.to_vec()));
                "ok"
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}/hook"), got)
}

/// Server-side rewrites of the source branch obey its protection like a
/// force push; MR versions follow the branch whatever order push jobs run in;
/// a rebase-merge replays the branch as checked, not the MR's head ref.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn source_rewrites_and_late_push_jobs(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, proj, work) = setup(&srv).await;
    must(git(&work, &["checkout", "-q", "-b", "topic"]).await);
    commit_file(&work, "topic.txt", "1\n", "topic 1").await;
    let topic1 = must(git(&work, &["rev-parse", "HEAD"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), "topic"]).await);
    must(git(&work, &["checkout", "-q", "main"]).await);
    commit_file(&work, "other.txt", "x\n", "main moves").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&srv.state).await;
    let mr = dev.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), json!({ "source_branch": "topic", "title": "Topic" })).await;
    let mr_id = mr["id"].as_i64().unwrap();
    let path = mr_path(proj, 1);

    // developers push to `topic`, nobody force-pushes it
    let protected = format!("/api/v1/projects/{proj}/protected_branches");
    let protect = |force: bool| {
        owner.post(
            &protected,
            json!({ "name": "topic", "push_access_level": "developer", "merge_access_level": "maintainer", "allow_force_push": force }),
        )
    };
    assert_eq!(protect(false).await.0, 200);
    let (s, body) = dev.post(&format!("{path}/rebase"), json!({})).await;
    assert_eq!(s, 403, "{body}");
    let st = owner.ok_get(&format!("{path}/merge_status")).await;
    let (s, body) = owner.post(&format!("{path}/merge"), json!({ "method": "rebase", "sha": st["head_sha"] })).await;
    assert_eq!(s, 403, "a rebase-merge rewrites the protected source too: {body}");
    assert_eq!(protect(true).await.0, 200);

    // move `topic` behind the push worker's back (objects via a throwaway tag)
    let sneak = |n: u32, old: String| {
        let work = work.clone();
        let srv = &srv;
        async move {
            must(git(&work, &["checkout", "-q", "topic"]).await);
            commit_file(&work, &format!("late{n}.txt"), "late\n", &format!("late {n}")).await;
            let sha = must(git(&work, &["rev-parse", "HEAD"]).await);
            must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), &format!("HEAD:refs/tags/side-late{n}")]).await);
            wait_jobs(&srv.state).await;
            srv.state.storage.update_ref(proj, "refs/heads/topic", &sha, Some(&old)).await.unwrap();
            sha
        }
    };
    let late1 = sneak(1, topic1.clone()).await;
    let update = |new: &str| forgust_server::jobs::RefUpdate { old: topic1.clone(), new: new.into(), name: "refs/heads/topic".into() };
    // an older push's job, late: the version is of the branch as it is now, which is not said its pusher's
    let olivia = owner.ok_get("/api/v1/user").await["id"].as_i64();
    forgust_server::services::mr::on_push(&srv.state, proj, &[update(&topic1)], olivia).await.unwrap();
    let notes = dev.ok_get(&format!("{path}/notes")).await;
    let last = notes.as_array().unwrap().last().unwrap();
    assert_eq!((&last["body"], &last["author_username"]), (&json!("1 commit was pushed (version 2)"), &json!(null)), "{notes}");
    // the newer one's, then the older one's again, change nothing
    forgust_server::services::mr::on_push(&srv.state, proj, &[update(&late1)], olivia).await.unwrap();
    forgust_server::services::mr::on_push(&srv.state, proj, &[update(&topic1)], olivia).await.unwrap();
    assert_eq!(dev.ok_get(&format!("{path}/notes")).await.as_array().unwrap().len(), notes.as_array().unwrap().len());
    let latest = forgust_db::merge_requests::latest_diff(&srv.state.db, mr_id).await.unwrap().unwrap();
    assert_eq!(latest.head_sha, late1);

    // the MR head ref now lags the branch: the rebase-merge must still take everything
    let late2 = sneak(2, late1.clone()).await;
    let st = owner.ok_get(&format!("{path}/merge_status")).await;
    assert_eq!(st["head_sha"], late2.as_str());
    let merged = owner.ok_post(&format!("{path}/merge"), json!({ "method": "rebase", "sha": late2 })).await;
    let new_main = merged["merge_commit_sha"].as_str().unwrap().to_string();
    must(git(&work, &["fetch", "-q", &srv.http_url("olivia", REPO), "main:refs/remotes/o/main"]).await);
    let files = must(git(&work, &["ls-tree", "--name-only", &new_main]).await);
    for f in ["topic.txt", "late1.txt", "late2.txt", "other.txt"] {
        assert!(files.lines().any(|l| l == f), "{f} missing from {files}");
    }
}

/// A hook for a chat app gets one message per event worth telling,
/// and push hooks carry the pusher and the commits, as GitLab's.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn chat_webhooks_post_one_message(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.features.webhooks_allow_local = true).await;
    let (owner, dev, proj, work) = setup(&srv).await;
    let (generic_url, generic) = webhook_listener().await;
    let (slack_url, slack) = webhook_listener().await;
    let hooks = format!("/api/v1/projects/{proj}/hooks");
    assert_eq!(owner.post(&hooks, json!({ "url": slack_url, "events": ["push"], "format": "irc" })).await.0, 400);
    owner.ok_post(&hooks, json!({ "url": generic_url, "events": ["push"] })).await;
    let list = owner.ok_post(&hooks, json!({ "url": slack_url, "events": ["push", "merge_request"], "format": "slack" })).await;
    assert_eq!(list[1]["format"], "slack");

    must(git(&work, &["checkout", "-q", "-b", "feature/chat"]).await);
    commit_file(&work, "a.txt", "a\n", "First change").await;
    commit_file(&work, "b.txt", "b\n", "Second change").await;
    must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), "feature/chat"]).await);
    wait_jobs(&srv.state).await;
    dev.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), json!({ "source_branch": "feature/chat", "title": "Chat" })).await;
    wait_jobs(&srv.state).await;
    // a new push updates the MR: the push is told, the MR update is not
    commit_file(&work, "c.txt", "c\n", "Third change").await;
    must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), "feature/chat"]).await);
    wait_jobs(&srv.state).await;

    let push: Value = serde_json::from_slice(&generic.lock().unwrap()[0].2).unwrap();
    assert_eq!((push["user_username"].as_str(), push["total_commits_count"].as_u64()), (Some("dave"), Some(2)), "{push}");
    assert_eq!(push["commits"][0]["title"], "Second change", "newest first, from the default branch: {push}");
    let texts: Vec<String> = slack
        .lock()
        .unwrap()
        .iter()
        .map(|(_, _, b)| serde_json::from_slice::<Value>(b).unwrap()["text"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(texts.len(), 3, "two pushes and the opening; not the MR update: {texts:?}");
    assert!(texts.iter().any(|t| t.starts_with("dave pushed 1 commit to <")), "{texts:?}");
    assert!(texts.iter().any(|t| t.starts_with("dave pushed the new branch <") && t.contains("Second change (Ada)")), "{texts:?}");
    assert!(texts.iter().any(|t| t.starts_with("dave opened <") && t.contains("|!1 Chat>")), "{texts:?}");
    let hook_id = list[1]["id"].as_i64().unwrap();
    let log = owner.ok_get(&format!("{hooks}/{hook_id}/deliveries")).await;
    let skipped: Vec<_> =
        log.as_array().unwrap().iter().filter(|d| d["error"].as_str().is_some_and(|e| e.starts_with("not sent"))).collect();
    assert_eq!(skipped.len(), 1, "the MR update is logged, not sent: {log}");
}

/// A hook with a `whsec_` secret is signed as Standard Webhooks says, beside
/// `X-Forgust-Signature`; a retry keeps its id. Any other secret signs the latter only.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn webhooks_signed_the_standard_way(pool: sqlx::PgPool) {
    use axum::http::{HeaderMap, StatusCode};
    use forgust_server::services::webhooks::{deliver, sign, sign_standard, standard_key};
    let srv = TestServer::start_with(pool, |c| c.features.webhooks_allow_local = true).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, proj) = org_project(&owner).await;
    // a receiver that refuses everything, so that deliveries are retried
    let (tx, mut got) = tokio::sync::mpsc::unbounded_channel::<(HeaderMap, axum::body::Bytes)>();
    let app = axum::Router::new().fallback(move |h: HeaderMap, body: axum::body::Bytes| {
        let _ = tx.send((h, body));
        async { StatusCode::SERVICE_UNAVAILABLE }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });

    let hooks = format!("/api/v1/projects/{proj}/hooks");
    let hook = |secret: &str| json!({ "url": url, "events": ["push"], "secret": secret });
    let standard = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw";
    let key = standard_key(standard).unwrap().unwrap();
    assert_eq!(owner.post(&hooks, hook("whsec_short")).await.0, 400);
    owner.ok_post(&hooks, hook(standard)).await;
    let list = owner.ok_post(&hooks, hook("hunter2")).await;
    let db = &srv.state.db;
    let queue = async |i: usize| {
        let hook_id = list[i]["id"].as_i64().unwrap();
        forgust_db::webhooks::create_delivery(db, hook_id, "push", &json!({ "a": 1 })).await.unwrap()
    };
    let text = |h: &HeaderMap, k: &str| h[k].to_str().unwrap().to_string();

    let id = queue(0).await;
    let mut ids = Vec::new();
    for _ in 0..2 {
        deliver(&srv.state, id).await.expect_err("refused: to be retried");
        let (h, body) = got.recv().await.unwrap();
        let (msg, at) = (text(&h, "webhook-id"), text(&h, "webhook-timestamp").parse::<i64>().unwrap());
        assert!((chrono::Utc::now().timestamp() - at).abs() < 60, "{at}");
        assert_eq!(text(&h, "webhook-signature"), sign_standard(&key, &msg, at, &body));
        assert_eq!(text(&h, "x-forgust-signature"), sign(standard, &body));
        ids.push(msg);
    }
    assert_eq!(ids[0], ids[1], "a retry is the same message");

    deliver(&srv.state, queue(1).await).await.expect_err("refused: to be retried");
    let (h, body) = got.recv().await.unwrap();
    assert_eq!(text(&h, "x-forgust-signature"), sign("hunter2", &body));
    assert!(["webhook-id", "webhook-timestamp", "webhook-signature"].iter().all(|k| !h.contains_key(*k)), "{h:?}");

    // a malformed whsec_ secret stored before they were refused: still sent, and the log says what is missing
    let sealed = srv.state.secrets.encrypt(b"whsec_short").unwrap();
    let hook_id = list[1]["id"].as_i64().unwrap();
    sqlx::query("UPDATE webhooks SET secret_enc = $2 WHERE id = $1").bind(hook_id).bind(sealed).execute(db).await.unwrap();
    deliver(&srv.state, queue(1).await).await.expect_err("refused: to be retried");
    let (h, body) = got.recv().await.unwrap();
    assert_eq!(text(&h, "x-forgust-signature"), sign("whsec_short", &body));
    let log = owner.ok_get(&format!("{hooks}/{hook_id}/deliveries")).await;
    assert!(log[0]["error"].as_str().unwrap().contains("no webhook-signature"), "{log}");
}

/// Whether `sig` is `key`'s (a JWK of the directory) on `base`.
fn verifies(key: &Value, base: &str, sig: &[u8]) -> bool {
    use base64::Engine;
    use ed25519_dalek::Verifier;
    use ml_dsa::MlDsa44;
    let public = |k: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(key[k].as_str().unwrap()).unwrap();
    if key["kty"] == "OKP" {
        let key = ed25519_dalek::VerifyingKey::from_bytes(&public("x").try_into().unwrap()).unwrap();
        key.verify(base.as_bytes(), &ed25519_dalek::Signature::from_slice(sig).unwrap()).is_ok()
    } else {
        let key = ml_dsa::VerifyingKey::<MlDsa44>::decode(&public("pub").as_slice().try_into().unwrap());
        key.verify(base.as_bytes(), &ml_dsa::Signature::<MlDsa44>::try_from(sig).unwrap()).is_ok()
    }
}

/// A hook without a secret is signed too, by the instance's two keys: checked as
/// a receiver does, from what it got and the published keys.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn webhooks_signed_by_the_instance(pool: sqlx::PgPool) {
    use axum::http::{HeaderMap, Uri};
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use sha2::Digest;
    let srv = TestServer::start_with(pool, |c| c.features.webhooks_allow_local = true).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, proj) = org_project(&owner).await;
    let (tx, mut got) = tokio::sync::mpsc::unbounded_channel::<(Uri, HeaderMap, axum::body::Bytes)>();
    let app = axum::Router::new().fallback(move |uri: Uri, h: HeaderMap, body: axum::body::Bytes| {
        let _ = tx.send((uri, h, body));
        async {}
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/in%20box?from=forgust&x=%2F", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let hooks = format!("/api/v1/projects/{proj}/hooks");
    owner.ok_post(&hooks, json!({ "url": url, "events": ["push"] })).await;
    let list = owner.ok_post(&hooks, json!({ "url": url, "events": ["push"], "format": "slack" })).await;
    let send = async |i: usize| {
        let hook_id = list[i]["id"].as_i64().unwrap();
        let id = forgust_db::webhooks::create_delivery(&srv.state.db, hook_id, "push", &json!({ "a": 1 })).await.unwrap();
        forgust_server::services::webhooks::deliver(&srv.state, id).await.unwrap();
    };

    let resp = reqwest::get(format!("{}/.well-known/http-message-signatures-directory", srv.base)).await.unwrap();
    assert_eq!(resp.headers()["content-type"], "application/http-message-signatures-directory+json");
    let directory: Value = resp.json().await.unwrap();

    send(0).await;
    let (uri, h, body) = got.recv().await.unwrap();
    let text = |k: &str| h[k].to_str().unwrap().to_string();
    assert_eq!(text("x-forgust-hook-id"), list[0]["id"].to_string());
    assert_eq!(text("content-digest"), format!("sha-256=:{}:", STANDARD.encode(sha2::Sha256::digest(&body))));
    let (inputs, signatures) = (text("signature-input"), text("signature"));
    assert!(inputs.len() + signatures.len() < 4500, "receivers take 8 KB of headers: {}", inputs.len() + signatures.len());
    for (i, alg) in ["ed25519", "ml-dsa-44"].into_iter().enumerate() {
        let of = |header: &str| header.split(", ").nth(i).unwrap().strip_prefix(&format!("{alg}=")).unwrap().to_string();
        let (params, sig) = (of(&inputs), STANDARD.decode(of(&signatures).trim_matches(':')).unwrap());
        let names = params[1..].split(')').next().unwrap();
        assert_eq!(
            names,
            r#""@method" "@authority" "@path" "@query" "content-digest" "content-type" "x-forgust-event" "x-gitlab-event" "x-forgust-hook-id" "x-forgust-delivery""#
        );
        let mut base = String::new();
        for name in names.split(' ') {
            let value = match name.trim_matches('"') {
                "@method" => "POST".into(),
                "@authority" => text("host"),
                "@path" => uri.path().to_string(),
                "@query" => format!("?{}", uri.query().unwrap()),
                header => text(header),
            };
            base += &format!("{name}: {value}\n");
        }
        base += &format!("\"@signature-params\": {params}");
        assert!(params.ends_with(&format!(";alg=\"{alg}\"")), "{params}");
        let key = directory["keys"].as_array().unwrap().iter().find(|k| params.contains(k["kid"].as_str().unwrap())).unwrap();
        assert!(verifies(key, &base, &sig), "{alg}: {base}");
        let other = base.replace("\"x-forgust-hook-id\": ", "\"x-forgust-hook-id\": 9");
        assert!(!verifies(key, &other, &sig), "{alg}: another hook's");
    }

    // a chat app checks nothing
    send(1).await;
    let (_, h, _) = got.try_recv().expect("the chat message was sent");
    assert!(!h.contains_key("signature"), "{h:?}");
}

/// Webhooks go out without the instance's signatures while its keys can't be read, and
/// the log says so; the post-quantum one can be turned off.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn webhooks_without_the_instance_signatures(pool: sqlx::PgPool) {
    use axum::http::HeaderMap;
    let srv = TestServer::start_with(pool, |c| {
        c.features.webhooks_allow_local = true;
        c.features.webhooks_post_quantum = false;
    })
    .await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, proj) = org_project(&owner).await;
    let (tx, mut got) = tokio::sync::mpsc::unbounded_channel::<HeaderMap>();
    let app = axum::Router::new().fallback(move |h: HeaderMap| {
        let _ = tx.send(h);
        async {}
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let hooks = format!("/api/v1/projects/{proj}/hooks");
    let hook_id = owner.ok_post(&hooks, json!({ "url": url, "events": ["push"] })).await[0]["id"].as_i64().unwrap();
    let db = &srv.state.db;
    let send = async || {
        let id = forgust_db::webhooks::create_delivery(db, hook_id, "push", &json!({})).await.unwrap();
        forgust_server::services::webhooks::deliver(&srv.state, id).await.unwrap();
        owner.ok_get(&format!("{hooks}/{hook_id}/deliveries")).await[0].clone()
    };

    forgust_db::ci::put_instance_key(db, "http_signatures_ed25519", "damaged").await.unwrap();
    let log = send().await;
    assert!(log["status"] == "delivered" && log["error"].as_str().unwrap().starts_with("no signature: "), "{log}");
    assert!(!got.recv().await.unwrap().contains_key("signature"));

    sqlx::query("DELETE FROM instance_keys WHERE name = 'http_signatures_ed25519'").execute(db).await.unwrap();
    let log = send().await;
    assert_eq!(log["error"], Value::Null, "{log}");
    let h = got.recv().await.unwrap();
    assert!(h["signature"].to_str().unwrap().starts_with("ed25519=:") && !h["signature"].to_str().unwrap().contains("ml-dsa"), "{h:?}");
    let directory: Value =
        reqwest::get(format!("{}/.well-known/http-message-signatures-directory", srv.base)).await.unwrap().json().await.unwrap();
    assert_eq!(directory["keys"].as_array().unwrap().len(), 1, "{directory}");
}

/// The last delivery attempt is final even when the hook has many newer deliveries.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn webhook_last_attempt_on_a_busy_hook(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.features.webhooks_allow_local = true).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, proj) = org_project(&owner).await;
    // a receiver that is down
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    owner
        .ok_post(&format!("/api/v1/projects/{proj}/hooks"), json!({ "url": format!("http://127.0.0.1:{port}/hook"), "events": ["push"] }))
        .await;
    let hook_id = owner.ok_get(&format!("/api/v1/projects/{proj}/hooks")).await[0]["id"].as_i64().unwrap();
    let db = &srv.state.db;
    let first = forgust_db::webhooks::create_delivery(db, hook_id, "push", &json!({})).await.unwrap();
    for _ in 0..210 {
        forgust_db::webhooks::create_delivery(db, hook_id, "push", &json!({})).await.unwrap();
    }
    sqlx::query("UPDATE webhook_deliveries SET attempts = $2 WHERE id = $1")
        .bind(first)
        .bind(forgust_server::services::webhooks::MAX_ATTEMPTS - 1)
        .execute(db)
        .await
        .unwrap();
    forgust_server::services::webhooks::deliver(&srv.state, first).await.expect("the last attempt is final, not retried");
    let status: String = sqlx::query_scalar("SELECT status FROM webhook_deliveries WHERE id = $1").bind(first).fetch_one(db).await.unwrap();
    assert_eq!(status, "failed");
}

/// A hook keeps the deliveries its page lists; older finished ones go with
/// their payload, and a pending one stays for its retries.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn old_webhook_deliveries_are_deleted(pool: sqlx::PgPool) {
    use forgust_db::webhooks::{KEPT_DELIVERIES, create_delivery};
    let srv = TestServer::start_with(pool, |c| c.features.webhooks_allow_local = true).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, proj) = org_project(&owner).await;
    let hooks = format!("/api/v1/projects/{proj}/hooks");
    owner.ok_post(&hooks, json!({ "url": "http://127.0.0.1:9/busy", "events": ["push"] })).await;
    let list = owner.ok_post(&hooks, json!({ "url": "http://127.0.0.1:9/quiet", "events": ["push"] })).await;
    let (busy, quiet) = (list[0]["id"].as_i64().unwrap(), list[1]["id"].as_i64().unwrap());
    let db = &srv.state.db;
    let mut ids = Vec::new();
    for i in 0..60 {
        ids.push(create_delivery(db, busy, "push", &json!({ "i": i })).await.unwrap());
    }
    for i in 0..10 {
        create_delivery(db, quiet, "push", &json!({ "i": i })).await.unwrap();
    }
    // the oldest of the busy hook is still being retried; the rest went out
    sqlx::query("UPDATE webhook_deliveries SET status = 'delivered' WHERE id <> $1").bind(ids[0]).execute(db).await.unwrap();
    let page = format!("{hooks}/{busy}/deliveries");
    let before = owner.ok_get(&page).await;
    assert_eq!(before.as_array().unwrap().len(), KEPT_DELIVERIES as usize);

    assert_eq!(forgust_server::services::webhooks::prune_deliveries(&srv.state).await.unwrap(), 9);
    let left: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM webhook_deliveries WHERE webhook_id = $1 ORDER BY id").bind(busy).fetch_all(db).await.unwrap();
    assert_eq!(left, [&ids[..1], &ids[10..]].concat(), "the pending one and the newest 50");
    let quiet_left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM webhook_deliveries WHERE webhook_id = $1").bind(quiet).fetch_one(db).await.unwrap();
    assert_eq!(quiet_left, 10);
    assert_eq!(owner.ok_get(&page).await, before, "the page lists the same deliveries");
    assert_eq!(forgust_server::services::webhooks::prune_deliveries(&srv.state).await.unwrap(), 0);
}

async fn main_head(srv: &TestServer, proj: i64) -> String {
    srv.state.storage.resolve(proj, "refs/heads/main").await.unwrap().unwrap()
}

/// A double click, or a close racing a merge: the MR changes state once, and
/// what it says is what git did.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_merge_request_merges_or_closes_once(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, _dev, proj, work) = setup(&srv).await;
    let url = srv.http_url("olivia", REPO);
    for b in ["twice", "race"] {
        must(git(&work, &["checkout", "-q", "-b", b, "main"]).await);
        commit_file(&work, &format!("{b}.txt"), "1\n", b).await;
        must(git(&work, &["push", "-q", &url, b]).await);
        wait_jobs(&srv.state).await;
        owner.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), json!({ "source_branch": b, "title": b })).await;
    }

    // two merges at once: one merges, the other is refused
    let path = mr_path(proj, 1);
    let before = main_head(&srv, proj).await;
    let merge = format!("{path}/merge");
    let ((s1, b1), (s2, b2)) =
        tokio::join!(owner.post(&merge, json!({ "method": "merge" })), owner.post(&merge, json!({ "method": "merge" })));
    let mut codes = [s1, s2];
    codes.sort_unstable();
    assert_eq!(codes, [200, 409], "{b1} {b2}");
    assert_eq!(owner.ok_get(&path).await["state"], "merged");
    let after = main_head(&srv, proj).await;
    let merge_commit = srv.state.storage.commit(proj, &after).await.unwrap().unwrap();
    assert_eq!(merge_commit.parents[0], before, "one merge commit on main, not two");
    let notes = owner.ok_get(&format!("{path}/notes")).await;
    let merged_notes = notes.as_array().unwrap().iter().filter(|n| n["body"].as_str().unwrap_or("").starts_with("merged into")).count();
    assert_eq!(merged_notes, 1, "{notes}");

    // a merge and a close at once: whichever wins, the other is refused
    let path = mr_path(proj, 2);
    let before = main_head(&srv, proj).await;
    let (merge, close) = (format!("{path}/merge"), format!("{path}/close"));
    let ((sm, bm), (sc, bc)) = tokio::join!(owner.post(&merge, json!({ "method": "merge" })), owner.post(&close, json!({})));
    let state = owner.ok_get(&path).await["state"].as_str().unwrap().to_string();
    match state.as_str() {
        "merged" => {
            assert_eq!((sm, sc), (200, 409), "{bm} {bc}");
            assert_ne!(main_head(&srv, proj).await, before);
        }
        "closed" => {
            assert_eq!((sm, sc), (409, 200), "{bm} {bc}");
            assert_eq!(main_head(&srv, proj).await, before, "a closed merge request did not merge");
        }
        other => panic!("{other}: {bm} {bc}"),
    }
}

/// Approvals are for the version they were given on: commits the push worker
/// has not recorded yet do not merge with them, a page showing the older
/// version cannot merge the newer commits, and reopening records what was
/// pushed while the merge request was closed.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn approvals_do_not_cover_commits_they_were_not_given_on(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, proj, work) = setup(&srv).await;
    owner
        .ok_post(
            &format!("/api/v1/projects/{proj}/approval_rules"),
            json!({ "name": "maintainers", "approvals_required": 1, "min_access_level": "maintainer" }),
        )
        .await;
    let url = srv.http_url("dave", REPO);
    must(git(&work, &["checkout", "-q", "-b", "topic"]).await);
    commit_file(&work, "topic.txt", "1\n", "topic 1").await;
    let v1 = must(git(&work, &["rev-parse", "HEAD"]).await);
    must(git(&work, &["push", "-q", &url, "topic"]).await);
    wait_jobs(&srv.state).await;
    let olivia = srv.user_id("olivia").await;
    let asked = json!({ "source_branch": "topic", "title": "Topic", "reviewer_ids": [olivia] });
    dev.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), asked).await;
    let path = mr_path(proj, 1);
    owner.ok_post(&format!("{path}/approve"), json!({})).await;
    assert_eq!(owner.ok_get(&path).await["reviewers"][0]["state"], "approved");
    assert_eq!(owner.ok_get(&format!("{path}/merge_status")).await["can_merge"], true);

    // new commits on the branch, before the push worker records them (objects
    // through a throwaway tag, the branch moved behind its back)
    commit_file(&work, "topic.txt", "2\n", "topic 2").await;
    let v2 = must(git(&work, &["rev-parse", "HEAD"]).await);
    must(git(&work, &["push", "-q", &url, "HEAD:refs/tags/side"]).await);
    wait_jobs(&srv.state).await;
    srv.state.storage.update_ref(proj, "refs/heads/topic", &v2, Some(&v1)).await.unwrap();
    let st = owner.ok_get(&format!("{path}/merge_status")).await;
    assert_eq!(st["head_sha"], v2.as_str());
    assert_eq!(st["can_merge"], false, "the approval was given on the commit before: {st}");
    // the page still shows version 1: merging is refused, and the attempt
    // records the new commits as the worker will (a version; approvals reset)
    assert_eq!(owner.post(&format!("{path}/merge"), json!({ "sha": v1 })).await.0, 409);
    let detail = owner.ok_get(&path).await;
    assert_eq!(detail["versions"].as_array().unwrap().len(), 2, "{detail}");
    assert_eq!(detail["versions"][0]["head_sha"], v2.as_str());
    assert!(detail["approvals"].as_array().unwrap().is_empty(), "{detail}");
    assert_eq!(detail["reviewers"][0]["state"], "reviewed", "not still marked as having approved: {detail}");
    owner.ok_post(&format!("{path}/approve"), json!({})).await;
    assert_eq!(owner.ok_post(&format!("{path}/merge"), json!({ "sha": v2 })).await["state"], "merged");

    // closed, pushed to, reopened: the commits are a version, approvals reset
    must(git(&work, &["checkout", "-q", "-b", "later"]).await);
    commit_file(&work, "later.txt", "1\n", "later 1").await;
    must(git(&work, &["push", "-q", &url, "later"]).await);
    wait_jobs(&srv.state).await;
    dev.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), json!({ "source_branch": "later", "title": "Later" })).await;
    let path = mr_path(proj, 2);
    owner.ok_post(&format!("{path}/approve"), json!({})).await;
    dev.ok_post(&format!("{path}/close"), json!({})).await;
    commit_file(&work, "later.txt", "2\n", "later 2").await;
    let pushed = must(git(&work, &["rev-parse", "HEAD"]).await);
    must(git(&work, &["push", "-q", &url, "later"]).await);
    wait_jobs(&srv.state).await;
    assert_eq!(owner.ok_get(&path).await["versions"].as_array().unwrap().len(), 1, "pushes skip closed merge requests");
    let reopened = dev.ok_post(&format!("{path}/reopen"), json!({})).await;
    assert_eq!(reopened["state"], "opened");
    let detail = owner.ok_get(&path).await;
    assert_eq!(detail["versions"].as_array().unwrap().len(), 2, "{detail}");
    assert_eq!(detail["versions"][0]["head_sha"], pushed.as_str());
    assert!(detail["approvals"].as_array().unwrap().is_empty(), "{detail}");
    assert_eq!(owner.ok_get(&format!("{path}/merge_status")).await["can_merge"], false);
}

/// One merge request that cannot follow a push (its target was force-pushed
/// to commits with no history in common) leaves the push's other merge
/// requests, and its pipelines and webhooks, to go on.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_merge_request_that_cannot_follow_does_not_stop_the_push(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, _dev, proj, work) = setup(&srv).await;
    let url = srv.http_url("olivia", REPO);
    must(git(&work, &["push", "-q", &url, "main:side"]).await);
    must(git(&work, &["checkout", "-q", "-b", "topic"]).await);
    commit_file(&work, "topic.txt", "1\n", "topic 1").await;
    must(git(&work, &["push", "-q", &url, "topic"]).await);
    wait_jobs(&srv.state).await;
    let mrs = format!("/api/v1/projects/{proj}/merge_requests");
    owner.ok_post(&mrs, json!({ "source_branch": "topic", "target_branch": "side", "title": "Into side" })).await;
    owner.ok_post(&mrs, json!({ "source_branch": "topic", "target_branch": "main", "title": "Into main" })).await;
    // side becomes unrelated history
    must(git(&work, &["checkout", "-q", "--orphan", "lonely"]).await);
    commit_file(&work, "lonely.txt", "x\n", "unrelated").await;
    must(git(&work, &["push", "-q", "-f", &url, "lonely:side"]).await);
    wait_jobs(&srv.state).await;

    must(git(&work, &["checkout", "-q", "topic"]).await);
    commit_file(&work, "topic.txt", "2\n", "topic 2").await;
    let head = must(git(&work, &["rev-parse", "HEAD"]).await);
    must(git(&work, &["push", "-q", &url, "topic"]).await);
    wait_jobs(&srv.state).await;
    let into_main = owner.ok_get(&format!("{mrs}/2")).await;
    assert_eq!(into_main["versions"].as_array().unwrap().len(), 2, "{into_main}");
    assert_eq!(into_main["versions"][0]["head_sha"], head.as_str());
    // the push's follow-up succeeds as a whole
    let update = forgust_server::jobs::RefUpdate { old: head.clone(), new: head.clone(), name: "refs/heads/topic".into() };
    forgust_server::services::mr::on_push(&srv.state, proj, &[update], None).await.expect("the push is followed up");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn sha256_merge_requests_merge_and_rebase(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.features.webhooks_allow_local = true).await;
    let owner = srv.user("olivia", false).await;
    let (proj, repo, work) = sha256_project(&srv, &owner, "mr256").await;
    let (hook_url, received) = webhook_listener().await;
    owner.ok_post(&format!("/api/v1/projects/{proj}/hooks"), json!({ "url": hook_url, "events": ["push"] })).await;

    must(git(&work, &["push", "-q", &srv.http_url("olivia", &repo), "main"]).await);
    wait_jobs(&srv.state).await;
    // a branch created: "before" is the null id of the repository's own format
    let pushes: Vec<Value> = received.lock().unwrap().iter().map(|(_, _, b)| serde_json::from_slice(b).unwrap()).collect();
    assert_eq!(pushes[0]["before"], "0".repeat(64));
    assert_eq!(pushes[0]["after"].as_str().unwrap().len(), 64);

    // a merge commit
    must(git(&work, &["checkout", "-q", "-b", "greeting"]).await);
    commit_file(&work, "greeting.txt", "hello\n", "add greeting").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", &repo), "greeting"]).await);
    owner.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), json!({ "source_branch": "greeting", "title": "Greeting" })).await;
    let path = mr_path(proj, 1);
    assert_eq!(owner.ok_get(&format!("{path}/diff")).await["files"][0]["new_path"], "greeting.txt");
    let st = owner.ok_get(&format!("{path}/merge_status")).await;
    assert_eq!(st["can_merge"], true, "{st}");
    let merged =
        owner.ok_post(&format!("{path}/merge"), json!({ "method": "merge", "sha": st["head_sha"], "remove_source_branch": true })).await;
    let sha = merged["merge_commit_sha"].as_str().unwrap();
    assert_eq!(sha.len(), 64);
    let c = owner.ok_get(&format!("/api/v1/projects/{proj}/repository/commits/{sha}")).await;
    assert_eq!(c["parents"].as_array().unwrap().len(), 2);

    // a rebase, main having moved on
    must(git(&work, &["fetch", "-q", &srv.http_url("olivia", &repo), "main"]).await);
    must(git(&work, &["checkout", "-q", "-b", "topic", "FETCH_HEAD"]).await);
    for i in 0..3 {
        commit_file(&work, "topic.txt", &format!("{i}\n"), &format!("topic {i}")).await;
    }
    must(git(&work, &["push", "-q", &srv.http_url("olivia", &repo), "topic"]).await);
    must(git(&work, &["checkout", "-q", "-b", "moves", "FETCH_HEAD"]).await);
    commit_file(&work, "other.txt", "x\n", "main moves").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", &repo), "moves:main"]).await);
    owner.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), json!({ "source_branch": "topic", "title": "Topic" })).await;
    let path = mr_path(proj, 2);
    let st = owner.ok_get(&format!("{path}/merge_status")).await;
    let merged = owner.ok_post(&format!("{path}/merge"), json!({ "method": "rebase", "sha": st["head_sha"] })).await;
    let new_main = merged["merge_commit_sha"].as_str().unwrap();
    let log = owner.ok_get(&format!("/api/v1/projects/{proj}/repository/commits?ref=main")).await;
    assert_eq!(log[0]["id"], new_main);
    assert_eq!(log[0]["subject"], "topic 2");
    assert_eq!(log[0]["parents"].as_array().unwrap().len(), 1);
}

// ------------------------------------------------------------------ the commits page

/// A branch of `work` from `from` with these commits, each a file of its own, pushed; opened as a
/// merge request into `into`, its number.
#[expect(clippy::too_many_arguments)]
async fn opened(
    srv: &TestServer,
    who: &Client,
    proj: i64,
    work: &std::path::Path,
    branch: &str,
    from: &str,
    commits: &[&str],
    into: &str,
) -> i64 {
    must(git(work, &["checkout", "-q", "-b", branch, from]).await);
    for (i, c) in commits.iter().enumerate() {
        commit_file(work, &format!("{branch}/{i}.txt"), c, c).await;
    }
    must(git(work, &["push", "-q", &srv.http_url("olivia", REPO), branch]).await);
    let title = format!("Title of {branch}");
    let mr = json!({ "source_branch": branch, "target_branch": into, "title": title });
    let iid = who.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), mr).await["iid"].as_i64().unwrap();
    wait_jobs(&srv.state).await;
    iid
}

/// Commits put on `main` without a merge request.
async fn push_main(srv: &TestServer, work: &std::path::Path, make: impl AsyncFn()) {
    must(git(work, &["fetch", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    must(git(work, &["checkout", "-q", "-B", "main", "FETCH_HEAD"]).await);
    make().await;
    must(git(work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&srv.state).await;
}

async fn deployed(srv: &TestServer, proj: i64, env: &str, tier: &str, iid: i64, sha: &str, status: &str) {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO environments (project_id, name, slug, tier) VALUES ($1, $2, $2, $3) ON CONFLICT (project_id, name) DO UPDATE SET tier = $3 RETURNING id",
    )
    .bind(proj)
    .bind(env)
    .bind(tier)
    .fetch_one(&srv.state.db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO deployments (project_id, iid, environment_id, ref, sha, status, finished_at) VALUES ($1, $2, $3, 'main', $4, $5, now())")
        .bind(proj)
        .bind(iid)
        .bind(id)
        .bind(sha)
        .bind(status)
        .execute(&srv.state.db)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn an_environment_says_what_runs_there_and_how_far_behind_it_is(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, _dev, proj, work) = setup(&srv).await;
    push_main(&srv, &work, async || {
        commit_file(&work, "one.md", "x", "one").await;
        must(git(&work, &["checkout", "-q", "-b", "side"]).await);
        commit_file(&work, "side.md", "x", "on the side").await;
        must(git(&work, &["checkout", "-q", "main"]).await);
        commit_file(&work, "two.md", "x", "feat!: two").await;
        must(git(&work, &["merge", "-q", "--no-ff", "side", "-m", "Merge the side"]).await);
        commit_file(&work, "three.md", "x", "three").await;
    })
    .await;
    opened(&srv, &owner, proj, &work, "feature", "main", &["not merged"], "main").await;
    let sha = async |rev: &str| git(&work, &["rev-parse", rev]).await.stdout.trim().to_string();
    let (one, side, head, feature) = (sha("main~3").await, sha("side").await, sha("main").await, sha("feature").await);
    let gone = "f".repeat(40);
    for (iid, env, tier, sha, status) in [
        // waits while another one runs
        (1, "production", "production", &one, "success"),
        (2, "production", "production", &head, "blocked"),
        (3, "staging", "staging", &head, "success"),
        (4, "review/feature", "development", &one, "success"),
        (5, "qa", "testing", &head, "failed"),
        (6, "gone", "testing", &gone, "success"),
        // the branch has it by a merge, or not yet
        (7, "eu", "production", &side, "success"),
        (8, "us", "production", &feature, "success"),
        (9, "old", "other", &one, "success"),
    ] {
        deployed(&srv, proj, env, tier, iid, sha, status).await;
    }
    sqlx::query("UPDATE deployments SET ref = 'feature' WHERE iid IN (4, 7, 8)").execute(&srv.state.db).await.unwrap();
    sqlx::query("UPDATE environments SET state = 'stopped' WHERE name = 'old'").execute(&srv.state.db).await.unwrap();

    let path = format!("/api/v1/projects/{proj}/environments");
    let list = owner.ok_get(&format!("{path}?state=all&details=true")).await;
    let env = |name: &str| list.as_array().unwrap().iter().find(|e| e["name"] == name).unwrap();
    let told = |name: &str| (env(name)["live"]["iid"].as_i64(), env(name)["last_deployment"]["iid"].as_i64(), env(name)["behind"].clone());
    let behind = |commits: i64, breaking: i64| json!({ "commits": commits, "breaking": breaking });
    assert_eq!(told("production"), (Some(1), Some(2), behind(3, 1)));
    assert_eq!(told("staging"), (Some(3), Some(3), behind(0, 0)));
    assert_eq!(told("review/feature"), (Some(4), Some(4), Value::Null), "deployed from another branch");
    assert_eq!(told("qa"), (None, Some(5), Value::Null), "nothing went through");
    assert_eq!(told("gone"), (Some(6), Some(6), Value::Null), "a commit git no longer has");
    assert_eq!(told("eu"), (Some(7), Some(7), behind(3, 1)), "what the branch has since it left");
    assert_eq!(told("us"), (Some(8), Some(8), Value::Null), "it holds what the branch does not");
    assert_eq!(told("old"), (None, Some(9), Value::Null), "stopped");
    // which ones show a branch, and whose work that is; of the others, what their newest deployment would change
    let apps: Vec<_> = list.as_array().unwrap().iter().filter(|e| e["review_app"] == true).map(|e| e["name"].clone()).collect();
    assert_eq!(apps, ["review/feature"]);
    let next = |commits: Value, breaking: i64| {
        let behind = if commits.is_null() { json!(null) } else { json!(0) };
        json!({ "can_start": false, "confirmation": null, "commits": commits, "behind": behind, "breaking": breaking, "already": null })
    };
    assert_eq!(env("production")["next"], next(json!(3), 1));
    assert_eq!(env("qa")["next"], next(json!(null), 0), "nothing runs there to compare it with");
    assert_eq!((&env("staging")["next"], &env("review/feature")["next"]), (&json!(null), &json!(null)));
    let shown = &env("review/feature")["merge_request"];
    assert_eq!(
        (&shown["title"], &shown["state"], &shown["author"]["username"]),
        (&json!("Title of feature"), &json!("opened"), &json!("olivia"))
    );
    assert!(env("us")["merge_request"].is_null(), "production shows no merge request, whatever it was deployed from");
    // the page of one says the same; the list, only when asked
    let page = owner.ok_get(&format!("{path}/{}", env("production")["id"])).await;
    assert_eq!((&page["behind"], &page["live"], &page["review_app"]), (&behind(3, 1), &json!(1), &json!(false)));
    let app = owner.ok_get(&format!("{path}/{}", env("review/feature")["id"])).await;
    assert_eq!((&app["merge_request"], &app["review_app"], &page["merge_request"]), (shown, &json!(true), &json!(null)));
    let short = owner.ok_get(&path).await;
    let bare = |e: &Value| ["behind", "next", "merge_request"].iter().all(|k| e[k].is_null());
    assert!(short.as_array().unwrap().iter().all(bare), "{short}");

    // a commit goes by its version wherever it runs, though it was deployed from the branch
    must(git(&work, &["tag", "-a", "v1.0.0", "-m", "first", "main~3"]).await);
    must(git(&work, &["tag", "stable", "main~3"]).await);
    must(git(&work, &["tag", "v2.0.0", "main"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "v1.0.0", "stable", "v2.0.0"]).await);
    let list = owner.ok_get(&format!("{path}?state=all&details=true")).await;
    let env = |name: &str| list.as_array().unwrap().iter().find(|e| e["name"] == name).unwrap();
    let named = |d: &Value| d["version"].as_str().map(str::to_string);
    assert_eq!(named(&env("production")["live"]).as_deref(), Some("v1.0.0"));
    assert_eq!(named(&env("production")["last_deployment"]).as_deref(), Some("v2.0.0"));
    assert_eq!((named(&env("staging")["live"]).as_deref(), named(&env("eu")["live"])), (Some("v2.0.0"), None));
    let page = owner.ok_get(&format!("{path}/{}", env("production")["id"])).await;
    let versions: Vec<_> = page["deployments"].as_array().unwrap().iter().map(named).collect();
    assert_eq!(versions, [Some("v2.0.0".to_string()), Some("v1.0.0".to_string())]);
    let recent = owner.ok_get(&format!("{path}/recent")).await;
    let ran = recent.as_array().unwrap().iter().find(|d| d["environment_id"] == env("staging")["id"]).unwrap();
    assert_eq!(named(ran).as_deref(), Some("v2.0.0"));

    // what waits for production says what it would take the place of
    let waits = &owner.ok_get(&format!("/api/v1/projects/{proj}/attention")).await["production"];
    assert_eq!((&waits["status"], &waits["deployment"]["iid"], &waits["live"]["iid"]), (&json!("blocked"), &json!(2), &json!(1)));
    assert_eq!((named(&waits["deployment"]).as_deref(), named(&waits["live"]).as_deref()), (Some("v2.0.0"), Some("v1.0.0")));

    // each deployment, beside the one before that went through: three commits on, the same again, back by two
    let (two, three) = (sha("main~2").await, sha("main~1").await);
    for (iid, sha, status) in [
        (10, &head, "success"),
        (11, &two, "failed"),
        (12, &head, "success"),
        (13, &two, "success"),
        (14, &side, "success"),
        (15, &three, "success"),
    ] {
        deployed(&srv, proj, "production", "production", iid, sha, status).await;
    }
    let page = owner.ok_get(&format!("{path}/{}", env("production")["id"])).await;
    let told = |b: &Value| {
        let titles: Vec<_> = b["changes"].as_array()?.iter().map(|c| c["title"].as_str().unwrap().to_string()).collect();
        Some((b["since"].as_i64()?, b["commits"].as_i64()?, b["back"].as_bool()?, b["breaking"].as_i64()?, titles))
    };
    let brought: Vec<_> =
        page["deployments"].as_array().unwrap().iter().map(|d| (d["iid"].as_i64().unwrap(), told(&d["brought"]))).collect();
    let since = |iid: i64, commits: i64, back: bool, breaking: i64, first: &[&str]| {
        Some((iid, commits, back, breaking, first.iter().map(|t| t.to_string()).collect::<Vec<_>>()))
    };
    let expected = [
        (15, since(14, 2, false, 1, &["feat!: two", "Merge the side"])),
        (14, None),
        (13, since(12, 2, true, 0, &["three", "Merge the side"])),
        (12, since(10, 0, false, 0, &[])),
        (11, None),
        (10, since(1, 3, false, 1, &["feat!: two", "three"])),
        (2, None),
        (1, None),
    ];
    assert_eq!(brought, expected, "nothing where each has something of its own (the side, and what came to the branch), nor of the first");
    let titles: Vec<_> = page["deployments"].as_array().unwrap().iter().map(|d| d["title"].clone()).collect();
    assert_eq!(titles[..3], ["Merge the side", "on the side", "feat!: two"]);
    // without a job of its own, nothing can be deployed again
    assert!(page["deployments"].as_array().unwrap().iter().all(|d| d["again"].is_null() && d["to_start"] == false), "{page}");

    // the last two weeks: what was deployed or failed, after what ran before; of those that follow the branch
    let ago = async |iid: i64, days: i32| {
        let sql = "UPDATE deployments SET finished_at = now() - make_interval(days => $2) WHERE iid = $1";
        sqlx::query(sql).bind(iid).bind(days).execute(&srv.state.db).await.unwrap();
    };
    for (iid, days) in [(1, 40), (10, 20), (11, 18), (12, 16), (13, 12), (14, 3)] {
        ago(iid, days).await;
    }
    let recent = owner.ok_get(&format!("{path}/recent")).await;
    let of = |name: &str| {
        let its = recent.as_array().unwrap().iter().filter(|d| d["environment_id"] == env(name)["id"]);
        its.map(|d| (d["iid"].as_i64().unwrap(), d["success"].as_bool().unwrap())).collect::<Vec<_>>()
    };
    assert_eq!(of("production"), [(12, true), (13, true), (14, true), (15, true)]);
    assert_eq!((of("qa"), of("staging")), (vec![(5, false)], vec![(3, true)]));
    assert_eq!((of("review/feature"), of("old")), (vec![], vec![]), "a review app, and one that was stopped");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn what_a_deployment_or_a_release_brings(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, _dev, proj, work) = setup(&srv).await;
    let start = git(&work, &["rev-parse", "main"]).await.stdout.trim().to_string();
    let merge = async |branch: &str, title: &str, commits: &[&str], method: &str| {
        let iid = opened(&srv, &owner, proj, &work, branch, "main", commits, "main").await;
        owner.ok_put(&mr_path(proj, iid), json!({ "title": title })).await;
        owner.ok_post(&format!("{}/merge", mr_path(proj, iid)), json!({ "method": method })).await;
        wait_jobs(&srv.state).await;
        iid
    };
    let docs = merge("docs", "docs: a page", &["words"], "squash").await;
    let feature = merge("feature", "feat: a thing", &["feat: a", "feat: b"], "rebase").await;
    let deps = merge("renovate/serde-1.x", "chore(deps): update serde", &["bump"], "squash").await;
    let fix = merge("fix", "fix: a thing", &["fix it"], "squash").await;
    let major = merge("dependabot/axum", "chore(deps)!: update axum to 2", &["bump axum"], "squash").await;
    push_main(&srv, &work, async || commit_file(&work, "pushed.md", "x", "straight to the branch").await).await;
    let head = git(&work, &["rev-parse", "main"]).await.stdout.trim().to_string();

    let changes = async |to: &str, not: &str| {
        let c = owner.ok_get(&format!("/api/v1/projects/{proj}/repository/graph/changes?ref={to}&not={not}")).await;
        let told: Vec<_> = c["changes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| (x["title"].as_str().unwrap().to_string(), x["merge_request"].as_i64()))
            .collect();
        (["commits", "behind", "total", "breaking"].map(|n| c[n].as_i64().unwrap()), told, c["updates"].clone())
    };
    let line = |title: &str, iid: Option<i64>| (title.to_string(), iid);
    let expected = vec![
        line("chore(deps)!: update axum to 2", Some(major)),
        line("feat: a thing", Some(feature)),
        line("fix: a thing", Some(fix)),
        line("straight to the branch", None),
        line("docs: a page", Some(docs)),
    ];
    // a merge request is one, its commits counted; what breaks is told, an update too
    assert_eq!(changes("main", &start).await, ([7, 0, 6, 1], expected.clone(), json!([deps])));
    // the other way round, what goes away
    assert_eq!(changes(&start, "main").await, ([0, 7, 6, 1], expected, json!([deps])));
    assert_eq!(changes(&head, "main").await, ([0, 0, 0, 0], vec![], json!([])));
    // each has something of its own: what comes, and how many go
    opened(&srv, &owner, proj, &work, "own", &start, &["feat: own"], "main").await;
    let (counts, told, _) = changes("own", "main").await;
    assert_eq!((counts, told), ([1, 7, 1, 0], vec![line("feat: own", None)]));
}

/// Its commits as (title, its merge request, how many commits it brought).
fn rows(graph: &Value) -> Vec<(String, Option<i64>, Option<i64>)> {
    let row = |c: &Value| (c["subject"].as_str().unwrap().to_string(), c["merge_request"].as_i64(), c["brought"].as_i64());
    graph["commits"].as_array().unwrap().iter().map(row).collect()
}

/// Its merge requests that were squashed, each with how many commits it had.
fn squashed_of(graph: &Value) -> Vec<(i64, i64)> {
    let of = |m: &Value| Some((m["iid"].as_i64()?, m["commits_count"].as_i64()?));
    graph["merge_requests"].as_array().unwrap().iter().filter_map(of).collect()
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_branch_tells_how_each_commit_came_and_where_production_is(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, _dev, proj, work) = setup(&srv).await;
    let graph = format!("/api/v1/projects/{proj}/repository/graph");
    let merge = async |iid: i64, method: &str| {
        let m = owner.ok_post(&format!("{}/merge", mr_path(proj, iid)), json!({ "method": method })).await;
        wait_jobs(&srv.state).await;
        m["merge_commit_sha"].as_str().unwrap().to_string()
    };
    let one = opened(&srv, &owner, proj, &work, "one", "main", &["one a", "one b"], "main").await;
    let two = opened(&srv, &owner, proj, &work, "two", "main", &["two a", "two b"], "main").await;
    let three = opened(&srv, &owner, proj, &work, "three", "main", &["feat: three a", "feat!: three b", "feat: three c"], "main").await;
    let merged = merge(one, "merge").await;
    let squashed = merge(two, "squash").await;
    let rebased = merge(three, "rebase").await;
    // without a merge request: a commit, and a merge
    push_main(&srv, &work, async || {
        commit_file(&work, "typo.md", "x", "docs: typo\n\nBREAKING CHANGE: not at all").await;
        must(git(&work, &["checkout", "-q", "-b", "side"]).await);
        commit_file(&work, "side.md", "x", "on the side").await;
        must(git(&work, &["checkout", "-q", "main"]).await);
        must(git(&work, &["merge", "-q", "--no-ff", "side", "-m", "Merge the side"]).await);
    })
    .await;
    // a fast-forward: the commits of the merge request themselves
    let four = opened(&srv, &owner, proj, &work, "four", "main", &["four a", "four b"], "main").await;
    let ahead = merge(four, "fast_forward").await;

    let all = owner.ok_get(&graph).await;
    let row = |title: &str, mr: Option<i64>, brought: Option<i64>| (title.to_string(), mr, brought);
    let expected = vec![
        row("four b", Some(four), None),
        row("four a", Some(four), None),
        row("Merge the side", None, Some(1)),
        row("docs: typo", None, None),
        row("feat: three c", Some(three), None),
        row("feat!: three b", Some(three), None),
        row("feat: three a", Some(three), None),
        row("Title of two", Some(two), None),
        row("Merge branch 'one' into 'main'", Some(one), Some(2)),
        row("greet the world", None, None),
        row("initial commit", None, None),
    ];
    assert_eq!(rows(&all), expected);
    assert_eq!(squashed_of(&all), [(two, 2)], "the branch has the commits of the others");
    assert_eq!((&all["head"], &all["next"], &all["ahead"]), (&json!(ahead), &json!(null), &json!(null)));
    assert_eq!((&all["branch"], &owner.ok_get(&format!("{graph}?ref={merged}")).await["branch"]), (&json!(true), &json!(false)));
    let told = all["merge_requests"].as_array().unwrap().iter().find(|m| m["iid"] == one).unwrap();
    assert_eq!(
        (&told["title"], &told["author_username"], &told["source_branch"]),
        (&json!("Title of one"), &json!("olivia"), &json!("one"))
    );
    let breaking = |g: &Value| {
        g["commits"].as_array().unwrap().iter().filter(|c| c["breaking"] == true).map(|c| c["subject"].clone()).collect::<Vec<_>>()
    };
    assert_eq!(breaking(&all), ["docs: typo", "feat!: three b"]);
    // what a merge brought, without the merges in it
    let side = &all["commits"][2]["parents"];
    let url = format!("/api/v1/projects/{proj}/repository/commits?ref={}&not={}", side[1].as_str().unwrap(), side[0].as_str().unwrap());
    let brought = owner.ok_get(&url).await;
    assert_eq!(brought.as_array().unwrap().iter().map(|c| &c["subject"]).collect::<Vec<_>>(), ["on the side"]);

    // no production: since the last release the branch has
    owner.ok_post(&format!("/api/v1/projects/{proj}/releases"), json!({ "tag_name": "v1", "ref": merged, "name": "First" })).await;
    let g = owner.ok_get(&graph).await;
    assert_eq!((&g["releases"][0]["tag"], &g["releases"][0]["commit"]), (&json!("v1"), &json!(merged)));
    assert_eq!(
        (&g["ahead"]["environment"], &g["ahead"]["release"]["name"], &g["ahead"]["commits"]),
        (&json!(null), &json!("First"), &json!(8))
    );
    assert!(g["commits"].as_array().unwrap().iter().all(|c| c["in_production"].is_null()));

    // production has the squash; its last deployment failed, and says nothing. Another one is further behind
    deployed(&srv, proj, "staging", "staging", 1, &rebased, "success").await;
    deployed(&srv, proj, "eu", "production", 2, &squashed, "success").await;
    deployed(&srv, proj, "eu", "production", 3, &ahead, "failed").await;
    deployed(&srv, proj, "us", "production", 4, &merged, "success").await;
    let g = owner.ok_get(&graph).await;
    let behind = &g["ahead"];
    assert_eq!((&behind["environment"]["name"], &behind["commits"], &behind["breaking"]), (&json!("us"), &json!(8), &json!(2)));
    assert_eq!((behind["since"].is_string(), &behind["release"]["tag"]), (true, &json!("v1")));
    let here = |g: &Value| g["commits"].as_array().unwrap().iter().filter(|c| c["in_production"] == true).count();
    assert_eq!(here(&g), 3);
    let mut envs: Vec<_> = g["environments"].as_array().unwrap().iter().map(|e| (e["name"].clone(), e["commit"].clone())).collect();
    envs.sort_by_key(|e| e.0.to_string());
    assert_eq!(envs, [(json!("eu"), json!(squashed)), (json!("staging"), json!(rebased)), (json!("us"), json!(merged))]);
    // deployed from beside the branch: what the branch has since it left
    let side = side[1].as_str().unwrap();
    deployed(&srv, proj, "us", "production", 5, side, "success").await;
    let g = owner.ok_get(&graph).await;
    assert_eq!((&g["ahead"]["environment"]["name"], &g["ahead"]["commits"], here(&g)), (&json!("eu"), &json!(7), 4));
    deployed(&srv, proj, "eu", "production", 6, side, "success").await;
    let g = owner.ok_get(&graph).await;
    assert_eq!((&g["ahead"]["commits"], here(&g)), (&json!(3), 8), "the merge of the side is not there yet");
    deployed(&srv, proj, "eu", "production", 7, &ahead, "success").await;
    deployed(&srv, proj, "us", "production", 8, &ahead, "success").await;
    assert_eq!(owner.ok_get(&graph).await["ahead"]["commits"], 0);

    // what came since somebody looked at it, from there or from beside it
    let unseen = async |seen: &str| {
        let g = owner.ok_get(&format!("{graph}?seen={seen}")).await;
        g["commits"].as_array().unwrap().iter().map(|c| c["unseen"].as_bool()).collect::<Vec<_>>()
    };
    let since = |n: usize| (0..11).map(|i| Some(i < n)).collect::<Vec<_>>();
    assert_eq!(unseen(&rebased).await, since(4));
    assert_eq!(unseen(side).await, since(3));
    assert_eq!(unseen(&"9".repeat(40)).await, [None; 11], "a commit that is gone");

    // by words, in the whole message; each still told by its merge request, whose last commit may not say them
    let found = async |q: &str| {
        let g = owner.ok_get(&format!("{graph}?q={q}")).await;
        (g["named"].clone(), rows(&g).into_iter().map(|(title, mr, _)| (title, mr)).collect::<Vec<_>>())
    };
    let one_row = |title: &str, mr: Option<i64>| vec![(title.to_string(), mr)];
    let (words, here, absent) = (json!(null), json!("here"), json!("absent"));
    assert_eq!(found("THREE%20A").await, (words.clone(), one_row("feat: three a", Some(three))));
    assert_eq!(found("not%20at%20all").await, (words.clone(), one_row("docs: typo", None)));
    assert_eq!(found("nowhere").await, (words.clone(), vec![]));
    assert_eq!(found("!2").await, (here.clone(), one_row("Title of two", Some(two))));
    assert_eq!(found("!3").await.1.len(), 3);
    assert_eq!(found("!99").await, (absent.clone(), vec![]));
    assert_eq!(found(&squashed[..8]).await, (here.clone(), one_row("Title of two", Some(two))));
    // squashed: what it was made of never came
    let was = must(git(&work, &["rev-parse", "two"]).await);
    assert_eq!(found(&was[..8]).await, (absent, vec![]));
    // a commit beside the branch: the merge that brought it
    assert_eq!(found(&side[..10]).await, (here, one_row("Merge the side", None)));
    // one commit alone of those a rebase put there is not one squashed, its last neither
    let squashed_in = async |q: &str| squashed_of(&owner.ok_get(&format!("{graph}?q={q}")).await);
    for q in ["three%20a", "three%20c", "!3", &rebased[..8], "four%20b", "Merge%20branch"] {
        assert_eq!(squashed_in(q).await, [], "{q}");
    }
    for q in ["Title%20of%20two", "!2", &squashed[..8]] {
        assert_eq!(squashed_in(q).await, [(two, 2)], "{q}");
    }

    // squashed, and the last of its page
    let chores = async |n: usize| {
        push_main(&srv, &work, async || {
            for i in 0..n {
                must(git(&work, &["commit", "-q", "--allow-empty", "-m", &format!("chore: {i}")]).await);
            }
        })
        .await
    };
    chores(32).await;
    let first = owner.ok_get(&graph).await;
    assert_eq!((&first["commits"][39]["subject"], squashed_of(&first)), (&json!("Title of two"), vec![(two, 2)]));
    // a page never ends in the middle of a rebase
    chores(1).await;
    let first = owner.ok_get(&graph).await;
    let (commits, next) = (first["commits"].as_array().unwrap(), first["next"].as_str().unwrap());
    assert_eq!((commits.len(), &commits[39]["subject"], next), (40, &json!("feat: three a"), squashed.as_str()));
    assert_eq!(squashed_of(&first), []);
    chores(1).await;
    let first = owner.ok_get(&graph).await;
    assert_eq!((first["commits"].as_array().unwrap().len(), first["next"].as_str().unwrap()), (41, squashed.as_str()));
    // nor when all but its last one had to be read on
    assert_eq!(squashed_of(&first), []);
    let second = owner.ok_get(&format!("{graph}?from={squashed}")).await;
    assert_eq!((rows(&second).len(), &second["next"], squashed_of(&second)), (4, &json!(null), vec![(two, 2)]));
    assert_eq!(owner.get(&format!("{graph}?from=main")).await.0, 400);

    // pushed in the words of a commit of the merge request that came after it: its own, that one was squashed
    push_main(&srv, &work, async || commit_file(&work, "five.md", "x", "five a").await).await;
    let five = opened(&srv, &owner, proj, &work, "five", "main", &["five a", "five b"], "main").await;
    merge(five, "squash").await;
    let (_, rows_of_five) = found("five%20a").await;
    assert!(rows_of_five.contains(&("five a".to_string(), None)), "{rows_of_five:?}");
    assert_eq!((squashed_in("Title%20of%20five").await, squashed_of(&owner.ok_get(&graph).await)), (vec![(five, 2)], vec![(five, 2)]));
    // of one commit alone, there is nothing to say
    let six = opened(&srv, &owner, proj, &work, "six", "main", &["six"], "main").await;
    merge(six, "squash").await;
    assert_eq!(squashed_of(&owner.ok_get(&graph).await), [(five, 2)]);
    // GitLab squashes beside the branch, then merges: that merge brought one commit, none of its own (an import)
    let seven = opened(&srv, &owner, proj, &work, "seven", "main", &["seven a", "seven b"], "main").await;
    push_main(&srv, &work, async || {
        must(git(&work, &["checkout", "-q", "-b", "beside"]).await);
        must(git(&work, &["merge", "-q", "--squash", "seven"]).await);
        must(git(&work, &["commit", "-q", "-m", "Title of seven"]).await);
        must(git(&work, &["checkout", "-q", "main"]).await);
        must(git(&work, &["merge", "-q", "--no-ff", "beside", "-m", "Merge seven"]).await);
    })
    .await;
    let sha = must(git(&work, &["rev-parse", "main"]).await);
    sqlx::query("UPDATE merge_requests SET state = 'merged', merge_commit_sha = $1, merged_at = now() WHERE project_id = $2 AND iid = $3")
        .bind(&sha)
        .bind(proj)
        .bind(seven)
        .execute(&srv.state.db)
        .await
        .unwrap();
    let g = owner.ok_get(&graph).await;
    assert_eq!((&rows(&g)[0], squashed_of(&g)), (&row("Merge seven", Some(seven), Some(1)), vec![(seven, 2), (five, 2)]));
    assert_eq!(squashed_in("Merge%20seven").await, [(seven, 2)]);
    // one whose first commit was on the branch already: the merge brought the other, which is its own
    let eight = opened(&srv, &owner, proj, &work, "eight", "main", &["eight a", "eight b"], "main").await;
    push_main(&srv, &work, async || {
        must(git(&work, &["merge", "-q", "--ff-only", "eight~1"]).await);
    })
    .await;
    merge(eight, "merge").await;
    let g = owner.ok_get(&graph).await;
    assert_eq!((&rows(&g)[0].1, &rows(&g)[0].2, squashed_of(&g)), (&Some(eight), &Some(1), vec![(seven, 2), (five, 2)]));

    // a private project is not there for the others
    let stranger = srv.user("sam", false).await;
    for path in ["", "/open", "/conflicts", "/blocks", "/reach?merge_request=1"] {
        assert_eq!(stranger.get(&format!("{graph}{path}")).await.0, 404, "{path}");
    }
}

/// Of a merge request of several commits, the branch has a single one: a squash made it of them all, or a
/// rebase had no other to put there. Its title does not tell which, the time it was written does.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_rebase_that_put_one_commit_is_no_squash(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, _dev, proj, work) = setup(&srv).await;
    let graph = format!("/api/v1/projects/{proj}/repository/graph");
    // a minute after one another, long before they are merged
    let minute = std::cell::Cell::new(0);
    let write = async |file: &str, title: &str| {
        minute.set(minute.get() + 1);
        let at = format!("2026-01-01T00:{:02}:00Z", minute.get());
        std::fs::write(work.join(file), title).unwrap();
        must(git(&work, &["add", file]).await);
        must(git_env(&work, &["commit", "-q", "-m", title], &[("GIT_AUTHOR_DATE", &at), ("GIT_COMMITTER_DATE", &at)]).await);
    };
    let proposed = async |branch: &str, from: &str, commits: &[&str], title: &str| {
        must(git(&work, &["checkout", "-q", "-b", branch, from]).await);
        for c in commits {
            write(&c.replace(' ', "-"), c).await;
        }
        must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), branch]).await);
        let mr = json!({ "source_branch": branch, "target_branch": "main", "title": title });
        let iid = owner.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), mr).await["iid"].as_i64().unwrap();
        wait_jobs(&srv.state).await;
        iid
    };
    // the commit it was merged as, how many it has on the branch, and how many it says were squashed: the same
    // whether that commit is found among the others, by its title, by its merge request or by its id
    let merged = async |iid: i64, how: Value| {
        let m = owner.ok_post(&format!("{}/merge", mr_path(proj, iid)), how).await;
        wait_jobs(&srv.state).await;
        let sha = m["merge_commit_sha"].as_str().unwrap();
        let said = |g: &Value| squashed_of(g).into_iter().find(|(of, _)| *of == iid).map(|(_, commits)| commits);
        let all = owner.ok_get(&graph).await;
        assert_eq!(all["commits"][0]["id"], sha);
        let title = all["commits"][0]["subject"].as_str().unwrap().to_string();
        for q in [title.replace(' ', "%20"), format!("!{iid}"), sha[..8].to_string()] {
            let g = owner.ok_get(&format!("{graph}?q={q}")).await;
            assert!(rows(&g).contains(&(title.clone(), Some(iid), None)), "{q}: {:?}", rows(&g));
            assert_eq!(said(&g), said(&all), "{q}");
        }
        (title, rows(&all).iter().filter(|(_, by, _)| *by == Some(iid)).count(), said(&all))
    };
    let is = |title: &str, here: usize, squashed: Option<i64>| (title.to_string(), here, squashed);
    let (rebase, squash) = (json!({ "method": "rebase" }), json!({ "method": "squash" }));

    // main has the first commit of one already, and the last of another
    let first = proposed("first", "main", &["first a", "first b"], "Title of first").await;
    let last = proposed("last", "main", &["last a", "last b"], "Title of last").await;
    // a branch on another one, both into main
    let under = proposed("under", "main", &["under a"], "Title of under").await;
    let over = proposed("over", "under", &["over a"], "Title of over").await;
    push_main(&srv, &work, async || {
        must(git(&work, &["cherry-pick", "first~1", "last"]).await);
        write("elsewhere", "elsewhere").await;
    })
    .await;
    assert_eq!(merged(first, rebase.clone()).await, is("first b", 1, None));
    assert_eq!(merged(last, rebase.clone()).await, is("last a", 1, None));
    assert_eq!(merged(under, rebase.clone()).await, is("under a", 1, None));
    assert_eq!(merged(over, rebase.clone()).await, is("over a", 1, None));
    // whole, under the title of its last commit
    let whole = proposed("whole", "main", &["whole a", "whole b"], "whole b").await;
    assert_eq!(merged(whole, rebase).await, is("whole b", 2, None));

    // squashed: in other words than its title's, and in those of its last commit
    let other = proposed("other", "main", &["other a", "other b"], "Title of other").await;
    assert_eq!(merged(other, json!({ "method": "squash", "message": "In other words" })).await, is("In other words", 1, Some(2)));
    let same = proposed("same", "main", &["same a", "same b"], "Title of same").await;
    assert_eq!(merged(same, json!({ "method": "squash", "message": "same b" })).await, is("same b", 1, Some(2)));
    // the same above a commit pushed in the words of its first one, which is not its own
    let above = proposed("above", "main", &["above a", "above b"], "above b").await;
    push_main(&srv, &work, async || write("pushed", "above a").await).await;
    assert_eq!(merged(above, squash).await, is("above b", 1, Some(2)));
    assert_eq!(rows(&owner.ok_get(&graph).await)[1], ("above a".to_string(), None, None));
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_branch_beside_another_one(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, _dev, proj, work) = setup(&srv).await;
    let url = srv.http_url("olivia", REPO);
    let graph = format!("/api/v1/projects/{proj}/repository/graph");
    let merge = async |iid: i64, method: &str| {
        owner.ok_post(&format!("{}/merge", mr_path(proj, iid)), json!({ "method": method })).await;
        wait_jobs(&srv.state).await;
    };
    let at = async |rev: &str| must(git(&work, &["rev-parse", rev]).await);
    // what one has that the other does not: its titles, then (how many, breaking, behind, where they part, its merge request)
    let beside = async |this: &str, that: &str| {
        let g = owner.ok_get(&format!("{graph}?ref={this}&not={that}")).await;
        let a = &g["against"];
        let stands = [&a["commits"], &a["breaking"], &a["behind"], &a["base"], &a["merge_request"]].map(Clone::clone);
        assert_eq!((&g["ahead"], &g["environments"]), (&json!(null), &json!([])), "{this} and {that}");
        (rows(&g).into_iter().map(|(title, ..)| title).collect::<Vec<_>>(), stands)
    };

    // `feat` leaves main at v1 and takes it back once; main goes on, by a merge of two commits
    let v1 = at("main").await;
    must(git(&work, &["tag", "v1"]).await);
    let feat = opened(&srv, &owner, proj, &work, "feat", "main", &["feat a"], "main").await;
    push_main(&srv, &work, async || commit_file(&work, "main.md", "1", "main b").await).await;
    let main_b = at("main").await;
    must(git(&work, &["checkout", "-q", "feat"]).await);
    must(git(&work, &["merge", "-q", "--no-ff", "main", "-m", "Merge main into feat"]).await);
    commit_file(&work, "feat/c.txt", "x", "feat!: c").await;
    must(git(&work, &["push", "-q", &url, "feat", "v1"]).await);
    let two = opened(&srv, &owner, proj, &work, "two", "main", &["two a", "two b"], "main").await;
    merge(two, "merge").await;
    deployed(&srv, proj, "eu", "production", 1, &main_b, "success").await;

    // each its own line, a merge being one commit, down to the last one both have; the same numbers both ways
    let (titles, stands) = beside("feat", "main").await;
    assert_eq!(titles, ["feat!: c", "Merge main into feat", "feat a"]);
    assert_eq!(stands, [json!(3), json!(1), json!(1), json!(v1), json!(feat)]);
    let (titles, stands) = beside("main", "feat").await;
    assert_eq!(titles, ["Merge branch 'two' into 'main'"]);
    assert_eq!(stands, [json!(1), json!(0), json!(3), json!(main_b), json!(null)], "no merge request goes that way");
    // a tag on the line: all since, and nothing the other way
    assert_eq!(beside("main", "v1").await.1, [json!(2), json!(0), json!(0), json!(v1), json!(null)]);
    assert_eq!(beside("v1", "main").await, (vec![], [json!(0), json!(0), json!(2), json!(v1), json!(null)]));
    let branch = async |that: &str| owner.ok_get(&format!("{graph}?ref=main&not={that}")).await["against"]["branch"].clone();
    assert_eq!((branch("feat").await, branch("v1").await, branch(&v1).await), (json!(true), json!(false), json!(false)));
    // two that share nothing
    must(git(&work, &["checkout", "-q", "--orphan", "pages"]).await);
    must(git(&work, &["commit", "-q", "-m", "the site"]).await);
    must(git(&work, &["push", "-q", &url, "pages"]).await);
    assert_eq!(beside("pages", "main").await, (vec!["the site".into()], [json!(1), json!(0), json!(4), json!(null), json!(null)]));

    // from the middle of a merge request that was rebased: what is over it, and nobody else's
    let three = opened(&srv, &owner, proj, &work, "three", "main", &["three a", "three b", "three c"], "main").await;
    merge(three, "rebase").await;
    push_main(&srv, &work, async || ()).await;
    let g = owner.ok_get(&format!("{graph}?ref=main&not={}", at("main~1").await)).await;
    assert_eq!((rows(&g), squashed_of(&g)), (vec![("three c".to_string(), Some(three), None)], vec![]), "its others are there, under it");
    let g = owner.ok_get(&format!("{graph}?ref=main&not={}", at("main").await)).await;
    assert_eq!((&g["commits"], &g["merge_requests"], &g["next"]), (&json!([]), &json!([]), &json!(null)));

    // page after page, as many as it says
    push_main(&srv, &work, async || {
        for i in 0..38 {
            must(git(&work, &["commit", "-q", "--allow-empty", "-m", &format!("chore: {i}")]).await);
        }
    })
    .await;
    let first = owner.ok_get(&format!("{graph}?ref=main&not=v1")).await;
    let second = owner.ok_get(&format!("{graph}?ref=main&not=v1&from={}", first["next"].as_str().unwrap())).await;
    assert_eq!((rows(&first).len(), rows(&second).len(), &second["next"], &first["against"]["commits"]), (41, 2, &json!(null), &json!(43)));

    assert_eq!(owner.get(&format!("{graph}?ref=main&not=nowhere")).await.0, 404);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn what_is_coming_into_a_branch(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, _dev, proj, work) = setup(&srv).await;
    let url = srv.http_url("olivia", REPO);
    let graph = format!("/api/v1/projects/{proj}/repository/graph");
    let start = must(git(&work, &["rev-parse", "main"]).await);

    // `base` starts here, takes main back once, and main moves again
    let base = opened(&srv, &owner, proj, &work, "base", "main", &["base a", "base b"], "main").await;
    push_main(&srv, &work, async || commit_file(&work, "main.md", "1", "main moves").await).await;
    must(git(&work, &["checkout", "-q", "base"]).await);
    must(git(&work, &["merge", "-q", "--no-ff", "main", "-m", "Merge main into base"]).await);
    commit_file(&work, "base/2.txt", "x", "feat!: base c").await;
    must(git(&work, &["push", "-q", &url, "base"]).await);
    push_main(&srv, &work, async || commit_file(&work, "main.md", "2", "main moves again").await).await;
    // on it: a layer of a stack, and one that goes into main as if it were not
    let layer = opened(&srv, &owner, proj, &work, "layer", "base", &["layer a"], "base").await;
    let by_hand = opened(&srv, &owner, proj, &work, "by-hand", "base", &["by hand a", "by hand b"], "main").await;
    // two that change the same line, each alone fine with main
    let clash = async |branch: &str| {
        must(git(&work, &["checkout", "-q", "-b", branch, "main"]).await);
        commit_file(&work, "main.md", branch, &format!("{branch} says so")).await;
        must(git(&work, &["push", "-q", &url, branch]).await);
        let mr = json!({ "source_branch": branch, "title": format!("Draft: {branch}") });
        owner.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), mr).await["iid"].as_i64().unwrap()
    };
    let (left, right) = (clash("left").await, clash("right").await);
    // without a merge request: work, a branch main already has, and one kept for good
    must(git(&work, &["checkout", "-q", "-b", "idea", "main"]).await);
    commit_file(&work, "idea.md", "x", "an idea").await;
    must(git(&work, &["push", "-q", &url, "idea", "idea~1:refs/heads/nothing-new", "idea:refs/heads/release/1"]).await);
    owner.ok_post(&format!("/api/v1/projects/{proj}/protected_branches"), json!({ "name": "release/*" })).await;
    wait_jobs(&srv.state).await;

    let open = owner.ok_get(&format!("{graph}/open")).await;
    // four into main, and the layer
    assert_eq!(open["total"], 5);
    let of =
        |iid: i64| open["merge_requests"].as_array().unwrap().iter().find(|m| m["iid"] == iid).unwrap_or_else(|| panic!("!{iid}: {open}"));
    let own = |m: &Value| m["commits"].as_array().unwrap().iter().map(|c| c["subject"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    // where its oldest commit left main, not where it took it back last; its own commits alone
    let m = of(base);
    assert_eq!(
        (own(m), &m["base"], &m["behind"]),
        (vec!["feat!: base c".into(), "base b".into(), "base a".into()], &json!(start), &json!(1))
    );
    assert_eq!((&m["breaking"], &m["on"], &m["status"]["can_merge"]), (&json!(true), &json!(null), &json!(true)));
    for (iid, commits) in [(layer, vec!["layer a"]), (by_hand, vec!["by hand b", "by hand a"])] {
        let m = of(iid);
        assert_eq!((own(m), &m["on"]), (commits.into_iter().map(String::from).collect(), &json!(base)), "!{iid}");
    }
    assert_eq!((&of(left)["draft"], &of(left)["behind"]), (&json!(true), &json!(0)));
    let branches = open["branches"].as_array().unwrap();
    assert_eq!(branches.iter().map(|b| (&b["name"], own(b))).collect::<Vec<_>>(), [(&json!("idea"), vec!["an idea".to_string()])]);

    let clashes = owner.ok_get(&format!("{graph}/conflicts")).await;
    assert_eq!(clashes, json!([{ "iids": [left, right], "files": ["main.md"] }]));

    // the five updated last, and one asked for by its number
    for i in 0..5 {
        opened(&srv, &owner, proj, &work, &format!("more-{i}"), "main", &["more"], "main").await;
    }
    let shown = async |also: &str| {
        let open = owner.ok_get(&format!("{graph}/open{also}")).await;
        let mut iids: Vec<i64> = open["merge_requests"].as_array().unwrap().iter().map(|m| m["iid"].as_i64().unwrap()).collect();
        iids.sort();
        (open["total"].as_i64().unwrap(), iids)
    };
    let (total, five) = shown("").await;
    assert_eq!((total, five.len(), five.contains(&base)), (9, 5, false));
    let (total, with) = shown(&format!("?also={base}")).await;
    assert!(with.contains(&base) && with.contains(&layer), "the one asked for, and what is stacked on it: {with:?}");
    assert_eq!((total, with.len()), (10, 7));
    // when that commit was made: where the line goes among commits it is not one of
    let made = chrono::DateTime::parse_from_rfc3339(m["base_at"].as_str().unwrap()).unwrap().timestamp();
    assert_eq!(must(git(&work, &["show", "-s", "--format=%ct", &start]).await), made.to_string());
    // only branches have something coming
    assert_eq!(owner.get(&format!("{graph}/open?ref={start}")).await.0, 404);

    // two branches that go into each other: main's way into `develop` is not coming into main
    let develop = opened(&srv, &owner, proj, &work, "develop", "main", &["develop a"], "main").await;
    let feature = opened(&srv, &owner, proj, &work, "feature", "develop", &["feature a"], "develop").await;
    push_main(&srv, &work, async || commit_file(&work, "main.md", "3", "main moves once more").await).await;
    let back = json!({ "source_branch": "main", "target_branch": "develop", "title": "Take main back" });
    let back = owner.ok_post(&format!("/api/v1/projects/{proj}/merge_requests"), back).await["iid"].as_i64().unwrap();
    let iids = shown("").await.1;
    assert!(iids.contains(&develop) && iids.contains(&feature) && !iids.contains(&back), "{iids:?}");
    // once `develop` is kept for good, what goes into it does not wait for it to land
    owner.ok_post(&format!("/api/v1/projects/{proj}/protected_branches"), json!({ "name": "develop" })).await;
    let iids = shown("").await.1;
    assert!(iids.contains(&develop) && !iids.contains(&feature), "{iids:?}");
}

/// What merging one does to the others: it is compared with the hundred updated last, however long ago it was itself.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_merge_request_says_which_ones_it_puts_in_conflict(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, _dev, proj, work) = setup(&srv).await;
    let url = srv.http_url("olivia", REPO);
    let mrs = format!("/api/v1/projects/{proj}/merge_requests");
    let opens = async |branch: &str| {
        let mr = json!({ "source_branch": branch, "target_branch": "main", "title": branch });
        owner.ok_post(&mrs, mr).await["iid"].as_i64().unwrap()
    };
    let changes = async |branch: &str, from: &str, path: &str| {
        must(git(&work, &["checkout", "-q", "-b", branch, from]).await);
        commit_file(&work, path, branch, &format!("{branch} says so")).await;
        must(git(&work, &["push", "-q", &url, branch]).await);
        opens(branch).await
    };
    // two that change the same line, one more on top of the first, and one that changes something else
    let (left, right) = (changes("left", "main", "said.md").await, changes("right", "main", "said.md").await);
    let over = changes("over", "left", "said.md").await;
    let apart = changes("apart", "main", "apart.md").await;
    wait_jobs(&srv.state).await;
    let of = async |iid: i64| {
        let found = owner.ok_get(&format!("/api/v1/projects/{proj}/repository/graph/conflicts?merge_request={iid}")).await;
        let mut iids: Vec<Vec<i64>> =
            found.as_array().unwrap().iter().map(|c| serde_json::from_value(c["iids"].clone()).unwrap()).collect();
        assert!(found.as_array().unwrap().iter().all(|c| c["files"] == json!(["said.md"])), "{found}");
        iids.sort();
        iids
    };
    assert_eq!(of(left).await, [[left, right]], "not the one that comes after it");
    assert_eq!(of(right).await, [[left, right], [right, over]]);
    assert_eq!(of(apart).await, Vec::<Vec<i64>>::new());

    // a bot rebases its own: said to whoever merges the bot's, not to whoever merges the other
    let bot = changes("renovate/lock", "main", "apart.md").await;
    wait_jobs(&srv.state).await;
    assert_eq!(of(apart).await, Vec::<Vec<i64>>::new());
    let theirs = owner.ok_get(&format!("/api/v1/projects/{proj}/repository/graph/conflicts?merge_request={bot}")).await;
    assert_eq!(theirs, json!([{ "iids": [apart, bot], "files": ["apart.md"] }]));

    // a hundred others since: it is still compared, with those among them it meets
    let names: Vec<String> = (0..100).map(|i| format!("newer-{i}")).collect();
    let refs: Vec<String> = names.iter().map(|n| format!("apart:refs/heads/{n}")).collect();
    must(git(&work, &[&["push", "-q", &url], &refs.iter().map(String::as_str).collect::<Vec<_>>()[..]].concat()).await);
    for name in &names {
        opens(name).await;
    }
    assert_eq!(of(left).await, Vec::<Vec<i64>>::new());
    owner.ok_put(&format!("{mrs}/{right}"), json!({ "title": "right again" })).await;
    assert_eq!(of(left).await, [[left, right]]);

    // merged, it puts nothing in conflict any more, and what the other one has to do is among its own checks
    wait_jobs(&srv.state).await;
    owner.ok_post(&format!("{mrs}/{right}/merge"), json!({ "method": "squash" })).await;
    assert_eq!((of(right).await, of(left).await), (vec![], vec![]));
    assert_eq!(owner.ok_get(&format!("{mrs}/{left}/merge_status")).await["conflicts"], json!(["said.md"]));
    assert_eq!(owner.get(&format!("/api/v1/projects/{proj}/repository/graph/conflicts?merge_request=999")).await.0, 404);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn how_far_a_change_got(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, _dev, proj, work) = setup(&srv).await;
    let url = srv.http_url("olivia", REPO);
    let route = format!("/api/v1/projects/{proj}/repository/graph/reach");
    let reach = async |of: &str| owner.ok_get(&format!("{route}?{of}")).await;
    let merge = async |iid: i64, method: &str| {
        let m = owner.ok_post(&format!("{}/merge", mr_path(proj, iid)), json!({ "method": method })).await;
        wait_jobs(&srv.state).await;
        must(git(&work, &["fetch", "-q", &url, "+refs/heads/*:refs/remotes/origin/*"]).await);
        m["merge_commit_sha"].as_str().unwrap().to_string()
    };
    // each environment: whether it runs it, since when, until when, by the deployment that says so
    let when = async |iid: i64| {
        let at: chrono::DateTime<chrono::Utc> =
            sqlx::query_scalar("SELECT finished_at FROM deployments WHERE iid = $1").bind(iid).fetch_one(&srv.state.db).await.unwrap();
        json!(at)
    };
    let places = |r: &Value| {
        let one =
            |e: &Value| (e["name"].as_str().unwrap().to_string(), e["here"].as_bool().unwrap(), e["since"].clone(), e["until"].clone());
        r["environments"].as_array().unwrap().iter().map(one).collect::<Vec<_>>()
    };
    let start = must(git(&work, &["rev-parse", "main"]).await);

    // open, the branch does not have it, nor any of its commits
    let first = opened(&srv, &owner, proj, &work, "first", "main", &["first a", "first b"], "main").await;
    let inner = must(git(&work, &["rev-parse", "first~1"]).await);
    assert_eq!((reach(&format!("merge_request={first}")).await, reach(&format!("commit={inner}")).await), (Value::Null, Value::Null));
    for (bad, status) in [("", 400), ("merge_request=99", 404), ("commit=nowhere", 404)] {
        assert_eq!(owner.get(&format!("{route}?{bad}")).await.0, status, "{bad}");
    }

    // merged by a merge: it, and its commits by it. Nothing else to say of a project that neither releases nor deploys
    let merged = merge(first, "merge").await;
    let r = reach(&format!("merge_request={first}")).await;
    let mr = owner.ok_get(&mr_path(proj, first)).await;
    assert_eq!((&r["branch"], &r["commit"], &r["at"]), (&json!("main"), &json!(merged), &mr["merged_at"]));
    assert_eq!((&r["environments"], &r["release"], &r["releases"]), (&json!([]), &json!(null), &json!(false)));
    assert_eq!(reach(&format!("commit={inner}")).await["commit"], json!(merged));

    // production first, then the closest to it; not the review app, nor what is stopped
    let next = opened(&srv, &owner, proj, &work, "next", "main", &["next"], "main").await;
    let next = merge(next, "squash").await;
    for (iid, env, tier, sha, status) in [
        (1, "production", "production", &start, "success"),
        (2, "qa", "testing", &start, "success"),
        (3, "staging", "staging", &start, "success"),
        (4, "staging", "staging", &merged, "success"),
        (5, "staging", "staging", &next, "success"),
        (6, "production", "production", &merged, "blocked"),
        (7, "review/first", "development", &inner, "success"),
        (8, "old", "testing", &merged, "success"),
    ] {
        deployed(&srv, proj, env, tier, iid, sha, status).await;
    }
    for change in ["UPDATE deployments SET ref = 'first' WHERE iid = 7", "UPDATE environments SET state = 'stopped' WHERE name = 'old'"] {
        sqlx::query(change).execute(&srv.state.db).await.unwrap();
    }
    let no = |name: &str| (name.to_string(), false, json!(null), json!(null));
    let since = async |name: &str, iid: i64| (name.to_string(), true, when(iid).await, json!(null));
    let until = async |name: &str, iid: i64| (name.to_string(), false, json!(null), when(iid).await);
    let of_first = async || places(&reach(&format!("merge_request={first}")).await);
    assert_eq!(of_first().await, [no("production"), since("staging", 4).await, no("qa")]);
    assert_eq!(places(&reach(&format!("commit={next}")).await), [no("production"), since("staging", 5).await, no("qa")]);
    // the one that waits there would bring the first, not the next; nobody's branch would, whatever it holds
    let coming = async |of: &str| reach(of).await["environments"][0]["next"].clone();
    let (of_first_mr, of_next) = (format!("merge_request={first}"), format!("commit={next}"));
    assert_eq!((coming(&of_first_mr).await, coming(&of_next).await), (json!("queued"), json!(null)));
    for (change, then) in [
        ("status = 'running'", json!("running")),
        ("status = 'failed'", json!("failed")),
        ("status = 'canceled'", json!(null)),
        ("status = 'running', ref = 'elsewhere'", json!(null)),
        ("tag = true", json!("running")),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE deployments SET {change} WHERE iid = 6"))).execute(&srv.state.db).await.unwrap();
        assert_eq!(coming(&of_first_mr).await, then, "{change}");
    }

    // deployed, taken back, deployed again
    deployed(&srv, proj, "production", "production", 9, &next, "success").await;
    assert_eq!(of_first().await[0], since("production", 9).await);
    deployed(&srv, proj, "production", "production", 10, &start, "success").await;
    deployed(&srv, proj, "production", "production", 11, &start, "success").await;
    assert_eq!(of_first().await[0], until("production", 10).await);
    deployed(&srv, proj, "production", "production", 12, &merged, "success").await;
    deployed(&srv, proj, "production", "production", 13, &next, "success").await;
    assert_eq!(of_first().await[0], since("production", 12).await);
    // from beside the branch: what it has is what counts
    must(git(&work, &["checkout", "-q", "-B", "hotfix", &merged]).await);
    commit_file(&work, "hotfix.md", "x", "a hotfix").await;
    must(git(&work, &["push", "-q", &url, "hotfix"]).await);
    let hotfix = must(git(&work, &["rev-parse", "hotfix"]).await);
    deployed(&srv, proj, "production", "production", 14, &hotfix, "success").await;
    assert_eq!(of_first().await[0], since("production", 12).await);
    assert_eq!(places(&reach(&format!("commit={next}")).await)[0], until("production", 14).await);

    // the first release that has it, however many came since; one still to come is not out
    let release = async |tag: &str, at: &str| {
        let body = json!({ "tag_name": tag, "ref": at, "name": format!("Release {tag}") });
        owner.ok_post(&format!("/api/v1/projects/{proj}/releases"), body).await["released_at"].clone()
    };
    release("v1", &start).await;
    assert_eq!(
        (&reach(&format!("merge_request={first}")).await["release"], &reach(&format!("commit={start}")).await["release"]["tag"]),
        (&json!(null), &json!("v1"))
    );
    owner
        .ok_post(
            &format!("/api/v1/projects/{proj}/releases"),
            json!({ "tag_name": "v99", "ref": merged, "name": "Later", "released_at": "2999-01-01T00:00:00Z" }),
        )
        .await;
    assert_eq!(reach(&format!("merge_request={first}")).await["release"], json!(null));
    let out = release("v2", &merged).await;
    for i in 3..25 {
        release(&format!("v{i}"), &next).await;
    }
    let r = reach(&format!("merge_request={first}")).await;
    assert_eq!((&r["release"], &r["releases"]), (&json!({ "tag": "v2", "name": "Release v2", "released_at": out }), &json!(true)));
    assert_eq!(reach(&format!("commit={next}")).await["release"]["tag"], json!("v3"));

    // merged into another branch, which main has not, then has
    must(git(&work, &["push", "-q", &url, &format!("{next}:refs/heads/develop")]).await);
    wait_jobs(&srv.state).await;
    let second = opened(&srv, &owner, proj, &work, "second", &next, &["second"], "develop").await;
    let squashed = merge(second, "squash").await;
    assert_eq!(reach(&format!("merge_request={second}")).await, Value::Null);
    let develop = owner
        .ok_post(
            &format!("/api/v1/projects/{proj}/merge_requests"),
            json!({ "source_branch": "develop", "target_branch": "main", "title": "Develop" }),
        )
        .await;
    wait_jobs(&srv.state).await;
    let into_main = merge(develop["iid"].as_i64().unwrap(), "merge").await;
    let r = reach(&format!("merge_request={second}")).await;
    assert_eq!((&r["commit"], &r["release"], places(&r)[0].1), (&json!(into_main), &json!(null), false));
    assert_ne!(squashed, into_main);

    // what main does not have says where it is, never where it is not yet: a hotfix that runs, a backport released
    let r = reach(&format!("commit={hotfix}")).await;
    assert_eq!((&r["commit"], &r["at"], &r["release"], &r["releases"]), (&json!(null), &json!(null), &json!(null), &json!(false)));
    assert_eq!(places(&r), [since("production", 14).await]);
    must(git(&work, &["push", "-q", &url, &format!("{start}:refs/heads/release/0.9")]).await);
    wait_jobs(&srv.state).await;
    let backport = opened(&srv, &owner, proj, &work, "backport", &start, &["first, again"], "release/0.9").await;
    let backported = merge(backport, "squash").await;
    assert_eq!(reach(&format!("merge_request={backport}")).await, Value::Null);
    let out = release("v0.9.1", &backported).await;
    deployed(&srv, proj, "production-eu", "production", 15, &backported, "success").await;
    let r = reach(&format!("merge_request={backport}")).await;
    assert_eq!((&r["commit"], &r["release"]["tag"], &r["release"]["released_at"]), (&json!(null), &json!("v0.9.1"), &out));
    assert_eq!(places(&r), [since("production-eu", 15).await]);
    // and the merge request it is the backport of is there too, by it, as are its commits
    assert_eq!(of_first().await[1], no("production-eu"));
    sqlx::query(
        "INSERT INTO merge_request_backports (merge_request_id, branch, by_label, state, opened_id)
         SELECT a.id, 'release/0.9', false, 'opened', b.id FROM merge_requests a, merge_requests b WHERE a.iid = $1 AND b.iid = $2",
    )
    .bind(first)
    .bind(backport)
    .execute(&srv.state.db)
    .await
    .unwrap();
    let both = [since("production", 12).await, since("production-eu", 15).await];
    assert_eq!(of_first().await[..2], both);
    for commit in [&inner, &merged] {
        assert_eq!(places(&reach(&format!("commit={commit}")).await)[..2], both);
    }
    assert_eq!(places(&reach(&format!("commit={next}")).await)[1], no("production-eu"));
    assert_eq!(reach(&format!("merge_request={first}")).await["release"]["tag"], json!("v2"), "the first of both");
}

// ------------------------------------------------------------------ whose turn it is

/// What each group of merge requests, or of issues, shows: its total, and its rows by number.
fn groups<const N: usize>(v: &Value, names: [&str; N], rows: &str) -> [(i64, Vec<i64>); N] {
    names.map(|g| {
        let of = v[g][rows].as_array().unwrap_or_else(|| panic!("{g}: {v}"));
        (v[g]["total"].as_i64().unwrap(), of.iter().map(|m| m["iid"].as_i64().unwrap()).collect())
    })
}

/// What a row says is next: the step, whether it is the viewer's, whose it is else, and who led there.
fn next_of(v: &Value, group: &str, rows: &str, iid: i64) -> (String, bool, Vec<String>, Vec<String>) {
    let row = v[group][rows].as_array().unwrap().iter().find(|m| m["iid"] == iid).unwrap_or_else(|| panic!("!{iid} in {group}: {v}"));
    let turn = if rows == "issues" { &row["merge_request"]["turn"] } else { &row["turn"] };
    let names = |of: &str| turn[of].as_array().unwrap().iter().map(|p| p["username"].as_str().unwrap().to_string()).collect();
    (turn["step"].as_str().unwrap().to_string(), turn["yours"].as_bool().unwrap(), names("whose"), names("people"))
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn whose_turn_it_is_on_each_merge_request(pool: sqlx::PgPool) {
    const GROUPS: [&str; 4] = ["yours", "others", "nobody", "drafts"];
    let srv = TestServer::start(pool).await;
    // Maintainers merge into main: olivia may, dave may not
    let (owner, dev, proj, work) = setup(&srv).await;
    let route = format!("/api/v1/projects/{proj}/merge_requests_by_turn");
    let olivia = srv.user_id("olivia").await;
    let names = |of: &[&str]| of.iter().map(|p| p.to_string()).collect::<Vec<_>>();
    let mine = |step: &str, people: &[&str]| (step.to_string(), true, vec![], names(people));
    let row = |step: &str, whose: &[&str], people: &[&str]| (step.to_string(), false, names(whose), names(people));

    let asked = opened(&srv, &dev, proj, &work, "asked", "main", &["asked"], "main").await;
    dev.ok_put(&mr_path(proj, asked), json!({ "reviewer_ids": [olivia] })).await;
    let alone = opened(&srv, &dev, proj, &work, "alone", "main", &["alone"], "main").await;
    let ready = opened(&srv, &owner, proj, &work, "ready", "main", &["ready"], "main").await;
    let layer = opened(&srv, &owner, proj, &work, "layer", "ready", &["layer"], "ready").await;
    owner.ok_put(&format!("{}/stack", mr_path(proj, layer)), json!({ "on_iid": ready })).await;
    let draft = opened(&srv, &dev, proj, &work, "draft", "main", &["draft"], "main").await;
    dev.ok_put(&mr_path(proj, draft), json!({ "title": "Draft: later" })).await;
    let bot = opened(&srv, &owner, proj, &work, "bot", "main", &["bot"], "main").await;
    let red = opened(&srv, &dev, proj, &work, "red", "main", &["red"], "main").await;
    let db = &srv.state.db;
    srv.user("renovate", false).await;
    let renovate = srv.user_id("renovate").await;
    sqlx::query("UPDATE users SET user_type = 'renovate_bot' WHERE id = $1").bind(renovate).execute(db).await.unwrap();
    sqlx::query("UPDATE merge_requests SET author_id = $1 WHERE iid = $2").bind(renovate).bind(bot).execute(db).await.unwrap();
    let pipeline: i64 = sqlx::query_scalar(
        "INSERT INTO ci_pipelines (project_id, iid, ref, sha, source, status, workflow, workflow_file)
         VALUES ($1, 1, 'red', $2, 'push', 'failed', 'ci', '.forgust/workflows/ci.yml') RETURNING id",
    )
    .bind(proj)
    .bind(must(git(&work, &["rev-parse", "red"]).await))
    .fetch_one(db)
    .await
    .unwrap();
    for (name, status) in [("build", "success"), ("test", "failed"), ("lint", "failed")] {
        sqlx::query(
            "INSERT INTO ci_builds (pipeline_id, project_id, name, depth, status, spec)
             VALUES ($1, $2, $3, 0, $4, jsonb_build_object('forgust_workflow', jsonb_build_object('key', $3::text)))",
        )
        .bind(pipeline)
        .bind(proj)
        .bind(name)
        .bind(status)
        .execute(db)
        .await
        .unwrap();
    }

    // olivia: the review asked of her, and her own that nothing holds back
    let hers = owner.ok_get(&route).await;
    assert_eq!(
        groups(&hers, GROUPS, "merge_requests"),
        [(2, vec![ready, asked]), (3, vec![red, layer, alone]), (1, vec![bot]), (1, vec![draft])]
    );
    let said = |v: &Value, g: &str, iid: i64| next_of(v, g, "merge_requests", iid);
    assert_eq!(said(&hers, "yours", asked), mine("review", &[]));
    assert_eq!(said(&hers, "yours", ready), mine("ready", &[]));
    assert_eq!(said(&hers, "others", layer), row("after", &[], &[]));
    assert_eq!(said(&hers, "others", alone), row("reviewer", &["dave"], &[]));
    assert_eq!(said(&hers, "others", red), row("failed", &["dave"], &[]));
    assert_eq!(said(&hers, "drafts", draft), row("draft", &["dave"], &[]));
    // a bot's waits for whoever may merge it
    assert_eq!(said(&hers, "nobody", bot), mine("ready", &[]));
    let of = |v: &Value, g: &str, iid: i64| v[g]["merge_requests"].as_array().unwrap().iter().find(|m| m["iid"] == iid).unwrap().clone();
    assert_eq!(of(&hers, "others", layer)["turn"]["after"], ready);
    let failed = &of(&hers, "others", red)["turn"]["pipeline"];
    assert_eq!(
        (&failed["iid"], &failed["status"], &failed["failed"], &failed["job"]["name"]),
        (&json!(1), &json!("failed"), &json!(2), &json!("test"))
    );
    assert_eq!((&of(&hers, "yours", asked)["author_name"], &of(&hers, "yours", asked)["notes_count"]), (&json!("dave"), &json!(0)));

    // dave: his that failed, and the one nobody was asked to look at
    let his = dev.ok_get(&route).await;
    assert_eq!(
        groups(&his, GROUPS, "merge_requests"),
        [(2, vec![red, alone]), (3, vec![ready, layer, asked]), (1, vec![bot]), (1, vec![draft])]
    );
    assert_eq!(said(&his, "yours", red), mine("failed", &[]));
    assert_eq!(said(&his, "yours", alone), mine("reviewer", &[]));
    assert_eq!(said(&his, "others", asked), row("review", &["olivia"], &[]));
    // she wrote it, she merges it; the bot's is nobody's by name
    assert_eq!(said(&his, "others", ready), row("ready", &["olivia"], &[]));
    assert_eq!(said(&his, "nobody", bot), row("ready", &[], &[]));
    // the menu counts the same reviews
    for (who, list) in [(&owner, &hers), (&dev, &his)] {
        let reviews = list["yours"]["merge_requests"].as_array().unwrap().iter().filter(|m| m["turn"]["step"] == "review").count();
        assert_eq!(who.ok_get(&format!("/api/v1/projects/{proj}/attention")).await["review_requests"], reviews);
    }

    // its page says the same, with what its merge waits for as data
    let status = dev.ok_get(&format!("{}/merge_status", mr_path(proj, asked))).await;
    assert_eq!(
        (&status["turn"]["step"], &status["turn"]["yours"], &status["turn"]["whose"][0]["username"]),
        (&json!("review"), &json!(false), &json!("olivia"))
    );
    assert_eq!(status["reasons"], json!([{ "kind": "merge_rule", "branch": "main", "may": "maintainers" }]));
    assert_eq!(status["blockers"].as_array().unwrap().len(), 1);

    // a page of one group, and the first of the others: what leaves it from there goes to them
    let page = owner.ok_get(&format!("{route}?group=others&per_page=2&page=2")).await;
    assert_eq!(groups(&page, GROUPS, "merge_requests"), [(2, vec![ready, asked]), (3, vec![alone]), (1, vec![bot]), (1, vec![draft])]);
    let found = owner.ok_get(&format!("{route}?search=Title%20of%20a")).await;
    assert_eq!(groups(&found, GROUPS, "merge_requests"), [(1, vec![asked]), (1, vec![alone]), (0, vec![]), (0, vec![])]);

    // changes requested: his to make, then hers to look at again
    owner.ok_post(&format!("{}/request_changes", mr_path(proj, asked)), json!({ "body": "Not yet" })).await;
    let his = dev.ok_get(&route).await;
    assert_eq!(said(&his, "yours", asked), mine("changes", &["olivia"]));
    assert_eq!(said(&owner.ok_get(&route).await, "others", asked), row("changes", &["dave"], &[]));
    dev.ok_post(&format!("{}/reviewers/{olivia}/rerequest", mr_path(proj, asked)), json!({})).await;
    assert_eq!(said(&owner.ok_get(&route).await, "yours", asked).0, "review");
    // approved: he may not merge it, she who reviewed it may
    owner.ok_post(&format!("{}/approve", mr_path(proj, asked)), json!({})).await;
    assert_eq!(said(&owner.ok_get(&route).await, "yours", asked), mine("ready", &[]));
    assert_eq!(said(&dev.ok_get(&route).await, "others", asked), row("ready", &["olivia"], &["olivia"]));
    // assigned to the bot's, it is hers
    owner.ok_put(&mr_path(proj, bot), json!({ "assignee_ids": [olivia] })).await;
    assert!(groups(&owner.ok_get(&route).await, GROUPS, "merge_requests")[0].1.contains(&bot));

    // an archived project: nothing is anybody's to do
    owner.ok_post(&format!("/api/v1/projects/{proj}/archive"), json!({})).await;
    assert_eq!(groups(&owner.ok_get(&route).await, GROUPS, "merge_requests")[0], (0, vec![]));

    // a Guest reads no code here, so no merge request
    let guest = srv.user("gina", false).await;
    assert_eq!(guest.get(&route).await.0, 404);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn how_far_each_issue_got(pool: sqlx::PgPool) {
    const GROUPS: [&str; 3] = ["yours", "others", "nobody"];
    let srv = TestServer::start(pool).await;
    let (owner, dev, proj, work) = setup(&srv).await;
    let base = format!("/api/v1/projects/{proj}");
    let (turns, board) = (format!("{base}/issues_by_turn"), format!("{base}/issues_board"));
    let guest = srv.user("gina", false).await;
    let org = owner.ok_get(&base).await["namespace_id"].as_i64().unwrap();
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "gina", "access_level": "guest" })).await;
    let (olivia, dave) = (srv.user_id("olivia").await, srv.user_id("dave").await);
    let issue = async |title: &str, more: Value| {
        let mut body = json!({ "title": title });
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        owner.ok_post(&format!("{base}/issues"), body).await["iid"].as_i64().unwrap()
    };
    let start = must(git(&work, &["rev-parse", "main"]).await);

    let untouched = issue("Untouched", json!({})).await;
    let taken = issue("Taken", json!({ "assignee_ids": [dave] })).await;
    let reviewed = issue("Reviewed", json!({ "assignee_ids": [dave] })).await;
    let drafted = issue("Drafted", json!({})).await;
    let secret = issue("Secret", json!({ "confidential": true })).await;
    let done = issue("Done", json!({})).await;
    let by_hand = issue("By hand", json!({})).await;
    owner.ok_put(&format!("{base}/issues/{by_hand}"), json!({ "state_event": "close" })).await;
    let closes = async |branch: &str, iid: i64, more: Value| {
        let mr = opened(&srv, &dev, proj, &work, branch, "main", &[branch], "main").await;
        let mut body = json!({ "description": format!("Closes #{iid}") });
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        dev.ok_put(&mr_path(proj, mr), body).await;
        mr
    };
    let review = closes("review", reviewed, json!({ "reviewer_ids": [olivia] })).await;
    let draft = closes("draft", drafted, json!({ "title": "Draft: soon" })).await;
    let merged = closes("merged", done, json!({})).await;
    owner.ok_post(&format!("{}/merge", mr_path(proj, merged)), json!({ "method": "squash" })).await;
    wait_jobs(&srv.state).await;
    // the branch he works on, and one whose number is not the issue's
    let branch = format!("{taken}-taken");
    must(
        git(
            &work,
            &["push", "-q", &srv.http_url("dave", REPO), &format!("main:refs/heads/{branch}"), &format!("main:refs/heads/{taken}0-other")],
        )
        .await,
    );
    wait_jobs(&srv.state).await;

    // olivia: the review that closes one; the others are his, or nobody's
    let hers = owner.ok_get(&turns).await;
    assert_eq!(groups(&hers, GROUPS, "issues"), [(1, vec![reviewed]), (2, vec![drafted, taken]), (2, vec![secret, untouched])]);
    assert_eq!((&hers["opened"], &hers["closed"], &hers["can_take"]), (&json!(5), &json!(2), &json!(true)));
    assert_eq!(next_of(&hers, "yours", "issues", reviewed), ("review".into(), true, vec![], vec![]));
    let of = |v: &Value, g: &str, iid: i64| v[g]["issues"].as_array().unwrap().iter().find(|i| i["iid"] == iid).unwrap().clone();
    let closing = &of(&hers, "yours", reviewed)["merge_request"];
    assert_eq!((&closing["iid"], &closing["author"]["username"]), (&json!(review), &json!("dave")));
    assert_eq!(
        (&of(&hers, "others", taken)["merge_request"], &of(&hers, "others", taken)["branch"]),
        (&json!(null), &json!({ "name": branch, "ahead": false }))
    );
    assert_eq!(
        (&of(&hers, "others", drafted)["merge_request"]["iid"], &of(&hers, "others", drafted)["merge_request"]["draft"]),
        (&json!(draft), &json!(true))
    );
    // dave: the one he is assigned to, and the one his draft closes
    let his = dev.ok_get(&turns).await;
    assert_eq!(groups(&his, GROUPS, "issues"), [(2, vec![drafted, taken]), (1, vec![reviewed]), (2, vec![secret, untouched])]);
    assert_eq!(next_of(&his, "others", "issues", reviewed), ("review".into(), false, vec!["olivia".into()], vec![]));
    // the page of the issue has its branch too
    assert_eq!(dev.ok_get(&format!("{base}/issues/{taken}")).await["branch"], json!({ "name": branch, "ahead": false }));
    assert_eq!(dev.ok_get(&format!("{base}/issues/{reviewed}")).await["branch"], json!(null));
    // with a commit of its own, there is something to open a merge request for
    must(git(&work, &["checkout", "-q", "-b", &branch, "main"]).await);
    commit_file(&work, "taken.txt", "taken", "taken").await;
    must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), &branch]).await);
    wait_jobs(&srv.state).await;
    assert_eq!(dev.ok_get(&format!("{base}/issues/{taken}")).await["branch"], json!({ "name": branch, "ahead": true }));
    // a guest sees neither the merge requests nor the confidential one, and takes none
    let theirs = guest.ok_get(&turns).await;
    assert_eq!(groups(&theirs, GROUPS, "issues"), [(0, vec![]), (2, vec![reviewed, taken]), (2, vec![drafted, untouched])]);
    assert!(
        theirs["others"]["issues"].as_array().unwrap().iter().all(|i| i["merge_request"].is_null() && i["branch"].is_null()),
        "{theirs}"
    );
    assert_eq!((&theirs["opened"], &theirs["can_take"]), (&json!(4), &json!(false)));

    // the board: the same for both; nothing leaves its last column without a production nor a release
    const COLUMNS: [&str; 3] = ["nobody", "in_progress", "in_review"];
    let columns = [(2, vec![secret, untouched]), (2, vec![drafted, taken]), (1, vec![reviewed])];
    for who in [&owner, &dev] {
        let b = who.ok_get(&board).await;
        assert_eq!((groups(&b, COLUMNS, "issues"), &b["merged"]), (columns.clone(), &json!(null)));
    }
    let b = guest.ok_get(&board).await;
    assert_eq!(groups(&b, ["nobody", "in_progress"], "issues"), [(2, vec![drafted, untouched]), (2, vec![reviewed, taken])]);
    assert_eq!((&b["in_review"], &b["merged"]), (&json!(null), &json!(null)));

    // a release that has none of it: merged until one has it
    let release = json!({ "tag_name": "v1", "ref": start, "name": "One" });
    owner.ok_post(&format!("{base}/releases"), release).await;
    let last = async || owner.ok_get(&board).await["merged"].clone();
    let m = last().await;
    assert_eq!((&m["until"], &m["total"]), (&json!("release"), &json!(1)));
    let card = &m["issues"][0];
    assert_eq!((&card["iid"], &card["merged_by"], &card["merged_by_title"]), (&json!(done), &json!(merged), &json!("Title of merged")));
    assert_eq!((&card["merged_by_author"]["username"], &card["environment"]), (&json!("dave"), &json!(null)));
    // the page of an issue says where it goes from there, to who reads the code
    let until = async |who: &Client| who.ok_get(&format!("{base}/issues/{taken}")).await["until"].clone();
    assert_eq!((until(&dev).await, until(&guest).await), (json!("release"), json!(null)));
    // an environment that has it, then production, then an older one back in production
    let sha = owner.ok_get(&mr_path(proj, merged)).await["merge_commit_sha"].as_str().unwrap().to_string();
    deployed(&srv, proj, "production", "production", 1, &start, "success").await;
    deployed(&srv, proj, "qa", "testing", 2, &sha, "success").await;
    let m = last().await;
    assert_eq!((&m["until"], &m["issues"][0]["environment"]), (&json!("production"), &json!("qa")));
    assert_eq!(until(&dev).await, "production");
    deployed(&srv, proj, "staging", "staging", 3, &sha, "success").await;
    assert_eq!(last().await["issues"][0]["environment"], "staging");
    deployed(&srv, proj, "production", "production", 4, &sha, "success").await;
    assert_eq!(last().await, json!({ "until": "production", "total": 0, "issues": [] }));
    deployed(&srv, proj, "production", "production", 5, &start, "success").await;
    assert_eq!(last().await["total"], 1);
    // opened again, it is not done
    owner.ok_put(&format!("{base}/issues/{done}"), json!({ "state_event": "reopen" })).await;
    let b = owner.ok_get(&board).await;
    assert_eq!((&b["merged"]["total"], &b["nobody"]["total"]), (&json!(0), &json!(3)));
    // filtered, and a few cards of each
    let few = owner.ok_get(&format!("{board}?cards=1")).await;
    assert_eq!(groups(&few, COLUMNS, "issues").map(|(total, rows)| (total, rows.len())), [(3, 1), (2, 1), (1, 1)]);
    assert_eq!(
        groups(&owner.ok_get(&format!("{board}?search=taken")).await, COLUMNS, "issues"),
        [(0, vec![]), (1, vec![taken]), (0, vec![])]
    );
}
