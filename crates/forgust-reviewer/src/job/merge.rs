//! The answers of several requests, each on a part of the changes, made one:
//! a review's as pr-agent merges them (`review_merge.py`), and a description's
//! files, from which the title and the summary are asked for.

// a model writes what is read here
#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::string_slice,
        clippy::unwrap_used
    )
)]

use std::collections::HashSet;
use std::fmt::Write;

use serde_json::{Map, Value, json};

use super::convert::{effort, says_no, shown_as, text};
use super::prompt::one_line;

/// One review of several: what any of them found, and the most cautious of
/// their judgements. The findings are taken in turn from each part: cut at
/// the limit, they are still of every part.
pub fn review(answers: &[Value]) -> Value {
    let reviews: Vec<&Value> = answers.iter().filter_map(|a| a.get("review")).collect();
    let all = |key: &str| -> Vec<&Value> { reviews.iter().filter_map(|r| r.get(key)).collect() };
    let mut out = Map::new();

    if let Some(most) = reviews.iter().filter_map(|r| effort(r)).max() {
        out.insert("estimated_effort_to_review".into(), json!(most));
    }
    let risk =
        |v: &&Value| ["low", "medium", "high"].into_iter().position(|r| v.as_str().is_some_and(|v| v.trim().eq_ignore_ascii_case(r)));
    if let Some(worst) = all("risk_level").into_iter().filter(|v| risk(v).is_some()).max_by_key(risk) {
        out.insert("risk_level".into(), worst.clone());
    }
    // a test in any part is one of the changes
    let tests = all("relevant_tests");
    if let Some(t) = tests.iter().find(|v| v.as_str().is_some_and(|t| !says_no(t))).or(tests.first()) {
        out.insert("relevant_tests".into(), (*t).clone());
    }
    let mut seen = HashSet::new();
    let concerns: Vec<&str> =
        all("security_concerns").into_iter().filter_map(Value::as_str).map(str::trim).filter(|c| !says_no(c) && seen.insert(*c)).collect();
    out.insert("security_concerns".into(), json!(concerns));

    let found: Vec<&[Value]> = all("key_issues_to_review").into_iter().filter_map(Value::as_array).map(Vec::as_slice).collect();
    let most = found.iter().map(|l| l.len()).max().unwrap_or_default();
    let mut seen = HashSet::new();
    let issues: Vec<&Value> = (0..most)
        .flat_map(|i| found.iter().filter_map(move |l| l.get(i)))
        .filter(|i| seen.insert(["relevant_file", "issue_header", "issue_content"].map(|k| text(i, k).to_lowercase())))
        .collect();
    out.insert("key_issues_to_review".into(), json!(issues));
    json!({ "review": out })
}

/// The files an answer describes, of those it was shown, by their own paths:
/// none when it describes none of them.
pub fn files(answer: &Value, shown: &[String]) -> Option<Vec<Value>> {
    let mut seen = HashSet::new();
    let mut said = Vec::new();
    for f in answer.get("pr_files")?.as_array()? {
        let Some(path) = shown_as(&text(f, "filename"), shown) else { continue };
        let title = one_line(&text(f, "changes_title"));
        if !title.is_empty() && seen.insert(path) {
            said.push(json!({ "filename": path, "changes_title": title, "changes_summary": text(f, "changes_summary") }));
        }
    }
    (!said.is_empty()).then_some(said)
}

/// What was said of the files, for the title and the summary to be written
/// from, in `max_chars`: without each one's details when they do not fit, and
/// then as many as do, the others counted.
pub fn walkthrough(files: &[Value], max_chars: usize) -> String {
    let list = |details: bool| -> Vec<String> {
        files
            .iter()
            .map(|f| {
                let mut s = format!("- filename: {}\n  changes_title: {}\n", text(f, "filename"), text(f, "changes_title"));
                let summary = text(f, "changes_summary");
                if details && !summary.is_empty() {
                    s.push_str("  changes_summary: |\n");
                    for l in summary.lines() {
                        let _ = writeln!(s, "    {l}");
                    }
                }
                s
            })
            .collect()
    };
    let full = list(true).concat();
    if full.len() <= max_chars {
        return full;
    }
    let mut out = String::new();
    let mut unsaid = files.len();
    for f in list(false) {
        if out.len().saturating_add(f.len()) > max_chars {
            break;
        }
        out.push_str(&f);
        unsaid = unsaid.saturating_sub(1);
    }
    if unsaid > 0 {
        eprintln!("the title and the summary are written without what was said of {unsaid} files: past the model's context");
        let _ = writeln!(out, "(and {unsaid} more files)");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue(path: &str, header: &str) -> Value {
        json!({ "relevant_file": path, "issue_header": header, "issue_content": "x", "start_line": 1 })
    }

    #[test]
    fn the_findings_of_every_part_and_the_most_cautious_judgement() {
        let a = json!({ "review": { "estimated_effort_to_review_[1-5]": 2, "risk_level": "High\n", "relevant_tests": "No\n", "security_concerns": "No\n",
            "key_issues_to_review": [issue("a", "1"), issue("a", "2"), issue("a", "3")] } });
        let b = json!({ "review": { "estimated_effort_to_review_[1-5]": "4", "risk_level": "low", "relevant_tests": "Yes\n", "security_concerns": "SQL injection: in b\n",
            "key_issues_to_review": [issue("b", "1"), issue("a\n", "1 ")] } });
        let r = &review(&[a, b])["review"];
        assert_eq!(
            (r["estimated_effort_to_review"].as_u64(), r["risk_level"].as_str(), r["relevant_tests"].as_str()),
            (Some(4), Some("High\n"), Some("Yes\n"))
        );
        assert_eq!(r["security_concerns"], json!(["SQL injection: in b"]));
        // in turn, and said once
        let said: Vec<String> =
            r["key_issues_to_review"].as_array().unwrap().iter().map(|i| text(i, "relevant_file") + &text(i, "issue_header")).collect();
        assert_eq!(said, ["a1", "b1", "a2", "a3"]);
        // nothing found, or not as asked: a review all the same
        let none = review(&[json!({ "review": { "key_issues_to_review": null, "relevant_tests": "No" } }), json!({ "review": {} })]);
        assert_eq!(none, json!({ "review": { "relevant_tests": "No", "security_concerns": [], "key_issues_to_review": [] } }));
    }

    #[test]
    fn only_the_files_shown_are_described() {
        let f = |name: &str, title: &str| json!({ "filename": name, "changes_title": title, "changes_summary": "- one\n- two\n" });
        let answer = json!({ "pr_files": [f("'a.py'\n", "First\n"), f("made_up.py", "x"), f("a.py", "again"), f("b.py", "")] });
        let said = files(&answer, &["a.py".into(), "b.py".into()]).unwrap();
        assert_eq!(said.len(), 1);
        assert_eq!(walkthrough(&said, 1000), "- filename: a.py\n  changes_title: First\n  changes_summary: |\n    - one\n    - two\n");
        // without its details, then without it
        assert_eq!(walkthrough(&said, 50), "- filename: a.py\n  changes_title: First\n");
        assert_eq!(walkthrough(&said, 10), "(and 1 more files)\n");
        assert_eq!(files(&answer, &["c.py".into()]), None);
    }
}
