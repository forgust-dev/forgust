//! The JSON schema editors read and the parser say the same of a workflow.

mod common;

use std::collections::BTreeSet;

use common::{SCHEMA, refused};
use forgust_workflows::parse;
use serde_json::Value;

/// A job with `keys`, in a workflow.
fn job(keys: &str) -> String {
    format!("on: push\njobs: {{ a: {{ image: x, steps: [{{ run: y }}], {keys} }} }}\n")
}

fn on(event: &str) -> String {
    format!("on: {{ {event} }}\njobs: {{ a: {{ image: x, steps: [{{ run: y }}] }} }}\n")
}

fn errors(src: &str) -> String {
    parse(src, "ci.yml").err().map(|e| e.to_string()).unwrap_or_default()
}

/// The places of the schema where `is` holds, as JSON pointers.
fn places(is: fn(&Value) -> bool) -> BTreeSet<String> {
    fn walk(v: &Value, at: &str, is: fn(&Value) -> bool, out: &mut BTreeSet<String>) {
        if is(v) {
            out.insert(at.to_owned());
        }
        match v {
            Value::Object(m) => m.iter().for_each(|(k, v)| walk(v, &format!("{at}/{k}"), is, out)),
            Value::Array(a) => a.iter().enumerate().for_each(|(i, v)| walk(v, &format!("{at}/{i}"), is, out)),
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    walk(&SCHEMA, "", is, &mut out);
    out
}

/// Each mapping of the schema has the keys the parser knows there: `Z` is a key neither has.
#[test]
fn the_schema_has_the_parser_s_keys() {
    const Z: &str = "zzzzzzzzzzzz";
    let probes = [
        ("", format!("{Z}: 1\n{}", job(""))),
        ("/properties/defaults", format!("defaults: {{ {Z}: 1 }}\n{}", job(""))),
        ("/properties/defaults/properties/run", format!("defaults: {{ run: {{ {Z}: 1 }} }}\n{}", job(""))),
        ("/definitions/image/anyOf/1", job("").replace("image: x", &format!("image: {{ name: x, {Z}: 1 }}"))),
        ("/definitions/concurrency/anyOf/1", job(&format!("concurrency: {{ group: g, {Z}: 1 }}"))),
        ("/definitions/events", on(&format!("push: , {Z}: "))),
        ("/definitions/ref-filter", on(&format!("push: {{ {Z}: 1 }}"))),
        ("/definitions/tag-filter", on(&format!("tag: {{ {Z}: 1 }}"))),
        ("/definitions/merge-request-filter", on(&format!("merge_request: {{ {Z}: 1 }}"))),
        ("/definitions/cron", on(&format!("schedule: [{{ cron: 0 3 * * *, {Z}: 1 }}]"))),
        ("/definitions/manual", on(&format!("manual: {{ {Z}: 1 }}"))),
        ("/definitions/input", on(&format!("manual: {{ inputs: {{ i: {{ {Z}: 1 }} }} }}"))),
        ("/definitions/workflow-filter", on(&format!("workflow: {{ workflows: [CI], {Z}: 1 }}"))),
        ("/definitions/job", job(&format!("{Z}: 1"))),
        ("/definitions/need/anyOf/1", job(&format!("needs: [{{ job: b, {Z}: 1 }}]"))),
        ("/definitions/allow-failure/anyOf/1", job(&format!("allow-failure: {{ exit-codes: 1, {Z}: 1 }}"))),
        ("/definitions/retry/anyOf/1", job(&format!("retry: {{ max: 1, {Z}: 1 }}"))),
        ("/definitions/service/anyOf/1", job(&format!("services: {{ db: {{ image: x, {Z}: 1 }} }}"))),
        ("/definitions/health", job(&format!("services: {{ db: {{ image: x, health: {{ cmd: x, {Z}: 1 }} }} }}"))),
        ("/definitions/checkout/anyOf/1", job(&format!("checkout: {{ {Z}: 1 }}"))),
        ("/definitions/step", job(&format!("after: [{{ run: x, {Z}: 1 }}]"))),
        ("/definitions/artifacts", job(&format!("artifacts: {{ paths: x, {Z}: 1 }}"))),
        ("/definitions/artifacts/properties/reports", job(&format!("artifacts: {{ paths: x, reports: {{ {Z}: 1 }} }}"))),
        ("/definitions/cache", job(&format!("cache: {{ paths: x, {Z}: 1 }}"))),
        ("/definitions/cache/properties/key/anyOf/1", job(&format!("cache: {{ paths: x, key: {{ files: x, {Z}: 1 }} }}"))),
        ("/definitions/environment/anyOf/1", job(&format!("environment: {{ name: x, {Z}: 1 }}"))),
        ("/definitions/release", job(&format!("release: {{ tag-name: x, {Z}: 1 }}"))),
        ("/definitions/release/properties/assets", job(&format!("release: {{ tag-name: x, assets: {{ {Z}: 1 }} }}"))),
        (
            "/definitions/release/properties/assets/properties/links/items",
            job(&format!("release: {{ tag-name: x, assets: {{ links: [{{ name: x, url: x, {Z}: 1 }}] }} }}")),
        ),
        ("/definitions/job/properties/id-tokens/additionalProperties", job(&format!("id-tokens: {{ T: {{ aud: x, {Z}: 1 }} }}"))),
        ("/definitions/job/properties/secrets/additionalProperties", job(&format!("secrets: {{ S: {{ path: x, field: x, {Z}: 1 }} }}"))),
        ("/definitions/job/properties/pages/anyOf/1", job(&format!("pages: {{ {Z}: 1 }}"))),
    ];
    for (at, src) in &probes {
        let said = errors(src);
        let line = said.lines().find(|l| l.contains(&format!("`{Z}`"))).unwrap_or_else(|| panic!("{at}: {said}\n{src}"));
        let known = line.split_once("known here: ").or_else(|| line.split_once("events are ")).unwrap_or_else(|| panic!("{at}: {line}")).1;
        let schema = &SCHEMA.pointer(at).unwrap_or_else(|| panic!("no {at}"))["properties"];
        let (known, has): (BTreeSet<&str>, BTreeSet<&str>) =
            (known.split(", ").collect(), schema.as_object().unwrap().keys().map(String::as_str).collect());
        assert_eq!(has, known, "{at}");
        assert!(!refused(src).is_empty(), "{at}: the schema takes an unknown key");
    }
    let closed = places(|v| v.get("additionalProperties") == Some(&Value::Bool(false)));
    assert_eq!(probes.iter().map(|(at, _)| at.to_string()).collect::<BTreeSet<_>>(), closed, "a mapping of the schema has no probe here");
}

/// The parser takes each value the schema lists (`@` in the probe), and neither takes another.
#[test]
fn the_schema_has_the_parser_s_values() {
    let artifacts = job("artifacts: { paths: x, when: @ }");
    let probes = [
        ("/properties/on/anyOf/0", on("").replace("{  }", "@")),
        ("/properties/on/anyOf/1/items", on("").replace("{  }", "[@]")),
        ("/definitions/shell/anyOf/0", job("after: [{ run: x, shell: @ }]")),
        ("/definitions/image/anyOf/1/properties/pull-policy", job("services: { db: { image: { name: x, pull-policy: @ } } }")),
        ("/definitions/merge-request-filter/properties/types/anyOf/0", on("merge_request: { types: @ }")),
        ("/definitions/merge-request-filter/properties/types/anyOf/1/items", on("merge_request: { types: [@] }")),
        ("/definitions/input/properties/type", on("manual: { inputs: { i: { type: @, OPTIONS } } }")),
        ("/definitions/workflow-filter/properties/conclusions/anyOf/0", on("workflow: { workflows: CI, conclusions: @ }")),
        ("/definitions/workflow-filter/properties/conclusions/anyOf/1/items", on("workflow: { workflows: CI, conclusions: [@] }")),
        ("/definitions/retry/anyOf/1/properties/when/anyOf/0", job("retry: { max: 1, when: @ }")),
        ("/definitions/retry/anyOf/1/properties/when/anyOf/1/items", job("retry: { max: 1, when: [@] }")),
        ("/definitions/checkout/anyOf/1/properties/submodules", job("checkout: { submodules: @ }")),
        ("/definitions/artifacts/properties/when", artifacts),
        ("/definitions/cache/properties/policy", job("cache: { paths: x, policy: @ }")),
        ("/definitions/cache/properties/when", job("cache: { paths: x, when: @ }")),
        ("/definitions/environment/anyOf/1/properties/action", job("environment: { name: x, action: @ }")),
        ("/definitions/environment/anyOf/1/properties/deployment-tier", job("environment: { name: x, deployment-tier: @ }")),
        ("/definitions/job/properties/when", job("when: @, DELAY")),
    ];
    for (at, probe) in &probes {
        let with = |value: &str| {
            let options = if value == "choice" { "options: [x]" } else { "" };
            let delay = if value == "delayed" { "start-in: 1m" } else { "" };
            probe.replace('@', value).replace("OPTIONS", options).replace("DELAY", delay)
        };
        for value in SCHEMA.pointer(at).unwrap_or_else(|| panic!("no {at}"))["enum"].as_array().unwrap() {
            let src = with(&value.as_str().map_or_else(|| value.to_string(), str::to_owned));
            // two events need more than their name
            if !src.starts_with("on: schedule")
                && !src.starts_with("on: workflow")
                && !src.contains("[schedule]")
                && !src.contains("[workflow]")
            {
                assert_eq!(errors(&src), "", "{at}: {value}");
            }
            assert_eq!(refused(&src), Vec::<String>::new(), "{at}: {value}");
        }
        let src = with("zzzzzzzzzzzz");
        assert!(!errors(&src).is_empty() && !refused(&src).is_empty(), "{at}: another value is taken");
    }
    let platforms = "/definitions/image/anyOf/1/properties/platform/anyOf/0";
    assert_eq!(SCHEMA.pointer(platforms).unwrap()["enum"], serde_json::json!(forgust_workflows::model::PLATFORMS));
    assert_eq!(
        SCHEMA.pointer("/definitions/retry/anyOf/1/properties/when/anyOf/0").unwrap()["enum"],
        serde_json::json!(forgust_workflows::model::RETRY_REASONS)
    );
    let mut covered: BTreeSet<String> = probes.iter().map(|(at, _)| at.to_string()).collect();
    covered.insert(platforms.into());
    assert_eq!(covered, places(|v| v.get("enum").is_some_and(Value::is_array)), "a list of values of the schema has no probe here");
}

/// The schema takes the reference's examples.
#[test]
fn the_schema_takes_the_reference() {
    let readme = include_str!("../README.md");
    let examples = readme.split("```yaml\n").skip(1).map(|r| r.split("```").next().unwrap());
    let whole: Vec<&str> = examples.filter(|y| parse(y, "ci.yml").is_ok()).collect();
    assert!(!whole.is_empty());
    for y in whole {
        assert_eq!(refused(y), Vec::<String>::new(), "{y}");
    }
}
