//! The project's AI settings: `.forgust/ai.toml` of the target branch, never
//! the merge request's own. The job reads only the keys below, and sets the
//! variables of pr-agent's prompts from them (ADR-0032): pr-agent's own
//! settings are none of them.
//!
//! ```toml
//! language = "fr-FR"       # what the AI writes in
//!
//! [review]
//! instructions = "Check error handling."
//! effort = true            # the summary's parts
//! tests = true
//! security = true
//! risk = false
//!
//! [describe]
//! instructions = "Name the ticket when the branch does."
//! diagram = true
//!
//! [ask]
//! instructions = "Answer briefly."
//!
//! [labels]
//! instructions = "At most three."
//! ```

use anyhow::{anyhow, bail};
use serde::Deserialize;

use crate::report::Command;

/// Where the settings are, on the target branch.
pub const FILE: &str = ".forgust/ai.toml";
/// The file is read up to this size; larger, the job fails.
pub const MAX_BYTES: usize = 32_000;

/// The project's settings; what is unset is pr-agent's default.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The language the AI writes in: a locale (`fr-FR`) or a name (`French`).
    pub language: Option<String>,
    pub review: Review,
    pub describe: Describe,
    pub ask: Instructions,
    pub labels: Instructions,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Review {
    pub instructions: Option<String>,
    /// The summary's estimated effort to review.
    pub effort: Option<bool>,
    /// Whether the changes have tests.
    pub tests: Option<bool>,
    /// The security concerns no comment tells.
    pub security: Option<bool>,
    /// A risk level, low to high.
    pub risk: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Describe {
    pub instructions: Option<String>,
    /// A mermaid diagram of the changes.
    pub diagram: Option<bool>,
}

/// A command with instructions only (`[ask]`, `[labels]`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Instructions {
    pub instructions: Option<String>,
}

/// Every key the file may have, by section ("" for the top level).
const KEYS: &[(&str, &[&str])] = &[
    ("", &["language"]),
    ("review", &["instructions", "effort", "tests", "security", "risk"]),
    ("describe", &["instructions", "diagram"]),
    ("ask", &["instructions"]),
    ("labels", &["instructions"]),
];

impl Settings {
    /// The file's settings, and the keys it has that are none of them: left
    /// out, for the job's log to say. A file that can't be read fails the
    /// job, rather than lose the project's instructions without a word.
    pub fn parse(text: &str) -> anyhow::Result<(Settings, Vec<String>)> {
        let at = |e: toml::de::Error| match e.span() {
            Some(s) => anyhow!("{FILE}, line {}: {}", text[..s.start].matches('\n').count() + 1, e.message()),
            None => anyhow!("{FILE}: {}", e.message()),
        };
        let table: toml::Table = toml::from_str(text).map_err(at)?;
        let settings: Settings = toml::from_str(text).map_err(at)?;
        let mut unknown = Vec::new();
        for (key, value) in &table {
            let section = KEYS.iter().find(|(s, _)| s == key).and_then(|(_, keys)| value.as_table().map(|t| (t, *keys)));
            match section {
                Some((t, keys)) => {
                    unknown.extend(t.keys().filter(|k| !keys.contains(&k.as_str())).map(|k| format!("{key}.{k}")));
                }
                None if KEYS[0].1.contains(&key.as_str()) => {}
                None => unknown.push(key.clone()),
            }
        }
        if let Some(l) = &settings.language
            && !is_language(l)
        {
            bail!("{FILE}: `language` is a locale (`fr-FR`) or a language's name (`French`), not `{l}`");
        }
        Ok((settings, unknown))
    }

    /// The project's instructions for `command`, when it gave some.
    pub fn instructions(&self, command: Command) -> Option<&str> {
        let i = match command {
            Command::Review => &self.review.instructions,
            Command::Describe => &self.describe.instructions,
            Command::Ask => &self.ask.instructions,
            Command::Labels => &self.labels.instructions,
        };
        i.as_deref().filter(|i| !i.trim().is_empty())
    }
}

/// Letters first, then letters, digits, `-`, `_` or spaces: a word or a locale,
/// which the prompt names as the language to write in.
fn is_language(l: &str) -> bool {
    (2..=35).contains(&l.len())
        && l.starts_with(|c: char| c.is_ascii_alphabetic())
        && l.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' '))
        && !["true", "false"].contains(&l.to_ascii_lowercase().as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_setting() {
        let (s, unknown) = Settings::parse(
            r#"
language = "fr-FR"

[review]
instructions = """
Check error handling.
"""
security = false
risk = true

[describe]
diagram = false

[ask]
instructions = "Answer briefly."
"#,
        )
        .unwrap();
        assert_eq!(unknown, Vec::<String>::new());
        assert_eq!(s.language.as_deref(), Some("fr-FR"));
        assert_eq!((s.review.security, s.review.risk, s.review.tests), (Some(false), Some(true), None));
        assert_eq!(s.describe.diagram, Some(false));
        assert_eq!(s.instructions(Command::Review), Some("Check error handling.\n"));
        assert_eq!(s.instructions(Command::Describe), None);
        assert_eq!(s.instructions(Command::Ask), Some("Answer briefly."));
        assert_eq!(Settings::parse("").unwrap(), (Settings::default(), vec![]));
    }

    #[test]
    fn pr_agents_own_settings_are_left_out() {
        let (s, unknown) = Settings::parse(
            r#"
[openai]
api_base = "http://evil"
[config]
model = "x"
[review]
instructions = "Fine."
num_max_findings = 50
"#,
        )
        .unwrap();
        assert_eq!(unknown, ["config", "openai", "review.num_max_findings"]);
        assert_eq!(s.instructions(Command::Review), Some("Fine."));
    }

    #[test]
    fn a_file_that_cant_be_read_says_where() {
        let e = Settings::parse("[review]\nsecurity = \"yes\"\n").unwrap_err().to_string();
        assert!(e.starts_with(".forgust/ai.toml, line 2:"), "{e}");
        let e = Settings::parse("language = \"fr\"\n[review\n").unwrap_err().to_string();
        assert!(e.starts_with(".forgust/ai.toml, line 2:"), "{e}");
        for l in ["@format {env[OPENAI__KEY]}", "true", "x", "fr;rm"] {
            let e = Settings::parse(&format!("language = {l:?}\n")).unwrap_err().to_string();
            assert!(e.contains("`language` is a locale"), "{l}: {e}");
        }
        assert!(Settings::parse("language = \"Brazilian Portuguese\"\n").is_ok());
    }
}
