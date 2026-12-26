//! From YAML to a checked [`Workflow`]: unknown keys (with a suggestion),
//! wrong types, bad expressions, unknown or circular `needs`. Every error of
//! the file is collected, each with its line.

use forgust_runner_protocol::job::{HealthCheck, PullPolicy, Shell};
use indexmap::IndexMap;

use crate::error::{Error, Errors, Pos};
use crate::expr::{self, Moment, Part};
use crate::model::*;
use crate::refs::ActionRef;
use crate::yaml::{self, Key, Node, Value};

type Map = [(Key, Node)];

/// Keys a later version will read: refused with "not supported yet".
type Later<'a> = &'a [(&'a str, &'a str)];
/// Keys from other formats, with what to write instead.
type Hints<'a> = &'a [(&'a str, &'a str)];

const MAX_JOBS: usize = 256;
const MAX_STEPS: usize = 256;
/// GitLab's limit too.
const MAX_CACHES: usize = 4;
const MAX_SECRETS: usize = 50;

/// `.forgust/workflows/ci.yml` → `ci`.
fn stem(file: &str) -> &str {
    let name = file.rsplit('/').next().unwrap_or(file);
    name.strip_suffix(".yml").or_else(|| name.strip_suffix(".yaml")).unwrap_or(name)
}

pub fn name_of(source: &str, file: &str) -> String {
    let name = match yaml::parse(source) {
        Ok(Node { value: Value::Map(m), .. }) => get(&m, "name").and_then(scalar),
        _ => None,
    };
    name.unwrap_or_else(|| stem(file).to_owned())
}

/// `builtin`: a workflow Forgust writes itself (built-in Renovate, scanners,
/// AI review, SBOMs): no `on:` (the server starts it), and the
/// reports only those upload.
pub fn workflow(source: &str, file: &str, builtin: bool) -> Result<Workflow, Errors> {
    let with_file = |mut e: Error| {
        e.file = file.to_owned();
        e
    };
    let root = yaml::parse(source).map_err(|e| Errors(vec![with_file(e)]))?;
    let mut r = Reader { errs: Vec::new(), builtin };
    let wf = r.workflow(&root, file);
    match wf {
        Some(wf) if r.errs.is_empty() => Ok(wf),
        _ => {
            let mut errs: Vec<Error> = r.errs.into_iter().map(with_file).collect();
            errs.sort_by_key(|e| e.pos);
            errs.dedup();
            Err(Errors(errs))
        }
    }
}

/// Whose `if:` it is: what it may read depends on it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum IfOf {
    Workflow,
    Job,
    Step,
}

struct Reader {
    errs: Vec<Error>,
    builtin: bool,
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() { key.to_owned() } else { format!("{path}.{key}") }
}

fn get<'a>(m: &'a Map, key: &str) -> Option<&'a Node> {
    m.iter().find(|(k, _)| k.name == key).map(|(_, v)| v)
}

fn scalar(n: &Node) -> Option<String> {
    match &n.value {
        Value::Str(s) => Some(s.clone()),
        Value::Int(i) => Some(i.to_string()),
        Value::Float(f) => Some(f.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// The closest known key, if it's a likely typo.
fn suggest<'a>(word: &str, known: &[&'a str]) -> Option<&'a str> {
    known.iter().map(|k| (distance(word, k), *k)).filter(|(d, k)| *d <= 2 && *d < k.len()).min_by_key(|(d, _)| *d).map(|(_, k)| k)
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push((prev[j] + usize::from(ca != *cb)).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

fn valid_name(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
        && c.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && s.len() <= 100
}

fn valid_env_name(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|f| f.is_ascii_alphabetic() || f == '_') && c.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `30m`, `1h 30m`, `90s`, `500ms`, `2 days`, `1 week`: milliseconds. A
/// month is 30 days and a year 365, as the server counts them.
pub(crate) fn duration_ms(s: &str) -> Result<u64, String> {
    let bad = || format!("`{s}` is not a duration: write e.g. `30s`, `10m` or `1h 30m`");
    let mut total: u64 = 0;
    let mut rest = s.trim();
    if rest.is_empty() {
        return Err(bad());
    }
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        if digits == 0 {
            return Err(bad());
        }
        let n: u64 = rest[..digits].parse().map_err(|_| bad())?;
        rest = rest[digits..].trim_start();
        let unit_len = rest.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len());
        let ms = match &rest[..unit_len] {
            "ms" => 1,
            "s" | "sec" | "secs" | "second" | "seconds" => 1_000,
            "m" | "min" | "mins" | "minute" | "minutes" => 60_000,
            "h" | "hr" | "hour" | "hours" => 3_600_000,
            "d" | "day" | "days" => 86_400_000,
            "w" | "week" | "weeks" => 7 * 86_400_000,
            "mo" | "month" | "months" => 30 * 86_400_000,
            "y" | "year" | "years" => 365 * 86_400_000,
            "" => return Err(format!("`{s}`: add a unit, e.g. `{n}m`")),
            _ => return Err(bad()),
        };
        total = n.checked_mul(ms).and_then(|v| total.checked_add(v)).ok_or_else(bad)?;
        rest = rest[unit_len..].trim_start();
    }
    Ok(total)
}

/// Split a command line as a POSIX shell would (quotes and backslashes; no expansion).
pub(crate) fn split_words(s: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => cur.push(c),
                        None => return Err("a `'` is not closed".into()),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(c @ ('"' | '\\' | '$' | '`')) => cur.push(c),
                            Some(c) => {
                                cur.push('\\');
                                cur.push(c);
                            }
                            None => return Err("a `\"` is not closed".into()),
                        },
                        Some(c) => cur.push(c),
                        None => return Err("a `\"` is not closed".into()),
                    }
                }
            }
            '\\' => {
                in_word = true;
                if let Some(c) = chars.next() {
                    cur.push(c);
                }
            }
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            c => {
                in_word = true;
                cur.push(c);
            }
        }
    }
    if in_word {
        words.push(cur);
    }
    Ok(words)
}

impl Reader {
    fn err(&mut self, pos: Pos, path: &str, msg: impl Into<String>) {
        self.errs.push(Error::invalid(pos, path, msg));
    }

    fn map<'a>(&mut self, n: &'a Node, path: &str) -> Option<&'a Map> {
        match &n.value {
            Value::Map(m) => Some(m),
            Value::Null => Some(&[]),
            _ => {
                self.err(n.pos, path, format!("expected a mapping, found {}", n.type_name()));
                None
            }
        }
    }

    fn seq<'a>(&mut self, n: &'a Node, path: &str) -> Option<&'a [Node]> {
        match &n.value {
            Value::Seq(s) => Some(s),
            _ => {
                self.err(n.pos, path, format!("expected a list, found {}", n.type_name()));
                None
            }
        }
    }

    fn keys(&mut self, m: &Map, path: &str, known: &[&str], later: Later, hints: Hints) {
        for (k, _) in m {
            let name = k.name.as_str();
            if known.contains(&name) {
                continue;
            }
            let at = join(path, name);
            if let Some((_, what)) = later.iter().find(|(l, _)| *l == name) {
                self.errs.push(Error::unsupported(k.pos, &at, format!("`{name}` ({what})")));
            } else if let Some((_, hint)) = hints.iter().find(|(h, _)| *h == name) {
                self.err(k.pos, &at, format!("unknown key `{name}`: {hint}"));
            } else if let Some(s) = suggest(name, known) {
                self.err(k.pos, &at, format!("unknown key `{name}` (did you mean `{s}`?)"));
            } else {
                self.err(k.pos, &at, format!("unknown key `{name}`; known here: {}", known.join(", ")));
            }
        }
    }

    fn string(&mut self, n: &Node, path: &str) -> Option<String> {
        let s = scalar(n);
        if s.is_none() {
            self.err(n.pos, path, format!("expected a string, found {}", n.type_name()));
        }
        s
    }

    /// A string that may hold `${{ }}`; `creation` refuses runtime-only parts.
    fn text(&mut self, n: &Node, path: &str, creation: bool) -> Option<Text> {
        let value = self.string(n, path)?;
        match expr::template(&value) {
            Err(e) => self.err(n.pos, path, e),
            Ok(parts) => {
                for p in parts {
                    let Part::Expr { src, expr } = p else { continue };
                    match expr.moment() {
                        Err(e) => self.err(n.pos, path, format!("in `${{{{ {src} }}}}`: {e}")),
                        Ok(Moment::Runtime) if creation => {
                            let part = expr.runtime_part().unwrap_or_default();
                            self.err(
                                n.pos,
                                path,
                                format!(
                                    "this value is decided when the pipeline is created, and `{part}` is only known while the job runs"
                                ),
                            );
                        }
                        Ok(_) => {}
                    }
                }
            }
        }
        Some(Text { value, pos: n.pos, path: path.to_owned() })
    }

    /// One string or a list of them.
    fn strings(&mut self, n: &Node, path: &str) -> Option<Vec<String>> {
        match &n.value {
            Value::Seq(items) => {
                let mut out = Vec::with_capacity(items.len());
                for (i, item) in items.iter().enumerate() {
                    out.push(self.string(item, &format!("{path}[{i}]"))?);
                }
                Some(out)
            }
            _ => self.string(n, path).map(|s| vec![s]),
        }
    }

    fn bool(&mut self, n: &Node, path: &str) -> Option<bool> {
        match n.value {
            Value::Bool(b) => Some(b),
            _ => {
                self.err(n.pos, path, format!("expected true or false, found {}", n.type_name()));
                None
            }
        }
    }

    fn uint(&mut self, n: &Node, path: &str, max: u64) -> Option<u64> {
        match n.value {
            Value::Int(i) if (0..=max as i64).contains(&i) => Some(i as u64),
            _ => {
                self.err(n.pos, path, format!("expected a whole number from 0 to {max}"));
                None
            }
        }
    }

    fn duration_ms(&mut self, n: &Node, path: &str) -> Option<u64> {
        let s = self.string(n, path)?;
        match duration_ms(&s) {
            Ok(ms) => Some(ms),
            Err(e) => {
                self.err(n.pos, path, e);
                None
            }
        }
    }

    fn duration_secs(&mut self, n: &Node, path: &str) -> Option<u64> {
        self.duration_ms(n, path).map(|ms| ms.div_ceil(1000))
    }

    fn env(&mut self, n: &Node, path: &str) -> Vec<(String, Text)> {
        let Some(m) = self.map(n, path) else { return vec![] };
        let mut out = Vec::with_capacity(m.len());
        for (k, v) in m {
            let at = join(path, &k.name);
            if !valid_env_name(&k.name) {
                self.err(k.pos, &at, "a variable name has letters, digits and `_`, and doesn't start with a digit");
                continue;
            }
            let text = match v.value {
                Value::Null => Some(Text { value: String::new(), pos: v.pos, path: at.clone() }),
                _ => self.text(v, &at, false),
            };
            if let Some(t) = text {
                out.push((k.name.clone(), t));
            }
        }
        out
    }

    /// A list of words, or one string split like a shell would.
    fn command(&mut self, n: &Node, path: &str) -> Option<Vec<String>> {
        match &n.value {
            Value::Seq(_) => self.strings(n, path),
            _ => {
                let s = self.string(n, path)?;
                match split_words(&s) {
                    Ok(w) => Some(w),
                    Err(e) => {
                        self.err(n.pos, path, e);
                        None
                    }
                }
            }
        }
    }

    /// `of`: whose `if:` it is.
    fn condition(&mut self, n: &Node, path: &str, of: IfOf) -> Option<Condition> {
        let (expr, src) = match &n.value {
            Value::Bool(b) => (expr::Expr::Lit(expr::Val::Bool(*b)), b.to_string()),
            _ => {
                let s = self.string(n, path)?;
                match expr::condition(&s) {
                    Ok(e) => (e, s),
                    Err(e) => {
                        self.err(n.pos, path, e);
                        return None;
                    }
                }
            }
        };
        match expr.moment() {
            Err(e) => {
                self.err(n.pos, path, e);
                return None;
            }
            Ok(Moment::Runtime) if of == IfOf::Workflow || of == IfOf::Job && expr.as_status().is_none() => {
                let part = expr.runtime_part().unwrap_or_default();
                let whose = if of == IfOf::Workflow { "a workflow's" } else { "a job's" };
                self.err(
                    n.pos,
                    path,
                    format!("{whose} `if:` is decided when the pipeline is created, and `{part}` is only known while a job runs"),
                );
                return None;
            }
            Ok(_) => {}
        }
        Some(Condition { expr, src, pos: n.pos, path: path.to_owned() })
    }

    // ---- the workflow

    fn workflow(&mut self, root: &Node, file: &str) -> Option<Workflow> {
        let m = self.map(root, "")?;
        self.keys(
            m,
            "",
            &["name", "on", "if", "env", "defaults", "jobs", "concurrency"],
            &[("permissions", "the job token's rights are fixed for now"), ("run-name", "pipelines are named after their workflow")],
            &[
                ("stages", "there are no stages: order jobs with `needs:`"),
                ("variables", "use `env:`"),
                ("workflow", "triggers go in `on:`, and a condition in `if:`"),
                ("rules", "use `on:` with its filters, and `if:`"),
                ("include", "each workflow is one file"),
                ("default", "use `defaults:`"),
            ],
        );
        let name = get(m, "name").and_then(|n| self.string(n, "name")).unwrap_or_else(|| stem(file).to_owned());

        let on = match get(m, "on") {
            Some(n) => self.triggers(n),
            None if self.builtin => Triggers::default(),
            None => {
                self.err(root.pos, "", "add `on:` with the events that start this workflow, e.g. `on: push`");
                Triggers::default()
            }
        };
        if let Some(n) = get(m, "on")
            && on.workflow.as_ref().is_some_and(|f| f.workflows.contains(&name))
        {
            self.err(n.pos, "on.workflow", format!("`{name}` is this workflow: it can't start when it ends itself"));
        }
        let condition = get(m, "if").and_then(|n| self.condition(n, "if", IfOf::Workflow));
        let env = get(m, "env").map(|n| self.env(n, "env")).unwrap_or_default();
        let defaults = get(m, "defaults").map(|n| self.defaults(n)).unwrap_or_default();
        let concurrency = get(m, "concurrency").and_then(|n| self.concurrency(n, "concurrency"));

        let mut jobs = IndexMap::new();
        match get(m, "jobs") {
            None => self.err(root.pos, "", "add `jobs:`"),
            Some(n) => {
                if let Some(jm) = self.map(n, "jobs") {
                    if jm.is_empty() {
                        self.err(n.pos, "jobs", "a workflow needs at least one job");
                    }
                    if jm.len() > MAX_JOBS {
                        self.err(n.pos, "jobs", format!("at most {MAX_JOBS} jobs in a workflow"));
                    }
                    for (k, v) in jm {
                        let path = format!("jobs.{}", k.name);
                        if !valid_name(&k.name) {
                            self.err(k.pos, &path, "a job name starts with a letter or `_`, then letters, digits, `-` or `_`");
                            continue;
                        }
                        if let Some(job) = self.job(&k.name, k.pos, v, &path, &defaults) {
                            jobs.insert(k.name.clone(), job);
                        }
                    }
                }
            }
        }
        self.check_needs(&jobs);
        self.check_on_stop(&jobs);
        Some(Workflow { file: file.to_owned(), name, on, condition, env, defaults, concurrency, jobs })
    }

    fn defaults(&mut self, n: &Node) -> Defaults {
        let mut d = Defaults::default();
        let Some(m) = self.map(n, "defaults") else { return d };
        self.keys(m, "defaults", &["image", "runs-on", "run"], &[], &[("services", "set `services:` on each job")]);
        d.image = get(m, "image").and_then(|n| self.image(n, "defaults.image"));
        d.runs_on = get(m, "runs-on").map(|n| self.runs_on(n, "defaults.runs-on")).unwrap_or_default();
        if let Some(run) = get(m, "run")
            && let Some(rm) = self.map(run, "defaults.run")
        {
            self.keys(rm, "defaults.run", &["shell", "working-directory"], &[], &[]);
            d.shell = get(rm, "shell").and_then(|n| self.shell(n, "defaults.run.shell"));
            d.working_directory = get(rm, "working-directory").and_then(|n| self.text(n, "defaults.run.working-directory", false));
        }
        d
    }

    fn runs_on(&mut self, n: &Node, path: &str) -> Vec<Text> {
        match &n.value {
            Value::Seq(items) => items.iter().enumerate().filter_map(|(i, t)| self.text(t, &format!("{path}[{i}]"), true)).collect(),
            _ => self.text(n, path, true).into_iter().collect(),
        }
    }

    fn image(&mut self, n: &Node, path: &str) -> Option<ImageSpec> {
        match &n.value {
            Value::Map(m) => {
                self.keys(
                    m,
                    path,
                    &["name", "entrypoint", "pull-policy", "platform"],
                    &[("credentials", "private images use the project's registry credentials")],
                    &[("pull_policy", "write `pull-policy`"), ("docker", "use `platform:`")],
                );
                let Some(name) = get(m, "name") else {
                    self.err(n.pos, path, "add `name:`, the image to use");
                    return None;
                };
                let name = self.text(name, &join(path, "name"), true)?;
                let entrypoint = get(m, "entrypoint").and_then(|e| self.command(e, &join(path, "entrypoint")));
                let pull_policy = get(m, "pull-policy").and_then(|v| {
                    let at = join(path, "pull-policy");
                    let s = self.string(v, &at)?;
                    let known = [PullPolicy::Always, PullPolicy::IfNotPresent, PullPolicy::Never];
                    let found = known.into_iter().find(|p| p.name() == s);
                    if found.is_none() {
                        self.err(v.pos, &at, format!("`{s}` is not a pull policy: `always`, `if-not-present` or `never`"));
                    }
                    found
                });
                let platform = get(m, "platform").and_then(|v| self.text(v, &join(path, "platform"), true));
                if let Some(t) = &platform
                    && !t.value.contains("${{")
                    && let Err(e) = check_platform(&t.value)
                {
                    self.err(t.pos, &t.path, e);
                }
                Some(ImageSpec { name, entrypoint, pull_policy, platform })
            }
            _ => {
                let name = self.text(n, path, true)?;
                if name.value.trim().is_empty() {
                    self.err(n.pos, path, "the image name is empty");
                    return None;
                }
                Some(ImageSpec { name, entrypoint: None, pull_policy: None, platform: None })
            }
        }
    }

    fn shell(&mut self, n: &Node, path: &str) -> Option<Shell> {
        let s = self.string(n, path)?;
        Shell::from_name(&s).map_err(|e| self.err(n.pos, path, e)).ok()
    }

    // ---- triggers

    fn triggers(&mut self, n: &Node) -> Triggers {
        let mut t = Triggers::default();
        let events: Vec<(String, Pos, Option<&Node>)> = match &n.value {
            Value::Str(s) => vec![(s.clone(), n.pos, None)],
            Value::Seq(items) => {
                items.iter().enumerate().filter_map(|(i, e)| self.string(e, &format!("on[{i}]")).map(|s| (s, e.pos, None))).collect()
            }
            Value::Map(m) => m.iter().map(|(k, v)| (k.name.clone(), k.pos, Some(v))).collect(),
            _ => {
                self.err(n.pos, "on", format!("expected an event, a list or a mapping, found {}", n.type_name()));
                return t;
            }
        };
        if events.is_empty() {
            self.err(n.pos, "on", "name at least one event");
        }
        const EVENTS: &[&str] = &["push", "tag", "merge_request", "schedule", "manual", "workflow", "api"];
        const HINTS: &[(&str, &str)] = &[
            ("pull_request", "use `merge_request`"),
            ("pull_request_target", "use `merge_request` (it runs the workflows of the merge request's head commit)"),
            ("workflow_dispatch", "use `manual`"),
            ("workflow_run", "use `workflow`"),
            ("repository_dispatch", "use `api`"),
            ("create", "use `tag` or `push`"),
        ];
        let empty = Node { pos: n.pos, value: Value::Null };
        for (event, pos, v) in events {
            let path = format!("on.{event}");
            let v = v.unwrap_or(&empty);
            match event.as_str() {
                "push" => t.push = self.ref_filter(v, &path, true),
                "tag" => t.tag = self.ref_filter(v, &path, false),
                "merge_request" => t.merge_request = self.mr_filter(v, &path),
                "schedule" => {
                    t.schedule = self.schedule(v, &path);
                    if t.schedule.is_empty() {
                        self.err(pos, &path, "add the times, e.g. `schedule: [{ cron: \"0 3 * * *\" }]`");
                    }
                }
                "manual" => t.manual = self.manual(v, &path),
                "workflow" => t.workflow = self.workflow_filter(v, &path),
                "api" => {
                    if !matches!(v.value, Value::Null) {
                        self.err(v.pos, &path, "`api` takes no options");
                    }
                    t.api = true;
                }
                other => match HINTS.iter().find(|(h, _)| *h == other) {
                    Some((_, hint)) => self.err(pos, &path, format!("unknown event `{other}`: {hint}")),
                    None => match suggest(other, EVENTS) {
                        Some(s) => self.err(pos, &path, format!("unknown event `{other}` (did you mean `{s}`?)")),
                        None => self.err(pos, &path, format!("unknown event `{other}`; events are {}", EVENTS.join(", "))),
                    },
                },
            }
        }
        t
    }

    fn patterns(&mut self, m: &Map, key: &str, path: &str) -> Option<Vec<String>> {
        let n = get(m, key)?;
        let at = join(path, key);
        let list = self.strings(n, &at)?;
        for p in &list {
            if let Err(e) = crate::trigger::check_pattern(p) {
                self.err(n.pos, &at, e);
            }
        }
        Some(list)
    }

    /// A job's `exists:`: patterns of the repository's files. What could
    /// match none is refused: the job would never run.
    fn exists(&mut self, m: &Map, path: &str) -> Option<Vec<String>> {
        let list = self.patterns(m, "exists", path)?;
        let (pos, at) = (get(m, "exists")?.pos, join(path, "exists"));
        for p in &list {
            let body = p.strip_prefix('!').unwrap_or(p);
            if body.contains("${{") {
                self.err(pos, &at, format!("`{p}`: patterns are written out, without `${{{{ }}}}`"));
            } else if ["/", "./", "../"].iter().any(|s| body.starts_with(s)) {
                self.err(pos, &at, format!("`{p}`: write the path from the repository's root, e.g. `docker/Dockerfile`"));
            } else if body.ends_with('/') {
                self.err(pos, &at, format!("`{p}` is a folder: write `{p}**` for the files in it"));
            }
        }
        if !list.iter().any(|p| !p.starts_with('!')) {
            self.err(pos, &at, "name a file or a pattern that must be there, e.g. `exists: Dockerfile`");
        }
        Some(list)
    }

    fn exclusive(&mut self, m: &Map, path: &str, a: &str, b: &str) {
        if let (Some(_), Some(n)) = (get(m, a), get(m, b)) {
            self.err(n.pos, &join(path, b), format!("use `{a}` or `{b}`, not both (`{a}` can exclude with `!pattern`)"));
        }
    }

    fn ref_filter(&mut self, n: &Node, path: &str, push: bool) -> Option<RefFilter> {
        let m = self.map(n, path)?;
        let known: &[&str] =
            if push { &["branches", "branches-ignore", "tags", "tags-ignore", "paths", "paths-ignore"] } else { &["tags", "tags-ignore"] };
        self.keys(m, path, known, &[], &[]);
        for (a, b) in [("branches", "branches-ignore"), ("tags", "tags-ignore"), ("paths", "paths-ignore")] {
            self.exclusive(m, path, a, b);
        }
        Some(RefFilter {
            branches: self.patterns(m, "branches", path),
            branches_ignore: self.patterns(m, "branches-ignore", path),
            tags: self.patterns(m, "tags", path),
            tags_ignore: self.patterns(m, "tags-ignore", path),
            paths: self.patterns(m, "paths", path),
            paths_ignore: self.patterns(m, "paths-ignore", path),
        })
    }

    fn mr_filter(&mut self, n: &Node, path: &str) -> Option<MergeRequestFilter> {
        let m = self.map(n, path)?;
        self.keys(m, path, &["branches", "branches-ignore", "paths", "paths-ignore", "types"], &[], &[]);
        self.exclusive(m, path, "branches", "branches-ignore");
        self.exclusive(m, path, "paths", "paths-ignore");
        let mut types = Vec::new();
        if let Some(t) = get(m, "types") {
            for s in self.strings(t, &join(path, "types")).unwrap_or_default() {
                match MergeRequestAction::ALL.iter().find(|(name, _)| *name == s) {
                    Some((_, a)) => types.push(*a),
                    None => self.err(t.pos, &join(path, "types"), format!("unknown type `{s}`: use opened, updated or reopened")),
                }
            }
        }
        Some(MergeRequestFilter {
            branches: self.patterns(m, "branches", path),
            branches_ignore: self.patterns(m, "branches-ignore", path),
            paths: self.patterns(m, "paths", path),
            paths_ignore: self.patterns(m, "paths-ignore", path),
            types,
        })
    }

    fn schedule(&mut self, n: &Node, path: &str) -> Vec<Cron> {
        let Some(items) = self.seq(n, path) else { return vec![] };
        let mut out = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let at = format!("{path}[{i}]");
            let (cron, timezone) = match &item.value {
                Value::Map(m) => {
                    self.keys(m, &at, &["cron", "timezone"], &[], &[]);
                    let cron = match get(m, "cron") {
                        Some(c) => self.string(c, &join(&at, "cron")),
                        None => {
                            self.err(item.pos, &at, "add `cron:`");
                            None
                        }
                    };
                    let tz = match get(m, "timezone") {
                        Some(z) => match self.string(z, &join(&at, "timezone")) {
                            Some(z) if z.parse::<chrono_tz::Tz>().is_ok() => Some(z),
                            Some(z) => {
                                self.err(item.pos, &join(&at, "timezone"), format!("unknown time zone `{z}`, e.g. `Europe/Paris`"));
                                None
                            }
                            None => None,
                        },
                        None => Some("UTC".to_owned()),
                    };
                    (cron, tz)
                }
                _ => (self.string(item, &at), Some("UTC".to_owned())),
            };
            if let (Some(cron), Some(timezone)) = (cron, timezone) {
                match crate::trigger::check_cron(&cron) {
                    Ok(()) => out.push(Cron { cron, timezone }),
                    Err(e) => self.err(item.pos, &at, e),
                }
            }
        }
        out
    }

    fn manual(&mut self, n: &Node, path: &str) -> Option<Manual> {
        let m = self.map(n, path)?;
        self.keys(m, path, &["inputs"], &[], &[]);
        let mut inputs = IndexMap::new();
        if let Some(i) = get(m, "inputs") {
            let ipath = join(path, "inputs");
            for (k, v) in self.map(i, &ipath).unwrap_or_default() {
                let at = join(&ipath, &k.name);
                if !valid_name(&k.name) {
                    self.err(k.pos, &at, "an input name starts with a letter or `_`, then letters, digits, `-` or `_`");
                    continue;
                }
                if let Some(input) = self.input(v, &at) {
                    inputs.insert(k.name.clone(), input);
                }
            }
        }
        Some(Manual { inputs })
    }

    fn input(&mut self, n: &Node, path: &str) -> Option<Input> {
        let m = self.map(n, path)?;
        self.keys(m, path, &["type", "description", "required", "default", "options"], &[], &[]);
        let options = get(m, "options").and_then(|o| self.strings(o, &join(path, "options")));
        let kind = match get(m, "type").and_then(|t| self.string(t, &join(path, "type"))).as_deref() {
            None | Some("string") => InputKind::String,
            Some("boolean") => InputKind::Boolean,
            Some("number") => InputKind::Number,
            Some("choice") => match options.clone() {
                Some(o) if !o.is_empty() => InputKind::Choice(o),
                _ => {
                    self.err(n.pos, path, "a `choice` input needs `options:`");
                    return None;
                }
            },
            Some(other) => {
                self.err(n.pos, &join(path, "type"), format!("unknown type `{other}`: use string, boolean, number or choice"));
                return None;
            }
        };
        if options.is_some() && !matches!(kind, InputKind::Choice(_)) {
            self.err(n.pos, &join(path, "options"), "`options:` is for `type: choice`");
        }
        let input = Input {
            description: get(m, "description").and_then(|d| self.string(d, &join(path, "description"))),
            required: get(m, "required").and_then(|r| self.bool(r, &join(path, "required"))).unwrap_or(false),
            default: get(m, "default").and_then(|d| self.string(d, &join(path, "default"))),
            kind,
        };
        if let Some(d) = &input.default
            && let Err(e) = input.check(d)
        {
            self.err(n.pos, &join(path, "default"), e);
        }
        Some(input)
    }

    fn workflow_filter(&mut self, n: &Node, path: &str) -> Option<WorkflowFilter> {
        let m = self.map(n, path)?;
        self.keys(
            m,
            path,
            &["workflows", "conclusions"],
            &[],
            &[("types", "a workflow triggers when the other one ends; filter with `conclusions:`")],
        );
        let workflows = get(m, "workflows").and_then(|w| self.strings(w, &join(path, "workflows"))).unwrap_or_default();
        if workflows.is_empty() {
            self.err(n.pos, path, "name the workflows in `workflows:`");
        }
        let conclusions = get(m, "conclusions").and_then(|c| self.strings(c, &join(path, "conclusions"))).unwrap_or_default();
        for c in &conclusions {
            if !["success", "failure", "cancelled"].contains(&c.as_str()) {
                self.err(n.pos, &join(path, "conclusions"), format!("unknown conclusion `{c}`: use success, failure or cancelled"));
            }
        }
        Some(WorkflowFilter { pos: n.pos, workflows, conclusions })
    }

    // ---- jobs

    fn job(&mut self, key: &str, pos: Pos, n: &Node, path: &str, defaults: &Defaults) -> Option<Job> {
        let m = self.map(n, path)?;
        self.keys(
            m,
            path,
            &[
                "name",
                "needs",
                "if",
                "paths",
                "paths-ignore",
                "exists",
                "when",
                "start-in",
                "allow-failure",
                "timeout",
                "timeout-minutes",
                "retry",
                "matrix",
                "runs-on",
                "image",
                "services",
                "env",
                "checkout",
                "steps",
                "after",
                "artifacts",
                "cache",
                "coverage",
                "outputs",
                "environment",
                "id-tokens",
                "secrets",
                "pages",
                "release",
                "concurrency",
                "manual-confirmation",
            ],
            &[
                ("uses", "reusable workflows come after v1"),
                ("permissions", "the job token's rights are fixed for now"),
                ("defaults", "set `defaults:` on the workflow"),
            ],
            &[
                ("strategy", "write `matrix:` directly on the job"),
                ("container", "use `image:`"),
                ("continue-on-error", "use `allow-failure: true`"),
                ("script", "use `steps:`, e.g. `steps: [{ run: make test }]`"),
                ("before_script", "use `steps:`"),
                ("after_script", "use `after:`"),
                ("stage", "there are no stages: order jobs with `needs:`"),
                ("variables", "use `env:`"),
                ("tags", "use `runs-on:`"),
                ("changes", "use `paths:` (and `paths-ignore:`)"),
                ("manual_confirmation", "write `manual-confirmation`"),
                ("resource_group", "use `concurrency: { group: NAME }`"),
                ("resource-group", "use `concurrency: { group: NAME }`"),
                ("interruptible", "use the workflow's `concurrency: { group, cancel-in-progress: true }`"),
                ("rules", "use `if:`"),
                ("only", "use `if:` or the workflow's `on:`"),
                ("except", "use `if:` or the workflow's `on:`"),
                ("allow_failure", "write `allow-failure`"),
                ("start_in", "write `start-in`"),
            ],
        );

        let name = get(m, "name").and_then(|v| self.text(v, &join(path, "name"), true));
        let mut needs = Vec::new();
        let mut needs_no_artifacts = Vec::new();
        let mut needs_optional = Vec::new();
        if let Some(v) = get(m, "needs") {
            for (s, artifacts, optional) in self.needs(v, &join(path, "needs")) {
                if needs.iter().any(|(x, _): &(String, Pos)| *x == s) {
                    self.err(v.pos, &join(path, "needs"), format!("`{s}` is listed twice"));
                } else {
                    if !artifacts {
                        needs_no_artifacts.push(s.clone());
                    }
                    if optional {
                        needs_optional.push(s.clone());
                    }
                    needs.push((s, v.pos));
                }
            }
        }
        let condition = get(m, "if").and_then(|v| self.condition(v, &join(path, "if"), IfOf::Job));
        self.exclusive(m, path, "paths", "paths-ignore");
        let paths = self.patterns(m, "paths", path);
        let paths_ignore = self.patterns(m, "paths-ignore", path);
        let exists = self.exists(m, path);

        let start_in = get(m, "start-in").and_then(|v| self.duration_secs(v, &join(path, "start-in")));
        let mut when = JobWhen::OnSuccess;
        if let Some(v) = get(m, "when") {
            let at = join(path, "when");
            when = match self.string(v, &at).as_deref() {
                Some("on_success") | None => JobWhen::OnSuccess,
                Some("on_failure") => JobWhen::OnFailure,
                Some("always") => JobWhen::Always,
                Some("manual") => JobWhen::Manual,
                Some("delayed") => match start_in {
                    Some(secs) => JobWhen::Delayed { secs },
                    None => {
                        self.err(v.pos, &at, "`when: delayed` needs `start-in:`, e.g. `start-in: 30m`");
                        JobWhen::OnSuccess
                    }
                },
                Some(other) => {
                    self.err(v.pos, &at, format!("unknown `when: {other}`: use on_success, on_failure, always, manual or delayed"));
                    JobWhen::OnSuccess
                }
            };
        }
        if let (Some(v), false) = (get(m, "start-in"), matches!(when, JobWhen::Delayed { .. })) {
            self.err(v.pos, &join(path, "start-in"), "`start-in` is for `when: delayed`");
        }
        if let Some(status) = condition.as_ref().and_then(|c| c.expr.as_status())
            && when != JobWhen::OnSuccess
        {
            let c = condition.as_ref().unwrap();
            self.err(c.pos, &c.path, format!("`{status}()` and `when:` both say when the job runs: keep one"));
        }

        let allow_failure = match get(m, "allow-failure") {
            None => AllowFailure::No,
            Some(v) => match &v.value {
                Value::Bool(true) => AllowFailure::Yes,
                Value::Bool(false) => AllowFailure::No,
                Value::Map(am) => {
                    let at = join(path, "allow-failure");
                    self.keys(am, &at, &["exit-codes"], &[], &[]);
                    let codes = get(am, "exit-codes").and_then(|c| self.exit_codes(c, &join(&at, "exit-codes")));
                    match codes {
                        Some(c) if !c.is_empty() => AllowFailure::ExitCodes(c),
                        _ => {
                            self.err(v.pos, &at, "add `exit-codes:`, e.g. `exit-codes: [137]`");
                            AllowFailure::No
                        }
                    }
                }
                _ => {
                    self.err(v.pos, &join(path, "allow-failure"), "expected true, false or `{ exit-codes: [...] }`");
                    AllowFailure::No
                }
            },
        };

        let timeout_secs = match (get(m, "timeout"), get(m, "timeout-minutes")) {
            (Some(_), Some(v)) => {
                self.err(v.pos, &join(path, "timeout-minutes"), "use `timeout` or `timeout-minutes`, not both");
                None
            }
            (Some(v), None) => self.duration_secs(v, &join(path, "timeout")),
            (None, Some(v)) => self.uint(v, &join(path, "timeout-minutes"), 60 * 24 * 30).map(|m| m * 60),
            (None, None) => None,
        };
        if timeout_secs == Some(0) {
            self.err(pos, &join(path, "timeout"), "a timeout can't be zero");
        }

        let retry = get(m, "retry").map(|v| self.retry(v, &join(path, "retry"))).unwrap_or_default();
        let matrix = get(m, "matrix").and_then(|v| self.matrix(v, &join(path, "matrix")));
        let runs_on = get(m, "runs-on").map(|v| self.runs_on(v, &join(path, "runs-on"))).unwrap_or_default();
        let image = get(m, "image").and_then(|v| self.image(v, &join(path, "image")));
        // a `runs-on` label may stand for an image (the planner knows the
        // instance's), or name a host runner, whose shell runs jobs without
        // one: never a job that just forgot its image
        if get(m, "image").is_none() && defaults.image.is_none() && runs_on.is_empty() && defaults.runs_on.is_empty() {
            self.err(
                pos,
                path,
                "no image: set `image:` on the job, or `defaults.image` for the workflow (or `runs-on:` tags of a host runner, to run on its shell)",
            );
        }
        let services = get(m, "services").map(|v| self.services(v, &join(path, "services"))).unwrap_or_default();
        let env = get(m, "env").map(|v| self.env(v, &join(path, "env"))).unwrap_or_default();
        let checkout = get(m, "checkout").map(|v| self.checkout(v, &join(path, "checkout"))).unwrap_or_default();
        let coverage = get(m, "coverage").and_then(|v| self.coverage(v, &join(path, "coverage")));
        let outputs = get(m, "outputs").map(|v| self.env(v, &join(path, "outputs"))).unwrap_or_default();
        let environment = get(m, "environment").and_then(|v| self.environment(v, &join(path, "environment")));
        let id_tokens = get(m, "id-tokens").map(|v| self.id_tokens(v, &join(path, "id-tokens"))).unwrap_or_default();

        let secrets = get(m, "secrets").map(|v| self.secrets(v, &join(path, "secrets"))).unwrap_or_default();

        let steps = match get(m, "steps") {
            Some(v) => self.steps(v, &join(path, "steps")),
            None => {
                self.err(pos, path, "add `steps:`, e.g. `steps: [{ run: make test }]`");
                vec![]
            }
        };
        let after = get(m, "after").map(|v| self.steps(v, &join(path, "after"))).unwrap_or_default();
        let mut ids: Vec<&str> = Vec::new();
        for s in steps.iter().chain(&after) {
            if let Some(id) = &s.id {
                if ids.contains(&id.as_str()) {
                    self.err(s.pos, &join(&s.path, "id"), format!("another step of this job has the id `{id}`"));
                }
                ids.push(id);
            }
        }

        let mut artifacts = get(m, "artifacts").and_then(|v| self.artifacts(v, &join(path, "artifacts")));
        let pages = get(m, "pages").and_then(|v| self.pages(v, &join(path, "pages")));
        // the site's folder is kept with the job's artifacts, as GitLab does
        if let Some(dir) = &pages {
            let at = get(m, "pages").map_or(pos, |v| v.pos);
            let text = Text { value: dir.clone(), pos: at, path: join(path, "pages") };
            match &mut artifacts {
                Some(a) if a.paths.iter().any(|p| p.value.trim_end_matches('/') == dir) => {}
                Some(a) => a.paths.push(text),
                None => {
                    artifacts = Some(ArtifactsSpec {
                        pos: at,
                        paths: vec![text],
                        exclude: vec![],
                        when: OnOutcome::Success,
                        expire_in: None,
                        reports: vec![],
                    })
                }
            }
        }
        let release = get(m, "release").and_then(|v| self.release(v, &join(path, "release")));
        let concurrency = get(m, "concurrency").and_then(|v| self.concurrency(v, &join(path, "concurrency")));
        let manual_confirmation = get(m, "manual-confirmation").and_then(|v| {
            let at = join(path, "manual-confirmation");
            let text = self.string(v, &at)?;
            if when != JobWhen::Manual {
                self.err(v.pos, &at, "it's asked before a manual job runs: add `when: manual`");
            }
            Some(text)
        });
        let caches = match get(m, "cache") {
            None => vec![],
            Some(v) => match &v.value {
                Value::Seq(items) => {
                    items.iter().enumerate().filter_map(|(i, c)| self.cache(c, &format!("{}[{i}]", join(path, "cache")))).collect()
                }
                _ => self.cache(v, &join(path, "cache")).into_iter().collect(),
            },
        };
        if caches.len() > MAX_CACHES {
            self.err(pos, &join(path, "cache"), format!("at most {MAX_CACHES} caches"));
        }

        Some(Job {
            key: key.to_owned(),
            pos,
            name,
            needs,
            needs_no_artifacts,
            needs_optional,
            paths,
            paths_ignore,
            exists,
            condition,
            when,
            allow_failure,
            timeout_secs,
            retry,
            matrix,
            runs_on,
            image,
            services,
            env,
            checkout,
            steps,
            after,
            artifacts,
            caches,
            coverage,
            outputs,
            environment,
            id_tokens,
            secrets,
            pages,
            release,
            concurrency,
            manual_confirmation,
        })
    }

    /// `needs:` items: a job's key, or `{ job, artifacts }`.
    /// (job, its artifacts too, optional)
    fn needs(&mut self, n: &Node, path: &str) -> Vec<(String, bool, bool)> {
        let items: Vec<&Node> = match &n.value {
            Value::Seq(s) => s.iter().collect(),
            _ => vec![n],
        };
        let mut out = Vec::with_capacity(items.len());
        for (i, item) in items.into_iter().enumerate() {
            let at = format!("{path}[{i}]");
            match &item.value {
                Value::Map(m) => {
                    self.keys(m, &at, &["job", "artifacts", "optional"], &[], &[]);
                    let Some(job) = get(m, "job").and_then(|j| self.string(j, &join(&at, "job"))) else {
                        self.err(item.pos, &at, "add `job:`, the job to wait for");
                        continue;
                    };
                    let artifacts = get(m, "artifacts").and_then(|a| self.bool(a, &join(&at, "artifacts"))).unwrap_or(true);
                    let optional = get(m, "optional").and_then(|o| self.bool(o, &join(&at, "optional"))).unwrap_or(false);
                    out.push((job, artifacts, optional));
                }
                _ => {
                    if let Some(s) = self.string(item, &at) {
                        out.push((s, true, false));
                    }
                }
            }
        }
        out
    }

    /// `paths` or `exclude` of artifacts or a cache: workspace-relative.
    fn rel_paths(&mut self, n: &Node, path: &str) -> Vec<Text> {
        let items: Vec<&Node> = match &n.value {
            Value::Seq(s) => s.iter().collect(),
            _ => vec![n],
        };
        let mut out = Vec::new();
        for (i, item) in items.into_iter().enumerate() {
            let at = format!("{path}[{i}]");
            let Some(mut t) = self.text(item, &at, true) else { continue };
            t.value = t.value.trim().to_owned();
            let v = t.value.as_str();
            if v.is_empty() {
                self.err(item.pos, &at, "an empty path");
            } else if v.starts_with('/') || v.split('/').any(|c| c == "..") {
                self.err(item.pos, &at, "paths are in the workspace: no leading `/` and no `..`");
            } else {
                out.push(t);
            }
        }
        out
    }

    fn on_outcome(&mut self, n: &Node, path: &str) -> Option<OnOutcome> {
        match self.string(n, path)?.as_str() {
            "on_success" => Some(OnOutcome::Success),
            "on_failure" => Some(OnOutcome::Failure),
            "always" => Some(OnOutcome::Always),
            other => {
                self.err(n.pos, path, format!("unknown `when: {other}`: use on_success, on_failure or always"));
                None
            }
        }
    }

    fn artifacts(&mut self, n: &Node, path: &str) -> Option<ArtifactsSpec> {
        let m = self.map(n, path)?;
        self.keys(
            m,
            path,
            &["paths", "exclude", "when", "expire-in", "reports"],
            &[
                ("untracked", "comes later: list the paths"),
                ("name", "the archive is named after the job for now"),
                ("expose-as", "comes later"),
                ("public", "comes with artifact access rules"),
                ("access", "comes with artifact access rules"),
            ],
            &[("expire_in", "write `expire-in`")],
        );
        let paths = get(m, "paths").map(|v| self.rel_paths(v, &join(path, "paths"))).unwrap_or_default();
        let exclude = get(m, "exclude").map(|v| self.rel_paths(v, &join(path, "exclude"))).unwrap_or_default();
        let when = get(m, "when").and_then(|v| self.on_outcome(v, &join(path, "when"))).unwrap_or_default();
        let expire_in = get(m, "expire-in").and_then(|v| {
            let at = join(path, "expire-in");
            let s = match &v.value {
                Value::Int(i) => format!("{i}s"),
                _ => self.string(v, &at)?,
            };
            // stored as the server reads it: whole seconds, or `never`
            if s.trim().eq_ignore_ascii_case("never") {
                Some("never".into())
            } else if let Ok(ms) = duration_ms(&s) {
                Some(format!("{}s", ms / 1000))
            } else {
                self.err(v.pos, &at, format!("`{s}` is not a duration: write e.g. `1 week`, `30 days` or `never`"));
                None
            }
        });
        let mut reports = Vec::new();
        if let Some(r) = get(m, "reports") {
            let at = join(path, "reports");
            if let Some(rm) = self.map(r, &at) {
                let kinds: Vec<&(&str, &str, &str)> = {
                    use forgust_runner_protocol::job::{BUILTIN_REPORTS, WORKFLOW_REPORTS};
                    WORKFLOW_REPORTS.iter().chain(if self.builtin { BUILTIN_REPORTS } else { &[] }).collect()
                };
                let known: Vec<&str> = kinds.iter().map(|(key, _, _)| *key).collect();
                let later: Vec<(&str, &str)> = ["codequality", "cyclonedx", "metrics", "terraform"]
                    .into_iter()
                    .filter(|k| !known.contains(k))
                    .map(|k| (k, "comes later"))
                    .collect();
                self.keys(rm, &at, &known, &later, &[("coverage_report", "write `coverage:`, a list of Cobertura or JaCoCo files")]);
                for (key, file_type, _) in kinds {
                    if let Some(v) = get(rm, key) {
                        let paths = self.rel_paths(v, &join(&at, key));
                        if !paths.is_empty() {
                            reports.push((file_type.to_string(), paths));
                        }
                    }
                }
            }
        }
        if paths.is_empty() && reports.is_empty() {
            self.err(n.pos, path, "add `paths:`, the files to keep, or `reports:`");
        }
        if paths.is_empty() && !exclude.is_empty() {
            self.err(n.pos, &join(path, "exclude"), "`exclude` narrows `paths:`, which is missing");
        }
        Some(ArtifactsSpec { pos: n.pos, paths, exclude, when, expire_in, reports })
    }

    fn cache(&mut self, n: &Node, path: &str) -> Option<CacheSpec> {
        let m = self.map(n, path)?;
        self.keys(
            m,
            path,
            &["key", "paths", "exclude", "fallback-keys", "policy", "when"],
            &[("untracked", "comes later: list the paths"), ("unprotect", "protected and other refs never share a cache")],
            &[("fallback_keys", "write `fallback-keys`")],
        );
        let key = match get(m, "key") {
            None => CacheKey::Text(Text { value: "default".into(), pos: n.pos, path: join(path, "key") }),
            Some(k) => match &k.value {
                Value::Map(km) => {
                    let at = join(path, "key");
                    self.keys(km, &at, &["files", "prefix"], &[], &[]);
                    let files = get(km, "files").map(|f| self.rel_paths(f, &join(&at, "files"))).unwrap_or_default();
                    for f in &files {
                        if let Err(e) = crate::plan::check_hash_pattern(&f.value) {
                            self.err(f.pos, &f.path, e);
                        }
                    }
                    if files.is_empty() {
                        self.err(k.pos, &at, "add `files:`, e.g. `files: [Cargo.lock]`");
                    }
                    if files.len() > crate::plan::MAX_HASH_PATTERNS {
                        self.err(k.pos, &join(&at, "files"), format!("at most {} files or patterns", crate::plan::MAX_HASH_PATTERNS));
                    }
                    let prefix = get(km, "prefix").and_then(|p| self.text(p, &join(&at, "prefix"), true));
                    CacheKey::Files { files: files.into_iter().map(|t| t.value).collect(), prefix }
                }
                _ => CacheKey::Text(self.text(k, &join(path, "key"), true)?),
            },
        };
        let paths = match get(m, "paths") {
            Some(v) => self.rel_paths(v, &join(path, "paths")),
            None => {
                self.err(n.pos, path, "add `paths:`, the files to keep, e.g. `paths: [target/]`");
                vec![]
            }
        };
        let exclude = get(m, "exclude").map(|v| self.rel_paths(v, &join(path, "exclude"))).unwrap_or_default();
        let policy = match get(m, "policy") {
            None => CachePolicy::PullPush,
            Some(v) => match self.string(v, &join(path, "policy")).as_deref() {
                Some("pull-push") | None => CachePolicy::PullPush,
                Some("pull") => CachePolicy::Pull,
                Some("push") => CachePolicy::Push,
                Some(other) => {
                    self.err(v.pos, &join(path, "policy"), format!("unknown policy `{other}`: use pull-push, pull or push"));
                    CachePolicy::PullPush
                }
            },
        };
        let when = get(m, "when").and_then(|v| self.on_outcome(v, &join(path, "when"))).unwrap_or_default();
        let fallback_keys = match get(m, "fallback-keys") {
            None => vec![],
            Some(v) => {
                let at = join(path, "fallback-keys");
                let items: Vec<&Node> = match &v.value {
                    Value::Seq(s) => s.iter().collect(),
                    _ => vec![v],
                };
                items.into_iter().enumerate().filter_map(|(i, item)| self.text(item, &format!("{at}[{i}]"), true)).collect()
            }
        };
        Some(CacheSpec { pos: n.pos, path: path.to_owned(), key, paths, exclude, fallback_keys, policy, when })
    }

    fn exit_codes(&mut self, n: &Node, path: &str) -> Option<Vec<i32>> {
        let items: Vec<&Node> = match &n.value {
            Value::Seq(s) => s.iter().collect(),
            _ => vec![n],
        };
        let mut out = Vec::new();
        for item in items {
            match item.value {
                Value::Int(i) if (0..=255).contains(&i) => out.push(i as i32),
                _ => {
                    self.err(item.pos, path, "an exit code is a whole number from 0 to 255");
                    return None;
                }
            }
        }
        Some(out)
    }

    fn retry(&mut self, n: &Node, path: &str) -> Retry {
        match &n.value {
            Value::Map(m) => {
                self.keys(m, path, &["max", "when", "exit-codes"], &[], &[("exit_codes", "write `exit-codes`")]);
                let max = get(m, "max").and_then(|v| self.uint(v, &join(path, "max"), 2)).unwrap_or(0) as u8;
                let exit_codes = get(m, "exit-codes").and_then(|v| self.exit_codes(v, &join(path, "exit-codes"))).unwrap_or_default();
                let when = get(m, "when").and_then(|v| self.strings(v, &join(path, "when"))).unwrap_or_default();
                for w in &when {
                    if !RETRY_REASONS.contains(&w.as_str()) {
                        self.err(n.pos, &join(path, "when"), format!("unknown reason `{w}`; reasons are {}", RETRY_REASONS.join(", ")));
                    }
                }
                Retry { max, when, exit_codes }
            }
            _ => Retry { max: self.uint(n, path, 2).unwrap_or(0) as u8, when: vec![], exit_codes: vec![] },
        }
    }

    fn matrix(&mut self, n: &Node, path: &str) -> Option<Matrix> {
        let m = self.map(n, path)?;
        let mut axes = Vec::new();
        let mut include = Vec::new();
        let mut exclude = Vec::new();
        let mut fail_fast = false;
        for (k, v) in m {
            let at = join(path, &k.name);
            match k.name.as_str() {
                "include" => include = self.combos(v, &at),
                "exclude" => exclude = self.combos(v, &at),
                "fail-fast" => fail_fast = self.bool(v, &at).unwrap_or_default(),
                "fail_fast" => self.err(k.pos, &at, "write `fail-fast`"),
                "max-parallel" => {
                    self.errs.push(Error::unsupported(k.pos, &at, "`max-parallel` (comes with the scheduler)"));
                }
                name => {
                    if !valid_name(name) {
                        self.err(k.pos, &at, "a matrix key starts with a letter or `_`, then letters, digits, `-` or `_`");
                        continue;
                    }
                    let Some(items) = self.seq(v, &at) else { continue };
                    if items.is_empty() {
                        self.err(v.pos, &at, "a matrix axis needs at least one value");
                        continue;
                    }
                    let mut values = Vec::new();
                    for (i, item) in items.iter().enumerate() {
                        match scalar(item) {
                            Some(s) if s.contains("${{") => {
                                self.err(item.pos, &format!("{at}[{i}]"), "matrix values are plain values, without `${{ }}`")
                            }
                            Some(s) if values.contains(&s) => self.err(item.pos, &format!("{at}[{i}]"), format!("`{s}` is listed twice")),
                            Some(s) => values.push(s),
                            None => self.err(item.pos, &format!("{at}[{i}]"), "a matrix value is a string, a number or a boolean"),
                        }
                    }
                    axes.push((name.to_owned(), values));
                }
            }
        }
        if axes.is_empty() && include.is_empty() {
            self.err(n.pos, path, "a matrix needs at least one axis, e.g. `os: [linux, windows]`");
            return None;
        }
        for combo in &exclude {
            for (k, _) in combo {
                if !axes.iter().any(|(a, _)| a == k) {
                    self.err(n.pos, &join(path, "exclude"), format!("`{k}` is not an axis of this matrix"));
                }
            }
        }
        Some(Matrix { pos: n.pos, axes, include, exclude, fail_fast })
    }

    fn combos(&mut self, n: &Node, path: &str) -> Vec<Vec<(String, String)>> {
        let Some(items) = self.seq(n, path) else { return vec![] };
        let mut out = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let at = format!("{path}[{i}]");
            let Some(m) = self.map(item, &at) else { continue };
            let mut combo = Vec::new();
            for (k, v) in m {
                match scalar(v) {
                    Some(s) => combo.push((k.name.clone(), s)),
                    None => self.err(v.pos, &join(&at, &k.name), "a matrix value is a string, a number or a boolean"),
                }
            }
            if combo.is_empty() {
                self.err(item.pos, &at, "an empty entry");
            } else {
                out.push(combo);
            }
        }
        out
    }

    fn services(&mut self, n: &Node, path: &str) -> Vec<ServiceSpec> {
        if let Value::Seq(_) = n.value {
            self.err(n.pos, path, "services are a mapping keyed by host name, e.g. `services: { db: postgres:17 }`");
            return vec![];
        }
        let Some(m) = self.map(n, path) else { return vec![] };
        let mut out = Vec::new();
        for (k, v) in m {
            let at = join(path, &k.name);
            let alias_ok = !k.name.is_empty()
                && k.name.len() <= 63
                && !k.name.starts_with('-')
                && k.name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
            if !alias_ok {
                self.err(k.pos, &at, "a service's key is its host name: letters, digits and `-`");
                continue;
            }
            if let Some(s) = self.service(&k.name, v, &at) {
                out.push(s);
            }
        }
        out
    }

    fn service(&mut self, alias: &str, n: &Node, path: &str) -> Option<ServiceSpec> {
        let Value::Map(m) = &n.value else {
            let image = self.image(n, path)?;
            return Some(ServiceSpec { alias: alias.to_owned(), image, env: vec![], command: None, health: None });
        };
        self.keys(
            m,
            path,
            &["image", "env", "command", "entrypoint", "ports", "health", "options"],
            &[("volumes", "services share no volumes for now"), ("credentials", "private images use the project's registry credentials")],
            &[("alias", "the key in `services:` is the alias"), ("variables", "use `env:`")],
        );
        let Some(img) = get(m, "image") else {
            self.err(n.pos, path, "add `image:`");
            return None;
        };
        let mut image = self.image(img, &join(path, "image"))?;
        if let Some(e) = get(m, "entrypoint") {
            image.entrypoint = self.command(e, &join(path, "entrypoint"));
        }
        let env = get(m, "env").map(|v| self.env(v, &join(path, "env"))).unwrap_or_default();
        let command = get(m, "command").and_then(|v| self.command(v, &join(path, "command")));
        // ports are only checked: the job reaches the service by its alias, on any port
        if let Some(p) = get(m, "ports") {
            for s in self.strings(p, &join(path, "ports")).unwrap_or_default() {
                let port = s.rsplit(':').next().unwrap_or_default().split('/').next().unwrap_or_default();
                if port.parse::<u16>().is_err() {
                    self.err(p.pos, &join(path, "ports"), format!("`{s}` is not a port"));
                }
            }
        }
        let mut health = get(m, "health").and_then(|v| self.health(v, &join(path, "health")));
        if let Some(o) = get(m, "options") {
            let from_options = self.docker_options(o, &join(path, "options"));
            if from_options.is_some() && health.is_some() {
                self.err(o.pos, &join(path, "options"), "the health check is in both `health:` and `options:`: keep one");
            }
            health = health.or(from_options);
        }
        Some(ServiceSpec { alias: alias.to_owned(), image, env, command, health })
    }

    fn health(&mut self, n: &Node, path: &str) -> Option<HealthCheck> {
        let m = self.map(n, path)?;
        self.keys(
            m,
            path,
            &["cmd", "interval", "timeout", "retries", "start-period"],
            &[],
            &[("command", "write `cmd`"), ("test", "write `cmd`")],
        );
        let Some(cmd) = get(m, "cmd") else {
            self.err(n.pos, path, "add `cmd:`, the check to run in the service, e.g. `cmd: pg_isready -U postgres`");
            return None;
        };
        let command = match &cmd.value {
            Value::Seq(_) => self.strings(cmd, &join(path, "cmd"))?,
            _ => vec!["sh".into(), "-c".into(), self.string(cmd, &join(path, "cmd"))?],
        };
        Some(HealthCheck {
            command,
            interval_ms: get(m, "interval")
                .and_then(|v| self.duration_ms(v, &join(path, "interval")))
                .unwrap_or(HEALTH_DEFAULT_INTERVAL_MS),
            timeout_ms: get(m, "timeout").and_then(|v| self.duration_ms(v, &join(path, "timeout"))).unwrap_or(HEALTH_DEFAULT_TIMEOUT_MS),
            retries: get(m, "retries")
                .and_then(|v| self.uint(v, &join(path, "retries"), 10_000))
                .map_or(HEALTH_DEFAULT_RETRIES, |r| r as u32),
            start_period_ms: get(m, "start-period").and_then(|v| self.duration_ms(v, &join(path, "start-period"))).unwrap_or(0),
        })
    }

    /// GitHub's `options: --health-cmd "..." --health-interval 10s ...`.
    fn docker_options(&mut self, n: &Node, path: &str) -> Option<HealthCheck> {
        let s = self.string(n, path)?;
        let words = match split_words(&s) {
            Ok(w) => w,
            Err(e) => {
                self.err(n.pos, path, e);
                return None;
            }
        };
        let mut h = HealthCheck {
            command: vec![],
            interval_ms: HEALTH_DEFAULT_INTERVAL_MS,
            timeout_ms: HEALTH_DEFAULT_TIMEOUT_MS,
            retries: HEALTH_DEFAULT_RETRIES,
            start_period_ms: 0,
        };
        let mut words = words.into_iter();
        while let Some(w) = words.next() {
            let (flag, inline) = match w.split_once('=') {
                Some((f, v)) => (f.to_owned(), Some(v.to_owned())),
                None => (w, None),
            };
            let known = ["--health-cmd", "--health-interval", "--health-timeout", "--health-retries", "--health-start-period"];
            if !known.contains(&flag.as_str()) {
                self.errs.push(Error::unsupported(n.pos, path, format!("`{flag}` in `options:` (only the `--health-*` options are read)")));
                return None;
            }
            let Some(value) = inline.or_else(|| words.next()) else {
                self.err(n.pos, path, format!("`{flag}` needs a value"));
                return None;
            };
            let dur = |v: &str| duration_ms(v);
            let r = match flag.as_str() {
                "--health-cmd" => {
                    h.command = vec!["sh".into(), "-c".into(), value];
                    Ok(())
                }
                "--health-interval" => dur(&value).map(|v| h.interval_ms = v),
                "--health-timeout" => dur(&value).map(|v| h.timeout_ms = v),
                "--health-start-period" => dur(&value).map(|v| h.start_period_ms = v),
                _ => value.parse().map(|v| h.retries = v).map_err(|_| format!("`{value}` is not a number")),
            };
            if let Err(e) = r {
                self.err(n.pos, path, format!("{flag}: {e}"));
            }
        }
        if h.command.is_empty() {
            self.err(n.pos, path, "health options without `--health-cmd`");
            return None;
        }
        Some(h)
    }

    /// GitLab's `environment:`: a name, or `{ name, url, action, on-stop, auto-stop-in, deployment-tier }`.
    fn environment(&mut self, n: &Node, path: &str) -> Option<EnvironmentSpec> {
        const ACTIONS: &[&str] = &["start", "prepare", "stop", "verify", "access"];
        const TIERS: &[&str] = &["production", "staging", "testing", "development", "other"];
        let Value::Map(m) = &n.value else {
            let name = self.text(n, path, true)?;
            return Some(EnvironmentSpec {
                pos: n.pos,
                name,
                url: None,
                action: "start".into(),
                on_stop: None,
                auto_stop_in: None,
                deployment_tier: None,
            });
        };
        self.keys(
            m,
            path,
            &["name", "url", "action", "on-stop", "auto-stop-in", "deployment-tier"],
            &[("kubernetes", "comes later")],
            &[("on_stop", "write `on-stop`"), ("auto_stop_in", "write `auto-stop-in`"), ("deployment_tier", "write `deployment-tier`")],
        );
        let Some(name) = get(m, "name") else {
            self.err(n.pos, path, "add the environment's `name`");
            return None;
        };
        let name = self.text(name, &join(path, "name"), true)?;
        let url = get(m, "url").and_then(|v| self.text(v, &join(path, "url"), true));
        let mut pick = |key: &str, allowed: &[&str]| -> Option<String> {
            let v = get(m, key)?;
            let s = self.string(v, &join(path, key))?;
            if allowed.contains(&s.as_str()) {
                Some(s)
            } else {
                self.err(v.pos, &join(path, key), format!("unknown `{s}`: use {}", allowed.join(", ")));
                None
            }
        };
        let action = pick("action", ACTIONS).unwrap_or_else(|| "start".into());
        let deployment_tier = pick("deployment-tier", TIERS);
        let on_stop = get(m, "on-stop").and_then(|v| self.string(v, &join(path, "on-stop")));
        let auto_stop_in = get(m, "auto-stop-in").and_then(|v| {
            self.duration_secs(v, &join(path, "auto-stop-in"))?;
            scalar(v)
        });
        Some(EnvironmentSpec { pos: n.pos, name, url, action, on_stop, auto_stop_in, deployment_tier })
    }

    /// `id-tokens: { NAME: { aud: … } }`: one audience or a list.
    fn id_tokens(&mut self, n: &Node, path: &str) -> Vec<(String, Vec<String>)> {
        let Some(m) = self.map(n, path) else { return vec![] };
        let mut out = Vec::new();
        for (k, v) in m {
            let at = join(path, &k.name);
            if !valid_env_name(&k.name) {
                self.err(k.pos, &at, "a variable name: letters, digits and `_`, not starting with a digit");
                continue;
            }
            let Some(tm) = self.map(v, &at) else { continue };
            self.keys(tm, &at, &["aud"], &[], &[]);
            match get(tm, "aud").and_then(|a| self.strings(a, &join(&at, "aud"))) {
                Some(aud) if !aud.is_empty() && aud.iter().all(|a| !a.trim().is_empty()) => out.push((k.name.clone(), aud)),
                Some(_) => self.err(v.pos, &join(&at, "aud"), "an audience can't be empty"),
                None if get(tm, "aud").is_none() => self.err(v.pos, &at, "add `aud:`, who the token is for"),
                None => {}
            }
        }
        out
    }

    /// `secrets: { NAME: { path, field, role } }`: what the job reads from the secret storage.
    fn secrets(&mut self, n: &Node, path: &str) -> Vec<SecretSpec> {
        let Some(m) = self.map(n, path) else { return vec![] };
        if m.len() > MAX_SECRETS {
            self.err(n.pos, path, format!("at most {MAX_SECRETS} secrets per job"));
            return vec![];
        }
        let mut out = Vec::new();
        for (k, v) in m {
            let at = join(path, &k.name);
            if !valid_env_name(&k.name) {
                self.err(k.pos, &at, "a variable name: letters, digits and `_`, not starting with a digit");
                continue;
            }
            if ["GITHUB_TOKEN", "FORGUST_TOKEN"].contains(&k.name.as_str()) {
                self.err(k.pos, &at, "this name is the job token's: choose another");
                continue;
            }
            let Some(sm) = self.map(v, &at) else { continue };
            self.keys(sm, &at, &["path", "field", "role"], &[], &[("key", "write `field`"), ("vault", "write `path` and `field`")]);
            let mut value = |key: &str| {
                let v = get(sm, key)?;
                let (at, s) = (join(&at, key), self.string(v, &join(&at, key))?);
                if s.trim().is_empty() {
                    self.err(v.pos, &at, "can't be empty");
                } else if s.contains("${{") {
                    self.err(v.pos, &at, "is written as it is: `${{ }}` is not read here");
                } else if key == "path" && s.contains('#') {
                    self.err(v.pos, &at, "has no `#`: name the field in `field:`");
                } else {
                    return Some(s.trim().to_owned());
                }
                None
            };
            let (secret, field, role) = (value("path"), value("field"), value("role"));
            for key in ["path", "field"] {
                if get(sm, key).is_none() {
                    self.err(v.pos, &at, format!("add `{key}:`, e.g. `{{ path: secret/my-app, field: password }}`"));
                }
            }
            if let (Some(path), Some(field)) = (secret, field) {
                out.push(SecretSpec { name: k.name.clone(), path, field, role });
            }
        }
        out
    }

    /// `concurrency:` a group's name, or `{ group, cancel-in-progress }`
    /// (a job's group is a resource group).
    fn concurrency(&mut self, n: &Node, path: &str) -> Option<Concurrency> {
        let (group, cancel_in_progress) = match &n.value {
            Value::Map(m) => {
                self.keys(m, path, &["group", "cancel-in-progress"], &[], &[("cancel_in_progress", "write `cancel-in-progress`")]);
                let Some(g) = get(m, "group") else {
                    self.err(n.pos, path, "add the `group`, e.g. `group: deploy-${{ ref }}`");
                    return None;
                };
                let cancel = get(m, "cancel-in-progress").and_then(|v| self.bool(v, &join(path, "cancel-in-progress")));
                (self.text(g, &join(path, "group"), true)?, cancel.unwrap_or(false))
            }
            _ => (self.text(n, path, true)?, false),
        };
        if group.value.trim().is_empty() {
            self.err(n.pos, path, "the group's name is empty");
            return None;
        }
        Some(Concurrency { group, cancel_in_progress })
    }

    /// `pages: true`, or `{ publish: dir }`: the folder served (`public` by default).
    fn pages(&mut self, n: &Node, path: &str) -> Option<String> {
        let dir = match &n.value {
            Value::Bool(true) => "public".to_owned(),
            Value::Bool(false) => return None,
            Value::Map(m) => {
                self.keys(m, path, &["publish"], &[("path-prefix", "comes later"), ("expire-in", "comes later")], &[]);
                match get(m, "publish") {
                    Some(p) => self.string(p, &join(path, "publish"))?,
                    None => "public".to_owned(),
                }
            }
            _ => {
                self.err(n.pos, path, "expected true, or `{ publish: dir }`");
                return None;
            }
        };
        let dir = dir.trim().trim_start_matches("./").trim_end_matches('/').to_owned();
        if dir.is_empty() || dir.starts_with('/') || dir.split('/').any(|s| s == "..") {
            self.err(n.pos, path, "a folder of the workspace");
            return None;
        }
        Some(dir)
    }

    /// GitLab's `release:`, in kebab-case.
    fn release(&mut self, n: &Node, path: &str) -> Option<ReleaseSpec> {
        let m = self.map(n, path)?;
        self.keys(
            m,
            path,
            &["tag-name", "tag-message", "name", "description", "ref", "released-at", "assets"],
            &[("milestones", "comes later")],
            &[("tag_name", "write `tag-name`"), ("tag_message", "write `tag-message`"), ("released_at", "write `released-at`")],
        );
        let text = |s: &mut Self, key: &str| get(m, key).and_then(|v| s.text(v, &join(path, key), true));
        let Some(tag_name) = text(self, "tag-name") else {
            if get(m, "tag-name").is_none() {
                self.err(n.pos, path, "add `tag-name`, e.g. `tag-name: ${{ ref }}`");
            }
            return None;
        };
        let mut links = Vec::new();
        if let Some(assets) = get(m, "assets") {
            let at = join(path, "assets");
            if let Some(am) = self.map(assets, &at) {
                self.keys(am, &at, &["links"], &[], &[]);
                let lat = join(&at, "links");
                for (i, l) in get(am, "links").and_then(|l| self.seq(l, &lat)).unwrap_or_default().iter().enumerate() {
                    let p = format!("{lat}[{i}]");
                    let Some(lm) = self.map(l, &p) else { continue };
                    self.keys(lm, &p, &["name", "url", "filepath", "link-type"], &[], &[("link_type", "write `link-type`")]);
                    let (Some(name), Some(url)) = (get(lm, "name"), get(lm, "url")) else {
                        self.err(l.pos, &p, "a link has a `name` and a `url`");
                        continue;
                    };
                    let (Some(name), Some(url)) = (self.text(name, &join(&p, "name"), true), self.text(url, &join(&p, "url"), true)) else {
                        continue;
                    };
                    let filepath = get(lm, "filepath").and_then(|v| self.text(v, &join(&p, "filepath"), true));
                    let link_type = get(lm, "link-type").and_then(|v| self.string(v, &join(&p, "link-type")));
                    links.push(ReleaseLinkSpec { name, url, filepath, link_type });
                }
            }
        }
        Some(ReleaseSpec {
            tag_name,
            tag_message: text(self, "tag-message"),
            name: text(self, "name"),
            description: text(self, "description"),
            git_ref: text(self, "ref"),
            released_at: text(self, "released-at"),
            links,
        })
    }

    /// `submodules: true | false | recursive`, as `actions/checkout` takes it.
    fn submodules(&mut self, n: &Node, path: &str) -> Option<forgust_runner_protocol::job::Submodules> {
        match forgust_runner_protocol::job::Submodules::parse(scalar(n).as_deref().unwrap_or_default()) {
            Ok(s) => s,
            Err(e) => {
                self.err(n.pos, path, e);
                None
            }
        }
    }

    /// GitLab's `coverage: '/regex/'`, checked.
    fn coverage(&mut self, n: &Node, path: &str) -> Option<String> {
        let s = self.string(n, path)?;
        let Some(body) = s.strip_prefix('/').and_then(|b| b.strip_suffix('/')).filter(|b| !b.is_empty()) else {
            self.err(n.pos, path, "write the pattern between slashes, e.g. `/Coverage: (\\d+\\.\\d+)%/`");
            return None;
        };
        if let Err(e) = regex::RegexBuilder::new(body).size_limit(1 << 20).build() {
            self.err(n.pos, path, format!("not a valid pattern: {e}"));
            return None;
        }
        Some(s)
    }

    fn checkout(&mut self, n: &Node, path: &str) -> CheckoutSpec {
        match &n.value {
            Value::Bool(enabled) => CheckoutSpec { enabled: *enabled, ..Default::default() },
            Value::Map(m) => {
                self.keys(m, path, &["depth", "lfs", "submodules"], &[], &[]);
                let depth = get(m, "depth").and_then(|v| self.uint(v, &join(path, "depth"), u64::from(u32::MAX))).map(|d| d as u32);
                let lfs = get(m, "lfs").and_then(|v| self.bool(v, &join(path, "lfs"))).unwrap_or(false);
                let submodules = get(m, "submodules").and_then(|v| self.submodules(v, &join(path, "submodules")));
                // depth 0: the full history, as on GitHub
                CheckoutSpec { enabled: true, depth: depth.filter(|d| *d > 0), lfs, submodules }
            }
            _ => {
                self.err(n.pos, path, "expected true, false or `{ depth: N, lfs: true, submodules: true }`");
                CheckoutSpec::default()
            }
        }
    }

    // ---- steps

    fn steps(&mut self, n: &Node, path: &str) -> Vec<StepSpec> {
        let Some(items) = self.seq(n, path) else { return vec![] };
        if items.is_empty() {
            self.err(n.pos, path, "at least one step");
        }
        if items.len() > MAX_STEPS {
            self.err(n.pos, path, format!("at most {MAX_STEPS} steps"));
        }
        items.iter().enumerate().filter_map(|(i, s)| self.step(s, &format!("{path}[{i}]"))).collect()
    }

    fn step(&mut self, n: &Node, path: &str) -> Option<StepSpec> {
        if let Value::Str(s) = &n.value {
            self.err(n.pos, path, format!("a step is a mapping: write `- run: {s}`"));
            return None;
        }
        let m = self.map(n, path)?;
        self.keys(
            m,
            path,
            &[
                "id",
                "name",
                "run",
                "uses",
                "with",
                "shell",
                "if",
                "env",
                "working-directory",
                "timeout",
                "timeout-minutes",
                "continue-on-error",
            ],
            &[],
            &[("script", "write `run:`"), ("allow-failure", "a step takes `continue-on-error: true`")],
        );
        let id = get(m, "id").and_then(|v| self.string(v, &join(path, "id")));
        if let (Some(id), Some(v)) = (&id, get(m, "id"))
            && !valid_name(id)
        {
            self.err(v.pos, &join(path, "id"), "a step id starts with a letter or `_`, then letters, digits, `-` or `_`");
        }
        let kind = match (get(m, "run"), get(m, "uses")) {
            (Some(_), Some(u)) => {
                self.err(u.pos, path, "a step has `run:` or `uses:`, not both");
                return None;
            }
            (None, None) => {
                self.err(n.pos, path, "a step needs `run:` (a script) or `uses:` (an action)");
                return None;
            }
            (Some(r), None) => {
                if let Some(w) = get(m, "with") {
                    self.err(w.pos, &join(path, "with"), "`with:` gives inputs to an action (`uses:`)");
                }
                let script = self.text(r, &join(path, "run"), false)?;
                let shell = get(m, "shell").and_then(|s| self.shell(s, &join(path, "shell")));
                StepSpecKind::Run { script, shell }
            }
            (None, Some(u)) => {
                if let Some(s) = get(m, "shell") {
                    self.err(s.pos, &join(path, "shell"), "`shell:` is for `run:` steps");
                }
                let reference = self.string(u, &join(path, "uses"))?;
                let action = match ActionRef::parse(&reference) {
                    Ok(a) => a,
                    Err(e) => {
                        self.err(u.pos, &join(path, "uses"), e);
                        return None;
                    }
                };
                let mut with = Vec::new();
                if let Some(w) = get(m, "with") {
                    let wpath = join(path, "with");
                    for (k, v) in self.map(w, &wpath).unwrap_or_default() {
                        let at = join(&wpath, &k.name);
                        let t = match v.value {
                            Value::Null => Some(Text { value: String::new(), pos: v.pos, path: at.clone() }),
                            _ => self.text(v, &at, false),
                        };
                        if let Some(t) = t {
                            with.push((k.name.clone(), t));
                        }
                    }
                }
                StepSpecKind::Uses { action, reference, with }
            }
        };
        let timeout_secs = match (get(m, "timeout"), get(m, "timeout-minutes")) {
            (Some(_), Some(v)) => {
                self.err(v.pos, &join(path, "timeout-minutes"), "use `timeout` or `timeout-minutes`, not both");
                None
            }
            (Some(v), None) => self.duration_secs(v, &join(path, "timeout")),
            (None, Some(v)) => self.uint(v, &join(path, "timeout-minutes"), 60 * 24 * 30).map(|m| m * 60),
            (None, None) => None,
        };
        Some(StepSpec {
            pos: n.pos,
            path: path.to_owned(),
            id,
            name: get(m, "name").and_then(|v| self.text(v, &join(path, "name"), false)),
            kind,
            condition: get(m, "if").and_then(|v| self.condition(v, &join(path, "if"), IfOf::Step)),
            env: get(m, "env").map(|v| self.env(v, &join(path, "env"))).unwrap_or_default(),
            working_directory: get(m, "working-directory").and_then(|v| self.text(v, &join(path, "working-directory"), false)),
            timeout_secs,
            continue_on_error: get(m, "continue-on-error").and_then(|v| self.bool(v, &join(path, "continue-on-error"))).unwrap_or(false),
        })
    }

    // ---- the job graph

    /// An environment's `on-stop` is a job of the workflow that stops it.
    fn check_on_stop(&mut self, jobs: &IndexMap<String, Job>) {
        for job in jobs.values() {
            let Some(env) = &job.environment else { continue };
            let Some(stop) = &env.on_stop else { continue };
            let path = format!("jobs.{}.environment.on-stop", job.key);
            match jobs.get(stop).and_then(|j| j.environment.as_ref()) {
                None if !jobs.contains_key(stop) => self.err(env.pos, &path, format!("no job `{stop}` in this workflow")),
                Some(e) if e.action == "stop" && e.name.value == env.name.value => {}
                _ => self.err(
                    env.pos,
                    &path,
                    format!("`{stop}` must stop this environment: `environment: {{ name: {}, action: stop }}`", env.name.value),
                ),
            }
        }
    }

    fn check_needs(&mut self, jobs: &IndexMap<String, Job>) {
        let names: Vec<&str> = jobs.keys().map(String::as_str).collect();
        for job in jobs.values() {
            let path = format!("jobs.{}.needs", job.key);
            for (need, pos) in &job.needs {
                if *need == job.key {
                    self.err(*pos, &path, "a job can't need itself");
                } else if !jobs.contains_key(need) {
                    match suggest(need, &names) {
                        Some(s) => self.err(*pos, &path, format!("no job `{need}` in this workflow (did you mean `{s}`?)")),
                        None => self.err(*pos, &path, format!("no job `{need}` in this workflow")),
                    }
                }
            }
        }
        // a cycle, if any: depth-first, keeping the current path
        #[derive(Clone, Copy, PartialEq)]
        enum Mark {
            New,
            Open,
            Done,
        }
        let mut mark = vec![Mark::New; jobs.len()];
        fn visit(i: usize, jobs: &IndexMap<String, Job>, mark: &mut [Mark], stack: &mut Vec<usize>) -> Option<Vec<usize>> {
            mark[i] = Mark::Open;
            stack.push(i);
            for (need, _) in &jobs[i].needs {
                let Some(j) = jobs.get_index_of(need) else { continue };
                match mark[j] {
                    Mark::Open if j != i => {
                        let from = stack.iter().position(|&s| s == j).unwrap();
                        return Some(stack[from..].to_vec());
                    }
                    Mark::New => {
                        if let Some(c) = visit(j, jobs, mark, stack) {
                            return Some(c);
                        }
                    }
                    _ => {}
                }
            }
            stack.pop();
            mark[i] = Mark::Done;
            None
        }
        for i in 0..jobs.len() {
            if mark[i] == Mark::New
                && let Some(cycle) = visit(i, jobs, &mut mark, &mut Vec::new())
            {
                let mut names: Vec<&str> = cycle.iter().map(|&c| jobs[c].key.as_str()).collect();
                names.push(names[0]);
                let first = &jobs[cycle[0]];
                self.err(first.pos, &format!("jobs.{}.needs", first.key), format!("these jobs need each other: {}", names.join(" → ")));
                return;
            }
        }
    }
}

impl Input {
    /// Whether `value` fits this input.
    pub fn check(&self, value: &str) -> Result<(), String> {
        match &self.kind {
            InputKind::String => Ok(()),
            InputKind::Boolean if value == "true" || value == "false" => Ok(()),
            InputKind::Boolean => Err(format!("`{value}` is not true or false")),
            InputKind::Number if value.parse::<f64>().is_ok_and(f64::is_finite) => Ok(()),
            InputKind::Number => Err(format!("`{value}` is not a number")),
            InputKind::Choice(options) if options.iter().any(|o| o == value) => Ok(()),
            InputKind::Choice(options) => Err(format!("`{value}` is not one of {}", options.join(", "))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(duration_ms("90s"), Ok(90_000));
        assert_eq!(duration_ms("1h 30m"), Ok(5_400_000));
        assert_eq!(duration_ms("1m30s"), Ok(90_000));
        assert_eq!(duration_ms("2 days"), Ok(172_800_000));
        assert_eq!(duration_ms("500ms"), Ok(500));
        assert!(duration_ms("30").unwrap_err().contains("add a unit"));
        assert!(duration_ms("soon").is_err());
        assert!(duration_ms("").is_err());
    }

    #[test]
    fn words() {
        assert_eq!(split_words(r#"a 'b c' "d \"e\"" f\ g"#).unwrap(), ["a", "b c", "d \"e\"", "f g"]);
        assert!(split_words("'open").is_err());
    }

    #[test]
    fn suggestions() {
        assert_eq!(suggest("rn", &["run", "uses"]), Some("run"));
        assert_eq!(suggest("needz", &["needs", "name"]), Some("needs"));
        assert_eq!(suggest("xyzzy", &["run"]), None);
    }

    #[test]
    fn builtin_reports_only_in_forgusts_own_workflows() {
        let job = "jobs:\n  scan:\n    image: alpine\n    steps: [{ run: scan }]\n    artifacts:\n      reports:\n        ai_review: review.json\n";
        // a repository's workflow can't upload a report the server trusts
        let e = workflow(&format!("on: push\n{job}"), "ci.yml", false).unwrap_err().to_string();
        assert!(e.contains("ai_review"), "{e}");
        // Forgust's own: no `on:`, and the report kept
        let wf = workflow(job, "ai_review", true).unwrap_or_else(|e| panic!("{e}"));
        let reports = &wf.jobs["scan"].artifacts.as_ref().unwrap().reports;
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].0, "ai_review");
        // security reports a repository's workflow uploads, as `.gitlab-ci.yml` does
        let wf = workflow(
            "on: push\njobs:\n  s:\n    image: a\n    steps: [{ run: x }]\n    artifacts: { reports: { sast: r.json, secret-detection: s.json } }\n",
            "ci.yml",
            false,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let types: Vec<&str> = wf.jobs["s"].artifacts.as_ref().unwrap().reports.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(types, ["sast", "secret_detection"]);
        let e = workflow(
            "on: push\njobs:\n  s:\n    image: a\n    steps: [{ run: x }]\n    artifacts: { reports: { codequality: r.json } }\n",
            "ci.yml",
            false,
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("comes later"), "{e}");
        assert!(workflow(job, "x", false).unwrap_err().to_string().contains("add `on:`"));
    }

    #[test]
    fn coverage_and_lfs() {
        let src = |job: &str| format!("on: push\njobs:\n  t:\n    image: a\n    steps: [{{ run: x }}]\n{job}");
        let wf = workflow(&src("    coverage: '/Total: (\\d+)%/'\n    checkout: { depth: 5, lfs: true }\n"), "ci.yml", false)
            .unwrap_or_else(|e| panic!("{e}"));
        let t = &wf.jobs["t"];
        assert_eq!(t.coverage.as_deref(), Some("/Total: (\\d+)%/"));
        assert_eq!((t.checkout.depth, t.checkout.lfs), (Some(5), true));
        let e = workflow(&src("    coverage: 'Total'\n"), "ci.yml", false).unwrap_err().to_string();
        assert!(e.contains("between slashes"), "{e}");
        let e = workflow(&src("    coverage: '/(unclosed/'\n"), "ci.yml", false).unwrap_err().to_string();
        assert!(e.contains("not a valid pattern"), "{e}");
    }
}
