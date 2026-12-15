//! What a change does to a database, read in its SQL migrations: the migrations it adds, what
//! they do net (what it creates and then changes counts as created so), and those already there
//! that it changes or removes, which a database that ran them does not run again. Nothing is
//! declared: a migrations folder is one of the map's blocks, and a migration a SQL file in it
//! whose name starts with its version. The tables are not rebuilt from every migration: only
//! what a change's own do is told, so an old one read wrong changes nothing.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::detect::{migration_name, sql_migration};
use crate::history::{ContractHow, MAX_LISTED, is_zero};
use crate::model::holds;
use crate::sql;
use crate::{Block, Kind};

/// What a change did to a database, by its migrations in a folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MigrationsChange {
    /// The migrations' folder.
    pub path: String,
    /// Changed; or added, the folder new.
    pub how: ContractHow,
    /// The block that runs them: the package their folder is in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub readers: Vec<String>,
    /// What the migrations it adds do, net, in their order: what they create and then change
    /// counts as created so, a column added then dropped as nothing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub done: Vec<DbChange>,
    /// How many more than listed.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more: usize,
    /// How many of their statements assay does not read (a `DO` block, a procedure's call): what
    /// those do is not told.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub unread: usize,
    /// The migrations it adds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    /// Those already there that it changes, beyond spaces, comments and capitals: a database that
    /// ran one does not run it again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edited: Vec<String>,
    /// Those already there that it removes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more_edited: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more_removed: usize,
}

/// One thing migrations do to a database.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DbChange {
    pub what: DbWhat,
    /// The table or the view; the type a value is added to.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    /// A table's or a column's new name, a column's new type, the value added to a type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DbWhat {
    CreateTable,
    DropTable,
    /// Dropped, then created again under its name.
    RecreateTable,
    RenameTable,
    CreateView,
    DropView,
    /// Dropped, then created again under its name.
    ChangeView,
    AddColumn,
    DropColumn,
    RenameColumn,
    /// Its type (`to`), or how it is defined (MySQL's `MODIFY`, a column dropped and added again).
    ChangeColumn,
    /// Made `NOT NULL`.
    RequireColumn,
    AddValue,
    /// A type's value (`column`) renamed.
    RenameValue,
    DeleteRows,
    UpdateRows,
    InsertRows,
}

impl DbChange {
    /// In words: "drops the column users.email".
    pub fn text(&self) -> String {
        let of = || format!("{}.{}", self.name, self.column.as_deref().unwrap_or(""));
        let to = self.to.as_deref().unwrap_or("");
        match self.what {
            DbWhat::CreateTable => format!("creates the table {}", self.name),
            DbWhat::DropTable => format!("drops the table {}", self.name),
            DbWhat::RecreateTable => format!("recreates the table {}", self.name),
            DbWhat::RenameTable => format!("renames the table {} to {to}", self.name),
            DbWhat::CreateView => format!("creates the view {}", self.name),
            DbWhat::DropView => format!("drops the view {}", self.name),
            DbWhat::ChangeView => format!("changes the view {}", self.name),
            DbWhat::AddColumn => format!("adds the column {}", of()),
            DbWhat::DropColumn => format!("drops the column {}", of()),
            DbWhat::RenameColumn => format!("renames the column {} to {to}", of()),
            DbWhat::ChangeColumn if self.to.is_some() => format!("changes the type of {} to {to}", of()),
            DbWhat::ChangeColumn => format!("changes the column {}", of()),
            DbWhat::RequireColumn => format!("makes {} required", of()),
            DbWhat::AddValue => format!("adds the value {to} to the type {}", self.name),
            DbWhat::RenameValue => format!("renames the value {} of the type {} to {to}", self.column.as_deref().unwrap_or(""), self.name),
            DbWhat::DeleteRows => format!("deletes rows of {}", self.name),
            DbWhat::UpdateRows => format!("updates rows of {}", self.name),
            DbWhat::InsertRows => format!("inserts rows into {}", self.name),
        }
    }

    /// Whether code reading the database as it was may break: what goes, is renamed or changes.
    pub fn takes_away(&self) -> bool {
        matches!(
            self.what,
            DbWhat::DropTable
                | DbWhat::RecreateTable
                | DbWhat::RenameTable
                | DbWhat::DropView
                | DbWhat::ChangeView
                | DbWhat::DropColumn
                | DbWhat::RenameColumn
                | DbWhat::ChangeColumn
                | DbWhat::RequireColumn
                | DbWhat::RenameValue
                | DbWhat::DeleteRows
        )
    }
}

/// What a statement does, as [`fold`] takes it: a change, or what only tells another (a type
/// made or renamed, which the columns of that type follow).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Effect {
    Did(DbChange),
    MakeType(String),
    RenameType(String, String),
}

/// A migrations folder as a map holds it, to compare with another commit's: each SQL migration's
/// reading.
#[derive(Debug, Clone, Default)]
pub(crate) struct Folder {
    path: String,
    readers: Vec<String>,
    files: BTreeMap<Arc<str>, Arc<sql::Reading>>,
}

/// What each migration's text was read as: the history maps one commit after the other, and
/// migrations do not change. A cache kept from one snapshot to the next is told each path whose
/// text changed ([`Cache::forget`]); its readings are trusted otherwise, their length checked.
#[derive(Default)]
pub(crate) struct Cache(HashMap<Arc<str>, (usize, Arc<sql::Reading>)>);

impl Cache {
    /// The text of `path` changed, or it is gone.
    pub(crate) fn forget(&mut self, path: &str) {
        self.0.remove(path);
    }
}

/// The migrations folders of a map's blocks, each SQL migration in them read: those `listed` whose
/// text is at hand (a forge's own map has none, and compares none).
pub(crate) fn find(listed: &[String], texts: &HashMap<String, String>, blocks: &[Block], cache: &mut Cache) -> Vec<Folder> {
    let mut out: Vec<Folder> = blocks
        .iter()
        .filter(|b| b.kind == Kind::Migrations)
        .filter_map(|b| {
            b.roots.first().map(|r| Folder { path: r.clone(), readers: b.parent.iter().cloned().collect(), files: BTreeMap::new() })
        })
        .collect();
    if out.is_empty() {
        return out;
    }
    for f in listed.iter().filter(|f| sql_migration(f)) {
        // the deepest folder holding it
        let Some(folder) = out.iter_mut().filter(|m| holds(&m.path, f)).max_by_key(|m| m.path.len()) else { continue };
        let (path, reading) = match (texts.get(f), cache.0.get_key_value(f.as_str())) {
            (Some(text), Some((path, (len, r)))) if *len == text.len() => (path.clone(), r.clone()),
            (Some(text), _) => {
                let (path, r): (Arc<str>, _) = (f.as_str().into(), Arc::new(sql::read(text)));
                cache.0.insert(path.clone(), (text.len(), r.clone()));
                (path, r)
            }
            // a link: not read, and said so
            (None, _) => (f.as_str().into(), Arc::new(sql::unreadable(f))),
        };
        folder.files.insert(path, reading);
    }
    out
}

/// What changed to the databases from the migrations `before` to `after`: in each folder, what the
/// migrations it adds do, and those already there it changes or removes. A migration moved with
/// its name and text (its folder moved) is the same; one renamed in its folder with its version
/// kept is the one already there, changed (sqlx and goose know it by its version, Flyway by its
/// description too), not one removed and one doing it all again; a folder gone says nothing more
/// than its block does.
pub(crate) fn changes(before: &[Folder], after: &[Folder]) -> Vec<MigrationsChange> {
    // the same migrations read the same (most commits): nothing more to compare
    let same = |b: &Folder, a: &Folder| {
        b.path == a.path
            && b.files.len() == a.files.len()
            && b.files.iter().zip(&a.files).all(|((p, r), (q, s))| p == q && Arc::ptr_eq(r, s))
    };
    if before.len() == after.len() && before.iter().zip(after).all(|(b, a)| same(b, a)) {
        return Vec::new();
    }
    let (had, has) = (named(before), named(after));
    let mut out = Vec::new();
    for a in after {
        let was = before.iter().find(|b| b.path == a.path);
        let renamed = was.map_or_else(HashMap::new, |b| renamed(b, a));
        let old = |p: &str| was?.files.get_key_value(renamed.get(p).copied().unwrap_or(p));
        let mut added: Vec<(&str, &Arc<sql::Reading>)> = a
            .files
            .iter()
            .filter(|(p, r)| old(p).is_none() && !had.contains(&(migration_name(p), r.digest)))
            .map(|(p, r)| (&**p, r))
            .collect();
        added.sort_by(|x, y| in_order(x.0, y.0));
        let edited = a
            .files
            .iter()
            .filter(|(p, r)| old(p).is_some_and(|(q, o)| o.digest != r.digest || migration_name(q) != migration_name(p)))
            .map(|(p, _)| p.to_string())
            .collect();
        let removed = match was {
            Some(b) => b
                .files
                .iter()
                .filter(|&(p, r)| {
                    !a.files.contains_key(p) && !renamed.values().any(|q| *q == &**p) && !has.contains(&(migration_name(p), r.digest))
                })
                .map(|(p, _)| p.to_string())
                .collect(),
            None => Vec::new(),
        };
        let change = MigrationsChange {
            path: a.path.clone(),
            how: if was.is_some() { ContractHow::Changed } else { ContractHow::Added },
            readers: a.readers.clone(),
            done: fold(added.iter().flat_map(|(_, r)| r.effects.iter().cloned())),
            more: 0,
            unread: added.iter().map(|(_, r)| r.unread).sum(),
            added: added.iter().map(|(p, _)| p.to_string()).collect(),
            edited,
            removed,
            more_edited: 0,
            more_removed: 0,
        };
        if change.says_something() {
            out.push(change);
        }
    }
    out
}

/// The migrations of `after` named otherwise in `before`, the same folder, with their version
/// kept, each with its name there: those of a version no other migration of either has (a folder
/// per database holds one of each version in each).
fn renamed<'a>(before: &'a Folder, after: &'a Folder) -> HashMap<&'a str, &'a str> {
    let once = |f: &'a Folder| {
        let mut by: HashMap<&'a str, Option<&'a str>> = HashMap::new();
        for (p, r) in &f.files {
            if let Some(v) = version_of(p, r) {
                by.entry(v).and_modify(|e| *e = None).or_insert(Some(&**p));
            }
        }
        by
    };
    let had = once(before);
    once(after)
        .into_iter()
        .filter_map(|(v, p)| {
            let (p, q) = (p?, (*had.get(v)?)?);
            (!before.files.contains_key(p) && !after.files.contains_key(q)).then_some((p, q))
        })
        .collect()
}

/// The version a migration's tool knows it by, its file name's first part: `0002` of
/// `0002_users.sql`, Flyway's `2_1` of `V2_1__users.sql`. None for one named by its folder
/// (Prisma knows it by that folder's whole name) and for one its tool knows by its whole name.
fn version_of<'p>(path: &'p str, r: &sql::Reading) -> Option<&'p str> {
    let name = migration_name(path);
    if name.contains('/') || r.by_name {
        return None;
    }
    let v = match name.strip_prefix(['V', 'v']).filter(|rest| rest.starts_with(|c: char| c.is_ascii_digit())) {
        Some(rest) => rest.split_once("__")?.0,
        None => name[..name.find(|c: char| !(c.is_ascii_digit() || c == '-')).unwrap_or(name.len())].trim_end_matches('-'),
    };
    (!v.is_empty()).then_some(v)
}

/// Each migration of `folders` by the name that carries its version and what it does: one moved
/// is the same.
fn named(folders: &[Folder]) -> HashSet<(&str, u64)> {
    folders.iter().flat_map(|f| f.files.iter().map(|(p, r)| (migration_name(p), r.digest))).collect()
}

/// Migrations in the order they run: by their path, a name's version compared as numbers
/// (`V2__` before `V10__`, Flyway's `V1__` before `V1_1__`), what follows it as text (Diesel's
/// dates).
fn in_order(a: &str, b: &str) -> Ordering {
    fn key(seg: &str) -> (Vec<u64>, &str) {
        let s = seg.strip_prefix(['V', 'v']).filter(|r| r.starts_with(|c: char| c.is_ascii_digit())).unwrap_or(seg);
        let end = s.find(|c: char| !(c.is_ascii_digit() || c == '_' || c == '.')).unwrap_or(s.len());
        let version = s[..end].split(['_', '.']).filter(|p| !p.is_empty()).map(|p| p.parse().unwrap_or(u64::MAX)).collect();
        (version, &s[end..])
    }
    let (sa, sb): (Vec<&str>, Vec<&str>) = (a.split('/').collect(), b.split('/').collect());
    sa.iter()
        .zip(&sb)
        .map(|(x, y)| key(x).cmp(&key(y)))
        .find(|o| o.is_ne())
        .unwrap_or_else(|| sa.len().cmp(&sb.len()))
        .then_with(|| a.cmp(b))
}

/// What `effects`, in their order, do net to the database they start from: what they create and
/// then change is told as created so (a table created and renamed under its last name, a column
/// added and dropped not at all); what goes from what was there takes along what they did to it
/// first; a table or a view dropped and created again is told as such; the same said once. Its own
/// changes fold the same: those of a merge request's commits, one after the other.
pub(crate) fn fold(effects: impl IntoIterator<Item = Effect>) -> Vec<DbChange> {
    let mut lines: Vec<Option<DbChange>> = Vec::new();
    // what they make, by its name in lower case: the line telling it
    let mut tables: HashMap<String, usize> = HashMap::new();
    let mut views: HashMap<String, usize> = HashMap::new();
    let mut types: HashSet<String> = HashSet::new();
    let key = |s: &str| s.to_lowercase();
    let same = |a: &Option<String>, b: &str| a.as_deref().is_some_and(|a| key(a) == key(b));
    // the line of a change still told, by its kind, table and column
    let find = |lines: &[Option<DbChange>], what: DbWhat, name: &str, column: Option<&str>| {
        lines.iter().position(|l| {
            l.as_ref().is_some_and(|l| l.what == what && key(&l.name) == key(name) && column.is_none_or(|c| same(&l.column, c)))
        })
    };
    // its line: the one saying the same already, else a new one
    let push = |lines: &mut Vec<Option<DbChange>>, c: DbChange| {
        let had = lines.iter().position(|l| {
            l.as_ref().is_some_and(|l| {
                l.what == c.what
                    && key(&l.name) == key(&c.name)
                    && l.column.as_deref().map(key) == c.column.as_deref().map(key)
                    && l.to == c.to
            })
        });
        had.unwrap_or_else(|| {
            lines.push(Some(c));
            lines.len() - 1
        })
    };
    for e in effects {
        let c = match e {
            Effect::MakeType(t) => {
                types.insert(key(&t));
                continue;
            }
            Effect::RenameType(from, to) => {
                // the columns of that type are of the new name's
                for l in lines.iter_mut().flatten().filter(|l| l.what == DbWhat::ChangeColumn) {
                    if let Some(ty) = &l.to {
                        let base = ty.trim_end_matches("[]");
                        if key(base) == key(&from) {
                            l.to = Some(format!("{to}{}", &ty[base.len()..]));
                        }
                    }
                }
                if types.remove(&key(&from)) {
                    types.insert(key(&to));
                }
                continue;
            }
            Effect::Did(c) => c,
        };
        let k = key(&c.name);
        let column = c.column.clone();
        let col = column.as_deref();
        let made = tables.contains_key(&k);
        match c.what {
            DbWhat::CreateTable | DbWhat::RecreateTable => {
                if made {
                    continue;
                }
                let i = match find(&lines, DbWhat::DropTable, &c.name, None) {
                    Some(i) => {
                        lines[i] = Some(DbChange { what: DbWhat::RecreateTable, ..c });
                        i
                    }
                    None => push(&mut lines, c),
                };
                tables.insert(k, i);
            }
            DbWhat::DropTable => {
                if let Some(i) = tables.remove(&k) {
                    // made here: gone with it; made again here: dropped
                    let again = lines[i].as_ref().is_some_and(|l| l.what == DbWhat::RecreateTable);
                    lines[i] = again.then_some(DbChange { what: DbWhat::DropTable, ..c });
                    continue;
                }
                // what was done to it first goes with it; a table renamed to its name is the one dropped
                for l in lines.iter_mut() {
                    if l.as_ref().is_some_and(|l| l.what != DbWhat::RenameTable && key(&l.name) == k) {
                        *l = None;
                    }
                }
                match lines.iter().position(|l| l.as_ref().is_some_and(|l| l.what == DbWhat::RenameTable && same(&l.to, &k))) {
                    Some(i) => {
                        let first = lines[i].take().map(|l| l.name).unwrap_or_default();
                        push(&mut lines, DbChange { name: first, ..c });
                    }
                    None => {
                        push(&mut lines, c);
                    }
                }
            }
            DbWhat::RenameTable => {
                let Some(to) = c.to.clone() else { continue };
                if let Some(i) = tables.remove(&k) {
                    // made under another name to take a dropped one's place (Prisma's SQLite
                    // tables): made again
                    let replaces = find(&lines, DbWhat::DropTable, &to, None);
                    if let Some(l) = lines[i].as_mut() {
                        l.name = to.clone();
                        if let Some(d) = replaces {
                            l.what = DbWhat::RecreateTable;
                            lines[d] = None;
                        }
                    }
                    tables.insert(key(&to), i);
                } else if let Some(i) =
                    lines.iter().position(|l| l.as_ref().is_some_and(|l| l.what == DbWhat::RenameTable && same(&l.to, &k)))
                {
                    // renamed again: from its first name; back to it, not at all
                    let back = lines[i].as_ref().is_some_and(|l| key(&l.name) == key(&to));
                    if back {
                        lines[i] = None;
                    } else if let Some(l) = lines[i].as_mut() {
                        l.to = Some(to);
                    }
                } else {
                    push(&mut lines, c);
                }
            }
            DbWhat::CreateView | DbWhat::ChangeView => {
                if views.contains_key(&k) {
                    continue;
                }
                let i = match find(&lines, DbWhat::DropView, &c.name, None) {
                    Some(i) => {
                        lines[i] = Some(DbChange { what: DbWhat::ChangeView, ..c });
                        i
                    }
                    None => push(&mut lines, c),
                };
                views.insert(k, i);
            }
            DbWhat::DropView => match views.remove(&k) {
                Some(i) => {
                    let again = lines[i].as_ref().is_some_and(|l| l.what == DbWhat::ChangeView);
                    lines[i] = again.then_some(DbChange { what: DbWhat::DropView, ..c });
                }
                None => {
                    push(&mut lines, c);
                }
            },
            DbWhat::AddColumn => {
                if made || find(&lines, DbWhat::AddColumn, &c.name, col).is_some() {
                    continue;
                }
                match find(&lines, DbWhat::DropColumn, &c.name, col) {
                    // dropped, then added again
                    Some(i) => lines[i] = Some(DbChange { what: DbWhat::ChangeColumn, to: None, ..c }),
                    None => {
                        push(&mut lines, c);
                    }
                }
            }
            DbWhat::DropColumn => {
                if made {
                    continue;
                }
                let Some(col) = col else { continue };
                // what was done to it first goes with it
                for what in [DbWhat::ChangeColumn, DbWhat::RequireColumn] {
                    while let Some(i) = find(&lines, what, &c.name, Some(col)) {
                        lines[i] = None;
                    }
                }
                if let Some(i) = find(&lines, DbWhat::AddColumn, &c.name, Some(col)) {
                    lines[i] = None;
                } else if let Some(i) = lines
                    .iter()
                    .position(|l| l.as_ref().is_some_and(|l| l.what == DbWhat::RenameColumn && key(&l.name) == k && same(&l.to, col)))
                {
                    let first = lines[i].take().and_then(|l| l.column);
                    push(&mut lines, DbChange { column: first, ..c });
                } else {
                    push(&mut lines, c);
                }
            }
            DbWhat::RenameColumn => {
                if made {
                    continue;
                }
                let (Some(col), Some(to)) = (col, c.to.clone()) else { continue };
                for l in lines.iter_mut().flatten() {
                    if matches!(l.what, DbWhat::ChangeColumn | DbWhat::RequireColumn) && key(&l.name) == k && same(&l.column, col) {
                        l.column = Some(to.clone());
                    }
                }
                if let Some(i) = find(&lines, DbWhat::AddColumn, &c.name, Some(col)) {
                    if let Some(l) = lines[i].as_mut() {
                        l.column = Some(to);
                    }
                } else if let Some(i) = lines
                    .iter()
                    .position(|l| l.as_ref().is_some_and(|l| l.what == DbWhat::RenameColumn && key(&l.name) == k && same(&l.to, col)))
                {
                    let back = lines[i].as_ref().is_some_and(|l| same(&l.column, &to));
                    if back {
                        lines[i] = None;
                    } else if let Some(l) = lines[i].as_mut() {
                        l.to = Some(to);
                    }
                } else {
                    push(&mut lines, c);
                }
            }
            DbWhat::ChangeColumn | DbWhat::RequireColumn => {
                if made || find(&lines, DbWhat::AddColumn, &c.name, col).is_some() {
                    continue;
                }
                match find(&lines, c.what, &c.name, col) {
                    // its last type
                    Some(i) if c.what == DbWhat::ChangeColumn => {
                        if let Some(l) = lines[i].as_mut()
                            && c.to.is_some()
                        {
                            l.to = c.to;
                        }
                    }
                    Some(_) => {}
                    None => {
                        push(&mut lines, c);
                    }
                }
            }
            DbWhat::AddValue => {
                if !types.contains(&k) {
                    push(&mut lines, c);
                }
            }
            DbWhat::RenameValue => {
                if types.contains(&k) {
                    continue;
                }
                // a value added here, renamed: added under its new name
                let added = lines.iter().position(|l| {
                    l.as_ref().is_some_and(|l| l.what == DbWhat::AddValue && key(&l.name) == k && l.to.as_deref() == c.column.as_deref())
                });
                match added {
                    Some(i) => {
                        if let Some(l) = lines[i].as_mut() {
                            l.to = c.to;
                        }
                    }
                    None => {
                        push(&mut lines, c);
                    }
                }
            }
            DbWhat::DeleteRows | DbWhat::UpdateRows | DbWhat::InsertRows => {
                if !made {
                    push(&mut lines, c);
                }
            }
        }
    }
    lines.into_iter().flatten().collect()
}

impl MigrationsChange {
    /// Whether it says anything: what its new migrations do, one of their statements not read,
    /// or a migration already there changed or removed. Migrations of indexes alone say nothing.
    pub fn says_something(&self) -> bool {
        !(self.done.is_empty() && self.more == 0 && self.unread == 0 && self.edited.is_empty() && self.removed.is_empty())
    }

    /// With at most [`MAX_LISTED`] changes and migrations of each list, the rest counted; cut,
    /// what takes something away is kept first.
    pub(crate) fn capped(mut self) -> Self {
        fn cap<T>(list: &mut Vec<T>, more: &mut usize) {
            *more += list.len().saturating_sub(MAX_LISTED);
            list.truncate(MAX_LISTED);
        }
        if self.done.len() > MAX_LISTED {
            self.done.sort_by_key(|c| !c.takes_away());
        }
        cap(&mut self.done, &mut self.more);
        cap(&mut self.edited, &mut self.more_edited);
        cap(&mut self.removed, &mut self.more_removed);
        self.added.truncate(MAX_LISTED);
        self
    }

    /// The change in a line: what goes or changes first, then what comes; the statements not
    /// read; who runs them; the migrations already there it changes or removes.
    pub fn summary(&self) -> String {
        const NAMED: usize = 5;
        let (away, rest): (Vec<&DbChange>, Vec<&DbChange>) = self.done.iter().partition(|c| c.takes_away());
        let mut parts: Vec<String> = away.into_iter().chain(rest).take(NAMED).map(DbChange::text).collect();
        let more = self.done.len().saturating_sub(NAMED) + self.more;
        if more > 0 {
            parts.push(format!("{more} more"));
        }
        if self.unread > 0 {
            parts.push(format!("{} not read", plural(self.unread, "statement")));
        }
        let mut out = format!("the migrations {}", self.path);
        if !parts.is_empty() {
            out.push_str(&format!(": {}", parts.join("; ")));
        }
        if !self.readers.is_empty() {
            out.push_str(&format!(" (run by {})", self.readers.join(", ")));
        }
        for (verb, list, more) in [("changes", &self.edited, self.more_edited), ("removes", &self.removed, self.more_removed)] {
            if !list.is_empty() {
                let n = list.len() + more;
                out.push_str(&format!("; {verb} {} already there: {}", plural(n, "migration"), list.join(", ")));
                if more > 0 {
                    out.push_str(&format!(" and {more} more"));
                }
            }
        }
        out
    }
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 { format!("1 {word}") } else { format!("{n} {word}s") }
}

/// What migration changes made together, the oldest first: those of a merge request's commits.
/// One per folder, what its migrations do folded as one: a table one creates and the next renames
/// is created under its last name. A migration one adds and the next changes or removes was not
/// there before them.
pub fn net_migrations(changes: impl IntoIterator<Item = MigrationsChange>) -> Vec<MigrationsChange> {
    let mut out: Vec<MigrationsChange> = Vec::new();
    for c in changes {
        let Some(o) = out.iter_mut().find(|o| o.path == c.path) else {
            out.push(c);
            continue;
        };
        let theirs: HashSet<&String> = o.added.iter().collect();
        let not_new = |list: Vec<String>| -> Vec<String> { list.into_iter().filter(|p| !theirs.contains(p)).collect() };
        let edited = not_new(c.edited);
        let removed = not_new(c.removed.clone());
        let gone: HashSet<String> = c.removed.into_iter().collect();
        o.done = fold(std::mem::take(&mut o.done).into_iter().chain(c.done).map(Effect::Did));
        o.more += c.more;
        o.unread += c.unread;
        o.added.retain(|p| !gone.contains(p));
        o.added.extend(c.added);
        for (list, new) in [(&mut o.edited, edited), (&mut o.removed, removed)] {
            for p in new {
                if !list.contains(&p) {
                    list.push(p);
                }
            }
        }
        o.edited.retain(|p| !o.removed.contains(p));
        o.more_edited += c.more_edited;
        o.more_removed += c.more_removed;
        o.readers = c.readers;
    }
    out.retain(MigrationsChange::says_something);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn did(what: DbWhat, name: &str, column: Option<&str>, to: Option<&str>) -> Effect {
        Effect::Did(DbChange { what, name: name.into(), column: column.map(Into::into), to: to.map(Into::into) })
    }

    fn texts(changes: &[DbChange]) -> Vec<String> {
        changes.iter().map(DbChange::text).collect()
    }

    #[test]
    fn what_a_change_creates_and_then_changes_is_told_as_created() {
        // #149: four migrations, the later ones changing the tables the first made
        use DbWhat::*;
        let done = fold([
            did(CreateTable, "install_lines", None, None),
            did(CreateTable, "install_hidden", None, None),
            did(AddColumn, "instance_settings", Some("install_card_enabled"), None),
            did(AddColumn, "install_lines", Some("added"), None),
            did(DropColumn, "install_lines", Some("command"), None),
            did(RenameTable, "install_hidden", None, Some("install_visibility")),
            did(RenameColumn, "install_visibility", Some("hidden_by"), Some("set_by")),
            did(InsertRows, "install_visibility", None, None),
        ]);
        assert_eq!(
            texts(&done),
            [
                "creates the table install_lines",
                "creates the table install_visibility",
                "adds the column instance_settings.install_card_enabled"
            ]
        );
    }

    #[test]
    fn what_was_there_is_told_as_it_goes() {
        use DbWhat::*;
        let done = fold([
            // lemmy's: a column renamed, another added under its name
            did(RenameColumn, "community", Some("description"), Some("sidebar")),
            did(AddColumn, "community", Some("description"), None),
            // a column added then dropped: nothing; dropped then added: changed
            did(AddColumn, "users", Some("tmp"), None),
            did(DropColumn, "users", Some("tmp"), None),
            did(DropColumn, "users", Some("mail"), None),
            did(AddColumn, "users", Some("mail"), None),
            // its type changed twice: its last
            did(ChangeColumn, "notes", Some("body"), Some("text")),
            did(ChangeColumn, "notes", Some("body"), Some("jsonb")),
            // what was done to a table that goes, goes with it
            did(AddColumn, "old", Some("x"), None),
            did(DeleteRows, "old", None, None),
            did(DropTable, "old", None, None),
            // renamed, then dropped: the first name's
            did(RenameTable, "a", None, Some("b")),
            did(DropTable, "b", None, None),
            // Prisma's SQLite tables, made again
            did(CreateTable, "new_User", None, None),
            did(InsertRows, "new_User", None, None),
            did(DropTable, "User", None, None),
            did(RenameTable, "new_User", None, Some("User")),
            // a view dropped and created again changes
            did(DropView, "AttributeView", None, None),
            did(CreateView, "AttributeView", None, None),
        ]);
        assert_eq!(
            texts(&done),
            [
                "renames the column community.description to sidebar",
                "adds the column community.description",
                "changes the column users.mail",
                "changes the type of notes.body to jsonb",
                "drops the table old",
                "drops the table a",
                "recreates the table User",
                "changes the view AttributeView",
            ]
        );
        // a view made again may lose a column the code reads, as a table's column changed
        assert!(done.iter().find(|c| c.what == ChangeView).is_some_and(DbChange::takes_away));
    }

    #[test]
    fn a_type_renamed_names_its_columns_type() {
        // Prisma's enum, a value taken out
        let done = fold([
            Effect::MakeType("Role_new".into()),
            did(DbWhat::ChangeColumn, "Membership", Some("role"), Some("Role_new[]")),
            Effect::RenameType("Role".into(), "Role_old".into()),
            Effect::RenameType("Role_new".into(), "Role".into()),
            did(DbWhat::AddValue, "Role", None, Some("OWNER")),
            // a value of a type there before, renamed; one added, then renamed
            did(DbWhat::RenameValue, "mood", Some("sad"), Some("blue")),
            did(DbWhat::AddValue, "mood", None, Some("glad")),
            did(DbWhat::RenameValue, "mood", Some("glad"), Some("happy")),
        ]);
        assert_eq!(
            texts(&done),
            [
                "changes the type of Membership.role to Role[]",
                "renames the value sad of the type mood to blue",
                "adds the value happy to the type mood"
            ]
        );
    }

    #[test]
    fn commits_fold_as_their_merge_request() {
        // created by one commit, a column dropped by the next: merged, it is created
        let first = MigrationsChange {
            path: "migrations".into(),
            how: ContractHow::Changed,
            readers: vec!["db".into()],
            done: fold([did(DbWhat::CreateTable, "jobs", None, None)]),
            more: 0,
            unread: 0,
            added: vec!["migrations/1_jobs.sql".into()],
            edited: vec![],
            removed: vec![],
            more_edited: 0,
            more_removed: 0,
        };
        let second = MigrationsChange {
            done: fold([did(DbWhat::DropColumn, "jobs", Some("tmp"), None)]),
            added: vec!["migrations/2_tmp.sql".into()],
            edited: vec!["migrations/1_jobs.sql".into()],
            ..first.clone()
        };
        let net = net_migrations([first, second]);
        assert_eq!(net.len(), 1);
        assert_eq!(texts(&net[0].done), ["creates the table jobs"]);
        // a migration of the same merge request changed: not one already there
        assert!(net[0].edited.is_empty());
        assert_eq!(net[0].added, ["migrations/1_jobs.sql", "migrations/2_tmp.sql"]);
    }

    #[test]
    fn cut_short_what_takes_away_stays() {
        let mut c = MigrationsChange {
            path: "migrations".into(),
            how: ContractHow::Changed,
            readers: vec![],
            done: (0..150).map(|i| DbChange { what: DbWhat::CreateTable, name: format!("t{i}"), column: None, to: None }).collect(),
            more: 0,
            unread: 0,
            added: vec![],
            edited: vec![],
            removed: vec![],
            more_edited: 0,
            more_removed: 0,
        };
        c.done.push(DbChange { what: DbWhat::DropColumn, name: "users".into(), column: Some("email".into()), to: None });
        let c = c.capped();
        assert_eq!((c.done.len(), c.more), (MAX_LISTED, 51));
        assert_eq!(c.done[0].text(), "drops the column users.email");
        assert_eq!(c.done[1].text(), "creates the table t0");
    }

    #[test]
    fn migrations_run_by_their_version() {
        let mut v = vec!["db/V10__c.sql", "db/V2__b.sql", "db/V1__a.sql", "db/V1_1__a2.sql"];
        v.sort_by(|a, b| in_order(a, b));
        assert_eq!(v, ["db/V1__a.sql", "db/V1_1__a2.sql", "db/V2__b.sql", "db/V10__c.sql"]);
        let mut d = ["m/2021-08-16-004209_x/up.sql", "m/2021-08-04-214722_y/up.sql"];
        d.sort_by(|a, b| in_order(a, b));
        assert_eq!(d[0], "m/2021-08-04-214722_y/up.sql");
    }

    fn folder(path: &str, files: &[(&str, &str)]) -> Folder {
        Folder {
            path: path.into(),
            readers: vec!["db".into()],
            files: files.iter().map(|(p, sql)| (Arc::from(*p), Arc::new(sql::read(sql)))).collect(),
        }
    }

    #[test]
    fn a_migration_without_its_text_is_counted_not_read() {
        // a link: listed, its text not had
        let files: Vec<String> = ["Cargo.toml", "src/lib.rs", "migrations/1_a.sql", "migrations/2_b.sql"].map(String::from).to_vec();
        let read = HashMap::from([
            ("Cargo.toml".to_string(), "[package]\nname = \"store\"\n".to_string()),
            ("migrations/1_a.sql".to_string(), "CREATE TABLE a (id int);".to_string()),
        ]);
        let map = crate::map_snapshot(&crate::Snapshot { name: "store".into(), files, texts: read, ..Default::default() }).unwrap();
        let [c] = &changes(&[], &map.migrations)[..] else { panic!("{:?}", map.migrations.len()) };
        assert_eq!((texts(&c.done), c.unread, c.added.len()), (vec!["creates the table a".to_string()], 1, 2));
        assert_eq!(c.readers, ["store"]);
    }

    #[test]
    fn a_migration_named_by_its_folder_is_not_taken_for_another() {
        // Diesel's: every one is `up.sql`, its version in its folder's name; the same statements
        // again, later, are a new migration
        let drop = "ALTER TABLE t DROP COLUMN c;";
        let base = folder("m", &[("m/2021-01-01-000000_a/up.sql", drop)]);
        let head = folder("m", &[("m/2021-01-01-000000_a/up.sql", drop), ("m/2022-01-01-000000_b/up.sql", drop)]);
        let [c] = &changes(std::slice::from_ref(&base), std::slice::from_ref(&head))[..] else { panic!("nothing told") };
        assert_eq!(
            (texts(&c.done), c.added.clone()),
            (vec!["drops the column t.c".to_string()], vec!["m/2022-01-01-000000_b/up.sql".to_string()])
        );
        // the whole folder moved: the same migrations
        let moved = folder("db/m", &[("db/m/2021-01-01-000000_a/up.sql", drop)]);
        assert!(changes(std::slice::from_ref(&base), std::slice::from_ref(&moved)).is_empty());
        // one numbered again: removed, and added
        let renumbered = folder("m", &[("m/2021-01-02-000000_a/up.sql", drop)]);
        let [c] = &changes(std::slice::from_ref(&base), std::slice::from_ref(&renumbered))[..] else { panic!("nothing told") };
        assert_eq!((c.added.len(), c.removed.clone()), (1, vec!["m/2021-01-01-000000_a/up.sql".to_string()]));
    }

    #[test]
    fn a_migration_renamed_with_its_version_kept_is_the_one_already_there() {
        let base = folder(
            "db/migrations",
            &[("db/migrations/0001_init.sql", "CREATE TABLE a (id int);"), ("db/migrations/V2__users.sql", "CREATE TABLE users (id int);")],
        );
        // its words, or its text too: changed, not removed and creating its tables again
        let head = folder(
            "db/migrations",
            &[
                ("db/migrations/0001_start.sql", "CREATE TABLE a (id int);"),
                ("db/migrations/V2__people.sql", "CREATE TABLE people (id int);"),
            ],
        );
        let c = changes(std::slice::from_ref(&base), &[head]);
        assert_eq!(c[0].edited, ["db/migrations/0001_start.sql", "db/migrations/V2__people.sql"]);
        assert!(c[0].added.is_empty() && c[0].removed.is_empty() && c[0].done.is_empty());
        // one untouched stays so, whatever the merge request adds, a migration of its version too
        let head = folder(
            "db/migrations",
            &[
                ("db/migrations/0001_init.sql", "CREATE TABLE a (id int);"),
                ("db/migrations/0001_other.sql", "CREATE TABLE b (id int);"),
                ("db/migrations/V2__users.sql", "CREATE TABLE users (id int);"),
            ],
        );
        let c = changes(std::slice::from_ref(&base), &[head]);
        assert_eq!(
            (c[0].added.as_slice(), c[0].edited.len(), c[0].removed.len()),
            (["db/migrations/0001_other.sql".to_string()].as_slice(), 0, 0)
        );
        // one sql-migrate knows by its whole name: another
        let base = folder("db/migrations", &[("db/migrations/1_init.sql", "-- +migrate Up\nCREATE TABLE a (id int);")]);
        let head = folder("db/migrations", &[("db/migrations/1_start.sql", "-- +migrate Up\nCREATE TABLE a (id int);")]);
        let c = changes(std::slice::from_ref(&base), &[head]);
        assert_eq!((c[0].added.len(), c[0].edited.len(), c[0].removed.len()), (1, 0, 1));
        // a version kept twice, a migration per database: each known by its name
        let base = folder(
            "db/migrations",
            &[
                ("db/migrations/mysql/0002_a.sql", "CREATE TABLE a (id int);"),
                ("db/migrations/postgres/0002_a.sql", "CREATE TABLE a (id int);"),
            ],
        );
        let head = folder(
            "db/migrations",
            &[
                ("db/migrations/mysql/0002_b.sql", "CREATE TABLE b (id int);"),
                ("db/migrations/postgres/0002_b.sql", "CREATE TABLE b (id int);"),
            ],
        );
        let c = changes(std::slice::from_ref(&base), &[head]);
        assert_eq!((c[0].added.len(), c[0].edited.len(), c[0].removed.len()), (2, 0, 2));
    }

    #[test]
    fn compares_two_commits_migrations() {
        let base = folder(
            "db/migrations",
            &[("db/migrations/1_a.sql", "CREATE TABLE a (id int);"), ("db/migrations/2_b.sql", "CREATE TABLE b (id int);")],
        );
        // one added, one changed beyond its spaces, none of an index alone
        let head = folder(
            "db/migrations",
            &[
                ("db/migrations/1_a.sql", "-- a\nCREATE TABLE a (id   int);"),
                ("db/migrations/2_b.sql", "CREATE TABLE b (id bigint);"),
                ("db/migrations/3_c.sql", "ALTER TABLE a DROP COLUMN id; DO $$ BEGIN END $$;"),
                ("db/migrations/4_i.sql", "CREATE INDEX i ON a (id);"),
            ],
        );
        let c = changes(std::slice::from_ref(&base), std::slice::from_ref(&head));
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].how, ContractHow::Changed);
        assert_eq!(texts(&c[0].done), ["drops the column a.id"]);
        assert_eq!(c[0].unread, 1);
        assert_eq!(c[0].edited, ["db/migrations/2_b.sql"]);
        assert_eq!(c[0].added, ["db/migrations/3_c.sql", "db/migrations/4_i.sql"]);
        assert_eq!(
            c[0].summary(),
            "the migrations db/migrations: drops the column a.id; 1 statement not read (run by db); changes 1 migration already there: db/migrations/2_b.sql"
        );
        // an index alone says nothing
        let only = folder(
            "db/migrations",
            &[
                ("db/migrations/1_a.sql", "CREATE TABLE a (id int);"),
                ("db/migrations/2_b.sql", "CREATE TABLE b (id int);"),
                ("db/migrations/5_i.sql", "CREATE INDEX i ON a (id);"),
            ],
        );
        assert!(changes(std::slice::from_ref(&base), &[only]).is_empty());
        // a folder moved whole: the same migrations
        let moved = folder(
            "crates/db/migrations",
            &[("crates/db/migrations/1_a.sql", "CREATE TABLE a (id int);"), ("crates/db/migrations/2_b.sql", "CREATE TABLE b (id int);")],
        );
        assert!(changes(std::slice::from_ref(&base), &[moved]).is_empty());
        // one removed
        let fewer = folder("db/migrations", &[("db/migrations/1_a.sql", "CREATE TABLE a (id int);")]);
        let c = changes(&[base], &[fewer]);
        assert_eq!(c[0].removed, ["db/migrations/2_b.sql"]);
    }
}
