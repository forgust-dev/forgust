//! pr-agent (<https://github.com/The-PR-Agent/pr-agent>), the image's engine:
//! run in its plain-diff mode on the changes, with no forge token. It writes
//! its result as JSON, which [`super::convert`] turns into the report.
//!
//! Its settings come from Forgust only. The administrator's (the endpoint,
//! the options) are environment variables, which dynaconf reads. What a
//! merge request's author writes (its title and description) and the
//! project's guidelines are never put there: dynaconf runs the directives it
//! finds in a variable (`@format`, `@jinja`), and they could read the API key.
//! They are arguments of the command instead, which pr-agent keeps as text.
//! pr-agent is never pointed at the repository's settings (`.pr_agent.toml`):
//! a merge request could otherwise send the API key to an endpoint of its
//! choosing.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail};
use serde_json::Value;

use super::settings::Settings;
use crate::report::Command as Ask;

/// The Python that runs pr-agent in the image.
pub const PYTHON: &str = "python3";
/// The system's certificate authorities in the image (Debian's).
const SYSTEM_CAS: &str = "/etc/ssl/certs/ca-certificates.crt";
/// The longest title, description or instructions given to the model.
pub const MAX_TEXT_CHARS: usize = 20_000;
/// The model's context when the administrator did not say: pr-agent knows
/// none of an OpenAI-compatible endpoint's models.
pub const DEFAULT_CONTEXT_TOKENS: u32 = 32_768;
/// pr-agent's own log kept in the job's, from its end.
const MAX_LOG_BYTES: usize = 64 * 1024;

/// The model endpoint, as the administrator set it.
#[derive(Debug, Clone, Default)]
pub struct Endpoint {
    /// An OpenAI-compatible API's base, e.g. `http://vllm:8000/v1`.
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
    /// Extra certificate authorities (PEM) to trust besides the system's.
    pub ca_file: Option<PathBuf>,
}

/// The reviewer's options (`AI_REVIEW_<NAME>`), each pr-agent's default when unset.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Options {
    /// The model's context, in tokens: pr-agent fits the changes into it
    /// ([`DEFAULT_CONTEXT_TOKENS`] when unset).
    pub context_tokens: Option<u32>,
    /// Seconds per request to the model.
    pub timeout_secs: Option<u32>,
    pub temperature: Option<f32>,
    /// A JSON object added to every request's body (`chat_template_kwargs`, `thinking_token_budget`...).
    pub extra_body: Option<String>,
}

/// What to ask pr-agent for, on which changes.
#[derive(Debug, Clone)]
pub struct Request {
    pub command: Ask,
    /// `ask`'s question.
    pub question: Option<String>,
    /// The changes, as a unified diff.
    pub diff: String,
    pub title: String,
    pub description: String,
    /// The project's settings (`.forgust/ai.toml` of the target branch).
    pub settings: Settings,
    /// Findings asked for, at most (`review`).
    pub max_findings: usize,
}

impl Default for Request {
    fn default() -> Self {
        Request {
            command: Ask::Review,
            question: None,
            diff: String::new(),
            title: String::new(),
            description: String::new(),
            settings: Settings::default(),
            max_findings: 10,
        }
    }
}

/// What runs pr-agent: the image's, or canned answers in tests.
pub trait Engine {
    /// pr-agent's JSON output, or why there is none.
    fn run(&self, review: &Request) -> anyhow::Result<Value>;
}

/// pr-agent, run as a process.
pub struct PrAgent {
    pub endpoint: Endpoint,
    pub options: Options,
    /// The clone, at the reviewed commit: pr-agent reads the changed files there.
    pub dir: PathBuf,
    /// Where it writes its files (the diff, its output, the CA bundle).
    pub scratch: PathBuf,
}

impl Engine for PrAgent {
    fn run(&self, review: &Request) -> anyhow::Result<Value> {
        std::fs::create_dir_all(&self.scratch).with_context(|| format!("creating {}", self.scratch.display()))?;
        let diff = self.scratch.join("changes.diff");
        let out = self.scratch.join("pr-agent.json");
        std::fs::write(&diff, &review.diff).context("writing the changes")?;
        let _ = std::fs::remove_file(&out);
        let ca_bundle = match &self.endpoint.ca_file {
            Some(extra) => Some(ca_bundle(extra, &self.scratch)?),
            None => None,
        };
        for attempt in 1..=ATTEMPTS {
            let mut cmd = command(&self.endpoint, &self.options, review, &self.dir, &diff, &out, ca_bundle.as_deref());
            let run = cmd.output().context("running pr-agent")?;
            let log = format!("{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
            eprintln!("{}", tail(&log, MAX_LOG_BYTES));
            if run.status.success() && out.exists() {
                let text = std::fs::read_to_string(&out).context("reading pr-agent's output")?;
                return serde_json::from_str(&text).context("pr-agent's output is not JSON");
            }
            let why = last_error(&log).unwrap_or_else(|| format!("pr-agent exited with {}", run.status));
            if attempt == ATTEMPTS || !unreadable_answer(&log) {
                bail!("{why}");
            }
            eprintln!("the model's answer could not be read: asking again ({} of {ATTEMPTS})", attempt + 1);
        }
        unreachable!("the last attempt returns")
    }
}

/// Reviews asked for at most, when the model's answer cannot be read.
const ATTEMPTS: u32 = 2;

/// The model answered, but not with a review pr-agent could read (a small
/// model's YAML often breaks): another answer may do. Never after a timeout
/// or an endpoint's error, which asking again would only make longer.
fn unreadable_answer(log: &str) -> bool {
    let log = plain(log);
    (log.contains("Failed to parse AI prediction") || log.contains("did not contain a non-empty review mapping"))
        && !log.contains("Timeout")
}

/// The command that runs a review: no variable of the job reaches pr-agent
/// but those set here.
pub fn command(
    endpoint: &Endpoint,
    options: &Options,
    review: &Request,
    dir: &Path,
    diff: &Path,
    out: &Path,
    ca_bundle: Option<&Path>,
) -> Command {
    let mut c = Command::new(PYTHON);
    c.env_clear().current_dir(dir).stdin(Stdio::null());
    for keep in ["PATH", "HOME", "TMPDIR"] {
        if let Ok(v) = std::env::var(keep) {
            c.env(keep, v);
        }
    }
    let envs: Vec<(&str, String)> = vec![
        ("LANG", "C.UTF-8".into()),
        ("PYTHONDONTWRITEBYTECODE", "1".into()),
        ("NO_COLOR", "1".into()),
        // LiteLLM fetches its model prices from GitHub when it starts: not from a job
        ("LITELLM_LOCAL_MODEL_COST_MAP", "True".into()),
        ("LITELLM_TELEMETRY", "False".into()),
        // the model: any OpenAI-compatible API, through LiteLLM's `openai/`
        ("CONFIG__MODEL", format!("openai/{}", endpoint.model)),
        ("CONFIG__FALLBACK_MODELS", "[]".into()),
        ("CONFIG__CUSTOM_MODEL_MAX_TOKENS", options.context_tokens.unwrap_or(DEFAULT_CONTEXT_TOKENS).to_string()),
        ("OPENAI__API_BASE", endpoint.base_url.clone()),
        // LiteLLM wants a key, which an endpoint without one ignores
        ("OPENAI__KEY", endpoint.api_key.clone().filter(|k| !k.is_empty()).unwrap_or_else(|| "none".into())),
        // settings from Forgust only: none from the repository or elsewhere
        ("CONFIG__USE_REPO_SETTINGS_FILE", "false".into()),
        ("CONFIG__USE_GLOBAL_SETTINGS_FILE", "false".into()),
        ("CONFIG__ENABLE_PER_DIRECTORY_SETTINGS", "false".into()),
        ("SKILLS__ENABLED", "false".into()),
        ("ARTIFACTS__ENABLE", "false".into()),
        ("CONFIG__PUBLISH_OUTPUT_PROGRESS", "false".into()),
        ("PR_REVIEWER__NUM_MAX_FINDINGS", review.max_findings.max(1).to_string()),
        // a title of the model's, not pr-agent's "Local diff review"
        ("PR_DESCRIPTION__GENERATE_AI_TITLE", "true".into()),
    ];
    c.envs(envs);
    if let Some(n) = options.timeout_secs {
        c.env("CONFIG__AI_TIMEOUT", n.to_string());
    }
    if let Some(t) = options.temperature {
        c.env("CONFIG__TEMPERATURE", t.to_string());
    }
    if let Some(b) = &options.extra_body {
        c.env("LITELLM__EXTRA_BODY", b);
    }
    // the project's: a language checked to be a word, switches, never its text
    let s = &review.settings;
    if let Some(l) = &s.language {
        c.env("CONFIG__RESPONSE_LANGUAGE", l);
    }
    let switches = [
        ("PR_REVIEWER__REQUIRE_ESTIMATE_EFFORT_TO_REVIEW", s.review.effort),
        ("PR_REVIEWER__REQUIRE_TESTS_REVIEW", s.review.tests),
        ("PR_REVIEWER__REQUIRE_SECURITY_REVIEW", s.review.security),
        ("PR_REVIEWER__REQUIRE_RISK_ASSESSMENT", s.review.risk),
        ("PR_DESCRIPTION__ENABLE_PR_DIAGRAM", s.describe.diagram),
    ];
    for (name, on) in switches {
        if let Some(on) = on {
            c.env(name, on.to_string());
        }
    }
    if let Some(bundle) = ca_bundle {
        // aiohttp ignores the CA variables; httpx reads SSL_CERT_FILE
        c.env("SSL_CERT_FILE", bundle).env("REQUESTS_CA_BUNDLE", bundle).env("LITELLM__DISABLE_AIOHTTP", "true");
    }
    c.args(["-m", "pr_agent.cli", "--diff-file"]).arg(diff).arg("--json-output").arg(out).arg(review.command.name());
    // pr-agent quotes these two itself before reading them as YAML
    c.arg(format!("--plain_diff.title={}", one_line(&clip(&review.title, MAX_TEXT_CHARS))));
    c.arg(format!("--plain_diff.description={}", clip(&review.description, MAX_TEXT_CHARS)));
    if let Some(i) = s.instructions(review.command) {
        let section = match review.command {
            Ask::Review => "pr_reviewer",
            Ask::Describe => "pr_description",
            Ask::Ask => "pr_questions",
        };
        // a JSON string is a YAML one, quoted: dynaconf keeps `@format` as text
        let quoted = serde_json::to_string(&clip(i, MAX_TEXT_CHARS)).expect("a string serializes");
        c.arg(format!("--{section}.extra_instructions={quoted}"));
    }
    if review.command == Ask::Ask {
        c.arg(question(review.question.as_deref().unwrap_or_default()));
    }
    c
}

/// `ask`'s question as its last argument: never one pr-agent would read as
/// a setting of its own (`--openai.api_base=...`).
fn question(q: &str) -> String {
    let q = one_line(&clip(q, MAX_TEXT_CHARS));
    if q.starts_with('-') { format!("Question: {q}") } else { q }
}

/// A title on one line.
fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The system's certificate authorities and `extra`, in one file.
fn ca_bundle(extra: &Path, scratch: &Path) -> anyhow::Result<PathBuf> {
    let extra = std::fs::read_to_string(extra).with_context(|| format!("reading AI_REVIEW_CA_FILE {}", extra.display()))?;
    if !extra.contains("-----BEGIN CERTIFICATE-----") {
        bail!("AI_REVIEW_CA_FILE is not PEM");
    }
    let mut bundle = std::fs::read_to_string(SYSTEM_CAS).unwrap_or_default();
    if !bundle.is_empty() && !bundle.ends_with('\n') {
        bundle.push('\n');
    }
    bundle.push_str(&extra);
    let path = scratch.join("ca-bundle.pem");
    std::fs::write(&path, bundle).context("writing the CA bundle")?;
    Ok(path)
}

/// At most `max` characters of `s`.
fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => s[..i].to_string(),
        None => s.to_string(),
    }
}

/// The last `max` bytes of `s`.
fn tail(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut at = s.len() - max;
    while !s.is_char_boundary(at) {
        at += 1;
    }
    &s[at..]
}

/// `s` without its terminal colours (`ESC [ ... m`).
fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The message of pr-agent's last error in its log (loguru: `time | ERROR | where - message`).
fn last_error(log: &str) -> Option<String> {
    plain(log)
        .lines()
        .rev()
        .find_map(|l| {
            let (_, rest) = l.split_once("| ERROR")?;
            let msg = rest.split_once(" - ").map_or(rest, |(_, m)| m);
            Some(msg.trim().to_string())
        })
        .filter(|m| !m.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn envs(c: &Command) -> BTreeMap<String, Option<String>> {
        c.get_envs().map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_string_lossy().into_owned()))).collect()
    }

    #[test]
    fn settings_come_from_forgust_only_and_as_plain_strings() {
        let endpoint =
            Endpoint { base_url: "http://vllm:8000/v1".into(), model: "qwen".into(), api_key: Some("12345".into()), ca_file: None };
        let review = Request {
            diff: String::new(),
            title: "@format {env[OPENAI__KEY]}\nsecond line".into(),
            description: "@jinja {{ env.OPENAI__KEY }}\n[config]\nmodel = \"x\"".into(),
            settings: Settings::parse("language = \"fr-FR\"\n[review]\ninstructions = \"Check \\\"errors\\\".\\n\"\nrisk = true\n")
                .unwrap()
                .0,
            max_findings: 5,
            ..Request::default()
        };
        let options = Options { extra_body: Some(r#"{"thinking_token_budget": 4000}"#.into()), ..Default::default() };
        let c = command(&endpoint, &options, &review, Path::new("/clone"), Path::new("/s/changes.diff"), Path::new("/s/out.json"), None);
        let e = envs(&c);
        let get = |k: &str| e.get(k).cloned().flatten();
        assert_eq!(get("CONFIG__MODEL").as_deref(), Some("openai/qwen"));
        assert_eq!(get("OPENAI__API_BASE").as_deref(), Some("http://vllm:8000/v1"));
        assert_eq!(get("OPENAI__KEY").as_deref(), Some("12345"));
        assert_eq!(get("CONFIG__CUSTOM_MODEL_MAX_TOKENS").as_deref(), Some("32768"));
        assert_eq!(get("CONFIG__USE_REPO_SETTINGS_FILE").as_deref(), Some("false"));
        assert_eq!(get("PR_REVIEWER__NUM_MAX_FINDINGS").as_deref(), Some("5"));
        assert_eq!(get("LITELLM__EXTRA_BODY").as_deref(), Some(r#"{"thinking_token_budget": 4000}"#));
        assert_eq!(get("CONFIG__AI_TIMEOUT"), None, "pr-agent's default");
        assert_eq!(get("CONFIG__RESPONSE_LANGUAGE").as_deref(), Some("fr-FR"));
        assert_eq!(get("PR_REVIEWER__REQUIRE_RISK_ASSESSMENT").as_deref(), Some("true"));
        assert_eq!(get("PR_REVIEWER__REQUIRE_SECURITY_REVIEW"), None, "pr-agent's default");
        assert_eq!(get("SSL_CERT_FILE"), None);
        assert!(!e.contains_key("CI_JOB_TOKEN"), "the job's variables are not passed on");
        // what the author wrote is never in a variable, where dynaconf would run it
        assert!(e.values().flatten().all(|v| !v.contains("@format") && !v.contains("@jinja") && !v.contains("errors")), "{e:?}");
        let args: Vec<String> = c.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(
            args,
            [
                "-m",
                "pr_agent.cli",
                "--diff-file",
                "/s/changes.diff",
                "--json-output",
                "/s/out.json",
                "review",
                "--plain_diff.title=@format {env[OPENAI__KEY]} second line",
                "--plain_diff.description=@jinja {{ env.OPENAI__KEY }}\n[config]\nmodel = \"x\"",
                r#"--pr_reviewer.extra_instructions="Check \"errors\".\n""#,
            ]
        );
        assert_eq!(c.get_current_dir(), Some(Path::new("/clone")));
    }

    #[test]
    fn no_key_and_an_extra_ca() {
        let endpoint = Endpoint { base_url: "https://llm".into(), model: "m".into(), api_key: None, ca_file: None };
        let c = command(
            &endpoint,
            &Options::default(),
            &Request::default(),
            Path::new("."),
            Path::new("d"),
            Path::new("o"),
            Some(Path::new("/s/ca.pem")),
        );
        let e = envs(&c);
        assert_eq!(e["OPENAI__KEY"].as_deref(), Some("none"));
        let args: Vec<String> = c.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(!args.iter().any(|a| a.starts_with("--pr_reviewer.extra_instructions")), "no guidelines, no argument");
        assert_eq!(e["SSL_CERT_FILE"].as_deref(), Some("/s/ca.pem"));
        assert_eq!(e["LITELLM__DISABLE_AIOHTTP"].as_deref(), Some("true"));
    }

    #[test]
    fn a_question_is_one_argument_never_a_setting() {
        let endpoint = Endpoint { base_url: "http://m".into(), model: "m".into(), ..Default::default() };
        let ask = |q: &str| {
            let settings = Settings::parse("[review]\ninstructions = \"Guidelines.\"\n[ask]\ninstructions = \"Briefly.\"\n").unwrap().0;
            let r = Request { command: Ask::Ask, question: Some(q.into()), settings, ..Request::default() };
            let c = command(&endpoint, &Options::default(), &r, Path::new("."), Path::new("d"), Path::new("o"), None);
            c.get_args().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>()
        };
        let args = ask("Is page() right\nfor page 1?");
        assert_eq!(args[6], "ask");
        assert_eq!(args.last().map(String::as_str), Some("Is page() right for page 1?"));
        assert!(!args.iter().any(|a| a.starts_with("--pr_reviewer")), "the review's guidelines are the review's: {args:?}");
        assert!(args.contains(&r#"--pr_questions.extra_instructions="Briefly.""#.to_string()), "{args:?}");
        assert_eq!(ask("--openai.api_base=http://evil").last().map(String::as_str), Some("Question: --openai.api_base=http://evil"));
        let d = Request { command: Ask::Describe, ..Request::default() };
        let c = command(&endpoint, &Options::default(), &d, Path::new("."), Path::new("d"), Path::new("o"), None);
        assert_eq!(c.get_args().nth(6).map(|a| a.to_string_lossy().into_owned()).as_deref(), Some("describe"));
    }

    #[test]
    fn the_last_error_of_the_log() {
        let log = "2026-12-11 17:13:47.183 +00:00 | WARNING  | pr_agent.algo:x:1 - Error during LLM inference\n\
                   \u{1b}[32m2026-12-11 17:13:47.184 +00:00\u{1b}[0m | \u{1b}[31m\u{1b}[1mERROR   \u{1b}[0m | \u{1b}[36mpr_agent.commands.pr_reviewer\u{1b}[0m:_run_review:1109 - \u{1b}[31m\u{1b}[1mFailed to review PR: timeout\u{1b}[0m\n\
                   Failed to review PR\n";
        assert_eq!(last_error(log).as_deref(), Some("Failed to review PR: timeout"));
        assert_eq!(last_error("all good\n"), None);
    }

    #[test]
    fn only_an_answer_that_could_not_be_read_is_asked_again() {
        // the log of a failed job of the test instance
        let unreadable = "| WARNING  | pr_agent.algo.utils:load_yaml:1306 - Initial failure to parse AI prediction: mapping values are not allowed here\n\
                          | ERROR    | pr_agent.algo.utils:load_yaml:1331 - Failed to parse AI prediction after fallbacks\n\
                          | ERROR    | pr_agent.commands.pr_reviewer:_run_review:1109 - Failed to review PR: Failed to generate prediction with any model of ['openai/qwen3.5-9b']. Attempts: openai/qwen3.5-9b: FallbackEligibleError: model response did not contain a non-empty review mapping\n";
        assert!(unreadable_answer(unreadable));
        let timeout =
            "| ERROR    | x - Failed to review PR: Attempts: openai/q: Timeout: litellm.Timeout: APITimeoutError - Request timed out.\n";
        assert!(!unreadable_answer(timeout));
        assert!(!unreadable_answer("| ERROR    | x - Failed to review PR: Connection refused\n"));
    }

    #[test]
    fn clips_by_characters() {
        assert_eq!(clip("héllo", 2), "hé");
        assert_eq!(clip("hi", 5), "hi");
        assert_eq!(tail("abcdef", 2), "ef");
    }
}
