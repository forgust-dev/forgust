//! A step's output on its way to the log: workflow commands (GitHub's
//! `::name params::message` lines) acted on, then secrets masked.
//!
//! - `::add-mask::VALUE` masks VALUE for the rest of the job;
//! - `::group::TITLE` and `::endgroup::` make a collapsed log section;
//! - `::error::`, `::warning::` and `::notice::` print a colored line,
//!   with `file`, `line` and `col` when given;
//! - `::debug::` is dropped;
//! - `::stop-commands::TOKEN` turns commands off until a `::TOKEN::` line.
//!
//! A command's own line never reaches the log. Unknown commands are shown
//! as they are. Only output read line by line can hold commands: a partial
//! line is held back only while it may still become one.

use std::sync::{Arc, Mutex};

use crate::mask::{Masker, Secrets};

/// A partial line longer than this is shown as it is, never as a command.
const LINE_MAX: usize = 64 * 1024;

pub struct StepLog {
    masker: Masker,
    /// Values `::add-mask::` added, shared with the agent as they come: a
    /// background process may keep the output open after the step ends.
    added: Arc<Mutex<Vec<String>>>,
    /// Whether commands are read at all (a step's script: yes; git: no).
    commands: bool,
    /// The start of a line not yet ended.
    held: Vec<u8>,
    /// The current line was partly shown already: the rest is text.
    mid_line: bool,
    /// While commands are stopped: the line that resumes them, `::TOKEN::`.
    stopped: Option<Vec<u8>>,
    /// The step's section name, which groups' names start with.
    section: String,
    groups: Vec<String>,
    made: usize,
}

impl StepLog {
    pub fn new(secrets: Secrets, section: String, commands: bool) -> Self {
        Self {
            masker: Masker::new(secrets),
            added: Arc::default(),
            commands,
            held: Vec::new(),
            mid_line: false,
            stopped: None,
            section,
            groups: vec![],
            made: 0,
        }
    }

    /// What can be shown of the output so far. Lines that can't be
    /// commands go to the masker together; one starting with `::` alone.
    pub fn push(&mut self, data: &[u8]) -> Vec<u8> {
        if !self.commands {
            return self.masker.push(data);
        }
        let mut out = Vec::new();
        let mut rest = data;
        // the end of a line an earlier read began
        if self.mid_line || !self.held.is_empty() {
            let Some(i) = rest.iter().position(|&b| b == b'\n') else {
                if self.mid_line {
                    out.extend(self.masker.push(rest));
                } else {
                    self.held.extend_from_slice(rest);
                    self.hold_or_show(&mut out);
                }
                return out;
            };
            let (line, after) = rest.split_at(i + 1);
            rest = after;
            if std::mem::take(&mut self.mid_line) {
                out.extend(self.masker.push(line));
            } else {
                let mut whole = std::mem::take(&mut self.held);
                whole.extend_from_slice(line);
                self.line(&whole, &mut out);
            }
        }
        let (mut plain, mut at) = (0, 0);
        while let Some(i) = rest[at..].iter().position(|&b| b == b'\n') {
            let end = at + i + 1;
            if rest[at..].starts_with(b"::") {
                out.extend(self.masker.push(&rest[plain..at]));
                self.line(&rest[at..end], &mut out);
                plain = end;
            }
            at = end;
        }
        out.extend(self.masker.push(&rest[plain..at]));
        if at < rest.len() {
            self.held.extend_from_slice(&rest[at..]);
            self.hold_or_show(&mut out);
        }
        out
    }

    /// Keep an unfinished line only while it may still become a command.
    fn hold_or_show(&mut self, out: &mut Vec<u8>) {
        let maybe = self.held.starts_with(b"::") || b"::".starts_with(&self.held);
        if !maybe || self.held.len() > LINE_MAX {
            let held = std::mem::take(&mut self.held);
            out.extend(self.masker.push(&held));
            self.mid_line = true;
        }
    }

    /// The rest, at the end of the step: open groups are closed.
    pub fn finish(&mut self) -> Vec<u8> {
        // an unfinished last line ends, so section markers start a line
        let held = std::mem::take(&mut self.held);
        let mut out = self.masker.push(&held);
        if !held.is_empty() || std::mem::take(&mut self.mid_line) {
            out.extend(self.masker.push(b"\n"));
        }
        while let Some(name) = self.groups.pop() {
            out.extend(self.masker.push(crate::section_end(&name).as_bytes()));
        }
        out.extend(self.masker.finish());
        out
    }

    /// The values the step masked so far, and those it will mask later.
    pub fn added(&self) -> Arc<Mutex<Vec<String>>> {
        self.added.clone()
    }

    /// A whole line, its `\n` included.
    fn line(&mut self, line: &[u8], out: &mut Vec<u8>) {
        if let Some(resume) = &self.stopped {
            // any token, whatever its characters: only its own line resumes commands
            if line.trim_ascii_end() == resume.as_slice() {
                self.stopped = None;
            } else {
                out.extend(self.masker.push(line));
            }
            return;
        }
        let Some((name, params, message)) = parse(line) else {
            out.extend(self.masker.push(line));
            return;
        };
        let message = unescape(message, false);
        match name {
            "add-mask" => {
                let value = message.trim().to_owned();
                if !value.is_empty() {
                    self.added.lock().unwrap_or_else(|e| e.into_inner()).push(value.clone());
                    self.masker.add(value);
                }
            }
            "group" => {
                self.made += 1;
                let section = format!("{}_g{}", self.section, self.made);
                out.extend(self.masker.push(crate::section_start(&section, &message, true).as_bytes()));
                self.groups.push(section);
            }
            "endgroup" => {
                if let Some(section) = self.groups.pop() {
                    out.extend(self.masker.push(crate::section_end(&section).as_bytes()));
                }
            }
            "error" | "warning" | "notice" => {
                let (label, color) = match name {
                    "error" => ("Error", "31;1"),
                    "warning" => ("Warning", "33;1"),
                    _ => ("Notice", "36;1"),
                };
                let param = |k: &str| {
                    params.split(',').find_map(|p| p.split_once('=').filter(|(pk, _)| pk.trim() == k).map(|(_, v)| unescape(v, true)))
                };
                let at = match (param("file"), param("line"), param("col")) {
                    (Some(f), Some(l), Some(c)) => format!("{f}:{l}:{c}: "),
                    (Some(f), Some(l), None) => format!("{f}:{l}: "),
                    (Some(f), None, _) => format!("{f}: "),
                    _ => String::new(),
                };
                let title = param("title").map(|t| format!("{t}: ")).unwrap_or_default();
                out.extend(self.masker.push(format!("\x1b[{color}m{label}: {at}{title}{message}\x1b[0m\n").as_bytes()));
            }
            "debug" => {}
            "stop-commands" => {
                let token = message.trim();
                if !token.is_empty() {
                    self.stopped = Some(format!("::{token}::").into_bytes());
                }
            }
            _ => out.extend(self.masker.push(line)),
        }
    }
}

/// `::name params::message` (its line end dropped): name, params, message.
fn parse(line: &[u8]) -> Option<(&str, &str, &str)> {
    if !line.starts_with(b"::") {
        return None;
    }
    let text = std::str::from_utf8(line).ok()?;
    let text = text.strip_suffix('\n').unwrap_or(text);
    let text = text.strip_suffix('\r').unwrap_or(text);
    let rest = text.strip_prefix("::")?;
    let end = rest.find("::")?;
    let (head, message) = (&rest[..end], &rest[end + 2..]);
    let (name, params) = head.split_once(' ').unwrap_or((head, ""));
    let valid = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    valid.then_some((name, params, message))
}

/// GitHub's escapes: `%25`, `%0D`, `%0A`; in a parameter, `%3A` and `%2C` too.
fn unescape(s: &str, param: bool) -> String {
    let mut out = s.replace("%0D", "\r").replace("%0A", "\n");
    if param {
        out = out.replace("%3A", ":").replace("%2C", ",");
    }
    out.replace("%25", "%")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(pieces: &[&str]) -> (String, Vec<String>) {
        let mut log = StepLog::new(Secrets::new(["known".to_string()]), "step_1_a".into(), true);
        let mut out = Vec::new();
        for p in pieces {
            out.extend(log.push(p.as_bytes()));
        }
        out.extend(log.finish());
        let text = String::from_utf8(out).unwrap();
        // section markers carry the time: keep their names only
        let text = text
            .lines()
            .map(|l| match l.split_once(':').filter(|(k, _)| k.starts_with("section_")) {
                Some((k, rest)) => format!("{k}:{}", rest.split_once(':').map_or(rest, |(_, n)| n)),
                None => l.to_owned(),
            })
            .collect::<Vec<_>>()
            .join("\n");
        let added = log.added().lock().unwrap().clone();
        (text, added)
    }

    #[test]
    fn masks_set_by_a_step_hide_what_follows_and_their_own_line() {
        let (text, added) = run(&["before tok-9\n::add-", "mask::tok-9\nafter tok-9 known\n"]);
        assert_eq!(text, "before tok-9\nafter [MASKED] [MASKED]");
        // handed to the agent, for the next steps
        assert_eq!(added, ["tok-9"]);
    }

    #[test]
    fn groups_become_collapsed_sections_closed_at_the_end() {
        let (text, _) = run(&["::group::Install\nnpm ci\n::endgroup::\n::endgroup::\n::group::Open\nx"]);
        assert_eq!(
            text,
            "section_start:step_1_a_g1[collapsed=true]\r\x1b[0KInstall\nnpm ci\nsection_end:step_1_a_g1\r\x1b[0K\n\
             section_start:step_1_a_g2[collapsed=true]\r\x1b[0KOpen\nx\nsection_end:step_1_a_g2\r\x1b[0K"
        );
    }

    #[test]
    fn annotations_debug_and_unknown_commands() {
        let (text, _) =
            run(&["::error file=src/a.rs,line=3::bad%0Athing\n::warning::careful\n::debug::hidden\n::nope::kept\n:: not one\n"]);
        assert_eq!(text, "\x1b[31;1mError: src/a.rs:3: bad\nthing\x1b[0m\n\x1b[33;1mWarning: careful\x1b[0m\n::nope::kept\n:: not one");
    }

    #[test]
    fn stopped_commands_are_text_until_the_token() {
        let (text, _) = run(&["::stop-commands::v1.2\n::add-mask::shown\n::v1.2::\n::add-mask::hidden\nshown hidden\n"]);
        assert_eq!(text, "::add-mask::shown\nshown [MASKED]");
    }

    #[test]
    fn ordinary_output_is_not_held_back() {
        let mut log = StepLog::new(Secrets::default(), "s".into(), true);
        assert_eq!(log.push(b"progress 10%"), b"progress 10%");
        assert_eq!(log.push(b" ::add-mask::x\n"), b" ::add-mask::x\n");
        assert_eq!(log.push(b":"), b"");
        assert_eq!(log.push(b"x"), b":x");
        // whole lines around a command, in one read
        assert_eq!(log.push(b"\na\nb\n::add-mask::b\nb c\nd"), b"\na\nb\n[MASKED] c\nd");
    }
}
