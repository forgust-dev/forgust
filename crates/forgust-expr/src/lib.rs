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
// whoever pushes writes these: the server evaluates them, and the runner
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

use std::fmt;

const MAX_LEN: usize = 4096;
const MAX_DEPTH: usize = 50;
/// Most operators in one expression: `a || b || c` nests one deeper with each, and what goes
/// through it takes as much stack.
const MAX_OPERATORS: usize = 500;
/// The longest text `format()` makes: one in another multiplies what it is given.
const MAX_TEXT: usize = 1 << 20;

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
                if at_runtime(path) {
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
            Expr::Ctx(path) if at_runtime(path) => {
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
                && path.first().is_some_and(|c| c == name)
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

/// Whether only the runner knows what is at this path.
fn at_runtime(path: &[String]) -> bool {
    match path {
        [github, token, ..] if github == "github" && token == "token" => true,
        [context, ..] => RUNTIME_CONTEXTS.contains(&context.as_str()),
        [] => false,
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
            [context @ ("env" | "secrets")] => return invalid(format!("`{context}` alone has no value: write `{context}.NAME`")),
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

/// The operators and the punctuation, a longer one before what it starts with.
const SYMBOLS: &[(&str, Tok)] = &[
    ("!=", Tok::Cmp(CmpOp::Ne)),
    ("==", Tok::Cmp(CmpOp::Eq)),
    ("<=", Tok::Cmp(CmpOp::Le)),
    (">=", Tok::Cmp(CmpOp::Ge)),
    ("&&", Tok::And),
    ("||", Tok::Or),
    ("!", Tok::Not),
    ("<", Tok::Cmp(CmpOp::Lt)),
    (">", Tok::Cmp(CmpOp::Gt)),
    (".", Tok::Dot),
    ("(", Tok::LParen),
    (")", Tok::RParen),
    ("[", Tok::LBracket),
    ("]", Tok::RBracket),
    (",", Tok::Comma),
    ("*", Tok::Star),
];

/// The start of `s` whose characters `keep` takes, and the rest.
fn take_while(s: &str, keep: impl Fn(char) -> bool) -> (&str, &str) {
    s.find(|c| !keep(c)).and_then(|at| s.split_at_checked(at)).unwrap_or((s, ""))
}

fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let mut out = Vec::new();
    let mut rest = src.trim_start();
    while let Some(c) = rest.chars().next() {
        let tok;
        (tok, rest) = if let Some((t, after)) = SYMBOLS.iter().find_map(|(symbol, t)| Some((t, rest.strip_prefix(symbol)?))) {
            (t.clone(), after)
        } else if let Some(quoted) = rest.strip_prefix('\'') {
            string(quoted)?
        } else if c.is_ascii_digit() {
            let (text, after) = take_while(rest, |c| c.is_ascii_alphanumeric() || c == '.');
            let n = match text.strip_prefix("0x") {
                Some(h) => i64::from_str_radix(h, 16).ok().map(|i| i as f64),
                None => text.parse().ok(),
            };
            (Tok::Num(n.ok_or_else(|| format!("`{text}` is not a number"))?), after)
        } else if let Some(digits) = rest.strip_prefix('-').filter(|r| r.starts_with(|c: char| c.is_ascii_digit())) {
            let (text, after) = take_while(digits, |c| c.is_ascii_digit() || c == '.');
            let n: f64 = text.parse().map_err(|_| format!("`-{text}` is not a number"))?;
            (Tok::Num(-n), after)
        } else if c.is_ascii_alphabetic() || c == '_' {
            let (name, after) = take_while(rest, |c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            (Tok::Ident(name.to_owned()), after)
        } else {
            return Err(match c {
                '"' => "strings take single quotes: 'like this'".into(),
                '=' => "`=` is not an operator: compare with `==`".into(),
                c => format!("unexpected `{c}`"),
            });
        };
        out.push(tok);
        rest = rest.trim_start();
    }
    Ok(out)
}

/// A string from after its opening quote, and what follows it: `''` in it is a quote.
fn string(mut rest: &str) -> Result<(Tok, &str), String> {
    let mut s = String::new();
    loop {
        let (text, after) = rest.split_once('\'').ok_or("a string is missing its closing `'`")?;
        s.push_str(text);
        match after.strip_prefix('\'') {
            Some(more) => {
                s.push('\'');
                rest = more;
            }
            None => return Ok((Tok::Str(s), after)),
        }
    }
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

    fn advance(&mut self) {
        self.at = self.at.saturating_add(1);
    }

    fn eat(&mut self, t: &Tok) -> bool {
        if self.peek() == Some(t) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn deeper(&mut self) -> Result<(), String> {
        self.depth = self.depth.saturating_add(1);
        if self.depth > MAX_DEPTH { Err("the expression nests too deeply".into()) } else { Ok(()) }
    }

    fn or(&mut self) -> Result<Expr, String> {
        self.deeper()?;
        let mut e = self.and()?;
        while self.eat(&Tok::Or) {
            e = Expr::Or(Box::new(e), Box::new(self.and()?));
        }
        self.depth = self.depth.saturating_sub(1);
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
            self.advance();
            e = Expr::Cmp(op, Box::new(e), Box::new(self.rel()?));
        }
        Ok(e)
    }

    fn rel(&mut self) -> Result<Expr, String> {
        let mut e = self.unary()?;
        while let Some(Tok::Cmp(op @ (CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge))) = self.peek().cloned() {
            self.advance();
            e = Expr::Cmp(op, Box::new(e), Box::new(self.unary()?));
        }
        Ok(e)
    }

    fn unary(&mut self) -> Result<Expr, String> {
        if self.eat(&Tok::Not) {
            self.deeper()?;
            let e = Expr::Not(Box::new(self.unary()?));
            self.depth = self.depth.saturating_sub(1);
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
                        self.advance();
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
                self.advance();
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
        self.advance();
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
                    let Some(&(canonical, min, max)) = FUNCTIONS.iter().find(|(f, ..)| f.eq_ignore_ascii_case(&name)) else {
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
    if toks.iter().filter(|t| matches!(t, Tok::And | Tok::Or | Tok::Cmp(_))).count() > MAX_OPERATORS {
        return Err(format!("the expression has more than {MAX_OPERATORS} operators"));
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
    while let Some((text, inner)) = rest.split_once("${{") {
        if !text.is_empty() {
            parts.push(Part::Text(text.to_owned()));
        }
        let (src, after) = closing(inner).ok_or("`${{` is missing its `}}`")?;
        let src = src.trim();
        let expr = parse_in(src, function).map_err(|e| format!("in `${{{{ {src} }}}}`: {e}"))?;
        parts.push(Part::Expr { src: src.to_owned(), expr });
        rest = after;
    }
    if !rest.is_empty() {
        parts.push(Part::Text(rest.to_owned()));
    }
    Ok(parts)
}

/// An expression up to the `}}` that closes it, outside quoted strings, and what follows.
fn closing(s: &str) -> Option<(&str, &str)> {
    let mut quoted = false;
    for (i, c) in s.char_indices() {
        match c {
            '\'' => quoted = !quoted,
            '}' if !quoted => {
                let (inner, end) = s.split_at_checked(i)?;
                if let Some(after) = end.strip_prefix("}}") {
                    return Some((inner, after));
                }
            }
            _ => {}
        }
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
    // the parser counted them
    let s = |i: usize| args.get(i).map(Val::to_string).unwrap_or_default();
    Ok(match f {
        "contains" => Val::Bool(s(0).to_lowercase().contains(&s(1).to_lowercase())),
        "startsWith" => Val::Bool(s(0).to_lowercase().starts_with(&s(1).to_lowercase())),
        "endsWith" => Val::Bool(s(0).to_lowercase().ends_with(&s(1).to_lowercase())),
        #[cfg(feature = "regex")]
        "matches" => Val::Bool(matches(&s(0), &s(1))?),
        "format" => Val::Str(format_string(&s(0), args.get(1..).unwrap_or_default()).map_err(EvalError::Invalid)?),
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
        if out.len() > MAX_TEXT {
            return Err(format!("format: the text is longer than {} KiB", MAX_TEXT >> 10));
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
        assert!(parse("'x").unwrap_err().contains("closing"));
        assert!(parse("1.2.3").unwrap_err().contains("`1.2.3` is not a number"));
        assert!(parse("ref & sha").unwrap_err().contains("unexpected `&`"));
        assert!(parse("ref == é").unwrap_err().contains("unexpected `é`"));
    }

    #[test]
    fn tokens() {
        assert_eq!(ev("-1.5<=-1"), Val::Bool(true));
        assert_eq!(ev("0x1F"), Val::Num(31.0));
        assert_eq!(ev(" '''é'''\t"), Val::Str("'é'".into()));
        assert_eq!(ev("''"), Val::Str(String::new()));
        assert_eq!(ev("!!'a'&&!('b'!='B')"), Val::Bool(true));
        assert_eq!(parse("steps.a-b_1['c d'][2]").unwrap(), Expr::Ctx(["steps", "a-b_1", "c d", "2"].map(str::to_owned).into()));
    }

    #[test]
    fn a_long_chain_does_not_overflow_the_stack() {
        let chain = |n: usize| vec!["0"; n].join("||");
        // on the stack of a thread of the server's
        let run = std::thread::Builder::new().stack_size(2 << 20).spawn(move || {
            assert!(parse(&chain(1365)).unwrap_err().contains("more than 500 operators"));
            // the longest one, in the deepest parentheses
            let e = parse(&format!("{}{}{}", "(".repeat(49), chain(501), ")".repeat(49))).unwrap();
            assert_eq!(e.moment(), Ok(Moment::Any));
            assert_eq!(eval(&e, &S), Ok(Val::Num(0.0)));
        });
        run.unwrap().join().unwrap();
    }

    #[test]
    fn formats_in_formats_stay_bounded() {
        let nested = |levels: usize| (0..levels).fold("'0123456789'".to_owned(), |e, _| format!("format('{}', {e})", "{0}".repeat(20)));
        assert_eq!(ev(&nested(3)).to_string().len(), 80_000);
        // 20 times longer at each level: 25 TB
        let e = eval(&parse(&nested(9)).unwrap(), &S).unwrap_err();
        assert!(e.to_string().contains("longer than 1024 KiB"), "{e}");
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
