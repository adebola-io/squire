use anyhow::Result;
use rusqlite::{params, Connection, Transaction};
use rusqlite_migration::{HookError, Migrations, M};

fn base_migrations() -> Vec<M<'static>> {
    vec![
        M::up(include_str!("schema/schema.sql")),
        M::up(include_str!("schema/secrets.sql")),
        M::up(include_str!("schema/auth_tokens.sql")),
        M::up(include_str!("schema/preview_repair.sql")),
        M::up(include_str!("schema/joined_run.sql")),
        M::up(include_str!("schema/desktop_sessions.sql")),
        M::up(include_str!("schema/client_message_id.sql")),
        M::up(include_str!("schema/drop_desktop_sessions.sql")),
        M::up(include_str!("schema/drop_local_mcp_auth.sql")),
        M::up(include_str!("schema/drop_edit_floor.sql")),
        M::up(include_str!("schema/thread_activity.sql")),
        M::up(include_str!("schema/model_catalog_document.sql")),
        M::up(include_str!("schema/blob_reachability.sql")),
        M::up(include_str!("schema/boot_identity.sql")),
        M::up(include_str!("schema/drop_derived_columns.sql")),
        M::up(include_str!("schema/calls.sql")),
        M::up(include_str!("schema/changes_v2.sql")),
        M::up(include_str!("schema/paired_devices.sql")),
        M::up(include_str!("schema/remote_index.sql")),
        M::up(include_str!("schema/changes_indexes.sql")),
        M::up(include_str!("schema/acp.sql")),
        M::up(include_str!("schema/pinned_conversations.sql")),
        M::up(include_str!("schema/conversation_delete_indexes.sql")),
    ]
}

fn rewrite_table_sql(
    tx: &Transaction<'_>,
    table: &str,
    needle: &str,
    replacement: &str,
) -> rusqlite_migration::HookResult {
    let sql: String = tx.query_row(
        "SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = ?1",
        [table],
        |row| row.get(0),
    )?;
    if !sql.contains(needle) {
        return Err(HookError::Hook(format!(
            "migration 24 expected `{needle}` in `{table}` schema: {sql}"
        )));
    }
    let updated = sql.replacen(needle, replacement, 1);
    tx.execute(
        "UPDATE sqlite_schema SET sql = ?1 WHERE type = 'table' AND name = ?2",
        params![updated, table],
    )?;
    Ok(())
}

/// Applies SQLite's documented constraint-only `writable_schema` procedure for
/// migration 24: removes `'task'` from `conversations.kind`, replaces
/// `'commitment'` with `'routine'` in `changes` and `notifications`, and drops
/// the foreign key clause from `model_calls.commitment_id` so migration 25 can
/// drop that column cleanly.
fn rewrite_routines_schema(tx: &Transaction<'_>) -> rusqlite_migration::HookResult {
    let version: i64 = tx.query_row("PRAGMA schema_version", [], |row| row.get(0))?;
    tx.execute_batch("PRAGMA writable_schema = ON;")?;
    let rewrite_result = (|| -> rusqlite_migration::HookResult {
        rewrite_table_sql(
            tx,
            "conversations",
            "CHECK (kind IN ('chat', 'task', 'temp_branch'))",
            "CHECK (kind IN ('chat', 'temp_branch'))",
        )?;
        rewrite_table_sql(tx, "changes", "'commitment'", "'routine'")?;
        rewrite_table_sql(tx, "notifications", "'commitment'", "'routine'")?;
        rewrite_table_sql(
            tx,
            "model_calls",
            " REFERENCES commitments(id) ON DELETE SET NULL",
            "",
        )?;
        tx.execute_batch(&format!("PRAGMA schema_version = {};", version + 1))?;
        Ok(())
    })();
    let reset_result = tx.execute_batch("PRAGMA writable_schema = OFF;");
    rewrite_result?;
    reset_result?;
    Ok(())
}

/// Sets up the database from the SQL files next to this module, in order.
/// Each file runs once (the database records which ones have run), so an
/// existing database only gets the new statements. Each file applies
/// atomically.
pub fn setup(db: &mut Connection) -> Result<()> {
    let mut migrations = base_migrations();
    migrations.push(M::up_with_hook(
        include_str!("schema/routines.sql"),
        rewrite_routines_schema,
    ));
    migrations.push(M::up(include_str!("schema/drop_model_call_commitment.sql")));
    migrations.push(M::up(include_str!("schema/drop_trigger_event_type.sql")));
    migrations.push(M::up(include_str!("schema/drop_acp_default_cwd.sql")));
    Migrations::new(migrations).to_latest(db)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routines_migrations_upgrade_shipped_database_cleanly() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch("PRAGMA foreign_keys = ON;").unwrap();

        // 1. Build a database with the `main` migrations (1..=23).
        Migrations::new(base_migrations())
            .to_latest(&mut db)
            .unwrap();

        // 2. Insert real conversations, messages, and model calls.
        db.execute(
            "INSERT INTO provider_profiles(public_id, kind, display_name, base_url, created_at) \
             VALUES ('prof-1', 'openai', 'OpenAI', 'https://api.openai.com/v1', 1000)",
            [],
        )
        .unwrap();
        let profile_id = db.last_insert_rowid();
        db.execute(
            "INSERT INTO conversations(kind, title, created_at, updated_at, model_profile_id, model_id) \
             VALUES ('chat', 'Existing chat', 1000, 2000, ?1, 'gpt-5')",
            [profile_id],
        )
        .unwrap();
        let conversation_id = db.last_insert_rowid();
        db.execute(
            "INSERT INTO epochs(conversation_id, ordinal, start_seq, created_at) \
             VALUES (?1, 1, 1, 1000)",
            [conversation_id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO model_calls(conversation_id, commitment_id, purpose, profile_id, model_id, status, started_at, finished_at) \
             VALUES (?1, NULL, 'chat', ?2, 'gpt-5', 'completed', 1000, 1500)",
            params![conversation_id, profile_id],
        )
        .unwrap();
        let model_call_id = db.last_insert_rowid();
        db.execute(
            "INSERT INTO messages(conversation_id, seq, role, source, created_at, model_profile_id, model_id, model_call_id, text) \
             VALUES (?1, 1, 'user', 'user', 1000, NULL, NULL, NULL, 'Hello')",
            [conversation_id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO messages(conversation_id, seq, role, source, created_at, model_profile_id, model_id, model_call_id, text) \
             VALUES (?1, 2, 'assistant', 'model', 1500, ?2, 'gpt-5', ?3, 'Hi there')",
            params![conversation_id, profile_id, model_call_id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO changes(at, entity_kind, entity_id, public_id, rev, deleted) \
             VALUES (1000, 'conversation', ?1, CAST(?1 AS TEXT), 1, 0)",
            [conversation_id],
        )
        .unwrap();

        // 3. Run migrations 24 and 25.
        setup(&mut db).unwrap();

        // 4. Assert the new schema, integrity_check, and foreign_key_check.
        let integrity: String = db
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(integrity, "ok");

        let fk_violations: Vec<String> = db
            .prepare("PRAGMA foreign_key_check")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(fk_violations.is_empty(), "FK violations: {fk_violations:?}");

        // Existing rows survive intact.
        let conv_title: String = db
            .query_row(
                "SELECT title FROM conversations WHERE id = ?1",
                [conversation_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(conv_title, "Existing chat");
        let msg_count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE conversation_id = ?1",
                [conversation_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(msg_count, 2);
        let call_model: String = db
            .query_row(
                "SELECT model_id FROM model_calls WHERE id = ?1",
                [model_call_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(call_model, "gpt-5");

        // Dropped tables are gone; new tables exist.
        for dropped in ["brief_items", "briefs", "commitments"] {
            let exists: bool = db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1)",
                    [dropped],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(!exists, "table `{dropped}` should have been dropped");
        }
        for created in [
            "routines",
            "triggers",
            "firings",
            "routine_runs",
            "remote_routines",
        ] {
            let exists: bool = db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1)",
                    [created],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(exists, "table `{created}` should exist");
        }

        // `model_calls.commitment_id` is gone.
        let has_commitment_id: bool = db
            .prepare("PRAGMA table_info(model_calls)")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
            .iter()
            .any(|name| name == "commitment_id");
        assert!(
            !has_commitment_id,
            "model_calls.commitment_id must be dropped"
        );

        // Rewritten CHECK constraints reject legacy values and accept routine values.
        assert!(db
            .execute(
                "INSERT INTO conversations(kind, title, created_at, updated_at) VALUES ('task', 'Nope', 0, 0)",
                [],
            )
            .is_err());
        assert!(db
            .execute(
                "INSERT INTO changes(at, entity_kind, entity_id, rev) VALUES (0, 'commitment', 1, 1)",
                [],
            )
            .is_err());
        db.execute(
            "INSERT INTO changes(at, entity_kind, entity_id, public_id, rev) VALUES (0, 'routine', 1, '1', 1)",
            [],
        )
        .unwrap();
        assert!(db
            .execute(
                "INSERT INTO notifications(kind, subject_kind, subject_id, title, created_at) \
                 VALUES ('routine_run_finished', 'commitment', 1, 'Nope', 0)",
                [],
            )
            .is_err());
        db.execute(
            "INSERT INTO notifications(kind, subject_kind, subject_id, title, created_at) \
             VALUES ('routine_run_finished', 'routine', 1, 'Done', 0)",
            [],
        )
        .unwrap();
    }
}
