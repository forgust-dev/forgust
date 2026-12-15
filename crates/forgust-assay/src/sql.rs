//! What a SQL migration does, statement by statement, read without a database: the tables, views
//! and columns it creates, drops, renames or changes, and the rows it deletes, updates or inserts.
//! What only speeds a query up or guards the data (an index, a constraint, a trigger, a
//! function) says nothing to the code reading the tables; a statement of another kind (a `DO`
//! block, a procedure's call) is counted as not read, since what it does is not known.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::LazyLock;

use regex::Regex;

use crate::migrations::Effect;
use crate::{DbChange, DbWhat};

/// A migration as read: what it does, its statements assay does not read, and a digest of its
/// text that spaces, comments and capitals outside quotes do not change.
#[derive(Debug, Default)]
pub(crate) struct Reading {
    pub(crate) effects: Vec<Effect>,
    pub(crate) unread: usize,
    pub(crate) digest: u64,
    /// Its tool knows it by its whole name, not its version alone, as its marks tell
    /// (sql-migrate's, node-pg-migrate's): renamed, it is another.
    pub(crate) by_name: bool,
}

/// A migration past this size is not read: it holds data more than a schema.
const MAX_BYTES: usize = 8 << 20;

/// A migration's bytes that are not UTF-8, as text: UTF-16 by its byte order mark (as SQL
/// Server's tools save it), else with the bytes that are not replaced (a comment in Latin-1).
pub(crate) fn decode(bytes: &[u8]) -> String {
    let utf16 = |unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes[2..].as_chunks::<2>().0.iter().map(|p| unit(*p)).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xff, 0xfe, ..] => utf16(u16::from_le_bytes),
        [0xfe, 0xff, ..] => utf16(u16::from_be_bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// A migration whose text assay could not have (a link): one statement not read, and a digest of
/// its path, so that it is not taken for another.
pub(crate) fn unreadable(path: &str) -> Reading {
    Reading { unread: 1, digest: hash_of(("unreadable", path)), ..Default::default() }
}

fn hash_of(v: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

/// A migration's reading, its part that migrates up only: goose's, dbmate's, sql-migrate's,
/// node-pg-migrate's and tern's files end with the part that undoes it.
pub(crate) fn read(text: &str) -> Reading {
    static DOWN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?im)^[ \t]*--[ \t]*(?:\+goose[ \t]+down|migrate:down|\+migrate[ \t]+down)\b",
            r"|^[ \t]*--[ \t]*down[ \t]+migration[ \t]*$",
            r"|^[ \t]*----[ \t]*create[ \t]+above[ \t]*/[ \t]*drop[ \t]+below\b",
        ))
        .expect("valid")
    });
    // a byte order mark is no statement's; a checkout's line ends (`eol=crlf`) are the commit's
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lf;
    let text = if text.contains("\r\n") {
        lf = text.replace("\r\n", "\n");
        lf.as_str()
    } else {
        text
    };
    static BY_NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?im)^[ \t]*--[ \t]*(?:\+migrate[ \t]+up\b|up[ \t]+migration[ \t]*$)").expect("valid"));
    let by_name = BY_NAME.is_match(text);
    let up = DOWN.find(text).map_or(text, |m| &text[..m.start()]);
    if up.len() > MAX_BYTES {
        return Reading { unread: 1, digest: hash_of(up), by_name, ..Default::default() };
    }
    let mut scanned = scan(up, true);
    // a backslash escapes a quote in MySQL's strings, not in the standard's (Postgres', SQLite's,
    // SQL Server's): a text whose strings only close if it does not is read so
    if scanned.2 {
        let literal = scan(up, false);
        if !literal.2 {
            scanned = literal;
        }
    }
    let (statements, digest, unended) = scanned;
    let mut out = Reading { digest, by_name, ..Default::default() };
    // a string or a name never closed runs to the end: the statement it starts is not read
    let ended = statements.len().saturating_sub(usize::from(unended));
    for s in &statements[..ended] {
        if !said(s, &mut out.effects) {
            out.unread += 1;
        }
    }
    out.unread += statements.len() - ended;
    // a migration's temporary tables go with its session: what it does to them changes nothing
    let temporary: Vec<String> = statements
        .iter()
        .filter_map(|s| CREATE_TABLE.captures(&s.shape).filter(|c| c.get(2).is_some()).map(|c| clean(&c[3]).to_lowercase()))
        .collect();
    if !temporary.is_empty() {
        out.effects.retain(|e| !matches!(e, Effect::Did(c) if temporary.contains(&c.name.to_lowercase())));
    }
    out
}

/// A statement as read: its text with its strings' content taken out (`''`) and its
/// dollar-quoted bodies (a function's, a `DO` block's) as `$$`, spaces made one; and the strings'
/// content, in order.
#[derive(Debug, PartialEq)]
struct Statement {
    shape: String,
    strings: Vec<String>,
}

/// The statements of a migration's text, a digest of what they say (comments out, spaces made
/// one, capitals outside quotes and strings left aside), and whether its last statement runs to
/// the end in a string, a quoted name or a body never closed. A backslash escapes in its strings
/// if `escapes` (MySQL's), else only in Postgres' `E''`.
fn scan(text: &str, escapes: bool) -> (Vec<Statement>, u64, bool) {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut digest = String::new();
    let mut shape = String::new();
    let mut strings = Vec::new();
    // a statement whose body runs over several (`BEGIN ATOMIC … END`, MySQL's `BEGIN … END`)
    let mut open: Option<Open> = None;
    let mut delimiter = ";".to_string();
    let mut line_start = true;
    let mut unended = false;
    let mut i = 0;
    let space = |s: &mut String| {
        if !s.is_empty() && !s.ends_with(' ') {
            s.push(' ');
        }
    };
    // the digest keeps a space between two words only: `( id` is `(id`
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '"' | '`' | '\'');
    let put = |d: &mut String, text: &str| {
        if d.ends_with(' ') {
            let before = d[..d.len() - 1].chars().last();
            if !before.is_some_and(word) || !text.chars().next().is_some_and(word) {
                d.pop();
            }
        }
        d.push_str(text);
    };
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            line_start |= c == b'\n';
            space(&mut shape);
            space(&mut digest);
            i += 1;
            continue;
        }
        let at_line = std::mem::take(&mut line_start);
        // MySQL's `DELIMITER $$`: a line of its own, between two statements (not a column so named)
        if at_line
            && shape.is_empty()
            && let Some((d, next)) = delimiter_line(text, i)
        {
            delimiter = d;
            i = next;
            line_start = true;
            continue;
        }
        // SQL Server's `GO`: a line of its own, out of any parenthesis, that ends a batch and the
        // statement in it (a routine's body too)
        if at_line
            && let Some(next) = go_line(text, i)
            && shape.matches('(').count() <= shape.matches(')').count()
        {
            put(&mut digest, ";");
            let s = Statement { shape: std::mem::take(&mut shape).trim().to_string(), strings: std::mem::take(&mut strings) };
            ended(s, &mut open, &mut out);
            if let Some(o) = open.take() {
                out.push(whole(o.parts));
            }
            i = next;
            line_start = true;
            continue;
        }
        if text[i..].starts_with(delimiter.as_str()) {
            i += delimiter.len();
            put(&mut digest, ";");
            let s = Statement { shape: std::mem::take(&mut shape).trim().to_string(), strings: std::mem::take(&mut strings) };
            ended(s, &mut open, &mut out);
            continue;
        }
        if b[i..].starts_with(b"--") {
            i = text[i..].find('\n').map_or(b.len(), |n| i + n);
            continue;
        }
        if b[i..].starts_with(b"/*") {
            // Postgres nests them
            let mut depth = 0;
            while i < b.len() {
                if b[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if b[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            space(&mut shape);
            space(&mut digest);
            continue;
        }
        if c == b'$'
            && let Some(tag) = dollar_tag(text, i)
        {
            let body = i + tag.len();
            let close = text[body..].find(tag);
            unended |= close.is_none();
            let end = close.map_or(b.len(), |n| body + n + tag.len());
            space(&mut shape);
            shape.push_str("$$ ");
            put(&mut digest, &text[i..end]);
            i = end;
            continue;
        }
        match c {
            b'\'' => {
                let word = |x: u8| x.is_ascii_alphanumeric() || x == b'_' || x >= 0x80;
                let e = i > 0 && b[i - 1].eq_ignore_ascii_case(&b'e') && (i < 2 || !word(b[i - 2]));
                let end = if escapes || e { string_end(b, i) } else { quoted_end(b, i, b'\'') };
                let (end, closed) = end.map_or((b.len(), false), |e| (e, true));
                unended |= !closed;
                strings.push(text[i + 1..if closed { end - 1 } else { end }].to_string());
                shape.push_str("''");
                put(&mut digest, &text[i..end]);
                i = end;
            }
            b'"' | b'`' => {
                let end = quoted_end(b, i, c);
                unended |= end.is_none();
                let end = end.unwrap_or(b.len());
                shape.push_str(&text[i..end]);
                put(&mut digest, &text[i..end]);
                i = end;
            }
            _ => {
                // a character as a whole (a name may hold any)
                let ch = text[i..].chars().next().unwrap_or_default();
                let n = ch.len_utf8();
                shape.push_str(&text[i..i + n]);
                put(&mut digest, ch.to_ascii_uppercase().encode_utf8(&mut [0; 4]));
                i += n;
            }
        }
    }
    let s = Statement { shape: shape.trim().to_string(), strings };
    ended(s, &mut open, &mut out);
    // a body never closed (its END miscounted): its parts are read as their own
    if let Some(o) = open {
        out.extend(o.parts);
    }
    (out, hash_of(digest.trim()), unended)
}

/// A line that sets MySQL's delimiter (`DELIMITER $$`): the delimiter, and where the next line
/// starts.
fn delimiter_line(text: &str, at: usize) -> Option<(String, usize)> {
    let line_end = text[at..].find('\n').map_or(text.len(), |n| at + n);
    let line = text[at..line_end].trim_start();
    let rest = line.get(..9).filter(|w| w.eq_ignore_ascii_case("delimiter")).map(|_| &line[9..])?;
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let d = rest.split_whitespace().next()?;
    Some((d.to_string(), (line_end + 1).min(text.len())))
}

/// A line that is SQL Server's `GO` (`GO 5` runs the batch five times), from `at`, its first
/// character: where the next line starts.
fn go_line(text: &str, at: usize) -> Option<usize> {
    let line_end = text[at..].find('\n').map_or(text.len(), |n| at + n);
    let line = text[at..line_end].split("--").next().unwrap_or("").trim_end();
    let rest = line.get(..2).filter(|w| w.eq_ignore_ascii_case("go")).map(|_| &line[2..])?;
    let count = rest.trim_start();
    let counted = rest.starts_with([' ', '\t']) && count.bytes().all(|b| b.is_ascii_digit());
    (rest.is_empty() || counted).then_some((line_end + 1).min(text.len()))
}

/// Where a string starting at `at` (its quote) ends, past its closing quote: a quote doubled,
/// or after a backslash (MySQL's, Postgres' `E''`), is in it. None when it is never closed.
fn string_end(b: &[u8], at: usize) -> Option<usize> {
    let mut i = at + 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'\'' if b.get(i + 1) == Some(&b'\'') => i += 2,
            b'\'' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// Where a quoted name starting at `at` ends, past its closing quote (a quote doubled is in it).
/// None when it is never closed.
fn quoted_end(b: &[u8], at: usize, q: u8) -> Option<usize> {
    let mut i = at + 1;
    while i < b.len() {
        if b[i] == q {
            if b.get(i + 1) == Some(&q) {
                i += 2;
                continue;
            }
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

/// A dollar quote's tag at `at` (`$$`, `$body$`), which its body ends with too; not a
/// parameter's (`$1`).
fn dollar_tag(text: &str, at: usize) -> Option<&str> {
    let rest = &text[at + 1..];
    let n = rest.find(|c: char| !(c.is_alphanumeric() || c == '_'))?;
    (rest[n..].starts_with('$') && !rest.starts_with(|c: char| c.is_ascii_digit())).then(|| &text[at..at + n + 2])
}

/// A statement whose body runs over several, until its `END`: its parts so far, and how many
/// blocks they leave open.
struct Open {
    parts: Vec<Statement>,
    depth: i32,
}

/// A statement ended by its delimiter: one of its own, or the next part of one whose body runs
/// over several, until its `END`.
/// A body's statements as one.
fn whole(parts: Vec<Statement>) -> Statement {
    let mut whole = Statement { shape: String::new(), strings: Vec::new() };
    for (i, p) in parts.into_iter().enumerate() {
        if i > 0 {
            whole.shape.push_str("; ");
        }
        whole.shape.push_str(&p.shape);
        whole.strings.extend(p.strings);
    }
    whole
}

fn ended(s: Statement, open: &mut Option<Open>, out: &mut Vec<Statement>) {
    if let Some(o) = open {
        o.depth += depth_of(&s.shape);
        o.parts.push(s);
        if o.depth <= 0 {
            let parts = std::mem::take(&mut o.parts);
            *open = None;
            out.push(whole(parts));
        }
        return;
    }
    if s.shape.is_empty() {
        return;
    }
    static ROUTINE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^CREATE\s+(?:OR\s+REPLACE\s+)?(?:DEFINER\s*=\s*\S+\s+)?(?:FUNCTION|PROCEDURE|TRIGGER|EVENT)\b").expect("valid")
    });
    let depth = depth_of(&s.shape);
    if ROUTINE.is_match(&s.shape) && depth > 0 {
        *open = Some(Open { parts: vec![s], depth });
    } else {
        out.push(s);
    }
}

/// How many blocks a part of a body opens (`BEGIN`, `CASE`) and does not close (`END`, `END
/// CASE`; not `END IF`, `END LOOP`, which close none of those).
fn depth_of(shape: &str) -> i32 {
    let words: Vec<String> =
        shape.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).map(str::to_ascii_uppercase).collect();
    let mut depth = 0;
    let mut i = 0;
    while i < words.len() {
        match words[i].as_str() {
            "BEGIN" | "CASE" => depth += 1,
            "END" => match words.get(i + 1).map(String::as_str) {
                Some("IF" | "LOOP" | "WHILE" | "REPEAT" | "FOR") => i += 1,
                Some("CASE") => {
                    depth -= 1;
                    i += 1;
                }
                _ => depth -= 1,
            },
            _ => {}
        }
        i += 1;
    }
    depth
}

/// A name, quoted or not, schema first or not.
const NAME: &str = r#"(?:"(?:[^"]|"")+"|`[^`]+`|\[[^\]]+\]|[\w$]+)(?:\s*\.\s*(?:"(?:[^"]|"")+"|`[^`]+`|\[[^\]]+\]|[\w$]+))*"#;

fn re(pattern: &str) -> Regex {
    Regex::new(&format!("(?is){}", pattern.replace("{NAME}", NAME))).expect("valid")
}

/// A table created: `OR REPLACE` (1), temporary (2), its name (3).
static CREATE_TABLE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"^CREATE\s+(OR\s+REPLACE\s+)?(?:(?:GLOBAL|LOCAL)\s+)?(TEMP(?:ORARY)?\s+)?(?:UNLOGGED\s+)?(?:VIRTUAL\s+)?TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?({NAME})",
    )
});

/// Reads a statement: what it does, into `out`; whether it was read (what it does is told, or
/// it changes nothing the code reads).
fn said(s: &Statement, out: &mut Vec<Effect>) -> bool {
    static DROP_TABLE: LazyLock<Regex> =
        LazyLock::new(|| re(r"^DROP\s+(TEMPORARY\s+)?TABLE\s+(?:IF\s+EXISTS\s+)?(.+?)(?:\s+(?:CASCADE|RESTRICT))?$"));
    static CREATE_VIEW: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r"^CREATE\s+(?:OR\s+REPLACE\s+)?(?:(?:ALGORITHM|DEFINER|SQL\s+SECURITY)\s*=?\s*\S+\s+)*(TEMP(?:ORARY)?\s+)?(?:RECURSIVE\s+)?(?:MATERIALIZED\s+)?VIEW\s+(?:IF\s+NOT\s+EXISTS\s+)?({NAME})",
        )
    });
    static DROP_VIEW: LazyLock<Regex> =
        LazyLock::new(|| re(r"^DROP\s+(?:MATERIALIZED\s+)?VIEW\s+(?:IF\s+EXISTS\s+)?(.+?)(?:\s+(?:CASCADE|RESTRICT))?$"));
    static RENAME_TABLES: LazyLock<Regex> = LazyLock::new(|| re(r"^RENAME\s+TABLES?\s+(.+)$"));
    static RENAME_PAIR: LazyLock<Regex> = LazyLock::new(|| re(r"^({NAME})\s+TO\s+({NAME})$"));
    static CREATE_TYPE: LazyLock<Regex> = LazyLock::new(|| re(r"^CREATE\s+TYPE\s+({NAME})"));
    static ADD_VALUE: LazyLock<Regex> = LazyLock::new(|| re(r"^ALTER\s+TYPE\s+({NAME})\s+ADD\s+VALUE\b"));
    static RENAME_VALUE: LazyLock<Regex> = LazyLock::new(|| re(r"^ALTER\s+TYPE\s+({NAME})\s+RENAME\s+VALUE\s+''\s+TO\s+''$"));
    static RENAME_TYPE: LazyLock<Regex> = LazyLock::new(|| re(r"^ALTER\s+TYPE\s+({NAME})\s+RENAME\s+TO\s+({NAME})$"));
    static ALTER_TABLE: LazyLock<Regex> = LazyLock::new(|| re(r"^ALTER\s+TABLE\s+(?:IF\s+EXISTS\s+)?(?:ONLY\s+)?({NAME})\s*(.*)$"));
    static DELETE: LazyLock<Regex> =
        LazyLock::new(|| re(r"^DELETE\s+(?:(?:LOW_PRIORITY|QUICK|IGNORE)\s+)*(?:{NAME}\s+)?FROM\s+(?:ONLY\s+)?({NAME})"));
    static TRUNCATE: LazyLock<Regex> = LazyLock::new(|| {
        re(r"^TRUNCATE\s+(?:TABLE\s+)?(?:ONLY\s+)?(.+?)(?:\s+(?:RESTART|CONTINUE)\s+IDENTITY)?(?:\s+(?:CASCADE|RESTRICT))?$")
    });
    static UPDATE: LazyLock<Regex> = LazyLock::new(|| re(r"^UPDATE\s+(?:(?:LOW_PRIORITY|IGNORE)\s+)*(?:ONLY\s+)?({NAME})"));
    static MERGE: LazyLock<Regex> = LazyLock::new(|| re(r"^MERGE\s+INTO\s+(?:ONLY\s+)?({NAME})"));
    static INSERT: LazyLock<Regex> = LazyLock::new(|| {
        re(r"^(?:INSERT|REPLACE)\s+(?:OR\s+\w+\s+)?(?:(?:LOW_PRIORITY|DELAYED|HIGH_PRIORITY|IGNORE)\s+)*(?:INTO\s+)?({NAME})")
    });
    static QUIET: LazyLock<Regex> = LazyLock::new(|| {
        re(concat!(
            r"^(?:(?:CREATE|DROP|ALTER)\s+(?:UNIQUE\s+)?INDEX\b|REINDEX\b",
            r"|CREATE\s+(?:OR\s+REPLACE\s+)?(?:CONSTRAINT\s+)?(?:DEFINER\s*=\s*\S+\s+)?(?:FUNCTION|PROCEDURE|TRIGGER|EVENT|RULE|AGGREGATE)\b",
            r"|(?:CREATE|DROP|ALTER)\s+(?:EXTENSION|SEQUENCE|POLICY|SCHEMA|STATISTICS|PUBLICATION|SUBSCRIPTION|DOMAIN|COLLATION|OPERATOR|CAST|EVENT\s+TRIGGER|TEXT\s+SEARCH|SERVER|FOREIGN\s+DATA\s+WRAPPER|USER\s+MAPPING|ROLE|USER|GROUP|DATABASE|TABLESPACE|CONVERSION|LANGUAGE|ACCESS\s+METHOD)\b",
            r"|DROP\s+(?:FUNCTION|PROCEDURE|TRIGGER|EVENT|RULE|AGGREGATE|TYPE|OWNED)\b",
            r"|ALTER\s+(?:FUNCTION|PROCEDURE|TRIGGER|VIEW|MATERIALIZED\s+VIEW|DEFAULT\s+PRIVILEGES|TYPE|LARGE\s+OBJECT|ROUTINE|SYSTEM)\b",
            r"|COMMENT\s+ON\b|SECURITY\s+LABEL\b|GRANT\b|REVOKE\b|SET\b|RESET\b|BEGIN\b|START\s+TRANSACTION\b|COMMIT\b|END\b|ROLLBACK\b",
            r"|SAVEPOINT\b|RELEASE\b|ANALY[SZ]E\b|VACUUM\b|CLUSTER\b|LOCK\b|PRAGMA\b|NOTIFY\b|LISTEN\b|UNLISTEN\b|DISCARD\b|CHECKPOINT\b",
            r"|REFRESH\s+MATERIALIZED\s+VIEW\b|VALUES\b|SHOW\b|EXPLAIN\b|USE\b|FLUSH\b|OPTIMIZE\b|IMPORT\s+FOREIGN\s+SCHEMA\b)",
        ))
    });
    let shape = s.shape.as_str();
    let did = |out: &mut Vec<Effect>, what: DbWhat, name: &str, column: Option<&str>, to: Option<String>| {
        out.push(Effect::Did(DbChange { what, name: clean(name), column: column.map(clean), to }));
    };
    if let Some(c) = CREATE_TABLE.captures(shape) {
        // a temporary table is the migration's own; one replaced (MariaDB's, DuckDB's) is dropped
        // first, its rows with it
        if c.get(2).is_none() {
            did(out, if c.get(1).is_some() { DbWhat::RecreateTable } else { DbWhat::CreateTable }, &c[3], None, None);
        }
        return true;
    }
    if let Some(c) = DROP_TABLE.captures(shape) {
        // MySQL's temporary tables only
        if c.get(1).is_none() {
            for t in split_top(&c[2], ',') {
                did(out, DbWhat::DropTable, t, None, None);
            }
        }
        return true;
    }
    if let Some(c) = CREATE_VIEW.captures(shape) {
        if c.get(1).is_none() {
            did(out, DbWhat::CreateView, &c[2], None, None);
        }
        return true;
    }
    if let Some(c) = DROP_VIEW.captures(shape) {
        for v in split_top(&c[1], ',') {
            did(out, DbWhat::DropView, v, None, None);
        }
        return true;
    }
    if let Some(c) = RENAME_TABLES.captures(shape) {
        let Some(pairs) = split_top(&c[1], ',').into_iter().map(|p| RENAME_PAIR.captures(p)).collect::<Option<Vec<_>>>() else {
            return false;
        };
        for p in pairs {
            did(out, DbWhat::RenameTable, &p[1], None, Some(clean(&p[2])));
        }
        return true;
    }
    if let Some(c) = CREATE_TYPE.captures(shape) {
        out.push(Effect::MakeType(clean(&c[1])));
        return true;
    }
    if let Some(c) = ADD_VALUE.captures(shape) {
        did(out, DbWhat::AddValue, &c[1], None, s.strings.first().cloned());
        return true;
    }
    if let Some(c) = RENAME_VALUE.captures(shape) {
        let [from, to] = &s.strings[..] else { return false };
        did(out, DbWhat::RenameValue, &c[1], Some(from.as_str()), Some(to.clone()));
        return true;
    }
    if let Some(c) = RENAME_TYPE.captures(shape) {
        out.push(Effect::RenameType(clean(&c[1]), clean(&c[2])));
        return true;
    }
    if let Some(c) = ALTER_TABLE.captures(shape) {
        let table = &c[1];
        let actions = split_top(&c[2], ',');
        let mut read = !actions.is_empty();
        for a in actions {
            read &= action(table, a, out);
        }
        return read;
    }
    // rows: the database's own (`pg_index`) are none of the code's
    let rows = |out: &mut Vec<Effect>, what: DbWhat, table: &str| {
        if !catalog(table) {
            did(out, what, table, None, None);
        }
    };
    if let Some(c) = DELETE.captures(shape) {
        rows(out, DbWhat::DeleteRows, &c[1]);
        return true;
    }
    if let Some(c) = TRUNCATE.captures(shape) {
        for t in split_top(&c[1], ',') {
            rows(out, DbWhat::DeleteRows, t);
        }
        return true;
    }
    if let Some(c) = UPDATE.captures(shape).or_else(|| MERGE.captures(shape)) {
        rows(out, DbWhat::UpdateRows, &c[1]);
        return true;
    }
    if let Some(c) = INSERT.captures(shape) {
        rows(out, DbWhat::InsertRows, &c[1]);
        return true;
    }
    if let Some((bodies, main)) = with_queries(shape) {
        // a WITH after a WITH is no statement: not read (nor read deeper at each)
        if main.split_whitespace().next().is_some_and(|w| w.eq_ignore_ascii_case("WITH")) {
            return false;
        }
        // a query's own (`WITH gone AS (DELETE FROM … RETURNING id) INSERT INTO …`) are run too
        let mut read = true;
        for part in bodies.into_iter().chain([main]) {
            read &= said(&Statement { shape: part.to_string(), strings: Vec::new() }, out);
        }
        return read;
    }
    static SELECT: LazyLock<Regex> = LazyLock::new(|| re(r"^SELECT\b"));
    static INTO: LazyLock<Regex> = LazyLock::new(|| re(r"\bINTO\b"));
    static CALL: LazyLock<Regex> = LazyLock::new(|| re(r"({NAME})\s*\("));
    // a query in a migration is there for what it calls, which may change anything (a function
    // of the migrations' own filling a table); one that makes a table of its rows (`INTO`), a table
    if SELECT.is_match(shape) {
        return !INTO.is_match(shape) && CALL.captures_iter(shape).all(|c| reads_only(&c[1]));
    }
    // what goes with a type, a schema or an extension dropped (`CASCADE`) may be tables and columns
    // (a function's, triggers); a database dropped, or a role's all, all of them
    static TAKES_ALONG: LazyLock<Regex> = LazyLock::new(|| {
        re(r"^DROP\s+(?:DATABASE\b|OWNED\b|(?:TYPE|DOMAIN|SCHEMA|EXTENSION|SERVER|FOREIGN\s+DATA\s+WRAPPER|COLLATION)\b.*\bCASCADE$)")
    });
    // a view renamed or moved, an object moved to another schema (SQL Server's `TRANSFER`), a schema
    // renamed with its tables: what reads them by their names no longer finds them, and assay keeps
    // no view's columns nor a schema's tables to tell it with
    static MOVES: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r"^ALTER\s+(?:(?:MATERIALIZED\s+)?VIEW\s+(?:IF\s+EXISTS\s+)?{NAME}\s+(?:RENAME|SET\s+SCHEMA)\b|SCHEMA\s+{NAME}\s+(?:TRANSFER|RENAME)\b)",
        )
    });
    QUIET.is_match(shape) && !TAKES_ALONG.is_match(shape) && !MOVES.is_match(shape)
}

/// Whether a table is one of the database's own: Postgres' catalog, MySQL's, SQLite's.
fn catalog(table: &str) -> bool {
    let t = clean(table).to_ascii_lowercase();
    ["pg_", "information_schema.", "mysql.", "performance_schema.", "sys.", "sqlite_"].iter().any(|p| t.starts_with(p))
}

/// Whether a query's call changes nothing the code reads: SQL's own words before a parenthesis,
/// what only reads, a session's setting, a sequence, a lock.
fn reads_only(name: &str) -> bool {
    let name = name.to_ascii_lowercase().replace([' ', '"', '`'], "");
    let (schema, last) = name.rsplit_once('.').unwrap_or(("", &name));
    schema == "pg_catalog"
        || last.starts_with("pg_advisory")
        || last.starts_with("pg_try_advisory")
        || matches!(
            last,
            "select"
                | "from"
                | "where"
                | "and"
                | "or"
                | "not"
                | "in"
                | "exists"
                | "any"
                | "all"
                | "as"
                | "join"
                | "on"
                | "using"
                | "over"
                | "filter"
                | "values"
                | "row"
                | "cast"
                | "when"
                | "then"
                | "else"
                | "count"
                | "sum"
                | "min"
                | "max"
                | "avg"
                | "coalesce"
                | "now"
                | "set_config"
                | "setval"
                | "nextval"
                | "currval"
        )
}

/// Reads one of an `ALTER TABLE`'s actions on `table`: whether it was read.
fn action(table: &str, a: &str, out: &mut Vec<Effect>) -> bool {
    static QUIET: LazyLock<Regex> = LazyLock::new(|| {
        re(concat!(
            r"^(?:(?:ADD|DROP|VALIDATE|RENAME|ALTER)\s+CONSTRAINT\b|ADD\s+(?:PRIMARY|UNIQUE|FOREIGN|CHECK|INDEX|KEY|EXCLUDE|FULLTEXT|SPATIAL|PERIOD)\b",
            r"|DROP\s+(?:INDEX|KEY|PRIMARY|FOREIGN|CHECK|PERIOD)\b|RENAME\s+(?:INDEX|KEY)\b",
            r"|ALTER\s+(?:COLUMN\s+)?{NAME}\s+(?:SET|DROP)\s+(?:DEFAULT|STATISTICS|STORAGE|COMPRESSION|IDENTITY|EXPRESSION|VISIBLE|INVISIBLE)\b",
            r"|ALTER\s+(?:COLUMN\s+)?{NAME}\s+DROP\s+NOT\s+NULL\b|ALTER\s+(?:COLUMN\s+)?{NAME}\s+(?:ADD\s+GENERATED|RESTART|SET\s+GENERATED|SET\s+\()",
            r"|OWNER\s+TO\b|(?:ENABLE|DISABLE|FORCE|NO\s+FORCE)\s|SET\s|RESET\s|REPLICA\s+IDENTITY\b|(?:ATTACH|DETACH)\s+PARTITION\b|(?:NO\s+)?INHERIT\s",
            r"|CLUSTER\s|ENGINE\b|(?:DEFAULT\s+)?(?:CHARACTER\s+SET|CHARSET|COLLATE)\b|CONVERT\s+TO\b|AUTO_INCREMENT\b|ROW_FORMAT\b|COMMENT\b|ALGORITHM\b|LOCK\b|OF\s|NOT\s+OF\b)",
        ))
    });
    static RENAME_TABLE: LazyLock<Regex> = LazyLock::new(|| re(r"^RENAME\s+(?:TO|AS)\s+({NAME})$"));
    static RENAME_COLUMN: LazyLock<Regex> = LazyLock::new(|| re(r"^RENAME\s+(?:COLUMN\s+)?({NAME})\s+TO\s+({NAME})$"));
    static ADD_LIST: LazyLock<Regex> = LazyLock::new(|| re(r"^ADD\s+(?:COLUMN\s+)?(?:IF\s+NOT\s+EXISTS\s+)?\((.*)\)$"));
    static ADD: LazyLock<Regex> = LazyLock::new(|| re(r"^ADD\s+(?:COLUMN\s+)?(?:IF\s+NOT\s+EXISTS\s+)?({NAME})"));
    static DROP: LazyLock<Regex> = LazyLock::new(|| re(r"^DROP\s+(?:COLUMN\s+)?(?:IF\s+EXISTS\s+)?({NAME})(?:\s+(?:CASCADE|RESTRICT))?$"));
    static TYPE: LazyLock<Regex> =
        LazyLock::new(|| re(r"^ALTER\s+(?:COLUMN\s+)?({NAME})\s+(?:SET\s+DATA\s+)?TYPE\s+(.+?)(?:\s+(?:USING|COLLATE)\b.*)?$"));
    static REQUIRED: LazyLock<Regex> = LazyLock::new(|| re(r"^ALTER\s+(?:COLUMN\s+)?({NAME})\s+SET\s+NOT\s+NULL$"));
    static MODIFY: LazyLock<Regex> = LazyLock::new(|| re(r"^MODIFY\s+(?:COLUMN\s+)?({NAME})\s"));
    static CHANGE: LazyLock<Regex> = LazyLock::new(|| re(r"^CHANGE\s+(?:COLUMN\s+)?({NAME})\s+({NAME})\s"));
    let did = |out: &mut Vec<Effect>, what: DbWhat, column: Option<&str>, to: Option<String>| {
        out.push(Effect::Did(DbChange { what, name: clean(table), column: column.map(clean), to }));
    };
    // moved to another schema: what names it as before no longer finds it
    static SET_SCHEMA: LazyLock<Regex> = LazyLock::new(|| re(r"^SET\s+SCHEMA\s+({NAME})$"));
    if let Some(c) = SET_SCHEMA.captures(a) {
        let name = clean(table);
        let last = name.rsplit('.').next().unwrap_or(&name);
        did(out, DbWhat::RenameTable, None, Some(format!("{}.{last}", clean(&c[1]))));
        return true;
    }
    if QUIET.is_match(a) {
        return true;
    }
    if let Some(c) = RENAME_TABLE.captures(a) {
        did(out, DbWhat::RenameTable, None, Some(clean(&c[1])));
    } else if let Some(c) = RENAME_COLUMN.captures(a) {
        did(out, DbWhat::RenameColumn, Some(&c[1]), Some(clean(&c[2])));
    } else if let Some(c) = ADD_LIST.captures(a) {
        for column in split_top(&c[1], ',') {
            let Some(name) = column.split_whitespace().next() else { return false };
            did(out, DbWhat::AddColumn, Some(name), None);
        }
    } else if let Some(c) = ADD.captures(a) {
        did(out, DbWhat::AddColumn, Some(&c[1]), None);
    } else if let Some(c) = DROP.captures(a) {
        did(out, DbWhat::DropColumn, Some(&c[1]), None);
    } else if let Some(c) = TYPE.captures(a) {
        did(out, DbWhat::ChangeColumn, Some(&c[1]), Some(clean(&c[2])));
    } else if let Some(c) = REQUIRED.captures(a) {
        did(out, DbWhat::RequireColumn, Some(&c[1]), None);
    } else if let Some(c) = MODIFY.captures(a) {
        did(out, DbWhat::ChangeColumn, Some(&c[1]), None);
    } else if let Some(c) = CHANGE.captures(a) {
        if clean(&c[1]).eq_ignore_ascii_case(&clean(&c[2])) {
            did(out, DbWhat::ChangeColumn, Some(&c[1]), None);
        } else {
            did(out, DbWhat::RenameColumn, Some(&c[1]), Some(clean(&c[2])));
        }
    } else {
        return false;
    }
    true
}

/// A statement's queries before its own (`WITH a AS (…), b AS (…) UPDATE …`): their bodies, and
/// what follows them.
fn with_queries(shape: &str) -> Option<(Vec<&str>, &str)> {
    static HEAD: LazyLock<Regex> = LazyLock::new(|| re(r"^WITH\s+(?:RECURSIVE\s+)?"));
    static NAMED: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*{NAME}\s*(?:\([^)]*\)\s*)?AS\s+(?:NOT\s+)?(?:MATERIALIZED\s+)?\("));
    let mut rest = &shape[HEAD.find(shape)?.end()..];
    let mut bodies = Vec::new();
    loop {
        let head = NAMED.find(rest)?;
        let open = head.end() - 1;
        let close = closing(rest, open)?;
        bodies.push(rest[open + 1..close].trim());
        rest = rest[close + 1..].trim_start();
        match rest.strip_prefix(',') {
            Some(more) => rest = more,
            None => break,
        }
    }
    // a query's own body that changes rows is read; one that reads them is not
    let changes = |b: &&str| {
        let w = b.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
        matches!(w.as_str(), "INSERT" | "UPDATE" | "DELETE" | "MERGE")
    };
    Some((bodies.into_iter().filter(changes).collect(), rest))
}

/// The parenthesis closing the one at `open`.
fn closing(s: &str, open: usize) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in s[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + i);
                }
            }
            _ => {}
        }
    }
    None
}

/// The parts of `s` between its separators outside parentheses.
fn split_top(s: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            c if c == sep && depth == 0 => {
                out.push(s[start..i].trim());
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(s[start..].trim());
    out.retain(|p| !p.is_empty());
    out
}

/// A name as people read it: without its quotes, nor the schema every table is in unless said
/// (Postgres' `public`, SQL Server's `dbo`); a type's too (`"public"."Role"[]` is `Role[]`).
fn clean(raw: &str) -> String {
    let raw = raw.trim();
    let base = raw.trim_end_matches("[]");
    let arrays = &raw[base.len()..];
    let s: String = base.chars().filter(|c| !matches!(c, '"' | '`' | '[' | ']')).collect();
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ").replace(". ", ".").replace(" .", ".");
    let parts: Vec<&str> = s.split('.').collect();
    let last = parts.len() - 1;
    let named = |(i, p): &(usize, &&str)| *i == last || !["public", "dbo"].iter().any(|schema| p.eq_ignore_ascii_case(schema));
    let mut out = parts.iter().enumerate().filter(named).map(|(_, p)| *p).collect::<Vec<_>>().join(".");
    out.push_str(arrays);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_windows_tools_save() {
        let sql = "CREATE TABLE a (id int);";
        let le: Vec<u8> = [0xff, 0xfe].into_iter().chain(sql.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let be: Vec<u8> = [0xfe, 0xff].into_iter().chain(sql.encode_utf16().flat_map(u16::to_be_bytes)).collect();
        assert_eq!((decode(&le), decode(&be)), (sql.to_string(), sql.to_string()));
        assert_eq!(decode(b"-- pr\xe9noms\nSELECT 1;"), "-- pr\u{fffd}noms\nSELECT 1;");
        // a byte order mark is no statement's
        let r = read(&format!("\u{feff}{sql}"));
        assert_eq!((r.effects.len(), r.unread, r.digest), (1, 0, read(sql).digest));
    }

    fn said_of(sql: &str) -> (Vec<String>, usize) {
        let r = read(sql);
        let words = r
            .effects
            .iter()
            .map(|e| match e {
                Effect::Did(c) => format!(
                    "{:?} {}{}{}",
                    c.what,
                    c.name,
                    c.column.as_deref().map(|c| format!(".{c}")).unwrap_or_default(),
                    c.to.as_deref().map(|t| format!(" -> {t}")).unwrap_or_default()
                ),
                Effect::MakeType(t) => format!("MakeType {t}"),
                Effect::RenameType(a, b) => format!("RenameType {a} -> {b}"),
            })
            .collect();
        (words, r.unread)
    }

    #[test]
    fn tells_what_each_statement_does_to_the_tables() {
        let (said, unread) = said_of(
            r#"
            -- when a token was revoked; DROP TABLE nothing;
            ALTER TABLE personal_access_tokens ADD COLUMN revoked_at timestamptz;
            UPDATE personal_access_tokens SET revoked_at = now() WHERE revoked AND note = 'a; b';
            /* a comment /* nested */ DROP TABLE nope; */
            CREATE TABLE IF NOT EXISTS "public"."install_lines" (id bigint PRIMARY KEY, command text NOT NULL DEFAULT '');
            ALTER TABLE ONLY install_lines DROP COLUMN command, ADD CONSTRAINT x UNIQUE (id), RENAME COLUMN a TO b;
            ALTER TABLE install_hidden RENAME TO install_visibility;
            ALTER TABLE "Booking" ALTER COLUMN "uid" SET DATA TYPE UUID USING "uid"::uuid, ALTER COLUMN "x" SET NOT NULL;
            DROP TABLE IF EXISTS a, b CASCADE;
            TRUNCATE TABLE sessions;
            DELETE FROM commit_activity_state WHERE true;
            INSERT INTO "RolePermission" ("id") VALUES ('1');
            ALTER TYPE "Role" ADD VALUE 'OWNER';
            ALTER TYPE registration_mode_enum RENAME VALUE 'closed' TO 'invite_only';
            CREATE INDEX CONCURRENTLY x ON y (z);
            CREATE OR REPLACE FUNCTION f() RETURNS trigger AS $$ BEGIN DELETE FROM t; RETURN NEW; END $$ LANGUAGE plpgsql;
            COMMENT ON COLUMN a.b IS 'it''s';
            "#,
        );
        assert_eq!(
            said,
            [
                "AddColumn personal_access_tokens.revoked_at",
                "UpdateRows personal_access_tokens",
                "CreateTable install_lines",
                "DropColumn install_lines.command",
                "RenameColumn install_lines.a -> b",
                "RenameTable install_hidden -> install_visibility",
                "ChangeColumn Booking.uid -> UUID",
                "RequireColumn Booking.x",
                "DropTable a",
                "DropTable b",
                "DeleteRows sessions",
                "DeleteRows commit_activity_state",
                "InsertRows RolePermission",
                "AddValue Role -> OWNER",
                "RenameValue registration_mode_enum.closed -> invite_only",
            ]
        );
        assert_eq!(unread, 0);
    }

    #[test]
    fn counts_what_it_does_not_read() {
        // a DO block runs what it holds, a procedure what it is; an action not known leaves its
        // statement unread, what it knows of it told
        let (said, unread) =
            said_of("DO $$ BEGIN ALTER TABLE x DROP COLUMN y; END $$;\nCALL create_view();\nALTER TABLE t ADD COLUMN c int, FROBNICATE;");
        assert_eq!(said, ["AddColumn t.c"]);
        assert_eq!(unread, 3);
        // a query calling a function of its own; one making a table of its rows
        let (said, unread) = said_of(
            "SELECT link_authors(u.id) FROM users u WHERE u.email IS NOT NULL;\nSELECT * INTO kept FROM users;\n\
             SELECT pg_catalog.set_config('search_path', '', false);\nSELECT setval('users_id_seq', (SELECT max(id) FROM users));\n\
             SELECT 1 WHERE EXISTS (SELECT count(*) FROM users);",
        );
        assert!(said.is_empty());
        assert_eq!(unread, 2);
        // what a type, a schema dropped takes along
        let (said, unread) = said_of(
            "REINDEX TABLE comment;\nREINDEX INDEX i;\nUPDATE pg_index SET indisready = TRUE WHERE indrelid = 1;\nDROP FUNCTION f() CASCADE;",
        );
        assert!(said.is_empty());
        assert_eq!(unread, 0, "a database's own");
        let (said, unread) = said_of("DROP TYPE mood CASCADE;\nDROP SCHEMA IF EXISTS r CASCADE;\nDROP TYPE mood_old;\nDROP DATABASE shop;");
        assert!(said.is_empty());
        assert_eq!(unread, 3);
    }

    #[test]
    fn a_routines_body_is_not_the_migrations() {
        // SQL's own bodies and MySQL's, a delimiter of their own or not: run when called
        let (said, unread) = said_of(
            "CREATE FUNCTION f() RETURNS int LANGUAGE sql BEGIN ATOMIC DELETE FROM a; UPDATE b SET c = 1; END;\n\
             DELIMITER $$\nCREATE PROCEDURE p() BEGIN DELETE FROM c; IF 1 THEN UPDATE d SET e = 1; END IF; END$$\nDELIMITER ;\n\
             CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW BEGIN CASE WHEN 1 THEN SET NEW.a = 1; END CASE; END;\n\
             DROP TABLE gone;",
        );
        assert_eq!(said, ["DropTable gone"]);
        assert_eq!(unread, 0);
    }

    #[test]
    fn reads_the_queries_a_statement_starts_with() {
        let (said, unread) = said_of(
            "WITH gone AS (DELETE FROM old_tokens WHERE x RETURNING id), kept AS (SELECT 1) INSERT INTO tokens_archive SELECT * FROM gone;",
        );
        assert_eq!(said, ["DeleteRows old_tokens", "InsertRows tokens_archive"]);
        assert_eq!(unread, 0);
    }

    #[test]
    fn reads_mysql_and_sqlite_spellings() {
        let (said, unread) = said_of(
            "ALTER TABLE `users` MODIFY COLUMN `name` varchar(255) NOT NULL, CHANGE `mail` `email` varchar(255), ADD INDEX i (a), ADD (`x` int, `y` text);\n\
             RENAME TABLE a TO b, c TO d;\nINSERT OR IGNORE INTO settings VALUES (1);\nPRAGMA foreign_keys=OFF;",
        );
        assert_eq!(
            said,
            [
                "ChangeColumn users.name",
                "RenameColumn users.mail -> email",
                "AddColumn users.x",
                "AddColumn users.y",
                "RenameTable a -> b",
                "RenameTable c -> d",
                "InsertRows settings"
            ]
        );
        assert_eq!(unread, 0);
    }

    #[test]
    fn reads_prismas_enum_swap() {
        let (said, _) = said_of(
            r#"CREATE TYPE "Role_new" AS ENUM ('A');
            ALTER TABLE "Membership" ALTER COLUMN "role" TYPE "public"."Role_new"[] USING ("role"::text::"Role_new"[]);
            ALTER TYPE "Role" RENAME TO "Role_old";
            ALTER TYPE "Role_new" RENAME TO "Role";
            DROP TYPE "Role_old";"#,
        );
        assert_eq!(
            said,
            [
                "MakeType Role_new",
                "ChangeColumn Membership.role -> Role_new[]",
                "RenameType Role -> Role_old",
                "RenameType Role_new -> Role"
            ]
        );
    }

    #[test]
    fn a_table_moved_to_another_schema_is_renamed_and_a_view_renamed_is_not_read() {
        let (said, unread) = said_of("ALTER TABLE public.orders SET SCHEMA archive;\nALTER VIEW totals OWNER TO bob;");
        assert_eq!((said, unread), (vec!["RenameTable orders -> archive.orders".to_string()], 0));
        for moved in [
            "ALTER VIEW totals RENAME TO sums;",
            "ALTER VIEW totals RENAME COLUMN n TO total;",
            "ALTER MATERIALIZED VIEW IF EXISTS totals SET SCHEMA archive;",
            "ALTER SCHEMA archive TRANSFER dbo.Orders;",
            "ALTER SCHEMA archive RENAME TO old;",
        ] {
            assert_eq!(said_of(moved), (Vec::new(), 1), "{moved}");
        }
    }

    #[test]
    fn a_backslash_escapes_a_quote_where_the_strings_close_so() {
        // Postgres', SQLite's: the backslash is the string's, and what follows is read
        let text = "UPDATE files SET path = replace(path, '\\', '/');\nDROP TABLE old;\n";
        assert_eq!(said_of(text), (vec!["UpdateRows files".to_string(), "DropTable old".to_string()], 0));
        // MySQL's escapes the quote
        let text = "INSERT INTO t VALUES ('it\\'s');\nDROP TABLE old;\n";
        assert_eq!(said_of(text), (vec!["InsertRows t".to_string(), "DropTable old".to_string()], 0));
        // and Postgres' `E''` does, among strings that do not
        let text = "INSERT INTO t VALUES (E'it\\'s', 'C:\\');\nDROP TABLE old;\n";
        assert_eq!(said_of(text), (vec!["InsertRows t".to_string(), "DropTable old".to_string()], 0));
        // a string never closed either way is still not read
        assert_eq!(said_of("DROP TABLE a;\nINSERT INTO t VALUES ('C:\\b);\n"), (vec!["DropTable a".to_string()], 1));
    }

    #[test]
    fn sql_servers_batches_end_at_go() {
        let text = concat!(
            "CREATE TABLE dbo.Orders (Id int NOT NULL)\nGO\n",
            "ALTER TABLE dbo.Orders ADD Total money NULL\n  go 2\n",
            "CREATE PROCEDURE dbo.Touch AS\nBEGIN\n  UPDATE dbo.Orders SET Total = 0;\n  DELETE FROM dbo.Orders\nEND\nGO -- done\n",
            "CREATE TABLE dbo.Legs (\n  go int,\n  Leg int)\nGO\n",
            "DROP TABLE dbo.Legacy\n",
        );
        let (said, unread) = said_of(text);
        assert_eq!(said, ["CreateTable Orders", "AddColumn Orders.Total", "CreateTable Legs", "DropTable Legacy"]);
        assert_eq!(unread, 0);
        // a word starting so is no batch's end
        let (said, _) = said_of("CREATE TABLE a (\n  id int,\n  goal int\n)\nGO\nCREATE TABLE b (id int)\n");
        assert_eq!(said, ["CreateTable a", "CreateTable b"]);
    }

    #[test]
    fn reads_only_what_migrates_up() {
        let (said, _) = said_of("-- +goose Up\nCREATE TABLE a (id int);\n-- +goose Down\nDROP TABLE a;\n");
        assert_eq!(said, ["CreateTable a"]);
        let (said, _) = said_of("-- migrate:up\nALTER TABLE a ADD b int;\n\n-- migrate:down\nALTER TABLE a DROP b;\n");
        assert_eq!(said, ["AddColumn a.b"]);
        // sql-migrate's, node-pg-migrate's, tern's
        for text in [
            "-- +migrate Up\nCREATE TABLE a (id int);\n-- +migrate Down\nDROP TABLE a;\n",
            "-- Up Migration\nCREATE TABLE a (id int);\n-- Down Migration\nDROP TABLE a;\n",
            "CREATE TABLE a (id int);\n---- create above / drop below ----\nDROP TABLE a;\n",
        ] {
            assert_eq!(said_of(text).0, ["CreateTable a"], "{text}");
        }
        // a comment that only speaks of it
        let (said, _) = said_of("-- down migration: none, the table stays\nCREATE TABLE a (id int);\n");
        assert_eq!(said, ["CreateTable a"]);
    }

    #[test]
    fn its_digest_holds_what_it_does() {
        let d = |sql: &str| read(sql).digest;
        let base = d("CREATE TABLE a (id int DEFAULT 'x');\n");
        assert_eq!(base, d("-- a comment\ncreate   table a (\n  id INT default 'x'\n);"));
        assert_ne!(base, d("CREATE TABLE a (id int DEFAULT 'y');"));
        assert_ne!(base, d("CREATE TABLE \"A\" (id int DEFAULT 'x');"));
        assert_ne!(d("CREATE FUNCTION f() AS $$ select 1 $$;"), d("CREATE FUNCTION f() AS $$ select 2 $$;"));
        // a checkout's line ends are the commit's
        let body = "CREATE FUNCTION f() RETURNS int AS $$\nBEGIN\n  RETURN 'a\nb';\nEND\n$$ LANGUAGE plpgsql;\n";
        assert_eq!(d(body), d(&body.replace('\n', "\r\n")));
        // what undoes it is not run where it was
        assert_eq!(
            d("CREATE TABLE a (id int);\n-- +goose Down\nDROP TABLE a;"),
            d("CREATE TABLE a (id int);\n-- +goose Down\nDROP TABLE a CASCADE;")
        );
    }

    #[test]
    fn what_a_file_holds_cannot_make_it_slow_nor_stop_it() {
        // a WITH after a WITH, thousands of times: no statement, read once
        let (said, unread) = said_of(&format!("{}SELECT 1;", "WITH a AS () ".repeat(20_000)));
        assert!(said.is_empty());
        assert_eq!(unread, 1);
        // a line of blanks is looked at for a delimiter once
        let (said, unread) = said_of(&format!("{}DROP TABLE t;", " ".repeat(1 << 20)));
        assert_eq!((said, unread), (vec!["DropTable t".to_string()], 0));
        // a string never closed runs to the end, past a character of two bytes: that statement
        // is not read
        let (said, unread) = said_of("DROP TABLE a;\nUPDATE t SET p = 'C:\\x;\n-- normalisé");
        assert_eq!((said, unread), (vec!["DropTable a".to_string()], 1));
        let (said, unread) = said_of("DROP TABLE a;\nCREATE TABLE \"b (id int);");
        assert_eq!((said, unread), (vec!["DropTable a".to_string()], 1));
        let (said, unread) = said_of("DROP TABLE a;\nCREATE FUNCTION f() AS $$ select 1;");
        assert_eq!((said, unread), (vec!["DropTable a".to_string()], 1));
    }

    #[test]
    fn a_delimiter_is_set_between_statements_only() {
        let (said, unread) = said_of(
            "CREATE TABLE csv_formats (\n  id bigserial PRIMARY KEY,\n  delimiter varchar(1) NOT NULL DEFAULT ',',\n  quote char(1)\n);\n\
             ALTER TABLE users DROP COLUMN legacy;",
        );
        assert_eq!(said, ["CreateTable csv_formats", "DropColumn users.legacy"]);
        assert_eq!(unread, 0);
    }

    #[test]
    fn a_table_replaced_is_made_again_and_a_temporary_one_is_the_migrations() {
        let (said, _) = said_of("CREATE OR REPLACE TABLE users (id int primary key, name text);");
        assert_eq!(said, ["RecreateTable users"]);
        let (said, unread) = said_of(
            "CREATE TEMP TABLE stale_ids AS SELECT id FROM sessions WHERE expires_at < now();\n\
             DELETE FROM sessions WHERE id IN (SELECT id FROM stale_ids);\nUPDATE stale_ids SET id = 0;\nDROP TABLE stale_ids;\n\
             DROP TEMPORARY TABLE IF EXISTS tmp_import;",
        );
        assert_eq!(said, ["DeleteRows sessions"]);
        assert_eq!(unread, 0);
    }

    #[test]
    fn names_as_people_read_them() {
        assert_eq!(clean(r#""public"."Booking""#), "Booking");
        assert_eq!(clean("public . users"), "users");
        assert_eq!(clean("auth.users"), "auth.users");
        assert_eq!(clean("`db`.`t`"), "db.t");
        assert_eq!(clean(r#""public"."Role_new"[]"#), "Role_new[]");
        assert_eq!(clean("republic.x"), "republic.x");
        assert_eq!(clean("shop.dbo.Orders"), "shop.Orders");
        // in one pass, however long
        assert_eq!(clean(&format!("{}t", "public.".repeat(200_000))), "t");
    }
}
