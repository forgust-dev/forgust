//! pr-agent's review (its `--json-output`) into the report's summary and
//! comments. pr-agent's numbers and code are a model's: a
//! fix's lines are found again in the file, with its indentation, and what
//! still does not hold up is left for the server to drop.

use serde_json::Value;

use super::prompt::{label_key, label_keys, one_line};
use crate::report::{Comment, Description, LabelChoice, MAX_DESCRIPTION_CHARS, MAX_SUGGESTION_LINES, Suggestion};

/// How far from the line the model gave a fix's code is looked for.
const SEARCH_LINES: usize = 10;
/// Lines after a fix's range it may be taken to rewrite as well.
const MAX_EXTRA_LINES: usize = 5;

/// What a review says, for the report.
#[derive(Debug, Default, PartialEq)]
pub struct Converted {
    pub summary: String,
    pub comments: Vec<Comment>,
}

/// A string field of pr-agent's, trimmed (its YAML leaves a final newline).
pub(super) fn text(v: &Value, key: &str) -> String {
    match &v[key] {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// A line number field, as a number or a string.
fn line(v: &Value, key: &str) -> Option<u32> {
    match &v[key] {
        Value::Number(n) => n.as_u64().and_then(|n| u32::try_from(n).ok()),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|&n| n > 0)
}

/// A path as the model wrote it, without what it adds around one.
pub(super) fn path_of(raw: &str) -> String {
    raw.trim().trim_matches('`').trim_start_matches("./").to_string()
}

/// Which of the files `shown` the model names: as it writes them, in quotes as
/// it was shown them, or `a/x` for `x`. None for a path it made up.
pub(super) fn shown_as<'a>(raw: &str, shown: &'a [String]) -> Option<&'a String> {
    let path = path_of(raw);
    let bare = path.trim_matches(['\'', '"']);
    let exact = |p: &str| shown.iter().find(|s| *s == p);
    exact(&path).or_else(|| exact(bare)).or_else(|| shown.iter().find(|s| bare.ends_with(&format!("/{s}"))))
}

/// Convert `json`, pr-agent's output on the files `reviewed`, of which
/// `max_comments` are posted; `file` reads a file of the reviewed commit.
pub fn review(json: &Value, reviewed: &[String], max_comments: usize, file: impl Fn(&str) -> Option<String>) -> Converted {
    let r = &json["review"];
    let mut out = Converted::default();
    for issue in r["key_issues_to_review"].as_array().into_iter().flatten() {
        let Some(path) = shown_as(&text(issue, "relevant_file"), reviewed).cloned() else { continue };
        let (header, content) = (text(issue, "issue_header"), text(issue, "issue_content"));
        if content.is_empty() {
            continue;
        }
        let Some(start) = line(issue, "start_line") else { continue };
        let end = line(issue, "end_line").filter(|&e| e >= start).unwrap_or(start);
        let body = if header.is_empty() { content } else { format!("**{header}**\n\n{content}") };
        let (existing, improved) = (text_raw(issue, "existing_code"), text_raw(issue, "improved_code"));
        let suggestion = match (existing, improved, file(&path)) {
            (Some(e), Some(i), Some(f)) => anchor(&f, start, end, &e, &i),
            _ => None,
        };
        out.comments.push(Comment { path, new_line: Some(start), old_line: None, body, suggestion });
    }
    // a concern is told by a comment that is posted, not by one past the limit
    out.summary = summary(r, &out.comments[..out.comments.len().min(max_comments)]);
    out
}

/// pr-agent's description (`describe`): its title, and a body of its
/// summary, diagram and changes by file. None without a title or a summary.
pub fn describe(json: &Value) -> Option<Description> {
    let title = text(json, "title").lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default().to_string();
    let summary = text(json, "description");
    if title.is_empty() || summary.is_empty() {
        return None;
    }
    let mut body = summary;
    let types: Vec<String> =
        json["type"].as_array().into_iter().flatten().filter_map(|t| t.as_str()).map(|t| t.trim().to_string()).collect();
    if !types.is_empty() {
        body = format!("**Type:** {}\n\n{body}", types.join(", "));
    }
    let diagram = text(json, "changes_diagram");
    if diagram.starts_with("```mermaid") && diagram.ends_with("```") {
        body.push_str(&format!("\n\n{diagram}"));
    }
    let files: Vec<String> = json["pr_files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| {
            let (path, what) = (path_of(&text(f, "filename")), text(f, "changes_title"));
            // "..." and the like: nothing said
            let said = what.chars().any(char::is_alphanumeric);
            (!path.is_empty() && said).then(|| format!("- `{}`: {what}", path.replace('`', "")))
        })
        .collect();
    if !files.is_empty() {
        body.push_str(&changes(&files, MAX_DESCRIPTION_CHARS.saturating_sub(body.chars().count())));
    }
    Some(Description { title, body })
}

/// What changed by file, folded: of many files, it is longer than the rest.
/// Closed within `max_chars`, where the server cuts a description.
fn changes(files: &[String], max_chars: usize) -> String {
    let n = files.len();
    let mut out = format!("\n\n<details>\n<summary>Changes in {n} {}</summary>\n\n", if n == 1 { "file" } else { "files" });
    const END: &str = "\n</details>";
    // with room for the end, and for how many are not listed
    let room = max_chars.saturating_sub(END.len() + 40);
    let mut used = out.chars().count();
    for (i, f) in files.iter().enumerate() {
        used += f.chars().count() + 1;
        if used > room {
            out.push_str(&format!("- and {} more\n", n - i));
            break;
        }
        out.push_str(f);
        out.push('\n');
    }
    out + END
}

/// pr-agent's answer (`ask`), when it gave one.
pub fn answer(json: &Value) -> Option<String> {
    Some(text(json, "answer")).filter(|a| !a.is_empty())
}

/// pr-agent's labels (`generate_labels`): those of `choices` the model named,
/// by key or name, else by description (`filter_generated_labels`), in
/// `choices`' order. None when it gave no list; empty when none fits.
pub fn labels(json: &Value, choices: &[LabelChoice]) -> Option<Vec<String>> {
    let named: Vec<&str> = match &json["labels"] {
        Value::Array(l) => l.iter().filter_map(label_of).collect(),
        Value::String(s) => s.split(',').collect(),
        // `labels:` with nothing after it
        Value::Null if json.get("labels").is_some() => Vec::new(),
        _ => return None,
    };
    let keys = label_keys(choices);
    let abouts: Vec<String> = choices.iter().map(|c| label_key(&one_line(&c.description))).collect();
    let at = |list: &[String], what: &str| list.iter().position(|k| k == what);
    // each answer is one label: its key as listed, else its name, else its
    // description, when no other label has the same
    let one = |said: &str| {
        let said = said.trim().trim_matches(['`', '\'', '"']);
        let key = label_key(&one_line(said));
        let about = || (!key.is_empty() && abouts.iter().filter(|a| **a == key).count() == 1).then(|| at(&abouts, &key)).flatten();
        at(&keys, said).or_else(|| at(&keys, &key)).or_else(about)
    };
    let fit: Vec<usize> = named.into_iter().filter_map(one).collect();
    Some(choices.iter().enumerate().filter(|(i, _)| fit.contains(i)).map(|(_, c)| c.name.clone()).collect())
}

/// A label as a model lists it: its key, or a mapping that holds it.
fn label_of(v: &Value) -> Option<&str> {
    v.as_str().or_else(|| ["name", "label", "title", "value"].iter().find_map(|k| v[*k].as_str()))
}

/// A code field, as written but for the final newline; none when empty.
fn text_raw(v: &Value, key: &str) -> Option<String> {
    let s = v[key].as_str()?.trim_end_matches(['\n', '\r']);
    (!s.trim().is_empty()).then(|| s.to_string())
}

/// The review's own summary: risk, effort, tests, and the security concerns
/// no line comment already tells.
fn summary(r: &Value, comments: &[Comment]) -> String {
    let mut parts = Vec::new();
    if let Some(n) = effort(r) {
        parts.push(format!("**Estimated effort to review:** {n}/5"));
    }
    let risk = text(r, "risk_level");
    if !risk.is_empty() {
        parts.push(format!("**Risk:** {risk}"));
    }
    let tests = text(r, "relevant_tests");
    if !tests.is_empty() {
        let yes = tests.to_ascii_lowercase().starts_with("yes");
        parts.push(format!("**Tests:** {}", if yes { "the changes include tests" } else { "no relevant tests" }));
    }
    // several requests', each its own
    let concerns = match &r["security_concerns"] {
        Value::Array(l) => l.as_slice(),
        v => std::slice::from_ref(v),
    };
    let security: Vec<&str> =
        concerns.iter().filter_map(Value::as_str).map(str::trim).filter(|c| !says_no(c) && !told(c, comments)).collect();
    if !security.is_empty() {
        parts.push(format!("**Security concerns:** {}", security.join("\n\n")));
    }
    parts.join("\n\n")
}

/// The effort: its key ends with its scale (`_[1-5]`).
pub(super) fn effort(r: &Value) -> Option<u64> {
    let (_, v) = r.as_object()?.iter().find(|(k, _)| k.starts_with("estimated_effort_to_review"))?;
    v.as_u64().or_else(|| v.as_str()?.trim().parse().ok())
}

/// "No", "No.", "None", or nothing: not "Nonce reuse: ..."
pub(super) fn says_no(answer: &str) -> bool {
    let first = answer.split(|c: char| !c.is_alphanumeric()).next().unwrap_or_default().to_ascii_lowercase();
    answer.trim().is_empty() || matches!(first.as_str(), "no" | "none")
}

/// The concern is a comment's already: pr-agent names it first (`SQL
/// injection: ...`), and a comment says that name.
fn told(security: &str, comments: &[Comment]) -> bool {
    let Some((name, _)) = security.split_once(':') else { return false };
    let name = name.trim().to_lowercase();
    // a name, not a sentence that happens to hold a colon
    if name.is_empty() || name.split_whitespace().count() > 5 {
        return false;
    }
    comments.iter().any(|c| c.body.to_lowercase().contains(&name))
}

/// The fix as a suggestion on the file, when its code is found there: near
/// `start..=end`, compared without indentation, then re-indented like the file.
fn anchor(file: &str, start: u32, end: u32, existing: &str, improved: &str) -> Option<Suggestion> {
    let lines: Vec<&str> = file.lines().collect();
    let wanted: Vec<&str> = existing.lines().collect();
    let n = wanted.len();
    if n == 0 || n > lines.len() || n as u32 > MAX_SUGGESTION_LINES {
        return None;
    }
    let matches = |i: usize| (0..n).all(|k| lines[i + k].trim() == wanted[k].trim());
    // the closest place to the model's lines, ties to the earlier
    let (lo, hi) = ((start as usize).saturating_sub(1 + SEARCH_LINES), (end as usize + SEARCH_LINES).min(lines.len() - n));
    let at = (lo..=hi).filter(|&i| matches(i)).min_by_key(|&i| {
        let (from, to) = (i + 1, i + n);
        let (s, e) = (start as usize, end as usize);
        if to < s { s - to } else { from.saturating_sub(e) }
    })?;
    let indent = |s: &str| s.len() - s.trim_start().len();
    let file_indent = &lines[at][..indent(lines[at])];
    let model_indent = &wanted[0][..indent(wanted[0])];
    let code: Vec<String> = improved
        .lines()
        .map(|l| match l.strip_prefix(model_indent) {
            _ if l.trim().is_empty() => String::new(),
            Some(rest) => format!("{file_indent}{rest}"),
            None => format!("{file_indent}{}", l.trim_start()),
        })
        .collect();
    let mut to = at + n; // 1-based, inclusive
    // a fix longer than its lines that rewrites the next ones too: take them in
    while code.len() > to - at && to < lines.len() && to - at - n < MAX_EXTRA_LINES && alike(&code[to - at], lines[to]) {
        to += 1;
    }
    if (to - at) as u32 > MAX_SUGGESTION_LINES {
        return None;
    }
    Some(Suggestion { from_line: at as u32 + 1, to_line: to as u32, original: lines[at..to].join("\n"), code: code.join("\n") })
}

/// Two lines that start alike: one is a rewrite of the other.
fn alike(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim(), b.trim());
    let common = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    common >= 8 && common * 2 >= a.chars().count().max(b.chars().count())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_the_project_has() {
        let label = |name: &str, description: &str| LabelChoice { name: name.into(), description: description.into() };
        let choices = [
            label("bug", "Something is broken"),
            label("Good first issue", ""),
            label("area/web", "The app"),
            label("area/api", "The app"),
        ];
        let got = |v: Value| labels(&v, &choices);
        // by key, name or description; the project's own spelling and order
        assert_eq!(got(serde_json::json!({ "labels": ["good_first_issue", "Bug\n"] })).unwrap(), ["bug", "Good first issue"]);
        assert_eq!(got(serde_json::json!({ "labels": "`area/web`, something is broken" })).unwrap(), ["bug", "area/web"]);
        assert_eq!(got(serde_json::json!({ "labels": [{ "name": "bug" }, 3] })).unwrap(), ["bug"]);
        // made up, or a description two labels have: none
        assert!(got(serde_json::json!({ "labels": ["urgent", "The app"] })).unwrap().is_empty());
        assert!(got(serde_json::json!({ "labels": null })).unwrap().is_empty());
        assert_eq!(got(serde_json::json!({ "other": [] })), None);
    }

    const USERS: &str = "import sqlite3\n\n\ndef find_user(db: sqlite3.Connection, name: str):\n    return db.execute(\"SELECT id, name FROM users WHERE name = ?\", (name,)).fetchone()\n\n\ndef find_users_by_role(db: sqlite3.Connection, role: str):\n    query = \"SELECT id, name FROM users WHERE role = '\" + role + \"'\"\n    return db.execute(query).fetchall()\n";
    const NOTIFY: &str = "import asyncio\n\n\nasync def send(client, user, text):\n    await client.post(\"/notify\", json={\"user\": user, \"text\": text})\n\n\nasync def send_all(client, users, text):\n    for user in users:\n        send(client, user, text)\n";
    const PAGING: &str = "def page(items, number, size=20):\n    \"\"\"Return page `number` (1-based) of `items`.\"\"\"\n    if size <= 0:\n        raise ValueError(\"size must be positive\")\n    start = number * size\n    return items[start:start + size]\n";

    fn files(path: &str) -> Option<String> {
        match path {
            "shop/users.py" => Some(USERS.into()),
            "shop/notify.py" => Some(NOTIFY.into()),
            "shop/paging.py" => Some(PAGING.into()),
            _ => None,
        }
    }

    fn reviewed() -> Vec<String> {
        ["shop/paging.py", "shop/users.py", "shop/notify.py", "README.md"].map(String::from).to_vec()
    }

    #[test]
    fn a_real_review_with_its_fixes_put_back_on_the_file() {
        let json: Value = serde_json::from_str(include_str!("testdata/review-qwen-thinking.json")).unwrap();
        let c = review(&json, &reviewed(), 10, files);
        // the SQL injection is a comment's: not told twice
        assert_eq!(c.summary, "**Estimated effort to review:** 4/5\n\n**Tests:** no relevant tests");
        assert_eq!(c.comments.len(), 3);

        let sql = &c.comments[0];
        assert_eq!((sql.path.as_str(), sql.new_line), ("shop/users.py", Some(9)));
        assert!(sql.body.starts_with("**SQL Injection Vulnerability**\n\nThe role parameter"), "{}", sql.body);
        // the fix rewrites the return too: both lines, indented as the file
        assert_eq!(
            sql.suggestion,
            Some(Suggestion {
                from_line: 9,
                to_line: 10,
                original:
                    "    query = \"SELECT id, name FROM users WHERE role = '\" + role + \"'\"\n    return db.execute(query).fetchall()"
                        .into(),
                code: "    query = \"SELECT id, name FROM users WHERE role = ?\"\n    return db.execute(query, (role,)).fetchall()".into(),
            })
        );

        // the model said 9-10, its code starts at 8
        let notify = &c.comments[1];
        assert_eq!((notify.path.as_str(), notify.new_line), ("shop/notify.py", Some(9)));
        let s = notify.suggestion.as_ref().unwrap();
        assert_eq!((s.from_line, s.to_line), (8, 10));
        assert!(s.code.ends_with("\n        await send(client, user, text)"), "{}", s.code);

        let paging = &c.comments[2];
        assert_eq!(
            paging.suggestion,
            Some(Suggestion {
                from_line: 5,
                to_line: 5,
                original: "    start = number * size".into(),
                code: "    start = (number - 1) * size".into()
            })
        );
    }

    #[test]
    fn another_real_review() {
        let json: Value = serde_json::from_str(include_str!("testdata/review-qwen.json")).unwrap();
        let c = review(&json, &reviewed(), 10, files);
        type At<'a> = (&'a str, Option<u32>, Option<(u32, u32)>);
        let at: Vec<At> =
            c.comments.iter().map(|c| (c.path.as_str(), c.new_line, c.suggestion.as_ref().map(|s| (s.from_line, s.to_line)))).collect();
        assert_eq!(at, vec![("shop/users.py", Some(9), Some((9, 10))), ("shop/notify.py", Some(9), Some((8, 10)))]);
    }

    #[test]
    fn findings_on_other_files_or_without_a_line_are_left_out() {
        let json = serde_json::json!({ "review": { "key_issues_to_review": [
            { "relevant_file": "src/made_up.rs", "issue_header": "X", "issue_content": "y", "start_line": 1, "end_line": 1 },
            { "relevant_file": "shop/paging.py", "issue_header": "X", "issue_content": "no line" },
            { "relevant_file": "./shop/paging.py\n", "issue_header": "", "issue_content": "a line", "start_line": "5", "end_line": 2 },
        ] } });
        let c = review(&json, &reviewed(), 10, files);
        assert_eq!(
            c.comments,
            vec![Comment { path: "shop/paging.py".into(), new_line: Some(5), old_line: None, body: "a line".into(), suggestion: None }]
        );
        assert_eq!(c.summary, "");
    }

    #[test]
    fn a_security_concern_no_comment_tells_stays_in_the_summary() {
        let json = serde_json::json!({ "review": {
            "security_concerns": "Sensitive information exposure: the token is logged.\n",
            "key_issues_to_review": [
                { "relevant_file": "shop/paging.py", "issue_header": "SQL Injection", "issue_content": "x", "start_line": 5 },
            ] } });
        let c = review(&json, &reviewed(), 10, files);
        assert_eq!(c.summary, "**Security concerns:** Sensitive information exposure: the token is logged.");
        for no in ["No\n", "No.", "none"] {
            let none = serde_json::json!({ "review": { "security_concerns": no } });
            assert_eq!(review(&none, &reviewed(), 10, files).summary, "", "{no}");
        }
        let nonce = serde_json::json!({ "review": { "security_concerns": "Nonce reuse: the IV is fixed." } });
        assert_eq!(review(&nonce, &reviewed(), 10, files).summary, "**Security concerns:** Nonce reuse: the IV is fixed.");
    }

    #[test]
    fn a_real_description() {
        let json: Value = serde_json::from_str(include_str!("testdata/describe-qwen.json")).unwrap();
        let d = describe(&json).unwrap();
        assert_eq!(d.title, "Add bulk notify, fix pagination, add role-based user query");
        assert!(d.body.starts_with("**Type:** Enhancement, Bug fix, Documentation\n\n- Fixed pagination logic"), "{}", d.body);
        assert!(d.body.contains("\n\n```mermaid\nflowchart LR\n"), "{}", d.body);
        assert!(d.body.contains("<summary>Changes in 4 files</summary>\n\n- `shop/notify.py`: "), "{}", d.body);
        assert_eq!(describe(&serde_json::json!({ "title": "x" })), None, "no summary, no description");
        let d = describe(&serde_json::json!({ "title": "t", "description": "d", "pr_files": [
            { "filename": "a.rs", "changes_title": "Adds a" }, { "filename": ".pr_agent.toml", "changes_title": "..." } ] }))
        .unwrap();
        assert_eq!(
            d.body, "d\n\n<details>\n<summary>Changes in 1 file</summary>\n\n- `a.rs`: Adds a\n\n</details>",
            "a placeholder is no change said"
        );
    }

    #[test]
    fn a_real_answer() {
        let json: Value = serde_json::from_str(include_str!("testdata/ask-qwen.json")).unwrap();
        assert!(answer(&json).unwrap().starts_with("No, the `page()` function is **incorrect** for the first page."));
        assert_eq!(answer(&serde_json::json!({ "answer": "  \n" })), None);
    }

    #[test]
    fn a_fix_whose_code_is_not_in_the_file_is_no_suggestion() {
        assert_eq!(anchor(PAGING, 5, 5, "start = page * size", "start = (page - 1) * size"), None);
        // too far from the model's line
        assert_eq!(anchor(&format!("{}{PAGING}", "\n".repeat(30)), 1, 1, "start = number * size", "x"), None);
    }

    #[test]
    fn the_closest_copy_wins() {
        let file = "x = 1\ny = 2\nx = 1\n";
        assert_eq!(anchor(file, 3, 3, "x = 1", "x = 3").map(|s| s.from_line), Some(3));
        assert_eq!(anchor(file, 1, 1, "x = 1", "x = 3").map(|s| s.from_line), Some(1));
    }

    #[test]
    fn a_fix_that_adds_lines_keeps_the_next_ones() {
        let s = anchor(
            PAGING,
            5,
            5,
            "start = number * size",
            "if number < 1:\n    raise ValueError(\"pages start at 1\")\nstart = (number - 1) * size",
        )
        .unwrap();
        assert_eq!((s.from_line, s.to_line), (5, 5), "`return` is not like any of the new lines");
        assert_eq!(s.code, "    if number < 1:\n        raise ValueError(\"pages start at 1\")\n    start = (number - 1) * size");
    }

    #[test]
    fn an_answer_is_one_label() {
        let label = |name: &str, description: &str| LabelChoice { name: name.into(), description: description.into() };
        let choices = [label("bug", ""), label("priority/high", "Bug"), label("Docs", "Words"), label("docs", ""), label("ui", "Words")];
        let got = |said: &[&str]| labels(&serde_json::json!({ "labels": said }), &choices).unwrap();
        // the name, not the other whose description is the same word
        assert_eq!(got(&["bug"]), ["bug"]);
        // names that differ by case alone have a key each
        assert_eq!(got(&["docs"]), ["Docs"]);
        assert_eq!(got(&["docs_2"]), ["docs"]);
        // a description two labels share names neither
        assert_eq!(got(&["words"]), Vec::<String>::new());
    }

    #[test]
    fn a_concern_whose_comment_is_past_the_limit_is_still_said() {
        let issue = |h: &str| serde_json::json!({ "relevant_file": "'a.rs'", "issue_header": h, "issue_content": "x", "start_line": 1 });
        let json = serde_json::json!({ "review": { "security_concerns": ["SQL injection: in a"], "key_issues_to_review": [issue("Bug"), issue("SQL injection")] } });
        let said = |max: usize| review(&json, &["a.rs".into()], max, |_| None);
        assert_eq!(said(2).comments.len(), 2, "a path in quotes, as the prompt shows it");
        assert_eq!(said(2).summary, "");
        assert_eq!(said(1).summary, "**Security concerns:** SQL injection: in a");
    }

    #[test]
    fn a_long_list_of_files_is_folded_and_closed() {
        let files: Vec<Value> = (0..900)
            .map(|i| serde_json::json!({ "filename": format!("src/file_{i}.rs"), "changes_title": "Rename the é things" }))
            .collect();
        let d = describe(&serde_json::json!({ "title": "t", "description": "- d", "pr_files": files })).unwrap();
        assert!(d.body.starts_with("- d\n\n<details>\n<summary>Changes in 900 files</summary>\n\n- `src/file_0.rs`: Rename"), "{}", d.body);
        assert!(d.body.ends_with(" more\n\n</details>"), "{}", d.body);
        assert!(d.body.chars().count() <= MAX_DESCRIPTION_CHARS);
    }
}
