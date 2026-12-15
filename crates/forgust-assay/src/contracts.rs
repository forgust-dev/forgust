//! The contracts a repository keeps in files, which other blocks than the one serving them are
//! written against: an API's OpenAPI description, the Protocol Buffers files of gRPC services, a
//! GraphQL schema. Nothing is declared: a contract is told by its file's name (`openapi`,
//! `swagger`, `.proto`, `.graphql`) and confirmed by its text. It is read for its elements (its
//! operations, its types, their fields and values) so that two commits' can be compared, and the
//! blocks that read it are found by the files naming it: a package.json whose script generates a
//! client from it, a Dockerfile that copies it, a build.rs that compiles it.

use std::collections::{BTreeSet, HashMap, HashSet};

use serde_json::Value;

use crate::detect::{dir_of, file_name, join};
use crate::{Block, Contract, ContractKind, Element, ElementKind};

#[cfg(feature = "contracts")]
mod graphql;
#[cfg(feature = "contracts")]
mod proto;

/// A contract's file past this size is not read: comparing it would take too long.
pub const MAX_BYTES: usize = 8 << 20;
/// An OpenAPI path item's operations; its other keys (`parameters`, `servers`…) are none.
const METHODS: &[&str] = &["get", "put", "post", "delete", "options", "head", "patch", "trace"];
/// How deep the schemas composing another (`allOf`…) are followed for its fields.
const MAX_DEPTH: usize = 8;

/// Whether a file may be a contract, by its name: see [`kind_named`].
pub fn named(path: &str) -> bool {
    kind_named(path).is_some()
}

/// What a file may be the contract of, by its name: an OpenAPI or Swagger description in JSON or
/// YAML, a Protocol Buffers file, a GraphQL document (a schema, or a client's operations, which
/// its text tells apart); out of the folders left out of every map. Its text is read where assay
/// reads a clone (a folder, the history), not among what a forge hands over ([`crate::reads`]).
pub(crate) fn kind_named(path: &str) -> Option<ContractKind> {
    let name = file_name(path).to_ascii_lowercase();
    let kind = if (name.contains("openapi") || name.contains("swagger")) && [".json", ".yaml", ".yml"].iter().any(|e| name.ends_with(e)) {
        ContractKind::Openapi
    } else if name.ends_with(".proto") {
        ContractKind::Proto
    } else if [".graphql", ".graphqls", ".gql"].iter().any(|e| name.ends_with(e)) {
        ContractKind::Graphql
    } else {
        return None;
    };
    (!crate::files::excluded_by_default(path)).then_some(kind)
}

/// Whether a file configures a generator, which may name the contract it generates code from:
/// Rust's build script (tonic and prost compile the `.proto` files it names), GraphQL Code
/// Generator's configuration (one of several too: `codegen-staging.ts`), the GraphQL config's,
/// genqlient's (Go), Apollo's and Relay's. Not buf's, which names a folder, nor gqlgen's, whose
/// schema is a pattern (`graph/*.graphqls`). A manifest says so too ([`crate::detect::reads`]).
pub(crate) fn configures_generator(path: &str) -> bool {
    const NAMED: &[&str] = &[".codegenrc", ".graphqlrc", "graphql.config", ".graphqlconfig", "genqlient", "apollo.config", "relay.config"];
    const WRITTEN: &[&str] = &["yml", "yaml", "json", "js", "cjs", "mjs", "ts", "cts", "mts"];
    let name = file_name(path);
    let written = |rest: &str| rest.rsplit_once('.').is_some_and(|(_, e)| WRITTEN.contains(&e));
    let named = name == "build.rs"
        || [".codegenrc", ".graphqlrc", ".graphqlconfig"].contains(&name)
        || NAMED.iter().any(|n| name.strip_prefix(n).and_then(|e| e.strip_prefix('.')).is_some_and(|e| WRITTEN.contains(&e)))
        || name.strip_prefix("codegen").is_some_and(|rest| rest.starts_with(['-', '_', '.']) && written(rest));
    named && !crate::files::excluded_by_default(path)
}

/// The contracts among `listed` (the files not left out), and the files named as contracts that
/// could not be read: too large, a text that does not parse, or none at hand (a link, which git
/// keeps as no text while a folder's reader follows it; a file Git LFS keeps apart, of which a
/// commit holds a pointer while a checkout holds the file; a forge's own map, whose assay reads no
/// `.proto` nor GraphQL either). Those are compared with nothing, rather than told gone or new.
pub(crate) fn find(
    listed: &[String],
    texts: &HashMap<String, String>,
    blocks: &[Block],
    of: impl Fn(&str) -> Option<usize>,
    warnings: &mut Vec<String>,
    cache: &mut Cache,
) -> (Vec<Contract>, Vec<String>) {
    let files: HashSet<&str> = listed.iter().map(String::as_str).collect();
    // the files that may name a contract: the files in the map only, not one assay.toml leaves out
    let citing: Vec<&str> = texts.keys().map(String::as_str).filter(|f| files.contains(f) && crate::detect::cites_contracts(f)).collect();
    let mut found = Vec::new();
    let mut unread = Vec::new();
    cache.0.retain(|path, _| files.contains(path.as_str()));
    for path in listed {
        let Some(kind) = kind_named(path) else { continue };
        // a forge's own build reads no `.proto` nor GraphQL: unread, as a file without text
        let readable = kind == ContractKind::Openapi || cfg!(feature = "contracts");
        let Some(text) = texts.get(path).filter(|t| readable && !lfs_pointer(t)) else {
            unread.push(path.clone());
            continue;
        };
        if text.len() > MAX_BYTES {
            warnings.push(format!("{path}: too large to compare as a contract ({} MiB, at most {})", text.len() >> 20, MAX_BYTES >> 20));
            unread.push(path.clone());
            continue;
        }
        let elements = match cache.read(path, kind, text) {
            Ok(Some(elements)) => elements.clone(),
            Ok(None) => continue,
            Err(why) => {
                warnings.push(format!("{path}: {why}"));
                unread.push(path.clone());
                continue;
            }
        };
        let count = |k: ElementKind| elements.iter().filter(|e| e.kind == k).count();
        found.push(Contract {
            readers: Vec::new(),
            path: path.clone(),
            kind,
            operations: count(ElementKind::Operation),
            schemas: count(ElementKind::Schema),
            elements,
        });
    }
    let mut read_by = readers(&found, &citing, &files, texts, blocks, &of);
    for c in &mut found {
        c.readers = read_by.remove(&c.path).unwrap_or_default();
    }
    (found, unread)
}

/// A contract as another of its texts reads, its readers `like`'s: none when that text does not
/// read (too large, a Git LFS pointer, no contract, or one that does not parse).
pub(crate) fn reread(like: &Contract, text: &str) -> Option<Contract> {
    if text.len() > MAX_BYTES || lfs_pointer(text) {
        return None;
    }
    let Ok(Some(elements)) = Cache::default().read(&like.path, like.kind, text).clone() else { return None };
    let count = |k: ElementKind| elements.iter().filter(|e| e.kind == k).count();
    Some(Contract { operations: count(ElementKind::Operation), schemas: count(ElementKind::Schema), elements, ..like.clone() })
}

/// Whether a text is Git LFS's pointer to a file it keeps apart.
fn lfs_pointer(text: &str) -> bool {
    text.len() < 1024 && text.starts_with("version https://git-lfs.github.com/spec/")
}

/// What each contract's text was read as, kept while the text stays the same: the history maps
/// one commit after the other, and most leave the contracts as they were.
#[derive(Default)]
pub(crate) struct Cache(HashMap<String, (String, Read)>);

/// A contract's text, read: its elements; none when it is no contract (a JSON file that is no
/// OpenAPI description, a client's GraphQL operations, a `.proto` that declares nothing); or why
/// it could not be read, as a warning says it after the file's path.
type Read = Result<Option<BTreeSet<Element>>, String>;

impl Cache {
    fn read(&mut self, path: &str, kind: ContractKind, text: &str) -> &Read {
        if !self.0.get(path).is_some_and(|(kept, _)| kept == text) {
            // a byte order mark first (as Visual Studio saves files) is no part of the text
            let bare = text.strip_prefix('\u{feff}').unwrap_or(text);
            let read = match kind {
                ContractKind::Openapi => {
                    let parsed = if path.to_ascii_lowercase().ends_with(".json") {
                        serde_json::from_str(bare).map_err(|e| e.to_string())
                    } else {
                        crate::yaml::parse(bare)
                    };
                    parsed.map(|v| openapi(&v)).map_err(|e| format!("does not parse: {e}"))
                }
                #[cfg(feature = "contracts")]
                ContractKind::Proto => proto::read(path, bare),
                #[cfg(feature = "contracts")]
                ContractKind::Graphql => graphql::read(bare),
                // [`find`] leaves them unread
                #[cfg(not(feature = "contracts"))]
                ContractKind::Proto | ContractKind::Graphql => Ok(None),
            };
            self.0.insert(path.to_string(), (text.to_string(), read));
        }
        &self.0[path].1
    }
}

/// The line of `text` its byte `at` is on, from 1.
#[cfg(feature = "contracts")]
fn line_of(text: &str, at: usize) -> usize {
    text.as_bytes()[..at.min(text.len())].iter().filter(|b| **b == b'\n').count() + 1
}

/// The elements of an OpenAPI description (version 3, or Swagger 2); none when `v` is no such
/// description. Their descriptions, examples and the API's version are none.
pub(crate) fn openapi(v: &Value) -> Option<BTreeSet<Element>> {
    let top = v.as_object()?;
    let versioned = top.get("openapi").or_else(|| top.get("swagger")).is_some_and(|v| v.is_string() || v.is_number());
    if !versioned || !top.get("info").is_some_and(Value::is_object) {
        return None;
    }
    let mut out = BTreeSet::new();
    for (path, item) in top.get("paths").and_then(Value::as_object).into_iter().flatten() {
        let Some(item) = item.as_object() else { continue };
        for m in METHODS.iter().filter(|m| item.contains_key(**m)) {
            out.insert(Element { kind: ElementKind::Operation, schema: None, name: format!("{} {path}", m.to_ascii_uppercase()) });
        }
    }
    let schemas = top.get("components").and_then(|c| c.get("schemas")).or_else(|| top.get("definitions")).and_then(Value::as_object);
    for (name, s) in schemas.into_iter().flatten() {
        out.insert(Element { kind: ElementKind::Schema, schema: None, name: name.clone() });
        let mut fields = BTreeSet::new();
        let mut values = BTreeSet::new();
        parts(s, &mut fields, &mut values, 0);
        for f in fields {
            out.insert(Element { kind: ElementKind::Field, schema: Some(name.clone()), name: f });
        }
        for v in values {
            out.insert(Element { kind: ElementKind::Value, schema: Some(name.clone()), name: v });
        }
    }
    Some(out)
}

/// A schema's fields (its properties) and values (an enum's), and those of the schemas written
/// in it that compose it (`allOf`, `oneOf`, `anyOf`); not those of the schemas it refers to,
/// which are theirs.
fn parts(s: &Value, fields: &mut BTreeSet<String>, values: &mut BTreeSet<String>, depth: usize) {
    let Some(s) = s.as_object() else { return };
    if depth > MAX_DEPTH || s.contains_key("$ref") {
        return;
    }
    for name in s.get("properties").and_then(Value::as_object).into_iter().flatten().map(|(k, _)| k) {
        fields.insert(name.clone());
    }
    for v in s.get("enum").and_then(Value::as_array).into_iter().flatten() {
        values.insert(match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        });
    }
    for key in ["allOf", "oneOf", "anyOf"] {
        for member in s.get(key).and_then(Value::as_array).into_iter().flatten() {
            parts(member, fields, values, depth + 1);
        }
    }
}

/// The blocks that read the contract at `path`: those whose manifest names it, or a generator's
/// configuration ([`configures_generator`]). A file that is no block's manifest speaks for the
/// block holding it; one several blocks share (a compose file) for none, since it does not say
/// which. CI configurations are left out: a job that checks the contract reads none of it for a
/// block.
fn readers(
    contracts: &[Contract],
    citing: &[&str],
    files: &HashSet<&str>,
    texts: &HashMap<String, String>,
    blocks: &[Block],
    of: &impl Fn(&str) -> Option<usize>,
) -> HashMap<String, Vec<String>> {
    let paths: HashSet<&str> = contracts.iter().map(|c| c.path.as_str()).collect();
    let names: HashSet<&str> = paths.iter().map(|p| file_name(p)).collect();
    let mut out: HashMap<String, BTreeSet<String>> = HashMap::new();
    for &f in citing {
        // each file read once for all the contracts
        let dir = dir_of(f);
        let named: HashSet<String> = cited(&texts[f], &dir, &names, files).filter(|p| p != f && paths.contains(p.as_str())).collect();
        if named.is_empty() {
            continue;
        }
        let owners: Vec<&Block> = blocks.iter().filter(|b| b.manifests.iter().any(|m| m == f)).collect();
        let reader = match owners[..] {
            [b] => Some(b.id.clone()),
            [] => of(f).map(|i| blocks[i].id.clone()),
            _ => None,
        };
        if let Some(id) = reader {
            for p in named {
                out.entry(p).or_default().insert(id.clone());
            }
        }
    }
    out.into_iter().map(|(p, ids)| (p, ids.into_iter().collect())).collect()
}

/// The paths `text`, of a file in `dir`, names (from that folder, else from the top), comments
/// left out, of the files called one of `names`: a word naming one ends with its name, or with
/// `..` (what it names then depends on what comes before); the others are not resolved.
fn cited<'a>(text: &'a str, dir: &'a str, names: &'a HashSet<&str>, files: &'a HashSet<&str>) -> impl Iterator<Item = String> + 'a {
    text.lines()
        .map(uncommented)
        .flat_map(tokens)
        .filter(|t| {
            let last = t.rsplit('/').find(|s| !s.is_empty() && *s != ".").unwrap_or("");
            last == ".." || names.contains(last)
        })
        .filter_map(move |t| resolve(t, dir, files))
}

/// A line without its comment: from a `#` that starts it or follows a blank (YAML's, TOML's, a
/// shell's, a Dockerfile's).
fn uncommented(line: &str) -> &str {
    let b = line.as_bytes();
    match (0..b.len()).find(|&i| b[i] == b'#' && (i == 0 || b[i - 1].is_ascii_whitespace())) {
        Some(i) => &line[..i],
        None => line,
    }
}

/// The words of a line that may be paths: between blanks, quotes and the marks around values.
fn tokens(line: &str) -> impl Iterator<Item = &str> {
    line.split(|c: char| c.is_whitespace() || "\"'`,;=()[]{}<>|&:".contains(c)).filter(|t| !t.is_empty())
}

/// The repository's path a word names: from `dir` when a file is there, else from the top (but a
/// word that goes up, `../`, means its folder's). None for what is no path of the repository:
/// absolute, out of it, a variable's, a glob.
fn resolve(word: &str, dir: &str, files: &HashSet<&str>) -> Option<String> {
    if word.starts_with(['/', '~', '-']) || word.contains(['$', '*', '?']) {
        return None;
    }
    let here = inside(dir, word)?;
    if files.contains(here.as_str()) || word.starts_with("..") { Some(here) } else { inside(".", word) }
}

/// `rel` from the folder `dir`, as [`join`] gives it; none when it goes up out of the repository.
fn inside(dir: &str, rel: &str) -> Option<String> {
    let mut level = if dir == "." || dir.is_empty() { 0 } else { dir.split('/').count() };
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => level = level.checked_sub(1)?,
            _ => level += 1,
        }
    }
    Some(join(dir, rel))
}

/// Elements as the readers' tests write them: `type Order`, `field Order.id`, `value Kind.cat`.
#[cfg(all(test, feature = "contracts"))]
fn labels(elements: &BTreeSet<Element>) -> Vec<String> {
    elements
        .iter()
        .map(|e| {
            let word = match e.kind {
                ElementKind::Operation => "",
                ElementKind::Schema => "type ",
                ElementKind::Field => "field ",
                ElementKind::Value => "value ",
            };
            match &e.schema {
                Some(s) => format!("{word}{s}.{}", e.name),
                None => format!("{word}{}", e.name),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Whether `text`, of a file in `dir`, names `target`.
    fn cites(text: &str, dir: &str, target: &str, files: &HashSet<&str>) -> bool {
        cited(text, dir, &HashSet::from([file_name(target)]), files).any(|p| p == target)
    }

    fn names(set: &BTreeSet<Element>, kind: ElementKind) -> Vec<String> {
        set.iter()
            .filter(|e| e.kind == kind)
            .map(|e| match &e.schema {
                Some(s) => format!("{s}.{}", e.name),
                None => e.name.clone(),
            })
            .collect()
    }

    #[test]
    fn reads_the_operations_schemas_fields_and_values_of_an_openapi_description() {
        let v = json!({
            "openapi": "3.1.0",
            "info": { "title": "Shop", "version": "1.2.0" },
            "paths": {
                "/pets": { "get": {}, "post": {}, "parameters": [], "summary": "Pets" },
                "/pets/{id}": { "delete": {}, "$ref": "#/x" }
            },
            "components": { "schemas": {
                "Pet": { "type": "object", "properties": { "id": {}, "name": {} } },
                "Kind": { "type": "string", "enum": ["cat", "dog", 3] },
                // utoipa flattens a struct so: its own fields beside the other schema's
                "Puppy": { "allOf": [{ "$ref": "#/components/schemas/Pet" }, { "type": "object", "properties": { "age": {} } }] },
                "Either": { "oneOf": [{ "type": "string", "enum": ["none"] }, { "type": "object", "properties": { "some": {} } }] }
            }}
        });
        let e = openapi(&v).unwrap();
        assert_eq!(names(&e, ElementKind::Operation), ["DELETE /pets/{id}", "GET /pets", "POST /pets"]);
        assert_eq!(names(&e, ElementKind::Schema), ["Either", "Kind", "Pet", "Puppy"]);
        assert_eq!(names(&e, ElementKind::Field), ["Either.some", "Pet.id", "Pet.name", "Puppy.age"]);
        assert_eq!(names(&e, ElementKind::Value), ["Either.none", "Kind.3", "Kind.cat", "Kind.dog"]);
    }

    #[test]
    fn a_byte_order_mark_is_no_part_of_the_text() {
        let mut cache = Cache::default();
        #[allow(unused_mut)]
        let mut texts = vec![
            ("openapi.json", ContractKind::Openapi, r#"{"openapi": "3.0.0", "info": {}, "paths": {"/a": {"get": {}}}}"#, "GET /a"),
            ("openapi.yaml", ContractKind::Openapi, "openapi: 3.0.0\ninfo: {}\npaths:\n  /a:\n    get: {}\n", "GET /a"),
        ];
        // protox does not read it so
        #[cfg(feature = "contracts")]
        texts.push((
            "greet.proto",
            ContractKind::Proto,
            "syntax = \"proto3\";\nservice Greeter { rpc SayHello (Hi) returns (Hi); }\nmessage Hi {}\n",
            "rpc Greeter.SayHello",
        ));
        for (path, kind, text, operation) in texts {
            let read = cache.read(path, kind, &format!("\u{feff}{text}")).clone();
            assert_eq!(names(&read.unwrap().unwrap(), ElementKind::Operation), [operation], "{path}");
        }
    }

    #[test]
    fn reads_swagger_2_and_yaml() {
        let v = crate::yaml::parse(
            "swagger: 2.0\ninfo: { title: Old, version: '1' }\npaths:\n  /a:\n    get: {}\ndefinitions:\n  A:\n    properties:\n      x: { type: string }\n",
        )
        .unwrap();
        let e = openapi(&v).unwrap();
        assert_eq!(names(&e, ElementKind::Operation), ["GET /a"]);
        assert_eq!(names(&e, ElementKind::Field), ["A.x"]);
    }

    #[test]
    fn a_file_git_lfs_keeps_apart_is_not_at_hand() {
        let path = "api/openapi.yaml".to_string();
        let pointer = "version https://git-lfs.github.com/spec/v1\noid sha256:4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393\nsize 12345\n";
        let texts = HashMap::from([(path.clone(), pointer.to_string())]);
        let (found, unread) = find(std::slice::from_ref(&path), &texts, &[], |_| None, &mut Vec::new(), &mut Cache::default());
        assert!(found.is_empty());
        assert_eq!(unread, [path], "compared with nothing, rather than told new against the file itself");
    }

    #[test]
    fn what_is_no_openapi_description_is_none() {
        // openapi-generator's own configuration, a package's manifest
        assert!(openapi(&json!({ "generator-cli": { "version": "7.0.0" } })).is_none());
        assert!(openapi(&json!({ "openapi": "3.0.0" })).is_none(), "no info");
        assert!(openapi(&json!(["openapi"])).is_none());
    }

    #[test]
    fn contracts_are_named_so() {
        for yes in ["openapi.json", "api/openapi.yaml", "docs/swagger.yml", "spec/public-openapi.v2.json", "Swagger.JSON"] {
            assert_eq!(kind_named(yes), Some(ContractKind::Openapi), "{yes}");
        }
        for yes in ["protos/demo.proto", "Cart.PROTO"] {
            assert_eq!(kind_named(yes), Some(ContractKind::Proto), "{yes}");
        }
        for yes in ["schema.graphql", "graph/schema.graphqls", "web/src/queries.gql"] {
            assert_eq!(kind_named(yes), Some(ContractKind::Graphql), "{yes}");
        }
        for no in [
            "openapi.ts",
            "api.yaml",
            "web/node_modules/x/openapi.json",
            "fixtures/openapi.json",
            "third_party/googleapis/google/api/http.proto",
            "schema.graphql.ts",
        ] {
            assert!(!named(no), "{no}");
        }
    }

    #[test]
    fn generators_are_configured_so() {
        for yes in [
            "build.rs",
            "crates/api/build.rs",
            "codegen.yml",
            "web/codegen.ts",
            "codegen-staging.ts",
            "codegen.main.yml",
            ".graphqlrc",
            ".graphqlrc.yaml",
            "graphql.config.json",
            "genqlient.yaml",
            "apollo.config.js",
            "relay.config.mjs",
        ] {
            assert!(configures_generator(yes), "{yes}");
        }
        for no in [
            "codegen.go",
            "src/codegen.rs",
            "codegen",
            "codegen-main",
            "codegenerator.ts",
            "buf.gen.yaml",
            "gqlgen.yml",
            "build.rs.bak",
            "vendor/x/build.rs",
        ] {
            assert!(!configures_generator(no), "{no}");
        }
    }

    /// The readers, on a whole map: a package's script and an image's Dockerfile read it; a compose
    /// file two services share does not say which, a CI job checks it for none, and a manifest
    /// assay.toml leaves out is none.
    #[test]
    fn the_blocks_that_read_a_contract() {
        let texts: HashMap<String, String> = [
            ("api/openapi.yaml", "openapi: 3.0.3\ninfo: { title: Shop, version: '1' }\npaths:\n  /pets:\n    get: {}\n"),
            ("web/package.json", r#"{ "name": "web", "scripts": { "gen": "orval --input ../api/openapi.yaml" } }"#),
            ("old/package.json", r#"{ "name": "old", "scripts": { "gen": "orval --input ../api/openapi.yaml" } }"#),
            ("docs/Dockerfile", "FROM swaggerapi/swagger-ui\nCOPY api/openapi.yaml /usr/share/spec.yaml\n"),
            ("compose.yml", "services:\n  ui:\n    image: swaggerapi/swagger-ui\n    volumes: [./api/openapi.yaml:/spec.yaml]\n  db:\n    image: postgres\n"),
            (".gitlab-ci.yml", "lint:\n  script: spectral lint api/openapi.yaml\n"),
            ("assay.toml", "exclude = [\"old/\"]\n"),
        ]
        .into_iter()
        .map(|(p, t)| (p.to_string(), t.to_string()))
        .collect();
        let mut files: Vec<String> = texts.keys().cloned().collect();
        files.sort();
        let map = crate::map_snapshot(&crate::Snapshot { name: "shop".into(), files, texts, ..Default::default() }).unwrap();
        let [c] = &map.contracts[..] else { panic!("{:?}", map.contracts) };
        assert_eq!((c.path.as_str(), c.operations, c.schemas), ("api/openapi.yaml", 1, 0));
        let docs = map.blocks.iter().find(|b| b.manifests.iter().any(|m| m == "docs/Dockerfile")).unwrap();
        assert_eq!(c.readers, [docs.id.clone(), "web".to_string()], "{:?}", map.blocks.iter().map(|b| &b.id).collect::<Vec<_>>());
    }

    /// A `.proto` a crate's build.rs compiles and a GraphQL schema a web app's codegen.yml generates
    /// its types from: each read by the block holding the file that names it. A client's queries
    /// are no contract, and nothing is said of them.
    #[cfg(feature = "contracts")]
    #[test]
    fn the_blocks_that_read_a_proto_file_or_a_graphql_schema() {
        let texts: HashMap<String, String> = [
            ("proto/shop.proto", "syntax = \"proto3\";\nservice Shop { rpc Pay(Req) returns (Req); }\nmessage Req { string id = 1; }\n"),
            ("crates/api/Cargo.toml", "[package]\nname = \"api\"\n"),
            ("crates/api/build.rs", "fn main() {\n    tonic_build::compile_protos(\"../../proto/shop.proto\").unwrap();\n}\n"),
            ("schema.graphql", "type Query { orders: [Order] }\ntype Order { id: ID! }\n"),
            ("web/package.json", r#"{ "name": "web" }"#),
            ("web/codegen.yml", "schema: ../schema.graphql\ndocuments: src/**/*.graphql\n"),
            ("web/src/orders.graphql", "query Orders { orders { id } }\n"),
            ("web/src/broken.graphql", "query Broken { orders {\n"),
        ]
        .into_iter()
        .map(|(p, t)| (p.to_string(), t.to_string()))
        .collect();
        let mut files: Vec<String> = texts.keys().cloned().collect();
        files.sort();
        let map = crate::map_snapshot(&crate::Snapshot { name: "shop".into(), files, texts, ..Default::default() }).unwrap();
        let found: Vec<(&str, ContractKind, usize, usize, Vec<String>)> =
            map.contracts.iter().map(|c| (c.path.as_str(), c.kind, c.operations, c.schemas, c.readers.clone())).collect();
        assert_eq!(
            found,
            [
                ("proto/shop.proto", ContractKind::Proto, 1, 1, vec!["api".to_string()]),
                ("schema.graphql", ContractKind::Graphql, 1, 1, vec!["web".to_string()]),
            ]
        );
        assert!(map.unread_contracts.is_empty(), "{:?}", map.unread_contracts);
        assert!(map.warnings.is_empty(), "{:?}", map.warnings);
    }

    /// The forge's own assay reads no `.proto` nor GraphQL: they are compared with nothing, without
    /// a word, as files whose text it does not have.
    #[cfg(not(feature = "contracts"))]
    #[test]
    fn without_the_feature_a_proto_file_is_not_read() {
        let texts: HashMap<String, String> =
            [("shop.proto", "syntax = \"proto3\";\nmessage A { string a = 1; }\n"), ("schema.graphql", "type Query { a: Int }\n")]
                .into_iter()
                .map(|(p, t)| (p.to_string(), t.to_string()))
                .collect();
        let files: Vec<String> = vec!["schema.graphql".into(), "shop.proto".into()];
        let map = crate::map_snapshot(&crate::Snapshot { name: "shop".into(), files, texts, ..Default::default() }).unwrap();
        assert!(map.contracts.is_empty());
        assert_eq!(map.unread_contracts, ["schema.graphql", "shop.proto"]);
        assert!(map.warnings.is_empty(), "{:?}", map.warnings);
    }

    fn files<'a>(list: &[&'a str]) -> HashSet<&'a str> {
        list.iter().copied().collect()
    }

    #[test]
    fn a_file_names_a_contract_from_its_folder_or_the_top() {
        let fs = files(&["web/openapi.json", "openapi.json", "api/spec/openapi.yaml"]);
        // Forgust's: the web app generates its types from the description beside it
        let script = r#"{ "scripts": { "gen:api": "openapi-typescript openapi.json -o src/api/schema.d.ts" } }"#;
        assert!(cites(script, "web", "web/openapi.json", &fs));
        assert!(!cites(script, "web", "openapi.json", &fs), "the one beside it, not the top's");
        assert!(cites("COPY ./api/spec/openapi.yaml /srv/", ".", "api/spec/openapi.yaml", &fs));
        assert!(cites("generate --input=../../api/spec/openapi.yaml", "clients/ts", "api/spec/openapi.yaml", &fs));
        // up from its folder, it means that folder's: not the top's, nor out of the repository
        assert!(!cites("generate --input=../api/spec/openapi.yaml", "clients/ts", "api/spec/openapi.yaml", &fs));
        assert!(!cites("cat ../openapi.json", ".", "openapi.json", &fs));
        assert!(cites("  - ./openapi.json:/usr/share/nginx/html/openapi.json", ".", "openapi.json", &fs));
        // Forgust's CI says so in a comment
        assert!(!cites("        # web/openapi.json) in the same command", ".", "web/openapi.json", &fs));
        assert!(!cites("cp openapi.json.bak x", ".", "openapi.json", &fs), "another file");
        assert!(!cites("ADD /openapi.json /srv/", ".", "openapi.json", &fs), "the image's");
    }
}
