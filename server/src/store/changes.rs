//! Durable, bounded changes for reconnecting clients.
use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::Serialize;

#[derive(Debug)]
pub struct ExpiredCursor {
    pub latest: i64,
}
impl std::fmt::Display for ExpiredCursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "change cursor expired")
    }
}
impl std::error::Error for ExpiredCursor {}
const RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const PAGE_SIZE: usize = 500;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub seq: i64,
    pub at: i64,
    pub entity_kind: String,
    pub entity_id: i64,
    pub public_id: Option<String>,
    pub rev: i64,
    pub deleted: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub changes: Vec<Change>,
    pub next_since: i64,
    pub has_more: bool,
}

pub fn append(
    db: &Transaction<'_>,
    kind: &str,
    id: i64,
    rev: i64,
    deleted: bool,
    now: i64,
) -> Result<i64> {
    let public_id: Option<String> = match kind {
        "thread" => db
            .query_row("SELECT public_id FROM threads WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .optional()?,
        "conversation" | "routine" => Some(id.to_string()),
        _ => None,
    };
    db.execute(
        "INSERT INTO changes(at,entity_kind,entity_id,public_id,rev,deleted) \
         VALUES (?1,?2,?3,?4,?5,?6)",
        params![now, kind, id, public_id, rev, deleted],
    )?;
    Ok(db.last_insert_rowid())
}

pub fn latest(db: &Connection) -> Result<i64> {
    Ok(db.query_row("SELECT COALESCE(MAX(seq),0) FROM changes", [], |r| r.get(0))?)
}

pub fn since(db: &Connection, cursor: i64) -> Result<Page> {
    since_kinds(db, cursor, &[])
}

/// The same page, counting only `kinds` of entity when it is not empty. A
/// caller that follows one kind still gets 500 real changes per page, so a
/// long run of other kinds never hides its own.
pub fn since_kinds(db: &Connection, cursor: i64, kinds: &[&str]) -> Result<Page> {
    if cursor < 0 {
        bail!("invalid change cursor");
    }
    let floor: i64 = db
        .query_row(
            "SELECT value FROM meta WHERE key = 'change_log_floor'",
            [],
            |row| row.get::<_, String>(0),
        )
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok("0".into()),
            _ => Err(e),
        })?
        .parse()?;
    if cursor < floor {
        let latest = db.query_row("SELECT COALESCE(MAX(seq),?1) FROM changes", [floor], |r| {
            r.get(0)
        })?;
        return Err(ExpiredCursor { latest }.into());
    }

    let mut sql = String::from(
        "SELECT seq,at,entity_kind,entity_id,public_id,rev,deleted
         FROM changes WHERE seq > ?1",
    );
    if !kinds.is_empty() {
        sql.push_str(" AND entity_kind IN (");
        for index in 0..kinds.len() {
            if index > 0 {
                sql.push(',');
            }
            sql.push_str(&format!("?{}", index + 3));
        }
        sql.push(')');
    }
    sql.push_str(" ORDER BY seq LIMIT ?2");

    let page_size = PAGE_SIZE as i64 + 1;
    let mut values: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(kinds.len() + 2);
    values.push(&cursor);
    values.push(&page_size);
    for kind in kinds {
        values.push(kind);
    }
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(values), |row| {
        Ok(Change {
            seq: row.get(0)?,
            at: row.get(1)?,
            entity_kind: row.get(2)?,
            entity_id: row.get(3)?,
            public_id: row.get(4)?,
            rev: row.get(5)?,
            deleted: row.get::<_, i64>(6)? != 0,
        })
    })?;
    let mut changes: Vec<_> = rows.collect::<rusqlite::Result<_>>()?;
    let has_more = changes.len() > PAGE_SIZE;
    changes.truncate(PAGE_SIZE);
    let next_since = changes.last().map_or(cursor, |c| c.seq);
    Ok(Page {
        changes,
        next_since,
        has_more,
    })
}

/// Pruning and advancing the floor must be one writer transaction.
pub fn prune(db: &Transaction<'_>, now: i64) -> Result<usize> {
    let cutoff = now - RETENTION_MS;
    let last: Option<i64> = db.query_row(
        "SELECT MAX(seq) FROM changes WHERE at < ?1",
        [cutoff],
        |r| r.get(0),
    )?;
    let Some(last) = last else { return Ok(0) };
    let count = db.execute("DELETE FROM changes WHERE seq <= ?1", [last])?;
    db.execute(
        "INSERT INTO meta(key,value) VALUES ('change_log_floor',?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [last.to_string()],
    )?;
    Ok(count)
}
