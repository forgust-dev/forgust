//! What the model is asked: pr-agent's prompts (`prompts/`, its files as it
//! ships them), rendered with the variables pr-agent gives them in its
//! plain-diff mode. What pr-agent fills from a forge it has no access to here
//! (tickets, commit messages, earlier findings, CI artifacts) is left empty.

use std::collections::BTreeMap;

use anyhow::Context;
use minijinja::{Environment, UndefinedBehavior, Value};

use super::settings::Settings;
use crate::report::{Command, LabelChoice};

const REVIEW: &str = include_str!("../../prompts/pr_reviewer_prompts.toml");
const DESCRIBE: &str = include_str!("../../prompts/pr_description_prompts.toml");
const DESCRIBE_FILES: &str = include_str!("../../prompts/pr_description_only_files_prompts.toml");
const DESCRIBE_HEADERS: &str = include_str!("../../prompts/pr_description_only_description_prompts.toml");
const ASK: &str = include_str!("../../prompts/pr_questions_prompts.toml");
const LABELS: &str = include_str!("../../prompts/pr_custom_labels.toml");
const FRAGMENTS: &str = include_str!("../../prompts/prompt_fragments.toml");

/// A system and a user message.
#[derive(Debug, Clone, PartialEq)]
pub struct Prompt {
    pub system: String,
    pub user: String,
}

/// The longest title, description, question or instructions given to the model.
const MAX_TEXT_CHARS: usize = 20_000;

/// What the prompt is about.
#[derive(Debug, Clone)]
pub struct About<'a> {
    pub title: &'a str,
    pub description: &'a str,
    pub branch: &'a str,
    /// `ask`'s question.
    pub question: &'a str,
    /// `labels`' choices.
    pub labels: &'a [LabelChoice],
    pub settings: &'a Settings,
    /// Findings asked for, at most (`review`).
    pub max_findings: usize,
    pub files: usize,
    /// Today, `YYYY-MM-DD`.
    pub date: &'a str,
}

/// `command`'s prompt on `diff`.
pub fn render(command: Command, about: &About<'_>, diff: &str) -> anyhow::Result<Prompt> {
    let (file, section) = match command {
        Command::Review => (REVIEW, "pr_review_prompt"),
        Command::Describe => (DESCRIBE, "pr_description_prompt"),
        Command::Ask => (ASK, "pr_questions_prompt"),
        Command::Labels => (LABELS, "pr_custom_labels_prompt"),
    };
    rendered(file, section, variables(command, about, diff)?)
}

/// The prompt that has one part of the changes described, file by file.
pub fn describe_files(about: &About<'_>, diff: &str) -> anyhow::Result<Prompt> {
    rendered(DESCRIBE_FILES, "pr_description_only_files_prompts", variables(Command::Describe, about, diff)?)
}

/// The prompt that has the title and the summary written from what was said
/// of the files.
pub fn describe_headers(about: &About<'_>, files: &str) -> anyhow::Result<Prompt> {
    rendered(DESCRIBE_HEADERS, "pr_description_only_description_prompts", variables(Command::Describe, about, files)?)
}

fn rendered(file: &str, section: &str, vars: BTreeMap<&'static str, Value>) -> anyhow::Result<Prompt> {
    let (system, user) = templates(file, section)?;
    let vars = Value::from(vars);
    let env = environment(false);
    let render = |name: &str, source: &str| env.render_str(source, &vars).with_context(|| format!("rendering pr-agent's {section}.{name}"));
    Ok(Prompt { system: render("system", &system)?, user: render("user", &user)? })
}

/// pr-agent's: an undefined variable is an error, and its fragments are
/// rendered with `trim_blocks` and `lstrip_blocks`.
fn environment(fragment: bool) -> Environment<'static> {
    let mut env = Environment::new();
    env.set_undefined_behavior(UndefinedBehavior::Strict);
    if fragment {
        let syntax =
            minijinja::syntax::SyntaxConfig::builder().trim_blocks(true).lstrip_blocks(true).build().expect("the default delimiters");
        env.set_syntax(syntax);
    }
    env
}

/// A prompt file's `system` and `user` templates.
fn templates(file: &str, section: &str) -> anyhow::Result<(String, String)> {
    let table: toml::Table = toml::from_str(file).with_context(|| format!("reading pr-agent's {section}"))?;
    let get = |key: &str| {
        table
            .get(section)
            .and_then(|s| s.get(key))
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .with_context(|| format!("no {section}.{key}"))
    };
    Ok((get("system")?, get("user")?))
}

/// The description of the numbered diff, which the review's prompt includes.
fn diff_hunk_format() -> anyhow::Result<String> {
    let table: toml::Table = toml::from_str(FRAGMENTS).context("reading pr-agent's prompt_fragments")?;
    let source = table["prompt_fragments"]["diff_hunk_format"].as_str().context("no diff_hunk_format")?;
    let vars = BTreeMap::from([("include_line_numbers", Value::from(true)), ("include_ai_metadata", Value::from(false))]);
    Ok(environment(true).render_str(source, Value::from(vars)).context("rendering diff_hunk_format")?.trim().to_string())
}

/// The project's instructions for `command`, and the language to write in
/// (pr-agent's `response_language_instructions`).
fn instructions(command: Command, settings: &Settings) -> String {
    let own = clip(settings.instructions(command).unwrap_or_default(), MAX_TEXT_CHARS);
    // it answers with the labels' keys, as they are
    if command == Command::Labels {
        return own;
    }
    let Some(language) = settings.language.as_deref().filter(|l| !l.eq_ignore_ascii_case("en-us")) else { return own };
    let language = format!(
        "Your response MUST be written in the language corresponding to locale code: '{language}'. This is crucial. \
         Keep schema control values (such as 'No', 'Yes', 'None', 'false') in their original English form and do not translate them."
    );
    if own.is_empty() { language } else { format!("{own}\n======\n\nIn addition, {language}") }
}

/// The variables pr-agent gives `command`'s prompt, with its defaults where
/// the project set nothing.
fn variables(command: Command, about: &About<'_>, diff: &str) -> anyhow::Result<BTreeMap<&'static str, Value>> {
    let none = || Value::from(());
    let empty = || Value::from("");
    let no = || Value::from(false);
    let mut v: BTreeMap<&'static str, Value> = BTreeMap::from([
        ("title", Value::from(one_line(&clip(about.title, MAX_TEXT_CHARS)))),
        ("branch", Value::from(about.branch)),
        ("description", Value::from(clip(about.description, MAX_TEXT_CHARS))),
        ("language", empty()),
        ("diff", Value::from(diff)),
        ("extra_instructions", Value::from(instructions(command, about.settings))),
        ("artifact_context", none()),
        ("skills_context", empty()),
        ("repo_context", empty()),
        ("commit_messages_str", empty()),
        ("related_tickets", Value::from(Vec::<Value>::new())),
        ("related_tickets_omitted", Value::from(0)),
    ]);
    let set = |on: Option<bool>, default: bool| Value::from(on.unwrap_or(default));
    let s = about.settings;
    match command {
        Command::Review => v.extend([
            ("num_pr_files", Value::from(about.files)),
            ("num_max_findings", Value::from(about.max_findings.max(1))),
            ("require_score", no()),
            ("require_tests", set(s.review.tests, true)),
            ("require_estimate_effort_to_review", set(s.review.effort, true)),
            ("require_risk_assessment", set(s.review.risk, false)),
            ("require_merge_recommendation", no()),
            ("require_failure_modes", no()),
            ("require_artifact_findings", no()),
            ("require_priority_files", no()),
            ("require_estimate_contribution_time_cost", no()),
            ("require_can_be_split_review", no()),
            ("require_security_review", set(s.review.security, true)),
            ("require_todo_scan", no()),
            ("min_finding_confidence", Value::from(0)),
            ("previous_findings", empty()),
            ("commit_messages_begin", empty()),
            ("commit_messages_end", empty()),
            ("commit_under_review", empty()),
            ("commit_message_begin", empty()),
            ("commit_message_end", empty()),
            ("custom_labels", empty()),
            ("enable_custom_labels", no()),
            ("is_ai_metadata", no()),
            ("diff_hunk_format", Value::from(diff_hunk_format()?)),
            ("duplicate_prompt_examples", no()),
            ("date", Value::from(about.date)),
        ]),
        Command::Describe => v.extend([
            ("enable_custom_labels", no()),
            ("custom_labels_class", empty()),
            ("enable_semantic_files_types", Value::from(true)),
            ("include_file_summary_changes", Value::from(true)),
            ("duplicate_prompt_examples", no()),
            ("enable_pr_diagram", set(s.describe.diagram, true)),
            ("enable_pr_description", Value::from(true)),
        ]),
        Command::Ask => v.extend([("questions", Value::from(clip(about.question, MAX_TEXT_CHARS))), ("conversation_history", empty())]),
        Command::Labels => {
            v.extend([("enable_custom_labels", Value::from(true)), ("custom_labels_class", Value::from(labels_class(about.labels)))]);
        }
    }
    Ok(v)
}

/// A label's key in the prompt, as pr-agent writes it: `Good first issue` -> `good_first_issue`.
pub fn label_key(name: &str) -> String {
    name.trim().to_lowercase().replace(' ', "_")
}

/// The labels' keys, each its own: of two that differ by case alone, the
/// second is `bug_2`.
pub fn label_keys(labels: &[LabelChoice]) -> Vec<String> {
    let plain: Vec<String> = labels.iter().map(|l| label_key(&one_line(&l.name))).collect();
    let mut keys: Vec<String> = Vec::with_capacity(plain.len());
    for key in &plain {
        let free = |k: &String| !keys.contains(k) && (k == key || !plain.contains(k));
        let own = std::iter::once(key.clone()).chain((2..).map(|n| format!("{key}_{n}"))).find(free);
        keys.extend(own);
    }
    keys
}

/// The labels to choose from, as pr-agent lists them (`set_custom_labels`): each
/// key with its description, or its name without one.
fn labels_class(labels: &[LabelChoice]) -> String {
    let mut out = "class Label(str, Enum):".to_string();
    for (l, key) in labels.iter().zip(label_keys(labels)) {
        let about = if l.description.trim().is_empty() { &l.name } else { &l.description };
        out.push_str(&format!("\n    {key} = '{}'", one_line(about).replace('\'', "\\'")));
    }
    out
}

/// At most `max` characters of `s`.
pub fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => s[..i].to_string(),
        None => s.to_string(),
    }
}

/// A title on one line.
pub fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Today (UTC), `YYYY-MM-DD`.
pub fn today() -> String {
    let days = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() / 86_400) as i64;
    // days since 1970-01-01 to a civil date (Howard Hinnant's algorithm)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn about(settings: &Settings) -> About<'_> {
        About {
            title: "Fix paging",
            description: "Pages start at 1.",
            branch: "fix/paging",
            question: "Is page() right?",
            labels: &[],
            settings,
            max_findings: 5,
            files: 2,
            date: "2026-12-19",
        }
    }

    #[test]
    fn a_review_with_pr_agent_defaults() {
        let p = render(Command::Review, &about(&Settings::default()), "## File: 'a.py'\n__new hunk__\n1 +x").unwrap();
        assert!(p.system.starts_with("You are PR-Reviewer, a language model designed to review a Git Pull Request (PR)."), "{}", p.system);
        assert!(
            p.system.contains("## File: 'src/file1.py'\n\n@@ ... @@ def func1():\n__new hunk__\n11  unchanged code line0"),
            "{}",
            p.system
        );
        assert!(p.system.contains("estimated_effort_to_review_[1-5]: int"), "effort is on by default");
        assert!(p.system.contains("relevant_tests: Literal[\"Yes\", \"No\"]"), "tests are on by default");
        assert!(p.system.contains("security_concerns: str"), "security is on by default");
        assert!(!p.system.contains("risk_level"), "risk is off by default");
        assert!(p.system.contains("A concise list (0-5 issues)"), "{}", p.system);
        assert!(!p.system.contains("Extra instructions from the user"));
        assert!(p.user.contains("Today's Date: 2026-12-19\n\nTitle: 'Fix paging'\n\nBranch: 'fix/paging'"), "{}", p.user);
        assert!(p.user.contains("PR Description:\n======\nPages start at 1.\n======"), "{}", p.user);
        assert!(p.user.contains("The PR code diff:\n======\n## File: 'a.py'\n__new hunk__\n1 +x\n======"), "{}", p.user);
        assert!(p.user.ends_with("Response (should be a valid YAML, and nothing else):\n```yaml"), "{}", p.user);
    }

    #[test]
    fn a_review_with_every_setting() {
        let (s, _) = Settings::parse(
            "language = \"fr-FR\"\n[review]\ninstructions = \"Use thiserror.\"\neffort = false\ntests = false\nsecurity = false\nrisk = true\n",
        )
        .unwrap();
        let p = render(Command::Review, &about(&s), "d").unwrap();
        assert!(!p.system.contains("estimated_effort_to_review_[1-5]: int"));
        assert!(!p.system.contains("relevant_tests: Literal"));
        assert!(!p.system.contains("security_concerns: str"));
        assert!(p.system.contains("risk_level: Literal[\"low\", \"medium\", \"high\"]"));
        assert!(
            p.system.contains("Extra instructions from the user:\n======\nUse thiserror.\n======\n\nIn addition, Your response MUST be written in the language corresponding to locale code: 'fr-FR'."),
            "{}",
            p.system
        );
    }

    #[test]
    fn a_description() {
        let p = render(Command::Describe, &about(&Settings::default()), "## File: 'a.py'\n\n@@ -1 +1 @@\n-x\n+y").unwrap();
        assert!(p.system.contains("Your task is to provide a full description for the PR content"), "{}", p.system);
        assert!(p.system.contains("changes_diagram: str"), "the diagram is on by default");
        assert!(p.system.contains("changes_summary: str"));
        assert!(p.user.contains("Previous title: 'Fix paging'\n\nPrevious description:\n=====\nPages start at 1.\n====="), "{}", p.user);
        let (s, _) = Settings::parse("[describe]\ninstructions = \"Name the ticket.\"\ndiagram = false\n").unwrap();
        let p = render(Command::Describe, &about(&s), "d").unwrap();
        assert!(!p.system.contains("changes_diagram"));
        assert!(p.system.contains("Extra instructions from the user:\n=====\nName the ticket.\n====="), "{}", p.system);
    }

    #[test]
    fn an_answer() {
        let (s, _) = Settings::parse("language = \"German\"\n[review]\ninstructions = \"Review only.\"\n").unwrap();
        let p = render(Command::Ask, &about(&s), "## File: 'a.py'\n\n+x").unwrap();
        assert!(p.system.starts_with("You are PR-Reviewer, a language model designed to answer questions"), "{}", p.system);
        assert!(!p.system.contains("Review only."), "the review's instructions are the review's");
        assert!(p.system.contains("locale code: 'German'"), "{}", p.system);
        assert!(p.user.contains("The PR Questions:\n======\nIs page() right?\n======"), "{}", p.user);
        assert!(p.user.ends_with("Response to the PR Questions:"), "{}", p.user);
    }

    #[test]
    fn labels() {
        let (s, _) = Settings::parse("[labels]\ninstructions = \"At most two.\"\n").unwrap();
        let label = |name: &str, description: &str| LabelChoice { name: name.into(), description: description.into() };
        let choices = [label("Good first issue", ""), label("bug", "It's\nbroken {{ diff }}")];
        let p = render(Command::Labels, &About { labels: &choices, ..about(&s) }, "## File: 'a.py'\n\n+x").unwrap();
        assert!(p.system.contains("Your task is to provide labels that describe the PR content."), "{}", p.system);
        assert!(
            p.system.contains("class Label(str, Enum):\n    good_first_issue = 'Good first issue'\n    bug = 'It\\'s broken {{ diff }}'\n"),
            "{}",
            p.system
        );
        assert!(!p.system.contains("Bug fix"), "the project's labels, not pr-agent's: {}", p.system);
        assert!(p.system.contains("Extra instructions from the user:\n======\nAt most two.\n======"), "{}", p.system);
        assert!(p.user.contains("Previous title: 'Fix paging'") && p.user.contains("+x\n======"), "{}", p.user);
    }

    #[test]
    fn what_the_author_wrote_is_text() {
        let none = Settings::default();
        let a = About { title: "{{ 7 * 7 }}", description: "{% if true %}x{% endif %}", ..about(&none) };
        let p = render(Command::Review, &a, "{{ diff }}").unwrap();
        assert!(p.user.contains("Title: '{{ 7 * 7 }}'") && p.user.contains("{% if true %}x{% endif %}"), "{}", p.user);
        assert!(p.user.contains("======\n{{ diff }}\n======"), "{}", p.user);
    }

    #[test]
    fn a_date() {
        let d = today();
        assert_eq!((d.len(), &d[4..5], &d[7..8]), (10, "-", "-"), "{d}");
        assert!(d.as_str() >= "2026-01-01", "{d}");
    }

    #[test]
    fn clips_by_characters() {
        assert_eq!(clip("héllo", 2), "hé");
        assert_eq!(clip("hi", 5), "hi");
        assert_eq!(one_line(" a\n b  c "), "a b c");
    }

    /// Labels are answered by their keys: not in another language.
    #[test]
    fn labels_are_not_translated() {
        let settings = Settings { language: Some("fr-FR".into()), ..Default::default() };
        assert!(instructions(Command::Describe, &settings).contains("fr-FR"));
        assert_eq!(instructions(Command::Labels, &settings), "");
    }
}
