//! M1: auth, orgs and groups, repos, git over HTTP and SSH, push rules.

mod common;

use common::*;
use serde_json::{Value, json};

/// The M1 exit criteria, end to end.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn push_rules_and_moves(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let _dev = srv.user("dave", false).await;
    let (org, _sub, proj) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "dave", "access_level": "developer" })).await;

    let work = srv.work_dir("push");
    seed_repo(&work).await;

    // the owner (Owner role) pushes the protected default branch: no merge request to offer
    let first = git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "main"]).await;
    assert!(first.ok && !first.stderr.contains("merge request"), "{}", first.stderr);

    // a Developer cannot push to the protected default branch...
    std::fs::write(work.join("dev.txt"), "dev\n").unwrap();
    must(git(&work, &["add", "dev.txt"]).await);
    must(git(&work, &["commit", "-q", "-m", "dev change"]).await);
    let rejected = git(&work, &["push", &srv.http_url("dave", "acme/platform/api"), "main"]).await;
    assert!(!rejected.ok);
    assert!(rejected.stderr.contains("not allowed to push code to protected branch main"), "{}", rejected.stderr);

    // ...but can push a feature branch
    must(git(&work, &["push", "-q", &srv.http_url("dave", "acme/platform/api"), "main:feature/login"]).await);

    // force pushes and deletions of protected branches are refused, even for owners
    must(git(&work, &["reset", "-q", "--hard", "HEAD~2"]).await);
    std::fs::write(work.join("other.txt"), "x\n").unwrap();
    must(git(&work, &["add", "other.txt"]).await);
    must(git(&work, &["commit", "-q", "-m", "diverge"]).await);
    let force = git(&work, &["push", "-f", &srv.http_url("olivia", "acme/platform/api"), "main"]).await;
    assert!(!force.ok && force.stderr.contains("force push"), "{}", force.stderr);
    let del = git(&work, &["push", &srv.http_url("olivia", "acme/platform/api"), ":main"]).await;
    assert!(!del.ok && del.stderr.contains("cannot delete the protected branch"), "{}", del.stderr);

    // unknown users and wrong passwords get 401 / not found, never data
    let anon = git(&work, &["ls-remote", &format!("{}/acme/platform/api.git", srv.base)]).await;
    assert!(!anon.ok);
    let stranger = srv.user("sam", false).await;
    drop(stranger);
    let hidden = git(&work, &["ls-remote", &srv.http_url("sam", "acme/platform/api")]).await;
    assert!(!hidden.ok && (hidden.stderr.contains("not found") || hidden.stderr.contains("404")), "{}", hidden.stderr);

    // moving the project keeps the old remote URL working (redirect)
    owner.ok_post(&format!("/api/v1/projects/{proj}/transfer"), json!({ "namespace_id": org })).await;
    let moved = must(git(&work, &["ls-remote", &srv.http_url("dave", "acme/platform/api")]).await);
    assert!(moved.contains("refs/heads/feature/login"));
    // a push to the old path goes through there, and says which remote to set; a new branch
    // gets the page that opens a merge request from it
    let pushed = git(&work, &["push", &srv.http_url("dave", "acme/platform/api"), "HEAD:feature/moved"]).await;
    assert!(pushed.ok, "{}", pushed.stderr);
    assert!(pushed.stderr.contains(&format!("git remote set-url origin {}/acme/api.git", srv.base)), "{}", pushed.stderr);
    let new_mr = format!("{}/acme/api/-/merge_requests/new?source=feature%2Fmoved", srv.base);
    assert!(pushed.stderr.contains("To create a merge request for feature/moved") && pushed.stderr.contains(&new_mr), "{}", pushed.stderr);
    let detail = owner.ok_get(&format!("/api/v1/projects/{proj}")).await;
    assert_eq!(detail["full_path"], "acme/api");
    assert_eq!(detail["redirects"][0], "acme/platform/api");

    // renaming the group moves everything under it
    owner.ok_post(&format!("/api/v1/groups/{org}/path"), json!({ "path": "acme-corp" })).await;
    let renamed = must(git(&work, &["ls-remote", &srv.http_url("dave", "acme/platform/api")]).await);
    assert!(renamed.contains("refs/heads/main"));
    let (s, v) = owner.get("/api/v1/resolve?path=acme/api").await;
    assert_eq!(s, 200);
    assert_eq!(v["full_path"], "acme-corp/api");
    assert_eq!(v["redirected"], true);

    // the push was recorded in the audit log, and the rejection too
    wait_jobs(&srv.state).await;
    let audit = owner.ok_get(&format!("/api/v1/projects/{proj}/audit")).await;
    assert!(audit.as_array().unwrap().iter().any(|e| e["action"] == "push_rejected"));
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn nested_groups_permissions_and_sharing(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let reporter = srv.user("rita", false).await;
    let outsider = srv.user("otto", false).await;
    let (org, sub, proj) = org_project(&owner).await;

    // nesting up to 20 levels, then refused
    let mut parent = sub;
    for i in 3..=20 {
        let g = owner.ok_post("/api/v1/groups", json!({ "name": format!("L{i}"), "path": format!("l{i}"), "parent_id": parent })).await;
        parent = g["id"].as_i64().unwrap();
    }
    let (s, v) = owner.post("/api/v1/groups", json!({ "name": "too deep", "path": "deep", "parent_id": parent })).await;
    assert_eq!(s, 400, "{v}");

    // reserved and invalid paths
    assert_eq!(owner.post("/api/v1/groups", json!({ "name": "API", "path": "api" })).await.0, 400);
    assert_eq!(owner.post("/api/v1/groups", json!({ "name": "x", "path": "x.git" })).await.0, 400);
    assert_eq!(owner.post("/api/v1/groups", json!({ "name": "dup", "path": "ACME" })).await.0, 409);

    // a private project is invisible to non-members
    assert_eq!(outsider.get(&format!("/api/v1/projects/{proj}")).await.0, 404);

    // a Reporter in the org can read code in a sub-subgroup project, not push
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "rita", "access_level": "reporter" })).await;
    let d = reporter.ok_get(&format!("/api/v1/projects/{proj}")).await;
    assert_eq!(d["access_level"], "reporter");
    assert_eq!(d["can_read_code"], true);
    assert_eq!(d["can_push"], false);

    // a Maintainer cannot grant Owner
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "rita", "access_level": "maintainer" })).await;
    let (s, _) = reporter.post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "otto", "access_level": "owner" })).await;
    assert_eq!(s, 403);

    // who the subgroup and its project get from the groups above: once each, with their highest
    // role and the group that gives it; one of the project's own members is not repeated
    owner.ok_post(&format!("/api/v1/groups/{sub}/members"), json!({ "username": "otto", "access_level": "reporter" })).await;
    owner.ok_post(&format!("/api/v1/projects/{proj}/members"), json!({ "username": "rita", "access_level": "developer" })).await;
    let who = |v: Value| -> Vec<String> {
        let rows = v.as_array().unwrap().iter().filter(|m| m["username"] != "olivia");
        rows.map(|m| {
            format!(
                "{} {} {}",
                m["username"].as_str().unwrap(),
                m["access_level"].as_str().unwrap(),
                m["from_group"]["full_path"].as_str().unwrap()
            )
        })
        .collect()
    };
    let of_sub = who(owner.ok_get(&format!("/api/v1/groups/{sub}/members/inherited")).await);
    assert_eq!(of_sub, ["rita maintainer acme"]);
    let of_project = who(owner.ok_get(&format!("/api/v1/projects/{proj}/members/inherited")).await);
    assert_eq!(of_project, ["otto reporter acme/platform"]);
    assert_eq!(outsider.get(&format!("/api/v1/projects/{proj}/members/inherited")).await.0, 200, "otto is a member now");
    owner.delete(&format!("/api/v1/projects/{proj}/members/{}", reporter.ok_get("/api/v1/user").await["id"])).await;
    owner.delete(&format!("/api/v1/groups/{sub}/members/{}", outsider.ok_get("/api/v1/user").await["id"])).await;
    assert_eq!(outsider.get(&format!("/api/v1/projects/{proj}/members/inherited")).await.0, 404);

    // the last owner cannot leave
    let me = owner.ok_get("/api/v1/user").await;
    assert_eq!(owner.delete(&format!("/api/v1/groups/{org}/members/{}", me["id"])).await.0, 409);

    // share the project with another org's group, capped at reporter
    let other = outsider.ok_post("/api/v1/groups", json!({ "name": "Ops", "path": "ops" })).await;
    let (s, v) =
        owner.post(&format!("/api/v1/projects/{proj}/shares"), json!({ "group_id": other["id"], "max_access_level": "reporter" })).await;
    // the owner must be able to see the target group: it is private to otto
    assert_eq!(s, 404, "{v}");
    outsider.put(&format!("/api/v1/groups/{}", other["id"]), json!({ "name": "Ops", "visibility": "internal" })).await;
    owner.ok_post(&format!("/api/v1/projects/{proj}/shares"), json!({ "group_id": other["id"], "max_access_level": "reporter" })).await;
    let d = outsider.ok_get(&format!("/api/v1/projects/{proj}")).await;
    assert_eq!(d["access_level"], "reporter");
    owner.delete(&format!("/api/v1/projects/{proj}/shares/{}", other["id"])).await;
    assert_eq!(outsider.get(&format!("/api/v1/projects/{proj}")).await.0, 404);

    // internal projects are visible to every signed-in user
    owner.put(&format!("/api/v1/groups/{org}"), json!({ "name": "Acme", "visibility": "internal" })).await;
    owner.put(&format!("/api/v1/groups/{sub}"), json!({ "name": "Platform", "visibility": "internal" })).await;
    let (s, v) = owner.put(&format!("/api/v1/projects/{proj}"), json!({ "name": "API", "visibility": "public" })).await;
    assert_eq!(s, 400, "public inside an internal group must be refused: {v}");
    owner.put(&format!("/api/v1/projects/{proj}"), json!({ "name": "API", "visibility": "internal" })).await;
    assert_eq!(outsider.get(&format!("/api/v1/projects/{proj}")).await.0, 200);
    assert_eq!(Client::new(&srv.base).get(&format!("/api/v1/projects/{proj}")).await.0, 404);

    // org policy: maximum visibility
    let (s, _) = owner.put(&format!("/api/v1/groups/{org}/policy"), json!({ "max_visibility": "private", "require_two_factor": false, "project_creation_level": "maintainer", "subgroup_creation_level": "owner" })).await;
    assert_eq!(s, 400, "internal children exceed the new maximum");
    // a subgroup needs Maintainer in any case: "developer" would change nothing
    let policy =
        |level: &str| json!({ "require_two_factor": false, "project_creation_level": "developer", "subgroup_creation_level": level });
    assert_eq!(owner.put(&format!("/api/v1/groups/{org}/policy"), policy("developer")).await.0, 400);
    assert_eq!(owner.put(&format!("/api/v1/groups/{org}/policy"), policy("maintainer")).await.0, 200);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn tokens_deploy_keys_and_two_factor(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (org, _sub, proj) = org_project(&owner).await;
    let work = srv.work_dir("tokens");
    seed_repo(&work).await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "main"]).await);

    // personal access token: read_repository can clone, not push
    let t = owner.ok_post("/api/v1/user/tokens", json!({ "name": "ci", "scopes": ["read_repository"] })).await;
    let read_token = t["token"].as_str().unwrap().to_string();
    assert!(read_token.starts_with("fgpat-"));
    must(git(&work, &["ls-remote", &srv.http_url_token(&read_token, "acme/platform/api")]).await);
    let p = git(&work, &["push", &srv.http_url_token(&read_token, "acme/platform/api"), "main:x"]).await;
    assert!(!p.ok);
    // and it cannot call the API
    assert_eq!(Client::with_token(&srv.base, &read_token).get("/api/v1/user").await.0, 403);
    // even a full `api` token cannot change the password, the email or 2FA
    let api = owner.ok_post("/api/v1/user/tokens", json!({ "name": "full", "scopes": ["api"] })).await;
    let full = Client::with_token(&srv.base, api["token"].as_str().unwrap());
    assert_eq!(full.put("/api/v1/user/password", json!({ "current": password("olivia"), "new": "taken-over-123" })).await.0, 403);
    assert_eq!(full.put("/api/v1/user", json!({ "name": "x", "email": "evil@example.com" })).await.0, 403);
    assert_eq!(full.post("/api/v1/user/two_factor/setup", json!({})).await.0, 403);
    assert_eq!(full.post("/api/v1/user/tokens", json!({ "name": "more", "scopes": ["api"] })).await.0, 403);
    // nor plant an SSH key, which would outlive the token's revocation
    let planted = test_key().public_key().to_openssh().unwrap();
    assert_eq!(full.post("/api/v1/user/keys", json!({ "title": "planted", "key": planted })).await.0, 403);

    // project access token = bot user with a role on just this project
    let bot = owner
        .ok_post(
            &format!("/api/v1/projects/{proj}/access_tokens"),
            json!({ "name": "renovate", "access_level": "developer", "scopes": ["api", "write_repository"] }),
        )
        .await;
    let bot_token = bot["token"].as_str().unwrap();
    let bot_client = Client::with_token(&srv.base, bot_token);
    assert_eq!(bot_client.ok_get(&format!("/api/v1/projects/{proj}")).await["access_level"], "developer");
    must(git(&work, &["push", "-q", &srv.http_url_token(bot_token, "acme/platform/api"), "main:renovate/deps"]).await);
    let list = owner.ok_get(&format!("/api/v1/projects/{proj}/access_tokens")).await;
    let bot_id = list[0]["bot_user_id"].as_i64().unwrap();
    owner.delete(&format!("/api/v1/projects/{proj}/access_tokens/{bot_id}")).await;
    assert_eq!(bot_client.get(&format!("/api/v1/projects/{proj}")).await.0, 401);

    // deploy token: read-only clone with its own username
    let dt =
        owner.ok_post(&format!("/api/v1/projects/{proj}/deploy_tokens"), json!({ "name": "k8s", "scopes": ["read_repository"] })).await;
    let url = format!("http://{}:{}@{}/acme/platform/api.git", dt["username"].as_str().unwrap(), dt["token"].as_str().unwrap(), srv.host());
    must(git(&work, &["ls-remote", &url]).await);
    assert!(!git(&work, &["push", &url, "main:y"]).await.ok);

    // org requires 2FA: members without it are blocked (API and git)
    let dev = srv.user("dave", false).await;
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    owner
        .put(
            &format!("/api/v1/groups/{org}/policy"),
            json!({ "require_two_factor": true, "project_creation_level": "maintainer", "subgroup_creation_level": "owner" }),
        )
        .await;
    // the policy applies to owners too
    assert_eq!(owner.get(&format!("/api/v1/projects/{proj}")).await.0, 403);
    let (s, v) = dev.get(&format!("/api/v1/projects/{proj}")).await;
    assert_eq!((s, v["error"].as_str()), (403, Some("two_factor_required")));

    // enrol TOTP, after which access works and sign-in needs the code
    let setup = dev.ok_post("/api/v1/user/two_factor/setup", json!({ "password": password("dave") })).await;
    let secret = setup["secret"].as_str().unwrap();
    let code = totp_code(secret);
    assert_eq!(dev.post("/api/v1/user/two_factor/enable", json!({ "code": code })).await.0, 403, "enrolment needs the password");
    dev.ok_post("/api/v1/user/two_factor/enable", json!({ "code": code, "password": password("dave") })).await;
    assert_eq!(dev.get(&format!("/api/v1/projects/{proj}")).await.0, 200);
    let mut fresh = Client::new(&srv.base);
    let r = fresh
        .http
        .post(format!("{}/api/v1/auth/login", srv.base))
        .json(&json!({ "login": "dave", "password": password("dave") }))
        .send()
        .await
        .unwrap();
    let v: serde_json::Value = r.json().await.unwrap();
    assert_eq!(v["two_factor_required"], true);
    let totp = |code: String| {
        fresh.http.post(format!("{}/api/v1/auth/login/totp", srv.base)).json(&json!({ "challenge": v["challenge"], "code": code })).send()
    };
    // a code works once: the one used to enrol is spent
    assert_eq!(totp(code.clone()).await.unwrap().status(), 401, "a TOTP code cannot be replayed");
    let resp = totp(totp_code_at(secret, 30)).await.unwrap();
    fresh.take_session(resp).await;
    assert_eq!(fresh.ok_get("/api/v1/user").await["username"], "dave");
    // with 2FA on, plain passwords no longer work for git: tokens are required
    let out = git(&work, &["ls-remote", &srv.http_url("dave", "acme/platform/api")]).await;
    assert!(!out.ok && out.stderr.contains("use a personal access token"), "{}", out.stderr);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn git_over_ssh_with_user_and_deploy_keys(pool: sqlx::PgPool) {
    if !has("ssh") && !std::path::Path::new("/usr/bin/ssh").exists() {
        eprintln!("skipping: no ssh client");
        return;
    }
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (org, _sub, proj) = org_project(&owner).await;
    let work = srv.work_dir("ssh");

    let key = test_key();
    let key_path = work.join("id_ed25519");
    key.write_openssh_file(&key_path, russh::keys::ssh_key::LineEnding::LF).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let public = key.public_key().to_openssh().unwrap();
    let added = owner.ok_post("/api/v1/user/keys", json!({ "title": "laptop", "key": public })).await;
    assert_eq!(added["usage_type"], "auth_and_signing", "keys sign in and sign by default");
    // the same key cannot be added twice
    assert_eq!(owner.post("/api/v1/user/keys", json!({ "title": "again", "key": public })).await.0, 409);

    let ssh_cmd = format!(
        "ssh -i {} -o IdentitiesOnly=yes -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR",
        key_path.display()
    );
    let url = format!("ssh://git@127.0.0.1:{}/acme/platform/api.git", srv.ssh_port);
    let repo = work.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    seed_repo(&repo).await;
    let env = [("GIT_SSH_COMMAND", ssh_cmd.as_str())];
    must(git_env(&repo, &["push", "-q", &url, "main"], &env).await);
    let clone = work.join("clone");
    must(git_env(&work, &["-c", "protocol.version=2", "clone", "-q", &url, clone.to_str().unwrap()], &env).await);
    assert!(clone.join("src/main.rs").exists());

    // the post-quantum key exchanges of OpenSSH 10 (ML-KEM) and of 9.0 to 9.8 (sntrup761)
    for kex in ["mlkem768x25519-sha256", "sntrup761x25519-sha512", "sntrup761x25519-sha512@openssh.com"] {
        if !ssh_knows("kex", kex) {
            eprintln!("skipping {kex}: this ssh client does not offer it");
            continue;
        }
        let cmd = format!("{ssh_cmd} -o KexAlgorithms={kex}");
        let out = git_env(&work, &["ls-remote", &url], &[("GIT_SSH_COMMAND", cmd.as_str())]).await;
        assert!(out.ok, "key exchange {kex}: {}", out.stderr);
    }

    // an RSA key signs in too (rsa-sha2-512 and -256, verified by the rsa crate)
    let rsa_path = work.join("id_rsa");
    let made =
        std::process::Command::new("ssh-keygen").args(["-q", "-t", "rsa", "-b", "3072", "-N", "", "-f"]).arg(&rsa_path).status().unwrap();
    assert!(made.success());
    let rsa_public = std::fs::read_to_string(rsa_path.with_extension("pub")).unwrap();
    owner.ok_post("/api/v1/user/keys", json!({ "title": "rsa", "key": rsa_public.trim() })).await;
    let rsa_cmd = ssh_cmd.replace(key_path.to_str().unwrap(), rsa_path.to_str().unwrap());
    must(git_env(&work, &["ls-remote", &url], &[("GIT_SSH_COMMAND", rsa_cmd.as_str())]).await);
    // but not with ssh-rsa, whose signatures are SHA-1
    let sha1_cmd = format!("{rsa_cmd} -o PubkeyAcceptedAlgorithms=ssh-rsa");
    let out = git_env(&work, &["ls-remote", &url], &[("GIT_SSH_COMMAND", sha1_cmd.as_str())]).await;
    assert!(!out.ok && out.stderr.contains("Permission denied (publickey)"), "ssh-rsa must not sign in: {}", out.stderr);

    // an RSA key under 2048 bits is refused; one added before that rule cannot sign in
    let short_path = work.join("id_rsa_1024");
    let made =
        std::process::Command::new("ssh-keygen").args(["-q", "-t", "rsa", "-b", "1024", "-N", "", "-f"]).arg(&short_path).status().unwrap();
    assert!(made.success());
    let short_public = std::fs::read_to_string(short_path.with_extension("pub")).unwrap();
    let (s, body) = owner.post("/api/v1/user/keys", json!({ "title": "old", "key": short_public.trim() })).await;
    assert_eq!(s, 400, "{body}");
    assert!(body.to_string().contains("at least 2048 bits"), "{body}");
    let short_key = russh::keys::ssh_key::PublicKey::from_openssh(short_public.trim()).unwrap();
    let fp = short_key.fingerprint(russh::keys::ssh_key::HashAlg::Sha256).to_string();
    forgust_db::ssh_keys::insert(
        &srv.state.db,
        "user",
        Some(srv.user_id("olivia").await),
        "old",
        &short_key.to_openssh().unwrap(),
        &fp,
        None,
        forgust_db::ssh_keys::KeyUsage::Auth,
    )
    .await
    .unwrap();
    let short_cmd = ssh_cmd.replace(key_path.to_str().unwrap(), short_path.to_str().unwrap());
    let out = git_env(&work, &["ls-remote", &url], &[("GIT_SSH_COMMAND", short_cmd.as_str())]).await;
    assert!(!out.ok && out.stderr.contains("Permission denied (publickey)"), "a 1024-bit key must not sign in: {}", out.stderr);

    // a read-only deploy key can clone but not push
    let dkey = test_key();
    let dpath = work.join("deploy_key");
    dkey.write_openssh_file(&dpath, russh::keys::ssh_key::LineEnding::LF).unwrap();
    std::fs::set_permissions(&dpath, std::fs::Permissions::from_mode(0o600)).unwrap();
    owner
        .ok_post(&format!("/api/v1/projects/{proj}/deploy_keys"), json!({ "title": "ci", "key": dkey.public_key().to_openssh().unwrap() }))
        .await;
    let dcmd = ssh_cmd.replace(key_path.to_str().unwrap(), dpath.to_str().unwrap());
    let denv = [("GIT_SSH_COMMAND", dcmd.as_str())];
    must(git_env(&work, &["ls-remote", &url], &denv).await);
    let push = git_env(&repo, &["push", &url, "main:deploy"], &denv).await;
    assert!(!push.ok && push.stderr.contains("not allowed to push"), "{}", push.stderr);

    // its use shows, and past its expiry on this project it is refused
    let keys = owner.ok_get(&format!("/api/v1/projects/{proj}/deploy_keys")).await;
    assert!(keys[0]["last_used_at"].is_string(), "{keys}");
    sqlx::query("UPDATE deploy_keys_projects SET expires_at = now() - interval '1 minute'").execute(&srv.state.db).await.unwrap();
    assert!(!git_env(&work, &["ls-remote", &url], &denv).await.ok, "an expired deploy key");
    let keys = owner.ok_get(&format!("/api/v1/projects/{proj}/deploy_keys")).await;
    assert_eq!(keys[0]["expired"], true);
    // given again, it is the one it was: its first title and its last use, with the new rights and expiry
    let again = json!({ "title": "ci again", "key": dkey.public_key().to_openssh().unwrap(), "can_push": true });
    let again = owner.ok_post(&format!("/api/v1/projects/{proj}/deploy_keys"), again).await;
    assert_eq!((&again["id"], &again["title"], &again["last_used_at"]), (&keys[0]["id"], &json!("ci"), &keys[0]["last_used_at"]));
    assert!(again["can_push"] == true && again["expired"] == false, "{again}");

    // a key made here: its private half is in this answer alone, and lets the machine in as one of its own would
    let generate = format!("/api/v1/projects/{proj}/deploy_keys/generate");
    let made = owner.ok_post(&generate, json!({ "title": "prod-server" })).await;
    let private = made["private_key"].as_str().unwrap();
    let mpath = work.join("made_key");
    std::fs::write(&mpath, private).unwrap();
    std::fs::set_permissions(&mpath, std::fs::Permissions::from_mode(0o600)).unwrap();
    let mcmd = ssh_cmd.replace(key_path.to_str().unwrap(), mpath.to_str().unwrap());
    let menv = [("GIT_SSH_COMMAND", mcmd.as_str())];
    must(git_env(&work, &["ls-remote", &url], &menv).await);
    let push = git_env(&repo, &["push", &url, "main:made"], &menv).await;
    assert!(!push.ok && push.stderr.contains("not allowed to push"), "{}", push.stderr);
    let keys = owner.ok_get(&format!("/api/v1/projects/{proj}/deploy_keys")).await;
    let listed = keys.as_array().unwrap().iter().find(|k| k["id"] == made["id"]).unwrap();
    assert_eq!((&listed["title"], &listed["fingerprint"]), (&json!("prod-server"), &made["fingerprint"]), "{keys}");
    assert!(listed["last_used_at"].is_string() && listed["can_push"] == false && listed["expires_at"].is_null(), "{keys}");
    let read = russh::keys::PrivateKey::from_openssh(private).unwrap();
    assert_eq!(read.fingerprint(russh::keys::ssh_key::HashAlg::Sha256).to_string(), made["fingerprint"].as_str().unwrap());
    // kept nowhere: neither with the key, nor in what is said of it
    let kept: Vec<String> = sqlx::query_scalar(
        "SELECT to_jsonb(k)::text FROM ssh_keys k UNION ALL SELECT to_jsonb(e)::text FROM audit_events e WHERE action = 'deploy_key_added'",
    )
    .fetch_all(&srv.state.db)
    .await
    .unwrap();
    let secret = private.lines().nth(3).unwrap();
    assert!(kept.iter().any(|r| r.contains(made["fingerprint"].as_str().unwrap())));
    assert!(!kept.iter().any(|r| r.contains("PRIVATE KEY") || r.contains(secret)), "the private half is kept");
    // allowed to push, it pushes; no two are the same; whoever does not administer the project makes none
    let made = owner.ok_post(&generate, json!({ "title": "release", "can_push": true })).await;
    assert_ne!(made["private_key"].as_str().unwrap(), private);
    std::fs::write(&mpath, made["private_key"].as_str().unwrap()).unwrap();
    must(git_env(&repo, &["push", "-q", &url, "main:made"], &menv).await);
    // a protected tag: only when its rule lets deploy keys
    let tags = format!("/api/v1/projects/{proj}/protected_tags");
    owner.ok_post(&tags, json!({ "name": "v*" })).await;
    let push = git_env(&repo, &["push", &url, "main:refs/tags/v1"], &menv).await;
    assert!(!push.ok && push.stderr.contains("does not let deploy keys"), "{}", push.stderr);
    let rules = owner.ok_post(&tags, json!({ "name": "v*", "allow_deploy_keys": true })).await;
    assert_eq!(rules[0]["allow_deploy_keys"], true, "{rules}");
    must(git_env(&repo, &["push", "-q", &url, "main:refs/tags/v1"], &menv).await);
    // it asks who locked what before it pushes LFS files: nothing is its own
    let token = format!("{}deploy-key-test", forgust_server::crypto::prefix::LFS_SSH);
    let ends = chrono::Utc::now() + chrono::Duration::minutes(5);
    let key = made["id"].as_i64().unwrap();
    forgust_db::tokens::create_lfs_ssh_token(
        &srv.state.db,
        &forgust_server::crypto::token_hash(&token),
        proj,
        "deploy_key",
        key,
        true,
        ends,
    )
    .await
    .unwrap();
    forgust_db::lfs_locks::create(&srv.state.db, proj, "big.bin", srv.user_id("olivia").await, None).await.unwrap();
    let r = owner.http.post(format!("{}/acme/platform/api.git/info/lfs/locks/verify", srv.base)).basic_auth("git", Some(&token));
    let r = r.json(&json!({})).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let v: serde_json::Value = r.json().await.unwrap();
    assert_eq!((v["ours"].as_array().unwrap().len(), v["theirs"].as_array().unwrap().len()), (0, 1), "{v}");
    let past = json!({ "title": "late", "expires_at": "2020-01-01T00:00:00Z" });
    assert_eq!(owner.post(&generate, past).await.0, 400);
    let other = srv.user("dora", false).await;
    assert_eq!(other.post(&generate, json!({ "title": "x" })).await.0, 404);

    // a key added for signing only cannot sign in over SSH; one added for
    // authentication, used the same way, can
    let new_key = |file: &str| {
        let key = test_key();
        let path = work.join(file);
        key.write_openssh_file(&path, russh::keys::ssh_key::LineEnding::LF).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let cmd = ssh_cmd.replace(key_path.to_str().unwrap(), path.to_str().unwrap());
        assert_ne!(cmd, ssh_cmd, "the command uses the new key");
        (key.public_key().to_openssh().unwrap(), cmd)
    };
    let (spublic, scmd) = new_key("signing_key");
    let (s, _) = owner.post("/api/v1/user/keys", json!({ "title": "x", "key": spublic, "usage_type": "push" })).await;
    assert_eq!(s, 422, "an unknown usage type is refused");
    let added = owner.ok_post("/api/v1/user/keys", json!({ "title": "signing", "key": spublic, "usage_type": "signing" })).await;
    assert_eq!(added["usage_type"], "signing");
    let out = git_env(&work, &["ls-remote", &url], &[("GIT_SSH_COMMAND", scmd.as_str())]).await;
    assert!(!out.ok && out.stderr.contains("Permission denied (publickey)"), "a signing key must not sign in: {}", out.stderr);
    let (apublic, acmd) = new_key("auth_key");
    // no title: the key's whole comment is
    let added =
        owner.ok_post("/api/v1/user/keys", json!({ "title": "", "key": format!("{apublic} work laptop"), "usage_type": "auth" })).await;
    assert_eq!(added["title"], "work laptop");
    must(git_env(&work, &["ls-remote", &url], &[("GIT_SSH_COMMAND", acmd.as_str())]).await);

    // moved: the old path still works, for a fetch and a push, each told which remote to set
    owner.ok_post(&format!("/api/v1/projects/{proj}/transfer"), json!({ "namespace_id": org })).await;
    let set_url = "git remote set-url origin ";
    let fetched = git_env(&work, &["ls-remote", &url], &env).await;
    assert!(fetched.ok && fetched.stdout.contains("refs/heads/main"), "{}", fetched.stderr);
    assert!(fetched.stderr.contains(set_url) && fetched.stderr.contains("acme/api.git"), "{}", fetched.stderr);
    let pushed = git_env(&repo, &["push", &url, "main:moved"], &env).await;
    assert!(pushed.ok, "{}", pushed.stderr);
    assert!(pushed.stderr.contains(set_url) && pushed.stderr.contains("acme/api.git"), "{}", pushed.stderr);
}

/// M0 spike: jobs are enqueued inside our own transaction (ADR-0004).
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn transactional_enqueue(pool: sqlx::PgPool) {
    forgust_server::jobs::migrate(&pool).await.unwrap();
    let q = forgust_server::jobs::GraphileQueue;
    let req = || forgust_server::jobs::JobRequest { task: "ping", payload: json!({ "marker": "x" }), ..Default::default() };
    use forgust_server::jobs::JobQueue;

    let mut tx = pool.begin().await.unwrap();
    q.enqueue(&mut tx, req()).await.unwrap();
    tx.rollback().await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM graphile_worker._private_jobs").fetch_one(&pool).await.unwrap();
    assert_eq!(n, 0, "a rolled-back transaction must not leave a job");

    let mut tx = pool.begin().await.unwrap();
    q.enqueue(&mut tx, req()).await.unwrap();
    tx.commit().await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM graphile_worker._private_jobs").fetch_one(&pool).await.unwrap();
    assert_eq!(n, 1);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn setup_and_admin(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let token = srv.state.setup_token.lock().unwrap().clone().expect("setup token");
    let mut c = Client::new(&srv.base);
    assert_eq!(c.ok_get("/api/v1/setup").await["needs_setup"], true);
    let bad =
        c.post("/api/v1/setup", json!({ "token": "nope", "username": "root", "email": "r@example.com", "password": "rootpass1" })).await;
    assert_eq!(bad.0, 403);
    let r = c
        .http
        .post(format!("{}/api/v1/setup", srv.base))
        .json(&json!({ "token": token, "username": "root", "email": "r@example.com", "password": "rootpass1" }))
        .send()
        .await
        .unwrap();
    c.take_session(r).await;
    assert_eq!(c.ok_get("/api/v1/user").await["is_admin"], true);
    // only once
    assert_eq!(
        Client::new(&srv.base)
            .post("/api/v1/setup", json!({ "token": token, "username": "x", "email": "x@example.com", "password": "rootpass1" }))
            .await
            .0,
        403
    );

    // CSRF: a session without the header cannot write
    let mut no_csrf = Client::new(&srv.base);
    no_csrf.cookie = c.cookie.clone();
    assert_eq!(no_csrf.post("/api/v1/groups", json!({ "name": "x" })).await.0, 403);

    // admins see everything; every bypass is audited
    let u = c.ok_post("/api/v1/admin/users", json!({ "username": "bob", "email": "bob@example.com", "password": "bobpassword" })).await;
    let mut bob = Client::new(&srv.base);
    bob.login("bob", "bobpassword").await;
    let g = bob.ok_post("/api/v1/groups", json!({ "name": "Bob's", "path": "bobs" })).await;
    c.ok_post(&format!("/api/v1/groups/{}/members", g["id"]), json!({ "username": "root", "access_level": "guest" })).await;
    let bypasses =
        || async { c.ok_get("/api/v1/admin/audit").await.as_array().unwrap().iter().filter(|e| e["action"] == "admin_bypass").count() };
    let before = bypasses().await;
    assert!(before > 0);
    // what they only look at (a project's mirrors, for Maintainers) is audited once an hour, not on
    // each load: a mirror's page asks again on each update
    let bp = bob.ok_post("/api/v1/projects", json!({ "name": "App", "namespace_id": g["id"] })).await;
    let before = bypasses().await;
    c.ok_get(&format!("/api/v1/projects/{}/mirrors", bp["id"])).await;
    assert_eq!(bypasses().await, before + 1);
    c.ok_get(&format!("/api/v1/projects/{}/mirrors", bp["id"])).await;
    c.ok_get(&format!("/api/v1/projects/{}/mirrors", bp["id"])).await;
    assert_eq!(bypasses().await, before + 1);
    // what a page says they could do (`can_stop`, `can_edit`...) is no use of their rights
    let issue = bob.ok_post(&format!("/api/v1/projects/{}/issues", bp["id"]), json!({ "title": "Bug" })).await;
    c.ok_get(&format!("/api/v1/projects/{}/environments", bp["id"])).await;
    assert_eq!(c.ok_get(&format!("/api/v1/projects/{}/issues/{}", bp["id"], issue["iid"])).await["can_edit"], true);
    assert_eq!(c.ok_get(&format!("/api/v1/groups/{}", g["id"])).await["can_admin"], true);
    assert_eq!(bypasses().await, before + 1);
    // what they change, every time
    let settings = json!({ "name": "App", "description": "theirs", "visibility": "private" });
    c.ok_put(&format!("/api/v1/projects/{}", bp["id"]), settings.clone()).await;
    c.ok_put(&format!("/api/v1/projects/{}", bp["id"]), settings).await;
    assert_eq!(bypasses().await, before + 3);

    // user search does not reveal emails to non-admins
    let found = bob.ok_get("/api/v1/users?search=bob@example").await;
    assert_eq!(found.as_array().unwrap().len(), 0);
    assert_eq!(bob.ok_get("/api/v1/users?search=bob").await.as_array().unwrap().len(), 1);
    assert_eq!(c.ok_get("/api/v1/users?search=bob@example").await.as_array().unwrap().len(), 1);

    // blocking signs the user out
    c.put(&format!("/api/v1/admin/users/{}", u["id"]), json!({ "state": "blocked" })).await;
    assert_eq!(bob.get("/api/v1/user").await.0, 401);

    // health and metrics are public
    assert_eq!(Client::new(&srv.base).get("/health").await.0, 200);
}

/// Accepts one host key, and no other.
struct OnlyHost(russh::keys::PublicKey);

impl russh::client::Handler for OnlyHost {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &russh::keys::PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        Ok(matches!(key, russh::keys::PublicKeyOrCertificate::PublicKey { key, .. } if key.key_data() == self.0.key_data()))
    }
}

/// The SSH server has two host keys, Ed25519 and a post-quantum one: a client is shown
/// the one of the type it asks for, and one that knows only the first sees no change.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn ssh_host_keys_old_and_post_quantum(pool: sqlx::PgPool) {
    use russh::keys::Algorithm;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    owner.ok_post("/api/v1/projects", json!({ "name": "app" })).await;
    let host_key = |file: &str| {
        let key = russh::keys::PrivateKey::read_openssh_file(srv.state.cfg.server.data_dir.join(file)).unwrap();
        key.public_key().clone()
    };
    let (ed, pq) = (host_key("ssh_host_ed25519_key"), host_key("ssh_host_mldsa44_ed25519_key"));

    for (algorithm, key, shown) in
        [(Algorithm::Ed25519, &ed, true), (Algorithm::MlDsa44Ed25519, &pq, true), (Algorithm::MlDsa44Ed25519, &ed, false)]
    {
        let mut config = russh::client::Config::default();
        config.preferred.key = vec![algorithm.clone()].into();
        let c = russh::client::connect(config.into(), ("127.0.0.1", srv.ssh_port), OnlyHost(key.clone())).await;
        assert_eq!(c.is_ok(), shown, "{algorithm}: {:?}", c.err());
    }

    // OpenSSH: it knows one key and refuses any other
    let work = srv.work_dir("host-keys");
    let (mine, known) = (work.join("id_ed25519"), work.join("known_hosts"));
    let key = test_key();
    key.write_openssh_file(&mine, russh::keys::ssh_key::LineEnding::LF).unwrap();
    owner.ok_post("/api/v1/user/keys", json!({ "title": "laptop", "key": key.public_key().to_openssh().unwrap() })).await;
    let url = format!("ssh://git@127.0.0.1:{}/alice/app.git", srv.ssh_port);
    for (host_key, algorithms) in [(&ed, ""), (&pq, ""), (&pq, "-o HostKeyAlgorithms=ssh-mldsa44-ed25519")] {
        if host_key == &pq && !ssh_knows("key", "ssh-mldsa44-ed25519") {
            eprintln!("skipping the post-quantum host key: this ssh client does not know its type");
            continue;
        }
        std::fs::write(&known, format!("[127.0.0.1]:{} {}\n", srv.ssh_port, host_key.to_openssh().unwrap())).unwrap();
        let ssh = format!(
            "ssh -i {} -o IdentitiesOnly=yes -o StrictHostKeyChecking=yes -o UserKnownHostsFile={} {algorithms}",
            mine.display(),
            known.display()
        );
        let out = git_env(&work, &["ls-remote", &url], &[("GIT_SSH_COMMAND", ssh.as_str())]).await;
        assert!(out.ok, "{} {algorithms}: {}", host_key.algorithm(), out.stderr);
    }
}

/// A post-quantum key (ML-DSA-44 with Ed25519) signs its owner in and signs commits, made by
/// the crates Forgust uses and, where it knows the type, by OpenSSH.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn post_quantum_keys_sign_in_and_sign_commits(pool: sqlx::PgPool) {
    use russh::keys::ssh_key::{HashAlg, LineEnding};
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let project = owner.ok_post("/api/v1/projects", json!({ "name": "app" })).await["id"].as_i64().unwrap();
    let work = srv.work_dir("post-quantum");
    let key = russh::keys::PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::MlDsa44Ed25519).unwrap();
    let key_path = work.join("id_mldsa44_ed25519");
    key.write_openssh_file(&key_path, LineEnding::LF).unwrap();
    owner.ok_post("/api/v1/user/keys", json!({ "title": "laptop", "key": key.public_key().to_openssh().unwrap() })).await;

    let host = russh::keys::PrivateKey::read_openssh_file(srv.state.cfg.server.data_dir.join("ssh_host_ed25519_key")).unwrap();
    let mut config = russh::client::Config::default();
    config.preferred.key = vec![russh::keys::Algorithm::Ed25519].into();
    let mut c = russh::client::connect(config.into(), ("127.0.0.1", srv.ssh_port), OnlyHost(host.public_key().clone())).await.unwrap();
    let signer = russh::keys::PrivateKeyWithHashAlg::new(key.clone().into(), None);
    assert!(c.authenticate_publickey("git", signer).await.unwrap().success());

    let repo = work.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    seed_repo(&repo).await;
    let who = [
        ("GIT_AUTHOR_NAME", "Alice"),
        ("GIT_AUTHOR_EMAIL", "alice@example.com"),
        ("GIT_COMMITTER_NAME", "Alice"),
        ("GIT_COMMITTER_EMAIL", "alice@example.com"),
    ];
    let verified = async |what: &str| {
        must(git(&repo, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
        let sha = must(git(&repo, &["rev-parse", "HEAD"]).await);
        let v = owner.ok_get(&format!("/api/v1/projects/{project}/repository/commits/{sha}/signature")).await;
        assert_eq!((v["verification_status"].as_str(), v["signer"].as_str()), (Some("verified"), Some("alice")), "{what}: {v}");
    };
    // a commit, then the same one with its signature, as git writes it: after the headers
    must(git_env(&repo, &["commit", "-q", "--allow-empty", "-m", "signed"], &who).await);
    let commit = std::process::Command::new("git").current_dir(&repo).args(["cat-file", "commit", "HEAD"]).output().unwrap().stdout;
    let sig = key.sign("git", HashAlg::Sha512, &commit).unwrap().to_pem(LineEnding::LF).unwrap();
    let signed = String::from_utf8(commit).unwrap().replacen("\n\n", &format!("\ngpgsig {}\n\n", sig.trim().replace('\n', "\n ")), 1);
    let file = work.join("commit");
    std::fs::write(&file, signed).unwrap();
    let sha = must(git(&repo, &["hash-object", "-t", "commit", "-w", file.to_str().unwrap()]).await);
    must(git(&repo, &["reset", "-q", "--hard", &sha]).await);
    verified("the crates").await;

    if !ssh_knows("key", "ssh-mldsa44-ed25519") {
        eprintln!("skipping OpenSSH: this one does not know the post-quantum keys");
        return;
    }
    let ssh = format!("ssh -i {} -o IdentitiesOnly=yes -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null", key_path.display());
    let url = format!("ssh://git@127.0.0.1:{}/alice/app.git", srv.ssh_port);
    must(git_env(&work, &["ls-remote", &url], &[("GIT_SSH_COMMAND", ssh.as_str())]).await);
    let signing = format!("user.signingkey={}", key_path.display());
    must(git_env(&repo, &["-c", "gpg.format=ssh", "-c", &signing, "commit", "-q", "--allow-empty", "-S", "-m", "by OpenSSH"], &who).await);
    verified("OpenSSH").await;
}

/// Whether the local ssh client knows `name` (`ssh -Q <what>`).
fn ssh_knows(what: &str, name: &str) -> bool {
    std::process::Command::new("ssh")
        .args(["-Q", what])
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).lines().any(|l| l == name))
}

fn test_key() -> russh::keys::PrivateKey {
    let mut seed = [0u8; 32];
    rand::TryRng::try_fill_bytes(&mut rand::rngs::SysRng, &mut seed).unwrap();
    russh::keys::PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&seed))
}

/// Moving a subgroup to another org rewrites paths and access for everything inside.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn group_transfer_moves_paths_and_access(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let rita = srv.user("rita", false).await;
    let bob = srv.user("bob", false).await;
    let (org, sub, proj) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": "rita", "access_level": "developer" })).await;
    let beta = owner.ok_post("/api/v1/groups", json!({ "name": "Beta", "path": "beta" })).await;
    let beta_id = beta["id"].as_i64().unwrap();
    owner.ok_post(&format!("/api/v1/groups/{beta_id}/members"), json!({ "username": "bob", "access_level": "reporter" })).await;
    assert_eq!(rita.get(&format!("/api/v1/projects/{proj}")).await.0, 200);
    assert_eq!(bob.get(&format!("/api/v1/projects/{proj}")).await.0, 404);

    // a group cannot move inside its own subtree
    let (s, _) = owner.post(&format!("/api/v1/groups/{org}/transfer"), json!({ "parent_id": sub })).await;
    assert_eq!(s, 400);

    let moved = owner.ok_post(&format!("/api/v1/groups/{sub}/transfer"), json!({ "parent_id": beta_id })).await;
    assert_eq!(moved["full_path"], "beta/platform");
    let p = owner.ok_get(&format!("/api/v1/projects/{proj}")).await;
    assert_eq!(p["full_path"], "beta/platform/api");

    // access follows the tree: the old org's member loses it, the new org's gains it
    assert_eq!(rita.get(&format!("/api/v1/projects/{proj}")).await.0, 404);
    assert_eq!(bob.ok_get(&format!("/api/v1/projects/{proj}")).await["access_level"], "reporter");

    // old paths redirect
    let r = owner.ok_get("/api/v1/resolve?path=acme/platform/api").await;
    assert_eq!((r["full_path"].as_str(), r["redirected"].as_bool()), (Some("beta/platform/api"), Some(true)));

    // and back to the top level: it becomes an org of its own
    let top = owner.ok_post(&format!("/api/v1/groups/{sub}/transfer"), json!({ "parent_id": null })).await;
    assert_eq!(top["full_path"], "platform");
    assert_eq!(top["is_org"], true);
    // the user who moved it is now its owner
    let p = owner.ok_get(&format!("/api/v1/projects/{proj}")).await;
    assert_eq!((p["full_path"].as_str(), p["access_level"].as_str()), (Some("platform/api"), Some("owner")));
    assert_eq!(bob.get(&format!("/api/v1/projects/{proj}")).await.0, 404);
}

/// Password guessing is capped per account whatever address the guesser
/// claims, and git over HTTP shares the cap (it had none).
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn password_guessing_limits(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (org, _sub, _proj) = org_project(&owner).await;
    for u in ["victor", "gina"] {
        srv.user(u, false).await;
        owner.ok_post(&format!("/api/v1/groups/{org}/members"), json!({ "username": u, "access_level": "reporter" })).await;
    }
    let http = reqwest::Client::new();
    let refs = |user: &str, pw: &str| {
        http.get(format!("{}/acme/platform/api.git/info/refs?service=git-upload-pack", srv.base)).basic_auth(user, Some(pw)).send()
    };
    assert_eq!(refs("victor", &password("victor")).await.unwrap().status(), 200);

    // web login, a new X-Forwarded-For on every guess
    let mut stopped_at = None;
    for i in 0..30 {
        let r = http
            .post(format!("{}/api/v1/auth/login", srv.base))
            .header("x-forwarded-for", format!("203.0.113.{i}"))
            .json(&json!({ "login": "victor", "password": "wrong" }))
            .send()
            .await
            .unwrap();
        if r.status() == 403 {
            stopped_at = Some(i);
            break;
        }
        assert_eq!(r.status(), 401);
    }
    assert_eq!(stopped_at, Some(20), "20 failures per account, from any address");
    let login = |addr: &str, pw: String| {
        http.post(format!("{}/api/v1/auth/login", srv.base))
            .header("x-forwarded-for", addr.to_string())
            .json(&json!({ "login": "victor", "password": pw }))
            .send()
    };
    assert_eq!(login("198.51.100.7", password("victor")).await.unwrap().status(), 403, "from a new address, the right password waits too");
    // but not the owner, from where they signed in before: guessing cannot lock them out
    assert_eq!(refs("victor", &password("victor")).await.unwrap().status(), 200, "the usual address still gets in, over git");
    let r = http.post(format!("{}/api/v1/auth/login", srv.base)).json(&json!({ "login": "victor", "password": password("victor") }));
    assert_eq!(r.send().await.unwrap().status(), 200, "and on the web");
    // the address or the username: one budget for the account
    assert_eq!(login("198.51.100.8", "wrong".into()).await.unwrap().status(), 403);

    // guessing over git HTTP counts the same way
    let refs_from = |user: &str, pw: &str, addr: &str| {
        http.get(format!("{}/acme/platform/api.git/info/refs?service=git-upload-pack", srv.base))
            .header("x-forwarded-for", addr.to_string())
            .basic_auth(user, Some(pw))
            .send()
    };
    for i in 0..20 {
        assert_eq!(refs_from("gina", "wrong", &format!("203.0.113.{}", 100 + i)).await.unwrap().status(), 401);
    }
    assert_eq!(refs_from("gina", &password("gina"), "198.51.100.9").await.unwrap().status(), 401);
    // others are not affected
    assert_eq!(refs("olivia", &password("olivia")).await.unwrap().status(), 200);
}

/// The default branch stays even unprotected, as the API keeps it: a push
/// cannot delete it, nor can merging a merge request from it that deletes its
/// source branch.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_default_branch_stays(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, proj) = org_project(&owner).await;
    let work = srv.work_dir("default-branch");
    seed_repo(&work).await;
    let url = srv.http_url("olivia", "acme/platform/api");
    must(git(&work, &["push", "-q", &url, "main", "main:release"]).await);
    wait_jobs(&srv.state).await;
    let rules = owner.ok_get(&format!("/api/v1/projects/{proj}/protected_branches")).await;
    for r in rules.as_array().unwrap() {
        assert!(owner.delete(&format!("/api/v1/projects/{proj}/protected_branches/{}", r["id"])).await.0 < 300);
    }
    let del = git(&work, &["push", &url, ":main"]).await;
    assert!(!del.ok && del.stderr.contains("cannot delete the default branch main"), "{}", del.stderr);
    // other branches still go
    must(git(&work, &["push", "-q", &url, "main:tmp"]).await);
    must(git(&work, &["push", "-q", &url, ":tmp"]).await);

    // a backport from main into release, merged with "delete the source branch"
    commit_file(&work, "fix.txt", "fix\n", "fix").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let mrs = format!("/api/v1/projects/{proj}/merge_requests");
    owner.ok_post(&mrs, json!({ "source_branch": "main", "target_branch": "release", "title": "Backport" })).await;
    let merged = owner.ok_post(&format!("{mrs}/1/merge"), json!({ "remove_source_branch": true })).await;
    assert_eq!(merged["state"], "merged");
    assert!(srv.state.storage.resolve(proj, "refs/heads/main").await.unwrap().is_some(), "main stays");
}

/// Recovery codes: given with TOTP, each signs in once in place of the
/// authenticator; a challenge completes one sign-in however many answers race.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn recovery_codes_stand_in_for_the_authenticator(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let admin = srv.user("root", true).await;
    let erin = srv.user("erin", false).await;
    assert_eq!(erin.post("/api/v1/user/two_factor/recovery_codes", json!({ "password": password("erin") })).await.0, 409, "no 2FA yet");
    let codes = enable_totp(&erin, "erin").await;
    assert_eq!(codes.len(), 10);
    assert_eq!(erin.ok_get("/api/v1/user/two_factor/recovery_codes").await, json!({ "remaining": 10 }), "never shown again");

    // typed loosely, it signs in; the inbox hears of it; it works once
    let mut fresh = Client::new(&srv.base);
    let ch = challenge(&srv, "erin").await;
    let r = recover(&srv, &ch, &codes[0].replace('-', " ").to_uppercase()).await;
    assert_eq!(r.status(), 200);
    fresh.take_session(r).await;
    assert_eq!(fresh.ok_get("/api/v1/user").await["username"], "erin");
    wait_jobs(&srv.state).await;
    assert!(srv.state.mailer.sent().iter().any(|m| m.to == vec!["erin@example.com".to_string()] && m.subject.contains("recovery code")));
    let ch = challenge(&srv, "erin").await;
    assert_eq!(recover(&srv, &ch, &codes[0]).await.status(), 401, "used up");
    assert_eq!(erin.ok_get("/api/v1/user/two_factor/recovery_codes").await["remaining"], 9);

    // two good codes sent at once on one challenge: one sign-in, one code spent
    let (a, b) = tokio::join!(recover(&srv, &ch, &codes[1]), recover(&srv, &ch, &codes[2]));
    let mut st = [a.status().as_u16(), b.status().as_u16()];
    st.sort();
    assert_eq!(st, [200, 401]);
    assert_eq!(erin.ok_get("/api/v1/user/two_factor/recovery_codes").await["remaining"], 8);

    // new codes: the old ones stop working
    assert_eq!(erin.post("/api/v1/user/two_factor/recovery_codes", json!({ "password": "wrong" })).await.0, 403);
    let new = erin.ok_post("/api/v1/user/two_factor/recovery_codes", json!({ "password": password("erin") })).await;
    assert_eq!(new["recovery_codes"].as_array().unwrap().len(), 10);
    let ch = challenge(&srv, "erin").await;
    let wrong = recover(&srv, &ch, &codes[3]).await;
    assert_eq!(wrong.status(), 401);
    assert_eq!(wrong.json::<Value>().await.unwrap()["error"], "unauthorized", "a wrong code: try another");
    assert_eq!(recover(&srv, &ch, new["recovery_codes"][0].as_str().unwrap()).await.status(), 200);
    // the challenge is spent: the page sends them back to the password
    let spent = recover(&srv, &ch, new["recovery_codes"][1].as_str().unwrap()).await;
    assert_eq!(spent.status(), 401);
    assert_eq!(spent.json::<Value>().await.unwrap()["error"], "challenge_expired");

    // an administrator's reset: no 2FA, no codes, every session ended
    let erin_id = erin.ok_get("/api/v1/user").await["id"].as_i64().unwrap();
    admin.ok_post(&format!("/api/v1/admin/users/{erin_id}/reset_two_factor"), json!({})).await;
    assert_eq!(erin.get("/api/v1/user").await.0, 401);
    assert_eq!(fresh.get("/api/v1/user").await.0, 401);
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM recovery_codes WHERE user_id = $1").bind(erin_id).fetch_one(&srv.state.db).await.unwrap();
    assert_eq!(left, 0);

    // wrong codes share the TOTP lockout: 5, then the challenge is gone
    let frank = srv.user("frank", false).await;
    let codes = enable_totp(&frank, "frank").await;
    let ch = challenge(&srv, "frank").await;
    for _ in 0..5 {
        assert_eq!(recover(&srv, &ch, "aaaa-aaaa-aaaa-aaaa").await.status(), 401);
    }
    assert_eq!(recover(&srv, &ch, &codes[0]).await.status(), 403);
    // turning 2FA off takes the codes with it
    frank.ok_post("/api/v1/user/two_factor/disable", json!({ "password": password("frank") })).await;
    assert_eq!(frank.ok_get("/api/v1/user/two_factor/recovery_codes").await["remaining"], 0);
}

/// What the reset link forgets of an account whose address someone else
/// registered: the second factor they set up goes with the rest.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn forgotten_credentials_take_the_second_factor(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let squat = srv.user("gina", false).await;
    enable_totp(&squat, "gina").await;
    let mut tx = srv.state.db.begin().await.unwrap();
    let id: i64 = sqlx::query_scalar("SELECT id FROM users WHERE username = 'gina'").fetch_one(&mut *tx).await.unwrap();
    forgust_db::users::forget_credentials(&mut tx, id).await.unwrap();
    tx.commit().await.unwrap();
    let (on, left): (bool, i64) =
        sqlx::query_as("SELECT totp_enabled, (SELECT count(*) FROM recovery_codes WHERE user_id = users.id) FROM users WHERE id = $1")
            .bind(id)
            .fetch_one(&srv.state.db)
            .await
            .unwrap();
    assert_eq!((on, left), (false, 0));
}

/// Turn TOTP on for a signed-in user; their recovery codes.
async fn enable_totp(c: &Client, username: &str) -> Vec<String> {
    let secret =
        c.ok_post("/api/v1/user/two_factor/setup", json!({ "password": password(username) })).await["secret"].as_str().unwrap().to_string();
    let on = c.ok_post("/api/v1/user/two_factor/enable", json!({ "code": totp_code(&secret), "password": password(username) })).await;
    assert_eq!(on["user"]["two_factor_enabled"], true);
    on["recovery_codes"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().to_string()).collect()
}

async fn recover(srv: &TestServer, challenge: &str, code: &str) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{}/api/v1/auth/login/recovery", srv.base))
        .json(&json!({ "challenge": challenge, "code": code }))
        .send()
        .await
        .unwrap()
}

/// Revoked tokens move to the archive of your list 7 days after revocation,
/// expired ones 45 days after expiry (what the profile page's hint says),
/// checked each time the list is asked for. Only their owner deletes them,
/// and the audit log keeps their name and prefix.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn invalid_tokens_move_to_the_archive(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    assert_eq!((forgust_db::tokens::REVOKED_ARCHIVE_DAYS, forgust_db::tokens::EXPIRED_ARCHIVE_DAYS), (7, 45), "the web's hint names these");
    let mut ids = std::collections::HashMap::new();
    let mut prefixes = std::collections::HashMap::new();
    for name in ["live", "revoked-6d", "revoked-8d", "expired-44d", "expired-46d", "both"] {
        let t = owner.ok_post("/api/v1/user/tokens", json!({ "name": name, "scopes": ["read_api"] })).await;
        ids.insert(name, t["id"].as_i64().unwrap());
        prefixes.insert(name, forgust_server::crypto::token_prefix(t["token"].as_str().unwrap()));
    }
    for name in ["revoked-6d", "revoked-8d", "both"] {
        owner.delete(&format!("/api/v1/user/tokens/{}", ids[name])).await;
    }
    // just revoked: listed, with the day it moves, and its prefix
    let list = owner.ok_get("/api/v1/user/tokens").await;
    let find = |list: &serde_json::Value, name: &str| list.as_array().unwrap().iter().find(|t| t["name"] == name).unwrap().clone();
    let revoked = find(&list, "revoked-6d");
    assert_eq!(revoked["token_prefix"], prefixes["revoked-6d"].as_str());
    let moves = chrono::DateTime::parse_from_rfc3339(revoked["archives_at"].as_str().unwrap()).unwrap();
    let in_hours = (moves.with_timezone(&chrono::Utc) - chrono::Utc::now()).num_hours();
    assert!((7 * 24 - 1..=7 * 24).contains(&in_hours), "{in_hours}");
    assert!(find(&list, "live")["archives_at"].is_null());

    let at = |name: &str, sql: &'static str| {
        let (db, id) = (srv.state.db.clone(), ids[name]);
        async move { sqlx::query(sql).bind(id).execute(&db).await.unwrap() }
    };
    at("revoked-6d", "UPDATE personal_access_tokens SET revoked_at = now() - interval '6 days' WHERE id = $1").await;
    at("revoked-8d", "UPDATE personal_access_tokens SET revoked_at = now() - interval '8 days' WHERE id = $1").await;
    at("expired-44d", "UPDATE personal_access_tokens SET expires_at = now() - interval '44 days' WHERE id = $1").await;
    at("expired-46d", "UPDATE personal_access_tokens SET expires_at = now() - interval '46 days' WHERE id = $1").await;
    // revoked a day ago, but expired long before: the earlier of the two counts
    at("both", "UPDATE personal_access_tokens SET expires_at = now() - interval '50 days' WHERE id = $1").await;

    let list = owner.ok_get("/api/v1/user/tokens").await;
    let mut archived: Vec<&str> =
        list.as_array().unwrap().iter().filter(|t| !t["archived_at"].is_null()).map(|t| t["name"].as_str().unwrap()).collect();
    archived.sort();
    assert_eq!(archived, ["both", "expired-46d", "revoked-8d"]);
    assert_eq!(list.as_array().unwrap().len(), 6, "archived, not deleted");
    assert!(find(&list, "both")["archives_at"].is_null());
    // expired by the server's clock, which the page sorts by
    let expired = |name: &str| find(&list, name)["expired"].as_bool().unwrap();
    assert!(expired("expired-44d") && expired("both") && !expired("live") && !expired("revoked-6d"));
    let revoked = find(&list, "revoked-8d");
    let revoked_at = chrono::DateTime::parse_from_rfc3339(revoked["revoked_at"].as_str().unwrap()).unwrap();
    let archived_at = chrono::DateTime::parse_from_rfc3339(revoked["archived_at"].as_str().unwrap()).unwrap();
    assert_eq!(archived_at, revoked_at + chrono::Duration::days(7));

    // the owner deletes inactive ones, archived or not; a live one is revoked first
    assert_eq!(owner.post(&format!("/api/v1/user/tokens/{}/remove", ids["live"]), json!({})).await.0, 404);
    let remove = format!("/api/v1/user/tokens/{}/remove", ids["revoked-8d"]);
    let other = srv.user("mallory", false).await;
    assert_eq!(other.post(&remove, json!({})).await.0, 404);
    assert!(find(&owner.ok_get("/api/v1/user/tokens").await, "revoked-8d")["revoked"].as_bool().unwrap());
    let api = owner.ok_post("/api/v1/user/tokens", json!({ "name": "api", "scopes": ["api"] })).await;
    let with_pat = Client::with_token(&srv.base, api["token"].as_str().unwrap());
    assert_eq!(with_pat.post(&remove, json!({})).await.0, 403);
    assert!(find(&owner.ok_get("/api/v1/user/tokens").await, "revoked-8d")["revoked"].as_bool().unwrap());
    for name in ["revoked-8d", "expired-44d"] {
        owner.ok_post(&format!("/api/v1/user/tokens/{}/remove", ids[name]), json!({})).await;
    }
    let list = owner.ok_get("/api/v1/user/tokens").await;
    let mut names: Vec<&str> = list.as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(names, ["api", "both", "expired-46d", "live", "revoked-6d"]);

    let removed = srv.audit_events("token_removed").await;
    let mut gone: Vec<(String, String)> =
        removed.iter().map(|(_, _, d)| (d["name"].as_str().unwrap().to_string(), d["prefix"].as_str().unwrap().to_string())).collect();
    gone.sort();
    assert_eq!(gone, [("expired-44d".into(), prefixes["expired-44d"].clone()), ("revoked-8d".into(), prefixes["revoked-8d"].clone())]);
    let revocations = srv.audit_events("token_revoked").await;
    assert!(revocations.iter().any(|(_, _, d)| d["name"] == "both" && d["prefix"] == prefixes["both"].as_str()));
}

/// A machine's secret is replaced under the same name: the one before works for the overlap,
/// then no more; nobody rotates a token of a role above theirs; the last week is announced.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn machine_access_rotates_and_warns(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (org, _sub, proj) = org_project(&owner).await;
    let work = srv.work_dir("rotation");
    seed_repo(&work).await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "main"]).await);
    let maintainer = srv.user("mia", false).await;
    owner.ok_post(&format!("/api/v1/projects/{proj}/members"), json!({ "username": "mia", "access_level": "maintainer" })).await;
    let soon = |days: i64| (chrono::Utc::now() + chrono::Duration::days(days)).to_rfc3339();

    // a deploy token
    let base = format!("/api/v1/projects/{proj}/deploy_tokens");
    let old = owner.ok_post(&base, json!({ "name": "prod", "scopes": ["read_repository"], "expires_at": soon(30) })).await;
    let id = old["id"].as_i64().unwrap();
    let url = |t: &Value| {
        format!("http://{}:{}@{}/acme/platform/api.git", old["username"].as_str().unwrap(), t["token"].as_str().unwrap(), srv.host())
    };
    // under another username it is refused: that is no use of it
    let wrong = url(&old).replace(old["username"].as_str().unwrap(), "olivia");
    assert!(!git(&work, &["ls-remote", &wrong]).await.ok);
    let row = owner.ok_get(&base).await[0].clone();
    assert!(row["last_used_at"].is_null() && row["secret_used_at"].is_null(), "{row}");
    must(git(&work, &["ls-remote", &url(&old)]).await);
    let row = owner.ok_get(&base).await[0].clone();
    assert!(row["last_used_at"].is_string() && row["secret_used_at"].is_string(), "{row}");
    assert!(old["token"].as_str().unwrap().starts_with(row["token_prefix"].as_str().unwrap()));
    assert_eq!(owner.post(&format!("{base}/{id}/rotate"), json!({ "expires_at": soon(-1) })).await.0, 400);
    assert_eq!(owner.post(&format!("{base}/{id}/rotate"), json!({ "overlap_hours": 1000 })).await.0, 400);
    let new = owner.ok_post(&format!("{base}/{id}/rotate"), json!({ "expires_at": soon(90) })).await;
    assert_eq!((&new["id"], &new["username"]), (&old["id"], &old["username"]));
    // the one before says nothing of the new one, whose first use is noted at once, not a minute later
    for (t, used) in [(&old, false), (&new, true), (&old, true)] {
        must(git(&work, &["ls-remote", &url(t)]).await);
        let row = owner.ok_get(&base).await[0].clone();
        assert!(row["last_used_at"].is_string() && row["secret_used_at"].is_string() == used, "{row}");
    }
    sqlx::query("UPDATE deploy_tokens SET previous_expires_at = now() - interval '1 second'").execute(&srv.state.db).await.unwrap();
    assert!(!git(&work, &["ls-remote", &url(&old)]).await.ok, "past the overlap");
    // no overlap: the one before stops at once; revoked, both do, and it cannot come back
    let last = owner.ok_post(&format!("{base}/{id}/rotate"), json!({ "overlap_hours": 0 })).await;
    assert!(!git(&work, &["ls-remote", &url(&new)]).await.ok);
    let again = owner.ok_post(&format!("{base}/{id}/rotate"), json!({})).await;
    owner.delete(&format!("{base}/{id}")).await;
    for t in [&last, &again] {
        assert!(!git(&work, &["ls-remote", &url(t)]).await.ok, "revoked");
    }
    assert_eq!(owner.post(&format!("{base}/{id}/rotate"), json!({})).await.0, 404);

    // an access token, whose bot is the Owner: a Maintainer would learn a secret above their role
    let base = format!("/api/v1/projects/{proj}/access_tokens");
    let old = owner.ok_post(&base, json!({ "name": "script", "access_level": "owner", "scopes": ["api"], "expires_at": soon(5) })).await;
    let bot = owner.ok_get(&base).await[0]["bot_user_id"].as_i64().unwrap();
    assert_eq!(maintainer.post(&format!("{base}/{bot}/rotate"), json!({})).await.0, 403);
    let by = |t: &Value| Client::with_token(&srv.base, t["token"].as_str().unwrap());
    assert_eq!(by(&old).post(&format!("{base}/{bot}/rotate"), json!({})).await.0, 403, "a token does not renew itself");
    // of another project: not found
    let other = owner.ok_post("/api/v1/projects", json!({ "name": "Other", "path": "other", "namespace_id": org })).await;
    assert_eq!(owner.post(&format!("/api/v1/projects/{}/access_tokens/{bot}/rotate", other["id"]), json!({})).await.0, 404);
    let new = owner.ok_post(&format!("{base}/{bot}/rotate"), json!({ "expires_at": soon(5) })).await;
    for (t, used) in [(&old, false), (&new, true), (&old, true)] {
        assert_eq!(by(t).get(&format!("/api/v1/projects/{proj}")).await.0, 200);
        let row = owner.ok_get(&base).await[0].clone();
        assert!(row["last_used_at"].is_string() && row["secret_used_at"].is_string() == used, "{row}");
    }

    // stopped at once: neither secret before works
    let last = owner.ok_post(&format!("{base}/{bot}/rotate"), json!({ "expires_at": soon(5), "overlap_hours": 0 })).await;
    assert_eq!(by(&last).get(&format!("/api/v1/projects/{proj}")).await.0, 200);
    for t in [&old, &new] {
        assert_eq!(by(t).get("/api/v1/user").await.0, 401);
    }
    // a date gone by makes nothing
    for kind in ["access_tokens", "deploy_tokens"] {
        let past = json!({ "name": "late", "access_level": "reporter", "scopes": ["read_repository"], "expires_at": soon(-1) });
        assert_eq!(owner.post(&format!("/api/v1/projects/{proj}/{kind}"), past).await.0, 400);
    }
    // its bot holds a role in another project: its secret would open that one too
    let elsewhere = format!("/api/v1/projects/{}/members", other["id"]);
    owner.ok_post(&elsewhere, json!({ "username": last["username"], "access_level": "maintainer" })).await;
    assert_eq!(owner.post(&format!("{base}/{bot}/rotate"), json!({ "expires_at": soon(60) })).await.0, 409);
    let ends: Vec<Option<chrono::DateTime<chrono::Utc>>> =
        sqlx::query_scalar("SELECT expires_at FROM members WHERE user_id = $1 AND source_type = 'project' AND source_id = $2")
            .bind(bot)
            .bind(proj)
            .fetch_all(&srv.state.db)
            .await
            .unwrap();
    assert!(ends[0].unwrap() < chrono::Utc::now() + chrono::Duration::days(6), "refused, its end did not move");

    // a week before it expires, whoever gave it is told, once
    forgust_server::services::machine_access::warn_expiring(&srv.state).await.unwrap();
    wait_jobs(&srv.state).await;
    let told = || srv.state.mailer.sent().into_iter().filter(|m| m.subject.contains("script")).collect::<Vec<_>>();
    assert!(told().is_empty(), "made today");
    sqlx::query("UPDATE personal_access_tokens SET created_at = now() - interval '2 days'").execute(&srv.state.db).await.unwrap();
    for _ in 0..2 {
        forgust_server::services::machine_access::warn_expiring(&srv.state).await.unwrap();
    }
    wait_jobs(&srv.state).await;
    let told = told();
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].to, vec!["olivia@example.com".to_string()]);
    assert!(told[0].body.contains("/acme/platform/api/-/settings/machine_access"), "{}", told[0].body);
}
