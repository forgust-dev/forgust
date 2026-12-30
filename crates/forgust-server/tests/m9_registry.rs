//! The container registry (ADR-0022), driven over HTTP the way docker,
//! podman and crane do it: token flow, blob uploads (whole and in chunks),
//! manifests and indexes, tags, mounts, access rules, CI credentials, cleanup
//! and garbage collection.

mod common;

use common::*;
use forgust_oci::{OCI_INDEX, OCI_MANIFEST, sha256_ref as digest};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

const IMAGE: &str = "acme/platform/api";

/// A registry client with a token for `scope`.
struct Reg {
    base: String,
    token: String,
    http: reqwest::Client,
}

async fn token(base: &str, auth: Option<(&str, &str)>, scope: &str) -> Value {
    let mut r = reqwest::Client::new().get(format!("{base}/jwt/auth")).query(&[("service", "container_registry"), ("scope", scope)]);
    if let Some((u, p)) = auth {
        r = r.basic_auth(u, Some(p));
    }
    let resp = r.send().await.unwrap();
    assert_eq!(resp.status(), 200);
    resp.json().await.unwrap()
}

/// The actions a token grants on `name`.
fn granted(t: &Value, name: &str) -> Vec<String> {
    use base64::Engine;
    let body = t["token"].as_str().unwrap().split('.').nth(1).unwrap();
    let claims: Value = serde_json::from_slice(&base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(body).unwrap()).unwrap();
    claims["access"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["name"] == name)
        .flat_map(|a| a["actions"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()))
        .collect()
}

impl Reg {
    async fn login(base: &str, auth: Option<(&str, &str)>, name: &str) -> Reg {
        let t = token(base, auth, &format!("repository:{name}:pull,push,delete")).await;
        Reg { base: base.into(), token: t["token"].as_str().unwrap().into(), http: reqwest::Client::new() }
    }
    fn req(&self, m: Method, path: &str) -> reqwest::RequestBuilder {
        let url = if path.starts_with("http") { path.to_string() } else { format!("{}{path}", self.base) };
        self.http.request(m, url).bearer_auth(&self.token)
    }
    /// Push a blob in one request.
    async fn blob(&self, name: &str, data: &[u8]) -> (StatusCode, String) {
        let d = digest(data);
        let r = self.req(Method::POST, &format!("/v2/{name}/blobs/uploads/?digest={d}")).body(data.to_vec()).send().await.unwrap();
        (r.status(), d)
    }
    async fn put_manifest(&self, name: &str, reference: &str, media_type: &str, m: &Value) -> reqwest::Response {
        self.req(Method::PUT, &format!("/v2/{name}/manifests/{reference}"))
            .header("content-type", media_type)
            .body(serde_json::to_vec(m).unwrap())
            .send()
            .await
            .unwrap()
    }
}

fn image_manifest(config: &(String, usize), layers: &[(String, usize)]) -> Value {
    json!({
        "schemaVersion": 2,
        "mediaType": OCI_MANIFEST,
        "config": { "mediaType": "application/vnd.oci.image.config.v1+json", "digest": config.0, "size": config.1 },
        "layers": layers.iter().map(|(d, s)| json!({ "mediaType": "application/vnd.oci.image.layer.v1.tar+gzip", "digest": d, "size": s })).collect::<Vec<_>>(),
    })
}

async fn errors_code(r: reqwest::Response) -> String {
    let v: Value = r.json().await.unwrap_or(Value::Null);
    v["errors"][0]["code"].as_str().unwrap_or("").to_string()
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn push_and_pull_an_image(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;

    // the challenge points at the token endpoint
    let r = reqwest::get(format!("{}/v2/", srv.base)).await.unwrap();
    assert_eq!(r.status(), 401);
    assert_eq!(r.headers()["docker-distribution-api-version"], "registry/2.0");
    let challenge = r.headers()["www-authenticate"].to_str().unwrap().to_string();
    assert_eq!(challenge, format!("Bearer realm=\"{}/jwt/auth\",service=\"container_registry\"", srv.base));

    let pw = password("olivia");
    let t = token(&srv.base, Some(("olivia", &pw)), &format!("repository:{IMAGE}:pull,push")).await;
    assert_eq!(granted(&t, IMAGE), ["pull", "push"]);
    let reg = Reg::login(&srv.base, Some(("olivia", &pw)), IMAGE).await;
    assert_eq!(reg.req(Method::GET, "/v2/").send().await.unwrap().status(), 200);

    // a layer in one request; a config in chunks
    let layer = b"layer bytes, pretend this is a tar.gz".to_vec();
    let (s, layer_d) = reg.blob(IMAGE, &layer).await;
    assert_eq!(s, 201);
    let config = br#"{"architecture":"amd64","os":"linux","rootfs":{"type":"layers","diff_ids":[]}}"#.to_vec();
    let r = reg.req(Method::POST, &format!("/v2/{IMAGE}/blobs/uploads/")).send().await.unwrap();
    assert_eq!(r.status(), 202);
    let mut at = format!("{}{}", srv.base, r.headers()["location"].to_str().unwrap());
    let (a, b) = config.split_at(20);
    for (start, part) in [(0, a), (20, b)] {
        let r = reg
            .req(Method::PATCH, &at)
            .header("content-range", format!("{start}-{}", start + part.len() - 1))
            .body(part.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 202);
        assert_eq!(r.headers()["range"], format!("0-{}", start + part.len() - 1));
        at = format!("{}{}", srv.base, r.headers()["location"].to_str().unwrap());
    }
    // a chunk at the wrong offset is refused
    let r = reg.req(Method::PATCH, &at).header("content-range", "5-9").body(b"xxxxx".to_vec()).send().await.unwrap();
    assert_eq!(r.status(), 416);
    let config_d = digest(&config);
    let sep = if at.contains('?') { '&' } else { '?' };
    let r = reg.req(Method::PUT, &format!("{at}{sep}digest={config_d}")).send().await.unwrap();
    assert_eq!(r.status(), 201, "{:?}", r.text().await);
    // a wrong digest is refused
    let r = reg
        .req(Method::POST, &format!("/v2/{IMAGE}/blobs/uploads/?digest={}", digest(b"other")))
        .body(b"not other".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!((r.status(), errors_code(r).await), (StatusCode::BAD_REQUEST, "DIGEST_INVALID".into()));

    // blobs read back
    let r = reg.req(Method::HEAD, &format!("/v2/{IMAGE}/blobs/{layer_d}")).send().await.unwrap();
    assert_eq!((r.status(), r.headers()["content-length"].to_str().unwrap()), (StatusCode::OK, layer.len().to_string().as_str()));
    let r = reg.req(Method::GET, &format!("/v2/{IMAGE}/blobs/{config_d}")).send().await.unwrap();
    assert_eq!(r.bytes().await.unwrap().as_ref(), &config[..]);

    // a manifest that names a blob the repository does not have
    let bad = image_manifest(&(config_d.clone(), config.len()), &[(digest(b"missing"), 7)]);
    let r = reg.put_manifest(IMAGE, "broken", OCI_MANIFEST, &bad).await;
    assert_eq!((r.status(), errors_code(r).await), (StatusCode::BAD_REQUEST, "MANIFEST_BLOB_UNKNOWN".into()));
    // the real one, tagged
    let m = image_manifest(&(config_d.clone(), config.len()), &[(layer_d.clone(), layer.len())]);
    let r = reg.put_manifest(IMAGE, "v1", OCI_MANIFEST, &m).await;
    assert_eq!(r.status(), 201);
    let m_d = r.headers()["docker-content-digest"].to_str().unwrap().to_string();
    assert_eq!(m_d, digest(&serde_json::to_vec(&m).unwrap()));
    let r = reg.req(Method::GET, &format!("/v2/{IMAGE}/manifests/v1")).header("accept", OCI_MANIFEST).send().await.unwrap();
    assert_eq!(r.headers()["content-type"], OCI_MANIFEST);
    assert_eq!(r.headers()["docker-content-digest"], m_d.as_str());
    assert_eq!(r.json::<Value>().await.unwrap(), m);
    assert_eq!(reg.req(Method::HEAD, &format!("/v2/{IMAGE}/manifests/{m_d}")).send().await.unwrap().status(), 200);

    // an index over it (multi-arch), and more tags
    let index = json!({ "schemaVersion": 2, "mediaType": OCI_INDEX, "manifests": [
        { "mediaType": OCI_MANIFEST, "digest": m_d, "size": 1, "platform": { "architecture": "amd64", "os": "linux" } }
    ] });
    assert_eq!(reg.put_manifest(IMAGE, "multi", OCI_INDEX, &index).await.status(), 201);
    let missing = json!({ "schemaVersion": 2, "mediaType": OCI_INDEX, "manifests": [{ "mediaType": OCI_MANIFEST, "digest": digest(b"x"), "size": 1 }] });
    let r = reg.put_manifest(IMAGE, "nope", OCI_INDEX, &missing).await;
    assert_eq!((r.status(), errors_code(r).await), (StatusCode::BAD_REQUEST, "MANIFEST_UNKNOWN".into()));
    assert_eq!(reg.put_manifest(IMAGE, "latest", OCI_MANIFEST, &m).await.status(), 201);
    let tags: Value = reg.req(Method::GET, &format!("/v2/{IMAGE}/tags/list")).send().await.unwrap().json().await.unwrap();
    assert_eq!(tags, json!({ "name": IMAGE, "tags": ["latest", "multi", "v1"] }));
    let r = reg.req(Method::GET, &format!("/v2/{IMAGE}/tags/list?n=1")).send().await.unwrap();
    assert!(r.headers()["link"].to_str().unwrap().contains("last=latest"));

    // a sub-image of the project
    let sub = format!("{IMAGE}/tools/ci");
    let sreg = Reg::login(&srv.base, Some(("olivia", &pw)), &sub).await;
    assert_eq!(sreg.blob(&sub, &layer).await.0, 201);

    // what people see
    let info = owner.ok_get(&format!("/api/v1/projects/{project}/registry")).await;
    let host = srv.host();
    assert_eq!(info["image"], format!("{host}/{IMAGE}"));
    let repos = info["repositories"].as_array().unwrap();
    assert_eq!(repos.len(), 2);
    assert_eq!((repos[0]["name"].as_str(), repos[0]["tags_count"].as_i64()), (Some(""), Some(3)));
    assert_eq!(repos[1]["location"], format!("{host}/{sub}"));
    let rid = repos[0]["id"].as_i64().unwrap();
    let list = owner.ok_get(&format!("/api/v1/projects/{project}/registry/repositories/{rid}/tags")).await;
    assert_eq!(list.as_array().unwrap().len(), 3);
    // GitLab's API, as tools that prune images read it
    let tok = owner.ok_post("/api/v1/user/tokens", json!({ "name": "v4", "scopes": ["api"] })).await["token"].as_str().unwrap().to_string();
    let v4 = Client::with_token(&srv.base, &tok);
    let r4 = v4.ok_get(&format!("/api/v4/projects/{project}/registry/repositories?tags=true&tags_count=true")).await;
    assert_eq!((r4[0]["path"].as_str(), r4[0]["location"].as_str()), (Some(IMAGE), Some(format!("{host}/{IMAGE}").as_str())));
    assert_eq!(
        (r4[0]["tags_count"].as_i64(), r4[0]["tags"][0]["location"].as_str()),
        (Some(3), Some(format!("{host}/{IMAGE}:latest").as_str()))
    );
    assert_eq!(r4[1]["path"], sub.as_str());
    let t4 = v4.ok_get(&format!("/api/v4/projects/{project}/registry/repositories/{rid}/tags/v1")).await;
    let v1_tag = list.as_array().unwrap().iter().find(|t| t["name"] == "v1").unwrap();
    assert_eq!((t4["digest"].as_str(), &t4["total_size"]), (Some(m_d.as_str()), &v1_tag["total_size"]), "{t4}");
    assert_eq!(v4.get(&format!("/api/v4/projects/{project}/registry/repositories/{rid}/tags/nope")).await.0, 404);
    assert_eq!(owner.delete(&format!("/api/v1/projects/{project}/registry/repositories/{rid}/tags/latest")).await.0, 200);
    assert_eq!(reg.req(Method::GET, &format!("/v2/{IMAGE}/manifests/latest")).send().await.unwrap().status(), 404);
    // deleting by tag and by digest over the API
    assert_eq!(reg.req(Method::DELETE, &format!("/v2/{IMAGE}/manifests/multi")).send().await.unwrap().status(), 202);
    assert_eq!(reg.req(Method::DELETE, &format!("/v2/{IMAGE}/manifests/{m_d}")).send().await.unwrap().status(), 202);
    assert_eq!(reg.req(Method::GET, &format!("/v2/{IMAGE}/manifests/v1")).send().await.unwrap().status(), 404, "its tags went with it");
    let storage = owner.ok_get(&format!("/api/v1/projects/{project}/storage")).await;
    assert_eq!(storage["registry_bytes"], (layer.len() + config.len()) as i64);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn who_may_pull_push_and_mount(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    for (u, role) in [("rita", "reporter"), ("dave", "developer")] {
        srv.user(u, false).await;
        owner.ok_post(&format!("/api/v1/projects/{project}/members"), json!({ "username": u, "access_level": role })).await;
    }
    srv.user("eve", false).await;
    let (pw, rita, dave, eve) = (password("olivia"), password("rita"), password("dave"), password("eve"));
    let scope = format!("repository:{IMAGE}:pull,push");
    assert_eq!(granted(&token(&srv.base, Some(("rita", &rita)), &scope).await, IMAGE), ["pull"]);
    assert_eq!(granted(&token(&srv.base, Some(("dave", &dave)), &scope).await, IMAGE), ["pull", "push"]);
    assert!(granted(&token(&srv.base, Some(("eve", &eve)), &scope).await, IMAGE).is_empty());
    assert!(granted(&token(&srv.base, None, &scope).await, IMAGE).is_empty(), "a private project: nothing anonymous");
    // and nothing that tells a private project from a missing one: the same
    // token body for both, the same 401 over git, whatever the password looks like
    let access = |t: Value| {
        use base64::Engine;
        let body = t["token"].as_str().unwrap().split('.').nth(1).unwrap().to_string();
        let claims: Value = serde_json::from_slice(&base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(body).unwrap()).unwrap();
        claims["access"].clone()
    };
    assert_eq!(access(token(&srv.base, None, &scope).await), json!([]));
    assert_eq!(access(token(&srv.base, None, "repository:acme/nothing-here:pull").await), json!([]));
    for path in [IMAGE, "acme/nothing-here"] {
        for (method, route) in
            [(reqwest::Method::GET, "info/refs?service=git-upload-pack"), (reqwest::Method::POST, "info/lfs/objects/batch")]
        {
            let url = format!("{}/{path}.git/{route}", srv.base);
            let r = reqwest::Client::new().request(method, url).basic_auth("x", Some("fglfs-made-up")).send().await;
            assert_eq!(r.unwrap().status(), 401, "{path} {route}");
        }
    }
    // bad credentials are refused outright
    let r = reqwest::Client::new()
        .get(format!("{}/jwt/auth?service=container_registry&scope={scope}", srv.base))
        .basic_auth("olivia", Some("wrong"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);

    let reg = Reg::login(&srv.base, Some(("olivia", &pw)), IMAGE).await;
    let secret_layer = b"private layer".to_vec();
    let (_, d) = reg.blob(IMAGE, &secret_layer).await;
    // a reporter pulls but cannot push
    let rreg = Reg::login(&srv.base, Some(("rita", &rita)), IMAGE).await;
    assert_eq!(rreg.req(Method::GET, &format!("/v2/{IMAGE}/blobs/{d}")).send().await.unwrap().status(), 200);
    let r = rreg.req(Method::POST, &format!("/v2/{IMAGE}/blobs/uploads/")).send().await.unwrap();
    assert_eq!((r.status(), errors_code(r).await), (StatusCode::FORBIDDEN, "DENIED".into()));
    // an outsider is asked to sign in, and learns nothing
    let ereg = Reg::login(&srv.base, Some(("eve", &eve)), IMAGE).await;
    let r = ereg.req(Method::GET, &format!("/v2/{IMAGE}/blobs/{d}")).send().await.unwrap();
    assert_eq!(r.status(), 401);
    assert!(r.headers()["www-authenticate"].to_str().unwrap().contains(&format!("scope=\"repository:{IMAGE}:pull\"")));

    // eve's own project cannot read olivia's layer by its digest...
    let eve_c = {
        let mut c = Client::new(&srv.base);
        c.login("eve", &eve).await;
        c
    };
    let g = eve_c.ok_post("/api/v1/groups", json!({ "name": "Eve", "path": "eveg" })).await;
    eve_c.ok_post("/api/v1/projects", json!({ "name": "Mine", "path": "mine", "namespace_id": g["id"] })).await;
    let mine = Reg::login(&srv.base, Some(("eve", &eve)), "eveg/mine").await;
    assert_eq!(mine.req(Method::HEAD, &format!("/v2/eveg/mine/blobs/{d}")).send().await.unwrap().status(), 404);
    // ...nor mount it from a repository she cannot read: she gets an upload instead
    let r = mine.req(Method::POST, &format!("/v2/eveg/mine/blobs/uploads/?mount={d}&from={IMAGE}")).send().await.unwrap();
    assert_eq!(r.status(), 202);
    // someone who reads both mounts it
    let g2 = owner.ok_post("/api/v1/groups", json!({ "name": "Other", "path": "other" })).await;
    owner.ok_post("/api/v1/projects", json!({ "name": "Two", "path": "two", "namespace_id": g2["id"] })).await;
    let two_t = token(&srv.base, Some(("olivia", &pw)), &format!("repository:other/two:pull,push repository:{IMAGE}:pull")).await;
    let two = Reg { base: srv.base.clone(), token: two_t["token"].as_str().unwrap().into(), http: reqwest::Client::new() };
    let r = two.req(Method::POST, &format!("/v2/other/two/blobs/uploads/?mount={d}&from={IMAGE}")).send().await.unwrap();
    assert_eq!(r.status(), 201);
    assert_eq!(two.req(Method::HEAD, &format!("/v2/other/two/blobs/{d}")).send().await.unwrap().status(), 200);

    // a public project: anyone pulls
    let pg = owner.ok_post("/api/v1/groups", json!({ "name": "Open", "path": "open", "visibility": "public" })).await;
    owner.ok_post("/api/v1/projects", json!({ "name": "Site", "path": "site", "namespace_id": pg["id"], "visibility": "public" })).await;
    assert_eq!(granted(&token(&srv.base, None, "repository:open/site:pull,push").await, "open/site"), ["pull"]);
    // deploy tokens need a registry scope
    let dt =
        owner.ok_post(&format!("/api/v1/projects/{project}/deploy_tokens"), json!({ "name": "ci", "scopes": ["read_registry"] })).await;
    let both = format!("{scope} repository:open/site:pull,push");
    let dt_t = token(&srv.base, Some((dt["username"].as_str().unwrap(), dt["token"].as_str().unwrap())), &both).await;
    assert_eq!(granted(&dt_t, IMAGE), ["pull"]);
    // one sign-in for the whole registry: with a token too, what anyone pulls
    assert_eq!(granted(&dt_t, "open/site"), ["pull"]);
    let code = owner.ok_post("/api/v1/user/tokens", json!({ "name": "code", "scopes": ["write_repository"] })).await;
    let code_t = token(&srv.base, Some(("olivia", code["token"].as_str().unwrap())), &both).await;
    assert!(granted(&code_t, IMAGE).is_empty());
    assert_eq!(granted(&code_t, "open/site"), ["pull"]);
}

/// The code and the images each have their scopes, on a person's token as on a bot's: one opens nothing of
/// the other, nor more than its holder's role.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_token_opens_the_images_apart_from_the_code(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    // over git, then in the registry
    let opens = |user: String, secret: String| {
        let base = srv.base.clone();
        async move {
            let mut out = Vec::new();
            for (service, does) in [("git-upload-pack", "clone"), ("git-receive-pack", "push")] {
                let url = format!("{base}/{IMAGE}.git/info/refs?service={service}");
                if reqwest::Client::new().get(url).basic_auth(&user, Some(&secret)).send().await.unwrap().status() == 200 {
                    out.push(does.to_string());
                }
            }
            out.push("|".into());
            let t = token(&base, Some((&user, &secret)), &format!("repository:{IMAGE}:pull,push,delete")).await;
            out.extend(granted(&t, IMAGE));
            out.join(" ")
        }
    };
    let new = async |url: String, body: Value| {
        let made = owner.ok_post(&url, body).await;
        (made["username"].as_str().unwrap().to_string(), made["token"].as_str().unwrap().to_string())
    };
    for (role, scopes, expected) in [
        ("maintainer", json!(["read_repository"]), "clone |"),
        ("maintainer", json!(["write_repository"]), "clone push |"),
        ("maintainer", json!(["read_registry"]), "| pull"),
        ("maintainer", json!(["write_registry"]), "| pull push delete"),
        ("maintainer", json!(["write_repository", "read_registry"]), "clone push | pull"),
        ("maintainer", json!(["read_api"]), "clone | pull"),
        ("maintainer", json!(["read_api", "write_registry"]), "clone | pull push delete"),
        ("maintainer", json!(["api"]), "clone push | pull push delete"),
        ("maintainer", json!(["mcp"]), "clone | pull"),
        ("maintainer", json!(["read_user"]), "|"),
        ("developer", json!(["write_registry"]), "| pull push delete"),
        ("reporter", json!(["write_repository", "write_registry"]), "clone | pull"),
        ("guest", json!(["api"]), "|"),
    ] {
        let body = json!({ "name": "bot", "access_level": role, "scopes": scopes });
        let (user, secret) = new(format!("/api/v1/projects/{project}/access_tokens"), body).await;
        assert_eq!(opens(user, secret).await, expected, "a bot's, {role} {scopes}");
        if role == "maintainer" {
            let (user, secret) = new("/api/v1/user/tokens".into(), json!({ "name": "mine", "scopes": scopes })).await;
            assert_eq!(opens(user, secret).await, expected, "a person's, {scopes}");
        }
    }

    // its images say nothing of the project over the API
    let (user, secret) = new("/api/v1/user/tokens".into(), json!({ "name": "images", "scopes": ["write_registry"] })).await;
    assert_eq!(Client::with_token(&srv.base, &secret).get(&format!("/api/v1/projects/{project}")).await.0, 403);
    // what it may not do, and what it lacks
    let (narrow, narrow_secret) = new("/api/v1/user/tokens".into(), json!({ "name": "pulls", "scopes": ["read_registry"] })).await;
    let reg = Reg::login(&srv.base, Some((&narrow, &narrow_secret)), IMAGE).await;
    let refused = reg.req(Method::POST, &format!("/v2/{IMAGE}/blobs/uploads/")).send().await.unwrap();
    assert_eq!(refused.status(), 403);
    assert!(refused.text().await.unwrap().contains("write_registry"));

    // archived: its images are still pulled, and that is all
    owner.ok_post(&format!("/api/v1/projects/{project}/archive"), json!({})).await;
    assert_eq!(opens(user, secret).await, "| pull");
}

/// Upgrading: when a token's scopes for the code opened the images too, each one keeps what it opened, no
/// more and no less, whatever its scopes and its holder's role; only registry scopes were added to it.
#[sqlx::test(migrations = false)]
async fn older_tokens_keep_the_images_they_opened(pool: sqlx::PgPool) {
    use forgust_server::crypto;
    forgust_db::MIGRATOR.run_to(20261224200002, &pool).await.unwrap();
    const HOLDERS: [(&str, &str); 2] = [("rita", "reporter"), ("dave", "developer")];
    const SCOPES: [&str; 7] = ["api", "read_api", "read_user", "read_repository", "write_repository", "mcp", "mcp_write"];
    let mut made = Vec::new();
    for (user, _) in HOLDERS {
        let id: i64 = sqlx::query_scalar("INSERT INTO users (username, email) VALUES ($1, $1 || '@example.com') RETURNING id")
            .bind(user)
            .fetch_one(&pool)
            .await
            .unwrap();
        for set in 1..1 << SCOPES.len() {
            let scopes: Vec<String> = (0..SCOPES.len()).filter(|i| set & (1 << i) != 0).map(|i| SCOPES[i].into()).collect();
            let secret = crypto::random_token(crypto::prefix::PERSONAL);
            sqlx::query("INSERT INTO personal_access_tokens (user_id, name, token_hash, scopes) VALUES ($1, 'old', $2, $3)")
                .bind(id)
                .bind(crypto::token_hash(&secret))
                .bind(&scopes)
                .execute(&pool)
                .await
                .unwrap();
            made.push((user, secret, scopes));
        }
    }
    forgust_db::MIGRATOR.run(&pool).await.unwrap();

    let srv = TestServer::start(pool.clone()).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    for (user, role) in HOLDERS {
        owner.ok_post(&format!("/api/v1/projects/{project}/members"), json!({ "username": user, "access_level": role })).await;
    }
    for (user, secret, scopes) in made {
        // the rule before: the images went with the code
        let any = |of: &[&str]| scopes.iter().any(|s| of.contains(&s.as_str()));
        let expected: &[&str] = match any(&["api", "read_api", "read_repository", "write_repository", "mcp"]) {
            false => &[],
            true if user == "dave" && any(&["api", "write_repository", "mcp_write"]) => &["pull", "push", "delete"],
            true => &["pull"],
        };
        let t = token(&srv.base, Some((user, &secret)), &format!("repository:{IMAGE}:pull,push,delete")).await;
        assert_eq!(granted(&t, IMAGE), expected, "{user}'s {scopes:?}");
        let now: Vec<String> = sqlx::query_scalar("SELECT scopes FROM personal_access_tokens WHERE token_hash = $1")
            .bind(crypto::token_hash(&secret))
            .fetch_one(&pool)
            .await
            .unwrap();
        let (kept, added) = now.split_at(scopes.len());
        assert!(kept == scopes && added.iter().all(|s| s.ends_with("_registry")), "{scopes:?} became {now:?}");
    }
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn ci_jobs_log_in_with_their_token(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let work = srv.work_dir("ci");
    let ci = "on: push\njobs:\n  build: { image: docker, steps: [{ run: docker build . }] }\n";
    push_ci(&srv, &work, IMAGE, ci, "sha1").await;
    let mut runner = project_runner_of(&srv, &owner, project, &[], true).await;
    let job = runner.next().await;
    let host = srv.host();
    assert_eq!(job.value("CI_REGISTRY"), Some(host.as_str()));
    assert_eq!(job.get("CI_REGISTRY_IMAGE"), Some(format!("{host}/{IMAGE}")));
    assert_eq!(job.value("CI_REGISTRY_USER"), Some("gitlab-ci-token"));
    let job_token = job.job.token.as_str();
    assert_eq!(job.value("CI_REGISTRY_PASSWORD"), Some(job_token));
    // the runner pulls from the registry with the job token
    let creds: Vec<(&str, &str, &str)> =
        job.job.registry_credentials.iter().map(|c| (c.registry.as_str(), c.username.as_str(), c.password.as_str())).collect();
    assert_eq!(creds, [(host.as_str(), "gitlab-ci-token", job_token)]);
    // the job pushes to its own project, and nowhere else
    let t = token(&srv.base, Some(("gitlab-ci-token", job_token)), &format!("repository:{IMAGE}:pull,push")).await;
    assert_eq!(granted(&t, IMAGE), ["pull", "push"]);
    let reg = Reg::login(&srv.base, Some(("gitlab-ci-token", job_token)), IMAGE).await;
    assert_eq!(reg.blob(IMAGE, b"built in ci").await.0, 201);
    // its image says which job made it, from which commit
    let (_, c) = reg.blob(IMAGE, b"{}").await;
    assert_eq!(reg.put_manifest(IMAGE, "ci", OCI_MANIFEST, &image_manifest(&(c, 2), &[])).await.status(), 201);
    let repo = owner.ok_get(&format!("/api/v1/projects/{project}/registry")).await["repositories"][0]["id"].clone();
    let tags = owner.ok_get(&format!("/api/v1/projects/{project}/registry/repositories/{repo}/tags")).await;
    assert_eq!((&tags[0]["job_name"], &tags[0]["pushed_by"], &tags[0]["pipeline_iid"]), (&json!("build"), &json!("olivia"), &json!(1)));
    assert!(tags[0]["job_id"].is_i64() && tags[0]["sha"].is_string(), "{tags}");
    // and the job, what it pushed: each image once, until its tags are another push's, and not what is
    // signed as an image, empty (`ci`)
    let (first, built) = (image(&reg, IMAGE, "first").await, image(&reg, IMAGE, "built").await);
    let commit = tags[0]["sha"].as_str().unwrap().to_string();
    let (short, of_main) = (commit[..8].to_string(), format!("main-{}", &commit[..8]));
    for (tag, manifest) in [("1.1.0", &first), (of_main.as_str(), &built), ("edge", &built), (short.as_str(), &built), ("1.2.0", &built)] {
        assert_eq!(reg.put_manifest(IMAGE, tag, OCI_MANIFEST, manifest).await.status(), 201);
    }
    let job_id = tags[0]["job_id"].clone();
    let pushed = async || owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{job_id}")).await["pushed_images"].clone();
    let list = pushed().await;
    let tags_of = |list: &Value| list.as_array().unwrap().iter().map(|i| (i["names"].clone(), i["shas"].clone())).collect::<Vec<_>>();
    assert_eq!(tags_of(&list), [(json!(["1.2.0", "edge"]), json!([short, of_main])), (json!(["1.1.0"]), json!([]))]);
    assert_eq!((&list[0]["location"], &list[0]["platforms"]), (&json!(format!("{host}/{IMAGE}")), &json!(["linux/amd64"])));
    assert_eq!((&list[0]["repository_id"], &list[0]["kind"]), (&repo, &json!("image")));
    let by_hand = Reg::login(&srv.base, Some(("olivia", &password("olivia"))), IMAGE).await;
    for tag in ["1.1.0", "edge", "1.2.0", &of_main] {
        assert_eq!(by_hand.put_manifest(IMAGE, tag, OCI_MANIFEST, &built).await.status(), 201);
    }
    assert_eq!(tags_of(&pushed().await), [(json!([]), json!([short]))]);
    assert_eq!(by_hand.put_manifest(IMAGE, &short, OCI_MANIFEST, &built).await.status(), 201);
    assert_eq!(pushed().await, json!([]));
    job.complete(&srv, &[], Outcome::Success).await;
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn cleanup_policies_and_garbage_collection(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let pw = password("olivia");
    let reg = Reg::login(&srv.base, Some(("olivia", &pw)), IMAGE).await;
    let config = b"{}".to_vec();
    let (_, config_d) = reg.blob(IMAGE, &config).await;
    for (i, tag) in ["v1", "v2", "v3", "stable"].iter().enumerate() {
        let layer = format!("layer {i}").into_bytes();
        let (_, d) = reg.blob(IMAGE, &layer).await;
        let m = image_manifest(&(config_d.clone(), config.len()), &[(d, layer.len())]);
        assert_eq!(reg.put_manifest(IMAGE, tag, OCI_MANIFEST, &m).await.status(), 201);
        // tags ordered by age
        sqlx::query("UPDATE registry_tags SET updated_at = now() - make_interval(days => $1) WHERE name = $2")
            .bind(100 - i as i32)
            .bind(*tag)
            .execute(&srv.state.db)
            .await
            .unwrap();
    }
    let policy = format!("/api/v1/projects/{project}/registry/cleanup_policy");
    assert_eq!(
        owner
            .put(&policy, json!({ "enabled": true, "keep_n": 1, "older_than_days": 30, "name_regex": "(", "name_regex_keep": "" }))
            .await
            .0,
        400
    );
    // patterns are capped at 255 characters, as on GitLab
    let (s, body) = owner
        .put(&policy, json!({ "enabled": true, "keep_n": 1, "older_than_days": 30, "name_regex": "a".repeat(256), "name_regex_keep": "" }))
        .await;
    assert_eq!(s, 400, "{body}");
    let (s, body) = owner
        .put(&policy, json!({ "enabled": true, "keep_n": 1, "older_than_days": 30, "name_regex": "v.*", "name_regex_keep": "stable" }))
        .await;
    assert_eq!(s, 200, "{body}");
    let removed = owner.ok_post(&format!("/api/v1/projects/{project}/registry/cleanup"), json!({})).await;
    assert_eq!(removed["removed"], 2, "v1 and v2 go: v3 is the newest v* tag, stable is always kept");
    let tags: Value = reg.req(Method::GET, &format!("/v2/{IMAGE}/tags/list")).send().await.unwrap().json().await.unwrap();
    assert_eq!(tags["tags"], json!(["stable", "v3"]));

    // GC: untagged manifests, then layers nothing uses (old enough)
    for q in [
        "UPDATE registry_manifests SET created_at = now() - interval '2 days'",
        "UPDATE registry_repository_blobs SET created_at = now() - interval '2 days'",
        "UPDATE registry_blobs SET created_at = now() - interval '2 days'",
    ] {
        sqlx::query(q).execute(&srv.state.db).await.unwrap();
    }
    let before: i64 = sqlx::query_scalar("SELECT count(*) FROM registry_blobs").fetch_one(&srv.state.db).await.unwrap();
    forgust_server::registry::sweep(&srv.state).await.unwrap();
    let after: i64 = sqlx::query_scalar("SELECT count(*) FROM registry_blobs").fetch_one(&srv.state.db).await.unwrap();
    assert_eq!((before, after), (5, 3), "the config and the layers of v3 and stable stay");
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM blob_deletions WHERE blob_key LIKE 'registry/blobs/sha256/%'")
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(queued, 2);
    // what is left still pulls
    assert_eq!(reg.req(Method::GET, &format!("/v2/{IMAGE}/manifests/stable")).send().await.unwrap().status(), 200);
}

/// Indexes of indexes, each level twice as large with nothing more stored.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn an_index_larger_than_any_number(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    org_project(&owner).await;
    let pw = password("olivia");
    let reg = Reg::login(&srv.base, Some(("olivia", &pw)), IMAGE).await;
    let (_, config) = reg.blob(IMAGE, b"{}").await;
    let image = image_manifest(&(config, 2), &[]);
    assert_eq!(reg.put_manifest(IMAGE, "one", OCI_MANIFEST, &image).await.status(), 201);
    // where some sixty levels get to
    sqlx::query("UPDATE registry_manifests SET total_size = $1").bind(i64::MAX - 1).execute(&srv.state.db).await.unwrap();
    let media_type = "application/vnd.oci.image.index.v1+json";
    let index =
        json!({ "schemaVersion": 2, "mediaType": media_type, "manifests": [{ "digest": digest(&serde_json::to_vec(&image).unwrap()) }] });
    assert_eq!(reg.put_manifest(IMAGE, "all", media_type, &index).await.status(), 201);
    let size: i64 = sqlx::query_scalar("SELECT max(total_size) FROM registry_manifests").fetch_one(&srv.state.db).await.unwrap();
    assert_eq!(size, i64::MAX);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_page_past_all_pages_is_empty(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let dir = srv.work_dir("pages");
    seed_repo(&dir).await;
    push_files(&srv, &dir, "olivia", "acme/platform/api", "main", &[("a.txt", "a")], "feat: a").await;
    for path in ["v4/projects/{}/registry/repositories?", "v4/projects/{}/issues?", "v1/projects/{}/repository/commits?"] {
        let path = format!("/api/{}page={}", path.replace("{}", &project.to_string()), i64::MAX);
        assert_eq!(owner.ok_get(&path).await, json!([]), "{path}");
    }
}

/// A real client: skopeo (containers/image, as podman and buildah use) copies
/// a multi-arch image from Docker Hub into Forgust and reads it back. Opt in
/// with `FORGUST_TEST_SKOPEO=quay.io/skopeo/stable:<version>` (needs Docker and
/// Docker Hub); `FORGUST_TEST_RUNNER_NETWORK` as for the runner tests.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn real_skopeo_copies_a_multi_arch_image(pool: sqlx::PgPool) {
    let Ok(image) = std::env::var("FORGUST_TEST_SKOPEO") else {
        eprintln!("skipped: set FORGUST_TEST_SKOPEO=quay.io/skopeo/stable:<version> to run the real skopeo");
        return;
    };
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let network = std::env::var("FORGUST_TEST_RUNNER_NETWORK").unwrap_or_else(|_| "host".into());
    let creds = format!("olivia:{}", password("olivia"));
    let dest = format!("docker://{}/{IMAGE}:alpine", srv.host());
    let skopeo = |args: Vec<String>| {
        let (image, network) = (image.clone(), network.clone());
        async move {
            let out = tokio::process::Command::new("docker")
                .args(["run", "--rm", "--network", &network, &image])
                .args(&args)
                .output()
                .await
                .unwrap();
            let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success(), "skopeo {}:\n{text}", args.join(" "));
            text
        }
    };
    let s = |x: &str| x.to_string();
    skopeo(vec![
        s("copy"),
        s("--all"),
        s("--dest-tls-verify=false"),
        format!("--dest-creds={creds}"),
        s("docker://docker.io/library/alpine:3.20"),
        dest.clone(),
    ])
    .await;
    let tags =
        skopeo(vec![s("list-tags"), s("--tls-verify=false"), format!("--creds={creds}"), format!("docker://{}/{IMAGE}", srv.host())]).await;
    assert!(tags.contains("\"alpine\""), "{tags}");
    let raw = skopeo(vec![s("inspect"), s("--raw"), s("--tls-verify=false"), format!("--creds={creds}"), dest.clone()]).await;
    let index: Value = serde_json::from_str(raw.trim()).unwrap();
    assert!(index["manifests"].as_array().unwrap().len() > 1, "a multi-arch index: {raw}");
    // and back out, one platform, to a directory (every blob is read again)
    skopeo(vec![s("copy"), s("--src-tls-verify=false"), format!("--src-creds={creds}"), dest, s("dir:/tmp/out")]).await;
    let info = owner.ok_get(&format!("/api/v1/projects/{project}/registry")).await;
    assert_eq!(info["repositories"][0]["tags_count"], 1);
}

async fn age_blob(srv: &TestServer, digest: &str) {
    for q in [
        "UPDATE registry_repository_blobs SET created_at = now() - interval '2 days' WHERE digest = $1",
        "UPDATE registry_blobs SET created_at = now() - interval '2 days' WHERE digest = $1",
    ] {
        sqlx::query(q).bind(digest).execute(&srv.state.db).await.unwrap();
    }
}

/// An upload given up on leaves nothing: neither its parts nor the file they were joined into.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_stale_upload_leaves_no_file(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    org_project(&owner).await;
    let reg = Reg::login(&srv.base, Some(("olivia", &password("olivia"))), IMAGE).await;
    let r = reg.req(Method::POST, &format!("/v2/{IMAGE}/blobs/uploads/")).send().await.unwrap();
    let at = location(&r);
    assert_eq!(reg.req(Method::PATCH, &at).body(b"part".to_vec()).send().await.unwrap().status(), 202);
    let id: String = sqlx::query_scalar("SELECT id::text FROM registry_uploads").fetch_one(&srv.state.db).await.unwrap();
    // the server stopped once its parts were joined
    let files = ["0", "joined"].map(|f| format!("registry/uploads/{id}/{f}"));
    srv.state.blobs.put_bytes(&files[1], bytes::Bytes::from_static(b"part")).await.unwrap();
    for f in &files {
        assert!(srv.state.blobs.size(f).await.unwrap().is_some(), "{f}");
    }
    sqlx::query("UPDATE registry_uploads SET updated_at = now() - interval '2 days'").execute(&srv.state.db).await.unwrap();
    forgust_server::registry::sweep(&srv.state).await.unwrap();
    for f in &files {
        assert!(srv.state.blobs.size(f).await.unwrap().is_none(), "{f}");
    }
}

/// Garbage collection and the deletion queue spare what pushes use: layers an
/// image no longer names but a new push just checked for (and so does not
/// upload), and the file of a layer pushed again after its row was collected.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn garbage_collection_spares_what_pushes_use(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    org_project(&owner).await;
    let reg = Reg::login(&srv.base, Some(("olivia", &password("olivia"))), IMAGE).await;
    let config = b"{}".to_vec();
    let (_, config_d) = reg.blob(IMAGE, &config).await;
    let base = b"base layer".to_vec();
    let (_, base_d) = reg.blob(IMAGE, &base).await;
    let v1 = image_manifest(&(config_d.clone(), config.len()), &[(base_d.clone(), base.len())]);
    assert_eq!(reg.put_manifest(IMAGE, "v1", OCI_MANIFEST, &v1).await.status(), 201);
    for d in [&config_d, &base_d] {
        age_blob(&srv, d).await;
    }

    // v1 is deleted; a push of v2 on the same base finds the old layers here
    // and skips them; the collection runs before its manifest comes
    let v1_d = digest(&serde_json::to_vec(&v1).unwrap());
    assert_eq!(reg.req(Method::DELETE, &format!("/v2/{IMAGE}/manifests/{v1_d}")).send().await.unwrap().status(), 202);
    for d in [&config_d, &base_d] {
        assert_eq!(reg.req(Method::HEAD, &format!("/v2/{IMAGE}/blobs/{d}")).send().await.unwrap().status(), 200);
    }
    let top = b"top layer".to_vec();
    let (_, top_d) = reg.blob(IMAGE, &top).await;
    forgust_server::registry::sweep(&srv.state).await.unwrap();
    let v2 = image_manifest(&(config_d.clone(), config.len()), &[(base_d.clone(), base.len()), (top_d, top.len())]);
    let r = reg.put_manifest(IMAGE, "v2", OCI_MANIFEST, &v2).await;
    let status = r.status();
    assert_eq!(status, 201, "its layers are still here: {}", errors_code(r).await);
    assert_eq!(reg.req(Method::GET, &format!("/v2/{IMAGE}/blobs/{base_d}")).send().await.unwrap().status(), 200);

    // a layer nothing names is collected; pushed again before the deletion
    // queue drains, its file (named by its content) is the new push's: kept
    let old = b"old layer".to_vec();
    let (_, old_d) = reg.blob(IMAGE, &old).await;
    age_blob(&srv, &old_d).await;
    forgust_server::registry::sweep(&srv.state).await.unwrap();
    assert!(forgust_db::registry::blob_exists(&srv.state.db, &old_d).await.unwrap().is_none(), "collected");
    assert_eq!(reg.blob(IMAGE, &old).await.0, 201);
    forgust_server::services::uploads::drain_deletions(&srv.state).await.unwrap();
    let r = reg.req(Method::GET, &format!("/v2/{IMAGE}/blobs/{old_d}")).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.bytes().await.unwrap().to_vec(), old, "the file is there");
}

/// The catalog lists what the caller may read: an administrator's every
/// project only with their password or a token made for the admin API.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_catalog_follows_the_tokens_reach(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    org_project(&owner).await;
    let pw = password("olivia");
    let reg = Reg::login(&srv.base, Some(("olivia", &pw)), IMAGE).await;
    let (_, config) = reg.blob(IMAGE, b"{}").await;
    let (_, layer) = reg.blob(IMAGE, b"layer").await;
    let pushed = reg.put_manifest(IMAGE, "v1", OCI_MANIFEST, &image_manifest(&(config, 2), &[(layer, 5)])).await;
    assert_eq!(pushed.status(), 201);

    let admin = srv.user("root", true).await;
    let pat = |scopes: Value| {
        let admin = admin.clone();
        async move {
            admin.ok_post("/api/v1/user/tokens", json!({ "name": "t", "scopes": scopes })).await["token"].as_str().unwrap().to_string()
        }
    };
    let catalog = |user: &'static str, secret: String| {
        let base = srv.base.clone();
        async move {
            let t = token(&base, Some((user, &secret)), "registry:catalog:*").await;
            let r =
                reqwest::Client::new().get(format!("{base}/v2/_catalog")).bearer_auth(t["token"].as_str().unwrap()).send().await.unwrap();
            assert_eq!(r.status(), 200);
            r.json::<Value>().await.unwrap()["repositories"].clone()
        }
    };
    assert_eq!(catalog("olivia", pw.clone()).await, json!([IMAGE]));
    assert_eq!(catalog("root", pat(json!(["read_api"])).await).await, json!([]), "a plain token: the administrator's memberships");
    assert_eq!(catalog("root", pat(json!(["read_api", "admin_mode"])).await).await, json!([IMAGE]));
    assert_eq!(catalog("root", password("root")).await, json!([IMAGE]));
}

/// Everything pushed is older than the garbage collector's grace.
/// Everything as if pushed before what manifests hold was kept.
async fn unread(srv: &TestServer) {
    sqlx::query("UPDATE registry_manifests SET platforms = NULL, kind = NULL").execute(&srv.state.db).await.unwrap();
}

async fn age_all(srv: &TestServer) {
    for q in [
        "UPDATE registry_manifests SET created_at = now() - interval '2 days'",
        "UPDATE registry_repository_blobs SET created_at = now() - interval '2 days'",
        "UPDATE registry_blobs SET created_at = now() - interval '2 days'",
        "UPDATE registry_repositories SET created_at = now() - interval '2 days'",
    ] {
        sqlx::query(q).execute(&srv.state.db).await.unwrap();
    }
}

fn image_config(arch: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "os": "linux", "architecture": arch, "created": "2026-12-01T10:00:00Z",
        "config": {
            "Entrypoint": ["/app"], "Cmd": ["--serve"], "User": "1000", "WorkingDir": "/srv",
            "ExposedPorts": { "8080/tcp": {} }, "Labels": { "org.opencontainers.image.version": "1.2" },
            "Env": ["TOKEN=not-for-the-page"],
        },
        "history": [
            { "created_by": "/bin/sh -c #(nop) ADD file:1 in / " },
            { "created_by": "ENV A=1", "empty_layer": true },
            { "created_by": "RUN |1 NPM_TOKEN=arg-not-for-the-page /bin/sh -c apk add curl # buildkit" },
        ],
    }))
    .unwrap()
}

/// CI pushes an image, then its build cache beside it: the image stays the newest, on the pages and
/// for the security scan.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_build_cache_is_not_the_newest_image(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let reg = Reg::login(&srv.base, Some(("olivia", &password("olivia"))), IMAGE).await;
    let (_, empty) = reg.blob(IMAGE, b"{}").await;
    let mut cache = image_manifest(&(empty, 2), &[]);
    cache["config"]["mediaType"] = json!("application/vnd.buildkit.cacheconfig.v0");
    let newest = async || {
        let repo = owner.ok_get(&format!("/api/v1/projects/{project}/registry")).await["repositories"][0].clone();
        let scanned = forgust_server::services::images::newest_tags(&srv.state, project).await.unwrap();
        (repo["newest_tags"].clone(), repo["newest_kind"].clone(), scanned[0].1.clone())
    };
    // nothing else: the cache is what there is
    assert_eq!(reg.put_manifest(IMAGE, "buildcache", OCI_MANIFEST, &cache).await.status(), 201);
    assert_eq!(newest().await, (json!(["buildcache"]), json!("cache"), "buildcache".into()));

    let config = image_config("amd64");
    let (_, c) = reg.blob(IMAGE, &config).await;
    assert_eq!(reg.put_manifest(IMAGE, "1.0.0", OCI_MANIFEST, &image_manifest(&(c, config.len()), &[])).await.status(), 201);
    assert_eq!(reg.put_manifest(IMAGE, "buildcache", OCI_MANIFEST, &cache).await.status(), 201);
    let image = (json!(["1.0.0"]), json!("image"), "1.0.0".to_string());
    assert_eq!(newest().await, image);
    // pushed before what they are was kept: read as the page is asked for
    unread(&srv).await;
    assert_eq!(newest().await, image);
}

/// What the pages say of a tag: its platforms, its layers and what made them,
/// who pushed it; its list is searched and paged.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_tag_says_what_is_in_it(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let reg = Reg::login(&srv.base, Some(("olivia", &password("olivia"))), IMAGE).await;
    let mut children = Vec::new();
    for arch in ["amd64", "arm64"] {
        let config = image_config(arch);
        let (_, c) = reg.blob(IMAGE, &config).await;
        let mut layers = Vec::new();
        for l in ["base", arch] {
            let (_, d) = reg.blob(IMAGE, l.as_bytes()).await;
            layers.push((d, l.len()));
        }
        let m = image_manifest(&(c, config.len()), &layers);
        assert_eq!(reg.put_manifest(IMAGE, arch, OCI_MANIFEST, &m).await.status(), 201);
        let bytes = serde_json::to_vec(&m).unwrap();
        children.push(json!({ "mediaType": OCI_MANIFEST, "digest": digest(&bytes), "size": bytes.len(),
                              "platform": { "os": "linux", "architecture": arch } }));
    }
    // buildx lists its attestations beside the images
    let (_, empty) = reg.blob(IMAGE, b"{}").await;
    let attestation = json!({ "schemaVersion": 2, "mediaType": OCI_MANIFEST, "layers": [],
                              "config": { "mediaType": "application/vnd.oci.empty.v1+json", "digest": empty, "size": 2 } });
    assert_eq!(reg.put_manifest(IMAGE, "sbom", OCI_MANIFEST, &attestation).await.status(), 201);
    let bytes = serde_json::to_vec(&attestation).unwrap();
    children.push(json!({ "mediaType": OCI_MANIFEST, "digest": digest(&bytes), "size": bytes.len(),
                          "platform": { "os": "unknown", "architecture": "unknown" } }));
    let index = json!({ "schemaVersion": 2, "mediaType": OCI_INDEX, "manifests": children });
    for tag in ["v1.2", "stable"] {
        assert_eq!(reg.put_manifest(IMAGE, tag, OCI_INDEX, &index).await.status(), 201);
    }

    let info = owner.ok_get(&format!("/api/v1/projects/{project}/registry")).await;
    let repo = info["repositories"][0].clone();
    assert_eq!((&repo["tags_count"], &repo["newest_tags"]), (&json!(5), &json!(["v1.2", "stable"])));
    let base = format!("/api/v1/projects/{project}/registry/repositories/{}", repo["id"]);
    assert_eq!(owner.ok_get(&base).await, repo);
    assert_eq!(repo["newest_kind"], "image");

    let list = owner.ok_get(&format!("{base}/tags")).await;
    let named = |n: &str| list.as_array().unwrap().iter().find(|t| t["name"] == n).unwrap().clone();
    assert_eq!(list[0]["name"], "stable", "the last pushed first");
    assert_eq!(named("v1.2")["platforms"], json!(["linux/amd64", "linux/arm64"]));
    assert_eq!(named("arm64")["platforms"], json!(["linux/arm64"]));
    assert_eq!(named("sbom")["platforms"], json!([]), "no image");
    assert_eq!(named("v1.2")["pushed_by"], "olivia");
    let found = owner.ok_get(&format!("{base}/tags?search=64&per_page=1&page=2")).await;
    assert_eq!(found.as_array().unwrap().len(), 1);
    assert_eq!(found[0]["name"], "amd64");

    let tag = owner.ok_get(&format!("{base}/tags/v1.2")).await;
    assert!(tag["location"].as_str().unwrap().ends_with(&format!("/{IMAGE}:v1.2")), "{tag}");
    assert_eq!((&tag["same_as"], &tag["same_shas"], &tag["is_sha"]), (&json!(["stable"]), &json!([]), &json!(false)));
    let images = tag["images"].as_array().unwrap();
    assert_eq!(images.len(), 2, "the attestations are no image: {tag}");
    let i = &images[1];
    assert_eq!(i["platform"], "linux/arm64");
    assert_eq!((&i["entrypoint"], &i["cmd"], &i["user"]), (&json!(["/app"]), &json!(["--serve"]), &json!("1000")));
    assert_eq!(i["ports"], json!(["8080/tcp"]));
    assert_eq!(i["layers"][0]["created_by"], "ADD file:1 in /");
    assert_eq!(i["layers"][1]["created_by"], "RUN apk add curl");
    assert!(!tag.to_string().contains("not-for-the-page"), "its environment and its build arguments stay in the image");
    let sbom = owner.ok_get(&format!("{base}/tags/sbom")).await;
    assert_eq!((&sbom["images"], &sbom["artifact_type"]), (&json!([]), &json!("application/vnd.oci.empty.v1+json")));

    // pushed before its platforms were kept: read when it is listed, then kept
    unread(&srv).await;
    let list = owner.ok_get(&format!("{base}/tags?search=v1.2")).await;
    assert_eq!(list[0]["platforms"], json!(["linux/amd64", "linux/arm64"]));

    // an index that leaves its images to say what they run on, none read yet
    let mut unnamed = index.clone();
    for m in unnamed["manifests"].as_array_mut().unwrap() {
        m.as_object_mut().unwrap().remove("platform");
    }
    assert_eq!(reg.put_manifest(IMAGE, "unnamed", OCI_INDEX, &unnamed).await.status(), 201);
    unread(&srv).await;
    let list = owner.ok_get(&format!("{base}/tags?search=unnamed")).await;
    assert_eq!(list[0]["platforms"], json!(["linux/amd64", "linux/arm64"]));

    // a signature with an image's configuration, empty: no image on its page either
    let signature = json!({ "schemaVersion": 2, "mediaType": OCI_MANIFEST,
                            "config": { "mediaType": "application/vnd.oci.image.config.v1+json", "digest": empty, "size": 2 },
                            "layers": [{ "mediaType": "application/vnd.dev.cosign.simplesigning.v1+json", "digest": empty, "size": 2 }] });
    assert_eq!(reg.put_manifest(IMAGE, "signed", OCI_MANIFEST, &signature).await.status(), 201);
    let signed = owner.ok_get(&format!("{base}/tags/signed")).await;
    assert_eq!((&signed["images"], &signed["artifact_type"]), (&json!([]), &json!("application/vnd.dev.cosign.simplesigning.v1+json")));

    // an index naming a configuration its repository doesn't hold: not read
    let elsewhere = format!("{IMAGE}/elsewhere");
    let reg2 = Reg::login(&srv.base, Some(("olivia", &password("olivia"))), &elsewhere).await;
    let sneaky = json!({ "schemaVersion": 2, "mediaType": OCI_INDEX,
                         "config": { "mediaType": "application/vnd.oci.image.config.v1+json", "digest": digest(&image_config("amd64")), "size": 1 } });
    assert_eq!(reg2.put_manifest(&elsewhere, "v1", OCI_INDEX, &sneaky).await.status(), 201);
    let info = owner.ok_get(&format!("/api/v1/projects/{project}/registry")).await;
    let id = info["repositories"].as_array().unwrap().iter().find(|r| r["name"] == "elsewhere").unwrap()["id"].clone();
    let tag = owner.ok_get(&format!("/api/v1/projects/{project}/registry/repositories/{id}/tags/v1")).await;
    assert_eq!((&tag["platforms"], &tag["images"][0]["entrypoint"]), (&Value::Null, &json!([])), "{tag}");

    // to GitLab's tools a tag is as old as its own push, whatever else names its image since
    sqlx::query("UPDATE registry_tags SET updated_at = '2025-01-02T00:00:00Z' WHERE name = 'arm64'").execute(&srv.state.db).await.unwrap();
    assert_eq!(reg.put_manifest(IMAGE, "again", OCI_INDEX, &index).await.status(), 201);
    let v4 = owner.ok_get(&format!("{}/tags/arm64", base.replace("/api/v1/", "/api/v4/"))).await;
    assert!(v4["created_at"].as_str().unwrap().starts_with("2025-01-02"), "{v4}");

    // a private project's images are not found by who can't see it
    let other = srv.user("mallory", false).await;
    for path in [base.clone(), format!("{base}/tags"), format!("{base}/tags/v1.2")] {
        assert_eq!(other.get(&path).await.0, 404, "{path}");
    }
    assert_eq!(owner.get(&format!("{base}/tags/nope")).await.0, 404);
}

/// A cleanup is shown before it runs, removes just that, and is recorded, as
/// is what a client deletes over /v2/.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_cleanup_is_previewed_and_recorded(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let reg = Reg::login(&srv.base, Some(("olivia", &password("olivia"))), IMAGE).await;
    let mut m = Value::Null;
    for (n, tags) in [&["v1"][..], &["v2"], &["v3", "3"]].iter().enumerate() {
        m = image(&reg, IMAGE, &format!("layer {n}")).await;
        for tag in *tags {
            assert_eq!(reg.put_manifest(IMAGE, tag, OCI_MANIFEST, &m).await.status(), 201);
        }
    }
    let base = format!("/api/v1/projects/{project}/registry");
    let policy = json!({ "enabled": false, "keep_n": 1, "older_than_days": null, "name_regex": ".*", "name_regex_keep": "" });
    let preview = owner.ok_post(&format!("{base}/cleanup/preview"), policy.clone()).await;
    assert_eq!((&preview["removed"], &preview["tags_count"]), (&json!(2), &json!(4)), "{preview}");
    assert_eq!(preview["tags"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect::<Vec<_>>(), ["v2", "v1"]);
    let mut bad = policy.clone();
    bad["name_regex_keep"] = json!("(");
    assert_eq!(owner.post(&format!("{base}/cleanup/preview"), bad).await.0, 400);
    let other = srv.user("mallory", false).await;
    assert_eq!(other.post(&format!("{base}/cleanup/preview"), policy.clone()).await.0, 404);

    assert_eq!(owner.put(&format!("{base}/cleanup_policy"), policy).await.0, 200);
    assert_eq!(owner.ok_post(&format!("{base}/cleanup"), json!({})).await["removed"], 2);
    assert_eq!(reg.req(Method::DELETE, &format!("/v2/{IMAGE}/manifests/v3")).send().await.unwrap().status(), 202);
    let d = digest(&serde_json::to_vec(&m).unwrap());
    assert_eq!(reg.req(Method::DELETE, &format!("/v2/{IMAGE}/manifests/{d}")).send().await.unwrap().status(), 202);
    for (action, key, value) in [
        ("registry_cleanup", "removed", json!(2)),
        ("registry_tag_deleted", "tag", json!("v3")),
        ("registry_manifest_deleted", "digest", json!(d)),
    ] {
        let written = srv.audit_events(action).await;
        assert_eq!((written.len(), written[0].0.as_str(), &written[0].2[key]), (1, "user", &value), "{action}");
    }

    // nothing left in it: the image goes with the next collection, but not one a push just began
    age_all(&srv).await;
    let fresh = format!("{IMAGE}/fresh");
    let reg2 = Reg::login(&srv.base, Some(("olivia", &password("olivia"))), &fresh).await;
    assert_eq!(reg2.req(Method::POST, &format!("/v2/{fresh}/blobs/uploads/")).send().await.unwrap().status(), 202);
    forgust_server::registry::sweep(&srv.state).await.unwrap();
    let info = owner.ok_get(&base).await;
    let names: Vec<&str> = info["repositories"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["fresh"]);
}

/// A manifest of an image of its own, for linux/amd64, its blobs pushed.
async fn image(reg: &Reg, name: &str, layer: &str) -> Value {
    let config = image_config("amd64");
    let (_, c) = reg.blob(name, &config).await;
    let (_, l) = reg.blob(name, layer.as_bytes()).await;
    image_manifest(&(c, config.len()), &[(l, layer.len())])
}

/// An administrator chooses among the versions of an image pushed here: read here, no request made.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn versions_of_an_image_of_this_registry(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let admin = srv.user("root", true).await;
    org_project(&owner).await;
    let reg = Reg::login(&srv.base, Some(("olivia", &password("olivia"))), IMAGE).await;
    let m = image(&reg, IMAGE, "a layer").await;
    for tag in ["1.9.0", "1.10.0", "latest"] {
        assert_eq!(reg.put_manifest(IMAGE, tag, OCI_MANIFEST, &m).await.status(), 201);
    }
    let host = forgust_server::registry::host(&srv.state);
    let url = "/api/v1/admin/image_versions";
    let v = admin.ok_post(url, json!({ "image": format!("{host}/{IMAGE}:1.9.0") })).await;
    assert_eq!(v["versions"], json!(["1.10.0", "1.9.0"]));
    let (s, e) = admin.post(url, json!({ "image": format!("{host}/{IMAGE}/none:1") })).await;
    assert_eq!(s, 400);
    assert!(e.to_string().contains("has no image"), "{e}");
}

/// One of what is no image: a Helm chart, a build cache…, by the type of its configuration.
async fn artifact(reg: &Reg, name: &str, config_type: &str, layer: &str) -> Value {
    let mut m = image(reg, name, layer).await;
    m["config"]["mediaType"] = json!(config_type);
    m
}

/// An image is listed once, with all its tags, and a cleanup counts it once: it keeps them all or loses
/// them all. Charts and build caches take no image's place, and a signature follows its image.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn an_image_is_one_whatever_its_tags(pool: sqlx::PgPool) {
    const CACHE: &str = "application/vnd.buildkit.cacheconfig.v0";
    const CHART: &str = "application/vnd.cncf.helm.config.v1+json";
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let reg = Reg::login(&srv.base, Some(("olivia", &password("olivia"))), IMAGE).await;
    let push = async |tag: &str, m: &Value| assert_eq!(reg.put_manifest(IMAGE, tag, OCI_MANIFEST, m).await.status(), 201, "{tag}");
    // three charts, older than the images; a cache, then two releases, the older signed
    for (n, version) in ["0.1.0", "0.2.0", "0.3.0"].iter().enumerate() {
        push(version, &artifact(&reg, IMAGE, CHART, &format!("chart {n}")).await).await;
    }
    push("buildcache", &artifact(&reg, IMAGE, CACHE, "cache").await).await;
    let (old, new) = (image(&reg, IMAGE, "old").await, image(&reg, IMAGE, "new").await);
    for tag in ["1.10.0", "1.10", "latest"] {
        push(tag, &old).await;
    }
    let signature = format!("sha256-{}.sig", &digest(&serde_json::to_vec(&old).unwrap())[7..]);
    push(&signature, &artifact(&reg, IMAGE, "application/vnd.oci.empty.v1+json", "signature").await).await;
    for tag in ["latest", "1.11", "1.11.0"] {
        push(tag, &new).await;
    }

    let base = format!("/api/v1/projects/{project}/registry");
    let id = owner.ok_get(&base).await["repositories"][0]["id"].clone();
    let images = async |query: &str| -> Vec<(Value, Value)> {
        let page = owner.ok_get(&format!("{base}/repositories/{id}/images{query}")).await;
        page["images"].as_array().unwrap().iter().map(|i| (i["kind"].clone(), i["names"].clone())).collect()
    };
    let release = |names: Value| (json!("image"), names);
    let all = images("").await;
    assert_eq!(all.len(), 6);
    assert_eq!(
        all[..3],
        [release(json!(["1.11.0", "1.11", "latest"])), release(json!(["1.10.0", "1.10"])), (json!("cache"), json!(["buildcache"]))]
    );
    assert_eq!(images("?per_page=1&page=2").await, all[1..2], "a page holds whole images");
    // a signature has no name: it says the digest it signs, no commit
    let by_sha = owner.ok_get(&format!("{base}/repositories/{id}/images?by=sha")).await;
    assert_eq!((&by_sha["names_count"], &by_sha["shas_count"]), (&json!(9), &json!(1)));
    let signs = &by_sha["images"][0];
    assert_eq!((&signs["kind"], &signs["names"], &signs["shas"]), (&json!("other"), &json!([]), &json!([signature])));
    assert_eq!((&signs["sha"], &signs["commit_title"]), (&Value::Null, &Value::Null));
    // found by any of its tags, which comes first
    assert_eq!(images("?search=LATE").await, [release(json!(["latest", "1.11.0", "1.11"]))]);
    assert_eq!(images("?charts=true").await.iter().map(|(_, t)| &t[0]).collect::<Vec<_>>(), ["0.3.0", "0.2.0", "0.1.0"]);
    assert_eq!(images("?charts=false").await.len(), 3);
    let r = owner.req(Method::GET, &format!("{base}/repositories/{id}/images?search=1.1&per_page=1")).send().await.unwrap();
    assert_eq!((r.status().as_u16(), r.headers()["x-total"].to_str().unwrap()), (200, "2"));
    let one: Value = r.json().await.unwrap();
    let i = &one["images"][0];
    assert_eq!((&i["names_count"], &i["platforms"], &i["pushed_by"]), (&json!(3), &json!(["linux/amd64"]), &json!("olivia")));
    assert_eq!((&one["by"], &one["names_count"]), (&json!("name"), &json!(4)));
    let other = srv.user("mallory", false).await;
    assert_eq!(other.get(&format!("{base}/repositories/{id}/images")).await.0, 404);

    let gone = async |keep_n: i32| -> Vec<String> {
        let policy = json!({ "enabled": true, "keep_n": keep_n, "older_than_days": null, "name_regex": ".*", "name_regex_keep": "" });
        let p = owner.ok_post(&format!("{base}/cleanup/preview"), policy).await;
        assert_eq!((p["tags_count"].as_i64(), p["removed"].as_i64()), (Some(10), Some(p["tags"].as_array().unwrap().len() as i64)));
        p["tags"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
    };
    let before = ["1.10.0", "1.10", "0.2.0", "0.1.0", &signature];
    assert_eq!(gone(1).await, before);
    assert_eq!(gone(10).await, [""; 0], "charts are not what is left once the images are counted");
    // the same before what they hold was kept
    unread(&srv).await;
    assert_eq!(gone(1).await, before);
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM registry_manifests WHERE kind IS NULL").fetch_one(&srv.state.db).await.unwrap();
    assert_eq!(left, 0, "looked at once");

    let policy = json!({ "enabled": true, "keep_n": 1, "older_than_days": null, "name_regex": ".*", "name_regex_keep": "" });
    assert_eq!(owner.put(&format!("{base}/cleanup_policy"), policy).await.0, 200);
    assert_eq!(owner.ok_post(&format!("{base}/cleanup"), json!({})).await["removed"], 5);
    let left = images("").await.into_iter().map(|(_, t)| t).collect::<Vec<_>>();
    assert_eq!(left, [json!(["1.11.0", "1.11", "latest"]), json!(["buildcache"]), json!(["0.3.0"])]);
    assert!(images("?by=sha").await.is_empty(), "the signature went with what it signs");
}

/// Which tags say a commit's sha, and which one: the database's rule, the only one.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_tag_is_a_name_or_a_sha(pool: sqlx::PgPool) {
    const COMMIT: &str = "1b44f8d0c2a94f7be0d1c5a3f6e7b8091a2b3c4d";
    // which holds a date by chance
    const DATED: &str = "a94f20261225c5a3f6e7b8091a2b3c4d1b44f8d0";
    let long = "e37a083f".repeat(8);
    let signature = format!("sha256-{long}.sig");
    let read = async |tag: &str, commit: Option<&str>| -> Option<String> {
        sqlx::query_scalar("SELECT registry_tag_sha($1, $2)").bind(tag).bind(commit).fetch_one(&pool).await.unwrap()
    };
    for (tag, sha) in [
        ("e37a083f", "e37a083f"),
        (COMMIT, COMMIT),
        (DATED, DATED),
        ("sha-3f2c1ab", "3f2c1ab"),
        ("main-1b44f8d0", "1b44f8d0"),
        ("1b44f8d0-main", "1b44f8d0"),
        ("1.4.2-3f2c1ab", "3f2c1ab"),
        ("0.3.1_3f2c1ab", "3f2c1ab"),
        // git describe
        ("v1.4.0-3-ge37a083f", "e37a083f"),
        ("20261225-e37a083f", "e37a083f"),
        ("pr-12-e37a083f", "e37a083f"),
        // said to be one, digits alone as it may be
        ("sha-4821390", "4821390"),
        ("v1.4.0-3-g4821390", "4821390"),
        (signature.as_str(), long.as_str()),
    ] {
        assert_eq!(read(tag, None).await.as_deref(), Some(sha), "{tag}");
        assert_eq!(read(tag, Some("0000000000000000000000000000000000000000")).await.as_deref(), Some(sha), "{tag}, of another job");
    }
    for name in [
        "latest",
        "main",
        "1.3.0",
        "1.3",
        "v1.2.3-rc1",
        "pr-12",
        "buildcache",
        "x86_64",
        "arm64v8",
        "release-2026.12.25",
        "e37a08",
        "E37A083F",
        "maine37a083f",
        "20261225",
        "20261225b",
        "2.0.0a20261225",
        "1234567",
        "deadbeef",
        "defaced",
    ] {
        assert_eq!(read(name, None).await, None, "{name}");
        assert_eq!(read(name, Some(COMMIT)).await, None, "{name}, of another commit");
    }
    // digits alone, letters alone, a date: the sha of the commit it is given (its job's, one of the project's), or nothing
    for (tag, commit) in [
        ("12345678", "12345678c2a94f7be0d1c5a3f6e7b8091a2b3c4d"),
        ("main-deadbeef", "deadbeefc2a94f7be0d1c5a3f6e7b8091a2b3c4d"),
        ("20261225b", "20261225b2a94f7be0d1c5a3f6e7b8091a2b3c4d"),
    ] {
        assert_eq!(read(tag, Some(commit)).await.as_deref(), tag.rsplit('-').next(), "{tag}");
    }
    // two in one: the job's own commit
    assert_eq!(read("e37a083f0-1b44f8d0", Some(COMMIT)).await.as_deref(), Some("1b44f8d0"));
}

/// Of a tag pushed before the upgrade nothing says which job did: the commits the project's pipelines ran on
/// tell a sha of digits alone from a number.
#[sqlx::test(migrations = false)]
async fn the_tags_of_before_are_told_apart(pool: sqlx::PgPool) {
    forgust_db::MIGRATOR.run_to(20261225209999, &pool).await.unwrap();
    sqlx::raw_sql(
        r#"INSERT INTO namespaces (id, kind, name, path) VALUES (1, 'user', 'ada', 'ada');
           INSERT INTO projects (id, namespace_id, name, path) VALUES (1, 1, 'shop', 'shop'), (2, 1, 'blog', 'blog');
           INSERT INTO ci_pipelines (project_id, iid, ref, sha, source, workflow, workflow_file)
           VALUES (1, 1, 'main', '36615159c2a94f7be0d1c5a3f6e7b8091a2b3c4d', 'push', 'ci', 'ci.yml'),
                  (2, 1, 'main', '48213907c2a94f7be0d1c5a3f6e7b8091a2b3c4d', 'push', 'ci', 'ci.yml');
           INSERT INTO registry_repositories (id, project_id, name) VALUES (1, 1, '');
           INSERT INTO registry_manifests (id, repository_id, digest, media_type, payload)
           VALUES (1, 1, 'sha256:a', 'application/vnd.oci.image.manifest.v1+json', '{}'),
                  (2, 1, 'sha256:b', 'application/vnd.oci.image.manifest.v1+json',
                   '{"config":{"mediaType":"application/vnd.cncf.helm.config.v1+json"}}');
           INSERT INTO registry_tags (repository_id, name, manifest_id)
           VALUES (1, '1.3.0', 1), (1, 'e37a083f', 1), (1, '36615159', 1), (1, 'main-3661515', 1), (1, '20261225', 1),
                  (1, '48213907', 1), (1, '0.3.0-e37a083f', 2)"#,
    )
    .execute(&pool)
    .await
    .unwrap();
    forgust_db::MIGRATOR.run(&pool).await.unwrap();
    let said: std::collections::BTreeMap<String, Option<String>> =
        sqlx::query_as("SELECT name, sha FROM registry_tags").fetch_all(&pool).await.unwrap().into_iter().collect();
    for (tag, sha) in [("e37a083f", "e37a083f"), ("36615159", "36615159"), ("main-3661515", "3661515")] {
        assert_eq!(said[tag].as_deref(), Some(sha), "{tag}");
    }
    // the last two: another project's commit, a chart's version
    for name in ["1.3.0", "20261225", "48213907", "0.3.0-e37a083f"] {
        assert_eq!(said[name], None, "{name}");
    }
}

/// An image pushed at each commit doesn't bury the names: they are two lists, and wherever one tag stands
/// for an image, it is a name. Its commit is the one its sha says.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn names_and_shas_are_apart(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let work = srv.work_dir("apart");
    let ci = "on: push\njobs:\n  build: { image: docker, steps: [{ run: docker build . }] }\n";
    push_ci(&srv, &work, IMAGE, ci, "sha1").await;
    let mut runner = project_runner_of(&srv, &owner, project, &[], true).await;
    let job = runner.next().await;
    let commit = must(git(&work, &["rev-parse", "HEAD"]).await);
    // one that nothing ran on, its short sha digits alone, as one in forty is: the repository tells it from a date
    let day = "2026-12-01T10:00:00Z";
    let dates = [("GIT_AUTHOR_DATE", day), ("GIT_COMMITTER_DATE", day)];
    let (mut title, mut hello) = (String::new(), String::new());
    for n in 1.. {
        title = format!("say hello {n}");
        hello = must(git_env(&work, &["commit-tree", "-m", &title, "HEAD^{tree}"], &dates).await);
        if hello[..8].bytes().all(|b| b.is_ascii_digit()) {
            break;
        }
    }
    must(git(&work, &["push", "-q", &srv.http_url("olivia", IMAGE), &format!("{hello}:refs/heads/hello")]).await);

    let base = format!("/api/v1/projects/{project}/registry");
    let by_hand = Reg::login(&srv.base, Some(("olivia", &password("olivia"))), IMAGE).await;
    let in_ci = Reg::login(&srv.base, Some(("gitlab-ci-token", &job.job.token)), IMAGE).await;
    let push =
        async |reg: &Reg, tag: &str, m: &Value| assert_eq!(reg.put_manifest(IMAGE, tag, OCI_MANIFEST, m).await.status(), 201, "{tag}");
    let (a, b, c) = (image(&by_hand, IMAGE, "a").await, image(&by_hand, IMAGE, "b").await, image(&by_hand, IMAGE, "c").await);

    // shas alone: that is what the image's page lists, and what it is taken by
    push(&by_hand, &hello[..8], &a).await;
    let repo = async || owner.ok_get(&base).await["repositories"][0].clone();
    let said = |r: &Value| (r["tags_count"].clone(), r["shas_count"].clone(), r["newest_tags"].clone(), r["newest_is_sha"].clone());
    let alone = repo().await;
    assert_eq!(said(&alone), (json!(1), json!(1), json!([&hello[..8]]), json!(true)));
    let one = format!("{base}/repositories/{}", alone["id"]);
    let list = async |query: &str| owner.ok_get(&format!("{one}/images{query}")).await;
    assert_eq!((list("").await["by"].clone(), list("?by=name").await["images"].clone()), (json!("sha"), json!([])));
    let newest = async || owner.ok_get(&format!("{base}/newest")).await["tag"].clone();
    assert_eq!(newest().await, json!(&hello[..8]));
    // its cache's name is no reason to open on names
    push(&by_hand, "buildcache", &artifact(&by_hand, IMAGE, "application/vnd.buildkit.cacheconfig.v0", "cache").await).await;
    assert_eq!(list("").await["by"], "sha");

    // a release, then two more commits: the release still stands for the image
    let (short, of_main) = (commit[..8].to_string(), format!("main-{}", &commit[..8]));
    for tag in ["1.3.0", "latest", &of_main, &short] {
        push(&in_ci, tag, &b).await;
    }
    push(&by_hand, "sha-0123abc", &c).await;
    let r = repo().await;
    assert_eq!(said(&r), (json!(7), json!(4), json!(["1.3.0", "latest"]), json!(false)));
    assert_eq!((newest().await, list("").await["by"].clone()), (json!("1.3.0"), json!("name")));
    let of = |page: &Value, what: &str| page["images"].as_array().unwrap().iter().map(|i| i[what].clone()).collect::<Vec<_>>();
    let named = list("").await;
    assert_eq!(of(&named, "names"), [json!(["1.3.0", "latest"]), json!(["buildcache"])]);
    assert_eq!((&named["names_count"], &named["shas_count"]), (&json!(3), &json!(4)));
    let page = owner.req(Method::GET, &format!("{one}/images?by=sha&per_page=1")).send().await.unwrap();
    assert_eq!(page.headers()["x-total"].to_str().unwrap(), "3");
    let shas = list("?by=sha").await;
    assert_eq!(of(&shas, "shas"), [json!(["sha-0123abc"]), json!([short, of_main]), json!([&hello[..8]])]);
    assert_eq!(of(&shas, "names"), [json!([]), json!(["1.3.0", "latest"]), json!([])]);
    // the commit each is of: one the project doesn't have is said by nobody, one pushed by hand by git
    assert_eq!(of(&shas, "sha"), [Value::Null, json!(commit), json!(hello)]);
    assert_eq!(of(&shas, "commit_title"), [Value::Null, json!("add ci"), json!(title)]);
    assert_eq!((&named["images"][0]["sha"], &named["images"][0]["commit_title"]), (&json!(commit), &json!("add ci")));

    // each list is searched for its own kind, and counts both; a whole sha finds its image
    let found = list(&format!("?by=sha&search={commit}")).await;
    assert_eq!((of(&found, "shas"), &found["names_count"]), (vec![json!([short, of_main])], &json!(0)));
    let found = list("?by=name&search=main").await;
    assert_eq!((of(&found, "names"), &found["shas_count"]), (vec![], &json!(1)));
    assert_eq!(of(&list("?by=sha&search=MAIN-").await, "shas"), [json!([of_main, short])], "what is searched for comes first");

    // a job that tags an earlier commit's image says that commit, not its own
    push(&in_ci, "rebuilt", &a).await;
    let tag = async |name: &str| owner.ok_get(&format!("{one}/tags/{name}")).await;
    let rebuilt = tag("rebuilt").await;
    assert_eq!((&rebuilt["is_sha"], &rebuilt["sha"], &rebuilt["commit_title"]), (&json!(false), &json!(hello), &json!(title)));
    assert_eq!((&rebuilt["same_as"], &rebuilt["same_shas"]), (&json!([]), &json!([&hello[..8]])));
    // what a cleanup would remove says which are which, an image's names first
    push(&by_hand, "edge", &c).await;
    let policy = json!({ "enabled": true, "keep_n": 1, "older_than_days": null, "name_regex": ".*", "name_regex_keep": "" });
    let preview = owner.ok_post(&format!("{base}/cleanup/preview"), policy).await;
    let gone = preview["tags"].as_array().unwrap().iter().map(|t| (t["name"].clone(), t["is_sha"].clone())).collect::<Vec<_>>();
    assert_eq!(gone, [(json!("rebuilt"), json!(false)), (json!(&hello[..8]), json!(true))]);
    push(&by_hand, "20261225", &a).await;
    assert_eq!(tag("20261225").await["is_sha"], json!(false), "a date, and no commit's");
    let unknown = tag("sha-0123abc").await;
    assert_eq!((&unknown["is_sha"], &unknown["sha"], &unknown["commit_title"]), (&json!(true), &Value::Null, &Value::Null));
    assert!(list("").await["images"].as_array().unwrap().iter().all(|i| i.get("said").is_none()), "the server's own");
    // a later commit that changes nothing in the image pushes it again: the release is still its own job's
    push(&by_hand, &hello[..7], &b).await;
    let release = tag("1.3.0").await;
    assert_eq!((&release["sha"], &release["same_shas"]), (&json!(commit), &json!([&hello[..7], short, of_main])));
    assert_eq!(
        (of(&list("?search=1.3.0").await, "sha"), of(&list("?by=sha").await, "sha")[0].clone()),
        (vec![json!(commit)], json!(hello))
    );

    // the same once its pipeline is gone: the tag kept what it says, and git the commit
    sqlx::query("DELETE FROM ci_pipelines").execute(&srv.state.db).await.unwrap();
    let of_job = tag(&short).await;
    assert_eq!((&of_job["job_id"], &of_job["is_sha"]), (&Value::Null, &json!(true)));
    assert_eq!((&of_job["sha"], &of_job["commit_title"]), (&json!(commit), &json!("add ci")));
    assert_eq!((&of_job["same_as"], &of_job["same_shas"]), (&json!(["1.3.0", "latest"]), &json!([&hello[..7], of_main])));
}

/// A project says what its registry holds (its menu's entries) and what was pushed last (its Overview):
/// its last image, a chart only when it has none, and nothing to who can't read its code.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_project_says_what_its_registry_holds(pool: sqlx::PgPool) {
    const CHART: &str = "application/vnd.cncf.helm.config.v1+json";
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let guest = srv.user("gus", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/members"), json!({ "username": "gus", "access_level": "guest" })).await;
    let (chart, web) = (format!("{IMAGE}/chart"), format!("{IMAGE}/web"));
    let push = async |name: &str, tag: &str, m: Option<&str>| {
        let reg = Reg::login(&srv.base, Some(("olivia", &password("olivia"))), name).await;
        let m = match m {
            Some(config) => artifact(&reg, name, config, tag).await,
            None => image(&reg, name, "layer").await,
        };
        assert_eq!(reg.put_manifest(name, tag, OCI_MANIFEST, &m).await.status(), 201, "{name}:{tag}");
    };
    let parts = async |c: &Client| c.ok_get(&format!("/api/v1/projects/{project}")).await["registry_parts"].clone();
    let newest = format!("/api/v1/projects/{project}/registry/newest");
    assert_eq!((parts(&owner).await, owner.ok_get(&newest).await), (json!([]), Value::Null));

    push(&chart, "0.1.0", Some(CHART)).await;
    assert_eq!(parts(&owner).await, json!(["helm"]));
    let n = owner.ok_get(&newest).await;
    assert_eq!((&n["kind"], &n["tag"], &n["others"]), (&json!("chart"), &json!("0.1.0"), &json!(0)));
    for tag in ["1.3.0", "latest"] {
        push(IMAGE, tag, None).await;
    }
    push(&chart, "0.2.0", Some(CHART)).await;
    assert_eq!(parts(&owner).await, json!(["containers", "helm"]));
    let n = owner.ok_get(&newest).await;
    assert_eq!((&n["kind"], &n["repository"], &n["tag"], &n["others"]), (&json!("image"), &json!(""), &json!("1.3.0"), &json!(0)));
    assert_eq!(n["location"], format!("{}/{IMAGE}", srv.host()));
    push(&web, "2.0.0", None).await;
    let n = owner.ok_get(&newest).await;
    assert_eq!((&n["repository"], &n["tag"], &n["others"]), (&json!("web"), &json!("2.0.0"), &json!(1)));
    // each list holds its own
    let names = async |charts: bool| -> Vec<String> {
        let info = owner.ok_get(&format!("/api/v1/projects/{project}/registry?charts={charts}")).await;
        info["repositories"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!((names(false).await, names(true).await), (vec!["".to_string(), "web".into()], vec!["chart".to_string()]));

    assert_eq!(parts(&guest).await, json!([]));
    assert_ne!(guest.get(&newest).await.0, 200);

    // a chart under its image's name: each list tells its own, and deletes its own; a version is a name,
    // the sha it may hold with it
    push(&web, "9.0.0-e37a083f", Some(CHART)).await;
    assert_eq!((names(false).await, names(true).await), (vec!["".to_string(), "web".into()], vec!["chart".to_string(), "web".into()]));
    let info = owner.ok_get(&format!("/api/v1/projects/{project}/registry")).await;
    let id = info["repositories"].as_array().unwrap().iter().find(|r| r["name"] == "web").unwrap()["id"].clone();
    let one = format!("/api/v1/projects/{project}/registry/repositories/{id}");
    let told = async |query: &str| {
        let r = owner.ok_get(&format!("{one}{query}")).await;
        (r["tags_count"].clone(), r["newest_tags"].clone(), r["newest_kind"].clone())
    };
    let (image, chart) = ((json!(1), json!(["2.0.0"]), json!("image")), (json!(1), json!(["9.0.0-e37a083f"]), json!("chart")));
    assert_eq!((told("?charts=false").await, told("?charts=true").await), (image.clone(), chart));
    assert_eq!(told("").await, (json!(2), json!(["2.0.0"]), json!("image")));
    assert_eq!(owner.delete(&format!("{one}?charts=true")).await.0, 200);
    assert_eq!(srv.audit_events("registry_chart_deleted").await.len(), 1);
    assert_eq!(told("").await, image);
    assert_eq!(owner.get(&format!("{one}?charts=true")).await.0, 404);
    // its images alone: all of it
    assert_eq!(owner.delete(&format!("{one}?charts=false")).await.0, 200);
    assert_eq!(owner.get(&one).await.0, 404);

    // a chart whose versions were all deleted is still a chart, not an image, until the sweep takes it
    let info = owner.ok_get(&format!("/api/v1/projects/{project}/registry?charts=true")).await;
    let one = format!("/api/v1/projects/{project}/registry/repositories/{}", info["repositories"][0]["id"]);
    for tag in owner.ok_get(&format!("{one}/tags")).await.as_array().unwrap() {
        assert_eq!(owner.delete(&format!("{one}/tags/{}", tag["name"].as_str().unwrap())).await.0, 200);
    }
    assert_eq!((names(false).await, names(true).await), (vec!["".to_string()], vec!["chart".to_string()]));
    assert_eq!(parts(&owner).await, json!(["containers", "helm"]));
    let emptied = owner.ok_get(&format!("{one}?charts=true")).await;
    assert_eq!((&emptied["tags_count"], &emptied["newest_tags"]), (&json!(0), &json!([])));
}

/// An image pushed again while a cleanup runs keeps all its tags.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_cleanup_spares_what_was_pushed_since(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let reg = Reg::login(&srv.base, Some(("olivia", &password("olivia"))), IMAGE).await;
    let (a, b) = (image(&reg, IMAGE, "a").await, image(&reg, IMAGE, "b").await);
    for (tag, m) in [("a1", &a), ("a2", &a), ("b1", &b), ("b2", &b)] {
        assert_eq!(reg.put_manifest(IMAGE, tag, OCI_MANIFEST, m).await.status(), 201);
    }
    let read = forgust_db::registry::tagged_manifests(&srv.state.db, project).await.unwrap();
    assert_eq!(reg.put_manifest(IMAGE, "a3", OCI_MANIFEST, &a).await.status(), 201);
    let mut gone = forgust_db::registry::delete_unmoved(&srv.state.db, &read.iter().collect::<Vec<_>>()).await.unwrap();
    gone.sort();
    assert_eq!(gone.into_iter().map(|(_, tag)| tag).collect::<Vec<_>>(), ["b1", "b2"]);
}

/// What clients rely on: a pull goes on where it was cut, the catalog says
/// there is more, referrers are filtered and never a 404, and an image pushed
/// again outlives a collection.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn what_clients_rely_on(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    org_project(&owner).await;
    let pw = password("olivia");
    let reg = Reg::login(&srv.base, Some(("olivia", &pw)), IMAGE).await;
    let refs = |q: &str| reg.req(Method::GET, &format!("/v2/{IMAGE}/referrers/sha256:{}{q}", "0".repeat(64)));
    let r = refs("").send().await.unwrap();
    assert_eq!(r.status(), 200, "nothing pushed yet: an empty index");
    assert_eq!(r.json::<Value>().await.unwrap()["manifests"], json!([]));

    let (_, d) = reg.blob(IMAGE, b"0123456789").await;
    let part = |range: &'static str| reg.req(Method::GET, &format!("/v2/{IMAGE}/blobs/{d}")).header("range", range).send();
    let r = part("bytes=4-").await.unwrap();
    assert_eq!(r.status(), 206);
    assert_eq!(r.headers()["content-range"], "bytes 4-9/10");
    assert_eq!(r.text().await.unwrap(), "456789");
    assert_eq!(part("bytes=10-").await.unwrap().status(), 416);

    // signatures of one kind among what refers to an image
    let subject = json!({ "mediaType": OCI_MANIFEST, "digest": format!("sha256:{}", "0".repeat(64)), "size": 1 });
    let (_, c) = reg.blob(IMAGE, b"{}").await;
    for kind in ["application/x.signature", "application/x.sbom"] {
        let m = json!({ "schemaVersion": 2, "mediaType": OCI_MANIFEST, "artifactType": kind, "subject": subject, "layers": [],
                        "config": { "mediaType": "application/vnd.oci.empty.v1+json", "digest": c, "size": 2 } });
        assert_eq!(reg.put_manifest(IMAGE, &digest(&serde_json::to_vec(&m).unwrap()), OCI_MANIFEST, &m).await.status(), 201);
    }
    let r = refs("?artifactType=application/x.sbom").send().await.unwrap();
    assert_eq!(r.headers()["oci-filters-applied"], "artifactType");
    let list = r.json::<Value>().await.unwrap()["manifests"].clone();
    assert_eq!(list.as_array().unwrap().iter().map(|m| m["artifactType"].as_str().unwrap()).collect::<Vec<_>>(), ["application/x.sbom"]);

    // an image nothing names any more, pushed again as part of an index: the
    // collection that runs between the two leaves it
    let child = image_manifest(&(c.clone(), 2), &[(d.clone(), 10)]);
    let child_d = digest(&serde_json::to_vec(&child).unwrap());
    assert_eq!(reg.put_manifest(IMAGE, &child_d, OCI_MANIFEST, &child).await.status(), 201);
    age_all(&srv).await;
    assert_eq!(reg.put_manifest(IMAGE, &child_d, OCI_MANIFEST, &child).await.status(), 201);
    forgust_server::registry::sweep(&srv.state).await.unwrap();
    let index =
        json!({ "schemaVersion": 2, "mediaType": OCI_INDEX, "manifests": [{ "mediaType": OCI_MANIFEST, "digest": child_d, "size": 1 }] });
    assert_eq!(reg.put_manifest(IMAGE, "v1", OCI_INDEX, &index).await.status(), 201);

    // the catalog, two by two: a page names the next one
    for name in ["acme/platform/api/x", "acme/platform/api/y"] {
        let reg = Reg::login(&srv.base, Some(("olivia", &pw)), name).await;
        assert_eq!(reg.blob(name, b"{}").await.0, 201);
    }
    let t = token(&srv.base, Some(("olivia", &pw)), "registry:catalog:*").await;
    let mut next = Some("/v2/_catalog?n=2".to_string());
    let mut pages = Vec::new();
    while let Some(path) = next {
        let r = reqwest::Client::new().get(format!("{}{path}", srv.base)).bearer_auth(t["token"].as_str().unwrap()).send().await.unwrap();
        next = r.headers().get("link").map(|l| l.to_str().unwrap().split(['<', '>']).nth(1).unwrap().to_string());
        pages.push(r.json::<Value>().await.unwrap()["repositories"].clone());
    }
    assert_eq!(pages, [json!([IMAGE, "acme/platform/api/x"]), json!(["acme/platform/api/y"])]);
}
