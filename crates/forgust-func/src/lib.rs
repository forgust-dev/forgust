//! GitLab's `func.yml`: the definition of a function, which is what a
//! `uses:` action of `.forgust/workflows` runs (ADR-0028 §2–4, ADR-0029 §6).
//!
//! A function is a folder (from the checkout, or an OCI image's root) with a
//! `func.yml` of two YAML documents: its `spec` (typed inputs and outputs),
//! then its definition, which either runs a program (`exec`) or a list of
//! steps (`run`). The deprecated name `step.yml` is still read.
//!
//! Strings keep their `${{ }}` expressions: the step agent evaluates them
//! when the function runs, with `inputs`, `vars`, `env`, `steps`,
//! `func_dir`, `work_dir`, `output_file` and `export_file` in scope.

#![forbid(unsafe_code)]

pub mod action;
pub mod refs;

use saphyr::{ScalarOwned, YamlOwned};
use serde_json::{Map, Value};

/// The definition's file name in a function's folder.
pub const FILE: &str = "func.yml";
/// Its name before GitLab renamed steps to functions.
pub const OLD_FILE: &str = "step.yml";
/// Largest `func.yml` read.
pub const MAX_BYTES: usize = 256 * 1024;
/// Deepest nesting read.
const MAX_DEPTH: usize = 32;

/// Where a function comes from, as `uses:` or a nested `func:` names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FuncRef {
    /// `./path`, `../path` (from the caller's folder) or `/path`; a folder
    /// with a `func.yml`, or the definition file itself (`./x/dry-run.yml`).
    Local { path: String },
    /// `registry.host/path:tag` or `…@sha256:…`, then optionally a space
    /// and the definition's path in the image (`…/echo:1 reverse/func.yml`).
    Oci { image: String, file: Option<String> },
}

impl FuncRef {
    pub fn parse(s: &str) -> Result<Self, String> {
        let s = s.trim();
        if s.is_empty() {
            return Err("a function reference can't be empty".into());
        }
        if s.starts_with("./") || s.starts_with("../") || s.starts_with('/') {
            return Ok(Self::Local { path: s.to_owned() });
        }
        if s.starts_with("builtin://") {
            return Err(format!("`{s}`: GitLab's built-in functions don't run on the Forgust runner"));
        }
        let (image, file) = match s.split_once(' ') {
            Some((i, f)) => (i, Some(f.trim())),
            None => (s, None),
        };
        if let Some(f) = file
            && (f.is_empty() || f.starts_with('/') || f.split('/').any(|p| p == ".." || p.is_empty()))
        {
            return Err(format!("`{s}`: the path after the image is a file inside it, without `..`"));
        }
        let first = image.split('/').next().unwrap_or_default();
        let registry = first.contains('.') || first.contains(':') || first == "localhost";
        let has_tag = image.contains("@sha256:") || image.rsplit('/').next().is_some_and(|l| l.contains(':'));
        if image.contains('@') && !image.contains("@sha256:") {
            return Err(format!("`{s}`: functions from git are deprecated by GitLab and not supported: publish it to a registry"));
        }
        if !registry || !image.contains('/') || !has_tag {
            return Err(format!("`{s}` is not a function reference: use `registry.host/path:tag` or `./path`"));
        }
        Ok(Self::Oci { image: image.to_owned(), file: file.map(str::to_owned) })
    }
}

/// A function's definition.
#[derive(Debug, Clone, PartialEq)]
pub struct Function {
    pub inputs: Vec<Param>,
    pub outputs: Outputs,
    /// Set for its program or each of its steps; wins over everything else.
    pub env: Vec<(String, String)>,
    pub body: Body,
}

/// An input or an output of the spec.
#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: String,
    pub kind: Type,
    /// Optional when set: used when the caller (or the function) gives none.
    pub default: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outputs {
    Declared(Vec<Param>),
    /// `outputs: delegate`: those of the step `delegate:` names.
    Delegate,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    /// A program, started without a shell.
    Exec { command: Vec<String>, work_dir: Option<String> },
    /// Steps, in order; the first failure stops them.
    Run { steps: Vec<FuncStep>, outputs: Vec<(String, Value)>, delegate: Option<String> },
}

#[derive(Debug, Clone, PartialEq)]
pub struct FuncStep {
    pub name: String,
    pub call: Call,
    pub inputs: Vec<(String, Value)>,
    pub env: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    /// `func:` (or the deprecated `step:`), as written.
    Func(String),
    /// `script:`, run with `bash` (or `sh` without it).
    Script(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Type {
    String,
    Number,
    Boolean,
    Array,
    Struct,
}

impl Type {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "string" => Self::String,
            "number" => Self::Number,
            "boolean" => Self::Boolean,
            "array" => Self::Array,
            "struct" => Self::Struct,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::Array => "array",
            Self::Struct => "struct",
        }
    }

    fn holds(self, v: &Value) -> bool {
        matches!(
            (self, v),
            (Self::String, Value::String(_))
                | (Self::Number, Value::Number(_))
                | (Self::Boolean, Value::Bool(_))
                | (Self::Array, Value::Array(_))
                | (Self::Struct, Value::Object(_))
        )
    }

    /// `v` as this type: a workflow's `with:` gives text, so text is read
    /// as the number, boolean or JSON it spells.
    pub fn coerce(self, v: Value) -> Result<Value, Value> {
        if self.holds(&v) {
            return Ok(v);
        }
        let parsed = match (&v, self) {
            (Value::String(s), Self::Number) => s.trim().parse::<f64>().ok().and_then(serde_json::Number::from_f64).map(|n| {
                // whole numbers stay integers, as YAML wrote them
                if n.as_f64().is_some_and(|f| f.fract() == 0.0 && f.abs() < 9e15) {
                    Value::from(n.as_f64().unwrap_or_default() as i64)
                } else {
                    Value::Number(n)
                }
            }),
            (Value::String(s), Self::Boolean) => match s.trim() {
                "true" => Some(Value::Bool(true)),
                "false" => Some(Value::Bool(false)),
                _ => None,
            },
            (Value::String(s), Self::Array | Self::Struct) => serde_json::from_str::<Value>(s).ok().filter(|p| self.holds(p)),
            (Value::Number(_) | Value::Bool(_), Self::String) => Some(Value::String(v.to_string())),
            _ => None,
        };
        parsed.ok_or(v)
    }
}

/// The function's inputs from what the caller gave: each one typed, the
/// defaults filled in. Unknown and missing inputs are errors.
pub fn inputs(spec: &[Param], given: Vec<(String, Value)>) -> Result<Vec<(String, Value)>, String> {
    typed(
        spec,
        &given,
        "input",
        |name| {
            let known: Vec<&str> = spec.iter().map(|p| p.name.as_str()).collect();
            if known.is_empty() {
                format!("input `{name}`: this function takes no inputs")
            } else {
                format!("input `{name}`: this function takes {}", known.join(", "))
            }
        },
        "is required",
    )
}

/// What a program wrote to its `output_file` or `export_file`: one JSON
/// object per line, `{"name": "...", "value": ...}`.
pub fn read_lines(text: &str) -> (Vec<(String, Value)>, Vec<String>) {
    let mut values = Vec::new();
    let mut problems = Vec::new();
    for (n, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(line) {
            Ok(Value::Object(mut o)) => match (o.remove("name"), o.remove("value")) {
                (Some(Value::String(name)), Some(value)) if !name.is_empty() => values.push((name, value)),
                _ => problems.push(format!("line {}: needs a `name` and a `value`", n + 1)),
            },
            _ => problems.push(format!("line {}: not a JSON object", n + 1)),
        }
    }
    (values, problems)
}

/// The function's outputs from what it wrote (or its steps gave): typed,
/// defaults filled in, undeclared ones refused.
pub fn outputs(spec: &[Param], written: Vec<(String, Value)>) -> Result<Vec<(String, Value)>, String> {
    typed(spec, &written, "output", |name| format!("output `{name}` isn't declared in the function's spec"), "was not written")
}

/// `given` against `spec`: an unknown name is `unknown(name)`; the last value
/// given for each, coerced to its type, else its default, else `{what} `x` {missing}`.
fn typed(
    spec: &[Param],
    given: &[(String, Value)],
    what: &str,
    unknown: impl Fn(&str) -> String,
    missing: &str,
) -> Result<Vec<(String, Value)>, String> {
    if let Some((name, _)) = given.iter().find(|(n, _)| !spec.iter().any(|p| p.name == *n)) {
        return Err(unknown(name));
    }
    spec.iter()
        .map(|p| {
            let value = match given.iter().rev().find(|(n, _)| *n == p.name) {
                Some((_, v)) => {
                    p.kind.coerce(v.clone()).map_err(|v| format!("{what} `{}`: {} is not a {}", p.name, describe(&v), p.kind.name()))?
                }
                None => p.default.clone().ok_or_else(|| format!("{what} `{}` {missing}", p.name))?,
            };
            Ok((p.name.clone(), value))
        })
        .collect()
}

fn describe(v: &Value) -> String {
    let s = v.to_string();
    if s.chars().count() > 40 { format!("{}…", s.chars().take(40).collect::<String>()) } else { s }
}

/// The YAML documents of a definition, as JSON, bounded.
fn documents(source: &str) -> Result<Vec<Value>, String> {
    if source.len() > MAX_BYTES {
        return Err(format!("larger than {} KiB", MAX_BYTES / 1024));
    }
    let mut parser = saphyr_parser::Parser::new_from_str(source);
    let mut loader = saphyr::YamlLoader::<YamlOwned>::default();
    loader.allow_duplicate_keys(false);
    let scan = parser.load(&mut loader, true);
    if let Some(e) = loader.error() {
        return Err(yaml_error(e));
    }
    scan.map_err(|e| yaml_error(&e))?;
    loader.into_documents().iter().map(|d| json(d, 0)).collect()
}

/// Reads a `func.yml`.
pub fn parse(source: &str) -> Result<Function, String> {
    let docs = documents(source)?;
    let (spec, def) = match docs.as_slice() {
        [spec, def] => (spec, def),
        _ => return Err("a function has two YAML documents: `spec:`, then `---` and its definition (`exec:` or `run:`)".into()),
    };
    let spec = object(spec, "")?;
    known(spec, "", &["spec"])?;
    let spec = match spec.get("spec") {
        None | Some(Value::Null) => &Map::new(),
        Some(v) => object(v, "spec")?,
    };
    known(spec, "spec", &["inputs", "outputs"])?;
    let inputs = params(spec.get("inputs"), "spec.inputs")?;
    let outputs_spec = match spec.get("outputs") {
        Some(Value::String(s)) if s == "delegate" => Outputs::Delegate,
        other => Outputs::Declared(params(other, "spec.outputs")?),
    };

    let def = object(def, "")?;
    known(def, "", &["exec", "run", "env", "outputs", "delegate"])?;
    let env = env(def.get("env"), "env")?;
    let body = match (def.get("exec"), def.get("run")) {
        (Some(_), Some(_)) => return Err("a function has `exec:` or `run:`, not both".into()),
        (None, None) => return Err("a function needs `exec:` (a program) or `run:` (steps)".into()),
        (Some(e), None) => {
            if outputs_spec == Outputs::Delegate {
                return Err("`spec: outputs: delegate` goes with `run:`: a program writes its outputs to `${{ output_file }}`".into());
            }
            for k in ["outputs", "delegate"] {
                if def.contains_key(k) {
                    return Err(format!("`{k}:` goes with `run:`: an `exec:` function writes its outputs to `${{{{ output_file }}}}`"));
                }
            }
            let e = object(e, "exec")?;
            known(e, "exec", &["command", "work_dir"])?;
            let command = match e.get("command") {
                Some(Value::Array(items)) if !items.is_empty() => items
                    .iter()
                    .enumerate()
                    .map(|(i, v)| scalar_text(v).ok_or_else(|| format!("`exec.command[{i}]` must be a string")))
                    .collect::<Result<Vec<_>, _>>()?,
                Some(_) => return Err("`exec.command` is a list of strings: the program, then its arguments".into()),
                None => return Err("`exec:` needs `command:`".into()),
            };
            let work_dir = match e.get("work_dir") {
                None | Some(Value::Null) => None,
                Some(v) => Some(scalar_text(v).ok_or("`exec.work_dir` must be a string")?),
            };
            Body::Exec { command, work_dir }
        }
        (None, Some(r)) => {
            let Value::Array(items) = r else { return Err("`run:` is a list of steps".into()) };
            if items.is_empty() {
                return Err("`run:` needs at least one step".into());
            }
            let mut steps = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                let s = step(item, &format!("run[{i}]"))?;
                if steps.iter().any(|o: &FuncStep| o.name == s.name) {
                    return Err(format!("`run[{i}]`: two steps are named `{}`", s.name));
                }
                steps.push(s);
            }
            let outputs = match def.get("outputs") {
                None | Some(Value::Null) => vec![],
                Some(v) => object(v, "outputs")?.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            };
            let delegate = match def.get("delegate") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if steps.iter().any(|st| st.name == *s) => Some(s.clone()),
                Some(Value::String(s)) => return Err(format!("`delegate: {s}`: no step has that name")),
                Some(_) => return Err("`delegate:` names one of the steps".into()),
            };
            match (delegate.is_some(), matches!(outputs_spec, Outputs::Delegate)) {
                (true, false) => return Err("`delegate:` goes with `spec: outputs: delegate`".into()),
                (false, true) => return Err("`spec: outputs: delegate` needs `delegate:` here".into()),
                _ => {}
            }
            Body::Run { steps, outputs, delegate }
        }
    };
    Ok(Function { inputs, outputs: outputs_spec, env, body })
}

fn step(v: &Value, at: &str) -> Result<FuncStep, String> {
    let m = object(v, at)?;
    known(m, at, &["name", "func", "step", "script", "inputs", "env"])?;
    let name = match m.get("name") {
        Some(Value::String(n)) if valid_name(n) => n.clone(),
        Some(_) => return Err(format!("`{at}.name`: letters, digits and `_`, not starting with a digit")),
        None => return Err(format!("`{at}` needs a `name:`")),
    };
    let func = m.get("func").or_else(|| m.get("step"));
    let call = match (func, m.get("script")) {
        (Some(_), Some(_)) => return Err(format!("`{at}` has `func:` or `script:`, not both")),
        (Some(Value::String(f)), None) => Call::Func(f.clone()),
        (Some(_), None) => return Err(format!("`{at}.func` is a reference: `registry.host/path:tag` or `./path`")),
        (None, Some(s)) => Call::Script(scalar_text(s).ok_or_else(|| format!("`{at}.script` must be a string"))?),
        (None, None) => return Err(format!("`{at}` needs `func:` or `script:`")),
    };
    if matches!(call, Call::Script(_)) && m.contains_key("inputs") {
        return Err(format!("`{at}.inputs` goes with `func:`"));
    }
    let inputs = match m.get("inputs") {
        None | Some(Value::Null) => vec![],
        Some(v) => object(v, &format!("{at}.inputs"))?.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
    };
    Ok(FuncStep { name, call, inputs, env: env(m.get("env"), &format!("{at}.env"))? })
}

fn params(v: Option<&Value>, at: &str) -> Result<Vec<Param>, String> {
    let m = match v {
        None | Some(Value::Null) => return Ok(vec![]),
        Some(v) => object(v, at)?,
    };
    let mut out = Vec::with_capacity(m.len());
    for (name, p) in m {
        let here = format!("{at}.{name}");
        if !valid_name(name) {
            return Err(format!("`{here}`: a name has letters, digits and `_`, not starting with a digit"));
        }
        let p = object(p, &here)?;
        known(p, &here, &["type", "default", "description", "sensitive"])?;
        let kind = match p.get("type") {
            Some(Value::String(t)) => {
                Type::parse(t).ok_or_else(|| format!("`{here}.type`: one of string, number, boolean, array, struct"))?
            }
            _ => return Err(format!("`{here}` needs a `type:` (string, number, boolean, array or struct)")),
        };
        let default = match p.get("default") {
            None => None,
            Some(d) => Some(kind.coerce(d.clone()).map_err(|d| format!("`{here}.default`: {} is not a {}", describe(&d), kind.name()))?),
        };
        out.push(Param { name: name.clone(), kind, default });
    }
    Ok(out)
}

fn env(v: Option<&Value>, at: &str) -> Result<Vec<(String, String)>, String> {
    let m = match v {
        None | Some(Value::Null) => return Ok(vec![]),
        Some(v) => object(v, at)?,
    };
    m.iter()
        .map(|(k, v)| scalar_text(v).map(|s| (k.clone(), s)).ok_or_else(|| format!("`{at}.{k}` must be a string, number or boolean")))
        .collect()
}

fn object<'a>(v: &'a Value, at: &str) -> Result<&'a Map<String, Value>, String> {
    match v {
        Value::Object(m) => Ok(m),
        _ if at.is_empty() => Err("a document must be a mapping".into()),
        _ => Err(format!("`{at}` must be a mapping")),
    }
}

fn known(m: &Map<String, Value>, at: &str, keys: &[&str]) -> Result<(), String> {
    match m.keys().find(|k| !keys.contains(&k.as_str())) {
        None => Ok(()),
        Some(k) => {
            let here = if at.is_empty() { k.clone() } else { format!("{at}.{k}") };
            Err(format!("`{here}` is not a key here: {} are", keys.iter().map(|k| format!("`{k}`")).collect::<Vec<_>>().join(", ")))
        }
    }
}

/// A scalar as text: what a string, a number or a boolean reads as.
fn scalar_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn valid_name(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|f| f.is_ascii_alphabetic() || f == '_') && c.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn yaml_error(e: &saphyr::ScanError) -> String {
    format!("line {}: {}", e.marker().line(), e.info())
}

fn json(y: &YamlOwned, depth: usize) -> Result<Value, String> {
    if depth > MAX_DEPTH {
        return Err(format!("nested deeper than {MAX_DEPTH} levels"));
    }
    Ok(match y {
        YamlOwned::Value(s) => scalar(s),
        YamlOwned::Representation(s, ..) => Value::String(s.clone()),
        YamlOwned::Sequence(items) => Value::Array(items.iter().map(|i| json(i, depth + 1)).collect::<Result<_, _>>()?),
        YamlOwned::Mapping(m) => {
            let mut out = Map::new();
            for (k, v) in m {
                let key = match k {
                    YamlOwned::Value(s) => match scalar(s) {
                        Value::String(s) => s,
                        Value::Null => return Err("a key must be a string".into()),
                        other => other.to_string(),
                    },
                    YamlOwned::Representation(s, ..) => s.clone(),
                    _ => return Err("a key must be a string".into()),
                };
                out.insert(key, json(v, depth + 1)?);
            }
            Value::Object(out)
        }
        YamlOwned::Tagged(..) => return Err("YAML tags are not supported".into()),
        YamlOwned::Alias(_) | YamlOwned::BadValue => return Err("a value this reader can't load (unresolved alias?)".into()),
    })
}

fn scalar(s: &ScalarOwned) -> Value {
    match s {
        ScalarOwned::Null => Value::Null,
        ScalarOwned::Boolean(b) => Value::Bool(*b),
        ScalarOwned::Integer(i) => Value::from(*i),
        ScalarOwned::FloatingPoint(f) => serde_json::Number::from_f64(f.into_inner()).map_or(Value::Null, Value::Number),
        ScalarOwned::String(s) => Value::String(s.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const EXEC: &str = r#"
spec:
  inputs:
    message:
      type: string
    count:
      type: number
      default: 1
  outputs:
    greeting:
      type: string
---
exec:
  command: ["${{ func_dir }}/greet", "${{ inputs.message }}"]
  work_dir: "${{ func_dir }}"
env:
  GREETING_STYLE: loud
"#;

    #[test]
    fn exec_function() {
        let f = parse(EXEC).unwrap();
        assert_eq!(f.inputs.len(), 2);
        // by name: a mapping's order isn't kept
        assert_eq!(f.inputs[0], Param { name: "count".into(), kind: Type::Number, default: Some(json!(1)) });
        assert_eq!(f.outputs, Outputs::Declared(vec![Param { name: "greeting".into(), kind: Type::String, default: None }]));
        assert_eq!(f.env, vec![("GREETING_STYLE".into(), "loud".into())]);
        assert_eq!(
            f.body,
            Body::Exec {
                command: vec!["${{ func_dir }}/greet".into(), "${{ inputs.message }}".into()],
                work_dir: Some("${{ func_dir }}".into())
            }
        );
    }

    #[test]
    fn run_function_with_delegate() {
        let f = parse(
            "spec:\n  outputs: delegate\n---\nrun:\n  - name: build\n    func: ./build\n    inputs: { level: 3 }\n  - name: package\n    step: registry.example.com/f/package:1\n  - name: hello\n    script: echo hi\ndelegate: package\n",
        )
        .unwrap();
        assert_eq!(f.outputs, Outputs::Delegate);
        let Body::Run { steps, delegate, .. } = f.body else { panic!() };
        assert_eq!(delegate.as_deref(), Some("package"));
        assert_eq!(steps[0].inputs, vec![("level".into(), json!(3))]);
        assert_eq!(steps[1].call, Call::Func("registry.example.com/f/package:1".into()));
        assert_eq!(steps[2].call, Call::Script("echo hi".into()));
    }

    #[test]
    fn mistakes_are_named() {
        let err = |s: &str| parse(s).unwrap_err();
        assert!(err("exec:\n  command: [a]\n").contains("two YAML documents"));
        assert!(err("spec:\n---\nexec: {command: [a]}\nrun: []\n").contains("not both"));
        assert!(err("spec:\n  inputs:\n    x: {}\n---\nexec: {command: [a]}\n").contains("needs a `type:`"));
        assert!(err("spec:\n  inputs:\n    x: {type: string, default: [1]}\n---\nexec: {command: [a]}\n").contains("default"));
        assert!(err("spec:\n---\nexec: {command: a}\n").contains("list of strings"));
        assert!(err("spec:\n---\nexec: {command: [a], cwd: x}\n").contains("`exec.cwd` is not a key"));
        assert!(err("spec:\n---\nrun:\n  - name: a\n    script: x\n  - name: a\n    script: y\n").contains("two steps"));
        assert!(err("spec:\n---\nrun:\n  - name: 1a\n    script: x\n").contains("letters"));
        assert!(err("spec:\n---\nrun:\n  - name: a\n    script: x\ndelegate: b\n").contains("no step"));
        assert!(err("spec:\n  outputs: delegate\n---\nrun:\n  - name: a\n    script: x\n").contains("needs `delegate:`"));
        assert!(err("spec:\n---\nexec: {command: [a]}\noutputs: {x: y}\n").contains("goes with `run:`"));
        assert!(err("spec:\n  outputs: delegate\n---\nexec: {command: [a]}\n").contains("goes with `run:`"));
        assert!(err("spec:\n  a: 1\n  a: 2\n---\nexec: {command: [a]}\n").contains("line"));
    }

    #[test]
    fn inputs_are_typed_and_defaulted() {
        let f = parse(EXEC).unwrap();
        assert_eq!(
            inputs(&f.inputs, vec![("message".into(), json!("hi")), ("count".into(), json!("3"))]).unwrap(),
            vec![("count".into(), json!(3)), ("message".into(), json!("hi"))]
        );
        assert_eq!(inputs(&f.inputs, vec![("message".into(), json!(5))]).unwrap()[1].1, json!("5"));
        assert!(inputs(&f.inputs, vec![]).unwrap_err().contains("`message` is required"));
        assert!(
            inputs(&f.inputs, vec![("message".into(), json!("a")), ("x".into(), json!(1))]).unwrap_err().contains("takes count, message")
        );
        assert!(
            inputs(&f.inputs, vec![("message".into(), json!("a")), ("count".into(), json!("many"))]).unwrap_err().contains("not a number")
        );
        assert_eq!(Type::Struct.coerce(json!(r#"{"a":1}"#)), Ok(json!({"a": 1})));
        assert_eq!(Type::Boolean.coerce(json!("true")), Ok(json!(true)));
        assert!(Type::Array.coerce(json!("{}")).is_err());
    }

    #[test]
    fn output_lines() {
        let (v, problems) = read_lines("{\"name\":\"a\",\"value\":\"x\"}\n\n{\"name\":\"b\",\"value\":true}\nnope\n{\"value\":1}\n");
        assert_eq!(v, vec![("a".into(), json!("x")), ("b".into(), json!(true))]);
        assert_eq!(problems.len(), 2);
        let spec = [
            Param { name: "a".into(), kind: Type::String, default: None },
            Param { name: "n".into(), kind: Type::Number, default: Some(json!(0)) },
        ];
        assert_eq!(outputs(&spec, v.clone()[..1].to_vec()).unwrap(), vec![("a".into(), json!("x")), ("n".into(), json!(0))]);
        assert!(outputs(&spec, v).unwrap_err().contains("`b` isn't declared"));
        assert!(outputs(&spec, vec![]).unwrap_err().contains("`a` was not written"));
    }

    #[test]
    fn references() {
        assert_eq!(FuncRef::parse("./funcs/x").unwrap(), FuncRef::Local { path: "./funcs/x".into() });
        assert_eq!(FuncRef::parse("/opt/f").unwrap(), FuncRef::Local { path: "/opt/f".into() });
        assert_eq!(
            FuncRef::parse("registry.gitlab.com/a/echo:1 reverse/func.yml").unwrap(),
            FuncRef::Oci { image: "registry.gitlab.com/a/echo:1".into(), file: Some("reverse/func.yml".into()) }
        );
        assert!(matches!(FuncRef::parse("ghcr.io/a/b@sha256:00").unwrap(), FuncRef::Oci { file: None, .. }));
        assert!(FuncRef::parse("gitlab.com/funcs/repo@v1").unwrap_err().contains("git"));
        assert!(FuncRef::parse("builtin://function/oci/build").unwrap_err().contains("built-in"));
        assert!(FuncRef::parse("echo:1").is_err());
        assert!(FuncRef::parse("ghcr.io/a/echo").is_err());
        assert!(FuncRef::parse("ghcr.io/a/echo:1 ../x").is_err());
    }
}
