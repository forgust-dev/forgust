//! `${{ }}` expressions, with GitHub's semantics so copied
//! workflows behave the same: loose equality, case-insensitive string
//! comparison, `&&` and `||` returning an operand.
//!
//! An expression is evaluated at one of two moments: by the server when the
//! pipeline is created (`ref`, `sha`, `event`, `vars`, `inputs`, `matrix`,
//! `github`), or by the runner while the job runs (`steps`, `env`, `job`,
//! `secrets`, `runner`, `needs`, and the status functions). Mixing them in
//! one expression is refused.

#![forbid(unsafe_code)]

use std::fmt;

const MAX_LEN: usize = 4096;
const MAX_DEPTH: usize = 50;

#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
}

impl Val {
    pub fn truthy(&self) -> bool {
        match self {
            Val::Null => false,
            Val::Bool(b) => *b,
            Val::Num(n) => *n != 0.0 && !n.is_nan(),
            Val::Str(s) => !s.is_empty(),
        }
    }

    fn to_num(&self) -> f64 {
        match self {
            Val::Null => 0.0,
            Val::Bool(b) => f64::from(u8::from(*b)),
            Val::Num(n) => *n,
            Val::Str(s) => {
                let t = s.trim();
                if t.is_empty() {
                    0.0
                } else if let Some(h) = t.strip_prefix("0x") {
                    i64::from_str_radix(h, 16).map_or(f64::NAN, |i| i as f64)
                } else {
                    t.parse().unwrap_or(f64::NAN)
                }
            }
        }
    }
}

impl fmt::Display for Val {
    /// As it lands in a string: null is empty, whole numbers have no `.0`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Val::Null => Ok(()),
            Val::Bool(b) => write!(f, "{b}"),
            Val::Num(n) if n.fract() == 0.0 && n.abs() < 1e15 => write!(f, "{}", *n as i64),
            Val::Num(n) => write!(f, "{n}"),
            Val::Str(s) => f.write_str(s),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Lit(Val),
    /// `vars.X`, `matrix['target']`: the context's name first.
    Ctx(Vec<String>),
    Not(Box<Expr>),
    Cmp(CmpOp, Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
}

/// When an expression can be evaluated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moment {
    /// Literals only: any time.
    Any,
    /// By the server, when it creates the pipeline.
    Creation,
    /// By the runner, while the job runs.
    Runtime,
}

/// Contexts known when the pipeline is created.
pub const CREATION_CONTEXTS: &[&str] = &["ref", "sha", "event", "vars", "inputs", "matrix", "github"];
/// Contexts only the runner knows.
pub const RUNTIME_CONTEXTS: &[&str] = &["steps", "env", "job", "secrets", "runner", "needs"];
/// Contexts of a function's `func.yml` only (GitLab's), beside the runtime ones.
pub const FUNCTION_CONTEXTS: &[&str] = &["func_dir", "work_dir", "output_file", "export_file"];
/// Status functions, for `if:` (the runner's, or a job's against its needs).
pub const STATUS_FUNCTIONS: &[&str] = &["success", "failure", "always", "cancelled"];
/// Functions decided when the pipeline is created only: the step agent,
/// built without the `regex` feature, doesn't have them.
pub const PLAN_TIME_FUNCTIONS: &[&str] = &["matches"];

/// (name, least arguments, most arguments)
const FUNCTIONS: &[(&str, usize, usize)] = &[
    ("contains", 2, 2),
    ("startsWith", 2, 2),
    ("endsWith", 2, 2),
    #[cfg(feature = "regex")]
    ("matches", 2, 2),
    ("format", 1, 32),
    ("join", 1, 2),
    ("toJSON", 1, 1),
    ("fromJSON", 1, 1),
    ("hash", 1, 32),
    ("hashFiles", 1, 32),
    ("success", 0, 0),
    ("failure", 0, 0),
    ("always", 0, 0),
    ("cancelled", 0, 0),
];

impl Expr {
    /// When this expression can be evaluated; an error if it mixes the two moments.
    pub fn moment(&self) -> Result<Moment, String> {
        let mut creation = None::<String>;
        let mut runtime = None::<String>;
        self.walk(&mut |e| match e {
            Expr::Ctx(path) => {
                let name = path.join(".");
                let runtime_github = path[0] == "github" && path.get(1).is_some_and(|p| p == "token");
                if RUNTIME_CONTEXTS.contains(&path[0].as_str()) || runtime_github {
                    runtime.get_or_insert(name);
                } else {
                    creation.get_or_insert(name);
                }
            }
            Expr::Call(f, _) if STATUS_FUNCTIONS.contains(&f.as_str()) => {
                runtime.get_or_insert(format!("{f}()"));
            }
            Expr::Call(f, _) if f == "hash" || f == "hashFiles" => {
                creation.get_or_insert(format!("{f}()"));
            }
            _ => {}
        });
        match (creation, runtime) {
            (Some(c), Some(r)) => Err(format!(
                "`{c}` is known when the pipeline is created and `{r}` only while the job runs: split them into two expressions"
            )),
            (Some(_), None) => Ok(Moment::Creation),
            (None, Some(_)) => Ok(Moment::Runtime),
            (None, None) => Ok(Moment::Any),
        }
    }

    /// The first runtime-only part, to name it in an error.
    pub fn runtime_part(&self) -> Option<String> {
        let mut found = None;
        self.walk(&mut |e| match e {
            Expr::Ctx(path) if RUNTIME_CONTEXTS.contains(&path[0].as_str()) => {
                found.get_or_insert(path.join("."));
            }
            Expr::Ctx(path) if path[0] == "github" && path.get(1).is_some_and(|p| p == "token") => {
                found.get_or_insert(path.join("."));
            }
            Expr::Call(f, _) if STATUS_FUNCTIONS.contains(&f.as_str()) => {
                found.get_or_insert(format!("{f}()"));
            }
            _ => {}
        });
        found
    }

    /// Whether the expression reads the context `name` (e.g. `matrix`).
    pub fn uses(&self, name: &str) -> bool {
        let mut found = false;
        self.walk(&mut |e| {
            if let Expr::Ctx(path) = e
                && path[0] == name
            {
                found = true;
            }
        });
        found
    }

    /// Whether a status function is called anywhere in it: an `if:` without
    /// one runs only when every earlier step succeeded (GitHub's rule).
    pub fn has_status(&self) -> bool {
        let mut found = false;
        self.walk(&mut |e| {
            if let Expr::Call(f, _) = e
                && STATUS_FUNCTIONS.contains(&f.as_str())
            {
                found = true;
            }
        });
        found
    }

    /// A lone status call, e.g. `always()`.
    pub fn as_status(&self) -> Option<&str> {
        match self {
            Expr::Call(f, args) if args.is_empty() && STATUS_FUNCTIONS.contains(&f.as_str()) => Some(f),
            _ => None,
        }
    }

    /// Every node, depth first.
    pub fn walk(&self, f: &mut impl FnMut(&Expr)) {
        f(self);
        match self {
            Expr::Lit(_) | Expr::Ctx(_) => {}
            Expr::Not(a) => a.walk(f),
            Expr::Cmp(_, a, b) | Expr::And(a, b) | Expr::Or(a, b) => {
                a.walk(f);
                b.walk(f);
            }
            Expr::Call(_, args) => args.iter().for_each(|a| a.walk(f)),
        }
    }
}

/// A value only the runner knows, as the step agent fills it: the one list
/// both the server (which checks expressions when the pipeline is created)
/// and the agent (which evaluates them) go by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeRef<'a> {
    /// `steps.<id>.outputs.NAME`
    StepOutput { step: &'a str, name: &'a str },
    /// `steps.<id>.outcome`
    StepOutcome(&'a str),
    /// `steps.<id>.conclusion`
    StepConclusion(&'a str),
    /// `env.NAME`
    Env(&'a str),
    /// `secrets.NAME`
    Secret(&'a str),
    /// `job.status`
    JobStatus,
    /// `runner.os`
    RunnerOs,
    /// `runner.arch`
    RunnerArch,
    /// `runner.temp`
    RunnerTemp,
    /// `runner.tool_cache`
    RunnerToolCache,
    /// `runner.debug`: `1` when debug logging is on, which it never is here
    RunnerDebug,
    /// `github.token`
    Token,
    /// `needs.<job>.outputs.NAME`: an output of a job this one needs
    NeedsOutput { job: &'a str, name: &'a str },
    /// `needs.<job>.result`: how that job ended (`success`, `failure`,
    /// `cancelled`, `skipped`)
    NeedsResult(&'a str),
}

impl<'a> RuntimeRef<'a> {
    /// What a runtime context path (`["steps", "a", "outputs", "b"]`) reads.
    pub fn of(path: &'a [String]) -> Result<Self, EvalError> {
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        let invalid = |m: String| Err(EvalError::Invalid(m));
        Ok(match p.as_slice() {
            ["steps", step, "outputs", name] => RuntimeRef::StepOutput { step, name },
            ["steps", step, "outcome"] => RuntimeRef::StepOutcome(step),
            ["steps", step, "conclusion"] => RuntimeRef::StepConclusion(step),
            ["steps", ..] => return invalid(format!("`{}`: a step has `outputs.NAME`, `outcome` and `conclusion`", p.join("."))),
            ["env", name] => RuntimeRef::Env(name),
            ["secrets", name] => RuntimeRef::Secret(name),
            ["env" | "secrets"] => return invalid(format!("`{0}` alone has no value: write `{0}.NAME`", p[0])),
            ["job", "status"] => RuntimeRef::JobStatus,
            ["job", ..] => return invalid("`job` has `status`".into()),
            ["runner", "os"] => RuntimeRef::RunnerOs,
            ["runner", "arch"] => RuntimeRef::RunnerArch,
            ["runner", "temp"] => RuntimeRef::RunnerTemp,
            ["runner", "tool_cache"] => RuntimeRef::RunnerToolCache,
            ["runner", "debug"] => RuntimeRef::RunnerDebug,
            ["runner", ..] => return invalid("`runner` has `os`, `arch`, `temp`, `tool_cache` and `debug`".into()),
            ["github", "token"] => RuntimeRef::Token,
            ["needs", job, "outputs", name] => RuntimeRef::NeedsOutput { job, name },
            ["needs", job, "result"] => RuntimeRef::NeedsResult(job),
            ["needs", ..] => return invalid(format!("`{}`: a job it needs has `outputs.NAME` and `result`", p.join("."))),
            _ => return invalid(format!("`{}` is not known while the job runs", p.join("."))),
        })
    }

    /// The job of `needs` it reads, if any.
    pub fn needed_job(&self) -> Option<&'a str> {
        match *self {
            RuntimeRef::NeedsOutput { job, .. } | RuntimeRef::NeedsResult(job) => Some(job),
            _ => None,
        }
    }

    /// The step it reads, if any.
    pub fn step(&self) -> Option<&'a str> {
        match *self {
            RuntimeRef::StepOutput { step, .. } | RuntimeRef::StepOutcome(step) | RuntimeRef::StepConclusion(step) => Some(step),
            _ => None,
        }
    }
}

// ---- parsing

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Str(String),
    Num(f64),
    Ident(String),
    Dot,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
    Not,
    Cmp(CmpOp),
    And,
    Or,
    Star,
}

fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            c if c.is_whitespace() => i += 1,
            '\'' => {
                let mut s = String::new();
                i += 1;
                loop {
                    match chars.get(i) {
                        None => return Err("a string is missing its closing `'`".into()),
                        Some('\'') if chars.get(i + 1) == Some(&'\'') => {
                            s.push('\'');
                            i += 2;
                        }
                        Some('\'') => {
                            i += 1;
                            break;
                        }
                        Some(&c) => {
                            s.push(c);
                            i += 1;
                        }
                    }
                }
                out.push(Tok::Str(s));
            }
            '"' => return Err("strings take single quotes: 'like this'".into()),
            '0'..='9' => {
                let start = i;
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '.') {
                    i += 1;
                }
                let text: String = chars[start..i].iter().collect();
                let n = match text.strip_prefix("0x") {
                    Some(h) => i64::from_str_radix(h, 16).ok().map(|i| i as f64),
                    None => text.parse().ok(),
                };
                out.push(Tok::Num(n.ok_or_else(|| format!("`{text}` is not a number"))?));
            }
            '-' if next.is_some_and(|n| n.is_ascii_digit()) => {
                let start = i;
                i += 1;
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                    i += 1;
                }
                let text: String = chars[start..i].iter().collect();
                out.push(Tok::Num(text.parse().map_err(|_| format!("`{text}` is not a number"))?));
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let start = i;
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '-') {
                    i += 1;
                }
                out.push(Tok::Ident(chars[start..i].iter().collect()));
            }
            '.' => {
                out.push(Tok::Dot);
                i += 1;
            }
            '(' => {
                out.push(Tok::LParen);
                i += 1;
            }
            ')' => {
                out.push(Tok::RParen);
                i += 1;
            }
            '[' => {
                out.push(Tok::LBracket);
                i += 1;
            }
            ']' => {
                out.push(Tok::RBracket);
                i += 1;
            }
            ',' => {
                out.push(Tok::Comma);
                i += 1;
            }
            '*' => {
                out.push(Tok::Star);
                i += 1;
            }
            '!' if next == Some('=') => {
                out.push(Tok::Cmp(CmpOp::Ne));
                i += 2;
            }
            '!' => {
                out.push(Tok::Not);
                i += 1;
            }
            '=' if next == Some('=') => {
                out.push(Tok::Cmp(CmpOp::Eq));
                i += 2;
            }
            '<' if next == Some('=') => {
                out.push(Tok::Cmp(CmpOp::Le));
                i += 2;
            }
            '<' => {
                out.push(Tok::Cmp(CmpOp::Lt));
                i += 1;
            }
            '>' if next == Some('=') => {
                out.push(Tok::Cmp(CmpOp::Ge));
                i += 2;
            }
            '>' => {
                out.push(Tok::Cmp(CmpOp::Gt));
                i += 1;
            }
            '&' if next == Some('&') => {
                out.push(Tok::And);
                i += 2;
            }
            '|' if next == Some('|') => {
                out.push(Tok::Or);
                i += 2;
            }
            '=' => return Err("`=` is not an operator: compare with `==`".into()),
            c => return Err(format!("unexpected `{c}`")),
        }
    }
    Ok(out)
}

struct Parser {
    toks: Vec<Tok>,
    at: usize,
    depth: usize,
    /// Read in a function's `func.yml`: [`FUNCTION_CONTEXTS`] are known too.
    function: bool,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.at)
    }

    fn eat(&mut self, t: &Tok) -> bool {
        if self.peek() == Some(t) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn deeper(&mut self) -> Result<(), String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH { Err("the expression nests too deeply".into()) } else { Ok(()) }
    }

    fn or(&mut self) -> Result<Expr, String> {
        self.deeper()?;
        let mut e = self.and()?;
        while self.eat(&Tok::Or) {
            e = Expr::Or(Box::new(e), Box::new(self.and()?));
        }
        self.depth -= 1;
        Ok(e)
    }

    fn and(&mut self) -> Result<Expr, String> {
        let mut e = self.eq()?;
        while self.eat(&Tok::And) {
            e = Expr::And(Box::new(e), Box::new(self.eq()?));
        }
        Ok(e)
    }

    fn eq(&mut self) -> Result<Expr, String> {
        let mut e = self.rel()?;
        while let Some(Tok::Cmp(op @ (CmpOp::Eq | CmpOp::Ne))) = self.peek().cloned() {
            self.at += 1;
            e = Expr::Cmp(op, Box::new(e), Box::new(self.rel()?));
        }
        Ok(e)
    }

    fn rel(&mut self) -> Result<Expr, String> {
        let mut e = self.unary()?;
        while let Some(Tok::Cmp(op @ (CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge))) = self.peek().cloned() {
            self.at += 1;
            e = Expr::Cmp(op, Box::new(e), Box::new(self.unary()?));
        }
        Ok(e)
    }

    fn unary(&mut self) -> Result<Expr, String> {
        if self.eat(&Tok::Not) {
            self.deeper()?;
            let e = Expr::Not(Box::new(self.unary()?));
            self.depth -= 1;
            return Ok(e);
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Result<Expr, String> {
        let mut e = self.primary()?;
        loop {
            if self.eat(&Tok::Dot) {
                let Expr::Ctx(path) = &mut e else {
                    return Err("`.` only follows a context, e.g. `vars.NAME`".into());
                };
                match self.peek().cloned() {
                    Some(Tok::Ident(name)) => {
                        self.at += 1;
                        path.push(name);
                    }
                    Some(Tok::Star) => return Err("`.*` filters are not supported yet".into()),
                    _ => return Err(format!("a name must follow `{}.`", path.join("."))),
                }
            } else if self.eat(&Tok::LBracket) {
                let Expr::Ctx(path) = &mut e else {
                    return Err("`[...]` only follows a context, e.g. `matrix['os']`".into());
                };
                let key = match self.peek().cloned() {
                    Some(Tok::Str(s)) => s,
                    Some(Tok::Num(n)) if n.fract() == 0.0 && n >= 0.0 => (n as i64).to_string(),
                    _ => return Err("an index must be a quoted name or a number".into()),
                };
                self.at += 1;
                path.push(key);
                if !self.eat(&Tok::RBracket) {
                    return Err("`[` is missing its `]`".into());
                }
            } else {
                return Ok(e);
            }
        }
    }

    fn primary(&mut self) -> Result<Expr, String> {
        let Some(t) = self.peek().cloned() else {
            return Err("the expression ends too early".into());
        };
        self.at += 1;
        match t {
            Tok::Str(s) => Ok(Expr::Lit(Val::Str(s))),
            Tok::Num(n) => Ok(Expr::Lit(Val::Num(n))),
            Tok::LParen => {
                let e = self.or()?;
                if !self.eat(&Tok::RParen) {
                    return Err("`(` is missing its `)`".into());
                }
                Ok(e)
            }
            Tok::Ident(name) => match name.as_str() {
                "true" => Ok(Expr::Lit(Val::Bool(true))),
                "false" => Ok(Expr::Lit(Val::Bool(false))),
                "null" => Ok(Expr::Lit(Val::Null)),
                _ if self.eat(&Tok::LParen) => {
                    let Some(&(_, min, max)) = FUNCTIONS.iter().find(|(f, ..)| f.eq_ignore_ascii_case(&name)) else {
                        return Err(format!("unknown function `{name}`"));
                    };
                    let mut args = Vec::new();
                    if !self.eat(&Tok::RParen) {
                        loop {
                            args.push(self.or()?);
                            if self.eat(&Tok::RParen) {
                                break;
                            }
                            if !self.eat(&Tok::Comma) {
                                return Err(format!("`{name}(` is missing its `)`"));
                            }
                        }
                    }
                    if args.len() < min || args.len() > max {
                        let want = if min == max { min.to_string() } else { format!("{min} to {max}") };
                        return Err(format!("`{name}` takes {want} argument(s), not {}", args.len()));
                    }
                    let canonical = FUNCTIONS.iter().find(|(f, ..)| f.eq_ignore_ascii_case(&name)).unwrap().0;
                    Ok(Expr::Call(canonical.to_owned(), args))
                }
                _ if CREATION_CONTEXTS.contains(&name.as_str()) || RUNTIME_CONTEXTS.contains(&name.as_str()) => Ok(Expr::Ctx(vec![name])),
                _ if self.function && FUNCTION_CONTEXTS.contains(&name.as_str()) => Ok(Expr::Ctx(vec![name])),
                _ => Err(format!("unknown name `{name}`: contexts are {}, {}", CREATION_CONTEXTS.join(", "), RUNTIME_CONTEXTS.join(", "))),
            },
            t => Err(format!("unexpected {}", describe(&t))),
        }
    }
}

fn describe(t: &Tok) -> &'static str {
    match t {
        Tok::RParen => "`)`",
        Tok::RBracket => "`]`",
        Tok::Comma => "`,`",
        Tok::Dot => "`.`",
        Tok::Star => "`*`",
        Tok::And => "`&&`",
        Tok::Or => "`||`",
        Tok::Cmp(_) => "a comparison",
        _ => "token",
    }
}

/// Parse the inside of `${{ }}`.
pub fn parse(src: &str) -> Result<Expr, String> {
    parse_in(src, false)
}

fn parse_in(src: &str, function: bool) -> Result<Expr, String> {
    if src.len() > MAX_LEN {
        return Err(format!("the expression is longer than {MAX_LEN} characters"));
    }
    let toks = lex(src)?;
    if toks.is_empty() {
        return Err("the expression is empty".into());
    }
    let mut p = Parser { toks, at: 0, depth: 0, function };
    let e = p.or()?;
    match p.peek() {
        None => Ok(e),
        Some(t) => Err(format!("unexpected {} after a complete expression", describe(t))),
    }
}

/// A string with `${{ }}` parts.
#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    Text(String),
    Expr { src: String, expr: Expr },
}

/// Split a string into text and expressions.
pub fn template(s: &str) -> Result<Vec<Part>, String> {
    template_in(s, false)
}

/// [`template`] for a string of a function's `func.yml`, where
/// [`FUNCTION_CONTEXTS`] are known too.
pub fn function_template(s: &str) -> Result<Vec<Part>, String> {
    template_in(s, true)
}

fn template_in(s: &str, function: bool) -> Result<Vec<Part>, String> {
    let mut parts = Vec::new();
    let mut rest = s;
    while let Some(start) = rest.find("${{") {
        if start > 0 {
            parts.push(Part::Text(rest[..start].to_owned()));
        }
        let inner = &rest[start + 3..];
        let end = closing(inner).ok_or("`${{` is missing its `}}`")?;
        let src = inner[..end].trim();
        let expr = parse_in(src, function).map_err(|e| format!("in `${{{{ {src} }}}}`: {e}"))?;
        parts.push(Part::Expr { src: src.to_owned(), expr });
        rest = &inner[end + 2..];
    }
    if !rest.is_empty() {
        parts.push(Part::Text(rest.to_owned()));
    }
    Ok(parts)
}

/// Where `}}` closes an expression, outside quoted strings.
fn closing(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut quoted = false;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\'' => quoted = !quoted,
            b'}' if !quoted && b.get(i + 1) == Some(&b'}') => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

/// An `if:` condition: `${{ x }}` or GitHub's bare `x`.
pub fn condition(s: &str) -> Result<Expr, String> {
    let t = s.trim();
    match t.strip_prefix("${{").and_then(|r| r.strip_suffix("}}")) {
        Some(inner) if closing(inner).is_none() => parse(inner.trim()),
        _ if t.contains("${{") => Err("an `if:` is one expression: write `${{ a && b }}`, not text around `${{ }}`".into()),
        _ => parse(t),
    }
}

// ---- evaluation

/// What an expression reads its contexts from.
pub trait Scope {
    /// The value at `path` (`["vars", "X"]`), or why there is none.
    fn get(&self, path: &[String]) -> Result<Val, EvalError>;

    /// A status function (`success()`, `failure()`, `always()`, `cancelled()`):
    /// only the runner knows the job's status.
    fn status(&self, f: &str) -> Result<Val, EvalError> {
        Err(EvalError::Invalid(format!("`{f}()` is evaluated by the runner, not here")))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvalError {
    Invalid(String),
    Unsupported(String),
}

impl fmt::Display for EvalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EvalError::Invalid(m) | EvalError::Unsupported(m) => f.write_str(m),
        }
    }
}

pub fn eval(e: &Expr, scope: &dyn Scope) -> Result<Val, EvalError> {
    Ok(match e {
        Expr::Lit(v) => v.clone(),
        Expr::Ctx(path) => scope.get(path)?,
        Expr::Not(a) => Val::Bool(!eval(a, scope)?.truthy()),
        Expr::And(a, b) => {
            let l = eval(a, scope)?;
            if l.truthy() { eval(b, scope)? } else { l }
        }
        Expr::Or(a, b) => {
            let l = eval(a, scope)?;
            if l.truthy() { l } else { eval(b, scope)? }
        }
        Expr::Cmp(op, a, b) => Val::Bool(compare(*op, &eval(a, scope)?, &eval(b, scope)?)),
        Expr::Call(f, _) if STATUS_FUNCTIONS.contains(&f.as_str()) => scope.status(f)?,
        Expr::Call(f, args) => {
            let args = args.iter().map(|a| eval(a, scope)).collect::<Result<Vec<_>, _>>()?;
            call(f, &args)?
        }
    })
}

fn compare(op: CmpOp, a: &Val, b: &Val) -> bool {
    use std::cmp::Ordering;
    let ord = match (a, b) {
        (Val::Null, Val::Null) => Some(Ordering::Equal),
        (Val::Str(x), Val::Str(y)) => Some(x.to_lowercase().cmp(&y.to_lowercase())),
        (Val::Bool(x), Val::Bool(y)) => Some(x.cmp(y)),
        _ => a.to_num().partial_cmp(&b.to_num()),
    };
    match op {
        CmpOp::Eq => ord == Some(Ordering::Equal),
        CmpOp::Ne => ord != Some(Ordering::Equal),
        CmpOp::Lt => ord == Some(Ordering::Less),
        CmpOp::Le => matches!(ord, Some(Ordering::Less | Ordering::Equal)),
        CmpOp::Gt => ord == Some(Ordering::Greater),
        CmpOp::Ge => matches!(ord, Some(Ordering::Greater | Ordering::Equal)),
    }
}

fn call(f: &str, args: &[Val]) -> Result<Val, EvalError> {
    let s = |i: usize| args[i].to_string();
    Ok(match f {
        "contains" => Val::Bool(s(0).to_lowercase().contains(&s(1).to_lowercase())),
        "startsWith" => Val::Bool(s(0).to_lowercase().starts_with(&s(1).to_lowercase())),
        "endsWith" => Val::Bool(s(0).to_lowercase().ends_with(&s(1).to_lowercase())),
        #[cfg(feature = "regex")]
        "matches" => Val::Bool(matches(&s(0), &s(1))?),
        "format" => Val::Str(format_string(&s(0), &args[1..]).map_err(EvalError::Invalid)?),
        // a string joins to itself; arrays come with fromJSON
        "join" => Val::Str(s(0)),
        "hash" | "hashFiles" => {
            return Err(EvalError::Unsupported(format!("`{f}()` (cache keys come with caches)")));
        }
        "toJSON" | "fromJSON" => return Err(EvalError::Unsupported(format!("`{f}()`"))),
        other => return Err(EvalError::Invalid(format!("`{other}()` is evaluated by the runner, not here"))),
    })
}

/// `matches(text, 'regex')`: whether the regex (RE2-like syntax, flags inline
/// as `(?i)`) finds a match in the text, as GitLab's `=~`.
#[cfg(feature = "regex")]
fn matches(text: &str, pattern: &str) -> Result<bool, EvalError> {
    let re = regex::RegexBuilder::new(pattern)
        .size_limit(1 << 20)
        .build()
        .map_err(|e| EvalError::Invalid(format!("`matches()`: not a valid pattern: {e}")))?;
    Ok(re.is_match(text))
}

/// `format('{0} and {1}', a, b)`; `{{` and `}}` are literal braces.
fn format_string(fmt: &str, args: &[Val]) -> Result<String, String> {
    let mut out = String::new();
    let mut chars = fmt.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            '{' => {
                let mut n = String::new();
                for c in chars.by_ref() {
                    if c == '}' {
                        break;
                    }
                    n.push(c);
                }
                let i: usize = n.parse().map_err(|_| format!("format: `{{{n}}}` is not an argument number"))?;
                let v = args.get(i).ok_or_else(|| format!("format: no argument {{{i}}}"))?;
                out.push_str(&v.to_string());
            }
            '}' => return Err("format: a lone `}` (write `}}`)".into()),
            c => out.push(c),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct S;
    impl Scope for S {
        fn get(&self, path: &[String]) -> Result<Val, EvalError> {
            Ok(match path.join(".").as_str() {
                "ref" => Val::Str("main".into()),
                "matrix.n" => Val::Str("3".into()),
                "vars.EMPTY" => Val::Str(String::new()),
                p => return Err(EvalError::Invalid(format!("no {p}"))),
            })
        }
    }

    fn ev(s: &str) -> Val {
        eval(&parse(s).unwrap(), &S).unwrap()
    }

    #[test]
    fn github_semantics() {
        assert_eq!(ev("ref == 'MAIN'"), Val::Bool(true));
        assert_eq!(ev("matrix.n == 3"), Val::Bool(true));
        assert_eq!(ev("matrix['n'] > 2 && 'yes' || 'no'"), Val::Str("yes".into()));
        assert_eq!(ev("vars.EMPTY || 'fallback'"), Val::Str("fallback".into()));
        assert_eq!(ev("!(ref != 'main')"), Val::Bool(true));
        assert_eq!(ev("null == null"), Val::Bool(true));
        assert_eq!(ev("startsWith(ref, 'ma') && contains('ABC', 'b')"), Val::Bool(true));
        assert_eq!(ev("format('{0}-{{x}}-{1}', ref, 1.5)"), Val::Str("main-{x}-1.5".into()));
        assert_eq!(ev("'it''s'"), Val::Str("it's".into()));
        assert_eq!(ev("1 == '1.0'"), Val::Bool(true));
    }

    #[test]
    fn moments() {
        assert_eq!(parse("ref == 'main'").unwrap().moment(), Ok(Moment::Creation));
        assert_eq!(parse("steps.a.outputs.b").unwrap().moment(), Ok(Moment::Runtime));
        assert_eq!(parse("github.token").unwrap().moment(), Ok(Moment::Runtime));
        assert_eq!(parse("'x'").unwrap().moment(), Ok(Moment::Any));
        assert!(parse("always() && ref == 'main'").unwrap().moment().unwrap_err().contains("split them"));
    }

    #[test]
    fn errors() {
        assert!(parse("ref = 'main'").unwrap_err().contains("=="));
        assert!(parse("\"x\"").unwrap_err().contains("single quotes"));
        assert!(parse("foo.bar").unwrap_err().contains("unknown name"));
        assert!(parse("func_dir").unwrap_err().contains("unknown name"));
        assert!(matches!(function_template("${{ func_dir }}/x").unwrap().as_slice(), [Part::Expr { .. }, Part::Text(_)]));
        assert!(parse("contains('a')").unwrap_err().contains("takes 2"));
        assert!(parse("nope()").unwrap_err().contains("unknown function"));
        assert!(parse("(ref").unwrap_err().contains("`)`"));
        assert!(parse("ref ref").unwrap_err().contains("after a complete"));
        assert!(parse(&"!".repeat(100)).is_err());
    }

    #[test]
    fn templates_and_conditions() {
        let t = template("a ${{ ref }} b ${{ '}}' }}").unwrap();
        assert_eq!(t.len(), 4);
        assert!(template("${{ ref").is_err());
        assert_eq!(condition("ref == 'main'").unwrap(), condition("${{ ref == 'main' }}").unwrap());
        assert!(condition("x ${{ ref }}").is_err());
        assert_eq!(condition("${{ always() }}").unwrap().as_status(), Some("always"));
        assert!(condition("failure() && steps.a.outcome == 'failure'").unwrap().has_status());
        assert!(!condition("steps.a.outcome == 'failure'").unwrap().has_status());
    }

    #[test]
    fn runtime_refs() {
        let path = |s: &str| s.split('.').map(str::to_owned).collect::<Vec<_>>();
        let p = path("steps.a.outputs.b");
        assert_eq!(RuntimeRef::of(&p), Ok(RuntimeRef::StepOutput { step: "a", name: "b" }));
        assert_eq!(RuntimeRef::of(&p).unwrap().step(), Some("a"));
        assert_eq!(RuntimeRef::of(&path("github.token")), Ok(RuntimeRef::Token));
        assert!(matches!(RuntimeRef::of(&path("steps.a.result")), Err(EvalError::Invalid(m)) if m.contains("outputs.NAME")));
        assert_eq!(RuntimeRef::of(&path("needs.b.outputs.x")).unwrap(), RuntimeRef::NeedsOutput { job: "b", name: "x" });
        assert_eq!(RuntimeRef::of(&path("needs.b.result")).unwrap(), RuntimeRef::NeedsResult("b"));
        assert!(matches!(RuntimeRef::of(&path("needs.b")), Err(EvalError::Invalid(_))));
    }

    #[cfg(feature = "regex")]
    #[test]
    fn matches_is_a_regex_search() {
        let eval = |src: &str| super::eval(&super::parse(src).unwrap(), &S);
        assert_eq!(eval("matches('release/1.2', '^release/')"), Ok(Val::Bool(true)));
        assert_eq!(eval("matches('main', '^release/')"), Ok(Val::Bool(false)));
        assert_eq!(eval("matches('Main', '(?i)^main$')"), Ok(Val::Bool(true)));
        assert!(matches!(eval("matches('x', '(')"), Err(EvalError::Invalid(m)) if m.contains("not a valid pattern")));
    }

    #[test]
    fn status_functions_ask_the_scope() {
        struct Failed;
        impl Scope for Failed {
            fn get(&self, _: &[String]) -> Result<Val, EvalError> {
                Ok(Val::Null)
            }
            fn status(&self, f: &str) -> Result<Val, EvalError> {
                Ok(Val::Bool(f == "failure" || f == "always"))
            }
        }
        assert_eq!(eval(&parse("failure() && !success()").unwrap(), &Failed), Ok(Val::Bool(true)));
        assert!(eval(&parse("always()").unwrap(), &S).is_err());
    }
}
