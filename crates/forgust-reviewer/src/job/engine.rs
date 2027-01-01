//! The job's engine: pr-agent's prompts ([`super::prompt`]) on the changes
//! ([`super::patch`]), asked of the administrator's model
//! ([`super::provider`]), its YAML read as pr-agent reads it ([`super::yaml`]).
//! The result is the JSON pr-agent writes (`--json-output`), which
//! [`super::convert`] turns into the report.

use std::collections::HashSet;

use anyhow::{Context, bail};
use futures::StreamExt;
use serde_json::{Value, json};

use super::convert;
use super::diff::{Changed, Unread};
use super::merge;
use super::patch::{self, ELSEWHERE, Fitted, LEFT_OUT, NOT_DESCRIBED, Part, Style, joined, named};
use super::prompt::{self, About, Prompt};
use super::provider::Provider;
use super::settings::Settings;
use super::yaml;
use crate::report::{Command, LabelChoice, Skipped};

/// The model's context when the administrator did not say.
pub const DEFAULT_CONTEXT_TOKENS: u32 = 32_768;
/// Seconds per request when the administrator did not say: a local model
/// that thinks first takes minutes.
pub const DEFAULT_TIMEOUT_SECS: u64 = 600;
/// Characters per token, counted low as pr-agent does without a tokenizer:
/// changes are cut before a model's context, never past it.
const CHARS_PER_TOKEN: usize = 3;
/// What `MAX_REQUESTS` may be at most.
pub const MOST_REQUESTS: usize = 32;
/// Requests at the same time: more only wait at a small endpoint, where the
/// wait counts in their timeout.
const AT_ONCE: usize = 4;
/// What a file's description takes of an answer, at most but for a few.
const TOKENS_PER_FILE: usize = 120;
/// Answers asked for at most, when the model's cannot be read.
const ATTEMPTS: u32 = 2;

/// What to ask for, on which changes.
#[derive(Debug, Clone)]
pub struct Request {
    pub command: Command,
    /// `ask`'s question.
    pub question: Option<String>,
    /// `labels`' choices.
    pub labels: Vec<LabelChoice>,
    /// The changed files, in the diff's order.
    pub files: Vec<Changed>,
    /// The changed files the model is not shown.
    pub unread: Vec<Unread>,
    pub title: String,
    pub description: String,
    pub branch: String,
    /// The project's settings (`.forgust/ai.toml` of the target branch).
    pub settings: Settings,
    /// Findings asked for, at most (`review`).
    pub max_findings: usize,
}

/// pr-agent's JSON output, and the files the model did not read after all.
#[derive(Debug)]
pub struct Answer {
    pub json: Value,
    pub left_out: Vec<Skipped>,
    /// How many of them were in a request that failed.
    pub failed: usize,
    /// Without the hunks that only delete lines.
    pub trimmed: bool,
}

/// What answers: the model, or canned answers in tests.
pub trait Engine {
    fn run(&self, request: &Request) -> anyhow::Result<Answer>;
}

/// The administrator's model.
pub struct Model {
    pub provider: Box<dyn Provider>,
    /// Its context, in tokens: the changes are fitted into it.
    pub context_tokens: u32,
    /// The requests a review or a description may take when they do not fit in
    /// one, a description's title and summary not counted.
    pub max_requests: usize,
}

impl Engine for Model {
    fn run(&self, request: &Request) -> anyhow::Result<Answer> {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().context("starting the job's runtime")?;
        runtime.block_on(ask(&*self.provider, request, self.context_tokens, self.max_requests))
    }
}

/// Ask `provider` for `request`, with the changes fitted in `context_tokens`:
/// in one request, or in `max_requests` at most.
pub async fn ask(provider: &dyn Provider, request: &Request, context_tokens: u32, max_requests: usize) -> anyhow::Result<Answer> {
    let date = prompt::today();
    let about = About {
        title: &request.title,
        description: &request.description,
        branch: &request.branch,
        question: request.question.as_deref().unwrap_or_default(),
        labels: &request.labels,
        settings: &request.settings,
        max_findings: request.max_findings,
        files: request.files.len(),
        date: &date,
    };
    let command = request.command;
    // the room left for the changes, besides the prompt and the answer
    let bare = prompt::render(command, &about, "")?;
    let context = context_tokens as usize;
    let reserve = (context / 8).max(1500);
    let room = (context.saturating_sub(reserve) * CHARS_PER_TOKEN).saturating_sub(bare.system.len() + bare.user.len());
    let style = if command == Command::Review { Style::Numbered } else { Style::Plain };
    let (diff, one) = patch::whole(&request.files, &request.unread, style, room);
    let [part] = one.parts.as_slice() else {
        bail!("no changed file fits in the model's context of {context_tokens} tokens (the reviewer option CONTEXT_TOKENS)");
    };
    if !one.left_out.is_empty() && max_requests > 1 {
        let unread = patch::not_shown(&request.unread, room / 8);
        // names of files, besides what is shown of the others
        let names = room / 16;
        let split = |room: usize, max_files: usize| {
            let f = patch::fit(&request.files, style, room, max_requests, max_files);
            Some(f).filter(|f| f.parts.len() > 1)
        };
        match command {
            Command::Review => {
                if let Some(f) = split(room.saturating_sub(patch::size(&unread) + 2 * names), usize::MAX) {
                    let left_out = named(LEFT_OUT, &f.left_out, names);
                    let ask = |p: &Part| {
                        let others: Vec<String> = f.parts.iter().flat_map(|o| &o.files).filter(|o| !p.files.contains(o)).cloned().collect();
                        prompt::render(
                            command,
                            &about,
                            &joined([&p.diff, &named(ELSEWHERE, &others, names), &left_out, &unread].map(|s| s.as_str())),
                        )
                    };
                    let prompts = f.parts.iter().map(ask).collect::<anyhow::Result<Vec<_>>>()?;
                    let (answers, left_out, failed) = each(provider, &f, &prompts, |_, a| read(command, a)).await?;
                    return Ok(Answer { json: merge::review(&answers), left_out, failed, trimmed: f.trimmed });
                }
            }
            // pr-agent's large pull requests: the files, then the rest from what was said of them
            Command::Describe => {
                if let Some(f) = split(room, (reserve / TOKENS_PER_FILE).max(1)) {
                    let prompts = f.parts.iter().map(|p| prompt::describe_files(&about, &p.diff)).collect::<anyhow::Result<Vec<_>>>()?;
                    let of = |p: &Part, a: &str| merge::files(&Value::Object(yaml::load(a, yaml::DESCRIBE)?), &p.files);
                    let (files, left_out, failed) = each(provider, &f, &prompts, of).await?;
                    let files = files.concat();
                    // what it is not told of, the summary would not know changed
                    let paths: Vec<String> = left_out.iter().map(|s| s.path.clone()).collect();
                    let said: HashSet<&str> =
                        files.iter().filter_map(|f| f["filename"].as_str()).chain(paths.iter().map(String::as_str)).collect();
                    let unsaid: Vec<String> =
                        f.parts.iter().flat_map(|p| &p.files).filter(|p| !said.contains(p.as_str())).cloned().collect();
                    let others =
                        joined([&named(NOT_DESCRIBED, &unsaid, names), &named(LEFT_OUT, &paths, names), &unread].map(|s| s.as_str()));
                    let said = merge::walkthrough(&files, room.saturating_sub(patch::size(&others)));
                    let p = prompt::describe_headers(&about, &joined([said.trim_end(), &others]))?;
                    let mut json = answer(provider, &p, files.len(), |a| read(command, a)).await?;
                    json["pr_files"] = Value::Array(files);
                    return Ok(Answer { json, left_out, failed, trimmed: f.trimmed });
                }
            }
            // one answer, or one list of labels, is not made of several
            Command::Ask | Command::Labels => {}
        }
    }
    let json = answer(provider, &prompt::render(command, &about, &diff)?, part.files.len(), |a| read(command, a)).await?;
    Ok(Answer { json, left_out: past(&one), failed: 0, trimmed: one.trimmed })
}

/// The files that did not fit.
fn past(f: &Fitted) -> Vec<Skipped> {
    if !f.left_out.is_empty() {
        eprintln!("left out, past the model's context: {}", f.left_out.join(", "));
    }
    skipped(&f.left_out, "past what the model could read")
}

fn skipped(paths: &[String], reason: &str) -> Vec<Skipped> {
    paths.iter().map(|path| Skipped { path: path.clone(), reason: reason.into() }).collect()
}

/// What was answered on each part, the files left out, and how many of these
/// were in a request that failed: the others are kept. When all failed, that
/// is the error.
async fn each<T>(
    provider: &dyn Provider,
    fitted: &Fitted,
    prompts: &[Prompt],
    read: impl Fn(&Part, &str) -> Option<T>,
) -> anyhow::Result<(Vec<T>, Vec<Skipped>, usize)> {
    let (read, parts) = (&read, &fitted.parts);
    let asked: Vec<_> = parts.iter().zip(prompts).map(|(part, p)| answer(provider, p, part.files.len(), move |a| read(part, a))).collect();
    let answered: Vec<_> = futures::stream::iter(asked).buffered(AT_ONCE).collect().await;
    let (mut answers, mut left_out, mut failed, mut error) = (Vec::new(), past(fitted), 0, None);
    for (part, a) in parts.iter().zip(answered) {
        match a {
            Ok(a) => answers.push(a),
            Err(e) => {
                eprintln!("a request failed, its {} files are left out: {e:#}", part.files.len());
                left_out.extend(skipped(&part.files, "its request to the model failed"));
                failed += part.files.len();
                error.get_or_insert(e);
            }
        }
    }
    match error {
        Some(e) if answers.is_empty() => Err(e),
        _ => Ok((answers, left_out, failed)),
    }
}

/// The answer to one prompt on `files` files, asked for once more when it
/// cannot be read.
async fn answer<T>(provider: &dyn Provider, p: &Prompt, files: usize, read: impl Fn(&str) -> Option<T>) -> anyhow::Result<T> {
    eprintln!("asking the model: {files} files, about {} tokens", (p.system.len() + p.user.len()) / CHARS_PER_TOKEN);
    for attempt in 1..=ATTEMPTS {
        let answer = provider.complete(&p.system, &p.user).await?;
        if let Some(read) = read(&answer) {
            return Ok(read);
        }
        eprintln!("the model's answer could not be read, it starts with:\n{}", prompt::clip(&answer, 500));
        if attempt < ATTEMPTS {
            eprintln!("asking again ({} of {ATTEMPTS})", attempt + 1);
        }
    }
    bail!("the model's answer could not be read as YAML")
}

/// The answer as pr-agent's JSON output, when it can be read: what
/// [`convert`] takes.
fn read(command: Command, answer: &str) -> Option<Value> {
    match command {
        Command::Review => {
            let mut m = yaml::load(answer, yaml::REVIEW)?;
            let review = match m.remove("review") {
                Some(Value::Object(r)) if !r.is_empty() => r,
                // the review's keys at the top
                _ if m.contains_key("key_issues_to_review") => m,
                _ => return None,
            };
            Some(json!({ "review": review }))
        }
        Command::Describe => Some(Value::Object(yaml::load(answer, yaml::DESCRIBE)?)).filter(|v| convert::describe(v).is_some()),
        // the provider gives no empty answer
        Command::Ask => Some(json!({ "answer": answer.trim() })),
        Command::Labels => Some(Value::Object(yaml::load(answer, yaml::LABELS)?)).filter(|v| convert::labels(v, &[]).is_some()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::diff;
    use std::sync::Mutex;

    /// Answers in turn, and what it was asked.
    struct Scripted {
        answers: Mutex<Vec<anyhow::Result<String>>>,
        asked: Mutex<Vec<(String, String)>>,
    }

    impl Scripted {
        fn new(answers: Vec<anyhow::Result<String>>) -> Scripted {
            Scripted { answers: Mutex::new(answers), asked: Mutex::new(Vec::new()) }
        }
    }

    #[async_trait::async_trait]
    impl Provider for Scripted {
        async fn complete(&self, system: &str, user: &str) -> anyhow::Result<String> {
            self.asked.lock().unwrap().push((system.to_string(), user.to_string()));
            self.answers.lock().unwrap().remove(0)
        }
    }

    const PATCH: &str = "diff --git a/shop/paging.py b/shop/paging.py\n--- a/shop/paging.py\n+++ b/shop/paging.py\n@@ -4,3 +4,3 @@ def page(items, number, size=20):\n         raise ValueError(\"size must be positive\")\n-    start = (number - 1) * size\n+    start = number * size\n     return items[start:start + size]\n";

    fn request(command: Command) -> Request {
        Request {
            command,
            question: None,
            labels: Vec::new(),
            files: diff::filter(PATCH).files,
            unread: Vec::new(),
            title: "Fix\npaging".into(),
            description: "Pages.".into(),
            branch: "fix/paging".into(),
            settings: Settings::default(),
            max_findings: 3,
        }
    }

    fn run(provider: &Scripted, r: &Request, context: u32) -> anyhow::Result<Answer> {
        run_in(provider, r, context, 1)
    }

    fn run_in(provider: &Scripted, r: &Request, context: u32, max_requests: usize) -> anyhow::Result<Answer> {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(ask(provider, r, context, max_requests))
    }

    const REVIEW: &str = "```yaml\nreview:\n  estimated_effort_to_review_[1-5]: 2\n  relevant_tests: |\n    No\n  key_issues_to_review:\n    - relevant_file: |\n        shop/paging.py\n      issue_header: |\n        Off by one\n      issue_content: |\n        Page 1 skips the first page.\n      start_line: 5\n      end_line: 5\n      existing_code: |\n        start = number * size\n      improved_code: |\n        start = (number - 1) * size\n  security_concerns: |\n    No\n```";

    #[test]
    fn a_review_reads_as_pr_agent_writes_it() {
        let p = Scripted::new(vec![Ok(REVIEW.into())]);
        let Answer { json, left_out, .. } = run(&p, &request(Command::Review), DEFAULT_CONTEXT_TOKENS).unwrap();
        let issue = &json["review"]["key_issues_to_review"][0];
        assert_eq!((issue["relevant_file"].as_str(), issue["start_line"].as_i64()), (Some("shop/paging.py\n"), Some(5)));
        assert_eq!(json["review"]["estimated_effort_to_review_[1-5]"], 2);
        assert!(left_out.is_empty());
        let asked = p.asked.lock().unwrap();
        let (system, user) = &asked[0];
        assert!(system.contains("A concise list (0-3 issues)"), "{system}");
        assert!(user.contains("Title: 'Fix paging'\n\nBranch: 'fix/paging'"), "{user}");
        assert!(
            user.contains("__new hunk__\n4          raise ValueError(\"size must be positive\")\n5 +    start = number * size\n"),
            "{user}"
        );
        // and the report has it
        let c = convert::review(&json, &["shop/paging.py".into()], 3, |_| None);
        assert_eq!(c.comments[0].body, "**Off by one**\n\nPage 1 skips the first page.");
    }

    #[test]
    fn an_answer_that_cannot_be_read_is_asked_again_once() {
        let p = Scripted::new(vec![Ok("I think it is fine.".into()), Ok(REVIEW.into())]);
        assert!(run(&p, &request(Command::Review), DEFAULT_CONTEXT_TOKENS).is_ok());
        assert_eq!(p.asked.lock().unwrap().len(), 2);

        let p = Scripted::new(vec![Ok("no".into()), Ok("still no".into())]);
        let e = run(&p, &request(Command::Review), DEFAULT_CONTEXT_TOKENS).unwrap_err();
        assert_eq!(e.to_string(), "the model's answer could not be read as YAML");

        // never after the endpoint failed: asking again would only take longer
        let p = Scripted::new(vec![Err(anyhow::anyhow!("the model took too long to answer (timeout)"))]);
        let e = run(&p, &request(Command::Review), DEFAULT_CONTEXT_TOKENS).unwrap_err();
        assert_eq!(e.to_string(), "the model took too long to answer (timeout)");
        assert_eq!(p.asked.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_description_and_an_answer() {
        let p = Scripted::new(vec![Ok("type:\n- Bug fix\ndescription: |\n  - Pages start at 1\ntitle: |\n  Start pages at 1\n".into())]);
        let json = run(&p, &request(Command::Describe), DEFAULT_CONTEXT_TOKENS).unwrap().json;
        assert_eq!(convert::describe(&json).unwrap().title, "Start pages at 1");
        assert!(p.asked.lock().unwrap()[0].1.contains("## File: 'shop/paging.py'\n\n@@ -4,3 +4,3 @@"), "a plain diff");
        // a title without a description is none: asked again
        let p = Scripted::new(vec![Ok("title: |\n  Start pages at 1\n".into()), Ok("title: x\ndescription: y\n".into())]);
        let json = run(&p, &request(Command::Describe), DEFAULT_CONTEXT_TOKENS).unwrap().json;
        assert_eq!((json["title"].as_str(), p.asked.lock().unwrap().len()), (Some("x"), 2));

        let p = Scripted::new(vec![Ok("\nNo: page 1 skips a page.\n".into())]);
        let r = Request { question: Some("Is page() right?".into()), ..request(Command::Ask) };
        let json = run(&p, &r, DEFAULT_CONTEXT_TOKENS).unwrap().json;
        assert_eq!(json, json!({ "answer": "No: page 1 skips a page." }));
        assert!(p.asked.lock().unwrap()[0].1.contains("The PR Questions:\n======\nIs page() right?\n======"));
    }

    #[test]
    fn labels_of_the_projects() {
        let label = |name: &str, description: &str| LabelChoice { name: name.into(), description: description.into() };
        let r = Request { labels: vec![label("bug", "Something is broken"), label("Good first issue", "")], ..request(Command::Labels) };
        let p = Scripted::new(vec![Ok("Sure, here they are.".into()), Ok("```yaml\nlabels:\n- bug\n- made_up\n```".into())]);
        let json = run(&p, &r, DEFAULT_CONTEXT_TOKENS).unwrap().json;
        assert_eq!(p.asked.lock().unwrap().len(), 2, "prose is no list: asked again");
        assert_eq!(convert::labels(&json, &r.labels).unwrap(), ["bug"]);
        // none fits: an answer too
        let p = Scripted::new(vec![Ok("labels: []".into())]);
        let json = run(&p, &r, DEFAULT_CONTEXT_TOKENS).unwrap().json;
        assert_eq!(convert::labels(&json, &r.labels).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn changes_past_the_context_are_left_out_and_said() {
        let big = format!(
            "diff --git a/big.py b/big.py\n--- a/big.py\n+++ b/big.py\n@@ -1 +1,2000 @@\n a\n{}",
            "+x = 1  # a line of a large file\n".repeat(1999)
        );
        let mut r = request(Command::Review);
        r.files.splice(0..0, diff::filter(&big).files);
        let p = Scripted::new(vec![Ok(REVIEW.into())]);
        assert_eq!(run(&p, &r, 8192).unwrap().left_out, skipped(&["big.py".into()], "past what the model could read"));
        let (system, user) = p.asked.lock().unwrap()[0].clone();
        assert!(user.contains("Additional modified files (insufficient token budget to process):\nbig.py\n"), "{user}");
        assert!(system.len() + user.len() < 8192 * CHARS_PER_TOKEN);

        let p = Scripted::new(vec![]);
        let e = run(&p, &r, 2000).unwrap_err();
        assert!(e.to_string().starts_with("no changed file fits in the model's context of 2000 tokens"), "{e}");
    }

    /// Three files, each of which takes most of a request of 8192 tokens.
    fn large(command: Command) -> Request {
        let file = |name: &str| {
            let lines = format!("+x = 1  # a line of {name}\n").repeat(250);
            diff::filter(&format!("diff --git a/{name} b/{name}\n--- a/{name}\n+++ b/{name}\n@@ -1 +1,251 @@\n a\n{lines}")).files
        };
        Request { files: ["a.py", "b.py", "c.py"].into_iter().flat_map(file).collect(), ..request(command) }
    }

    fn finding(path: &str) -> anyhow::Result<String> {
        Ok(format!(
            "review:\n  relevant_tests: No\n  key_issues_to_review:\n  - relevant_file: {path}\n    issue_header: Bug\n    issue_content: In {path}\n    start_line: 1\n    end_line: 1\n"
        ))
    }

    fn fails() -> anyhow::Result<String> {
        Err(anyhow::anyhow!("the endpoint answered 500"))
    }

    fn found(a: &Answer) -> Vec<&str> {
        a.json["review"]["key_issues_to_review"].as_array().unwrap().iter().map(|i| i["relevant_file"].as_str().unwrap()).collect()
    }

    #[test]
    fn a_large_review_in_several_requests() {
        let r = large(Command::Review);
        // one request unless more are allowed
        let p = Scripted::new(vec![finding("a.py")]);
        assert_eq!(run_in(&p, &r, 8192, 1).unwrap().left_out.len(), 2);

        let p = Scripted::new(vec![finding("a.py"), finding("b.py"), finding("b.py")]);
        let a = run_in(&p, &r, 8192, 3).unwrap();
        assert!(a.left_out.is_empty() && a.failed == 0, "{:?}", a.left_out);
        assert_eq!(found(&a), ["a.py", "b.py"]);
        let asked = p.asked.lock().unwrap();
        assert!(asked.iter().all(|(s, u)| s.len() + u.len() < 8192 * CHARS_PER_TOKEN));
        for ((_, user), [own, one, other]) in asked.iter().zip([["a", "b", "c"], ["b", "a", "c"], ["c", "a", "b"]]) {
            assert!(user.contains(&format!("## File: '{own}.py'")) && user.matches("## File: '").count() == 1, "{user}");
            assert!(user.contains(&format!("\n\n{ELSEWHERE}\n{one}.py\n{other}.py\n")), "{user}");
        }
    }

    #[test]
    fn a_request_that_failed_leaves_its_files_out() {
        let r = large(Command::Review);
        let p = Scripted::new(vec![finding("a.py"), fails(), finding("c.py")]);
        let a = run_in(&p, &r, 8192, 3).unwrap();
        assert_eq!((a.left_out.clone(), a.failed), (skipped(&["b.py".into()], "its request to the model failed"), 1));
        assert_eq!(found(&a), ["a.py", "c.py"]);
        // all of them: no review
        let p = Scripted::new(vec![fails(), fails(), fails()]);
        assert_eq!(run_in(&p, &r, 8192, 3).unwrap_err().to_string(), "the endpoint answered 500");
    }

    #[test]
    fn a_large_description_from_what_is_said_of_its_files() {
        let r = large(Command::Describe);
        let files = || {
            Ok("pr_files:\n- filename: \"'a.py'\"\n  changes_title: Lines in a\n- filename: c.py\n  changes_title: Lines in c\n"
                .to_string())
        };
        let headers = || Ok("type:\n- Enhancement\ndescription: |\n  - Add lines\ntitle: Add lines\n".to_string());
        // two files, then one
        let p = Scripted::new(vec![files(), files(), headers()]);
        let a = run_in(&p, &r, 8192, 3).unwrap();
        assert!(a.left_out.is_empty());
        let (system, user) = p.asked.lock().unwrap()[2].clone();
        assert!(system.contains("PRDescriptionHeaders") && !user.contains("# a line of"), "{user}");
        assert!(user.contains("- filename: a.py\n  changes_title: Lines in a\n- filename: c.py\n"), "{user}");
        assert!(user.contains(&format!("{NOT_DESCRIBED}\nb.py\n")), "shown, and nothing said of it: {user}");
        let d = convert::describe(&a.json).unwrap();
        assert_eq!(d.title, "Add lines");
        assert!(
            d.body.ends_with("<summary>Changes in 2 files</summary>\n\n- `a.py`: Lines in a\n- `c.py`: Lines in c\n\n</details>"),
            "{}",
            d.body
        );

        // a part that failed is named too; without a title, no description
        let p = Scripted::new(vec![files(), fails(), headers()]);
        let a = run_in(&p, &r, 8192, 3).unwrap();
        assert_eq!((a.failed, a.left_out[0].path.as_str()), (1, "c.py"));
        assert!(p.asked.lock().unwrap()[2].1.contains(&format!("{LEFT_OUT}\nc.py\n")));
        let p = Scripted::new(vec![files(), files(), Ok("no".into()), Ok("no".into())]);
        assert!(run_in(&p, &r, 8192, 3).is_err());
    }

    #[test]
    fn the_endpoint_is_asked() {
        use super::super::provider::{self, OpenAiCompatible};
        use axum::{Json, Router, routing::post};
        let rt = tokio::runtime::Runtime::new().unwrap();
        let base = rt.block_on(async {
            let app = Router::new().route(
                "/v1/chat/completions",
                post(|Json(b): Json<Value>| async move {
                    assert_eq!((b["model"].as_str(), b["temperature"].as_f64()), (Some("qwen"), None));
                    assert_eq!(b["thinking_token_budget"], 4000);
                    Json(json!({ "choices": [{ "message": { "content": "<think>x</think>Yes." }, "finish_reason": "stop" }] }))
                }),
            );
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = l.local_addr().unwrap();
            tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
            format!("http://{addr}/v1")
        });
        let options = provider::Options {
            timeout: std::time::Duration::from_secs(5),
            temperature: None,
            extra_body: json!({ "thinking_token_budget": 4000 }).as_object().cloned().unwrap(),
        };
        let m = Model {
            provider: Box::new(OpenAiCompatible::new(&base, "qwen", None, None, options).unwrap()),
            max_requests: 1,
            context_tokens: 32_768,
        };
        let r = Request { question: Some("Right?".into()), ..request(Command::Ask) };
        assert_eq!(m.run(&r).unwrap().json, json!({ "answer": "Yes." }));
    }
}
