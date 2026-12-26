//! A project's packages (ADR-0034), over HTTP as twine, uv and pip ask: publishing, the index in
//! HTML and JSON, who may, what is refused, yanking, deleting, storage.

mod common;

use common::*;
use futures::StreamExt;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

const JSON_INDEX: &str = "application/vnd.pypi.simple.v1+json";
/// The first version of the package most tests publish.
const TOOL: &str = "My_Tool-1.0-py3-none-any.whl";

type Auth<'a> = Option<(&'a str, &'a str)>;

/// A wheel whose metadata says `name` and `version`, then `more`.
async fn wheel(srv: &TestServer, name: &str, version: &str, more: &str) -> Vec<u8> {
    let metadata = format!("Metadata-Version: 2.1\nName: {name}\nVersion: {version}\n{more}");
    // a folder of its own: what an earlier one held is not in it
    static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = srv.work_dir(&format!("wheel{}", MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let folder = format!("{name}-{version}.dist-info");
    let (path, wheel) = (format!("{folder}/METADATA"), format!("{folder}/WHEEL"));
    zip_of(&dir, &[("my_tool/__init__.py", "x = 1\n"), (&path, &metadata), (&wheel, "Wheel-Version: 1.0\n")]).await
}

/// Publish a file as twine does, its form saying `fields`; the answer in words.
async fn publish(srv: &TestServer, project: i64, auth: Auth<'_>, file: &str, data: &[u8], fields: &[(&str, &str)]) -> (u16, String) {
    let mut form = reqwest::multipart::Form::new().text(":action", "file_upload").text("protocol_version", "1");
    for (k, v) in fields {
        form = form.text(k.to_string(), v.to_string());
    }
    let form = form.part("content", reqwest::multipart::Part::bytes(data.to_vec()).file_name(file.to_string()));
    let mut r = reqwest::Client::new().post(format!("{}/api/v4/projects/{project}/packages/pypi", srv.base)).multipart(form);
    if let Some((user, password)) = auth {
        r = r.basic_auth(user, Some(password));
    }
    let r = r.send().await.unwrap();
    (r.status().as_u16(), r.text().await.unwrap())
}

async fn get(srv: &TestServer, path: &str, auth: Auth<'_>, accept: &str) -> reqwest::Response {
    let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let mut r = http.get(format!("{}/api/v4/projects/{path}", srv.base)).header("accept", accept);
    if let Some((user, password)) = auth {
        r = r.basic_auth(user, Some(password));
    }
    r.send().await.unwrap()
}

/// A token of the project's, by its scopes: who signs in with it.
async fn deploy_token(owner: &Client, project: i64, scopes: Value) -> (String, String) {
    let t = owner.ok_post(&format!("/api/v1/projects/{project}/deploy_tokens"), json!({ "name": "machine", "scopes": scopes })).await;
    (t["username"].as_str().unwrap().into(), t["token"].as_str().unwrap().into())
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn publish_then_install(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_, sub, p) = org_project(&owner).await;
    let pw = password("olivia");
    let me = Some(("olivia", pw.as_str()));
    let about = "Summary: Does <things>\nRequires-Python: >=3.10\nRequires-Dist: httpx>=0.27\nDescription-Content-Type: text/markdown\n\n# My tool\n\n<script>alert(1)</script>\n";
    let data = wheel(&srv, "My_Tool", "1.0", about).await;
    let sha256 = forgust_oci::sha256_ref(&data).replace("sha256:", "");
    let fields = [("name", "my.tool"), ("version", "1.0"), ("sha256_digest", sha256.as_str()), ("summary", "another")];
    assert_eq!(publish(&srv, p, me, TOOL, &data, &fields).await, (201, "Published\n".into()));

    // the index, by the project's number or its path
    for id in [p.to_string(), "acme%2Fplatform%2Fapi".into()] {
        let r = get(&srv, &format!("{id}/packages/pypi/simple/my-tool/"), me, JSON_INDEX).await;
        assert_eq!((r.status(), r.headers()["content-type"].to_str().unwrap()), (StatusCode::OK, JSON_INDEX));
        let v: Value = r.json().await.unwrap();
        assert_eq!((&v["name"], &v["versions"], &v["meta"]["api-version"]), (&json!("my-tool"), &json!(["1.0"]), &json!("1.1")));
        let f = &v["files"][0];
        assert_eq!((&f["filename"], &f["hashes"]["sha256"], &f["size"]), (&json!(TOOL), &json!(sha256), &json!(data.len())));
        assert_eq!((&f["requires-python"], &f["yanked"]), (&json!(">=3.10"), &json!(false)));
        assert!(f["upload-time"].as_str().unwrap().ends_with('Z'));
    }
    let at = format!("{p}/packages/pypi");
    let page = get(&srv, &format!("{at}/simple/my-tool/"), me, "text/html").await.text().await.unwrap();
    let link =
        format!("<a href=\"../../files/{sha256}/{TOOL}#sha256={sha256}\" data-requires-python=\"&gt;=3.10\" data-core-metadata=\"sha256=");
    assert!(page.contains(&link), "{page}");
    let root: Value = get(&srv, &format!("{at}/simple/"), me, JSON_INDEX).await.json().await.unwrap();
    assert_eq!(root["projects"], json!([{ "name": "My_Tool" }]));
    assert!(get(&srv, &format!("{at}/simple/"), me, "*/*").await.text().await.unwrap().contains("<a href=\"my-tool/\">My_Tool</a>"));

    // any way to write the name leads to one; one the project does not have is not looked for elsewhere
    for name in ["My_Tool/", "my-tool", "MY.TOOL"] {
        let r = get(&srv, &format!("{at}/simple/{name}"), me, "text/html").await;
        assert_eq!(r.status(), 301, "{name}");
        assert_eq!(r.headers()["location"], format!("/api/v4/projects/{at}/simple/my-tool/"));
    }
    assert_eq!(get(&srv, &format!("{at}/simple/requests/"), me, "text/html").await.status(), 404);

    // the file, byte for byte; its metadata apart, of the sha256 the index says
    let r = get(&srv, &format!("{at}/files/{sha256}/{TOOL}"), me, "*/*").await;
    assert_eq!((r.status(), r.headers()["content-type"].to_str().unwrap()), (StatusCode::OK, "application/octet-stream"));
    assert_eq!(r.bytes().await.unwrap(), data);
    let v: Value = get(&srv, &format!("{at}/simple/my-tool/"), me, JSON_INDEX).await.json().await.unwrap();
    let metadata = get(&srv, &format!("{at}/files/{sha256}/{TOOL}.metadata"), me, "*/*").await.bytes().await.unwrap();
    assert!(metadata.starts_with(b"Metadata-Version: 2.1\nName: My_Tool\n"));
    assert_eq!(v["files"][0]["core-metadata"]["sha256"], forgust_oci::sha256_ref(&metadata).replace("sha256:", ""));
    assert_eq!(get(&srv, &format!("{at}/files/{}/{TOOL}", "0".repeat(64)), me, "*/*").await.status(), 404);

    // the pages: what the file says of itself, never the form around it
    let list = owner.ok_get(&format!("/api/v1/projects/{p}/packages")).await;
    let k = &list[0];
    assert_eq!((&k["name"], &k["display_name"], &k["versions_count"]), (&json!("my-tool"), &json!("My_Tool"), &json!(1)));
    assert_eq!((&k["latest"]["version"], &k["latest"]["summary"]), (&json!("1.0"), &json!("Does <things>")));
    let v = owner.ok_get(&format!("/api/v1/projects/{p}/packages/{}/versions/v1.0.0", k["id"])).await;
    assert_eq!((&v["about"]["requires"], &v["version"]["published_by"]), (&json!(["httpx>=0.27"]), &json!("olivia")));
    let readme = v["readme_html"].as_str().unwrap();
    assert!(readme.contains("My tool") && !readme.contains("<script"), "{readme}");
    let file = format!("/api/v1/projects/{p}/packages/{}/files/{}", k["id"], v["files"][0]["id"]);
    assert_eq!(owner.get_bytes(&file).await, (200, data.clone()));
    let project = owner.ok_get(&format!("/api/v1/projects/{p}")).await;
    assert_eq!((&project["package_formats"], &project["registry_parts"]), (&json!(["pypi"]), &json!([])));
    let python = &project["packages"]["python"];
    let publish = format!("{}/api/v4/projects/{at}", srv.base);
    assert_eq!((&python["publish"], &python["index"]), (&json!(publish), &json!(format!("{publish}/simple/"))));
    let group = &owner.ok_get(&format!("/api/v1/groups/{sub}")).await["packages"]["python"];
    assert_eq!(group["index"], format!("{}/api/v4/projects/acme%2Fplatform%2FPROJECT/packages/pypi/simple/", srv.base));
    assert_eq!((&python["index_name"], &group["index_name"]), (&json!("acme-platform-api"), &json!("acme-platform-PROJECT")));

    // the index is sent compressed; a file, which is already, is not
    let gzip = async |url: String| {
        let r = owner.req(Method::GET, &url).basic_auth("olivia", Some(&pw)).header("accept-encoding", "gzip").send().await.unwrap();
        (r.status().as_u16(), r.headers().get("content-encoding").map(|v| v.to_str().unwrap().to_string()), r.content_length())
    };
    assert_eq!(gzip(format!("/api/v4/projects/{at}/simple/my-tool/")).await.1.as_deref(), Some("gzip"));
    assert_eq!(gzip(file).await, (200, Some("identity".into()), Some(data.len() as u64)));

    // counted once, in the project's storage
    let storage = owner.ok_get(&format!("/api/v1/projects/{p}/storage")).await;
    assert_eq!((&storage["packages_bytes"], &storage["repository_bytes"]), (&json!(data.len()), &json!(0)));
    let (kind, target, details) = srv.audit_events("package_published").await.pop().unwrap();
    assert_eq!((kind.as_str(), target, &details["file"], &details["package"]), ("user", Some(p), &json!(TOOL), &json!("my-tool")));
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_published_file_stays_what_it_is(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_, _, p) = org_project(&owner).await;
    let pw = password("olivia");
    let me = Some(("olivia", pw.as_str()));
    let data = wheel(&srv, "My_Tool", "1.0", "").await;
    let other = wheel(&srv, "My_Tool", "1.0", "Summary: changed\n").await;
    let blobs =
        async || srv.state.blobs.list().filter(|m| futures::future::ready(m.as_ref().unwrap().key.starts_with("packages/"))).count().await;

    // two at once: one is published, and the other is told so
    let (a, b) = tokio::join!(publish(&srv, p, me, TOOL, &data, &[]), publish(&srv, p, me, TOOL, &data, &[]));
    let mut answers = [a.0, b.0];
    answers.sort();
    assert_eq!(answers, [200, 201]);
    // sent again (a job run again): as it was; another content: refused
    assert_eq!(publish(&srv, p, me, TOOL, &data, &[]).await.0, 200);
    let (s, why) = publish(&srv, p, me, TOOL, &other, &[]).await;
    assert!(s == 400 && why.contains("File already exists"), "{s} {why}");
    assert_eq!(blobs().await, 1, "nothing refused is kept");
    assert_eq!(srv.audit_events("package_published").await.len(), 1);

    // 1.0.0 is 1.0: another file of the same version
    let same = wheel(&srv, "my_tool", "1.0.0", "").await;
    assert_eq!(publish(&srv, p, me, "my_tool-1.0.0-py3-none-any.whl", &same, &[]).await.0, 201);
    let k = owner.ok_get(&format!("/api/v1/projects/{p}/packages")).await[0].clone();
    let files = owner.ok_get(&format!("/api/v1/projects/{p}/packages/{}/versions/1.0", k["id"])).await["files"].clone();
    assert_eq!((&k["versions_count"], files.as_array().unwrap().len()), (&json!(1), 2));

    // deleted, by a Maintainer: the names stay used
    let at = format!("/api/v1/projects/{p}/packages/{}", k["id"]);
    assert_eq!(owner.delete(&format!("{at}/versions/1.0")).await.0, 200);
    assert_eq!(owner.get(&at).await.0, 404, "its last version gone, the package is too");
    forgust_server::services::uploads::drain_deletions(&srv.state).await.unwrap();
    assert_eq!(blobs().await, 0);
    let (s, why) = publish(&srv, p, me, TOOL, &data, &[]).await;
    assert!(s == 400 && why.contains("File already exists") && why.contains("deleted"), "{s} {why}");
    let next = wheel(&srv, "My_Tool", "1.1", "").await;
    assert_eq!(publish(&srv, p, me, "My_Tool-1.1-py3-none-any.whl", &next, &[]).await.0, 201);
    let k = owner.ok_get(&format!("/api/v1/projects/{p}/packages")).await[0]["id"].clone();
    assert_eq!(owner.delete(&format!("/api/v1/projects/{p}/packages/{k}")).await.0, 200);
    assert_eq!((srv.audit_events("package_version_deleted").await.len(), srv.audit_events("package_deleted").await.len()), (1, 1));
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn what_is_not_a_package_is_refused(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.packages.max_file_bytes = 100_000).await;
    let owner = srv.user("olivia", false).await;
    let (_, _, p) = org_project(&owner).await;
    let pw = password("olivia");
    let me = Some(("olivia", pw.as_str()));
    let good = wheel(&srv, "My_Tool", "1.0", "").await;
    let evil = wheel(&srv, "requests", "1.0", "").await;
    let two = zip_of(
        &srv.work_dir("two"),
        &[
            ("my_tool-1.0.dist-info/METADATA", "Name: my_tool\nVersion: 1.0\n"),
            ("My_Tool-1.0.dist-info/METADATA", "Name: my_tool\nVersion: 1.0\n"),
        ],
    )
    .await;
    let large = vec![0u8; 100_001];
    for (file, data, fields, status, says) in [
        ("notes.txt", &good, &[][..], 400, "only wheels"),
        ("My_Tool-1.0.zip", &good, &[], 400, "only wheels"),
        ("../My_Tool-1.0-py3-none-any.whl", &good, &[], 400, "characters"),
        (TOOL, &b"not a zip".to_vec(), &[], 400, "cannot be read"),
        ("My_Tool-1.0.tar.gz", &good, &[], 400, "cannot be read"),
        // the file is not what its name, or the form, says
        (TOOL, &evil, &[], 400, "METADATA"),
        ("My_Tool-2.0-py3-none-any.whl", &good, &[], 400, "do not agree"),
        (TOOL, &good, &[("name", "other")], 400, "do not agree"),
        (TOOL, &good, &[("version", "1.1")], 400, "do not agree"),
        (TOOL, &good, &[("sha256_digest", "00")], 400, "sha256"),
        (TOOL, &two, &[], 400, "one METADATA"),
        (TOOL, &large, &[], 413, "limited"),
    ] {
        let (s, why) = publish(&srv, p, me, file, data, fields).await;
        assert!(s == status && why.contains(says), "{file} {fields:?}: {s} {why}");
    }
    assert_eq!(owner.ok_get(&format!("/api/v1/projects/{p}/packages")).await, json!([]));
    assert_eq!(srv.state.blobs.list().count().await, 0, "nothing refused is kept");
    // none of these names was used
    assert_eq!(publish(&srv, p, me, TOOL, &good, &[]).await.0, 201);

    // over the storage quota
    let admin = srv.user("root", true).await;
    admin.ok_put(&format!("/api/v1/admin/projects/{p}/quota"), json!({ "bytes": 10 })).await;
    let (s, why) = publish(&srv, p, me, "My_Tool-1.1-py3-none-any.whl", &good, &[]).await;
    assert!(s == 413 && why.contains("quota"), "{s} {why}");
    // a job run again sends what is there already: it takes no more room
    assert_eq!(publish(&srv, p, me, TOOL, &good, &[]).await, (200, "Published already\n".into()));
    assert_eq!(publish(&srv, p, me, TOOL, &evil, &[]).await.0, 400);
    assert_eq!(srv.state.blobs.list().count().await, 1);
}

/// An upload refused while it is sent gets its answer; one whose sender leaves keeps nothing.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn uploads_cut_short(pool: sqlx::PgPool) {
    use tokio::io::AsyncWriteExt;
    let srv = TestServer::start_with(pool, |c| c.packages.max_file_bytes = 32 << 20).await;
    let owner = srv.user("olivia", false).await;
    let (_, _, p) = org_project(&owner).await;
    let pw = password("olivia");
    let me = Some(("olivia", pw.as_str()));
    // more than the connection holds on the way
    let (s, why) = publish(&srv, p, me, TOOL, &vec![0; 64 << 20], &[]).await;
    assert!(s == 413 && why.contains("limited to 32 MB"), "{s} {why}");
    let (s, why) = publish(&srv, p, me, "tool-1.0.zip", &vec![0; 24 << 20], &[]).await;
    assert!(s == 400 && why.contains("only wheels"), "{s} {why}");

    let mut c = tokio::net::TcpStream::connect(srv.base.trim_start_matches("http://")).await.unwrap();
    let auth = {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(format!("olivia:{pw}"))
    };
    let head = format!(
        "POST /api/v4/projects/{p}/packages/pypi HTTP/1.1\r\nhost: x\r\nauthorization: Basic {auth}\r\ncontent-type: multipart/form-data; boundary=b\r\ncontent-length: 9000000\r\n\r\n--b\r\ncontent-disposition: form-data; name=\"content\"; filename=\"{TOOL}\"\r\n\r\n"
    );
    c.write_all(head.as_bytes()).await.unwrap();
    c.write_all(&vec![0; 4 << 20]).await.unwrap();
    // it is being stored
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    drop(c);
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    assert_eq!(srv.state.blobs.list().count().await, 0, "nothing is left of it");
    assert_eq!(owner.ok_get(&format!("/api/v1/projects/{p}/packages")).await, json!([]));
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn who_installs_and_who_publishes(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let stranger = srv.user("sam", false).await;
    let reporter = srv.user("rita", false).await;
    let (_, _, p) = org_project(&owner).await;
    owner.ok_post(&format!("/api/v1/projects/{p}/members"), json!({ "username": "rita", "access_level": "reporter" })).await;
    let (pw, sam, rita) = (password("olivia"), password("sam"), password("rita"));
    let index = format!("{p}/packages/pypi/simple/");
    let data = wheel(&srv, "My_Tool", "1.0", "").await;
    let send = async |auth: Auth<'_>| publish(&srv, p, auth, TOOL, &data, &[]).await.0;
    let read = async |auth: Auth<'_>| get(&srv, &index, auth, "*/*").await.status().as_u16();

    // a private project: asked to sign in, as for one that does not exist
    let r = get(&srv, &index, None, "*/*").await;
    assert_eq!((r.status(), r.headers()["www-authenticate"].to_str().unwrap()), (StatusCode::UNAUTHORIZED, "Basic realm=\"Forgust\""));
    assert_eq!(get(&srv, "999999/packages/pypi/simple/", None, "*/*").await.status(), 401);
    assert_eq!((read(Some(("sam", &sam))).await, send(Some(("sam", &sam))).await), (401, 401));
    assert_eq!((read(Some(("rita", &rita))).await, send(Some(("rita", &rita))).await), (200, 403));
    assert_eq!((read(Some(("olivia", "wrong"))).await, send(None).await), (401, 401));

    // tokens: the packages have their own scopes, apart from the images' and the code's
    for (scopes, reads, sends) in [
        (json!(["read_registry", "write_registry", "read_repository"]), 403, 403),
        (json!(["read_package_registry"]), 200, 403),
        (json!(["write_package_registry"]), 200, 201),
    ] {
        let (user, token) = deploy_token(&owner, p, scopes.clone()).await;
        let auth = Some((user.as_str(), token.as_str()));
        assert_eq!((read(auth).await, send(auth).await), (reads, sends), "{scopes}");
    }
    for (scopes, reads, sends) in [
        (json!(["read_repository", "write_registry"]), 403, 403),
        (json!(["read_api"]), 200, 403),
        (json!(["read_package_registry"]), 200, 403),
        (json!(["write_package_registry"]), 200, 200),
        (json!(["api"]), 200, 200),
    ] {
        let t = owner.ok_post("/api/v1/user/tokens", json!({ "name": "t", "scopes": scopes })).await;
        let auth = Some(("__token__", t["token"].as_str().unwrap()));
        assert_eq!((read(auth).await, send(auth).await), (reads, sends), "{scopes}");
    }

    // yank: Developers; delete: Maintainers
    let k = format!("/api/v1/projects/{p}/packages/{}", owner.ok_get(&format!("/api/v1/projects/{p}/packages")).await[0]["id"]);
    assert_eq!(reporter.get(&k).await.0, 200);
    assert_eq!(reporter.post(&format!("{k}/versions/1.0/yank"), json!({})).await.0, 403);
    assert_eq!(reporter.delete(&k).await.0, 403);
    assert_eq!(stranger.get(&k).await.0, 404);
    owner.ok_post(&format!("/api/v1/projects/{p}/members"), json!({ "username": "rita", "access_level": "developer" })).await;
    assert_eq!(reporter.post(&format!("{k}/versions/1.0/yank"), json!({})).await.0, 200);
    assert_eq!(reporter.delete(&format!("{k}/versions/1.0")).await.0, 403);

    // public: anyone installs, a token of another scope too
    for all in ["UPDATE namespaces SET visibility = 20", "UPDATE projects SET visibility = 20"] {
        sqlx::query(all).execute(&srv.state.db).await.unwrap();
    }
    let t = stranger.ok_post("/api/v1/user/tokens", json!({ "name": "t", "scopes": ["read_repository"] })).await;
    assert_eq!((read(None).await, read(Some(("sam", t["token"].as_str().unwrap()))).await), (200, 200));
    assert_eq!((send(None).await, send(Some(("sam", &sam))).await), (401, 403));

    // archived: read-only
    owner.ok_post(&format!("/api/v1/projects/{p}/archive"), json!({})).await;
    let (s, why) = publish(&srv, p, Some(("olivia", &pw)), TOOL, &data, &[]).await;
    assert!(s == 403 && why.contains("archived"), "{s} {why}");
    assert_eq!(read(None).await, 200);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn yanked_versions(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_, _, p) = org_project(&owner).await;
    let pw = password("olivia");
    let me = Some(("olivia", pw.as_str()));
    for version in ["1.9", "1.10", "2.0rc1"] {
        let data = wheel(&srv, "tool", version, "").await;
        assert_eq!(publish(&srv, p, me, &format!("tool-{version}-py3-none-any.whl"), &data, &[]).await.0, 201);
    }
    let k = owner.ok_get(&format!("/api/v1/projects/{p}/packages")).await[0].clone();
    assert_eq!(k["latest"]["version"], "1.10", "by the version, not the letters, and no pre-release");
    let at = format!("/api/v1/projects/{p}/packages/{}", k["id"]);
    let index = format!("{p}/packages/pypi/simple/tool/");
    let yanked = async || {
        let v: Value = get(&srv, &index, me, JSON_INDEX).await.json().await.unwrap();
        v["files"].as_array().unwrap().iter().map(|f| f["yanked"].clone()).collect::<Vec<_>>()
    };

    owner.ok_post(&format!("{at}/versions/1.10/yank"), json!({ "reason": " breaks\n\"Windows\" " })).await;
    let v = owner.ok_get(&at).await;
    assert_eq!(v["latest"], "1.9");
    let order: Vec<&str> = v["versions"].as_array().unwrap().iter().map(|v| v["version"].as_str().unwrap()).collect();
    assert_eq!(order, ["2.0rc1", "1.10", "1.9"]);
    assert_eq!(yanked().await, [json!("breaks \"Windows\""), json!(false), json!(false)]);
    let page = get(&srv, &index, me, "text/html").await.text().await.unwrap();
    assert!(page.contains("data-yanked=\"breaks &quot;Windows&quot;\""), "{page}");
    // still there for who asks for it
    let f = owner.ok_get(&format!("{at}/versions/1.10")).await["files"][0].clone();
    let file = format!("{p}/packages/pypi/files/{}/{}", f["sha256"].as_str().unwrap(), f["name"].as_str().unwrap());
    assert_eq!(get(&srv, &file, me, "*/*").await.status(), 200);

    owner.ok_post(&format!("{at}/versions/1.10/unyank"), json!({})).await;
    assert_eq!(yanked().await, [json!(false), json!(false), json!(false)]);
    assert_eq!(owner.post(&format!("{at}/versions/3.0/yank"), json!({})).await.0, 404);
    assert_eq!(srv.audit_events("package_yanked").await[0].2["reason"], "breaks \"Windows\"");
    assert_eq!(srv.audit_events("package_unyanked").await.len(), 1);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn jobs_publish_to_their_own_project(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (org, _, p) = org_project(&owner).await;
    let other =
        owner.ok_post("/api/v1/projects", json!({ "name": "Lib", "path": "lib", "namespace_id": org })).await["id"].as_i64().unwrap();
    let work = srv.work_dir("ci");
    let ci = "on: push\njobs:\n  release: { image: python, steps: [{ run: uv publish }] }\n";
    push_ci(&srv, &work, "acme/platform/api", ci, "sha1").await;
    let mut runner = project_runner_of(&srv, &owner, p, &[], true).await;
    let job = runner.next().await;
    let auth = Some(("gitlab-ci-token", job.job.token.as_str()));
    let data = wheel(&srv, "My_Tool", "1.0", "").await;
    assert_eq!(publish(&srv, p, auth, TOOL, &data, &[]).await.0, 201);
    let k = owner.ok_get(&format!("/api/v1/projects/{p}/packages")).await[0].clone();
    assert_eq!((&k["latest"]["job_name"], &k["latest"]["published_by"]), (&json!("release"), &json!("olivia")));
    assert!(k["latest"]["job_id"].is_i64() && k["latest"]["sha"].is_string(), "{k}");
    assert_eq!(srv.audit_events("package_published").await[0].0, "job");

    // another project: only once it lets this one's jobs in, and to install
    let index = format!("{other}/packages/pypi/simple/");
    assert_eq!(get(&srv, &index, auth, "*/*").await.status(), 401);
    owner.ok_post(&format!("/api/v1/projects/{other}/job_token_allowlist"), json!({ "project": "acme/platform/api" })).await;
    assert_eq!(get(&srv, &index, auth, "*/*").await.status(), 200);
    assert_eq!(publish(&srv, other, auth, TOOL, &data, &[]).await.0, 403);
    job.complete(&srv, &[], Outcome::Success).await;
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn turned_off(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| c.packages.enabled = false).await;
    let owner = srv.user("olivia", false).await;
    let (_, _, p) = org_project(&owner).await;
    let pw = password("olivia");
    let me = Some(("olivia", pw.as_str()));
    assert_eq!(get(&srv, &format!("{p}/packages/pypi/simple/"), me, "*/*").await.status(), 404);
    let r = owner.req(Method::POST, &format!("/api/v4/projects/{p}/packages/pypi")).body(vec![0u8; 1000]).send().await.unwrap();
    assert!(r.status() == 404 && r.text().await.unwrap().contains("off"));
    assert_eq!(owner.ok_get(&format!("/api/v1/projects/{p}")).await["packages"], Value::Null);
}

/// The Install card: a package the project publishes itself is verified by that, and installs from
/// its own index alone; not once an install would find no version.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn on_the_install_card(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| {
        // no other registry is asked
        for url in [&mut c.install_card.crates_io_url, &mut c.install_card.npm_url, &mut c.install_card.pypi_url] {
            url.clear();
        }
    })
    .await;
    let owner = srv.user("olivia", false).await;
    let made = owner.ok_post("/api/v1/projects", json!({ "name": "tools", "path": "tools", "visibility": "public" })).await;
    let p = made["id"].as_i64().unwrap();
    let work = srv.work_dir("tools");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    std::fs::write(work.join("README.md"), "# Tools\n\n    pip install my-tool\n").unwrap();
    std::fs::write(work.join("pyproject.toml"), "[project]\nname = \"my-tool\"\nversion = \"1.0\"\n").unwrap();
    must(git(&work, &["add", "."]).await);
    must(git(&work, &["commit", "-q", "-m", "tools"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "olivia/tools"), "main"]).await);
    wait_jobs(&srv.state).await;
    let card = format!("/api/v1/projects/{p}/install");
    let line = |card: Value| card["lines"].as_array().unwrap().iter().find(|l| l["name"] == "my-tool").cloned();
    let hosted = |l: &Option<Value>| l.as_ref().is_some_and(|l| l["via"] == "hosted");
    assert!(!hosted(&line(owner.ok_get(&card).await)), "not published yet");

    let pw = password("olivia");
    let data = wheel(&srv, "My_Tool", "1.0", "").await;
    let fields = [("name", "my-tool"), ("version", "1.0")];
    assert_eq!(publish(&srv, p, Some(("olivia", pw.as_str())), TOOL, &data, &fields).await.0, 201);
    let l = line(Client::new(&srv.base).ok_get(&card).await).expect("shown to all");
    let index = format!("{}/api/v4/projects/{p}/packages/pypi/simple/", srv.base);
    assert_eq!(l["command"], format!("uv add --index olivia-tools={index} my-tool"));
    assert_eq!((&l["via"], &l["verified"], &l["version"]), (&json!("hosted"), &json!(true), &json!("1.0")));
    let id = owner.ok_get(&format!("/api/v1/projects/{p}/packages")).await[0]["id"].as_i64().unwrap();
    assert_eq!(l["url"], format!("{}/olivia/tools/-/python_packages/{id}", srv.base));

    owner.ok_post(&format!("/api/v1/projects/{p}/packages/{id}/versions/1.0/yank"), json!({ "reason": "" })).await;
    assert!(!hosted(&line(owner.ok_get(&card).await)), "nothing left to install");
}
