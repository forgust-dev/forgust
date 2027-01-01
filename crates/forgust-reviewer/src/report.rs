//! What a review job leaves behind (`artifacts:reports:ai_review`), and the
//! server reads. The job is not trusted: the server checks every comment
//! against the merge request before posting it.

use serde::{Deserialize, Serialize};

/// The file the job writes, uploaded as its report.
pub const FILE: &str = "review.json";
pub const VERSION: u32 = 1;
/// Largest report the server reads.
pub const MAX_BYTES: usize = 1 << 20;
/// Longest summary and comment the server posts (longer ones are cut, marked).
pub const MAX_SUMMARY_CHARS: usize = 4000;
pub const MAX_COMMENT_CHARS: usize = 4000;
/// A suggested change replaces at most this many lines, with at most this much code.
pub const MAX_SUGGESTION_LINES: u32 = 20;
pub const MAX_SUGGESTION_CHARS: usize = 4000;
/// Longest suggested title, description and answer the server keeps.
pub const MAX_TITLE_CHARS: usize = 255;
pub const MAX_DESCRIPTION_CHARS: usize = 20_000;
pub const MAX_ANSWER_CHARS: usize = 8000;

/// What the job was asked for (`FORGUST_AI_COMMAND`), and what its report holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// `summary`, `comments` and `skipped`.
    Review,
    /// `description`.
    Describe,
    /// `answer`, to `FORGUST_AI_QUESTION`.
    Ask,
    /// `labels`, of those in `FORGUST_AI_LABELS`.
    Labels,
}

impl Command {
    pub fn name(self) -> &'static str {
        match self {
            Command::Review => "review",
            Command::Describe => "describe",
            Command::Ask => "ask",
            Command::Labels => "labels",
        }
    }

    pub fn from_name(name: &str) -> Option<Command> {
        [Command::Review, Command::Describe, Command::Ask, Command::Labels].into_iter().find(|c| c.name() == name)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub version: u32,
    /// What was reviewed: `base_sha..head_sha`.
    pub base_sha: String,
    pub head_sha: String,
    pub model: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub comments: Vec<Comment>,
    /// Files the model was not shown, and why.
    #[serde(default)]
    pub skipped: Vec<Skipped>,
    /// How many files the model was shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<u32>,
    /// How many of `skipped` the model should have read and did not: too long,
    /// past its context, or in a request that failed.
    #[serde(default)]
    pub left_out: u32,
    /// How many of those were in a request that failed: asked again, they may
    /// be read.
    #[serde(default)]
    pub failed: u32,
    /// The files were shown without the hunks that only delete lines, for
    /// lack of room.
    #[serde(default)]
    pub trimmed: bool,
    /// `describe`: a title and a description for the merge request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<Description>,
    /// `ask`: the answer (Markdown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// `labels`: the names of those that fit, of the project's (none may).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    /// The review could not be made (the endpoint failed, nothing usable came back).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Report {
    /// A report of this version on `base_sha..head_sha` by `model`, empty.
    pub fn new(base_sha: &str, head_sha: &str, model: &str) -> Report {
        Report { version: VERSION, base_sha: base_sha.into(), head_sha: head_sha.into(), model: model.into(), ..Default::default() }
    }
}

/// A comment on one line: `new_line` (a line of the new file, added or kept)
/// or `old_line` (a removed line of the old file).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Comment {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_line: Option<u32>,
    pub body: String,
    /// A change ready to apply, on lines of the new file (`new_line` comments only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<Suggestion>,
}

/// Replace lines `from_line..=to_line` of the new file, which read `original`
/// (checked by the server against the file), with `code`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Suggestion {
    pub from_line: u32,
    pub to_line: u32,
    pub original: String,
    /// The replacement; empty deletes the lines.
    pub code: String,
}

/// A suggested title and description (Markdown).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Description {
    pub title: String,
    pub body: String,
}

/// A label of the project's the model may choose (`FORGUST_AI_LABELS`, a JSON list).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LabelChoice {
    pub name: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Skipped {
    pub path: String,
    pub reason: String,
}
