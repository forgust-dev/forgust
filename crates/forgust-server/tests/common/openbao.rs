//! A real OpenBao (compose.dev.yml), set up as an administrator would.

use std::time::Duration;

use forgust_server::config::Config;
use serde_json::{Value, json};

use super::TestServer;

pub fn env(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

/// Whether the service answers; outside CI a missing service skips the test.
pub async fn available(name: &str, url: &str) -> bool {
    let up = reqwest::Client::builder().timeout(Duration::from_secs(3)).build().unwrap().get(url).send().await.is_ok();
    if !up {
        if std::env::var_os("CI").is_some() {
            panic!("{name} is not reachable at {url} (start it: docker compose -f compose.dev.yml up -d)");
        }
        eprintln!("skipping: {name} not reachable at {url} (docker compose -f compose.dev.yml up -d)");
    }
    up
}

pub fn unique(prefix: &str) -> String {
    format!("{prefix}{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
}

/// OpenBao's API as root, with mounts of this test's own.
pub struct Bao {
    url: String,
    /// Names its transit, JWT and AppRole mounts, and its KV folder.
    pub id: String,
    pub secret_id: tempfile::NamedTempFile,
    role_id: String,
}

impl Bao {
    pub async fn call(&self, method: &str, path: &str, body: Value) -> Value {
        let r = reqwest::Client::new()
            .request(method.parse().unwrap(), format!("{}/v1/{path}", self.url))
            .header("X-Vault-Token", "root")
            .json(&body)
            .send()
            .await
            .unwrap();
        let (status, text) = (r.status(), r.text().await.unwrap());
        assert!(status.is_success(), "{method} {path}: {status} {text}");
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }

    /// As an administrator sets it up: transit keys, a policy and an AppRole for Forgust.
    pub async fn start() -> Option<Bao> {
        let url = env("FORGUST_TEST_OPENBAO", "http://127.0.0.1:8210");
        if !available("OpenBao", &format!("{url}/v1/sys/health")).await {
            return None;
        }
        let mut bao = Bao { url, id: unique("t"), secret_id: tempfile::NamedTempFile::new().unwrap(), role_id: String::new() };
        let id = bao.id.clone();
        for (at, kind) in [(format!("sys/mounts/transit-{id}"), "transit"), (format!("sys/auth/jwt-{id}"), "jwt")] {
            bao.call("POST", &at, json!({ "type": kind })).await;
        }
        bao.call("POST", &format!("sys/auth/approle-{id}"), json!({ "type": "approle" })).await;
        bao.call("POST", &format!("transit-{id}/keys/forgust"), json!({})).await;
        bao.call("POST", &format!("transit-{id}/keys/forgust-ci"), json!({ "type": "ecdsa-p256" })).await;
        bao.call("POST", &format!("transit-{id}/keys/forgust-commits"), json!({ "type": "ed25519" })).await;
        let policy = format!(
            r#"path "transit-{id}/encrypt/forgust" {{ capabilities = ["update"] }}
path "transit-{id}/decrypt/forgust" {{ capabilities = ["update"] }}
path "transit-{id}/keys/forgust-ci" {{ capabilities = ["read"] }}
path "transit-{id}/sign/forgust-ci/*" {{ capabilities = ["update"] }}
path "transit-{id}/keys/forgust-commits" {{ capabilities = ["read"] }}
path "transit-{id}/sign/forgust-commits" {{ capabilities = ["update"] }}
path "secret/data/{id}/forgust" {{ capabilities = ["read"] }}
path "secret/data/{id}/admin/*" {{ capabilities = ["read"] }}"#
        );
        bao.call("POST", &format!("sys/policies/acl/forgust-{id}"), json!({ "policy": policy })).await;
        let role = format!("auth/approle-{id}/role/forgust");
        bao.call("POST", &role, json!({ "token_policies": [format!("forgust-{id}")], "token_ttl": "10m" })).await;
        bao.role_id = bao.call("GET", &format!("{role}/role-id"), json!({})).await["data"]["role_id"].as_str().unwrap().into();
        let secret = bao.call("POST", &format!("{role}/secret-id"), json!({})).await;
        std::fs::write(bao.secret_id.path(), secret["data"]["secret_id"].as_str().unwrap()).unwrap();
        Some(bao)
    }

    pub fn config(&self, c: &mut Config) {
        c.secret_storage.address = self.url.clone();
        c.secret_storage.auth_mount = format!("approle-{}", self.id);
        c.secret_storage.role_id = self.role_id.clone();
        c.secret_storage.secret_id_file = self.secret_id.path().into();
        c.secret_storage.transit_mount = format!("transit-{}", self.id);
        c.secret_storage.ci_auth_mount = format!("jwt-{}", self.id);
        c.secret_storage.ci_role = "jobs".into();
    }

    pub async fn put(&self, path: &str, data: Value) {
        self.call("POST", &format!("secret/data/{}/{path}", self.id), json!({ "data": data })).await;
    }

    /// Trust the ID tokens of `srv`: those with these claims read `app`, by the role `jobs`.
    pub async fn trust(&self, srv: &TestServer, claims: Value) {
        let id = &self.id;
        let key = self.call("GET", &format!("transit-{id}/keys/forgust-ci"), json!({})).await;
        let pem = &key["data"]["keys"]["1"]["public_key"];
        self.call("POST", &format!("auth/jwt-{id}/config"), json!({ "jwt_validation_pubkeys": [pem], "bound_issuer": srv.base })).await;
        let policy = format!(
            r#"path "secret/data/{id}/app" {{ capabilities = ["read"] }}
path "database-{id}/creds/*" {{ capabilities = ["read"] }}"#
        );
        self.call("POST", &format!("sys/policies/acl/jobs-{id}"), json!({ "policy": policy })).await;
        let role = json!({
            "role_type": "jwt", "user_claim": "project_path", "bound_audiences": ["secret-storage"], "token_ttl": "1m",
            "bound_claims": claims, "token_policies": [format!("jobs-{id}")],
        });
        self.call("POST", &format!("auth/jwt-{id}/role/jobs"), role).await;
    }

    /// The role `projects`: each project reads what is under its own id. After [`Bao::trust`].
    pub async fn trust_projects(&self) {
        let id = &self.id;
        let mounts = self.call("GET", "sys/auth", json!({})).await;
        let accessor = mounts["data"][format!("jwt-{id}/")]["accessor"].as_str().unwrap().to_string();
        let policy =
            format!(r#"path "secret/data/{id}/projects/{{{{identity.entity.aliases.{accessor}.name}}}}/*" {{ capabilities = ["read"] }}"#);
        self.call("POST", &format!("sys/policies/acl/projects-{id}"), json!({ "policy": policy })).await;
        let role = json!({
            "role_type": "jwt", "user_claim": "project_id", "bound_audiences": ["secret-storage"], "token_ttl": "1m",
            "bound_claims": { "token_use": "project" }, "token_policies": [format!("projects-{id}")],
        });
        self.call("POST", &format!("auth/jwt-{id}/role/projects"), role).await;
    }

    /// `database-<id>/creds/app` makes accounts on the test's Postgres, which
    /// OpenBao reaches as `FORGUST_TEST_OPENBAO_PG`.
    pub async fn database(&self) {
        let id = &self.id;
        let at = env("FORGUST_TEST_OPENBAO_PG", "db:5432");
        self.call("POST", &format!("sys/mounts/database-{id}"), json!({ "type": "database" })).await;
        let config = json!({
            "plugin_name": "postgresql-database-plugin", "allowed_roles": ["app"], "username": "forgust", "password": "forgust",
            "connection_url": format!("postgresql://{{{{username}}}}:{{{{password}}}}@{at}/postgres?sslmode=disable"),
        });
        self.call("POST", &format!("database-{id}/config/pg"), config).await;
        let role = json!({
            "db_name": "pg", "default_ttl": "10m", "max_ttl": "1h",
            "creation_statements": ["CREATE ROLE \"{{name}}\" LOGIN PASSWORD '{{password}}' VALID UNTIL '{{expiration}}'"],
        });
        self.call("POST", &format!("database-{id}/roles/app"), role).await;
    }
}
