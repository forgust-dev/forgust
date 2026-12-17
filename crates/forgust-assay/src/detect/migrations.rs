//! A database's schema: a `migrations` folder (Rails: `db/migrate`, Flyway: `db/migration`) of
//! files run in the order of their versions is a block, inside the package that runs it, if any.

use super::code::aside;
use super::{Ctx, Draft, dir_of, slug};
use crate::model::{Kind, Role};

pub(super) fn detect(cx: &mut Ctx) {
    let mut dirs: Vec<String> = Vec::new();
    for f in cx.files {
        if let Some(dir) = folder(f)
            && !dirs.iter().any(|d| d == dir)
            && changes_a_database(f)
            && !dir.split('/').any(aside)
        {
            dirs.push(dir.to_string());
        }
    }
    for dir in dirs {
        let parent = dir_of(&dir);
        let mut d = Draft::new(format!("migrations:{dir}"), &dir, Kind::Migrations);
        d.want_id = if parent == "." { "migrations".to_string() } else { format!("{}-migrations", slug(&cx.folder_name(&parent))) };
        d.role = Some(Role::Database);
        d.roots.push(dir);
        cx.add(d);
    }
}

/// Whether a file of a migrations folder is one of a database's: SQL, what Alembic runs them with,
/// or code named by its version (`0001_initial.py`, `1744910873969-Initial.ts`,
/// `Version20200101120000.php`). Others move something else: a forge's import
/// (`services/migrations/gitlab.go`), a library's, run on its users' code (`18_0_0/index.ts`), a
/// guide.
fn changes_a_database(path: &str) -> bool {
    let name = super::file_name(path).to_ascii_lowercase();
    let (stem, ext) = name.rsplit_once('.').unwrap_or((&name, ""));
    if matches!(ext, "sql" | "cql" | "surql") || matches!(name.as_str(), "env.py" | "script.py.mako") {
        return true;
    }
    if matches!(ext, "" | "md" | "mdx" | "rst" | "adoc" | "txt" | "json" | "yml" | "yaml" | "toml" | "lock" | "snap") {
        return false;
    }
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let after = |word: &str, least: usize| stem.strip_prefix(word).is_some_and(|s| digits(s) >= least);
    let n = digits(stem);
    (n > 0 && (n >= 8 || stem[n..].starts_with(['_', '-', '.', 't'])))
        // Flyway's `V1__x`; Doctrine's, MikroORM's, SeaORM's
        || (after("v", 1) && stem.contains("__"))
        || after("version", 4)
        || after("migration", 4)
        || after("m", 4)
}

/// The migrations folder a file is in: the first `migrations` folder of its path (Rails:
/// `db/migrate`, Flyway: `db/migration`).
pub(crate) fn folder(path: &str) -> Option<&str> {
    let mut end = 0;
    let mut prev = "";
    let mut segs = path.split('/').peekable();
    while let Some(seg) = segs.next() {
        // folders only: the last segment is the file
        segs.peek()?;
        end += seg.len();
        if seg == "migrations" || (matches!(seg, "migrate" | "migration") && prev == "db") {
            return Some(&path[..end]);
        }
        end += 1;
        prev = seg;
    }
    None
}

/// Whether a file is a SQL migration, by its path: a `.sql` file in a migrations folder whose
/// name, or its folder's in there, starts with its version (`20261208200000_x.sql`, Prisma's
/// `20230420222915_x/migration.sql`, Diesel's `2021-08-16-004209_x/up.sql`, Flyway's `V2__x.sql`);
/// not one that undoes another (`down.sql`, `0002_x.down.sql`, Flyway's `U2__x.sql`, postgrator's
/// `002.undo.sql`, yoyo's `0002.x.rollback.sql`), nor Flyway's repeatable ones (`R__x.sql`), run
/// again whenever they change.
pub(crate) fn sql_file(path: &str) -> bool {
    let Some(dir) = folder(path) else { return false };
    let rel = &path[dir.len() + 1..];
    // read for every file of a map: nothing allocated
    let ends = |s: &str, end: &str| {
        s.len() >= end.len() && s.is_char_boundary(s.len() - end.len()) && s[s.len() - end.len()..].eq_ignore_ascii_case(end)
    };
    let name = super::file_name(rel);
    if !ends(name, ".sql") {
        return false;
    }
    let stem = &name[..name.len() - 4];
    if stem.eq_ignore_ascii_case("down")
        || ends(stem, ".down")
        || ends(stem, "_down")
        || ends(stem, ".rollback")
        || stem.split('.').nth(1).is_some_and(|action| action.eq_ignore_ascii_case("undo"))
    {
        return false;
    }
    let undoes = |s: &str| s.starts_with(['U', 'u']) && s[1..].starts_with(|c: char| c.is_ascii_digit());
    // the file's own name, else the folder it is in (Prisma's, Diesel's): mattermost keeps them
    // per database, `postgres/000214_x.up.sql`
    let folder_name = rel.rsplit('/').nth(1).unwrap_or("");
    !undoes(name) && (versioned(name) || versioned(folder_name)) && !crate::files::excluded_by_default(path)
}

/// Whether a name starts with a migration's version: `0001_`, `20230420222915_`, Flyway's `V2__`.
fn versioned(name: &str) -> bool {
    name.strip_prefix(['V', 'v']).unwrap_or(name).starts_with(|c: char| c.is_ascii_digit())
}

/// A migration's name, the one that carries its version: its file's (`0001_init.sql`), else its
/// folder's with it (Diesel's `2021-08-16-004209_fix/up.sql`, Prisma's `…/migration.sql`). A
/// migration moved keeps it; one numbered again does not.
pub(crate) fn version_name(path: &str) -> &str {
    let name = super::file_name(path);
    if versioned(name) {
        return name;
    }
    let dir = path[..path.len() - name.len()].trim_end_matches('/');
    dir.rfind('/').map_or(path, |i| &path[i + 1..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_of_migrations_is_a_databases_by_its_versions() {
        for path in [
            "migrations/0001_init.sql",
            "migrations/README.sql",
            "shop/migrations/0001_initial.py",
            "db/migrate/20160220174730_create_accounts.rb",
            "database/migrations/2014_10_12_000000_create_users_table.php",
            "server/src/schema/migrations/1744910873969-InitialMigration.ts",
            "migrations/Version20200101120000.php",
            "migration/migrations/m20220101_000001_create_table.rs",
            "migrations/2022.01.01T00.00.00.add-users.js",
            "migrations/env.py",
            "db/migration/V1__Init.java",
        ] {
            assert!(changes_a_database(path), "{path}");
        }
        for path in [
            "services/migrations/gitlab.go",
            "modules/store/migrations/18_0_0-beta/index.ts",
            "modules/store/migrations/migration.json",
            "docs/migrations/2026_06_16_v5_create_clusters_table.php.txt",
            "app/views/settings/migrations/show.html.haml",
            ".claude/skills/migrations/SKILL.md",
            "src/migrations/2fa.go",
            "config/migrations/v1_to_v2.go",
            "services/migrations/_mock_data/GET_%2Fissues%2F12345678",
        ] {
            assert!(!changes_a_database(path), "{path}");
        }
    }

    #[test]
    fn a_migration_is_told_by_its_folder_and_its_version() {
        assert_eq!(folder("crates/forgust-db/migrations/2026_x.sql"), Some("crates/forgust-db/migrations"));
        assert_eq!(folder("db/migrate/2023_create_users.rb"), Some("db/migrate"));
        assert_eq!(folder("src/main/resources/db/migration/V1__init.sql"), Some("src/main/resources/db/migration"));
        assert_eq!(folder("migrate/x.sql"), None);
        assert_eq!(folder("src/migration/x.sql"), None);
        assert_eq!(folder("migrations"), None);
        for (path, is) in [
            ("crates/forgust-db/migrations/20261208200000_version_signed_out.sql", true),
            ("packages/prisma/migrations/20230420222915_add_x/migration.sql", true),
            ("migrations/2021-08-16-004209_fix/up.sql", true),
            ("migrations/2021-08-16-004209_fix/down.sql", false),
            ("server/channels/db/migrations/postgres/000214_drop.up.sql", true),
            ("server/channels/db/migrations/postgres/000214_drop.down.sql", false),
            ("db/migrations/V2__add_users.sql", true),
            ("db/migrations/U2__add_users.sql", false),
            ("db/migrations/R__views.sql", false),
            ("src/main/resources/db/migration/V1__init.sql", true),
            ("src/main/resources/db/migration/U1__init.sql", false),
            ("src/main/resources/db/migration/R__views.sql", false),
            ("migrations/002.do.add-users.sql", true),
            ("migrations/002.undo.add-users.sql", false),
            ("migrations/0002.add-users.sql", true),
            ("migrations/0002.add-users.rollback.sql", false),
            ("migrations/seed.sql", false),
            ("migrations/0001_initial.py", false),
            ("src/schema.sql", false),
            ("node_modules/x/migrations/0001_x.sql", false),
        ] {
            assert_eq!(sql_file(path), is, "{path}");
        }
        assert_eq!(version_name("db/migrations/V2__add_users.sql"), "V2__add_users.sql");
        assert_eq!(version_name("migrations/2021-08-16-004209_fix/up.sql"), "2021-08-16-004209_fix/up.sql");
        assert_eq!(version_name("2021-08-16-004209_fix/up.sql"), "2021-08-16-004209_fix/up.sql");
    }
}
