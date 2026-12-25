//! Errors that name the file, the line, the column and the key.

use std::fmt;

/// A place in a workflow file: line and column, both from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Pos {
    pub line: usize,
    pub col: usize,
}

impl Pos {
    pub const START: Pos = Pos { line: 1, col: 1 };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// Not YAML.
    Yaml,
    /// YAML, but not a valid workflow.
    Invalid,
    /// Valid in the format, not supported by this version yet.
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub struct Error {
    pub kind: ErrorKind,
    /// Set by [`crate::parse`]: the workflow's path in the repository.
    pub file: String,
    pub pos: Pos,
    /// Where in the document, e.g. `jobs.test.steps[1].run`; empty at the top.
    pub path: String,
    pub message: String,
}

impl Error {
    pub fn yaml(pos: Pos, message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Yaml, pos, "", message)
    }

    pub fn invalid(pos: Pos, path: &str, message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Invalid, pos, path, message)
    }

    pub fn unsupported(pos: Pos, path: &str, message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Unsupported, pos, path, message)
    }

    fn new(kind: ErrorKind, pos: Pos, path: &str, message: impl Into<String>) -> Self {
        Self { kind, file: String::new(), pos, path: path.to_owned(), message: message.into() }
    }

    /// What it says, without where.
    pub fn said(&self) -> String {
        let later = if self.kind == ErrorKind::Unsupported { "not supported yet: " } else { "" };
        format!("{later}{}", self.message)
    }
}

impl fmt::Display for Error {
    /// `.forgust/workflows/ci.yml:12:7: jobs.test.steps[0]: unknown key `rn` (did you mean `run`?)`
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.file.is_empty() {
            write!(f, "{}:", self.file)?;
        }
        write!(f, "{}:{}: ", self.pos.line, self.pos.col)?;
        if !self.path.is_empty() {
            write!(f, "{}: ", self.path)?;
        }
        f.write_str(&self.said())
    }
}

/// Every error found in a file, in file order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Errors(pub Vec<Error>);

impl fmt::Display for Errors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, e) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str("\n")?;
            }
            write!(f, "{e}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Errors {}
