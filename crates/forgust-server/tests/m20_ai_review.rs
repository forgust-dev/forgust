//! AI review of merge requests: off until an administrator sets an endpoint;
//! a Maintainer turns it on; someone who can push asks for a review; Forgust
//! runs a job of its own as a Reporter bot (instance runners only, no CI
//! variables of the project, no token of the forge), and posts what the
//! job's report says only once it holds up against the merge request.

mod common;

use common::*;
use reqwest::StatusCode;
use serde_json::{Value, json};

/// Upload `report` (when some) as the job's review report, and end the job.
async fn report_and_finish(srv: &TestServer, job: RunningJob, report: Option<Value>, ok: bool) {
    let report = report.map(|r| serde_json::to_vec(&r).unwrap());
    let uploads: Vec<(&str, &[u8])> = report.iter().map(|r| ("ai_review", r.as_slice())).collect();
    job.complete(srv, &uploads, if ok { Outcome::Success } else { Outcome::Failed }).await;
}

fn review(job: &RunningJob, comments: Value) -> Value {
    json!({
        "version": 1,
        "base_sha": job.get("FORGUST_REVIEW_BASE_SHA").unwrap(),
        "head_sha": job.get("FORGUST_REVIEW_HEAD_SHA").unwrap(),
        "model": "test-model",
        "summary": "Divides by zero.",
        "comments": comments,
        "read": 1,
        "skipped": [{ "path": "Cargo.lock", "reason": "generated or a lock file" }],
    })
}

/// Forgust's own pipelines are listed twice (the server and the database):
/// they say the same.
/// The image a review job runs now.
async fn svc_config_image(srv: &TestServer) -> String {
    forgust_server::services::ai_review::config(&srv.state).await.unwrap().image
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_system_pipelines_are_the_same_on_both_sides(pool: sqlx::PgPool) {
    let sources = [
        "push",
        "web",
        "api",
        "schedule",
        "merge_request_event",
        "trigger",
        "parent_pipeline",
        "pipeline",
        "renovate",
        "security",
        "ai_review",
        "sbom",
        // no longer a source (the server maps by itself): neither side counts it
        "smart_view",
    ];
    for s in sources {
        let db: bool = sqlx::query_scalar("SELECT is_system_source($1)").bind(s).fetch_one(&pool).await.unwrap();
        assert_eq!(db, forgust_server::ci::pipeline::is_system(s), "{s}");
    }
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn ai_review_is_off_until_an_administrator_sets_an_endpoint(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_, _, project) = org_project(&owner).await;
    let settings = format!("/api/v1/projects/{project}/ai_review");
    let st = owner.ok_get(&settings).await;
    assert_eq!(st["available"], false, "{st}");
    assert_eq!(owner.put(&settings, json!({ "enabled": true })).await.0, 409);

    let admin = srv.user("root", true).await;
    assert_eq!(owner.get("/api/v1/admin/ai_review").await.0, 403);
    let mut a = admin.ok_get("/api/v1/admin/ai_review").await;
    assert_eq!(a["enabled"], false);
    a["enabled"] = json!(true);
    // on needs somewhere to send the code
    assert_eq!(admin.put("/api/v1/admin/ai_review", a.clone()).await.0, 400);
    a["base_url"] = json!("https://user:pw@models.example.com/v1");
    a["model"] = json!("m");
    assert_eq!(admin.put("/api/v1/admin/ai_review", a.clone()).await.0, 400, "no credentials in the URL");
    a["base_url"] = json!("https://models.example.com/v1");
    a["api_key"] = json!("sk-not-returned");
    let (s, saved) = admin.put("/api/v1/admin/ai_review", a.clone()).await;
    assert_eq!(s, 200, "{saved}");
    assert_eq!(saved["api_key_set"], true);
    assert!(saved.get("api_key").is_none() && !saved.to_string().contains("sk-not-returned"), "{saved}");
    // saving without the key keeps it
    a.as_object_mut().unwrap().remove("api_key");
    assert_eq!(admin.ok_put("/api/v1/admin/ai_review", a.clone()).await["api_key_set"], true);
    let sealed: Option<String> = sqlx::query_scalar("SELECT api_key_enc FROM ai_review_instance").fetch_one(&srv.state.db).await.unwrap();
    assert!(!sealed.unwrap().contains("sk-not-returned"), "stored encrypted");

    // the image: the default is not saved, so an upgrade moves it
    let default = format!("ghcr.io/forgust-dev/forgust-reviewer:{}", env!("CARGO_PKG_VERSION"));
    let saved_image = || async {
        sqlx::query_scalar::<_, Option<String>>("SELECT overrides->>'image' FROM ai_review_instance")
            .fetch_one(&srv.state.db)
            .await
            .unwrap()
    };
    let st = admin.ok_get("/api/v1/admin/ai_review").await;
    assert_eq!((st["image"].as_str(), st["default_image"].as_str()), (Some(""), Some(default.as_str())), "{st}");
    assert_eq!(saved_image().await, None, "saving the form did not pin the version");
    a["image"] = json!(default);
    assert_eq!(admin.ok_put("/api/v1/admin/ai_review", a.clone()).await["image"], "", "the default, typed in: still the default");
    assert_eq!(saved_image().await, None);
    a["image"] = json!("registry.example.com/reviewer:1");
    assert_eq!(admin.ok_put("/api/v1/admin/ai_review", a.clone()).await["image"], "registry.example.com/reviewer:1");
    assert_eq!(svc_config_image(&srv).await, "registry.example.com/reviewer:1");
    a["image"] = json!("bad image");
    assert_eq!(admin.put("/api/v1/admin/ai_review", a.clone()).await.0, 400);
    a["image"] = json!("");
    assert_eq!(admin.ok_put("/api/v1/admin/ai_review", a.clone()).await["image"], "", "cleared: back to the default");
    assert_eq!(svc_config_image(&srv).await, default);

    // the reviewer's options: any provider name, names checked, secrets never returned
    a["provider"] = json!("anthropic");
    a["options"] = json!({ "MODEL": "x" });
    assert_eq!(admin.put("/api/v1/admin/ai_review", a.clone()).await.0, 400, "MODEL is Forgust's");
    a["options"] = json!({ "TEMPERATURE": "0.2", "max": "1" });
    assert_eq!(admin.put("/api/v1/admin/ai_review", a.clone()).await.0, 400, "A-Z, 0-9, _");
    a["options"] = json!({ "TEMPERATURE": "0.2" });
    a["secret_options"] = json!({ "AWS_SECRET_ACCESS_KEY": "aws-not-returned" });
    let saved = admin.ok_put("/api/v1/admin/ai_review", a.clone()).await;
    assert_eq!((saved["provider"].as_str(), saved["options"]["TEMPERATURE"].as_str()), (Some("anthropic"), Some("0.2")));
    assert_eq!(saved["secret_option_names"], json!(["AWS_SECRET_ACCESS_KEY"]));
    assert!(!saved.to_string().contains("aws-not-returned"), "{saved}");
    a.as_object_mut().unwrap().remove("secret_options");
    assert_eq!(admin.ok_put("/api/v1/admin/ai_review", a.clone()).await["secret_option_names"], json!(["AWS_SECRET_ACCESS_KEY"]), "kept");
    a["secret_options"] = json!({});
    assert_eq!(admin.ok_put("/api/v1/admin/ai_review", a.clone()).await["secret_option_names"], json!([]), "removed");
    a.as_object_mut().unwrap().remove("secret_options");

    let st = owner.ok_put(&settings, json!({ "enabled": true })).await;
    assert_eq!(st["available"], true);
    assert_eq!(st["enabled"], true);
    assert_eq!(st["endpoint"], "models.example.com", "people see where the code goes");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_review_runs_as_a_reporter_bot_and_only_what_holds_up_is_posted(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| {
        c.ai_review.enabled = true;
        c.ai_review.base_url = "http://models.internal:11434/v1".into();
        c.ai_review.model = "qwen".into();
        c.ai_review.api_key = Some("sk-model-key-123".into());
        c.ai_review.tags = vec!["ai".into()];
        c.ai_review.max_comments = 2;
        c.ai_review.options.insert("CONTEXT_TOKENS".into(), "32768".into());
        // a name Forgust sets itself is never passed over it
        c.ai_review.options.insert("BASE_URL".into(), "http://elsewhere/v1".into());
        c.ai_review.secret_options.insert("AWS_SECRET".into(), "s3cr3t-value-42".into());
    })
    .await;
    let owner = srv.user("olivia", false).await;
    let (_, _, project) = org_project(&owner).await;
    let work = srv.work_dir("ai");
    seed_repo(&work).await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "main"]).await);
    must(git(&work, &["checkout", "-q", "-b", "topic"]).await);
    commit_file(&work, "src/main.rs", "fn main() {\n    println!(\"hello, world\");\n    let x = 1 / 0;\n}\n", "divide").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "topic"]).await);
    wait_jobs(&srv.state).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/variables"), json!({ "key": "PROJECT_SECRET", "value": "never-in-a-review" })).await;
    let dev = srv.user("dave", false).await;
    let rep = srv.user("rita", false).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/members"), json!({ "username": "rita", "access_level": "reporter" })).await;
    let mr = dev
        .ok_post(
            &format!("/api/v1/projects/{project}/merge_requests"),
            json!({ "source_branch": "topic", "title": "Divide", "description": "Why: speed." }),
        )
        .await;
    let iid = mr["iid"].as_i64().unwrap();
    let mr_id = mr["id"].as_i64().unwrap();
    wait_jobs(&srv.state).await;
    let admin = srv.user("root", true).await;
    let mut runner = instance_runner(&srv, &admin, &["ai"], false).await;
    let mut own_runner = project_runner_of(&srv, &owner, project, &["ai"], false).await;

    // a Maintainer turns it on; the bot joins as a Reporter
    let settings = format!("/api/v1/projects/{project}/ai_review");
    assert_eq!(dev.put(&settings, json!({ "enabled": true })).await.0, 403);
    owner.ok_put(&settings, json!({ "enabled": true })).await;
    let bot = format!("ai-review-bot-{project}");
    let members = owner.ok_get(&format!("/api/v1/projects/{project}/members")).await;
    let m = members.as_array().unwrap().iter().find(|m| m["username"] == bot.as_str()).unwrap_or_else(|| panic!("{members}"));
    assert_eq!(m["access_level"], "reporter");

    // who can push asks; a Reporter cannot
    let path = format!("/api/v1/projects/{project}/merge_requests/{iid}/ai_review");
    let st = rep.ok_get(&path).await;
    assert_eq!(st["available"], true);
    assert_eq!(st["can_request"], false);
    assert!(st["endpoint"].is_null());
    assert_eq!(rep.post(&path, json!({})).await.0, 403);
    let st = dev.ok_get(&path).await;
    assert_eq!(st["can_request"], true, "{st}");
    let (s, st) = dev.post(&path, json!({})).await;
    assert_eq!(s, 200, "{st}");
    assert_eq!(st["latest"]["state"], "pending");
    assert_eq!(dev.post(&path, json!({})).await.0, 409, "one review at a time");
    let head = srv.state.storage.resolve(project, "refs/heads/topic").await.unwrap().unwrap();
    let main_head = srv.state.storage.resolve(project, "refs/heads/main").await.unwrap().unwrap();
    // it is no pipeline of the merge request's head
    assert_eq!(forgust_db::ci::ci_for_merge_request(&srv.state.db, project, &head, mr_id).await.unwrap(), None);

    // instance runners only; the model's settings, the key masked, nothing of the project's
    let job = runner.next().await;
    assert!(own_runner.idle().await);
    assert_eq!(job.get("CI_PROJECT_ID"), Some(project.to_string()));
    assert_eq!(job.get("AI_REVIEW_BASE_URL").as_deref(), Some("http://models.internal:11434/v1"));
    assert_eq!(job.get("AI_REVIEW_MODEL").as_deref(), Some("qwen"));
    assert_eq!(job.get("AI_REVIEW_API_KEY").as_deref(), Some("sk-model-key-123"));
    assert!(job.masked("AI_REVIEW_API_KEY"));
    assert_eq!(job.get("AI_REVIEW_PROVIDER").as_deref(), Some("openai"));
    assert_eq!(job.get("AI_REVIEW_CONTEXT_TOKENS").as_deref(), Some("32768"), "the reviewer's options, passed on");
    assert_eq!(job.get("AI_REVIEW_AWS_SECRET").as_deref(), Some("s3cr3t-value-42"));
    assert!(job.masked("AI_REVIEW_AWS_SECRET"));
    assert_eq!(
        job.job.image.as_ref().unwrap().name,
        format!("ghcr.io/forgust-dev/forgust-reviewer:{}", env!("CARGO_PKG_VERSION")),
        "the server's version"
    );
    assert_eq!(job.get("FORGUST_REVIEW_HEAD_SHA"), Some(head.clone()));
    assert_eq!(job.get("FORGUST_REVIEW_BASE_SHA"), Some(main_head.clone()));
    assert_eq!(job.get("FORGUST_REVIEW_TARGET_SHA"), Some(main_head.clone()));
    assert_eq!(job.get("PROJECT_SECRET"), None);
    assert_eq!(job.get("CI_MERGE_REQUEST_DESCRIPTION").as_deref(), Some("Why: speed."));
    assert_eq!(job.checkout().expect("a checkout").depth, None, "a full clone: the base can be any older commit");

    // what holds up: on a line of the diff, at most 2, once
    let comments = json!([
        { "path": "src/main.rs", "new_line": 3, "body": "Division by zero: this panics. @olivia" },
        { "path": "src/main.rs", "new_line": 99, "body": "not in the diff" },
        { "path": "src/elsewhere.rs", "new_line": 1, "body": "not a changed file" },
        { "path": "src/main.rs", "new_line": 3, "body": "Division by zero: this panics. @olivia" },
        { "path": "src/main.rs", "new_line": 1, "body": "context line" },
        { "path": "src/main.rs", "new_line": 2, "body": "past the limit" },
    ]);
    let report = review(&job, comments);
    report_and_finish(&srv, job, Some(report), true).await;
    let st = dev.ok_get(&path).await;
    assert_eq!(st["latest"]["state"], "posted", "{st}");
    assert_eq!(st["latest"]["comments_posted"], 2);
    assert_eq!(st["latest"]["comments_dropped"], 3);
    assert_eq!(st["latest"]["current"], true);
    let notes = dev.ok_get(&format!("/api/v1/projects/{project}/merge_requests/{iid}/notes")).await;
    let by_bot: Vec<&Value> = notes.as_array().unwrap().iter().filter(|n| n["author_username"] == bot.as_str()).collect();
    assert_eq!(by_bot.len(), 3, "{notes}");
    assert!(by_bot.iter().all(|n| n["author_bot"] == true));
    let summary = by_bot.iter().find(|n| n["new_path"].is_null()).unwrap();
    let body = summary["body"].as_str().unwrap();
    assert!(
        body.contains("Divides by zero.") && body.contains("test-model") && body.contains("2 threads") && body.contains("Cargo.lock"),
        "{body}"
    );
    let lines: Vec<i64> = by_bot.iter().filter_map(|n| n["new_line"].as_i64()).collect();
    assert_eq!(lines, vec![3, 1]);
    // nobody is notified or mentioned by what a model wrote
    assert!(owner.ok_get("/api/v1/user/todos").await.as_array().unwrap().is_empty());
    // asked again on the same version: all of it again, nothing posted twice
    dev.ok_post(&path, json!({})).await;
    let job = runner.next().await;
    assert_eq!(job.get("FORGUST_REVIEW_BASE_SHA"), Some(main_head.clone()));
    let again = json!([{ "path": "src/main.rs", "new_line": 3, "body": "Division by zero: this panics. @olivia" }]);
    let (report, retried) = (review(&job, again), job.job.id.0);
    report_and_finish(&srv, job, Some(report), true).await;
    let st = dev.ok_get(&path).await;
    assert_eq!((st["latest"]["state"].as_str(), st["latest"]["comments_posted"].as_i64()), (Some("posted"), Some(0)), "{st}");
    // its job retried (another model): the retry's report is read, and posts what is new
    let retry = dev.ok_post(&format!("/api/v1/projects/{project}/jobs/{retried}/retry"), json!({})).await;
    assert!(retry["id"].is_i64(), "{retry}");
    assert_eq!(dev.ok_get(&path).await["latest"]["state"], "pending", "reviewing again");
    let job = runner.next().await;
    let newer = json!([{ "path": "src/main.rs", "new_line": 1, "body": "From the retry." }]);
    let report = review(&job, newer);
    report_and_finish(&srv, job, Some(report), true).await;
    let st = dev.ok_get(&path).await;
    assert_eq!((st["latest"]["state"].as_str(), st["latest"]["comments_posted"].as_i64()), (Some("posted"), Some(1)), "{st}");
    let notes = dev.ok_get(&format!("/api/v1/projects/{project}/merge_requests/{iid}/notes")).await;
    assert!(notes.to_string().contains("From the retry."));

    // the bot's review is advice: it cannot approve or request changes
    let bot_user = forgust_db::users::find_by_username(&srv.state.db, &bot).await.unwrap().unwrap();
    let principal = forgust_server::auth::Principal::User { user: bot_user, scopes: None };
    let p = forgust_db::projects::find(&srv.state.db, project).await.unwrap().unwrap();
    let m = forgust_db::merge_requests::find(&srv.state.db, project, iid).await.unwrap().unwrap();
    assert!(forgust_server::services::mr::approve(&srv.state, &principal, &p, &m, true).await.is_err());
    assert!(forgust_server::services::people::request_changes(&srv.state, &principal, &p, &m, Some("no")).await.is_err());

    // new commits: what changed since the last review, and its report is
    // outdated once the merge request moves on
    commit_file(&work, "src/main.rs", "fn main() {\n    println!(\"hello, world\");\n    let x = 1 / 1;\n}\n", "fix").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "topic"]).await);
    wait_jobs(&srv.state).await;
    let (s, st) = dev.post(&path, json!({})).await;
    assert_eq!(s, 200, "{st}");
    let job = runner.next().await;
    assert_eq!(job.get("FORGUST_REVIEW_BASE_SHA"), Some(head.clone()), "since the last review");
    assert_eq!(job.get("FORGUST_REVIEW_TARGET_SHA"), Some(main_head.clone()));
    commit_file(&work, "src/main.rs", "fn main() {\n    println!(\"hello, world\");\n}\n", "drop it").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "topic"]).await);
    wait_jobs(&srv.state).await;
    let report = review(&job, json!([{ "path": "src/main.rs", "new_line": 3, "body": "late" }]));
    report_and_finish(&srv, job, Some(report), true).await;
    let st = dev.ok_get(&path).await;
    assert_eq!(st["latest"]["state"], "outdated", "{st}");
    let notes = dev.ok_get(&format!("/api/v1/projects/{project}/merge_requests/{iid}/notes")).await;
    assert!(!notes.to_string().contains("late"));

    // a failed review says why, and posts nothing
    dev.ok_post(&path, json!({})).await;
    let job = runner.next().await;
    let mut failed = review(&job, json!([]));
    failed["error"] = json!("reaching http://models.internal:11434/v1: connection refused");
    report_and_finish(&srv, job, Some(failed), false).await;
    let st = dev.ok_get(&path).await;
    assert_eq!(st["latest"]["state"], "failed");
    assert!(st["latest"]["error"].as_str().unwrap().contains("connection refused"));
    // not for who cannot push: the error and the endpoint name internal hosts
    let seen = rep.ok_get(&path).await;
    assert!(seen["latest"]["error"].is_null() && seen["endpoint"].is_null(), "{seen}");
    let notes = rep.ok_get(&format!("/api/v1/projects/{project}/merge_requests/{iid}/notes")).await.as_array().unwrap().clone();
    let said = notes.last().unwrap()["body"].as_str().unwrap().to_string();
    assert!(said.starts_with("`/review` failed") && !said.contains("models.internal"), "{said}");
    let n = notes.len();

    // a job that ends without a report: failed once the sweep sees it
    dev.ok_post(&path, json!({})).await;
    let job = runner.next().await;
    report_and_finish(&srv, job, None, false).await;
    assert_eq!(dev.ok_get(&path).await["latest"]["state"], "pending", "no report read yet");
    sqlx::query("UPDATE ci_pipelines SET finished_at = now() - interval '10 minutes' WHERE source = 'ai_review'")
        .execute(&srv.state.db)
        .await
        .unwrap();
    forgust_server::services::ai_review::sweep(&srv.state).await.unwrap();
    let st = dev.ok_get(&path).await;
    assert_eq!(st["latest"]["state"], "failed");
    // said on the merge request (asked from no comment): its job says why,
    // the error itself is not for everyone
    let notes = dev.ok_get(&format!("/api/v1/projects/{project}/merge_requests/{iid}/notes")).await.as_array().unwrap().clone();
    assert_eq!(notes.len(), n + 1);
    let said = notes.last().unwrap();
    let body = said["body"].as_str().unwrap();
    assert!(body.starts_with("`/review` failed: [its job](") && body.contains("/-/pipelines/"), "{body}");
    assert_eq!((said["parent_id"].clone(), said["author_bot"].clone()), (Value::Null, json!(true)), "{said}");

    // a review no runner takes is canceled by the sweep
    runner.stop().await;
    own_runner.stop().await;
    dev.ok_post(&path, json!({})).await;
    sqlx::query("UPDATE ci_pipelines SET created_at = now() - interval '2 days' WHERE source = 'ai_review' AND status <> ALL('{success,failed,canceled}')")
        .execute(&srv.state.db)
        .await
        .unwrap();
    forgust_server::services::ai_review::sweep(&srv.state).await.unwrap();
    assert_eq!(dev.ok_get(&path).await["latest"]["pipeline_status"], "canceled");

    // off: reviews going on stop, no button
    dev.ok_post(&path, json!({})).await;
    owner.ok_put(&settings, json!({ "enabled": false })).await;
    let st = dev.ok_get(&path).await;
    assert_eq!(st["available"], false);
    assert_eq!(st["latest"]["pipeline_status"], "canceled");
    assert_eq!(dev.post(&path, json!({})).await.0, 409);
}

/// The Forgust runner (Docker executor) runs a review with the reviewer
/// image, as that image's user, against a model the test plays: the report it
/// uploads is read and posted. Opt in with `FORGUST_TEST_DOCKER=1` and
/// `FORGUST_TEST_AI_REVIEW_IMAGE=<a forgust-reviewer image>` (built from the
/// repository's root: `docker build -f crates/forgust-reviewer/Dockerfile -t forgust-reviewer:local .`).
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_real_runner_runs_a_review(pool: sqlx::PgPool) {
    let (Some(_), Ok(review_image)) = (std::env::var_os("FORGUST_TEST_DOCKER"), std::env::var("FORGUST_TEST_AI_REVIEW_IMAGE")) else {
        eprintln!("skipped: set FORGUST_TEST_DOCKER and FORGUST_TEST_AI_REVIEW_IMAGE to run a review on a real runner");
        return;
    };
    // the model, asked with pr-agent's prompts: one finding on the added
    // line, when the prompt has the merge request's title and the changes
    let model = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|axum::Json(b): axum::Json<Value>| async move {
            let prompt = b["messages"].as_array().into_iter().flatten().filter_map(|m| m["content"].as_str()).collect::<Vec<_>>().join("\n");
            let line = if prompt.contains("Divide") && prompt.contains("let x = 1 / 0;") { 3 } else { 1 };
            let answer = format!(
                "```yaml\nreview:\n  estimated_effort_to_review_[1-5]: |\n    1\n  relevant_tests: |\n    No\n  key_issues_to_review:\n    - relevant_file: |\n        src/main.rs\n      issue_header: |\n        Division by zero\n      issue_content: |\n        This panics.\n      start_line: {line}\n      end_line: {line}\n      existing_code: |\n        let x = 1 / 0;\n      improved_code: |\n        let x = 1;\n  security_concerns: |\n    No\n```"
            );
            axum::Json(json!({
                "id": "stub", "object": "chat.completion", "created": 0, "model": "stub",
                "choices": [{ "index": 0, "message": { "role": "assistant", "content": answer }, "finish_reason": "stop" }],
                "usage": { "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 }
            }))
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let model_url = format!("http://{}/v1", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, model).await.unwrap() });

    let srv = TestServer::start_with(pool, |c| {
        c.ai_review.enabled = true;
        c.ai_review.base_url = model_url.clone();
        c.ai_review.model = "stub".into();
        c.ai_review.image = review_image.clone();
        c.ai_review.tags = vec!["ai".into()];
    })
    .await;
    let owner = srv.user("olivia", false).await;
    let (_, _, project) = org_project(&owner).await;
    let work = srv.work_dir("ai-real");
    seed_repo(&work).await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "main"]).await);
    must(git(&work, &["checkout", "-q", "-b", "topic"]).await);
    commit_file(&work, "src/main.rs", "fn main() {\n    println!(\"hello, world\");\n    let x = 1 / 0;\n}\n", "divide").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "topic"]).await);
    wait_jobs(&srv.state).await;
    let iid = owner
        .ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": "topic", "title": "Divide" }))
        .await["iid"]
        .as_i64()
        .unwrap();
    owner.ok_put(&format!("/api/v1/projects/{project}/ai_review"), json!({ "enabled": true })).await;
    let admin = srv.user("root", true).await;
    let _runner = docker_instance_runner(&srv, &admin, &["ai"], false).await;

    let path = format!("/api/v1/projects/{project}/merge_requests/{iid}/ai_review");
    owner.ok_post(&path, json!({})).await;
    let start = std::time::Instant::now();
    let st = loop {
        wait_jobs(&srv.state).await;
        let st = owner.ok_get(&path).await;
        if st["latest"]["state"] != "pending" || start.elapsed() > std::time::Duration::from_secs(240) {
            break st;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    };
    let job =
        owner.ok_get(&format!("/api/v1/projects/{project}/pipelines/{}", st["latest"]["pipeline_iid"])).await["jobs"][0]["id"].clone();
    let log = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{job}/trace")).await;
    assert_eq!(st["latest"]["state"], "posted", "{st}\n{}", log["content"].as_str().unwrap_or_default());
    assert_eq!(st["latest"]["comments_posted"], 1, "{st}");
    let notes = owner.ok_get(&format!("/api/v1/projects/{project}/merge_requests/{iid}/notes")).await;
    // pr-agent's finding, its fix put back on the file's indentation
    assert!(
        notes.as_array().unwrap().iter().any(|n| n["new_line"] == 3
            && n["author_bot"] == true
            && n["body"].as_str().is_some_and(
                |b| b.starts_with("**Division by zero**\n\nThis panics.") && b.contains("```suggestion:-0+0\n    let x = 1;\n```")
            )),
        "{notes}"
    );
}

/// A review's changes ready to apply: one that holds up gets a suggestion
/// block people apply in one click; one whose lines do not read what the
/// model said, or a block the model wrote itself, is posted as text only.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn suggested_changes_are_checked_then_applied_by_a_person(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| {
        c.ai_review.enabled = true;
        c.ai_review.base_url = "http://models.internal/v1".into();
        c.ai_review.model = "m".into();
    })
    .await;
    let owner = srv.user("olivia", false).await;
    let (_, _, project) = org_project(&owner).await;
    let work = srv.work_dir("ai-sugg");
    seed_repo(&work).await;
    let remote = srv.http_url("olivia", "acme/platform/api");
    must(git(&work, &["push", "-q", &remote, "main"]).await);
    must(git(&work, &["checkout", "-q", "-b", "topic"]).await);
    commit_file(&work, "src/main.rs", "fn main() {\n    println!(\"hello, world\");\n    let x = 1 / 0;\n}\n", "divide").await;
    must(git(&work, &["push", "-q", &remote, "topic"]).await);
    wait_jobs(&srv.state).await;
    let iid = owner
        .ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": "topic", "title": "Divide" }))
        .await["iid"]
        .as_i64()
        .unwrap();
    owner.ok_put(&format!("/api/v1/projects/{project}/ai_review"), json!({ "enabled": true })).await;
    let admin = srv.user("root", true).await;
    let mut runner = instance_runner(&srv, &admin, &[], true).await;
    let path = format!("/api/v1/projects/{project}/merge_requests/{iid}/ai_review");
    owner.ok_post(&path, json!({})).await;
    let job = runner.next().await;
    let comments = json!([
        { "path": "src/main.rs", "new_line": 3, "body": "Division by zero.",
          "suggestion": { "from_line": 3, "to_line": 3, "original": "    let x = 1 / 0;", "code": "    let x = 1;" } },
        { "path": "src/main.rs", "new_line": 2, "body": "Greet by name.",
          "suggestion": { "from_line": 2, "to_line": 2, "original": "println!(\"hello\");", "code": "    println!(\"hello, {name}\");" } },
        { "path": "src/main.rs", "new_line": 1, "body": "Main:\n```suggestion\nfn main() -> Result<(), ()> {\n```\nmaybe." },
    ]);
    let report = review(&job, comments);
    report_and_finish(&srv, job, Some(report), true).await;
    let st = owner.ok_get(&path).await;
    assert_eq!((st["latest"]["state"].as_str(), st["latest"]["comments_posted"].as_i64()), (Some("posted"), Some(3)), "{st}");

    let notes = owner.ok_get(&format!("/api/v1/projects/{project}/merge_requests/{iid}/notes")).await;
    let on = |line: i64| notes.as_array().unwrap().iter().find(|n| n["new_line"] == line).unwrap_or_else(|| panic!("{notes}")).clone();
    let fix = on(3);
    assert_eq!(fix["body"], "Division by zero.\n\n```suggestion:-0+0\n    let x = 1;\n```", "the server writes the block");
    assert!(!on(2)["body"].as_str().unwrap().contains("```suggestion"), "the lines do not read that: text only");
    assert_eq!(on(1)["body"], "Main:\nmaybe.", "a block the model wrote is not posted");
    let summary = notes.as_array().unwrap().iter().find(|n| n["new_path"].is_null() && n["author_bot"] == true).unwrap();
    let text = summary["body"].as_str().unwrap();
    assert!(text.contains("3 threads on the changed lines, 1 with a change to apply."), "{text}");
    assert!(text.contains("1 suggested change did not match the code"), "{text}");

    // the bot never commits: a person applies it
    let r =
        owner.ok_post(&format!("/api/v1/projects/{project}/merge_requests/{iid}/notes/{}/apply_suggestion", fix["id"]), json!({})).await;
    let head = r["head_sha"].as_str().unwrap().to_string();
    let b = srv.state.storage.blob(project, &head, "src/main.rs", 1 << 20).await.unwrap();
    assert_eq!(String::from_utf8(b.data).unwrap(), "fn main() {\n    println!(\"hello, world\");\n    let x = 1;\n}\n");
    let email: String = sqlx::query_scalar("SELECT email FROM users WHERE username = 'olivia'").fetch_one(&srv.state.db).await.unwrap();
    let commit = srv.state.storage.commit(project, &head).await.unwrap().unwrap();
    assert_eq!(commit.author.email, email, "committed as who applied it, not the bot: {commit:?}");
}

/// The bot's AI commands (ADR-0032): not there until AI review is on; then
/// `/describe` suggests a title and description that someone who may edit
/// the merge request applies, `/ask` answers in the asker's thread, one at a
/// time, for who may push. What the model writes runs no command.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_bots_ai_commands(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| {
        c.ai_review.enabled = true;
        c.ai_review.base_url = "http://models.internal/v1".into();
        c.ai_review.model = "m".into();
    })
    .await;
    let owner = srv.user("olivia", false).await;
    let rep = srv.user("rita", false).await;
    let (org, _, project) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "rita", "access_level": "reporter" })).await;
    let work = srv.work_dir("ai-cmds");
    seed_repo(&work).await;
    let remote = srv.http_url("olivia", "acme/platform/api");
    must(git(&work, &["push", "-q", &remote, "main"]).await);
    must(git(&work, &["checkout", "-q", "-b", "topic"]).await);
    commit_file(&work, "src/main.rs", "fn main() {\n    let x = 1 / 0;\n}\n", "divide").await;
    must(git(&work, &["push", "-q", &remote, "topic"]).await);
    wait_jobs(&srv.state).await;
    let iid = owner
        .ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": "topic", "title": "Draft: wip" }))
        .await["iid"]
        .as_i64()
        .unwrap();
    owner.ok_put(&format!("/api/v1/projects/{project}/bot"), json!({ "enabled": true })).await;
    let mr = format!("/api/v1/projects/{project}/merge_requests/{iid}");
    let commands = format!("/api/v1/projects/{project}/bot/commands");
    let ai_names = |v: &Value| {
        v.as_array().unwrap().iter().filter(|c| c["ai"] == true).map(|c| c["name"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    let notes = async |c: &Client| c.ok_get(&format!("{mr}/notes")).await.as_array().unwrap().clone();
    let from = |ns: &[Value], who: &str| {
        ns.iter()
            .filter(|n| n["author_username"].as_str().is_some_and(|a| a.starts_with(who)) && n["system"] == false)
            .cloned()
            .collect::<Vec<_>>()
    };

    // off: no AI command, and one written is none
    assert!(ai_names(&owner.ok_get(&commands).await).is_empty());
    let listed = owner.ok_get(&format!("/api/v1/projects/{project}/bot")).await["commands"].clone();
    assert!(!listed.as_array().unwrap().iter().any(|c| c == "ask"), "nor in the settings: {listed}");
    owner.ok_post(&format!("{mr}/notes"), json!({ "body": "/describe" })).await;
    let reply = from(&notes(&owner).await, "forgust-bot").pop().expect("the bot answers");
    assert!(reply["body"].as_str().unwrap().contains("`/describe`: there is no such command"), "{reply}");
    assert!(!reply["body"].as_str().unwrap().contains("`/ask`"), "not listed either: {reply}");

    owner.ok_put(&format!("/api/v1/projects/{project}/ai_review"), json!({ "enabled": true })).await;
    assert_eq!(ai_names(&owner.ok_get(&commands).await), ["review", "describe", "labels", "ask"]);
    let listed = owner.ok_get(&format!("/api/v1/projects/{project}/bot")).await["commands"].clone();
    assert!(listed.as_array().unwrap().iter().any(|c| c == "ask"), "the settings list them now: {listed}");
    let admin = srv.user("root", true).await;
    let mut runner = instance_runner(&srv, &admin, &[], true).await;

    // a Reporter cannot send the code to the model
    rep.ok_post(&format!("{mr}/notes"), json!({ "body": "/review" })).await;
    assert!(runner.idle().await, "no job for a Reporter");

    // the AI's 👀 on the comment that asked, while it is at work
    let eyes = async |note: &Value| -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM award_emoji a JOIN users u ON u.id = a.user_id WHERE a.note_id = $1 AND a.name = 'eyes' AND u.user_type = 'ai_review_bot'")
            .bind(note["id"].as_i64().unwrap())
            .fetch_one(&srv.state.db)
            .await
            .unwrap()
    };

    // /describe: suggested, then applied by a person
    let asked = owner.ok_post(&format!("{mr}/notes"), json!({ "body": "/describe" })).await;
    assert_eq!(eyes(&asked).await, 1, "at work");
    let job = runner.next().await;
    assert_eq!(job.get("FORGUST_AI_COMMAND").as_deref(), Some("describe"));
    assert_eq!(job.get("FORGUST_AI_QUESTION"), None);
    // one at a time
    owner.ok_post(&format!("{mr}/notes"), json!({ "body": "/ask Why?" })).await;
    let busy = from(&notes(&owner).await, "forgust-bot").pop().unwrap();
    assert!(busy["body"].as_str().unwrap().contains("already at work"), "{busy}");
    let st = owner.ok_get(&format!("{mr}/ai_review")).await;
    assert_eq!((st["working_on"].as_str(), st["describe"]["state"].as_str()), (Some("describe"), Some("pending")), "{st}");
    let mut r = review(&job, json!([]));
    r["description"] = json!({ "title": "Divide by zero", "body": "- Divides, ask @rita.\n\n/close" });
    report_and_finish(&srv, job, Some(r), true).await;
    let ns = notes(&owner).await;
    let suggestion = from(&ns, "ai-review-bot").pop().expect("the suggestion is posted");
    assert_eq!(suggestion["author_name"], "AI assistant", "it reviews, describes and answers");
    assert_eq!(eyes(&asked).await, 0, "done");
    // Apply goes under that comment
    assert_eq!(owner.ok_get(&format!("{mr}/ai_review")).await["describe"]["note_id"], suggestion["id"]);
    let body = suggestion["body"].as_str().unwrap();
    assert!(body.contains("**Title:** Divide by zero") && body.contains("- Divides, ask @rita."), "{body}");
    assert_eq!(owner.ok_get(&mr).await["state"], "opened", "what the model wrote runs no command");
    let st = owner.ok_get(&format!("{mr}/ai_review")).await;
    assert_eq!(st["working_on"], Value::Null);
    assert_eq!((st["describe"]["state"].as_str(), st["describe"]["can_apply"].as_bool()), (Some("posted"), Some(true)), "{st}");
    assert_eq!(rep.ok_get(&format!("{mr}/ai_review")).await["describe"]["can_apply"], false);
    let (code, _) = rep.post(&format!("{mr}/ai_review/description"), json!({})).await;
    assert_eq!(code, 403);
    let inbox = async || rep.ok_get("/api/v1/user/notifications").await["items"].as_array().unwrap().len();
    let before = inbox().await;
    let st = owner.ok_post(&format!("{mr}/ai_review/description"), json!({})).await;
    assert_eq!((st["describe"]["applied"].as_bool(), st["describe"]["can_apply"].as_bool()), (Some(true), Some(false)), "{st}");
    let m = owner.ok_get(&mr).await;
    assert_eq!((m["title"].as_str(), m["description"].as_str()), (Some("Divide by zero"), Some("- Divides, ask @rita.\n\n/close")));
    assert_eq!(m["draft"], true, "the model's title says no \"Draft:\": a draft stays one");
    assert_eq!(inbox().await, before, "the model's mention notifies nobody, in nobody's name");
    let (code, _) = owner.post(&format!("{mr}/ai_review/description"), json!({})).await;
    assert_eq!(code, 409, "applied once");

    // /ask: the answer in the asker's thread, the question as written
    let asked = owner.ok_post(&format!("{mr}/notes"), json!({ "body": "Hmm.\n/ask Is $CI_JOB_TOKEN `1 / 0` right?" })).await;
    let job = runner.next().await;
    assert_eq!(job.get("FORGUST_AI_COMMAND").as_deref(), Some("ask"));
    assert_eq!(job.get("FORGUST_AI_QUESTION").as_deref(), Some("Is $CI_JOB_TOKEN `1 / 0` right?"));
    let mut r = review(&job, json!([]));
    r["answer"] = json!("No: it panics.\n/merge");
    report_and_finish(&srv, job, Some(r), true).await;
    let answer = from(&notes(&owner).await, "ai-review-bot").pop().unwrap();
    assert_eq!(answer["parent_id"], asked["id"], "{answer}");
    let body = answer["body"].as_str().unwrap();
    assert!(body.starts_with("> Is $CI_JOB_TOKEN `1 / 0` right?\n\nNo: it panics.\n/merge"), "{body}");
    assert_eq!(owner.ok_get(&mr).await["state"], "opened");
    assert_eq!(owner.ok_get(&format!("{mr}/ai_review")).await["latest"], Value::Null, "neither was a review");

    // an internal question's answer is internal, even once the question is deleted
    let asked = owner.ok_post(&format!("{mr}/notes"), json!({ "body": "/ask Is the secret safe?", "internal": true })).await;
    let job = runner.next().await;
    let (code, _) = owner.delete(&format!("{mr}/notes/{}", asked["id"])).await;
    assert_eq!(code, 200);
    let mut r = review(&job, json!([]));
    r["answer"] = json!("Yes.");
    report_and_finish(&srv, job, Some(r), true).await;
    let answer = from(&notes(&owner).await, "ai-review-bot").pop().unwrap();
    assert!(answer["body"].as_str().unwrap().contains("Is the secret safe?"), "{answer}");
    assert_eq!((answer["internal"].as_bool(), answer["parent_id"].clone()), (Some(true), Value::Null), "{answer}");

    // a report with nothing to post fails, once, and says so in the thread
    let asked = owner.ok_post(&format!("{mr}/notes"), json!({ "body": "Please.\n/describe", "internal": true })).await;
    let job = runner.next().await;
    let mut r = review(&job, json!([]));
    r["description"] = json!({ "title": "  ", "body": "x" });
    report_and_finish(&srv, job, Some(r), true).await;
    let st = owner.ok_get(&format!("{mr}/ai_review")).await;
    assert_eq!(
        (st["describe"]["state"].as_str(), st["describe"]["error"].as_str()),
        (Some("failed"), Some("the model wrote no title or description")),
        "{st}"
    );
    let said = from(&notes(&owner).await, "ai-review-bot").pop().unwrap();
    assert!(said["body"].as_str().unwrap().starts_with("`/describe` failed: [its job]("), "{said}");
    assert_eq!(
        (said["parent_id"].clone(), said["internal"].as_bool()),
        (asked["id"].clone(), Some(true)),
        "in its thread, internal as it: {said}"
    );
    assert_eq!(eyes(&asked).await, 0);

    // nothing is applied to a closed merge request
    owner.ok_post(&format!("{mr}/close"), json!({})).await;
    let (code, body) = owner.post(&format!("{mr}/ai_review/description"), json!({})).await;
    assert_eq!(code, 409, "{body}");
    assert!(body.to_string().contains("closed"), "{body}");
}

/// `/labels`: the project's labels are the choice, those that fit are
/// suggested, and someone who can push puts them on.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn suggested_labels_are_the_projects_and_applied_by_a_person(pool: sqlx::PgPool) {
    let (srv, owner, project, work) = with_ai(pool, 2).await;
    let rep = srv.user("rita", false).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/members"), json!({ "username": "rita", "access_level": "reporter" })).await;
    let admin = srv.user("root", true).await;
    let mut runner = instance_runner(&srv, &admin, &[], true).await;
    let iid = open(&srv, &owner, project, &work, "topic", "Divide").await;
    let mr = format!("/api/v1/projects/{project}/merge_requests/{iid}");
    let ask = async || owner.ok_post(&format!("{mr}/notes"), json!({ "body": "/labels" })).await;

    // nothing to choose from: refused, no job
    ask().await;
    assert!(last_note(&owner, &mr).await["body"].as_str().unwrap().contains("the project has no labels to choose from"));
    for (name, description) in [("bug", "Broken: $CI_JOB_TOKEN"), ("area/api", ""), ("kept", ""), ("backport/main", "")] {
        owner
            .ok_post(&format!("/api/v1/projects/{project}/labels"), json!({ "name": name, "color": "#ef4444", "description": description }))
            .await;
    }
    owner.ok_put(&format!("{mr}/labels"), json!({ "labels": ["kept"] })).await;

    let asked = ask().await;
    let job = runner.next().await;
    assert_eq!(job.get("FORGUST_AI_COMMAND").as_deref(), Some("labels"));
    let choices: Value = serde_json::from_str(&job.get("FORGUST_AI_LABELS").unwrap()).unwrap();
    assert_eq!(
        choices,
        json!([{ "name": "area/api", "description": "" }, { "name": "bug", "description": "Broken: $CI_JOB_TOKEN" }, { "name": "kept", "description": "" }]),
        "never a label that asks for a backport"
    );
    let mut r = review(&job, json!([]));
    r["labels"] = json!(["bug", "kept", "backport/main", "made up"]);
    report_and_finish(&srv, job, Some(r), true).await;
    let st = owner.ok_get(&format!("{mr}/ai_review")).await;
    assert_eq!(st["labels"]["labels"], json!(["bug"]), "not one it has, made up, or not offered: {st}");
    let note = last_note(&owner, &mr).await;
    assert_eq!(st["labels"]["note_id"], note["id"]);
    assert!(note["body"].as_str().unwrap().ends_with("\n\n`bug`"), "{note}");
    let labels = async || {
        let m = owner.ok_get(&mr).await;
        m["labels"].as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    assert_eq!(labels().await, ["kept"], "suggested, not put on");

    // who can push applies them, once, with those it has
    assert_eq!(rep.ok_get(&format!("{mr}/ai_review")).await["labels"]["can_apply"], false);
    assert_eq!(rep.post(&format!("{mr}/ai_review/labels"), json!({})).await.0, 403);
    let st = owner.ok_post(&format!("{mr}/ai_review/labels"), json!({})).await;
    assert_eq!((st["labels"]["applied"].as_bool(), st["labels"]["can_apply"].as_bool()), (Some(true), Some(false)), "{st}");
    assert_eq!(labels().await, ["bug", "kept"]);
    assert_eq!(owner.post(&format!("{mr}/ai_review/labels"), json!({})).await.0, 409, "applied once");

    // none fits: said in the thread of who asked
    let again = ask().await;
    assert_ne!(again["id"], asked["id"]);
    let job = runner.next().await;
    let mut r = review(&job, json!([]));
    r["labels"] = json!([]);
    report_and_finish(&srv, job, Some(r), true).await;
    let said = last_note(&owner, &mr).await;
    assert_eq!(said["parent_id"], again["id"], "{said}");
    assert!(said["body"].as_str().unwrap().contains("suggests no other label"), "{said}");
}

/// What a project has the AI do by itself: once per merge request, when it is
/// ready, one command after the other, within the instance's limit.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_ai_acts_by_itself_on_a_ready_merge_request(pool: sqlx::PgPool) {
    let (srv, owner, project, work) = with_ai(pool, 1).await;
    let settings = format!("/api/v1/projects/{project}/ai_review");
    let admin = srv.user("root", true).await;
    let mut runner = instance_runner(&srv, &admin, &[], true).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/labels"), json!({ "name": "bug", "color": "#ef4444", "description": "" })).await;

    // off unless chosen
    let auto = |s: &Value| (s["auto_describe"].clone(), s["auto_labels"].clone(), s["auto_review"].clone());
    assert_eq!(auto(&owner.ok_get(&settings).await), (json!("off"), json!("off"), json!(false)));
    open(&srv, &owner, project, &work, "quiet", "Quiet").await;
    wait_jobs(&srv.state).await;
    assert!(runner.idle().await, "nothing by itself");
    let (code, body) = owner.put(&settings, json!({ "auto_labels": "sometimes" })).await;
    assert!((400..500).contains(&code), "{code} {body}");
    // one at a time: each leaves the others, and whether it is on, as they were
    owner.ok_put(&settings, json!({ "auto_review": true })).await;
    owner.ok_put(&settings, json!({ "auto_labels": "suggest" })).await;
    let s = owner.ok_put(&settings, json!({ "auto_describe": "suggest" })).await;
    assert_eq!(auto(&s), (json!("suggest"), json!("suggest"), json!(true)));
    assert_eq!(s["enabled"], true);
    assert_eq!(auto(&owner.ok_put(&settings, json!({ "enabled": true })).await), auto(&s), "kept when not said");

    // a draft waits until it is ready
    let iid = open(&srv, &owner, project, &work, "topic", "Draft: divide").await;
    let mr = format!("/api/v1/projects/{project}/merge_requests/{iid}");
    wait_jobs(&srv.state).await;
    assert!(runner.idle().await, "a draft");
    owner.ok_put(&mr, json!({ "title": "Divide" })).await;
    wait_jobs(&srv.state).await;
    let first = runner.next().await;
    assert_eq!(first.get("FORGUST_AI_COMMAND").as_deref(), Some("describe"));
    // one at a time, on the merge request and on the instance
    let other = open(&srv, &owner, project, &work, "other", "Other").await;
    wait_jobs(&srv.state).await;
    assert!(runner.idle().await, "the only place is taken");

    // pushed to meanwhile: described again, as it is now; nothing is said of it
    must(git(&work, &["checkout", "-q", "topic"]).await);
    commit_file(&work, "src/more.rs", "fn more() {}\n", "more").await;
    must(git(&work, &["push", "-q", "origin", "topic"]).await);
    wait_jobs(&srv.state).await;
    let mut r = review(&first, json!([]));
    r["description"] = json!({ "title": "Old", "body": "Old" });
    report_and_finish(&srv, first, Some(r), true).await;
    wait_jobs(&srv.state).await;

    // each in turn, both merge requests', whatever the order between the two
    let mut seen = Vec::new();
    for _ in 0..6 {
        let job = runner.next().await;
        let command = job.get("FORGUST_AI_COMMAND").unwrap();
        seen.push((job.get("CI_MERGE_REQUEST_IID").unwrap(), command.clone()));
        let mut r = review(&job, json!([]));
        match command.as_str() {
            "describe" => r["description"] = json!({ "title": "New", "body": "New" }),
            // none fits: nobody asked, so nothing is said
            "labels" => r["labels"] = json!([]),
            _ => {}
        }
        report_and_finish(&srv, job, Some(r), true).await;
        wait_jobs(&srv.state).await;
    }
    for i in [iid, other] {
        let mut of: Vec<&str> = seen.iter().filter(|(n, _)| *n == i.to_string()).map(|(_, c)| c.as_str()).collect();
        // described again: queued once its report is read, by when the labels may have been asked for
        if i == iid && of[0] == "labels" {
            of.swap(0, 1);
        }
        assert_eq!(of, ["describe", "labels", "review"], "!{i}: {seen:?}");
    }
    let notes = owner.ok_get(&format!("{mr}/notes")).await;
    let said: Vec<&str> = notes
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["author_username"].as_str().is_some_and(|a| a.starts_with("ai-review-bot")) && n["system"] == false)
        .map(|n| n["body"].as_str().unwrap())
        .collect();
    assert_eq!(said.len(), 2, "its description and its review: {said:?}");
    assert!(said[0].starts_with("**AI description**") && said[1].starts_with("**AI review**"), "{said:?}");
    assert_eq!(owner.ok_get(&mr).await["title"], "Divide", "suggested, not applied");

    // once per merge request
    owner.ok_put(&mr, json!({ "title": "Draft: Divide" })).await;
    owner.ok_put(&mr, json!({ "title": "Divide" })).await;
    wait_jobs(&srv.state).await;
    assert!(runner.idle().await, "gone over already");
}

/// Applied without a person, where the project chose so: what the author
/// wrote stays, and no issue is closed on a model's word.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn automatic_suggestions_are_applied_when_the_project_says_so(pool: sqlx::PgPool) {
    let (srv, owner, project, work) = with_ai(pool, 1).await;
    let settings = format!("/api/v1/projects/{project}/ai_review");
    let admin = srv.user("root", true).await;
    let mut runner = instance_runner(&srv, &admin, &[], true).await;
    for name in ["bug", "kept"] {
        owner.ok_post(&format!("/api/v1/projects/{project}/labels"), json!({ "name": name, "color": "#ef4444", "description": "" })).await;
    }
    for title in ["One", "Two"] {
        owner.ok_post(&format!("/api/v1/projects/{project}/issues"), json!({ "title": title })).await;
    }
    owner.ok_put(&settings, json!({ "auto_describe": "apply", "auto_labels": "apply" })).await;

    // two merge requests: the second's description closes an issue its author did not say
    for (branch, model_says) in [("topic", "- Divides, closes #1"), ("other", "- Divides, closes #2")] {
        let iid = open(&srv, &owner, project, &work, branch, "Divide").await;
        let mr = format!("/api/v1/projects/{project}/merge_requests/{iid}");
        owner.ok_put(&mr, json!({ "description": "Closes #1" })).await;
        owner.ok_put(&format!("{mr}/labels"), json!({ "labels": ["kept"] })).await;
        wait_jobs(&srv.state).await;
        let job = runner.next().await;
        let mut r = review(&job, json!([]));
        r["description"] = json!({ "title": "Divide by zero", "body": model_says });
        report_and_finish(&srv, job, Some(r), true).await;
        wait_jobs(&srv.state).await;
        let (m, st) = (owner.ok_get(&mr).await, owner.ok_get(&format!("{mr}/ai_review")).await);
        let all = owner.ok_get(&format!("{mr}/notes")).await;
        let all = all.as_array().unwrap();
        if branch == "topic" {
            assert_eq!(m["title"], "Divide by zero");
            assert_eq!(m["description"], "Closes #1\n\n---\n\n- Divides, closes #1", "under the author's text");
            assert_eq!((st["describe"]["applied"].as_bool(), st["describe"]["can_apply"].as_bool()), (Some(true), Some(false)), "{st}");
            let was = |n: &Value| {
                let said = n["body"].as_str().unwrap();
                n["system"] == true
                    && said.starts_with("wrote the title and the description (`")
                    && said.ends_with("): the title was `Divide`")
            };
            assert!(all.iter().any(was), "the author's title is kept: {all:?}");
            assert!(all.iter().all(|n| n["system"] == true), "no comment for what is applied: {all:?}");
        } else {
            assert_eq!((m["title"].as_str(), m["description"].as_str()), (Some("Divide"), Some("Closes #1")), "left to a person");
            assert_eq!((st["describe"]["applied"].as_bool(), st["describe"]["can_apply"].as_bool()), (Some(false), Some(true)), "{st}");
            let note = all.iter().find(|n| n["system"] == false).expect("a comment to apply it from");
            assert!(note["body"].as_str().unwrap().contains("**Apply description**"), "{note}");
        }

        let job = runner.next().await;
        let mut r = review(&job, json!([]));
        r["labels"] = json!(["bug"]);
        report_and_finish(&srv, job, Some(r), true).await;
        wait_jobs(&srv.state).await;
        let m = owner.ok_get(&mr).await;
        assert_eq!(m["labels"].as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap()).collect::<Vec<_>>(), ["bug", "kept"]);
        let all = owner.ok_get(&format!("{mr}/notes")).await;
        let comments = all.as_array().unwrap().iter().filter(|n| n["system"] == false).count();
        assert_eq!(comments, usize::from(branch == "other"), "the labels are in the activity alone: {all}");
        let st = owner.ok_get(&format!("{mr}/ai_review")).await;
        assert_eq!((st["labels"]["applied"].as_bool(), st["labels"]["can_apply"].as_bool()), (Some(true), Some(false)), "{st}");
    }

    // the model could not read it all: left to a person, who is told how much it read
    let iid = open(&srv, &owner, project, &work, "third", "Divide").await;
    let mr = format!("/api/v1/projects/{project}/merge_requests/{iid}");
    wait_jobs(&srv.state).await;
    for what in ["describe", "labels"] {
        let job = runner.next().await;
        let mut r = review(&job, json!([]));
        // files left out, or only parts of them
        let partly = if what == "describe" {
            r["left_out"] = json!(1);
            ""
        } else {
            r["trimmed"] = json!(true);
            ", without the parts that only delete lines"
        };
        r["description"] = json!({ "title": "Divide by zero", "body": "- Divides" });
        r["labels"] = json!(["bug"]);
        report_and_finish(&srv, job, Some(r), true).await;
        wait_jobs(&srv.state).await;
        let st = owner.ok_get(&format!("{mr}/ai_review")).await;
        assert_eq!((st[what]["applied"].as_bool(), st[what]["can_apply"].as_bool()), (Some(false), Some(true)), "{what}: {st}");
        let note = last_note(&owner, &mr).await;
        assert!(note["body"].as_str().unwrap().contains(&format!(" Read 1 of 2 files{partly}. Whoever")), "{note}");
    }
    let m = owner.ok_get(&mr).await;
    assert_eq!((m["title"].as_str(), m["labels"].as_array().map(Vec::len)), (Some("Divide"), Some(0)), "{m}");

    // asked by hand: suggested, as ever
    let mr = format!("/api/v1/projects/{project}/merge_requests/1");
    owner.ok_post(&format!("{mr}/notes"), json!({ "body": "/describe" })).await;
    let job = runner.next().await;
    let mut r = review(&job, json!([]));
    r["description"] = json!({ "title": "Another", "body": "x" });
    report_and_finish(&srv, job, Some(r), true).await;
    assert_eq!(owner.ok_get(&mr).await["title"], "Divide by zero");
}

/// Applied once per merge request: not again by a retried job, whether the
/// merge request moved on or not, nor over what someone writes meanwhile.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_retried_job_applies_nothing_again(pool: sqlx::PgPool) {
    let (srv, owner, project, work) = with_ai(pool, 1).await;
    let admin = srv.user("root", true).await;
    let mut runner = instance_runner(&srv, &admin, &[], true).await;
    owner.ok_put(&format!("/api/v1/projects/{project}/ai_review"), json!({ "auto_describe": "apply" })).await;
    let iid = open(&srv, &owner, project, &work, "topic", "Divide").await;
    let mr = format!("/api/v1/projects/{project}/merge_requests/{iid}");
    owner.ok_put(&mr, json!({ "description": "Mine" })).await;
    wait_jobs(&srv.state).await;
    let job = runner.next().await;
    let mut last = job.get("CI_JOB_ID").unwrap();
    let mut r = review(&job, json!([]));
    r["description"] = json!({ "title": "First", "body": "```rust\nunclosed" });
    report_and_finish(&srv, job, Some(r), true).await;
    wait_jobs(&srv.state).await;
    let after = owner.ok_get(&mr).await;
    assert_eq!((after["title"].as_str(), after["description"].as_str()), (Some("First"), Some("Mine\n\n---\n\n```rust\nunclosed")));

    for pushed in [false, true] {
        if pushed {
            commit_file(&work, "src/more.rs", "fn more() {}\n", "more").await;
            must(git(&work, &["push", "-q", "origin", "topic"]).await);
            wait_jobs(&srv.state).await;
        }
        owner.ok_post(&format!("/api/v1/projects/{project}/jobs/{last}/retry"), json!({})).await;
        let job = runner.next().await;
        last = job.get("CI_JOB_ID").unwrap();
        let mut r = review(&job, json!([]));
        r["description"] = json!({ "title": "Second", "body": "Second" });
        report_and_finish(&srv, job, Some(r), true).await;
        wait_jobs(&srv.state).await;
        let m = owner.ok_get(&mr).await;
        assert_eq!((&m["title"], &m["description"]), (&after["title"], &after["description"]), "pushed: {pushed}");
        let all = owner.ok_get(&format!("{mr}/notes")).await;
        assert!(all.as_array().unwrap().iter().all(|n| n["system"] == true), "nothing more said: {all}");
        assert!(runner.idle().await, "not asked again");
    }
}

/// A review some of whose requests failed: what it missed is the next one's
/// too, which starts where the last complete one ended.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_review_that_missed_files_is_not_where_the_next_starts(pool: sqlx::PgPool) {
    let (srv, owner, project, work) = with_ai(pool, 1).await;
    let admin = srv.user("root", true).await;
    let mut runner = instance_runner(&srv, &admin, &[], true).await;
    let iid = open(&srv, &owner, project, &work, "topic", "Divide").await;
    let path = format!("/api/v1/projects/{project}/merge_requests/{iid}/ai_review");
    let mut bases = Vec::new();
    let mut heads = Vec::new();
    for failed in [2, 0, 0] {
        owner.ok_post(&path, json!({})).await;
        let job = runner.next().await;
        bases.push(job.get("FORGUST_REVIEW_BASE_SHA").unwrap());
        heads.push(job.get("FORGUST_REVIEW_HEAD_SHA").unwrap());
        let mut r = review(&job, json!([]));
        r["failed"] = json!(failed);
        report_and_finish(&srv, job, Some(r), true).await;
        wait_jobs(&srv.state).await;
        let latest = owner.ok_get(&path).await["latest"].clone();
        assert_eq!(latest["state"], "posted");
        assert_eq!(latest["error"].as_str(), (failed > 0).then_some("2 files not read: a request to the model failed"));
        commit_file(&work, &format!("src/more{}.rs", heads.len()), "fn more() {}\n", "more").await;
        must(git(&work, &["push", "-q", "origin", "topic"]).await);
        wait_jobs(&srv.state).await;
    }
    assert_eq!(bases[1], bases[0], "all of it again");
    assert_eq!(bases[2], heads[1], "since the complete one");
}

/// What waits for a place: not started for who was blocked meanwhile; and a
/// backport is not gone over by itself.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn what_waits_is_checked_again(pool: sqlx::PgPool) {
    let (srv, owner, project, work) = with_ai(pool, 1).await;
    let admin = srv.user("root", true).await;
    let mut runner = instance_runner(&srv, &admin, &[], true).await;
    owner.ok_put(&format!("/api/v1/projects/{project}/ai_review"), json!({ "auto_review": true })).await;
    open(&srv, &owner, project, &work, "topic", "Divide").await;
    wait_jobs(&srv.state).await;
    let first = runner.next().await;
    let dave = srv.user("dave", false).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    open(&srv, &dave, project, &work, "other", "Other").await;
    wait_jobs(&srv.state).await;
    let waiting = async || sqlx::query_scalar::<_, i64>("SELECT count(*) FROM ai_review_queue").fetch_one(&srv.state.db).await.unwrap();
    assert_eq!(waiting().await, 1);
    sqlx::query("UPDATE users SET state = 'blocked' WHERE username = 'dave'").execute(&srv.state.db).await.unwrap();
    let r = review(&first, json!([]));
    report_and_finish(&srv, first, Some(r), true).await;
    wait_jobs(&srv.state).await;
    assert!(runner.idle().await, "not in the name of who was blocked");
    assert_eq!(waiting().await, 0);

    // made by Forgust from changes gone over already
    let mr = forgust_db::merge_requests::find(&srv.state.db, project, 1).await.unwrap().unwrap();
    let user = forgust_db::users::find(&srv.state.db, mr.author_id.unwrap()).await.unwrap().unwrap();
    let p = forgust_db::projects::find(&srv.state.db, project).await.unwrap().unwrap();
    must(git(&work, &["push", "-q", "origin", "topic:refs/heads/copy"]).await);
    wait_jobs(&srv.state).await;
    let req = forgust_server::services::mr::CreateMr {
        source_branch: "copy",
        target_branch: "main",
        title: "Copy",
        description: "",
        draft: false,
        squash: false,
        stack_on: None,
        remove_source_branch: false,
        generated: true,
    };
    forgust_server::services::mr::create(&srv.state, &forgust_server::auth::Principal::member(user), &p, req).await.unwrap();
    wait_jobs(&srv.state).await;
    assert!(runner.idle().await, "a generated merge request is left alone");
}

/// An instance with AI review set up, `places` runs at once, and a project
/// that has it on: (server, its owner, project, a clone).
async fn with_ai(pool: sqlx::PgPool, places: u32) -> (TestServer, Client, i64, std::path::PathBuf) {
    let srv = TestServer::start_with(pool, |c| {
        c.ai_review.enabled = true;
        c.ai_review.base_url = "http://models.internal/v1".into();
        c.ai_review.model = "m".into();
        c.ai_review.max_concurrent = places;
    })
    .await;
    let owner = srv.user("olivia", false).await;
    let (_, _, project) = org_project(&owner).await;
    let project = project.to_string().parse().unwrap();
    let work = srv.work_dir("ai-auto");
    seed_repo(&work).await;
    must(git(&work, &["remote", "add", "origin", &srv.http_url("olivia", "acme/platform/api")]).await);
    must(git(&work, &["push", "-q", "origin", "main"]).await);
    owner.ok_put(&format!("/api/v1/projects/{project}/bot"), json!({ "enabled": true })).await;
    owner.ok_put(&format!("/api/v1/projects/{project}/ai_review"), json!({ "enabled": true })).await;
    (srv, owner, project, work)
}

/// A merge request of a new `branch` of main.
async fn open(srv: &TestServer, owner: &Client, project: i64, work: &std::path::Path, branch: &str, title: &str) -> i64 {
    must(git(work, &["checkout", "-q", "-b", branch, "main"]).await);
    commit_file(work, &format!("src/{branch}.rs"), "fn divide() -> i32 {\n    1 / 0\n}\n", branch).await;
    must(git(work, &["push", "-q", "origin", branch]).await);
    wait_jobs(&srv.state).await;
    let body = json!({ "source_branch": branch, "title": title });
    owner.ok_post(&format!("/api/v1/projects/{project}/merge_requests"), body).await["iid"].as_i64().unwrap()
}

/// The newest comment a person or a bot wrote.
async fn last_note(c: &Client, mr: &str) -> Value {
    let notes = c.ok_get(&format!("{mr}/notes")).await;
    notes.as_array().unwrap().iter().filter(|n| n["system"] == false).max_by_key(|n| n["id"].as_i64()).unwrap().clone()
}

/// A renamed file: the job names it by its new path, removed lines too. A
/// merge of the target branch into the merge request: the next review is of
/// all of it again, never of what the merge brought in.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn renamed_files_and_merges_of_the_target_branch(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| {
        c.ai_review.enabled = true;
        c.ai_review.base_url = "http://models.internal/v1".into();
        c.ai_review.model = "m".into();
    })
    .await;
    let owner = srv.user("olivia", false).await;
    let (_, _, project) = org_project(&owner).await;
    let work = srv.work_dir("ai-rename");
    seed_repo(&work).await;
    let lines: Vec<String> = (1..=10).map(|i| format!("pub const N{i}: u32 = {i};")).collect();
    commit_file(&work, "src/consts.rs", &(lines.join("\n") + "\n"), "consts").await;
    let remote = srv.http_url("olivia", "acme/platform/api");
    must(git(&work, &["push", "-q", &remote, "main"]).await);
    must(git(&work, &["checkout", "-q", "-b", "topic"]).await);
    must(git(&work, &["mv", "src/consts.rs", "src/app.rs"]).await);
    let kept: Vec<&String> = lines.iter().filter(|l| !l.contains("N2:")).collect();
    std::fs::write(work.join("src/app.rs"), kept.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    must(git(&work, &["commit", "-q", "-am", "rename, drop N2"]).await);
    must(git(&work, &["push", "-q", &remote, "topic"]).await);
    wait_jobs(&srv.state).await;
    let iid = owner
        .ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": "topic", "title": "Rename" }))
        .await["iid"]
        .as_i64()
        .unwrap();
    owner.ok_put(&format!("/api/v1/projects/{project}/ai_review"), json!({ "enabled": true })).await;
    let admin = srv.user("root", true).await;
    let mut runner = instance_runner(&srv, &admin, &[], true).await;
    let path = format!("/api/v1/projects/{project}/merge_requests/{iid}/ai_review");
    owner.ok_post(&path, json!({})).await;
    let job = runner.next().await;
    let comments = json!([{ "path": "src/app.rs", "old_line": 2, "body": "N2 is still used." }]);
    let first_head = job.get("FORGUST_REVIEW_HEAD_SHA").unwrap();
    let report = review(&job, comments);
    report_and_finish(&srv, job, Some(report), true).await;
    let st = owner.ok_get(&path).await;
    assert_eq!(st["latest"]["comments_posted"], 1, "{st}");
    let notes = owner.ok_get(&format!("/api/v1/projects/{project}/merge_requests/{iid}/notes")).await;
    let n = notes.as_array().unwrap().iter().find(|n| n["old_line"] == 2).unwrap_or_else(|| panic!("{notes}"));
    assert_eq!((n["old_path"].as_str(), n["new_path"].as_str()), (Some("src/consts.rs"), Some("src/app.rs")));

    // main moves on and is merged into the branch: a review of all of it again
    must(git(&work, &["checkout", "-q", "main"]).await);
    commit_file(&work, "README.md", "# Demo\n\nMore.\n", "readme").await;
    must(git(&work, &["push", "-q", &remote, "main"]).await);
    must(git(&work, &["checkout", "-q", "topic"]).await);
    must(git(&work, &["merge", "-q", "--no-edit", "main"]).await);
    must(git(&work, &["push", "-q", &remote, "topic"]).await);
    wait_jobs(&srv.state).await;
    owner.ok_post(&path, json!({})).await;
    let job = runner.next().await;
    let base = job.get("FORGUST_REVIEW_BASE_SHA").unwrap();
    assert_ne!(base, first_head, "not since the last review: the merge would bring main's changes in");
    assert_eq!(Some(base), job.get("FORGUST_REVIEW_TARGET_SHA"), "the merge request's own base");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn listing_the_models_tests_the_endpoint_and_the_key(pool: sqlx::PgPool) {
    use axum::{Json, Router, http::HeaderMap, routing::get};
    let app = Router::new().route(
        "/v1/models",
        get(|h: HeaderMap| async move {
            if h.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer sk-good") {
                return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "Unauthorized" })));
            }
            (StatusCode::OK, Json(json!({ "object": "list", "data": [{ "id": "qwen" }, { "id": "llama" }] })))
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });

    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let admin = srv.user("root", true).await;
    let url = "/api/v1/admin/ai_review/models";
    assert_eq!(owner.post(url, json!({ "base_url": base })).await.0, 403);
    assert_eq!(admin.post(url, json!({ "base_url": "ftp://x" })).await.0, 400);

    let (s, e) = admin.post(url, json!({ "base_url": base, "api_key": "sk-bad" })).await;
    assert_eq!(s, 400);
    assert!(e.to_string().contains("refused the key"), "{e}");
    let ok = admin.ok_post(url, json!({ "base_url": format!("{base}/"), "api_key": "sk-good" })).await;
    assert_eq!(ok["models"], json!(["llama", "qwen"]));

    // no key given: the saved one
    let mut a = admin.ok_get("/api/v1/admin/ai_review").await;
    a["base_url"] = json!(base);
    a["api_key"] = json!("sk-good");
    admin.ok_put("/api/v1/admin/ai_review", a).await;
    assert_eq!(admin.ok_post(url, json!({ "base_url": base })).await["models"], json!(["llama", "qwen"]));

    // nothing listening
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let (s, e) = admin.post(url, json!({ "base_url": format!("http://127.0.0.1:{port}/v1") })).await;
    assert_eq!(s, 400);
    assert!(e.to_string().contains("could not reach"), "{e}");
}
