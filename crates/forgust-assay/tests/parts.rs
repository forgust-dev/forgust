//! `forgust_assay::parts::fold` over small maps written here: what is folded into what, which
//! parts are shown, what each needs, runs with and is deployed with, and what a page says first.

use std::collections::HashMap;

use forgust_assay::RepoMap;
use forgust_assay::parts::{self, Says};
use serde_json::{Value, json};

/// A block of `kind` at `root`, with `files` files of `language`.
fn block(id: &str, kind: &str, root: &str, language: &str, files: usize) -> Value {
    let languages = if files > 0 { json!([{ "name": language, "files": files }]) } else { json!([]) };
    json!({ "id": id, "name": id, "kind": kind, "roots": [root], "manifests": [], "files": files, "languages": languages, "source": "detected" })
}

fn with(mut b: Value, extra: Value) -> Value {
    for (k, v) in extra.as_object().unwrap() {
        b[k] = v.clone();
    }
    b
}

fn link(from: &str, to: &str, kind: &str) -> Value {
    json!({ "from": from, "to": to, "kind": kind, "certainty": "declared", "via": format!("{from}/manifest") })
}

fn map(blocks: Vec<Value>, links: Vec<Value>) -> RepoMap {
    serde_json::from_value(json!({ "schema": 1, "blocks": blocks, "links": links, "unassigned": { "files": 0, "sample": [] } })).unwrap()
}

fn fold(m: &RepoMap, texts: &[(&str, &str)], repo: &str) -> parts::Parts {
    let texts: HashMap<String, String> = texts.iter().map(|(p, t)| (p.to_string(), t.to_string())).collect();
    parts::fold(m, &texts, Some(repo))
}

fn ids(p: &parts::Parts) -> Vec<&str> {
    p.parts.iter().map(|p| p.id.as_str()).collect()
}

#[test]
fn an_image_and_its_services_are_the_code_they_run() {
    let m = map(
        vec![
            block("web", "node", "web", "TypeScript", 30),
            block("api", "rust", "api", "Rust", 50),
            with(block("api-image", "docker", "api", "Dockerfile", 1), json!({ "parent": "api" })),
            with(block("api-svc", "service", ".", "", 0), json!({ "image": "acme/api:1" })),
            with(block("schema", "migrations", "api/migrations", "SQL", 4), json!({ "parent": "api" })),
            with(block("db", "service", ".", "", 0), json!({ "image": "postgres:16-alpine" })),
            with(block("db-admin", "service", ".", "", 0), json!({ "image": "dpage/pgadmin4" })),
            with(block("mail", "service", ".", "", 0), json!({ "image": "axllent/mailpit" })),
            with(block("odd", "service", ".", "", 0), json!({ "image": "acme/odd" })),
        ],
        vec![
            link("api-image", "api", "builds"),
            link("api-svc", "api-image", "runs"),
            link("web", "api-svc", "connects"),
            link("api-svc", "db", "depends_on"),
        ],
    );
    let p = fold(&m, &[], "shop");
    assert_eq!(ids(&p), ["api", "web"]);
    assert_eq!(p.parts[0].blocks, ["api", "api-image", "api-svc", "schema"]);
    assert_eq!(p.parts[0].language.as_deref(), Some("Rust"));
    let needs: Vec<(&str, &str)> = p.needs.iter().map(|n| (n.from.as_str(), n.to.as_str())).collect();
    assert_eq!(needs, [("web", "api")]);
    // an admin page beside a database, and an image of no known product with no role, are not shown
    let runs: Vec<(&str, &str)> = p.runs.iter().map(|r| (r.name.as_str(), r.what.as_str())).collect();
    assert_eq!(runs, [("PostgreSQL", "Database"), ("Mail", "")]);
    assert_eq!(p.says(), Says::Biggest);
    assert!(p.says_not_counted());
}

#[test]
fn a_manifest_that_only_says_how_files_are_read_is_its_packages() {
    let m = map(
        vec![
            with(block("app", "node", ".", "TypeScript", 40), json!({ "manifests": ["package.json"] })),
            with(block("app-esm", "node", "src/esm", "JavaScript", 10), json!({ "manifests": ["src/esm/package.json"] })),
        ],
        vec![],
    );
    assert_eq!(parts::wanted(&m), ["package.json", "src/esm/package.json"]);
    let p = fold(&m, &[("src/esm/package.json", r#"{"type": "module"}"#)], "app");
    assert_eq!(ids(&p), ["app"]);
    assert_eq!(p.parts[0].blocks, ["app", "app-esm"]);
    assert_eq!(p.says(), Says::Single);
    // unread, or a package of its own: a part
    assert_eq!(ids(&fold(&m, &[], "app")), ["app", "app-esm"]);
    assert_eq!(ids(&fold(&m, &[("src/esm/package.json", r#"{"name": "esm"}"#)], "app")), ["app", "app-esm"]);
}

#[test]
fn a_published_package_needs_not_what_it_only_develops_with() {
    let m = map(
        vec![
            with(block("@acme/ui", "node", "ui", "TypeScript", 30), json!({ "manifests": ["ui/package.json"] })),
            with(block("@acme/kit", "node", "kit", "TypeScript", 20), json!({ "manifests": ["kit/package.json"] })),
        ],
        vec![link("@acme/ui", "@acme/kit", "uses")],
    );
    let dev = r#"{"name": "@acme/ui", "files": ["dist"], "devDependencies": {"@acme/kit": "*"}}"#;
    assert!(fold(&m, &[("ui/package.json", dev)], "acme").needs.is_empty());
    // not published, or a dependency too: it needs it
    let app = r#"{"name": "@acme/ui", "devDependencies": {"@acme/kit": "*"}}"#;
    assert_eq!(fold(&m, &[("ui/package.json", app)], "acme").needs.len(), 1);
    let both = r#"{"name": "@acme/ui", "exports": {}, "devDependencies": {"@acme/kit": "*"}, "peerDependencies": {"@acme/kit": "*"}}"#;
    assert_eq!(fold(&m, &[("ui/package.json", both)], "acme").needs.len(), 1);
}

#[test]
fn eight_parts_nine_when_there_are_nine_and_the_one_named_like_the_repository() {
    let many = |n: usize| (0..n).map(|i| block(&format!("p{i}"), "go", &format!("p{i}"), "Go", 100 - i)).collect::<Vec<_>>();
    let p = fold(&map(many(9), vec![]), &[], "acme");
    assert_eq!(p.parts.len(), 9);
    assert!(p.smaller.is_empty());
    let p = fold(&map(many(10), vec![]), &[], "acme");
    assert_eq!(p.parts.len(), 8);
    assert_eq!(p.smaller, ["p8", "p9"]);
    // the smallest of all, in a folder of tools, named like the repository: shown, in the place of the eighth
    let mut blocks = many(10);
    blocks.push(block("Acme", "python", "tools/acme", "Python", 1));
    let p = fold(&map(blocks, vec![]), &[], "acme");
    assert_eq!(ids(&p).last(), Some(&"Acme"));
    assert_eq!(p.parts.len(), 8);
    assert!(p.aside.is_empty());
    // and what is not counted is not said, a part shown being in such a folder
    assert!(!p.says_not_counted());
}

#[test]
fn smaller_parts_and_what_is_set_aside() {
    let m = map(
        vec![
            block("server", "rust", "server", "Rust", 400),
            block("client", "node", "client", "TypeScript", 300),
            block("tiny", "python", "tiny", "Python", 2),
            block("e2e", "node", "e2e", "TypeScript", 50),
            block("bench", "rust", "crates/bench", "Rust", 20),
            with(block("docs-site", "node", "website", "TypeScript", 80), json!({ "name": "docs" })),
            with(block("chart", "helm", "deploy/chart", "YAML", 6), json!({})),
            with(block("infra", "terraform", "infra", "HCL", 9), json!({})),
            with(block("test-infra", "terraform", "tests/infra", "HCL", 3), json!({})),
        ],
        vec![],
    );
    let p = fold(&m, &[], "shop");
    assert_eq!(ids(&p), ["server", "client"]);
    assert_eq!(p.smaller, ["tiny"]);
    assert_eq!(p.aside, ["docs-site", "e2e", "bench"]);
    assert_eq!(p.kinds, [("docs".to_string(), 1), ("tests".to_string(), 1), ("benchmarks".to_string(), 1)]);
    assert_eq!(p.deploy, ["Helm", "Terraform"]);
    assert_eq!(p.says(), Says::Biggest);
    assert!(p.says_not_counted());
}

#[test]
fn a_module_with_no_code_is_its_own_part() {
    let m = map(
        vec![
            block("vpc", "terraform", ".", "HCL", 12),
            block("examples", "terraform", "examples/simple", "HCL", 3),
            block("tests", "go", "test", "Go", 4),
        ],
        vec![],
    );
    let p = fold(&m, &[], "terraform-aws-vpc");
    assert_eq!(ids(&p), ["vpc"]);
    assert_eq!(p.parts[0].language.as_deref(), Some("Terraform"));
    assert_eq!(p.says(), Says::Single);
    // it is Terraform: not deployed with it
    assert!(p.deploy.is_empty());
}

#[test]
fn a_repository_of_tools_alone_and_one_of_nothing() {
    let m = map(vec![block("scripts", "python", "scripts", "Python", 12), block("docs", "docs", "docs", "Markdown", 30)], vec![]);
    let p = fold(&m, &[], "awesome-list");
    assert!(p.fallback && p.tools);
    assert_eq!(ids(&p), ["scripts"]);
    assert_eq!(p.says(), Says::Tools);
    let m = map(vec![block("docs", "docs", "docs", "Markdown", 30), block("ci", "ci", ".github/workflows", "YAML", 2)], vec![]);
    let p = fold(&m, &[], "awesome-list");
    assert!(p.parts.is_empty());
    assert_eq!(p.says(), Says::Nothing);
}
