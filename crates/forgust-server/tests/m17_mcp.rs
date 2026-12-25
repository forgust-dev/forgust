//! The built-in MCP server (ADR-0025). An MCP client's view: tokens
//! and scopes, the tools acting with the token user's permissions, writes
//! audited, and the OAuth sign-in (registration, consent, PKCE, refresh).

mod common;

use base64::Engine;
use common::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const REPO: &str = "acme/platform/api";

/// The user's MCP assistant named `name`, once its list shows a `tool` call (calls are kept after answering).
async fn agent_with(c: &Client, name: &str, tool: &str) -> Value {
    eventually(&format!("{name}'s {tool} listed"), std::time::Duration::from_secs(10), || async {
        let list = c.ok_get("/api/v1/user/mcp_agents").await;
        assert_eq!(list["enabled"], true);
        let a = list["agents"].as_array().unwrap().iter().find(|a| a["agent"]["name"] == name)?.clone();
        a["calls"].as_array().unwrap().iter().any(|x| x["tool"] == tool).then_some(a)
    })
    .await
}

async fn token(c: &Client, name: &str, scopes: &[&str]) -> String {
    c.ok_post("/api/v1/user/tokens", json!({ "name": name, "scopes": scopes })).await["token"].as_str().unwrap().to_string()
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn refused_personal_tokens_keep_oauth_discovery_and_are_audited(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let user_id = srv.user_id("olivia").await;
    let initialize = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} });
    let revoked = owner.ok_post("/api/v1/user/tokens", json!({ "name": "revoked", "scopes": ["mcp"] })).await;
    let expired = owner.ok_post("/api/v1/user/tokens", json!({ "name": "expired", "scopes": ["mcp"] })).await;
    let revoked_id = revoked["id"].as_i64().unwrap();
    let expired_id = expired["id"].as_i64().unwrap();
    assert_eq!(owner.delete(&format!("/api/v1/user/tokens/{revoked_id}")).await.0, 200);
    sqlx::query("UPDATE personal_access_tokens SET expires_at = now() - interval '1 minute' WHERE id = $1")
        .bind(expired_id)
        .execute(&srv.state.db)
        .await
        .unwrap();

    let revoked_secret = revoked["token"].as_str().unwrap();
    let rest = Client::with_token(&srv.base, revoked_secret);
    assert_eq!(rest.get("/api/v1/user/tokens/self").await.0, 401);

    let metadata = format!("Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/api/v4/mcp\"", srv.base);
    for (token, reason) in [(&revoked, "revoked"), (&expired, "expired")] {
        let response = Mcp::new(&srv, token["token"].as_str()).raw(initialize.clone()).await;
        assert_eq!(response.status(), 401);
        let message = format!("token {reason}");
        assert_eq!(
            response.headers()["www-authenticate"].to_str().unwrap(),
            format!("{metadata}, error=\"invalid_token\", error_description=\"{message}\"")
        );
        assert_eq!(response.json::<Value>().await.unwrap(), json!({ "error": "invalid_token", "error_description": message }));
    }

    // Blocked owners and unknown tokens retain the generic refusal.
    forgust_db::users::set_state(&srv.state.db, user_id, "blocked").await.unwrap();
    for secret in [revoked_secret, &format!("{}never-issued", forgust_server::crypto::prefix::PERSONAL)] {
        let response = Mcp::new(&srv, Some(secret)).raw(initialize.clone()).await;
        assert_eq!(response.status(), 401);
        assert_eq!(response.headers()["www-authenticate"].to_str().unwrap(), metadata);
        assert_eq!(response.json::<Value>().await.unwrap()["error_description"], "invalid or expired token");
    }
    let (status, body) = rest.get("/api/v1/user/tokens/self").await;
    assert_eq!((status, body["error"].as_str()), (401, Some("unauthorized")));

    // REST and MCP share a throttle for the same token and reason.
    let events = srv.audit_events("token_refused").await;
    assert_eq!(
        events,
        [
            ("anonymous".into(), Some(user_id), json!({ "reason": "revoked", "token_id": revoked_id })),
            ("anonymous".into(), Some(user_id), json!({ "reason": "expired", "token_id": expired_id })),
        ]
    );
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn tools_act_as_the_token_user(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let admin = srv.user("root", true).await;
    let owner = srv.user("olivia", false).await;
    let guest = srv.user("gus", false).await;
    let stranger = srv.user("sam", false).await;
    let (_org, _sub, p) = org_project(&owner).await;
    let work = srv.work_dir("mcp");
    seed_repo(&work).await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", REPO), "main"]).await);
    wait_jobs(&srv.state).await;
    owner.ok_post(&format!("/api/v1/projects/{p}/members"), json!({ "username": "gus", "access_level": "guest" })).await;

    // no token: 401 pointing at the OAuth metadata
    let r = Mcp::new(&srv, None).raw(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} })).await;
    assert_eq!(r.status(), 401);
    let www = r.headers()["www-authenticate"].to_str().unwrap().to_string();
    assert!(www.contains("/.well-known/oauth-protected-resource/api/v4/mcp"), "{www}");
    let meta = owner.ok_get("/.well-known/oauth-protected-resource/api/v4/mcp").await;
    assert_eq!(meta["resource"], format!("{}/api/v4/mcp", srv.state.cfg.server.external_url));

    let read = Mcp::new(&srv, Some(&token(&owner, "read", &["read_api"]).await));
    let write = Mcp::new(&srv, Some(&token(&owner, "write", &["api"]).await));

    // the handshake; notifications get 202
    let init = read
        .rpc("initialize", json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } }))
        .await;
    assert_eq!(init["protocolVersion"], "2025-06-18");
    assert_eq!(init["serverInfo"]["name"], "Forgust");
    assert!(init["instructions"].as_str().unwrap().contains("@olivia"));
    assert_eq!(read.raw(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).await.status(), 202);
    let old = read.rpc("initialize", json!({ "protocolVersion": "2024-11-05" })).await;
    assert_eq!(old["protocolVersion"], "2025-06-18", "an unknown version gets ours");

    // read tokens see read tools only
    let names = read.tools().await;
    assert!(names.contains(&"get_merge_request".to_string()) && !names.contains(&"create_issue".to_string()), "{names:?}");
    assert!(write.tools().await.contains(&"add_commit".to_string()));
    let (err, text) = read.call("create_issue", json!({ "project_id": p, "title": "x" })).await;
    assert!(err && text.contains("read-only"), "{text}");

    // code, marked as untrusted data
    let text = read.ok("get_repository_file", json!({ "project_id": REPO, "file_path": "src/main.rs" })).await;
    assert!(text.contains("hello, world") && text.contains("untrusted"), "{text}");
    let text = read.ok("get_repository_file", json!({ "project_id": p, "file_path": "src/main.rs", "max_lines": 1 })).await;
    assert!(text.contains("\"offset_line\": 2") && !text.contains("println"), "paged: {text}");
    let text = read.ok("get_project", json!({ "url": format!("{}/{REPO}", srv.state.cfg.server.external_url) })).await;
    assert!(text.contains("# Demo"), "the README: {text}");
    let text = read.ok("list_repository_tree", json!({ "project_id": p, "recursive": true })).await;
    assert!(text.contains("src/main.rs"), "{text}");
    // code search: the matching lines with their numbers; a Guest of the
    // private project finds nothing in it
    let text = read.ok("search_code", json!({ "query": "HELLO, world" })).await;
    assert!(text.contains(r#"2:     println!(\"hello, world\");"#) && text.contains("src/main.rs") && text.contains("untrusted"), "{text}");
    assert!(text.contains(&format!("/{REPO}/-/blob/main/src/main.rs")), "{text}");
    let text = read.ok("search_code", json!({ "query": r"print\w+!", "regex": true, "project_id": REPO, "language": "rust" })).await;
    assert!(text.contains("\"matching_lines\": 1"), "{text}");
    let (err, text) = read.call("search_code", json!({ "query": "he" })).await;
    assert!(err && text.contains("at least 3"), "{text}");
    let as_guest = Mcp::new(&srv, Some(&token(&guest, "g", &["read_api"]).await));
    let text = as_guest.ok("search_code", json!({ "query": "hello, world" })).await;
    assert!(text.contains("\"files\": []"), "{text}");
    let (err, _) = as_guest.call("search_code", json!({ "query": "hello, world", "project_id": REPO })).await;
    assert!(err);
    let text = read.ok("list_commits", json!({ "project_id": p })).await;
    assert!(text.contains("greet the world"), "{text}");
    let head: Value = serde_json::from_str(text.split("<forgust-data>").nth(1).unwrap().split("</forgust-data>").next().unwrap()).unwrap();
    let sha = head[0]["id"].as_str().unwrap();
    let text = read.ok("get_commit", json!({ "project_id": p, "sha": sha, "include": ["diff"] })).await;
    assert!(text.contains(r#"+    println!(\"hello, world\");"#), "{text}");
    let text = read.ok("get_blame", json!({ "project_id": p, "file_path": "src/main.rs", "start_line": 2, "end_line": 2 })).await;
    assert!(text.contains("greet the world"), "{text}");

    // writes: issues and comments, audited with the token
    let text = write
        .ok("create_issue", json!({ "project_id": p, "title": "Crash on start", "description": "steps", "assignee_usernames": ["olivia"] }))
        .await;
    assert!(text.contains("Done, as @olivia"), "{text}");
    write.ok("save_note", json!({ "project_id": p, "issue_iid": 1, "body": "looking" })).await;
    write.ok("update_issue", json!({ "project_id": p, "issue_iid": 1, "title": "Crash on start-up" })).await;
    let text = read.ok("get_issue", json!({ "project_id": p, "issue_iid": 1, "include": ["notes"] })).await;
    assert!(text.contains("Crash on start-up") && text.contains("looking"), "{text}");
    let text = read.ok("list_issues", json!({ "project_id": p })).await;
    assert!(text.contains("Crash on start-up"), "{text}");
    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_events WHERE action = 'mcp_tool_call' AND details->>'via' = 'mcp' AND details->>'token_id' IS NOT NULL",
    )
    .fetch_one(&srv.state.db)
    .await
    .unwrap();
    assert_eq!(audited, 3);

    // a merge request: a branch and a commit, opened, read with its diff, commented on a line
    write.ok("add_branch", json!({ "project_id": p, "branch": "fix", "ref": "main" })).await;
    write
        .ok(
            "add_commit",
            json!({ "project_id": p, "branch": "fix", "commit_message": "say bye", "actions": [{ "action": "update", "file_path": "src/main.rs", "content": "fn main() {\n    println!(\"bye\");\n}\n" }] }),
        )
        .await;
    write.ok("save_merge_request", json!({ "project_id": p, "source_branch": "fix", "title": "Say bye" })).await;
    let text = read.ok("get_merge_request", json!({ "project_id": p, "merge_request_iid": 1, "include": ["diffs", "commits"] })).await;
    assert!(text.contains(r#"+    println!(\"bye\");"#) && text.contains("say bye"), "{text}");
    assert!(text.contains(&format!("/{REPO}/-/merge_requests/1")), "{text}");
    write
        .ok("save_note", json!({ "project_id": p, "merge_request_iid": 1, "body": "why?", "file_path": "src/main.rs", "new_line": 2 }))
        .await;
    let text = read.ok("get_merge_request", json!({ "project_id": p, "merge_request_iid": 1, "include": ["discussions"] })).await;
    assert!(text.contains("why?") && text.contains("\"new_line\": 2"), "{text}");
    let r = read.rpc("resources/read", json!({ "uri": format!("forgust://projects/{p}/merge_requests/1/diff") })).await;
    assert!(r["contents"][0]["text"].as_str().unwrap().contains("+++ b/src/main.rs"), "{r}");

    // the user's work, the project's health, planning, releases
    let work = read.ok("get_my_work", json!({})).await;
    assert!(work.contains("Crash on start-up"), "the issue assigned to Olivia: {work}");
    read.ok("get_project_attention", json!({ "project_id": p })).await;
    write.ok("create_label", json!({ "project_id": p, "name": "docs", "color": "#428bca" })).await;
    let m = write.tool("save_milestone", json!({ "project_id": p, "title": "v1", "due_date": "2027-03-01" })).await;
    let mid = m["structuredContent"]["id"].as_i64().unwrap_or_else(|| panic!("{m}"));
    assert!(read.ok("list_milestones", json!({ "project_id": p })).await.contains("\"v1\""));
    write.ok("save_milestone", json!({ "project_id": p, "milestone_id": mid, "state_event": "close" })).await;
    assert!(read.ok("get_milestone", json!({ "project_id": p, "milestone_id": mid })).await.contains("closed"));
    write.ok("create_tag", json!({ "project_id": p, "tag_name": "v0.1.0", "ref": "main" })).await;
    write.ok("create_release", json!({ "project_id": p, "tag_name": "v0.1.0", "name": "First", "description": "- hello" })).await;
    assert!(read.ok("get_release", json!({ "project_id": p, "tag": "v0.1.0" })).await.contains("First"));
    let (err, _) = read.call("create_tag", json!({ "project_id": p, "tag_name": "v0.2.0", "ref": "main" })).await;
    assert!(err, "a read token tags nothing");
    let (err, _) = read.call("get_vulnerability", json!({ "project_id": p, "finding_id": 999 })).await;
    assert!(err, "no such finding");

    // code navigation answers from the project's index (empty, but no error, without one)
    read.ok("find_definitions", json!({ "project_id": p, "path": "src/main.rs", "line": 2, "column": 5 })).await;
    read.ok("find_references", json!({ "project_id": p, "path": "src/main.rs", "line": 1, "column": 4 })).await;

    // the thread resolved, the reviewer's signals read, labels set, closed and reopened, rebased, merged
    let disc: Value = {
        let t = read.ok("get_merge_request", json!({ "project_id": p, "merge_request_iid": 1, "include": ["discussions"] })).await;
        serde_json::from_str(t.split("<forgust-data>").nth(1).unwrap().split("</forgust-data>").next().unwrap()).unwrap()
    };
    let note_id = disc["discussions"][0]["id"].as_i64().unwrap();
    write.ok("resolve_discussion", json!({ "project_id": p, "merge_request_iid": 1, "note_id": note_id })).await;
    let mr = read
        .tool(
            "get_merge_request",
            json!({ "project_id": p, "merge_request_iid": 1, "include": ["discussions", "coverage", "security", "code_owners"] }),
        )
        .await;
    let mr = &mr["structuredContent"];
    assert_eq!(mr["discussions"][0]["resolved"], true, "{mr}");
    assert!(mr.get("coverage").is_some() && mr.get("security").is_some() && mr.get("code_owners").is_some(), "{mr}");
    owner.ok_post(&format!("/api/v1/projects/{p}/labels"), json!({ "name": "bug", "color": "#d9534f" })).await;
    let t = write.ok("save_merge_request", json!({ "project_id": p, "merge_request_iid": 1, "labels": ["bug"] })).await;
    assert!(t.contains("\"bug\""), "{t}");
    let t = write.ok("save_merge_request", json!({ "project_id": p, "merge_request_iid": 1, "state_event": "close" })).await;
    assert!(t.contains("\"state\": \"closed\""), "{t}");
    write.ok("save_merge_request", json!({ "project_id": p, "merge_request_iid": 1, "state_event": "reopen" })).await;
    let (err, t) = read.call("merge_merge_request", json!({ "project_id": p, "merge_request_iid": 1 })).await;
    assert!(err, "a read token merges nothing: {t}");
    write.ok("rebase_merge_request", json!({ "project_id": p, "merge_request_iid": 1 })).await;
    let t = write.ok("merge_merge_request", json!({ "project_id": p, "merge_request_iid": 1, "method": "squash" })).await;
    assert!(t.contains("\"state\": \"merged\""), "{t}");

    // a Guest reads issues, not code; a stranger sees nothing
    let g = Mcp::new(&srv, Some(&token(&guest, "g", &["mcp"]).await));
    assert!(!g.tools().await.contains(&"create_issue".to_string()), "mcp alone is read-only");
    g.ok("list_issues", json!({ "project_id": p })).await;
    let (err, _) = g.call("get_repository_file", json!({ "project_id": p, "file_path": "README.md" })).await;
    assert!(err, "guests cannot read code");
    let s = Mcp::new(&srv, Some(&token(&stranger, "s", &["api"]).await));
    let (err, text) = s.call("get_project", json!({ "project_id": p })).await;
    assert!(err, "{text}");
    let (err, _) = s.call("create_issue", json!({ "project_id": p, "title": "spam" })).await;
    assert!(err);

    // batches: at most 10 messages, each counted
    let batch = |n: usize| Value::Array((0..n).map(|i| json!({ "jsonrpc": "2.0", "id": i, "method": "ping" })).collect());
    let r: Value = read.raw(batch(11)).await.json().await.unwrap();
    assert_eq!(r["error"]["code"], -32600, "{r}");
    let r: Value = read.raw(batch(3)).await.json().await.unwrap();
    assert_eq!(r.as_array().unwrap().len(), 3);

    // people see which tokens used MCP
    let list = owner.ok_get("/api/v1/user/tokens").await;
    let used = |name: &str| list.as_array().unwrap().iter().find(|t| t["name"] == name).unwrap()["mcp_used_at"].is_string();
    assert!(used("read") && used("write"));

    // and which assistant each is, what it did: the tool, the project and the target, never the text
    write.rpc("initialize", json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "claude-code", "title": "Claude Code", "version": "2.1.3" } })).await;
    write.ok("save_note", json!({ "project_id": p, "issue_iid": 1, "body": "why?" })).await;
    let w = agent_with(&owner, "write", "save_note").await;
    assert_eq!(w["agent"]["client"], "Claude Code 2.1.3", "{w}");
    assert_eq!(w["active"], true);
    assert_eq!(w["agent"]["oauth"], false);
    let note = w["calls"].as_array().unwrap().iter().find(|x| x["tool"] == "save_note").unwrap();
    assert_eq!(
        (&note["project"], &note["target"], &note["write"], &note["ok"]),
        (&json!(REPO), &json!("#1"), &json!(true), &json!(true)),
        "{note}"
    );
    assert!(!w.to_string().contains("why?"), "a call's text stays out of the list: {w}");
    // its page: all its calls, the most recent first; nobody else's assistant
    let page = owner.ok_get(&format!("/api/v1/user/mcp_agents/{}", w["agent"]["id"])).await;
    let tools: Vec<&str> = page["calls"].as_array().unwrap().iter().map(|c| c["tool"].as_str().unwrap()).collect();
    assert_eq!(tools.first(), Some(&"save_note"), "{page}");
    assert!(tools.contains(&"create_issue") && page["next"].is_null(), "{page}");
    assert_eq!(guest.get(&format!("/api/v1/user/mcp_agents/{}", w["agent"]["id"])).await.0, 404);
    // a refused call is listed as failed; the guest's list is theirs alone
    let g = agent_with(&guest, "g", "get_repository_file").await;
    let refused = g["calls"].as_array().unwrap().iter().find(|x| x["tool"] == "get_repository_file").unwrap();
    assert_eq!((&refused["ok"], &refused["target"]), (&json!(false), &json!("README.md")), "{refused}");
    assert!(owner.ok_get("/api/v1/user/mcp_agents").await["agents"].as_array().unwrap().iter().all(|a| a["agent"]["name"] != "g"));
    // a project the guest can no longer see: their list no longer names it
    let listed = g["calls"].as_array().unwrap().iter().find(|x| x["tool"] == "list_issues").unwrap();
    assert_eq!(listed["project"], json!(REPO), "{listed}");
    let gus = srv.user_id("gus").await;
    assert_eq!(owner.delete(&format!("/api/v1/projects/{p}/members/{gus}")).await.0, 200);
    let after = guest.ok_get("/api/v1/user/mcp_agents").await;
    let calls = after["agents"].as_array().unwrap().iter().find(|a| a["agent"]["name"] == "g").unwrap()["calls"].clone();
    assert!(calls.as_array().unwrap().iter().all(|x| x["project"].is_null()), "{calls}");
    // a revoked token's assistant leaves the list
    let id = w["agent"]["id"].as_i64().unwrap();
    assert_eq!(owner.delete(&format!("/api/v1/user/tokens/{id}")).await.0, 200);
    assert!(owner.ok_get("/api/v1/user/mcp_agents").await["agents"].as_array().unwrap().iter().all(|a| a["agent"]["id"] != id));

    // administrators set how many calls are kept per assistant
    let kept = admin.ok_get("/api/v1/admin/settings").await;
    assert_eq!(kept["mcp_calls_kept"], 1000);
    let mut body = kept.clone();
    body["mcp_calls_kept"] = json!(5);
    assert_eq!(admin.put("/api/v1/admin/settings", body.clone()).await.0, 400);
    body["mcp_calls_kept"] = json!(20);
    assert_eq!(admin.ok_put("/api/v1/admin/settings", body).await["mcp_calls_kept"], 20);

    // administrators can turn it off
    let mut settings = admin.ok_get("/api/v1/admin/settings").await;
    assert_eq!(settings["mcp_enabled"], true);
    settings["mcp_enabled"] = json!(false);
    admin.ok_put("/api/v1/admin/settings", settings).await;
    assert_eq!(read.raw(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })).await.status(), 403);
}

fn challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn query(url: &str) -> std::collections::HashMap<String, String> {
    url::Url::parse(url).unwrap().query_pairs().into_owned().collect()
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn oauth_sign_in(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let http = reqwest::Client::new();
    let base = &srv.base;

    let meta = owner.ok_get("/.well-known/oauth-authorization-server").await;
    assert_eq!(meta["code_challenge_methods_supported"], json!(["S256"]));

    // registration: public clients with safe redirect addresses
    let reg = |body: Value| http.post(format!("{base}/oauth/register")).json(&body).send();
    assert_eq!(reg(json!({ "redirect_uris": ["http://evil.example/cb"] })).await.unwrap().status(), 400);
    // anyone may register: what is kept stays small
    let long = format!("http://127.0.0.1/{}", "a".repeat(2000));
    assert_eq!(reg(json!({ "redirect_uris": [long] })).await.unwrap().status(), 400, "a redirect address too long");
    let big = json!({ "redirect_uris": ["http://127.0.0.1/cb"], "client_name": "x".repeat(20_000) });
    assert_eq!(reg(big).await.unwrap().status(), 413, "a request too large");
    let r = reg(json!({ "client_name": "Test client", "redirect_uris": ["http://127.0.0.1/cb"] })).await.unwrap();
    assert_eq!(r.status(), 201);
    let client: Value = r.json().await.unwrap();
    let client_id = client["client_id"].as_str().unwrap();

    // the consent page's questions, then the person's answer
    let verifier = "a".repeat(20) + &"b".repeat(30);
    let auth = json!({ "client_id": client_id, "redirect_uri": "http://127.0.0.1:4567/cb", "response_type": "code",
                       "code_challenge": challenge(&verifier), "code_challenge_method": "S256", "scope": "mcp api" });
    let q: Vec<(String, String)> = auth.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect();
    let info: Value = owner.req(reqwest::Method::GET, "/api/v1/oauth/authorize").query(&q).send().await.unwrap().json().await.unwrap();
    assert_eq!((info["client_name"].as_str(), info["write_requested"].as_bool()), (Some("Test client"), Some(true)), "{info}");
    assert_eq!(owner.post("/api/v1/oauth/authorize", json!({ "allow": true, "state": "s", "client_id": client_id, "redirect_uri": "https://elsewhere.example/cb", "response_type": "code", "code_challenge": challenge(&verifier), "code_challenge_method": "S256" })).await.0, 400);
    let mut deny = auth.clone();
    deny["allow"] = json!(false);
    deny["state"] = json!("xyz");
    let r = owner.ok_post("/api/v1/oauth/authorize", deny).await;
    let back = query(r["redirect"].as_str().unwrap());
    assert_eq!((back["error"].as_str(), back["state"].as_str()), ("access_denied", "xyz"));
    let mut allow = auth.clone();
    allow["allow"] = json!(true);
    allow["write"] = json!(false);
    allow["state"] = json!("xyz");
    let r = owner.ok_post("/api/v1/oauth/authorize", allow).await;
    let redirect = r["redirect"].as_str().unwrap();
    assert!(redirect.starts_with("http://127.0.0.1:4567/cb?"), "{redirect}");
    let code = query(redirect)["code"].clone();

    // the token endpoint: PKCE checked, codes work once
    let token = |form: Vec<(&str, String)>| http.post(format!("{base}/oauth/token")).form(&form).send();
    let exchange = |v: &str| {
        vec![
            ("grant_type", "authorization_code".to_string()),
            ("code", code.clone()),
            ("client_id", client_id.to_string()),
            ("redirect_uri", "http://127.0.0.1:4567/cb".to_string()),
            ("code_verifier", v.to_string()),
        ]
    };
    let r = token(exchange(&"c".repeat(50))).await.unwrap();
    assert_eq!(r.status(), 400);
    assert_eq!(r.json::<Value>().await.unwrap()["error"], "invalid_grant");
    // (a failed try used the code up: get another)
    let mut allow = auth.clone();
    allow["allow"] = json!(true);
    let code = query(owner.ok_post("/api/v1/oauth/authorize", allow).await["redirect"].as_str().unwrap())["code"].clone();
    let exchange = vec![
        ("grant_type", "authorization_code".to_string()),
        ("code", code.clone()),
        ("client_id", client_id.to_string()),
        ("redirect_uri", "http://127.0.0.1:4567/cb".to_string()),
        ("code_verifier", verifier.clone()),
    ];
    let r = token(exchange.clone()).await.unwrap();
    assert_eq!(r.status(), 200);
    let t: Value = r.json().await.unwrap();
    assert_eq!(
        (t["token_type"].as_str(), t["scope"].as_str(), t["expires_in"].as_i64()),
        (Some("Bearer"), Some("mcp mcp_api"), Some(3600)),
        "{t}"
    );
    assert_eq!(token(exchange).await.unwrap().status(), 400, "a code works once");

    // the access token: read-only, as the person consented
    let access = t["access_token"].as_str().unwrap();
    let m = Mcp::new(&srv, Some(access));
    assert!(m.tools().await.contains(&"list_projects".to_string()));
    assert!(!m.tools().await.contains(&"create_issue".to_string()));

    // An expired access token can still be refreshed. Removal requires revocation.
    let list = owner.ok_get("/api/v1/user/tokens").await;
    let id = list.as_array().unwrap().iter().find(|t| t["name"] == "MCP: Test client").unwrap()["id"].as_i64().unwrap();
    sqlx::query("UPDATE personal_access_tokens SET expires_at = now() - interval '1 minute' WHERE id = $1")
        .bind(id)
        .execute(&srv.state.db)
        .await
        .unwrap();
    let list = owner.ok_get("/api/v1/user/tokens").await;
    let pat = list.as_array().unwrap().iter().find(|t| t["id"] == id).unwrap();
    assert_eq!(pat["has_unexpired_refresh_token"], true);
    let remove = format!("/api/v1/user/tokens/{id}/remove");
    assert_eq!(owner.post(&remove, json!({})).await.0, 404);

    // refresh: a new secret for the same token, the old one stops working
    let refresh = |rt: &str| {
        vec![("grant_type", "refresh_token".to_string()), ("refresh_token", rt.to_string()), ("client_id", client_id.to_string())]
    };
    let set_state =
        |state: &'static str| sqlx::query("UPDATE users SET state = $1 WHERE username = 'olivia'").bind(state).execute(&srv.state.db);
    set_state("blocked").await.unwrap();
    assert_eq!(token(refresh(t["refresh_token"].as_str().unwrap())).await.unwrap().status(), 400);
    set_state("active").await.unwrap();
    let t2: Value = token(refresh(t["refresh_token"].as_str().unwrap())).await.unwrap().json().await.unwrap();
    let access2 = t2["access_token"].as_str().unwrap();
    assert_eq!(Mcp::new(&srv, Some(access)).raw(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })).await.status(), 401);
    Mcp::new(&srv, Some(access2)).rpc("ping", json!({})).await;
    assert_eq!(token(refresh(t["refresh_token"].as_str().unwrap())).await.unwrap().status(), 400, "refresh tokens work once");
    let list = owner.ok_get("/api/v1/user/tokens").await;
    let mine: Vec<&Value> = list.as_array().unwrap().iter().filter(|x| x["name"] == "MCP: Test client").collect();
    assert_eq!(mine.len(), 1, "one entry per sign-in: {list}");

    // revoking it in the token list ends the client's access, refresh included
    assert_eq!(owner.delete(&format!("/api/v1/user/tokens/{}", mine[0]["id"])).await.0, 200);
    let r = token(refresh(t2["refresh_token"].as_str().unwrap())).await.unwrap();
    assert_eq!(r.status(), 400);
    owner.ok_post(&remove, json!({})).await;

    // allowing changes: an MCP write scope, never `api` (REST refuses it; code mode calls REST as `api`)
    let mut allow = auth.clone();
    allow["allow"] = json!(true);
    allow["write"] = json!(true);
    let code = query(owner.ok_post("/api/v1/oauth/authorize", allow).await["redirect"].as_str().unwrap())["code"].clone();
    let mut form = vec![
        ("grant_type", "authorization_code".to_string()),
        ("code", code),
        ("client_id", client_id.to_string()),
        ("redirect_uri", "http://127.0.0.1:4567/cb".to_string()),
        ("code_verifier", verifier.clone()),
    ];
    let w: Value = token(form.clone()).await.unwrap().json().await.unwrap();
    assert_eq!(w["scope"], "mcp mcp_api mcp_write", "{w}");
    let wt = w["access_token"].as_str().unwrap();
    assert!(Mcp::new(&srv, Some(wt)).tools().await.contains(&"create_issue".to_string()));
    let rest = Client::with_token(base, wt);
    assert_eq!(rest.get("/api/v1/user").await.0, 403, "REST refuses MCP tokens");
    assert_eq!(rest.post("/api/v1/projects", json!({ "name": "x" })).await.0, 403);

    // a refresh token used twice: someone has a copy, so the grant ends
    let rt = w["refresh_token"].as_str().unwrap().to_string();
    let w2: Value = token(refresh(&rt)).await.unwrap().json().await.unwrap();
    assert_eq!(token(refresh(&rt)).await.unwrap().status(), 400);
    assert_eq!(
        Mcp::new(&srv, Some(w2["access_token"].as_str().unwrap()))
            .raw(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
            .await
            .status(),
        401,
        "the reuse revoked the live token"
    );
    assert_eq!(token(refresh(w2["refresh_token"].as_str().unwrap())).await.unwrap().status(), 400, "and its refresh");
    form.clear();
}

/// Anyone may register an OAuth client: the ones nobody ever let in are
/// forgotten after a day; one that was stays, its tokens run out or not.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn unused_oauth_clients_are_forgotten(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let uid = owner.ok_get("/api/v1/user").await["id"].as_i64().unwrap();
    let db = &srv.state.db;
    let uris = ["http://127.0.0.1/cb".to_string()];
    for id in ["mcp-idle", "mcp-asking", "mcp-granted", "mcp-new"] {
        forgust_db::oauth::create_client(db, id, id, &uris).await.unwrap();
    }
    let later = chrono::Utc::now() + chrono::Duration::minutes(10);
    forgust_db::oauth::create_code(db, b"hash", "mcp-asking", uid, &uris[0], "challenge", &["mcp".to_string()], later).await.unwrap();
    forgust_db::oauth::granted(db, "mcp-granted").await.unwrap();
    sqlx::query("UPDATE oauth_clients SET created_at = now() - interval '40 days' WHERE client_id <> 'mcp-new'").execute(db).await.unwrap();
    assert_eq!(forgust_db::oauth::forget_unused(db).await.unwrap(), 1);
    let kept = |id: &'static str| async move { forgust_db::oauth::find_client(db, id).await.unwrap().is_some() };
    assert!(!kept("mcp-idle").await);
    assert!(kept("mcp-asking").await, "a consent is under way");
    assert!(kept("mcp-granted").await, "someone let it in: it may come back for consent with the same id");
    assert!(kept("mcp-new").await, "just registered");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn typed_answers_and_code_mode(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let admin = srv.user("root", true).await;
    let owner = srv.user("olivia", false).await;
    let guest = srv.user("gus", false).await;
    let (_org, _sub, p) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/projects/{p}/members"), json!({ "username": "gus", "access_level": "guest" })).await;
    owner.ok_post(&format!("/api/v1/projects/{p}/issues"), json!({ "title": "First" })).await;
    let read = Mcp::new(&srv, Some(&token(&owner, "read", &["read_api"]).await));
    let write = Mcp::new(&srv, Some(&token(&owner, "write", &["api"]).await));

    // typed answers: an output schema per tool, structuredContent next to the text
    let list = read.rpc("tools/list", json!({})).await;
    let schema = |name: &str| list["tools"].as_array().unwrap().iter().find(|t| t["name"] == name).unwrap()["outputSchema"].clone();
    assert_eq!(schema("list_issues")["properties"]["items"]["type"], "array");
    assert_eq!(schema("get_issue")["type"], "object");
    let r = read.tool("list_issues", json!({ "project_id": p })).await;
    assert_eq!(r["structuredContent"]["items"][0]["title"], "First", "{r}");
    let r = read.tool("get_mcp_server_version", json!({})).await;
    assert_eq!(r["structuredContent"]["user"], "olivia", "{r}");
    let r = write.tool("create_issue", json!({ "project_id": p, "title": "Second" })).await;
    assert_eq!(r["structuredContent"]["iid"], 2, "{r}");

    // code mode: off until an administrator turns it on
    assert!(!read.tools().await.contains(&"execute_api".to_string()));
    let (err, text) = read.call("execute_api", json!({ "code": "1" })).await;
    assert!(err && text.contains("code mode is off"), "{text}");
    let mut settings = admin.ok_get("/api/v1/admin/settings").await;
    assert_eq!(settings["mcp_code_mode"], false);
    settings["mcp_code_mode"] = json!(true);
    admin.ok_put("/api/v1/admin/settings", settings).await;
    let names = read.tools().await;
    assert!(names.contains(&"search_api".to_string()) && names.contains(&"get_issue".to_string()), "{names:?}");
    // `?tools=code`: those two only
    assert_eq!(read.tools_at("?tools=code").await, ["search_api", "execute_api"]);

    // search_api: scripts over the OpenAPI document
    let r = read.tool("search_api", json!({ "code": "Object.keys(spec.paths).filter((p) => p.endsWith('/issues'))" })).await;
    assert!(r["structuredContent"]["result"].as_array().unwrap().iter().any(|x| x == "/api/v1/projects/{id}/issues"), "{r}");

    // an `mcp` token alone (an OAuth grant from before code mode came) has no code mode:
    // search_api alone would find endpoints it cannot call
    let mcp_only = Mcp::new(&srv, Some(&token(&owner, "mcp", &["mcp"]).await));
    let names = mcp_only.tools().await;
    assert!(!names.contains(&"search_api".to_string()) && !names.contains(&"execute_api".to_string()), "{names:?}");
    assert!(names.contains(&"get_issue".to_string()), "{names:?}");
    for tool in ["execute_api", "search_api"] {
        let (err, text) = mcp_only.call(tool, json!({ "code": format!("forgust.get('/projects/{p}')") })).await;
        assert!(err && text.contains("connect it again"), "{tool}: {text}");
    }
    // `?tools=code` gives it the other tools, not an empty list
    let listed = mcp_only.tools_at("?tools=code").await;
    assert!(listed.contains(&"get_issue".to_string()) && !listed.contains(&"search_api".to_string()), "{listed:?}");

    // an OAuth client given code mode (`mcp_api`) reads through the API, within its consent
    // (the scopes the consent page gives: no personal token carries mcp_api or mcp_write)
    let oauth = |username: &'static str, scopes: &'static [&'static str]| {
        let srv = &srv;
        async move {
            let pat = forgust_server::crypto::random_token(forgust_server::crypto::prefix::PERSONAL);
            let scopes: Vec<String> = scopes.iter().map(|s| s.to_string()).collect();
            let (hash, prefix) = (forgust_server::crypto::token_hash(&pat), forgust_server::crypto::token_prefix(&pat));
            forgust_db::tokens::create_pat(&srv.state.db, srv.user_id(username).await, "MCP: client", &hash, &prefix, &scopes, None)
                .await
                .unwrap();
            Mcp::new(srv, Some(&pat))
        }
    };
    // a call `execute_api` refuses: its status and message
    async fn refused(m: &Mcp, method: &str, path: &str, body: Value) -> (i64, String) {
        let code = format!(
            "try {{ await forgust.{method}('{path}', {body}); return [0, 'made']; }} catch (e) {{ return [e.status, e.message]; }}"
        );
        let r = m.tool("execute_api", json!({ "code": code })).await;
        let r = &r["structuredContent"]["result"];
        (r[0].as_i64().unwrap_or(-1), r[1].as_str().unwrap_or_default().to_string())
    }
    let oauth_read = oauth("olivia", &["mcp", "mcp_api"]).await;
    let names = oauth_read.tools().await;
    assert!(names.contains(&"search_api".to_string()) && names.contains(&"execute_api".to_string()), "{names:?}");
    let r = oauth_read.tool("execute_api", json!({ "code": format!("return (await forgust.get('/projects/{p}')).id;") })).await;
    assert_eq!(r["structuredContent"]["result"], p, "{r}");
    // ...not changing things, which the person did not allow
    let (status, _) = refused(&oauth_read, "post", &format!("/projects/{p}/issues"), json!({ "title": "x" })).await;
    assert_eq!(status, 403);
    // ...nor reading CI variables, which a maintainer's read_api token can
    let (status, message) = refused(&oauth_read, "get", &format!("/projects/{p}/variables"), json!(null)).await;
    assert_eq!((status, message.contains("OAuth")), (403, true), "{message}");

    // execute_api: many calls, one answer, as the token's user (a `read_api` token reads)
    let code = format!(
        "const r = await forgust.get('/api/v1/projects/{p}/issues?state=all');\nconst list = r.issues ?? r.items ?? r;\nconsole.log(list.length);\n\
         const me = await forgust.get('/user');\nreturn {{ me: me.username, titles: list.map((i) => i.title).sort() }};"
    );
    let r = read.tool("execute_api", json!({ "code": code })).await;
    assert_eq!(r["structuredContent"]["result"], json!({ "me": "olivia", "titles": ["First", "Second"] }), "{r}");
    assert_eq!(r["structuredContent"]["logs"], json!(["2"]));
    assert!(r["content"][0]["text"].as_str().unwrap().contains("untrusted"), "{r}");

    // from near the bottom of its own stack, a call still has the thread's to run on
    let code = "const depth = (function g() { try { return 1 + g(); } catch { return 0; } })();\n\
                const down = (n) => (n ? down(n - 1) : forgust.get('/user'));\nreturn (await down(Math.floor(depth * 0.9))).username;";
    let r = read.tool("execute_api", json!({ "code": code })).await;
    assert_eq!(r["structuredContent"]["result"], "olivia", "{r}");

    // ...but does not write; a failed call throws with its status
    let code =
        format!("try {{ await forgust.post('/projects/{p}/issues', {{ title: 'x' }}); }} catch (e) {{ return [e.status, e.message]; }}");
    let r = read.tool("execute_api", json!({ "code": code })).await;
    assert_eq!(r["structuredContent"]["result"][0], 403, "{r}");
    let (err, text) = read.call("execute_api", json!({ "code": "forgust.get('/projects/999999')" })).await;
    assert!(err && text.contains("Error"), "{text}");
    let (err, text) = read.call("execute_api", json!({ "code": "forgust.get('https://example.com/')" })).await;
    assert!(err && text.contains("a path of the API"), "{text}");
    // a stream of events fails at once, not at the end of the run
    let start = std::time::Instant::now();
    let code = format!("try {{ await forgust.get('/events?projects={p}'); }} catch (e) {{ return [e.status, e.message]; }}");
    let r = read.tool("execute_api", json!({ "code": code })).await;
    assert_eq!(r["structuredContent"]["result"][0], 400, "{r}");
    assert!(start.elapsed() < std::time::Duration::from_secs(10), "waited for the stream");

    // the same checks as the API: a Guest reads no code
    let g = Mcp::new(&srv, Some(&token(&guest, "g", &["read_api"]).await));
    let (err, text) = g.call("execute_api", json!({ "code": format!("forgust.get('/projects/{p}/repository/commits')") })).await;
    assert!(err, "{text}");
    // nor the admin API without admin_mode
    let a = Mcp::new(&srv, Some(&token(&admin, "a", &["api"]).await));
    let (err, text) = a.call("execute_api", json!({ "code": "forgust.get('/admin/settings')" })).await;
    assert!(err && text.contains("admin_mode"), "{text}");

    // `api` tokens change things, each change audited by route, in the project's log
    let code = "const i = await forgust.post('/api/v1/projects/acme%2Fplatform%2Fapi/issues', { title: 'From a script' });\nreturn i.iid;";
    let r = write.tool("execute_api", json!({ "code": code })).await;
    assert_eq!(r["structuredContent"]["result"], 3, "{r}");
    let (details, target_type, target_id): (Value, Option<String>, Option<i64>) = sqlx::query_as(
        "SELECT details, target_type, target_id FROM audit_events WHERE action = 'mcp_tool_call' AND details->>'tool' = 'execute_api'",
    )
    .fetch_one(&srv.state.db)
    .await
    .unwrap();
    assert_eq!((target_type.as_deref(), target_id), (Some("project"), Some(p)));
    assert_eq!(details["method"], "POST");
    assert_eq!(details["route"], "/api/v1/projects/{id}/issues", "{details}");
    assert!(details["token_id"].is_number(), "{details}");

    // at most 50 calls a run
    let code = "for (let i = 0; i < 60; i++) { try { await forgust.get('/user'); } catch (e) { return [i, e.status]; } }";
    let r = write.tool("execute_api", json!({ "code": code })).await;
    assert_eq!(r["structuredContent"]["result"], json!([50, 429]), "{r}");

    // an OAuth client the person let make changes changes things through the API too...
    let oauth_write = oauth("olivia", &["mcp", "mcp_api", "mcp_write"]).await;
    let code = format!("return (await forgust.post('/projects/{p}/issues', {{ title: 'From OAuth' }})).title;");
    let r = oauth_write.tool("execute_api", json!({ "code": code })).await;
    assert_eq!(r["structuredContent"]["result"], "From OAuth", "{r}");
    // ...but makes no credential, changes no settings or account, and nothing that would outlive its token
    let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl x";
    for (method, path, body) in [
        ("post", format!("/projects/{p}/deploy_keys"), json!({ "title": "k", "key": key })),
        ("post", format!("/projects/{p}/deploy_keys/generate"), json!({ "title": "k" })),
        ("post", format!("/projects/{p}/access_tokens"), json!({ "name": "t", "scopes": ["api"] })),
        ("post", format!("/projects/{p}/hooks"), json!({ "url": "https://example.com/hook" })),
        ("post", format!("/projects/{p}/members"), json!({ "user_id": 1, "access_level": 50 })),
        ("post", format!("/projects/{p}/variables"), json!({ "key": "K", "value": "v" })),
        ("post", format!("/projects/{p}/shares"), json!({ "group_id": 1, "access_level": 30 })),
        ("post", format!("/projects/{p}/pipeline_schedules"), json!({ "description": "d", "ref": "main", "cron": "* * * * *" })),
        // their variables, which a maintainer sees
        ("get", format!("/projects/{p}/pipeline_schedules"), json!(null)),
        ("put", format!("/projects/{p}"), json!({ "visibility": "public" })),
        ("delete", format!("/projects/{p}"), json!(null)),
        ("post", format!("/projects/{p}/transfer"), json!({ "namespace": "elsewhere" })),
        ("put", "/user/notification_channels".into(), json!({ "kind": "x", "channel": "y", "enabled": true })),
        ("post", "/user/tokens".into(), json!({ "name": "n", "scopes": ["api"] })),
        ("post", "/user/keys".into(), json!({ "title": "k", "key": key })),
        ("post", "/user/gpg_keys".into(), json!({ "key": "-----BEGIN PGP PUBLIC KEY BLOCK-----" })),
        ("post", "/user/emails".into(), json!({ "email": "o@example.com" })),
        (
            "post",
            "/oauth/authorize".into(),
            json!({ "allow": true, "write": true, "client_id": "c", "redirect_uri": "https://e.example/cb", "response_type": "code", "code_challenge": "x", "code_challenge_method": "S256" }),
        ),
    ] {
        let (status, message) = refused(&oauth_write, method, &path, body).await;
        assert_eq!((status, message.contains("OAuth")), (403, true), "{method} {path}: {message}");
    }
    // nor the admin API, for an administrator's client either
    let admin_oauth = oauth("root", &["mcp", "mcp_api", "mcp_write"]).await;
    let (err, text) = admin_oauth.call("execute_api", json!({ "code": "forgust.get('/admin/settings')" })).await;
    assert!(err && text.contains("OAuth"), "{text}");
    // a branch it may delete (the router names it `{*branch}`)
    let work = srv.work_dir("oauth-branch");
    seed_repo(&work).await;
    push_files(&srv, &work, "olivia", "acme/platform/api", "main", &[("x", "x")], "x").await;
    let code = format!(
        "await forgust.post('/projects/{p}/repository/branches', {{ branch: 'scratch', ref: 'main' }});\n\
         await forgust.delete('/projects/{p}/repository/branches/scratch'); return 'gone';"
    );
    let r = oauth_write.tool("execute_api", json!({ "code": code })).await;
    assert_eq!(r["structuredContent"]["result"], "gone", "{r}");
    // its members it may read
    let r = oauth_write
        .tool("execute_api", json!({ "code": format!("return (await forgust.get('/projects/{p}/members')).length > 0;") }))
        .await;
    assert_eq!(r["structuredContent"]["result"], true, "{r}");
    // `?tools=code` gives it those two
    assert_eq!(oauth_write.tools_at("?tools=code").await, ["search_api", "execute_api"]);
}
