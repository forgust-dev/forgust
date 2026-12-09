//! YAML as a small tree that remembers where every key and value is, so an
//! error can name the line. Duplicate keys are an error (unlike
//! `.gitlab-ci.yml`, a new format has no old files to stay lenient for);
//! anchors and aliases work, within saphyr's expansion budget.

use saphyr::{MarkedYamlOwned, ScalarOwned, YamlDataOwned};

use crate::error::{Error, Pos};

/// Deepest nesting accepted: keeps hostile files from exhausting the stack.
const MAX_DEPTH: usize = 64;
/// Largest workflow file accepted.
pub const MAX_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub pos: Pos,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Seq(Vec<Node>),
    /// In file order.
    Map(Vec<(Key, Node)>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    pub pos: Pos,
    pub name: String,
}

impl Node {
    pub fn type_name(&self) -> &'static str {
        match self.value {
            Value::Null => "nothing",
            Value::Bool(_) => "a boolean",
            Value::Int(_) => "a number",
            Value::Float(_) => "a number",
            Value::Str(_) => "a string",
            Value::Seq(_) => "a list",
            Value::Map(_) => "a mapping",
        }
    }
}

/// Parse the first YAML document of `source`; an empty file is an empty mapping.
pub fn parse(source: &str) -> Result<Node, Error> {
    if source.len() > MAX_BYTES {
        return Err(Error::invalid(Pos::START, "", format!("the file is larger than {} KiB", MAX_BYTES / 1024)));
    }
    depth_ok(source)?;
    let mut parser = saphyr_parser::Parser::new_from_str(source);
    let mut loader = saphyr::YamlLoader::<MarkedYamlOwned>::default();
    loader.allow_duplicate_keys(false);
    let scan = parser.load(&mut loader, true);
    if let Some(e) = loader.error() {
        return Err(scan_error(e));
    }
    scan.map_err(|e| scan_error(&e))?;
    match loader.into_documents().into_iter().next() {
        None => Ok(Node { pos: Pos::START, value: Value::Map(vec![]) }),
        Some(doc) => convert(&doc, 0),
    }
}

fn scan_error(e: &saphyr::ScanError) -> Error {
    let m = e.marker();
    Error::yaml(Pos { line: m.line(), col: m.col() + 1 }, e.info().to_owned())
}

/// Refuse nesting past [`MAX_DEPTH`] before anything is built, counting what
/// aliases expand into: an alias at depth `d` to a collection `h` levels high
/// nests `d + h` deep once loaded (chained anchors would otherwise multiply
/// the depth, and building, converting or dropping such a tree recurses).
fn depth_ok(source: &str) -> Result<(), Error> {
    use std::collections::HashMap;

    use saphyr_parser::{Event, Parser};
    // anchor id → how many levels its node is high (0 for a scalar)
    let mut heights: HashMap<usize, usize> = HashMap::new();
    // the open collections: (anchor id, deepest level reached inside, from the root)
    let mut open: Vec<(usize, usize)> = Vec::new();
    let too_deep = |span: &saphyr_parser::Span| {
        let pos = Pos { line: span.start.line(), col: span.start.col() + 1 };
        Err(Error::yaml(pos, format!("nested deeper than {MAX_DEPTH} levels")))
    };
    for ev in Parser::new_from_str(source) {
        let (ev, span) = ev.map_err(|e| scan_error(&e))?;
        // how deep the event's node reaches, from the root
        let reach = match ev {
            Event::SequenceStart(anchor, _) | Event::MappingStart(anchor, _) => {
                let depth = open.len() + 1;
                if depth > MAX_DEPTH {
                    return too_deep(&span);
                }
                open.push((anchor, depth));
                continue;
            }
            Event::SequenceEnd | Event::MappingEnd => {
                let Some((anchor, deepest)) = open.pop() else { continue };
                if anchor != 0 {
                    heights.insert(anchor, deepest - open.len());
                }
                deepest
            }
            Event::Alias(anchor) => open.len() + heights.get(&anchor).copied().unwrap_or(0),
            Event::Scalar(_, _, anchor, _) => {
                if anchor != 0 {
                    heights.insert(anchor, 0);
                }
                open.len()
            }
            _ => continue,
        };
        if reach > MAX_DEPTH {
            return too_deep(&span);
        }
        if let Some((_, deepest)) = open.last_mut() {
            *deepest = (*deepest).max(reach);
        }
    }
    Ok(())
}

fn pos_of(n: &MarkedYamlOwned) -> Pos {
    Pos { line: n.span.start.line(), col: n.span.start.col() + 1 }
}

/// `depth`: the collections around `n`. [`depth_ok`] already refused deeper
/// files; this keeps the recursion bounded whatever the loader built.
fn convert(n: &MarkedYamlOwned, depth: usize) -> Result<Node, Error> {
    let pos = pos_of(n);
    if depth > MAX_DEPTH {
        return Err(Error::yaml(pos, format!("nested deeper than {MAX_DEPTH} levels")));
    }
    let value = match &n.data {
        YamlDataOwned::Value(s) => scalar(s),
        YamlDataOwned::Representation(s, ..) => Value::Str(s.clone()),
        YamlDataOwned::Sequence(items) => Value::Seq(items.iter().map(|i| convert(i, depth + 1)).collect::<Result<_, _>>()?),
        YamlDataOwned::Mapping(map) => {
            let mut out = Vec::with_capacity(map.len());
            for (k, v) in map {
                let name = match &k.data {
                    YamlDataOwned::Value(s) => match scalar(s) {
                        Value::Str(s) => s,
                        Value::Int(i) => i.to_string(),
                        Value::Bool(b) => b.to_string(),
                        Value::Float(f) => f.to_string(),
                        _ => return Err(Error::invalid(pos_of(k), "", "a key must be a string")),
                    },
                    YamlDataOwned::Representation(s, ..) => s.clone(),
                    _ => return Err(Error::invalid(pos_of(k), "", "a key must be a string")),
                };
                no_nul(pos_of(k), &name)?;
                out.push((Key { pos: pos_of(k), name }, convert(v, depth + 1)?));
            }
            Value::Map(out)
        }
        YamlDataOwned::Tagged(tag, _) => {
            return Err(Error::invalid(pos, "", format!("YAML tags (`!{}`) are not supported", tag.suffix)));
        }
        YamlDataOwned::Alias(_) | YamlDataOwned::BadValue => {
            return Err(Error::yaml(pos, "a value this reader can't load (unresolved alias?)"));
        }
    };
    if let Value::Str(s) = &value {
        no_nul(pos, s)?;
    }
    Ok(Node { pos, value })
}

/// A NUL (`"\0"`) can't be stored nor passed to a process: refused here, with
/// its place, rather than failing the whole push when the pipeline is saved.
fn no_nul(pos: Pos, s: &str) -> Result<(), Error> {
    if s.contains('\0') {
        return Err(Error::invalid(pos, "", "a NUL character (`\\0`) can't be used"));
    }
    Ok(())
}

fn scalar(s: &ScalarOwned) -> Value {
    match s {
        ScalarOwned::Null => Value::Null,
        ScalarOwned::Boolean(b) => Value::Bool(*b),
        ScalarOwned::Integer(i) => Value::Int(*i),
        ScalarOwned::FloatingPoint(f) => Value::Float(f.into_inner()),
        ScalarOwned::String(s) => Value::Str(s.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_positions_and_order() {
        let n = parse("b: 1\na:\n  - x\n  - true\n").unwrap();
        let Value::Map(m) = n.value else { panic!() };
        assert_eq!(m[0].0.name, "b");
        assert_eq!((m[1].0.name.as_str(), m[1].0.pos), ("a", Pos { line: 2, col: 1 }));
        let Value::Seq(s) = &m[1].1.value else { panic!() };
        assert_eq!(s[0].pos, Pos { line: 3, col: 5 });
        assert_eq!(s[1].value, Value::Bool(true));
    }

    #[test]
    fn duplicate_keys_are_an_error() {
        let e = parse("a: 1\na: 2\n").unwrap_err();
        assert_eq!(e.pos.line, 2, "{e}");
    }

    #[test]
    fn nul_characters_are_refused_where_they_are() {
        let e = parse("a: ok\nb: \"x\\0y\"\n").unwrap_err();
        assert_eq!((e.pos.line, e.pos.col), (2, 4), "{e:?}");
        assert!(e.to_string().contains("NUL"), "{e}");
        let e = parse("\"k\\0\": 1\n").unwrap_err();
        assert_eq!(e.pos.line, 1, "{e:?}");
    }

    #[test]
    fn aliases_expand() {
        let n = parse("x: &v {a: 1}\ny: *v\n").unwrap();
        let Value::Map(m) = n.value else { panic!() };
        assert_eq!(m[0].1.value, m[1].1.value);
    }

    #[test]
    fn empty_and_deep() {
        assert_eq!(parse("").unwrap().value, Value::Map(vec![]));
        let deep = "a: ".to_owned() + &"[".repeat(100) + &"]".repeat(100);
        assert!(parse(&deep).unwrap_err().message.contains("nested deeper"));
        // exactly at the limit is fine, one more is not
        let at = |n: usize| "a: ".to_owned() + &"[".repeat(n - 1) + &"]".repeat(n - 1);
        assert!(parse(&at(MAX_DEPTH)).is_ok());
        assert!(parse(&at(MAX_DEPTH + 1)).is_err());
    }

    #[test]
    fn aliases_count_toward_the_depth() {
        // each anchor nests the previous one 40 levels deeper: 3 links pass the
        // limit though no part of the text does
        let mut src = String::new();
        for i in 0..200 {
            let inner = if i == 0 { "x".to_owned() } else { format!("*a{}", i - 1) };
            src += &format!("k{i}: &a{i} {}{inner}{}\n", "[".repeat(40), "]".repeat(40));
        }
        let e = parse(&src).unwrap_err();
        assert!(e.message.contains("nested deeper") && e.pos.line == 2, "{e}");
        // an alias to a scalar or a shallow collection is fine
        assert!(parse("a: &x [[1]]\nb: [[*x]]\nc: &s v\nd: *s\n").is_ok());
        // a key alias counts too
        let x = format!("a: &x {}1{}\n", "[".repeat(63), "]".repeat(63));
        assert!(parse(&(x.clone() + "b: *x\n")).is_ok());
        assert!(parse(&(x + "b:\n  - ? *x\n    : 1\n")).unwrap_err().message.contains("nested deeper"));
    }
}
