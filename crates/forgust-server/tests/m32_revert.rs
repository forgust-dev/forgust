//! Reverts and cherry-picks: of a merge request however it was merged, of a commit, through a merge
//! request or straight on the branch, by the page's API, `/api/v4` and the bot's `/revert`.

mod common;

use common::*;
use serde_json::{Value, json};
use std::path::PathBuf;

const REPO: &str = "acme/platform/api";

struct Setup {
    srv: TestServer,
    /// Maintainer, developer, reporter.
    owner: Client,
    dev: Client,
    rep: Client,
    base: String,
    v4: String,
    work: PathBuf,
}

async fn setup(pool: sqlx::PgPool) -> Setup {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let dev = srv.user("dave", false).await;
    let rep = srv.user("rita", false).await;
    let (_, group, proj) = org_project(&owner).await;
    for (who, level) in [("dave", "developer"), ("rita", "reporter")] {
        owner.ok_post(&format!("/api/v1/groups/{group}/members"), json!({ "username": who, "access_level": level })).await;
    }
    let work = srv.work_dir("w");
    seed_repo(&work).await;
    push(&srv, &work, &["main"]).await;
    let (base, v4) = (format!("/api/v1/projects/{proj}"), format!("/api/v4/projects/{proj}"));
    Setup { srv, owner, dev, rep, base, v4, work }
}

async fn push(srv: &TestServer, work: &std::path::Path, refs: &[&str]) {
    let url = srv.http_url("olivia", REPO);
    must(git(work, &[&["push", "-q", url.as_str()], refs].concat()).await);
    wait_jobs(&srv.state).await;
}

impl Setup {
    async fn fetch(&self, branch: &str) {
        must(git(&self.work, &["fetch", "-q", &self.srv.http_url("olivia", REPO), branch]).await);
    }

    /// A merged merge request that adds `file` in two commits.
    async fn merged(&self, file: &str, method: &str) -> i64 {
        self.fetch("main").await;
        must(git(&self.work, &["checkout", "-q", "-B", "topic", "FETCH_HEAD"]).await);
        commit_file(&self.work, file, "1\n", "one").await;
        commit_file(&self.work, file, "1\n2\n", "two").await;
        let branch = format!("add-{file}");
        push(&self.srv, &self.work, &[&format!("topic:{branch}")]).await;
        let body = json!({ "source_branch": branch, "target_branch": "main", "title": format!("feat: {file}") });
        let iid = self.dev.ok_post(&format!("{}/merge_requests", self.base), body).await["iid"].as_i64().unwrap();
        self.merge(iid, method).await;
        iid
    }

    async fn merge(&self, iid: i64, method: &str) {
        let mr = format!("{}/merge_requests/{iid}", self.base);
        let head = self.owner.ok_get(&format!("{mr}/merge_status")).await["head_sha"].clone();
        self.owner.ok_post(&format!("{mr}/merge"), json!({ "method": method, "sha": head, "remove_source_branch": true })).await;
        wait_jobs(&self.srv.state).await;
    }

    /// The files of a branch, and its last commit: message, author and id.
    async fn at(&self, branch: &str) -> (Vec<String>, String, String, String) {
        self.fetch(branch).await;
        let files = must(git(&self.work, &["ls-tree", "-r", "--name-only", "FETCH_HEAD"]).await);
        let show = async |f: &str| must(git(&self.work, &["log", "-1", &format!("--format={f}"), "FETCH_HEAD"]).await).trim().to_string();
        (files.lines().map(str::to_string).collect(), show("%B").await, show("%an <%ae> %aI").await, show("%H").await)
    }
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_merge_request_is_reverted_however_it_was_merged(pool: sqlx::PgPool) {
    let s = setup(pool).await;
    for method in ["merge", "squash", "rebase"] {
        let file = format!("{method}.txt");
        let iid = s.merged(&file, method).await;
        // another change since, which stays
        s.fetch("main").await;
        must(git(&s.work, &["checkout", "-q", "-B", "since", "FETCH_HEAD"]).await);
        commit_file(&s.work, &format!("after-{file}"), "x\n", "since").await;
        push(&s.srv, &s.work, &["since:main"]).await;

        let url = format!("{}/merge_requests/{iid}/revert", s.base);
        assert_eq!(s.rep.post(&url, json!({})).await.0, 403, "{method}: whoever can't push can't revert");
        let done = s.dev.ok_post(&url, json!({})).await;
        wait_jobs(&s.srv.state).await;
        assert_eq!(done["branch"], format!("revert/{iid}/main"), "{method}");
        let opened = done["merge_request"].as_i64().unwrap();
        let m = s.dev.ok_get(&format!("{}/merge_requests/{opened}", s.base)).await;
        assert_eq!(
            (&m["title"], &m["target_branch"], &m["author_username"]),
            (&json!(format!("Revert \"feat: {file}\"")), &json!("main"), &json!("dave")),
            "{method}: {m}"
        );
        assert!(m["description"].as_str().unwrap().contains(&format!("Reverts !{iid}")), "{method}: {m}");
        let (files, message, ..) = s.at(&format!("revert/{iid}/main")).await;
        assert!(!files.contains(&file) && files.contains(&format!("after-{file}")), "{method}: {files:?}");
        assert!(message.contains(&format!("This reverts merge request !{iid}.")), "{method}: {message}");
        let notes = s.dev.ok_get(&format!("{}/merge_requests/{iid}/notes", s.base)).await.to_string();
        assert!(notes.contains(&format!("opened !{opened}, which reverts this")), "{method}: {notes}");

        // once is enough, until it is merged: then there is nothing left to undo
        let (code, again) = s.dev.post(&url, json!({})).await;
        assert!(code == 409 && again.to_string().contains(&format!("!{opened} does it already")), "{method}: {code} {again}");
        s.merge(opened, "merge").await;
        let (code, again) = s.dev.post(&url, json!({})).await;
        assert!(code == 409 && again.to_string().contains("nothing to undo"), "{method}: {code} {again}");
    }
    assert_eq!(s.srv.audit_events("change_reverted").await.len(), 3);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_revert_in_conflict_pushes_nothing(pool: sqlx::PgPool) {
    let s = setup(pool).await;
    let iid = s.merged("a.txt", "squash").await;
    let mr = format!("{}/merge_requests/{iid}", s.base);
    s.fetch("main").await;
    must(git(&s.work, &["checkout", "-q", "-B", "since", "FETCH_HEAD"]).await);
    commit_file(&s.work, "a.txt", "1\nchanged\n", "since").await;
    push(&s.srv, &s.work, &["since:main"]).await;

    let (code, why) = s.dev.post(&format!("{mr}/revert"), json!({})).await;
    assert!(code == 409 && why.to_string().contains("it conflicts with `main` in `a.txt`: nothing was pushed"), "{code} {why}");
    // the bot says it too, with how to do it by hand
    s.dev.ok_post(&format!("{mr}/notes"), json!({ "body": "/revert" })).await;
    wait_jobs(&s.srv.state).await;
    let notes = s.dev.ok_get(&format!("{mr}/notes")).await.to_string();
    assert!(notes.contains("there are conflicts in") && notes.contains("git revert "), "{notes}");
    let branches = s.dev.ok_get(&format!("{}/repository/branches", s.base)).await.to_string();
    assert!(!branches.contains("revert/"), "{branches}");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_bot_reverts(pool: sqlx::PgPool) {
    let s = setup(pool).await;
    let iid = s.merged("a.txt", "merge").await;
    let mr = format!("{}/merge_requests/{iid}", s.base);
    let say = async |c: &Client, body: &str| {
        c.ok_post(&format!("{mr}/notes"), json!({ "body": body })).await;
        wait_jobs(&s.srv.state).await;
    };
    let count = async || s.dev.ok_get(&format!("{}/merge_requests?state=all", s.base)).await.as_array().unwrap().len();
    say(&s.rep, "/revert").await;
    say(&s.dev, "/revert main").await;
    assert_eq!(count().await, 1, "neither who can't push, nor with an argument");
    say(&s.dev, "/revert").await;
    let m = s.dev.ok_get(&format!("{}/merge_requests/2", s.base)).await;
    assert_eq!((&m["title"], &m["author_username"]), (&json!("Revert \"feat: a.txt\""), &json!("dave")), "{m}");
    // one still open has nothing to undo
    s.dev.ok_post(&format!("{}/merge_requests/2/notes", s.base), json!({ "body": "/revert" })).await;
    wait_jobs(&s.srv.state).await;
    let notes = s.dev.ok_get(&format!("{}/merge_requests/2/notes", s.base)).await.to_string();
    assert!(notes.contains("only a merged merge request can be reverted") && count().await == 2, "{notes}");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn commits_are_reverted_and_cherry_picked(pool: sqlx::PgPool) {
    let s = setup(pool).await;
    push(&s.srv, &s.work, &["main:release/1.2", "main:release/1.1"]).await;
    must(git(&s.work, &["checkout", "-q", "main"]).await);
    commit_file(&s.work, "fix.txt", "fixed\n", "fix: the till\n\nIt was shut.").await;
    must(
        git(&s.work, &["commit", "-q", "--amend", "--no-edit", "--author=Zoe <zoe@example.com>", "--date=2024-02-03T04:05:06+00:00"]).await,
    );
    push(&s.srv, &s.work, &["main"]).await;
    let sha = must(git(&s.work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let root = must(git(&s.work, &["rev-list", "--max-parents=0", "HEAD"]).await).trim().to_string();
    let commit = format!("{}/repository/commits/{sha}", s.base);
    let short = &sha[..8];

    // through a merge request: its author, its date and its message stay
    let done = s.dev.ok_post(&format!("{commit}/cherry_pick"), json!({ "branch": "release/1.2" })).await;
    let branch = format!("cherry-pick/{short}/release/1.2");
    assert_eq!(done["branch"], branch);
    let m = s.dev.ok_get(&format!("{}/merge_requests/{}", s.base, done["merge_request"])).await;
    assert_eq!((&m["title"], &m["target_branch"]), (&json!("fix: the till"), &json!("release/1.2")), "{m}");
    let (files, message, author, _) = s.at(&branch).await;
    assert!(files.contains(&"fix.txt".to_string()));
    assert_eq!(message, format!("fix: the till\n\nIt was shut.\n\n(cherry picked from commit {sha})"));
    assert_eq!(author, "Zoe <zoe@example.com> 2024-02-03T04:05:06Z");
    let done = s.dev.ok_post(&format!("{commit}/revert"), json!({ "branch": "main" })).await;
    let (files, message, author, _) = s.at(&format!("revert/{short}/main")).await;
    assert!(!files.contains(&"fix.txt".to_string()) && done["merge_request"].is_i64());
    assert_eq!(message, format!("Revert \"fix: the till\"\n\nThis reverts commit {sha}."));
    assert!(!author.contains("Zoe"), "a revert is by whoever made it: {author}");

    // what can't be
    let refused = async |url: &str, branch: &str| -> (u16, Value) { s.dev.post(url, json!({ "branch": branch })).await };
    let (code, why) = refused(&format!("{commit}/revert"), "release/1.1").await;
    assert!(code == 409 && why.to_string().contains("nothing to undo"), "{code} {why}");
    let (code, why) = refused(&format!("{commit}/cherry_pick"), "main").await;
    assert!(code == 409 && why.to_string().contains("has these changes already"), "{code} {why}");
    let (code, why) = refused(&format!("{commit}/cherry_pick"), "nope").await;
    assert!(code == 409 && why.to_string().contains("there is no branch"), "{code} {why}");
    assert_eq!(refused(&format!("{}/repository/commits/{root}/revert", s.base), "main").await.0, 400);
    assert_eq!(refused(&format!("{}/repository/commits/{}/revert", s.base, "0".repeat(40)), "main").await.0, 404);
    assert_eq!(s.rep.post(&format!("{commit}/revert"), json!({ "branch": "main" })).await.0, 403);
    assert_eq!(s.srv.audit_events("change_cherry_picked").await.len(), 1);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn straight_on_a_branch_by_the_rules_of_a_push(pool: sqlx::PgPool) {
    let s = setup(pool).await;
    push(&s.srv, &s.work, &["main:release/1.2", "main:stable"]).await;
    must(git(&s.work, &["checkout", "-q", "main"]).await);
    commit_file(&s.work, "fix.txt", "fixed\n", "fix: the till").await;
    push(&s.srv, &s.work, &["main"]).await;
    let sha = must(git(&s.work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let rule = json!({ "name": "stable", "push_access_level": "maintainer", "merge_access_level": "maintainer" });
    s.owner.ok_post(&format!("{}/protected_branches", s.base), rule).await;
    let v4 = format!("{}/repository/commits/{sha}", s.v4);
    let before = s.at("release/1.2").await.3;

    // tried first: nothing is written
    let (code, tried) = s.dev.post(&format!("{v4}/cherry_pick"), json!({ "branch": "release/1.2", "dry_run": true })).await;
    assert_eq!((code, &tried["dry_run"]), (200, &json!("success")), "{tried}");
    assert_eq!(s.at("release/1.2").await.3, before);
    let body = json!({ "branch": "release/1.2", "message": "fix: for 1.2" });
    let (code, made) = s.dev.post(&format!("{v4}/cherry_pick"), body.clone()).await;
    assert_eq!((code, &made["title"], &made["parent_ids"]), (201, &json!("fix: for 1.2"), &json!([before])), "{made}");
    assert_eq!(made["id"], s.at("release/1.2").await.3);
    // changes nothing: a 400, as GitLab's
    assert_eq!(s.dev.post(&format!("{v4}/cherry_pick"), body).await.0, 400);
    let undo = format!("{}/repository/commits/{}/revert", s.v4, made["id"].as_str().unwrap());
    assert_eq!(s.dev.post(&undo, json!({ "branch": "release/1.2" })).await.0, 201);
    assert!(!s.at("release/1.2").await.0.contains(&"fix.txt".to_string()));

    // a protected branch: only those its rule lets push; the others through a merge request
    let direct = json!({ "branch": "stable", "direct": true });
    let v1 = format!("{}/repository/commits/{sha}/cherry_pick", s.base);
    for (url, body) in [(&v1, direct.clone()), (&format!("{v4}/cherry_pick"), json!({ "branch": "stable" }))] {
        assert_eq!(s.dev.post(url, body).await.0, 403);
    }
    assert!(s.dev.ok_post(&v1, json!({ "branch": "stable" })).await["merge_request"].is_i64());
    assert!(s.owner.ok_post(&v1, direct).await["merge_request"].is_null());
    assert!(s.at("stable").await.0.contains(&"fix.txt".to_string()));
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn an_imported_fast_forward_undoes_its_own_changes(pool: sqlx::PgPool) {
    let s = setup(pool.clone()).await;
    // main went on, was merged into the topic, which main was then fast-forwarded to: the last
    // commit is a merge, whose first parent is the topic
    must(git(&s.work, &["checkout", "-q", "-b", "topic", "main"]).await);
    commit_file(&s.work, "topic.txt", "t\n", "topic").await;
    must(git(&s.work, &["checkout", "-q", "main"]).await);
    commit_file(&s.work, "other.txt", "o\n", "someone else's").await;
    must(git(&s.work, &["checkout", "-q", "topic"]).await);
    must(git(&s.work, &["merge", "-q", "--no-ff", "-m", "Merge main into topic", "main"]).await);
    let head = must(git(&s.work, &["rev-parse", "HEAD"]).await).trim().to_string();
    push(&s.srv, &s.work, &["main", "topic"]).await;
    let body = json!({ "source_branch": "topic", "target_branch": "main", "title": "feat: topic" });
    let iid = s.dev.ok_post(&format!("{}/merge_requests", s.base), body).await["iid"].as_i64().unwrap();
    push(&s.srv, &s.work, &["topic:main"]).await;
    // as an import leaves it: what it landed on is not known
    sqlx::query("UPDATE merge_requests SET state = 'merged', merge_commit_sha = $1, merged_onto = NULL WHERE iid = $2")
        .bind(&head)
        .bind(iid)
        .execute(&pool)
        .await
        .unwrap();
    s.dev.ok_post(&format!("{}/merge_requests/{iid}/revert", s.base), json!({})).await;
    let files = s.at(&format!("revert/{iid}/main")).await.0;
    assert!(!files.contains(&"topic.txt".to_string()) && files.contains(&"other.txt".to_string()), "{files:?}");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn push_rules_leave_a_way(pool: sqlx::PgPool) {
    let s = setup(pool).await;
    push(&s.srv, &s.work, &["main:release/1.2"]).await;
    // an author without a name, which git reads and does not write
    must(git(&s.work, &["checkout", "-q", "main"]).await);
    commit_file(&s.work, "fix.txt", "fixed\n", "fix: the till").await;
    let raw = must(git(&s.work, &["cat-file", "commit", "HEAD"]).await);
    let raw = raw.lines().map(|l| if l.starts_with("author ") { "author  <bot@other.org> 1700000000 +0000" } else { l });
    std::fs::write(s.work.join(".git/nameless"), raw.collect::<Vec<_>>().join("\n") + "\n").unwrap();
    let sha = must(git(&s.work, &["hash-object", "-t", "commit", "-w", "--literally", ".git/nameless"]).await).trim().to_string();
    must(git(&s.work, &["reset", "-q", "--hard", &sha]).await);
    push(&s.srv, &s.work, &["main"]).await;
    // by the name of the branch it is at, as GitLab takes it
    let (code, tried) =
        s.dev.post(&format!("{}/repository/commits/main/cherry_pick", s.v4), json!({ "branch": "release/1.2", "dry_run": true })).await;
    assert_eq!(code, 200, "{tried}");
    let pick = format!("{}/repository/commits/{sha}/cherry_pick", s.base);
    s.dev.ok_post(&pick, json!({ "branch": "release/1.2", "source_branch": "nameless" })).await;
    assert!(s.at("nameless").await.2.starts_with("bot@other.org <bot@other.org>"));

    let rules =
        json!({ "commit_message_regex": "^(feat|fix|chore): ", "branch_name_regex": "^hotfix/", "author_email_regex": "@example\\.com$" });
    s.owner.ok_put(&format!("{}/push_rule", s.base), rules).await;
    // the names Forgust gives are refused: others can be given
    let undo = format!("{}/repository/commits/{sha}/revert", s.base);
    let (code, why) = s.dev.post(&undo, json!({ "branch": "main" })).await;
    assert!(code == 403 && why.to_string().contains("does not follow the pattern"), "{code} {why}");
    let body = json!({ "branch": "main", "message": "chore: undo the till", "source_branch": "hotfix/till" });
    assert_eq!(s.dev.ok_post(&undo, body).await["branch"], "hotfix/till");
    // an author the rules refuse gives way to whoever asked
    s.dev.ok_post(&pick, json!({ "branch": "release/1.2", "source_branch": "hotfix/pick" })).await;
    let author = s.at("hotfix/pick").await.2;
    assert!(author.contains("@example.com>") && !author.contains("other.org"), "{author}");
}
