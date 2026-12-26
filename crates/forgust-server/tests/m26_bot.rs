//! ADR-0026: the Forgust bot. A Maintainer turns it on; `forgust-bot` joins
//! the project and carries out the commands written in comments
//! (`/label ~bug`), for those who could do the same from the page and those
//! `.forgust/bot.toml` adds. What it refuses, it says in a reply.

mod common;

use common::*;
use serde_json::{Value, json};

const REPO: &str = "acme/platform/api";
const BOT: &str = "forgust-bot";

/// Owner (olivia), a Developer (dave), a Reporter (rita), a pushed `main`.
async fn setup(srv: &TestServer) -> (Client, Client, Client, i64, i64, std::path::PathBuf) {
    let owner = srv.user("olivia", false).await;
    let dev = srv.user("dave", false).await;
    let rep = srv.user("rita", false).await;
    let (org, _sub, proj) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "rita", "access_level": "reporter" })).await;
    let work = srv.work_dir("bot");
    seed_repo(&work).await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&srv.state).await;
    (owner, dev, rep, org, proj, work)
}

fn names(v: &Value, key: &str) -> Vec<String> {
    let mut out: Vec<String> = v.as_array().unwrap().iter().map(|x| x[key].as_str().unwrap().to_string()).collect();
    out.sort();
    out
}

/// The bot's newest comment on `path` (an issue or a merge request).
async fn last_reply(c: &Client, path: &str) -> String {
    let notes = c.ok_get(&format!("{path}/notes")).await;
    notes
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|n| n["author_username"] == BOT && n["system"] == false)
        .map(|n| n["body"].as_str().unwrap().to_string())
        .unwrap_or_default()
}

async fn replies(c: &Client, path: &str) -> usize {
    let notes = c.ok_get(&format!("{path}/notes")).await;
    notes.as_array().unwrap().iter().filter(|n| n["author_username"] == BOT && n["system"] == false).count()
}

async fn bot_level(srv: &TestServer, proj: i64) -> Option<i16> {
    let id: Option<i64> =
        sqlx::query_scalar("SELECT id FROM users WHERE username = $1").bind(BOT).fetch_optional(&srv.state.db).await.unwrap();
    forgust_db::members::level_of(&srv.state.db, "project", proj, id?).await.unwrap()
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn commands_on_issues(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, rep, _org, proj, work) = setup(&srv).await;
    let base = format!("/api/v1/projects/{proj}");
    for l in ["bug", "needs info", "ui"] {
        owner.ok_post(&format!("{base}/labels"), json!({ "name": l })).await;
    }
    owner.ok_post(&format!("{base}/milestones"), json!({ "title": "1.0 beta" })).await;
    rep.ok_post(&format!("{base}/issues"), json!({ "title": "It crashes", "description": "" })).await;
    let issue = format!("{base}/issues/1");

    // on in a project that never chose, though not a member until it acts
    assert_eq!(owner.ok_get(&format!("{base}/bot")).await["enabled"], true);
    assert_eq!(bot_level(&srv, proj).await, None);
    owner.ok_put(&format!("{base}/bot"), json!({ "enabled": false })).await;
    assert_eq!(srv.audit_events("bot_disabled").await.len(), 1, "turned off from on");

    // off: a command is a comment like any other, and the composer offers none
    assert_eq!(rep.ok_get(&format!("{base}/bot/commands")).await, json!([]));
    assert_eq!(owner.ok_get(&format!("{base}/bot")).await["enabled"], false);
    dev.ok_post(&format!("{issue}/notes"), json!({ "body": "/close" })).await;
    assert_eq!(dev.ok_get(&issue).await["state"], "opened");
    assert_eq!(bot_level(&srv, proj).await, None);

    // Maintainers turn it on; the bot joins as a Developer
    let (code, _) = dev.put(&format!("{base}/bot"), json!({ "enabled": true })).await;
    assert_eq!(code, 403);
    let s = owner.ok_put(&format!("{base}/bot"), json!({ "enabled": true })).await;
    assert_eq!((s["enabled"].clone(), s["username"].clone(), s["config_error"].clone()), (json!(true), json!(BOT), Value::Null), "{s}");
    assert_eq!(bot_level(&srv, proj).await, Some(forgust_db::access::DEVELOPER));
    assert_eq!(srv.audit_events("bot_enabled").await.len(), 1);
    assert_eq!(s["commands"].as_array().unwrap().len(), 15, "the settings list no AI command: AI review is off");

    // what the composer suggests after a `/` (anyone who can comment asks)
    let offered = rep.ok_get(&format!("{base}/bot/commands")).await;
    assert_eq!(offered.as_array().unwrap().len(), 15, "no AI command: AI review is off");
    assert_eq!(
        offered[2],
        json!({ "name": "label", "arguments": "~label …", "description": "Add labels", "merge_request_only": false, "ai": false })
    );

    // GitLab's way of writing arguments; the comment stays as written
    let body = "Looks real.\n/label ~bug ~\"needs info\"\n/assign @rita me\n/milestone %\"1.0 beta\"";
    dev.ok_post(&format!("{issue}/notes"), json!({ "body": body })).await;
    let d = dev.ok_get(&issue).await;
    assert_eq!(names(&d["labels"], "name"), vec!["bug", "needs info"]);
    assert_eq!(names(&d["assignees"], "username"), vec!["dave", "rita"]);
    assert_eq!(d["milestone_title"], "1.0 beta");
    // what dave asked for is his own doing: rita hears of it, he does not
    for (who, n) in [(&dev, 0), (&rep, 1)] {
        assert_eq!(who.ok_get("/api/v1/user/todos").await.to_string().matches("\"assigned\"").count(), n);
        assert_eq!(who.ok_get("/api/v1/user/notifications").await.to_string().matches("assigned you").count(), n);
    }
    let notes = dev.ok_get(&format!("{issue}/notes")).await;
    let notes = notes.as_array().unwrap();
    assert!(notes.iter().any(|n| n["body"] == body && n["author_username"] == "dave"), "the comment is kept");
    // carried out by the bot: its system notes, and no reply when all went well
    assert!(
        notes
            .iter()
            .any(|n| n["system"] == true && n["author_username"] == BOT && n["body"].as_str().unwrap().starts_with("added ~\"bug\""))
    );
    assert_eq!(replies(&dev, &issue).await, 0);
    let audit = srv.audit_events("bot_command").await;
    assert_eq!(audit.len(), 3, "{audit:?}");
    let dave = srv.user_id("dave").await;
    assert!(audit.iter().all(|(kind, target, d)| kind == "bot"
        && *target == Some(proj)
        && d["by"] == dave
        && d["outcome"] == "done"
        && d["issue"] == 1));
    assert_eq!(audit[0].2["command"], "label");

    // a Reporter assigns (as on the page) but does not label; code is no command
    rep.ok_post(&format!("{issue}/notes"), json!({ "body": "/unassign @dave\n/unlabel ~bug\n```\n/close\n```\n/frobnicate" })).await;
    let d = rep.ok_get(&issue).await;
    assert_eq!(names(&d["assignees"], "username"), vec!["rita"]);
    assert_eq!(names(&d["labels"], "name"), vec!["bug", "needs info"]);
    assert_eq!(d["state"], "opened");
    let reply = last_reply(&rep, &issue).await;
    assert!(reply.starts_with("@rita "), "{reply}");
    assert!(reply.contains("- `/unlabel ~bug`: you are not allowed to run `/unlabel` here"), "{reply}");
    assert!(reply.contains("- `/frobnicate`: there is no such command"), "{reply}");
    assert!(!reply.contains("`/unassign @dave`") && reply.contains("The commands are `/assign`"), "{reply}");
    let refused: Vec<_> = srv.audit_events("bot_command").await.into_iter().filter(|(_, _, d)| d["outcome"] == "refused").collect();
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0].2["command"], "unlabel");

    // the services' refusals come back as answers; one reply per comment, and
    // the bot does not answer itself
    dev.ok_post(&format!("{issue}/notes"), json!({ "body": "/label ~nope\n/hold\n/milestone %2.0\n/assign @nobody" })).await;
    let reply = last_reply(&dev, &issue).await;
    for says in [
        "`/label ~nope`: no label `nope` in this project",
        "`/hold`: `/hold` works on merge requests only",
        "`/milestone %2.0`: there is no milestone `2.0`",
        "`/assign @nobody`: there is no user `nobody`",
    ] {
        assert!(reply.contains(says), "{says}: {reply}");
    }
    assert_eq!(replies(&dev, &issue).await, 2);
    // lines that only look like commands get no answer
    dev.ok_post(&format!("{issue}/notes"), json!({ "body": "/tmp is full on the runner\n/shrug" })).await;
    assert_eq!(replies(&dev, &issue).await, 2);

    // an answer to an internal comment is internal
    rep.ok_post(&format!("{issue}/notes"), json!({ "body": "/close\n/label ~ui", "internal": true })).await;
    let notes = rep.ok_get(&format!("{issue}/notes")).await;
    let last = notes.as_array().unwrap().iter().rev().find(|n| n["author_username"] == BOT && n["system"] == false).unwrap().clone();
    assert_eq!(last["internal"], true, "{last}");
    // (rita wrote the issue: she closes it)
    assert_eq!(rep.ok_get(&issue).await["state"], "closed");
    dev.ok_post(&format!("{issue}/notes"), json!({ "body": "/reopen\n/remove_milestone\n/unassign" })).await;
    let d = dev.ok_get(&issue).await;
    assert_eq!((d["state"].clone(), d["milestone_title"].clone()), (json!("opened"), Value::Null));
    assert!(d["assignees"].as_array().unwrap().is_empty());

    // the project's rules, from the default branch: authors label their own
    // issues, nobody closes by command
    commit_file(&work, ".forgust/bot.toml", "[commands.label]\nallow = [\"author\"]\n\n[commands.close]\nenabled = false\n", "bot rules")
        .await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&srv.state).await;
    rep.ok_post(&format!("{issue}/notes"), json!({ "body": "/label ~ui\n/unlabel ~bug" })).await;
    assert_eq!(names(&rep.ok_get(&issue).await["labels"], "name"), vec!["bug", "needs info", "ui"]);
    assert!(last_reply(&rep, &issue).await.contains("not allowed to run `/unlabel`"));
    owner.ok_post(&format!("{issue}/notes"), json!({ "body": "/close" })).await;
    assert_eq!(owner.ok_get(&issue).await["state"], "opened");
    assert!(last_reply(&owner, &issue).await.contains("`/close` is turned off in this project (`.forgust/bot.toml`)"));
    assert!(!names(&rep.ok_get(&format!("{base}/bot/commands")).await, "name").contains(&"close".to_string()));

    // rules that cannot be read: nothing runs, and the reply says why
    commit_file(&work, ".forgust/bot.toml", "[commands.lable]\nallow = [\"author\"]\n", "typo").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&srv.state).await;
    dev.ok_post(&format!("{issue}/notes"), json!({ "body": "/unlabel" })).await;
    assert_eq!(names(&dev.ok_get(&issue).await["labels"], "name"), vec!["bug", "needs info", "ui"]);
    let reply = last_reply(&dev, &issue).await;
    assert!(reply.contains("no command was run") && reply.contains("no `/lable` command"), "{reply}");
    assert!(owner.ok_get(&format!("{base}/bot")).await["config_error"].as_str().unwrap().contains("lable"));

    // off again: the bot leaves, comments are comments
    let n = replies(&dev, &issue).await;
    owner.ok_put(&format!("{base}/bot"), json!({ "enabled": false })).await;
    assert_eq!(bot_level(&srv, proj).await, None);
    dev.ok_post(&format!("{issue}/notes"), json!({ "body": "/unlabel" })).await;
    assert_eq!(replies(&dev, &issue).await, n);
    assert_eq!(srv.audit_events("bot_disabled").await.len(), 2);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn commands_on_merge_requests(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, rep, _org, proj, work) = setup(&srv).await;
    let base = format!("/api/v1/projects/{proj}");
    owner.ok_put(&format!("{base}/bot"), json!({ "enabled": true })).await;
    owner.ok_post(&format!("{base}/labels"), json!({ "name": "bug" })).await;
    // only Maintainers merge into main
    owner
        .ok_post(
            &format!("{base}/protected_branches"),
            json!({ "name": "main", "push_access_level": "maintainer", "merge_access_level": "maintainer" }),
        )
        .await;

    // a merge request that hands everyone `/label`: its own rules do not count
    must(git(&work, &["checkout", "-q", "-b", "feature/a"]).await);
    commit_file(&work, ".forgust/bot.toml", "[commands.label]\nallow = [\"anyone\"]\n", "let everyone label").await;
    must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), "feature/a"]).await);
    wait_jobs(&srv.state).await;
    dev.ok_post(&format!("{base}/merge_requests"), json!({ "source_branch": "feature/a", "title": "A" })).await;
    let mr = format!("{base}/merge_requests/1");
    rep.ok_post(&format!("{mr}/notes"), json!({ "body": "/label ~bug" })).await;
    assert!(dev.ok_get(&mr).await["labels"].as_array().unwrap().is_empty());
    assert!(last_reply(&rep, &mr).await.contains("not allowed to run `/label`"));

    // triage, by its author
    dev.ok_post(&format!("{mr}/notes"), json!({ "body": "/label bug\n/cc @olivia\n/assign\n/hold" })).await;
    let d = dev.ok_get(&mr).await;
    assert_eq!(names(&d["labels"], "name"), vec!["bug"]);
    assert_eq!(names(&d["reviewers"], "username"), vec!["olivia"]);
    assert_eq!(names(&d["assignees"], "username"), vec!["dave"]);
    assert_eq!(replies(&dev, &mr).await, 1, "only rita's refusal so far");

    // on hold: it does not merge, whoever asks
    let status = owner.ok_get(&format!("{mr}/merge_status")).await;
    assert_eq!(status["can_merge"], false);
    assert!(status["blockers"].to_string().contains("put on hold by @dave"), "{status}");
    // (`/merge` then waits for the hold to be lifted, as for any other check:
    // canceled here, to see each step)
    owner.ok_post(&format!("{mr}/notes"), json!({ "body": "/merge" })).await;
    assert_eq!(owner.ok_get(&mr).await["state"], "opened");
    assert!(dev.ok_get(&format!("{mr}/notes")).await.to_string().contains("set auto-merge"));
    owner.delete(&format!("{mr}/auto_merge")).await;
    dev.ok_post(&format!("{mr}/notes"), json!({ "body": "/hold" })).await;
    assert!(last_reply(&dev, &mr).await.contains("already on hold"));
    dev.ok_post(&format!("{mr}/notes"), json!({ "body": "/unhold" })).await;
    let notes = dev.ok_get(&format!("{mr}/notes")).await.to_string();
    assert!(notes.contains("put this merge request on hold") && notes.contains("took this merge request off hold"));
    // the bot turned off lifts its holds: nobody could `/unhold` them
    dev.ok_post(&format!("{mr}/notes"), json!({ "body": "/hold" })).await;
    owner.ok_put(&format!("/api/v1/projects/{proj}/bot"), json!({ "enabled": false })).await;
    let status = owner.ok_get(&format!("{mr}/merge_status")).await;
    assert!(!status["blockers"].to_string().contains("on hold"), "{status}");
    assert!(dev.ok_get(&format!("{mr}/notes")).await.to_string().contains("the Forgust bot was turned off"));
    owner.ok_put(&format!("/api/v1/projects/{proj}/bot"), json!({ "enabled": true })).await;

    // `/rebase`, `/retest` and `/merge` run as the commenter, with their rights
    must(git(&work, &["checkout", "-q", "main"]).await);
    commit_file(&work, "main.txt", "m\n", "main moves").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&srv.state).await;
    assert_eq!(owner.ok_get(&format!("{mr}/merge_status")).await["fast_forward"], false);
    rep.ok_post(&format!("{mr}/notes"), json!({ "body": "/rebase\n/merge" })).await;
    let reply = last_reply(&rep, &mr).await;
    assert!(reply.contains("`/rebase`:") && reply.contains("`/merge`: you are not allowed to merge into `main`"), "{reply}");
    dev.ok_post(&format!("{mr}/notes"), json!({ "body": "/rebase\n/retest" })).await;
    wait_jobs(&srv.state).await;
    assert_eq!(dev.ok_get(&format!("{mr}/merge_status")).await["fast_forward"], true);
    assert!(last_reply(&dev, &mr).await.contains("`/retest`: no pipeline ran for the latest commit"));
    dev.ok_post(&format!("{mr}/notes"), json!({ "body": "/merge" })).await;
    assert!(last_reply(&dev, &mr).await.contains("`/merge`: you are not allowed to merge into `main`"));
    assert_eq!(dev.ok_get(&mr).await["state"], "opened");

    // no merge train here: `/merge` merges once every check passes, as the
    // person who wrote it
    owner.ok_post(&format!("{mr}/notes"), json!({ "body": "LGTM\n/merge" })).await;
    wait_jobs(&srv.state).await;
    let d = owner.ok_get(&mr).await;
    assert_eq!(d["state"], "merged", "{}", last_reply(&owner, &mr).await);
    assert_eq!(d["merged_by"], srv.user_id("olivia").await);
    // and the rules it brought apply from now on
    dev.ok_post(&format!("{base}/merge_requests"), json!({ "source_branch": "feature/a", "title": "A again" })).await;
    let outcomes: Vec<String> = srv
        .audit_events("bot_command")
        .await
        .iter()
        .map(|(_, _, d)| format!("{} {}", d["command"].as_str().unwrap(), d["outcome"].as_str().unwrap()))
        .collect();
    assert!(outcomes.contains(&"merge done".to_string()) && outcomes.contains(&"merge refused".to_string()), "{outcomes:?}");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn groups_turn_it_on_for_their_projects(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, _rep, org, proj, _work) = setup(&srv).await;
    let (code, _) = dev.put(&format!("/api/v1/groups/{org}/bot"), json!({ "enabled": true })).await;
    assert_eq!(code, 403);
    let s = owner.ok_put(&format!("/api/v1/groups/{org}/bot"), json!({ "enabled": true })).await;
    assert_eq!((s["enabled"].clone(), s["turned_on"].clone()), (json!(true), json!(1)), "{s}");
    assert_eq!(owner.ok_get(&format!("/api/v1/projects/{proj}/bot")).await["enabled"], true);
    // new projects below it too; a project that chose keeps its choice
    owner.ok_put(&format!("/api/v1/projects/{proj}/bot"), json!({ "enabled": false })).await;
    let web = owner.ok_post("/api/v1/projects", json!({ "name": "Web", "path": "web", "namespace_id": org })).await["id"].as_i64().unwrap();
    assert_eq!(owner.ok_get(&format!("/api/v1/projects/{web}/bot")).await["enabled"], true);
    assert_eq!(bot_level(&srv, web).await, Some(forgust_db::access::DEVELOPER));
    let s = owner.ok_put(&format!("/api/v1/groups/{org}/bot"), json!({ "enabled": true })).await;
    assert_eq!(s["turned_on"], 0);
    assert_eq!(owner.ok_get(&format!("/api/v1/projects/{proj}/bot")).await["enabled"], false);
    assert_eq!(srv.audit_events("bot_group_default").await.len(), 2);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn an_instance_can_do_without(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.bot.enabled = false).await;
    let (owner, _dev, _rep, org, proj, _work) = setup(&srv).await;
    assert_eq!(owner.ok_get(&format!("/api/v1/projects/{proj}/bot")).await["available"], false);
    let (code, v) = owner.put(&format!("/api/v1/projects/{proj}/bot"), json!({ "enabled": true })).await;
    assert_eq!(code, 409, "{v}");
    let s = owner.ok_put(&format!("/api/v1/groups/{org}/bot"), json!({ "enabled": false })).await;
    assert_eq!(s["available"], false, "{s}");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn labels_on_merge_requests(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, _rep, _org, proj, work) = setup(&srv).await;
    let base = format!("/api/v1/projects/{proj}");
    owner.ok_put(&format!("{base}/bot"), json!({ "enabled": true })).await;
    let rules = "[labels.paths]\ndocs = [\"*.md\", \"/docs/\"]\ncode = [\"/src/\"]\n\n[labels.size]\n\n[labels.title]\nfix = \"bug\"\nfeat = \"feature\"\n";
    commit_file(&work, ".forgust/bot.toml", rules, "label rules").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&srv.state).await;
    let s = owner.ok_get(&format!("{base}/bot")).await;
    assert_eq!(s["label_rules"], json!({ "paths": 2, "size": true, "title": 2 }), "{s}");

    // opened: by its paths, its size and its title; the labels are made
    must(git(&work, &["checkout", "-q", "-b", "feature/docs"]).await);
    commit_file(&work, "docs/guide.md", "# Guide\n\nRead me.\n", "a guide").await;
    must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), "feature/docs"]).await);
    wait_jobs(&srv.state).await;
    dev.ok_post(&format!("{base}/merge_requests"), json!({ "source_branch": "feature/docs", "title": "Draft: fix(docs): a guide" })).await;
    let mr = format!("{base}/merge_requests/1");
    assert_eq!(names(&dev.ok_get(&mr).await["labels"], "name"), vec!["bug", "docs", "size/XS"]);
    assert_eq!(names(&dev.ok_get(&format!("{base}/labels")).await, "name"), vec!["bug", "docs", "size/XS"]);
    let notes = dev.ok_get(&format!("{mr}/notes")).await;
    assert!(notes.as_array().unwrap().iter().any(|n| n["system"] == true && n["author_username"] == BOT), "{notes}");
    let audit = srv.audit_events("bot_labels").await;
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(audit[0].2, json!({ "merge_request": 1, "added": ["bug", "docs", "size/XS"], "removed": [] }));

    // a label taken off by hand stays off; a push brings the new size and paths
    owner.ok_post(&format!("{base}/labels"), json!({ "name": "mine" })).await;
    dev.ok_put(&format!("{mr}/labels"), json!({ "labels": ["bug", "size/XS", "mine"] })).await;
    let code: String = (0..40).map(|i| format!("// line {i}\n")).collect();
    commit_file(&work, "src/more.rs", &code, "more code").await;
    must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), "feature/docs"]).await);
    wait_jobs(&srv.state).await;
    assert_eq!(names(&dev.ok_get(&mr).await["labels"], "name"), vec!["bug", "code", "mine", "size/M"]);

    // another title: its label goes with the old type; a title of no type has none
    dev.ok_put(&mr, json!({ "title": "feat: a guide" })).await;
    assert_eq!(names(&dev.ok_get(&mr).await["labels"], "name"), vec!["code", "feature", "mine", "size/M"]);
    dev.ok_put(&mr, json!({ "title": "A guide" })).await;
    assert_eq!(names(&dev.ok_get(&mr).await["labels"], "name"), vec!["code", "mine", "size/M"]);
    // nothing changes: nothing is done
    let n = srv.audit_events("bot_labels").await.len();
    dev.ok_put(&mr, json!({ "description": "More." })).await;
    dev.ok_put(&mr, json!({ "title": "The guide" })).await;
    assert_eq!(srv.audit_events("bot_labels").await.len(), n);

    // the rules are the target branch's: a merge request cannot bring its own
    must(git(&work, &["checkout", "-q", "-b", "feature/rules", "main"]).await);
    commit_file(&work, ".forgust/bot.toml", "[labels.title]\nfix = \"urgent\"\n", "my rules").await;
    must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), "feature/rules"]).await);
    wait_jobs(&srv.state).await;
    dev.ok_post(&format!("{base}/merge_requests"), json!({ "source_branch": "feature/rules", "title": "fix: rules" })).await;
    assert_eq!(names(&dev.ok_get(&format!("{base}/merge_requests/2")).await["labels"], "name"), vec!["bug", "size/XS"]);

    // a label a person put on stays theirs, even once a rule asked for it too
    dev.ok_put(&format!("{mr}/labels"), json!({ "labels": ["bug", "code", "mine", "size/M"] })).await;
    dev.ok_put(&mr, json!({ "title": "fix: the guide" })).await;
    dev.ok_put(&mr, json!({ "title": "The guide" })).await;
    assert_eq!(names(&dev.ok_get(&mr).await["labels"], "name"), vec!["bug", "code", "mine", "size/M"]);

    // off: merge requests are left alone
    owner.ok_put(&format!("{base}/bot"), json!({ "enabled": false })).await;
    dev.ok_put(&mr, json!({ "title": "feat: the guide" })).await;
    assert_eq!(names(&dev.ok_get(&mr).await["labels"], "name"), vec!["bug", "code", "mine", "size/M"]);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn reviewers_on_merge_requests(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, _rep, org, proj, work) = setup(&srv).await;
    let base = format!("/api/v1/projects/{proj}");
    for name in ["amy", "bob", "cyd"] {
        srv.user(name, false).await;
        owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": name, "access_level": "developer" })).await;
    }
    owner.ok_put(&format!("{base}/bot"), json!({ "enabled": true })).await;
    assert_eq!(owner.ok_get(&format!("{base}/bot")).await["reviewers"], false);
    // docs belong to amy; everything else goes round the group, bob being away
    commit_file(&work, "CODEOWNERS", "/docs/ @amy\n", "owners").await;
    commit_file(&work, ".forgust/bot.toml", "[reviewers]\nfrom = [\"@acme\"]\naway = [\"@bob\"]\n", "reviewer rules").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&srv.state).await;
    assert_eq!(owner.ok_get(&format!("{base}/bot")).await["reviewers"], true);

    let mut n = 0;
    let mut open = async |file: &str, title: &str, extra: Value| -> String {
        n += 1;
        let branch = format!("feature/r{n}");
        must(git(&work, &["checkout", "-q", "-b", &branch, "main"]).await);
        commit_file(&work, file, "x\n", title).await;
        must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), &branch]).await);
        wait_jobs(&srv.state).await;
        let mut body = json!({ "source_branch": branch, "title": title });
        body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        dev.ok_post(&format!("{base}/merge_requests"), body).await;
        format!("{base}/merge_requests/{n}")
    };
    let reviewers = async |mr: &str| names(&dev.ok_get(mr).await["reviewers"], "username");

    // the code owner of what changed, asked by the bot
    let mr = open("docs/a.md", "Docs", json!({})).await;
    assert_eq!(reviewers(&mr).await, vec!["amy"]);
    let notes = dev.ok_get(&format!("{mr}/notes")).await;
    assert!(notes.as_array().unwrap().iter().any(|n| n["author_username"] == BOT && n["body"] == "requested review from @amy"), "{notes}");
    let audit = srv.audit_events("bot_reviewers").await;
    assert_eq!(audit[0].2, json!({ "merge_request": 1, "reviewers": ["amy"], "code_owners": ["amy"] }));

    // no owner: each in turn (never the author, nor who is away); amy had hers
    let mut asked = Vec::new();
    for i in 0..4 {
        let mr = open(&format!("src/f{i}.rs"), &format!("Code {i}"), json!({})).await;
        asked.extend(reviewers(&mr).await);
    }
    assert_eq!(asked, vec!["cyd", "olivia", "amy", "cyd"]);

    // a draft waits until it is ready; once only: a reviewer taken off stays off
    let mr = open("src/draft.rs", "Draft: later", json!({})).await;
    assert!(reviewers(&mr).await.is_empty());
    dev.ok_put(&mr, json!({ "title": "Later" })).await;
    assert_eq!(reviewers(&mr).await, vec!["olivia"]);
    dev.ok_put(&mr, json!({ "reviewer_ids": [] })).await;
    dev.ok_put(&mr, json!({ "draft": true })).await;
    dev.ok_put(&mr, json!({ "draft": false })).await;
    assert!(reviewers(&mr).await.is_empty());

    // whoever the author asked counts: nobody is added
    let cyd = srv.user_id("cyd").await;
    let mr = open("src/own.rs", "Own choice", json!({ "draft": true })).await;
    dev.ok_put(&mr, json!({ "reviewer_ids": [cyd] })).await;
    dev.ok_put(&mr, json!({ "draft": false })).await;
    assert_eq!(reviewers(&mr).await, vec!["cyd"]);

    // two of them, the fewest open reviews first: bob (back) has none, olivia 1, amy 2, cyd 3
    commit_file(
        &work,
        ".forgust/bot.toml",
        "[reviewers]\ncount = 2\ncode_owners = false\nfrom = [\"@acme\"]\npick = \"least_loaded\"\n",
        "by load",
    )
    .await;
    must(git(&work, &["checkout", "-q", "main"]).await);
    must(git(&work, &["merge", "-q", "--ff-only", "feature/r7"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&srv.state).await;
    let mr = open("docs/b.md", "By load", json!({})).await;
    assert_eq!(reviewers(&mr).await, vec!["bob", "olivia"]);
}

/// Titles of the commits `branch` has and `base` has not, oldest first, as pushed.
async fn commits(srv: &TestServer, work: &std::path::Path, base: &str, branch: &str) -> Vec<String> {
    must(git(work, &["fetch", "-q", &srv.http_url("olivia", REPO), "+refs/heads/*:refs/remotes/origin/*"]).await);
    let out = git(work, &["log", "--reverse", "--format=%s", &format!("origin/{base}..origin/{branch}")]).await;
    assert!(out.ok, "{}", out.stderr);
    out.stdout.lines().map(str::to_string).collect()
}

/// A merge request of dave's from a new branch `name` of main, with these commits (file, content, message).
async fn propose(srv: &TestServer, dev: &Client, base: &str, work: &std::path::Path, name: &str, files: &[(&str, &str, &str)]) -> String {
    must(git(work, &["fetch", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    must(git(work, &["checkout", "-q", "-b", name, "FETCH_HEAD"]).await);
    for (file, content, message) in files {
        commit_file(work, file, content, message).await;
    }
    must(git(work, &["push", "-q", &srv.http_url("dave", REPO), name]).await);
    wait_jobs(&srv.state).await;
    let m = dev.ok_post(&format!("{base}/merge_requests"), json!({ "source_branch": name, "title": format!("fix: {name}") })).await;
    format!("{base}/merge_requests/{}", m["iid"])
}

async fn merge(srv: &TestServer, owner: &Client, mr: &str, method: &str) {
    let head = owner.ok_get(&format!("{mr}/merge_status")).await["head_sha"].clone();
    owner.ok_post(&format!("{mr}/merge"), json!({ "method": method, "sha": head, "remove_source_branch": true })).await;
    wait_jobs(&srv.state).await;
}

async fn say(srv: &TestServer, c: &Client, mr: &str, body: &str) {
    c.ok_post(&format!("{mr}/notes"), json!({ "body": body })).await;
    wait_jobs(&srv.state).await;
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn backports_to_release_branches(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, rep, _org, proj, work) = setup(&srv).await;
    let base = format!("/api/v1/projects/{proj}");
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main:release/1.2", "main:release/1.1"]).await);
    let rules = "[backports]\nbranches = [\"release/1.2\"]\n[commands.label]\nallow = [\"anyone\"]\n[labels.title]\nfix = \"backport/release/1.1\"\n";
    commit_file(&work, ".forgust/bot.toml", rules, "bot rules").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&srv.state).await;
    // only Maintainers merge into release/1.2
    let rule = json!({ "name": "release/1.2", "push_access_level": "maintainer", "merge_access_level": "maintainer" });
    owner.ok_post(&format!("{base}/protected_branches"), rule).await;
    for l in ["bug", "backport/release/1.2"] {
        owner.ok_post(&format!("{base}/labels"), json!({ "name": l })).await;
    }

    let mr = propose(&srv, &dev, &base, &work, "fix/a", &[("a.txt", "1\n", "one"), ("a.txt", "1\n2\n", "two")]).await;
    // whoever may not merge there may not backport there, by command or by label
    for c in [&rep, &dev] {
        say(&srv, c, &mr, "/backport release/1.2").await;
        assert!(last_reply(&dev, &mr).await.contains("you are not allowed to merge into `release/1.2`"));
    }
    dev.ok_put(&format!("{mr}/labels"), json!({ "labels": ["bug", "backport/release/1.1", "backport/release/1.2"] })).await;
    let reply = last_reply(&dev, &mr).await;
    assert!(reply.contains("@dave") && reply.contains("`~backport/release/1.2`: you are not allowed"), "{reply}");
    dev.ok_put(&format!("{mr}/labels"), json!({ "labels": ["bug", "backport/release/1.1"] })).await;
    say(&srv, &rep, &mr, "/label ~backport/release/1.2").await;
    assert!(last_reply(&dev, &mr).await.contains("labeled, without the backport"), "the bot's rights are not lent");
    say(&srv, &owner, &mr, "/backport").await;
    assert!(last_reply(&dev, &mr).await.contains("The supported ones are `release/1.2`"));
    say(&srv, &owner, &mr, "/backport main nope bad..name release/1.2~1 release/1.2").await;
    let reply = last_reply(&dev, &mr).await;
    for why in
        ["`main` is the branch it merges into", "there is no branch `nope`", "invalid branch name", "invalid branch name `release/1.2~1`"]
    {
        assert!(reply.contains(why), "{why}: {reply}");
    }
    let mrs = format!("{base}/merge_requests?state=all");
    assert_eq!(owner.ok_get(&mrs).await.as_array().unwrap().len(), 1, "nothing before it is merged");
    assert!(dev.ok_get(&format!("{mr}/notes")).await.to_string().contains("asked for a backport to `release/1.2` once this is merged"));

    // merged: its two commits, not the merge, in a merge request of whoever asked. The label
    // of the bot's own rule asked for nothing
    merge(&srv, &owner, &mr, "merge").await;
    let all = owner.ok_get(&mrs).await;
    assert_eq!(all.as_array().unwrap().len(), 2, "{all}");
    let b = owner.ok_get(&format!("{base}/merge_requests/2")).await;
    assert_eq!((&b["title"], &b["target_branch"], &b["state"]), (&json!("fix: fix/a"), &json!("release/1.2"), &json!("opened")), "{b}");
    assert_eq!((&b["source_branch"], &b["author_username"]), (&json!("backport/1/release/1.2"), &json!("olivia")));
    assert!(b["description"].as_str().unwrap().contains("Backport of !1 to `release/1.2`"));
    assert_eq!(names(&b["assignees"], "username"), vec!["dave"]);
    // (the bot reads no rules on release/1.2: no label of its own there)
    assert_eq!(names(&b["labels"], "name"), vec!["bug"]);
    assert_eq!(commits(&srv, &work, "release/1.2", "backport/1/release/1.2").await, vec!["one", "two"]);
    assert!(dev.ok_get(&format!("{mr}/notes")).await.to_string().contains("opened !2, the backport to `release/1.2`"));

    // asked again: it is there; to another branch, once merged: now
    say(&srv, &owner, &mr, "/backport release/1.2 release/1.1").await;
    assert!(last_reply(&dev, &mr).await.contains("!2 is its backport to `release/1.2`"));
    let b = owner.ok_get(&format!("{base}/merge_requests/3")).await;
    assert_eq!(b["target_branch"], "release/1.1");

    // closed, its branch deleted: it may be asked for again
    owner.ok_post(&format!("{base}/merge_requests/3/close"), json!({})).await;
    say(&srv, &owner, &mr, "/backport release/1.1").await;
    assert!(last_reply(&dev, &mr).await.contains("reopen it, or delete its branch first"));
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), ":backport/1/release/1.1"]).await);
    say(&srv, &owner, &mr, "/backport release/1.1").await;
    assert_eq!(owner.ok_get(&format!("{base}/merge_requests/4")).await["target_branch"], "release/1.1");

    // carried over by hand, or merged since: nothing to do
    merge(&srv, &owner, &format!("{base}/merge_requests/4"), "squash").await;
    let twin = propose(&srv, &dev, &base, &work, "fix/twin", &[("b.txt", "b\n", "b")]).await;
    must(git(&work, &["fetch", "-q", &srv.http_url("olivia", REPO), "release/1.1"]).await);
    must(git(&work, &["checkout", "-q", "-B", "by-hand", "FETCH_HEAD"]).await);
    commit_file(&work, "b.txt", "b\n", "b by hand").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "by-hand:release/1.1"]).await);
    merge(&srv, &owner, &twin, "merge").await;
    say(&srv, &owner, &twin, "/backport release/1.1").await;
    assert!(last_reply(&dev, &twin).await.contains("the branch has these changes already"), "{}", last_reply(&dev, &twin).await);

    assert_eq!(srv.audit_events("backport_opened").await.len(), 3);
    let asked = srv.audit_events("backport_requested").await;
    let olivia = srv.user_id("olivia").await;
    assert_eq!(asked[0].2, json!({ "merge_request": 1, "branch": "release/1.2", "by": olivia, "label": false }));
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn backports_by_label_and_what_stops_them(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, _rep, org, proj, work) = setup(&srv).await;
    let base = format!("/api/v1/projects/{proj}");
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main:release/1.2"]).await);
    wait_jobs(&srv.state).await;
    for l in ["bug", "backport/release/1.2"] {
        owner.ok_post(&format!("{base}/labels"), json!({ "name": l })).await;
    }
    let count = async || owner.ok_get(&format!("{base}/merge_requests?state=all")).await.as_array().unwrap().len();

    // squashed: its squash commit. A label taken off cancels, put back it asks again
    let mr = propose(&srv, &dev, &base, &work, "fix/a", &[("a.txt", "1\n", "one"), ("a.txt", "1\n2\n", "two")]).await;
    let label = async |mr: &str, on: bool| {
        let labels = if on { json!(["backport/release/1.2"]) } else { json!([]) };
        dev.ok_put(&format!("{mr}/labels"), json!({ "labels": labels })).await;
    };
    label(&mr, true).await;
    label(&mr, false).await;
    assert!(dev.ok_get(&format!("{mr}/notes")).await.to_string().contains("canceled the backport to `release/1.2`"));
    merge(&srv, &owner, &mr, "squash").await;
    assert_eq!(count().await, 1);
    label(&mr, true).await;
    wait_jobs(&srv.state).await;
    let b = owner.ok_get(&format!("{base}/merge_requests/2")).await;
    assert_eq!((&b["author_username"], &b["labels"]), (&json!("dave"), &json!([])), "{b}");
    assert_eq!(commits(&srv, &work, "release/1.2", "backport/1/release/1.2").await, vec!["fix: fix/a"]);

    // its squash commit too when it says what its last commit says
    let mr = propose(&srv, &dev, &base, &work, "fix/same", &[("s.txt", "1\n", "wip"), ("s.txt", "1\n2\n", "fix: fix/same")]).await;
    merge(&srv, &owner, &mr, "squash").await;
    say(&srv, &dev, &mr, "/backport release/1.2").await;
    assert_eq!(commits(&srv, &work, "release/1.2", "backport/3/release/1.2").await, vec!["fix: fix/same"]);

    // merged before what it landed on was written down: its own commits
    let old = propose(&srv, &dev, &base, &work, "fix/old", &[("o.txt", "1\n", "o one"), ("o.txt", "1\n2\n", "o two")]).await;
    merge(&srv, &owner, &old, "squash").await;
    sqlx::query("UPDATE merge_requests SET merged_onto = NULL WHERE source_branch = 'fix/old'").execute(&srv.state.db).await.unwrap();
    say(&srv, &dev, &old, "/backport release/1.2").await;
    assert_eq!(commits(&srv, &work, "release/1.2", "backport/5/release/1.2").await, vec!["o one", "o two"]);

    // rebased: its commits
    let mr = propose(&srv, &dev, &base, &work, "fix/b", &[("b.txt", "1\n", "b one"), ("b.txt", "1\n2\n", "b two")]).await;
    must(git(&work, &["checkout", "-q", "main"]).await);
    must(git(&work, &["pull", "-q", "--ff-only", &srv.http_url("olivia", REPO), "main"]).await);
    commit_file(&work, "src/main.rs", "fn main() {}\n", "main moves").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&srv.state).await;
    merge(&srv, &owner, &mr, "rebase").await;
    say(&srv, &dev, &mr, "/backport release/1.2").await;
    assert_eq!(commits(&srv, &work, "release/1.2", "backport/7/release/1.2").await, vec!["b one", "b two"]);

    // main merged into it: its changes in one commit, without main's
    let mr = propose(&srv, &dev, &base, &work, "fix/c", &[("c.txt", "c\n", "c one")]).await;
    must(git(&work, &["checkout", "-q", "main"]).await);
    must(git(&work, &["pull", "-q", "--ff-only", &srv.http_url("olivia", REPO), "main"]).await);
    commit_file(&work, "main.txt", "m\n", "main moves again").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    must(git(&work, &["checkout", "-q", "fix/c"]).await);
    must(git(&work, &["merge", "-q", "--no-edit", "main"]).await);
    commit_file(&work, "c2.txt", "c\n", "c two").await;
    must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), "fix/c"]).await);
    wait_jobs(&srv.state).await;
    merge(&srv, &owner, &mr, "merge").await;
    say(&srv, &dev, &mr, "/backport release/1.2").await;
    assert_eq!(commits(&srv, &work, "release/1.2", "backport/9/release/1.2").await, vec!["fix: fix/c"]);
    let files = git(&work, &["diff", "--name-only", "origin/release/1.2", "origin/backport/9/release/1.2"]).await.stdout;
    assert_eq!(files.lines().collect::<Vec<_>>(), vec!["c.txt", "c2.txt"]);

    // a conflict: nothing is pushed, the files are named, with what to run
    let n = count().await;
    let mr = propose(&srv, &dev, &base, &work, "fix/d", &[("src/main.rs", "fn main() { d() }\n", "d")]).await;
    merge(&srv, &owner, &mr, "merge").await;
    say(&srv, &dev, &mr, "/backport release/1.2").await;
    let reply = last_reply(&dev, &mr).await;
    for part in [
        "@dave I could not backport this to `release/1.2`: there are conflicts in:",
        "- `src/main.rs`",
        "git cherry-pick -x -m 1 ",
        "then:\n\n```sh\ngit cherry-pick --continue &&\ngit push -u origin backport/11/release/1.2\n```",
    ] {
        assert!(reply.contains(part), "{part}: {reply}");
    }
    assert_eq!(count().await, n + 1);
    let heads = git(&work, &["ls-remote", "--heads", &srv.http_url("olivia", REPO)]).await.stdout;
    assert!(!heads.contains("backport/11"), "{heads}");
    assert_eq!(srv.audit_events("backport_failed").await[0].2["files"], json!(["src/main.rs"]));

    // the same of one whose last commit merges main, fast-forwarded: not main's side
    let mr = propose(&srv, &dev, &base, &work, "fix/ff", &[("src/main.rs", "fn main() { ff() }\n", "ff")]).await;
    must(git(&work, &["checkout", "-q", "main"]).await);
    must(git(&work, &["pull", "-q", "--ff-only", &srv.http_url("olivia", REPO), "main"]).await);
    commit_file(&work, "main.txt", "again\n", "main moves on").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    must(git(&work, &["checkout", "-q", "fix/ff"]).await);
    must(git(&work, &["merge", "-q", "--no-edit", "main"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("dave", REPO), "fix/ff"]).await);
    wait_jobs(&srv.state).await;
    merge(&srv, &owner, &mr, "fast_forward").await;
    say(&srv, &dev, &mr, "/backport release/1.2").await;
    let reply = last_reply(&dev, &mr).await;
    assert!(reply.contains("git diff --binary") && reply.contains("git commit &&\n") && !reply.contains("-m 1"), "{reply}");

    // no longer allowed when it is merged
    let mr = propose(&srv, &dev, &base, &work, "fix/e", &[("e.txt", "e\n", "e")]).await;
    say(&srv, &dev, &mr, "/backport release/1.2").await;
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "dave", "access_level": "reporter" })).await;
    let n = count().await;
    merge(&srv, &owner, &mr, "merge").await;
    assert_eq!(count().await, n);
    assert!(last_reply(&owner, &mr).await.contains("you are not allowed to merge into `release/1.2`"));

    // asked for by somebody else since, by a label too: theirs
    let mut last = None;
    for (name, again) in [("fix/label", "/label ~backport/release/1.2"), ("fix/both", "/backport release/1.2")] {
        owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
        let mr = propose(&srv, &dev, &base, &work, name, &[(&format!("{}.txt", &name[4..]), "b\n", name)]).await;
        label(&mr, true).await;
        say(&srv, &owner, &mr, again).await;
        owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "dave", "access_level": "reporter" })).await;
        let n = count().await;
        merge(&srv, &owner, &mr, "merge").await;
        let b = owner.ok_get(&format!("{base}/merge_requests/{}", n + 1)).await;
        assert_eq!((&b["author_username"], &b["target_branch"]), (&json!("olivia"), &json!("release/1.2")), "{again}: {b}");
        last = Some((mr, n, b));
    }
    let (mr, n, b) = last.unwrap();

    // cut short after its merge request was opened: the next run goes on from there
    sqlx::query(
        "UPDATE merge_request_backports SET state = 'waiting', opened_id = NULL, pushed = false WHERE state = 'opened' AND user_id = $1",
    )
    .bind(srv.user_id("olivia").await)
    .execute(&srv.state.db)
    .await
    .unwrap();
    let id = b["id"].as_i64().unwrap();
    let opened = async || srv.audit_events("merge_request_opened").await.iter().filter(|e| e.2["iid"] == b["iid"]).count();
    assert_eq!(opened().await, 1);
    for q in
        ["DELETE FROM merge_request_diffs WHERE merge_request_id = $1", "DELETE FROM merge_request_assignees WHERE merge_request_id = $1"]
    {
        sqlx::query(q).bind(id).execute(&srv.state.db).await.unwrap();
    }
    let iid: i64 = mr.rsplit('/').next().unwrap().parse().unwrap();
    let mut conn = srv.state.db.acquire().await.unwrap();
    let job = forgust_server::services::bot::backports::Backport { project_id: proj, iid };
    srv.state.jobs.enqueue(&mut conn, job.request()).await.unwrap();
    drop(conn);
    wait_jobs(&srv.state).await;
    assert_eq!(count().await, n + 1);
    assert_eq!(opened().await, 2, "what follows an opening was cut too");
    let b = owner.ok_get(&format!("{base}/merge_requests/{}", n + 1)).await;
    assert_eq!(names(&b["assignees"], "username"), vec!["dave"]);
    let versions: i64 = sqlx::query_scalar("SELECT count(*) FROM merge_request_diffs WHERE merge_request_id = $1")
        .bind(id)
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(versions, 1);

    // turned off, the bot forgets what waits
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    let mr = propose(&srv, &dev, &base, &work, "fix/f", &[("f.txt", "f\n", "f")]).await;
    say(&srv, &dev, &mr, "/backport release/1.2").await;
    for on in [false, true] {
        owner.ok_put(&format!("{base}/bot"), json!({ "enabled": on })).await;
    }
    let n = count().await;
    merge(&srv, &owner, &mr, "merge").await;
    assert_eq!(count().await, n);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn backports_at_the_edges(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let (owner, dev, _rep, _org, proj, work) = setup(&srv).await;
    let base = format!("/api/v1/projects/{proj}");
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main:release/1.2"]).await);
    wait_jobs(&srv.state).await;
    let rule = json!({ "name": "release/1.2", "push_access_level": "maintainer", "merge_access_level": "maintainer" });
    owner.ok_post(&format!("{base}/protected_branches"), rule).await;
    let label = owner.ok_post(&format!("{base}/labels"), json!({ "name": "backport/release/1.2" })).await["id"].clone();
    let on = json!({ "labels": ["backport/release/1.2"] });
    let count = async || owner.ok_get(&format!("{base}/merge_requests?state=all")).await.as_array().unwrap().len();

    // a label whose asker was refused: `/label` asks again, for its writer. A title too long is cut
    let mr = propose(&srv, &dev, &base, &work, "fix/a", &[("a.txt", "1\n", "one")]).await;
    dev.ok_put(&format!("{mr}/labels"), on.clone()).await;
    say(&srv, &owner, &mr, "/label ~backport/release/1.2").await;
    owner.ok_put(&mr, json!({ "title": "é".repeat(200) })).await;
    // nor does a name that is no branch pass as a new target
    let sha = srv.state.storage.resolve(proj, "refs/heads/main").await.unwrap().unwrap();
    for name in ["main~1".to_string(), format!("release/1.2-1-g{}", &sha[..8])] {
        assert_eq!(owner.put(&mr, json!({ "target_branch": name })).await.0, 400, "{name}");
    }
    merge(&srv, &owner, &mr, "merge").await;
    let b = owner.ok_get(&format!("{base}/merge_requests/2")).await;
    assert_eq!((&b["title"], &b["author_username"]), (&json!("é".repeat(127)), &json!("olivia")));

    // the project's label deleted: what it asked for is canceled
    let mr = propose(&srv, &dev, &base, &work, "fix/b", &[("b.txt", "1\n", "one")]).await;
    owner.ok_put(&format!("{mr}/labels"), on).await;
    assert_eq!(owner.delete(&format!("{base}/labels/{label}")).await.0, 200);
    let n = count().await;
    merge(&srv, &owner, &mr, "merge").await;
    assert_eq!(count().await, n);
    assert!(dev.ok_get(&format!("{mr}/notes")).await.to_string().contains("canceled the backport to `release/1.2`"));

    // an administrator's token without `admin_mode` asks with their memberships alone, when it is done too
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main:refs/heads/release/1.3"]).await);
    wait_jobs(&srv.state).await;
    let rule = json!({ "name": "backport/*", "push_access_level": "maintainer", "merge_access_level": "developer" });
    owner.ok_post(&format!("{base}/protected_branches"), rule).await;
    sqlx::query("UPDATE users SET is_admin = true WHERE username = 'dave'").execute(&srv.state.db).await.unwrap();
    let token = dev.ok_post("/api/v1/user/tokens", json!({ "name": "t", "scopes": ["api"] })).await;
    let token = Client::with_token(&srv.base, token["token"].as_str().unwrap());
    say(&srv, &token, &mr, "/backport release/1.3").await;
    assert_eq!(count().await, n, "{}", last_reply(&dev, &mr).await);
    assert!(last_reply(&dev, &mr).await.contains("I could not backport this to `release/1.3`"));
    say(&srv, &dev, &mr, "/backport release/1.3").await;
    assert_eq!(count().await, n + 1, "their session has their powers");
    let rules = owner.ok_get(&format!("{base}/protected_branches")).await;
    let rule = rules.as_array().unwrap().iter().find(|r| r["name"] == "backport/*").unwrap()["id"].clone();
    assert_eq!(owner.delete(&format!("{base}/protected_branches/{rule}")).await.0, 200);

    // canceled while it is replayed: nothing is pushed, opened or said
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main:refs/heads/release/1.4"]).await);
    wait_jobs(&srv.state).await;
    sqlx::raw_sql(
        "CREATE FUNCTION cancel_it() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN DELETE FROM merge_request_backports WHERE id = NEW.id; RETURN NULL; END $$;
         CREATE TRIGGER cancel_it AFTER UPDATE OF head_sha ON merge_request_backports FOR EACH ROW EXECUTE FUNCTION cancel_it()",
    )
    .execute(&srv.state.db)
    .await
    .unwrap();
    let (n, said, failed) = (count().await, replies(&dev, &mr).await, srv.audit_events("backport_failed").await.len());
    say(&srv, &owner, &mr, "/backport release/1.4").await;
    assert_eq!((count().await, srv.audit_events("backport_failed").await.len()), (n, failed));
    assert_eq!(replies(&dev, &mr).await, said, "{}", last_reply(&dev, &mr).await);
    assert!(srv.state.storage.resolve(proj, "refs/heads/backport/3/release/1.4").await.unwrap().is_none());
    sqlx::raw_sql("DROP TRIGGER cancel_it ON merge_request_backports").execute(&srv.state.db).await.unwrap();

    // taken over meanwhile, it is the other's; once its branch is pushed, nobody else's
    let (olivia, dave) = (srv.user_id("olivia").await, srv.user_id("dave").await);
    let id = owner.ok_get(&mr).await["id"].as_i64().unwrap();
    let db = &srv.state.db;
    let waiting = async || forgust_db::bot::waiting_backports(db, id).await.unwrap().pop().unwrap();
    assert!(forgust_db::bot::ask_backport(db, id, "release/1.4", (dave, false), true).await.unwrap());
    let old = waiting().await;
    assert!(forgust_db::bot::ask_backport(db, id, "release/1.4", (olivia, false), true).await.unwrap());
    assert!(!forgust_db::bot::backport_pushed(db, &old).await.unwrap() && !forgust_db::bot::backport_failed(db, &old).await.unwrap());
    let new = waiting().await;
    assert_eq!(new.user_id, Some(olivia));
    assert!(forgust_db::bot::backport_pushed(db, &new).await.unwrap());
    assert!(!forgust_db::bot::ask_backport(db, id, "release/1.4", (dave, false), false).await.unwrap());
    assert!(forgust_db::bot::cancel_label_backports(db, id, &["release/1.4".into()]).await.unwrap().is_empty());
    assert!(forgust_db::bot::backport_failed(db, &new).await.unwrap());

    // a branch git cannot have beside the backport's is named
    must(
        git(
            &work,
            &[
                "push",
                "-q",
                &srv.http_url("olivia", REPO),
                ":backport/1/release/1.2",
                ":backport/3/release/1.3",
                "main:refs/heads/backport",
            ],
        )
        .await,
    );
    wait_jobs(&srv.state).await;
    say(&srv, &owner, &mr, "/backport release/1.2").await;
    let reply = last_reply(&dev, &mr).await;
    assert!(reply.contains("cannot have the branch `backport/3/release/1.2` beside `backport`"), "{reply}");
    // as it is for a branch a person makes
    for (branch, name) in
        [("backport/x", "the branch `backport/x` beside `backport`"), ("release", "the branch `release` beside `release/1.")]
    {
        let (status, said) = owner.post(&format!("{base}/repository/branches"), json!({ "branch": branch, "ref": "main" })).await;
        assert!(status == 409 && said.to_string().contains(name), "{status}: {said}");
    }
}
