//! Reading the model's answer, which pr-agent's prompts ask for in YAML. A
//! model often breaks it (a code line not indented, a key without `|`, prose
//! around a fence): the repairs pr-agent tries (`load_yaml` and
//! `try_fix_yaml` in its `algo/utils.py`) are tried here too, in its order.

use saphyr::{Scalar, Yaml};
use serde_json::{Map, Value};

/// Keys whose value is often code or prose a model writes without `|`.
const BLOCK_KEYS: &[&str] = &[
    "relevant line:",
    "suggestion content:",
    "relevant file:",
    "existing code:",
    "improved code:",
    "label:",
    "why:",
    "suggestion_summary:",
];

/// What a command's answer is: its keys that often break, and its first and
/// one of its inner keys, to cut the YAML out of prose.
#[derive(Debug, Clone, Copy)]
pub struct Shape {
    pub keys: &'static [&'static str],
    pub first_key: &'static str,
    pub last_key: &'static str,
}

/// A review (pr-agent's `pr_reviewer.py`).
pub const REVIEW: Shape = Shape {
    keys: &[
        "ticket_compliance_check",
        "estimated_effort_to_review_[1-5]:",
        "risk_level:",
        "merge_recommendation:",
        "security_concerns:",
        "key_issues_to_review:",
        "relevant_file:",
        "relevant_line:",
        "suggestion:",
        "existing_code:",
        "improved_code:",
    ],
    first_key: "review",
    last_key: "security_concerns",
};

/// A description (pr-agent's `pr_description.py`).
pub const DESCRIBE: Shape = Shape {
    keys: &["filename:", "language:", "changes_summary:", "changes_title:", "description:", "title:"],
    first_key: "",
    last_key: "",
};

/// Labels (pr-agent's `pr_generate_labels.py`).
pub const LABELS: Shape = Shape { keys: &["labels:"], first_key: "labels", last_key: "labels" };

/// Deeper than this and an answer is not read: loading and converting recurse.
const MAX_DEPTH: usize = 32;

/// The answer as a mapping, repaired when it has to be; none when nothing
/// could be read.
pub fn load(answer: &str, shape: Shape) -> Option<Map<String, Value>> {
    let original = sanitize(answer);
    let text = unfence(&original);
    if let Some(m) = mapping(&text) {
        return Some(m);
    }
    // the YAML block in the middle of prose (after a code example)
    if let Some(m) = labelled_block(&text).and_then(|b| mapping(&b)) {
        return Some(m);
    }
    let text = text.replace(['\u{2028}', '\u{2029}'], " ");
    repair(&text, &original.replace(['\u{2028}', '\u{2029}'], " "), shape)
}

/// `try_fix_yaml`: each repair, until one reads.
fn repair(text: &str, original: &str, shape: Shape) -> Option<Map<String, Value>> {
    let lines: Vec<&str> = text.split('\n').collect();
    let keys: Vec<&str> = BLOCK_KEYS.iter().chain(shape.keys).copied().collect();

    // a key's value made a block: `key: x` -> `key: |\n        x`; unlike
    // pr-agent, never a key with nothing after it, whose list or mapping
    // follows (`key_issues_to_review:`)
    let fixed: Vec<String> = lines
        .iter()
        .map(|l| {
            let mut l = l.to_string();
            for k in &keys {
                let valued = l.find(k).is_some_and(|at| !l[at + k.len()..].trim().is_empty());
                if valued && !l.contains('|') {
                    l = l.replace(k, &format!("{k} |\n        "));
                }
            }
            l
        })
        .collect();
    if let Some(m) = mapping(&fixed.join("\n")) {
        return Some(m);
    }

    // a block whose code is indented less as it goes: `|` -> `|2`
    let pipes = text.replace("|\n", "|2\n");
    if let Some(m) = mapping(&pipes) {
        return Some(m);
    }
    // and a closing brace a model put at the key's indentation
    let braces = pipes
        .split('\n')
        .map(|l| {
            let indent = l.len() - l.trim_start().len();
            if indent == 2 && !l.contains("|2") && l.contains('}') { format!("    {}", l.trim_start()) } else { l.to_string() }
        })
        .collect::<Vec<_>>()
        .join("\n");
    if let Some(m) = mapping(&braces) {
        return Some(m);
    }

    // the first fenced block, here or before the fences were taken off
    if let Some(m) = fenced(&braces).or_else(|| fenced(original)).and_then(|b| mapping(&b)) {
        return Some(m);
    }
    // the last ```yaml block, to the answer's last fence
    if let Some(m) = last_yaml_block(original).and_then(|b| mapping(&b)) {
        return Some(m);
    }

    // in braces, like JSON
    let unbraced = text.trim().trim_start_matches('{').trim_end_matches('}');
    let unbraced = unbraced.trim_prefix('{');
    if let Some(m) = mapping(unbraced.trim_end_matches([':', '\n'])) {
        return Some(m);
    }

    // from the first key to the blank line after an inner one
    if !shape.first_key.is_empty() && !shape.last_key.is_empty() {
        let start = text.find(&format!("\n{}:", shape.first_key)).or_else(|| text.find(&format!("{}:", shape.first_key)));
        if let Some(start) = start {
            let last = text.rfind(&format!("{}:", shape.last_key)).unwrap_or(0);
            let end = text[last..].find("\n\n").map_or(text.len(), |i| last + i);
            if start < end {
                let mut cut = text[start..end].trim();
                for fence in ["\n```yaml", "\n```yml"] {
                    // by bytes: the answer's end may be inside a character
                    let tail = cut.len().checked_sub(fence.len()).map(|at| &cut.as_bytes()[at..]);
                    if tail.is_some_and(|t| t.eq_ignore_ascii_case(fence.as_bytes())) {
                        cut = &cut[..cut.len() - fence.len()];
                        break;
                    }
                }
                let cut = cut.trim_matches('`').trim();
                if let Some(m) = (!cut.is_empty()).then(|| mapping(cut)).flatten() {
                    return Some(m);
                }
            }
        }
    }

    // a code line kept as the diff showed it: `+x` -> ` x`
    let unplussed: Vec<String> =
        lines.iter().map(|l| l.strip_prefix('+').map_or_else(|| l.to_string(), |rest| format!(" {rest}"))).collect();
    if let Some(m) = mapping(&unplussed.join("\n")) {
        return Some(m);
    }
    // and a removed one (`-x`), told from a list's item (`- x`)
    let unminused: Vec<String> = unplussed
        .iter()
        .map(|l| {
            let Some(rest) = l.strip_prefix('-') else { return l.clone() };
            if let Some(second) = rest.strip_prefix(' ').and_then(|r| r.chars().next())
                && !matches!(second, ' ' | '\t' | '+' | '-')
            {
                return l.clone();
            }
            let mut cleaned = rest.trim_start_matches(['+', '-']).to_string();
            if !cleaned.is_empty() && !cleaned.starts_with([' ', '\t']) {
                cleaned.insert(0, ' ');
            }
            cleaned
        })
        .collect();
    if unminused != unplussed
        && let Some(m) = mapping(&unminused.join("\n"))
    {
        return Some(m);
    }

    if text.contains('\t')
        && let Some(m) = mapping(&text.replace('\t', "    "))
    {
        return Some(m);
    }

    // the lines after a code or prose key, indented into its block
    const SECTIONS: &[&str] =
        &["existing_code:", "improved_code:", "response:", "why:", "description:", "title:", "changes_diagram:", "pr_files:", "pr_ticket:"];
    let mut in_section = false;
    let indented: Vec<String> = lines
        .iter()
        .map(|l| {
            let s = l.trim_end();
            if SECTIONS.iter().any(|k| s.contains(k)) {
                in_section = true;
                l.to_string()
            } else if s.ends_with(": |") || s.ends_with(": |-") || s.ends_with(": |2") || keys.iter().any(|k| s.ends_with(k)) {
                in_section = false;
                l.to_string()
            } else if in_section {
                format!("    {l}")
            } else {
                l.to_string()
            }
        })
        .collect();
    if let Some(m) = mapping(&indented.join("\n").replace(" |\n", " |2\n")) {
        return Some(m);
    }

    // a `|` before the root's keys
    mapping(text.trim_start_matches(['|', '\n']))
}

/// The answer without the fence around it, or a `yaml` line before it.
fn unfence(answer: &str) -> String {
    let text = answer.trim_matches('\n');
    let first = text.split('\n').next().unwrap_or_default();
    let fence_len = first.chars().take_while(|&c| c == '`').count().max(first.chars().take_while(|&c| c == '~').count());
    let label = first.get(fence_len..).unwrap_or_default().trim_matches([' ', '\t', '\r']);
    let fence = (fence_len >= 3 && (label.is_empty() || is_yaml(label))).then(|| &first[..fence_len]);
    let body = match (fence, text.split_once('\n')) {
        (Some(_), Some((_, rest))) => rest,
        (Some(_), None) => "",
        (None, _) => match text.split_once('\n') {
            Some((l, rest)) if l.trim_end() == "yaml" => rest,
            _ if text.trim_end() == "yaml" => "",
            _ => text,
        },
    };
    let body = body.trim_end();
    // the closing fence, the same or longer
    let last = body.rsplit('\n').next().unwrap_or_default();
    let closes = match fence {
        Some(f) => last.trim_end().starts_with(f) && last.trim_end().chars().all(|c| f.starts_with(c)),
        None => last.len() >= 3 && last.chars().all(|c| c == '`') || last.len() >= 3 && last.chars().all(|c| c == '~'),
    };
    if closes { body[..body.len() - last.len()].to_string() } else { body.to_string() }
}

/// Characters YAML does not allow, taken out.
fn sanitize(s: &str) -> String {
    s.chars()
        .filter(|&c| !matches!(c, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{7f}' | '\u{fffe}' | '\u{ffff}'))
        .collect()
}

/// The fence that opens a block on `line` (```` ``` ````, `~~~`, with
/// `yaml`/`yml` or nothing after it), when it opens one.
fn opening_fence(line: &str, labelled: bool) -> Option<&str> {
    let c = line.chars().next().filter(|&c| c == '`' || c == '~')?;
    let n = line.chars().take_while(|&x| x == c).count();
    if !(3..=16).contains(&n) {
        return None;
    }
    let label = line[n..].trim_matches([' ', '\t', '\r']);
    (is_yaml(label) || (!labelled && label.is_empty())).then(|| &line[..n])
}

/// A fence's label for YAML.
fn is_yaml(label: &str) -> bool {
    label.eq_ignore_ascii_case("yaml") || label.eq_ignore_ascii_case("yml")
}

/// The first fenced block of `text`.
fn fenced(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    for (i, l) in lines.iter().enumerate() {
        let Some(fence) = opening_fence(l, false) else { continue };
        if let Some(end) = lines[i + 1..].iter().position(|x| x.trim_end().starts_with(fence)) {
            return Some(lines[i + 1..i + 1 + end].join("\n"));
        }
    }
    None
}

/// A ```` ```yaml ```` block anywhere in `text`.
fn labelled_block(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    let (start, fence) = lines.iter().enumerate().find_map(|(i, l)| Some((i, opening_fence(l, true)?)))?;
    let end = lines[start + 1..].iter().position(|x| x.trim_end() == fence)?;
    Some(lines[start + 1..start + 1 + end].join("\n"))
}

/// From the last ```` ```yaml ```` line to the answer's final fence.
fn last_yaml_block(original: &str) -> Option<String> {
    let trimmed = original.trim_end();
    if !trimmed.ends_with("```") {
        return None;
    }
    let mut at = 0;
    let mut start = None;
    for l in original.split_inclusive('\n') {
        let label = l.trim_end_matches(['\n', '\r']).strip_prefix("```").map(|r| r.trim_end_matches([' ', '\t']));
        if label.is_some_and(is_yaml) {
            start = Some(at + l.len());
        }
        at += l.len();
    }
    let start = start?;
    let end = trimmed.rfind("```")?;
    (end > start).then(|| original[start..end].trim_end().to_string())
}

/// `text` read as YAML, when it is a mapping with something in it.
fn mapping(text: &str) -> Option<Map<String, Value>> {
    match parse(text)? {
        Value::Object(m) if !m.is_empty() => Some(m),
        _ => None,
    }
}

/// The first document of `text`, none when it is not YAML or nests too deep.
/// A key given twice keeps its last value, as PyYAML does.
fn parse(text: &str) -> Option<Value> {
    use saphyr_parser::{Event, Parser};
    let mut depth = 0usize;
    for ev in Parser::new_from_str(text) {
        match ev.ok()?.0 {
            Event::SequenceStart(..) | Event::MappingStart(..) => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return None;
                }
            }
            Event::SequenceEnd | Event::MappingEnd => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    let mut parser = Parser::new_from_str(text);
    let mut loader = saphyr::YamlLoader::default();
    loader.allow_duplicate_keys(true);
    parser.load(&mut loader, true).ok()?;
    if loader.error().is_some() {
        return None;
    }
    loader.into_documents().first().map(json).filter(|v| !v.is_null())
}

fn scalar(s: &Scalar) -> Value {
    match s {
        Scalar::Null => Value::Null,
        Scalar::Boolean(b) => Value::Bool(*b),
        Scalar::Integer(i) => (*i).into(),
        Scalar::FloatingPoint(f) => serde_json::Number::from_f64(f.into_inner()).map_or(Value::Null, Value::Number),
        Scalar::String(s) => Value::String(s.to_string()),
    }
}

fn json(y: &Yaml) -> Value {
    match y {
        Yaml::Value(s) => scalar(s),
        Yaml::Representation(s, style, tag) => Scalar::parse_from_cow_and_metadata(s.clone(), *style, tag.as_ref())
            .map_or_else(|| Value::String(s.to_string()), |sc| scalar(&sc)),
        Yaml::Sequence(items) => Value::Array(items.iter().map(json).collect()),
        Yaml::Mapping(m) => Value::Object(
            m.iter()
                .map(|(k, v)| {
                    let key = match json(k) {
                        Value::String(s) => s,
                        Value::Null => String::new(),
                        other => other.to_string(),
                    };
                    (key, json(v))
                })
                .collect(),
        ),
        Yaml::Tagged(_, inner) => json(inner),
        Yaml::Alias(_) | Yaml::BadValue => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn review(answer: &str) -> Value {
        Value::Object(load(answer, REVIEW).unwrap_or_else(|| panic!("not read: {answer}")))
    }

    #[test]
    fn a_fenced_answer() {
        let v = review(
            "```yaml\nreview:\n  estimated_effort_to_review_[1-5]: 2\n  relevant_tests: |\n    No\n  key_issues_to_review:\n    - relevant_file: |\n        src/a.rs\n      issue_header: |\n        Possible Bug\n      issue_content: |\n        Panics on empty input.\n      start_line: 3\n      end_line: 4\n      existing_code: |\n        let x = v[0];\n      improved_code: |\n        let x = v.first()?;\n  security_concerns: |\n    No\n```\n",
        );
        let r = &v["review"];
        assert_eq!(r["estimated_effort_to_review_[1-5]"], 2);
        assert_eq!(r["relevant_tests"], "No\n");
        assert_eq!(r["security_concerns"], "No\n", "YAML 1.2: `No` is no boolean");
        let issue = &r["key_issues_to_review"][0];
        assert_eq!((issue["relevant_file"].as_str(), issue["start_line"].as_i64()), (Some("src/a.rs\n"), Some(3)));
        assert_eq!(issue["improved_code"], "let x = v.first()?;\n");
    }

    #[test]
    fn plain_or_after_a_yaml_line() {
        assert_eq!(review("review:\n  relevant_tests: Yes\n")["review"]["relevant_tests"], "Yes");
        assert_eq!(review("yaml\nreview:\n  relevant_tests: Yes")["review"]["relevant_tests"], "Yes");
        assert_eq!(review("~~~\nreview:\n  risk_level: low\n~~~")["review"]["risk_level"], "low");
    }

    #[test]
    fn prose_around_the_yaml() {
        let v = review(
            "Here is my review. For example:\n```python\nx = 1\n```\nThe review:\n```yaml\nreview:\n  key_issues_to_review: []\n  security_concerns: No\n```\nHope this helps!",
        );
        assert_eq!(v["review"]["key_issues_to_review"], json!([]));
    }

    #[test]
    fn a_repeated_key_keeps_the_last() {
        assert_eq!(review("review:\n  risk_level: low\n  risk_level: high\n")["review"]["risk_level"], "high");
    }

    #[test]
    fn code_without_a_block() {
        // `existing_code: x: y` is no YAML: the value is made a block
        let v =
            review("review:\n  key_issues_to_review:\n    - relevant_file: a.py\n      existing_code: d = {a: 1}\n      start_line: 1\n");
        assert_eq!(v["review"]["key_issues_to_review"][0]["existing_code"], "d = {a: 1}\n");
    }

    #[test]
    fn code_indented_less_than_its_block() {
        let v = review(
            "review:\n  key_issues_to_review:\n    - relevant_file: |\n        a.py\n      existing_code: |\n          if x:\n        y()\n      start_line: 1\n",
        );
        assert_eq!(v["review"]["key_issues_to_review"][0]["existing_code"], "  if x:\ny()\n");
    }

    #[test]
    fn tabs_and_diff_markers() {
        let v = review("review:\n\trisk_level: low\n");
        assert_eq!(v["review"]["risk_level"], "low");
        let v = review("review:\n  key_issues_to_review:\n    - existing_code: |\n+        x = 1\n      start_line: 1\n");
        assert_eq!(v["review"]["key_issues_to_review"][0]["existing_code"], "x = 1\n");
    }

    #[test]
    fn a_description_with_a_diagram() {
        let v = load(
            "```yaml\ntype:\n- Bug fix\ndescription: |\n  - Fixes paging\ntitle: |\n  Fix paging\nchanges_diagram: |\n  ```mermaid\n  flowchart LR\n    A[\"a\"] --> B[\"b\"]\n  ```\npr_files:\n- filename: |\n    shop/paging.py\n  changes_title: |\n    Start pages at 1\n  label: |\n    bug fix\n```",
            DESCRIBE,
        )
        .unwrap();
        assert_eq!(v["title"], "Fix paging\n");
        assert_eq!(v["changes_diagram"], "```mermaid\nflowchart LR\n  A[\"a\"] --> B[\"b\"]\n```\n");
        assert_eq!(v["pr_files"][0]["filename"], "shop/paging.py\n");
    }

    #[test]
    fn an_answer_in_another_script_is_never_cut_inside_a_character() {
        for answer in [
            "Voici la revue :\nreview:\n  security_concerns: élevé: été\n  x: [\n\nFin é",
            "レビュー\nreview:\n  security_concerns: 問題: あり\n  x: [\n\n終わり",
            "review:\n  security_concerns: é",
        ] {
            let _ = load(answer, REVIEW);
        }
        let v = load("Voici :\nreview:\n  risk_level: élevé\n  security_concerns: Non\n\nMerci é", REVIEW).unwrap();
        assert_eq!(v["review"]["risk_level"], "élevé");
    }

    #[test]
    fn nothing_readable() {
        assert_eq!(load("I could not review this.", REVIEW), None);
        assert_eq!(load("", REVIEW), None);
        assert_eq!(load("- a\n- b\n", REVIEW), None, "a list is no answer");
        let deep = format!("{}1{}", "[".repeat(100), "]".repeat(100));
        assert_eq!(load(&deep, REVIEW), None);
    }
}
