use rusqlite::{Connection, params};

use super::{has_table, now_ms};

const NEWER_DATABASE: &str =
    "This Oaklet data was created by a newer version. Update Oaklet to open it.";

struct Migration {
    version: i64,
    name: &'static str,
    sql: &'static str,
}

include!(concat!(env!("OUT_DIR"), "/migrations.rs"));

pub(super) fn migrate(conn: &Connection) -> Result<(), String> {
    // The runner never drops tables. A pre-V0 database has data but no
    // migration history; reset it manually from the shell instead of letting
    // V0 fail halfway through on an existing schema.
    if !has_table(conn, "schema_migrations")? && has_table(conn, "sessions")? {
        return Err(
            "This Oaklet database predates schema migrations. Move it aside and restart Oaklet."
                .into(),
        );
    }

    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
           version    INTEGER PRIMARY KEY,
           name       TEXT NOT NULL,
           checksum   TEXT NOT NULL,
           applied_at INTEGER NOT NULL
         );",
    )
    .map_err(|error| format!("Could not create the migration history: {error}"))?;

    let applied = read_applied(conn)?;
    validate(&applied)?;

    // -1 so V0 is pending on a fresh database.
    let current = applied.last().map_or(-1, |row| row.0);
    let pending: Vec<_> = MIGRATIONS
        .iter()
        .filter(|migration| migration.version > current)
        .collect();

    for migration in pending {
        let tx = conn.unchecked_transaction().map_err(|error| {
            format!(
                "Could not prepare migration V{}: {error}",
                migration.version
            )
        })?;
        tx.execute_batch(migration.sql).map_err(|error| {
            format!("Could not apply migration V{}: {error}", migration.version)
        })?;
        record(&tx, migration, now_ms())?;
        tx.commit().map_err(|error| {
            format!("Could not commit migration V{}: {error}", migration.version)
        })?;
    }

    conn.pragma_update(None, "user_version", latest_version())
        .map_err(|error| format!("Could not record the schema version: {error}"))?;
    Ok(())
}

fn read_applied(conn: &Connection) -> Result<Vec<(i64, String, String)>, String> {
    let mut statement = conn
        .prepare("SELECT version, name, checksum FROM schema_migrations ORDER BY version")
        .map_err(|error| format!("Could not read the migration history: {error}"))?;
    let rows = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .map_err(|error| format!("Could not read the migration history: {error}"))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("Could not read the migration history: {error}"))
}

fn record(conn: &Connection, migration: &Migration, now: i64) -> Result<(), String> {
    conn.execute(
        "INSERT INTO schema_migrations (version, name, checksum, applied_at) \
         VALUES (?1, ?2, ?3, ?4)",
        params![
            migration.version,
            migration.name,
            checksum_of(migration.sql),
            now
        ],
    )
    .map(|_| ())
    .map_err(|error| format!("Could not record migration V{}: {error}", migration.version))
}

fn validate(applied: &[(i64, String, String)]) -> Result<(), String> {
    for (version, name, checksum) in applied {
        let Some(migration) = MIGRATIONS
            .iter()
            .find(|migration| migration.version == *version)
        else {
            return if *version > latest_version() {
                Err(NEWER_DATABASE.into())
            } else {
                Err(format!(
                    "Migration V{version} is missing from this build. Restore it or update Oaklet."
                ))
            };
        };
        if migration.name != name.as_str() || checksum_of(migration.sql) != checksum.as_str() {
            return Err(format!(
                "Migration V{version} was modified after it was applied. Add a new migration instead."
            ));
        }
    }

    let current = applied.last().map_or(-1, |row| row.0);
    for migration in MIGRATIONS
        .iter()
        .filter(|migration| migration.version <= current)
    {
        if !applied.iter().any(|row| row.0 == migration.version) {
            return Err(format!(
                "Migration V{} is missing from the database. Restore it or add a repair step.",
                migration.version
            ));
        }
    }
    Ok(())
}

fn checksum_of(sql: &str) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in sql.replace("\r\n", "\n").bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

pub(crate) fn latest_version() -> i64 {
    MIGRATIONS.last().map_or(0, |migration| migration.version)
}

#[cfg(test)]
mod tests {
    use super::{MIGRATIONS, latest_version};
    use crate::store::Store;

    #[test]
    fn applies_v0_to_a_fresh_database() {
        let store = Store::in_memory().unwrap();
        let conn = store.connection().unwrap();
        let applied: i64 = conn
            .query_row("SELECT COUNT(*) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(applied, MIGRATIONS.len() as i64);
        assert!(crate::store::has_table(&conn, "session_events").unwrap());
        assert!(crate::store::has_table(&conn, "archived_messages").unwrap());
        for table in [
            "repo_facts",
            "fact_evidence",
            "pruned_tools",
            "session_prefix",
            "tasks",
            "task_steps",
        ] {
            assert!(
                crate::store::has_table(&conn, table).unwrap(),
                "missing {table}"
            );
        }
        let segments: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('sessions') \
                 WHERE name = 'context_segments')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(segments);
        let archive_index: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = 'session_events_by_type')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(archive_index);
        for column in [
            "prompt_tokens",
            "completion_tokens",
            "cache_hit_tokens",
            "cache_miss_tokens",
            "model_steps",
            "last_prompt_tokens",
            "last_completion_tokens",
            "last_cache_hit_tokens",
            "last_cache_miss_tokens",
        ] {
            let exists: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM pragma_table_info('runs') WHERE name = ?1)",
                    [column],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(exists, "missing runs.{column}");
        }
        for column in ["plan", "worktree_path"] {
            let exists: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM pragma_table_info('tasks') WHERE name = ?1)",
                    [column],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(exists, "missing tasks.{column}");
        }
        for column in ["session_id", "priority"] {
            let exists: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM pragma_table_info('tasks') WHERE name = ?1)",
                    [column],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(!exists, "obsolete tasks.{column} column");
        }
        let commit_sha: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('task_steps') \
                 WHERE name = 'commit_sha')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(commit_sha);
        for column in ["session_id", "attempt", "summary"] {
            let exists: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM pragma_table_info('task_steps') \
                     WHERE name = ?1)",
                    [column],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(exists, "missing task_steps.{column}");
        }
        let kind: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('sessions') \
                 WHERE name = 'kind')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(kind);
        conn.execute(
            "INSERT INTO sessions (id, workspace, created_at, updated_at) \
             VALUES ('fresh', '/tmp', 1, 1)",
            [],
        )
        .unwrap();
        let default_kind: String = conn
            .query_row("SELECT kind FROM sessions WHERE id = 'fresh'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(default_kind, "chat");
        for index in ["task_steps_by_session", "sessions_by_kind"] {
            let exists: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'index' \
                     AND name = ?1)",
                    [index],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(exists, "missing index {index}");
        }
        let running_index: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'index' \
                 AND name = 'tasks_one_running_per_workspace')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(running_index);
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, latest_version());
    }

    fn database_at(version: i64) -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        conn.execute_batch(
            "CREATE TABLE schema_migrations (
               version INTEGER PRIMARY KEY, name TEXT NOT NULL,
               checksum TEXT NOT NULL, applied_at INTEGER NOT NULL
             );",
        )
        .unwrap();
        for migration in super::MIGRATIONS
            .iter()
            .filter(|migration| migration.version <= version)
        {
            let tx = conn.unchecked_transaction().unwrap();
            tx.execute_batch(migration.sql).unwrap();
            super::record(&tx, migration, 0).unwrap();
            tx.commit().unwrap();
        }
        conn
    }

    #[test]
    fn upgrades_a_v2_database_to_the_latest_schema() {
        let conn = database_at(2);
        assert!(!crate::store::has_table(&conn, "repo_facts").unwrap());
        super::migrate(&conn).unwrap();
        for table in [
            "repo_facts",
            "fact_evidence",
            "pruned_tools",
            "session_prefix",
            "tasks",
            "task_steps",
        ] {
            assert!(
                crate::store::has_table(&conn, table).unwrap(),
                "missing {table}"
            );
        }
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, latest_version());
    }

    #[test]
    fn removes_priority_from_a_v6_database_and_keeps_tasks_and_card_sessions() {
        let conn = database_at(6);
        conn.execute_batch(
            "INSERT INTO sessions (id, workspace, kind, created_at, updated_at)
                 VALUES ('source', '/tmp', 'chat', 1, 1), ('card', '/tmp', 'task_card', 2, 2);
             INSERT INTO tasks (id, workspace, source_session_id, title, plan, status, priority,
                                branch, created_at, updated_at)
                 VALUES ('t1', '/tmp', 'source', 'Keep the task', '{}', 'done', 'urgent',
                         'oaklet-task', 3, 9);
             INSERT INTO task_steps (task_id, step, status, commit_sha, session_id)
                 VALUES ('t1', 1, 'done', 'abc123', 'card');",
        )
        .unwrap();

        super::migrate(&conn).unwrap();
        let preserved: bool = conn
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM tasks t
                    JOIN sessions source ON source.id = t.source_session_id
                    JOIN task_steps step ON step.task_id = t.id
                    JOIN sessions card ON card.id = step.session_id
                    WHERE t.id = 't1' AND source.id = 'source' AND t.title = 'Keep the task'
                      AND t.plan = '{}' AND t.status = 'done' AND t.branch = 'oaklet-task'
                      AND t.created_at = 3 AND t.updated_at = 9
                      AND step.status = 'done' AND step.commit_sha = 'abc123' AND card.id = 'card'
                )",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(preserved);
        assert!(conn.prepare("SELECT priority FROM tasks").is_err());
    }

    #[test]
    fn rejects_a_modified_migration() {
        let root = crate::tools::test_support::temp_root("store-migrate-checksum");
        let path = root.join("oaklet.db");
        let store = Store::open(&path).unwrap();
        store
            .connection()
            .unwrap()
            .execute(
                "UPDATE schema_migrations SET checksum = '0' WHERE version = 0",
                [],
            )
            .unwrap();
        drop(store);

        let error = Store::open(&path).err().expect("must fail");
        assert!(error.contains("modified"), "{error}");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn rejects_a_newer_database() {
        let root = crate::tools::test_support::temp_root("store-migrate-newer");
        let path = root.join("oaklet.db");
        let store = Store::open(&path).unwrap();
        store
            .connection()
            .unwrap()
            .execute(
                "INSERT INTO schema_migrations (version, name, checksum, applied_at) \
                 VALUES (99, 'future', '0', 0)",
                [],
            )
            .unwrap();
        drop(store);

        let error = Store::open(&path).err().expect("must fail");
        assert!(error.contains("newer"), "{error}");
        std::fs::remove_dir_all(&root).ok();
    }
}
