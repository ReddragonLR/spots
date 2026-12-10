use std::path::Path;

use rusqlite::Connection;

/// Applied in order; `PRAGMA user_version` records how many have run.
const MIGRATIONS: &[&str] = &[include_str!("../migrations/0001_init.sql")];

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "pragma journal_mode = wal; pragma foreign_keys = on; pragma busy_timeout = 5000;",
    )?;
    migrate(&conn)?;
    Ok(conn)
}

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let done: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(done as usize) {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn search(conn: &Connection, q: &str) -> Vec<i64> {
        let mut stmt = conn
            .prepare("select rowid from issues_fts where issues_fts match ?1")
            .unwrap();
        stmt.query_map([q], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn migrates_once_and_keeps_search_in_sync() {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        migrate(&conn).unwrap(); // second run is a no-op
        let v: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, MIGRATIONS.len() as i64);

        conn.execute(
            "insert into issues (id, key, number, title, description, position, created_at, updated_at)
             values (1, 'SPOT', 1, 'Fix checkout rounding', 'cents drift', 1.0, 0, 0)",
            [],
        )
        .unwrap();
        assert_eq!(search(&conn, "rounding"), [1]);

        conn.execute(
            "update issues set title = 'Fix webhook retries' where id = 1",
            [],
        )
        .unwrap();
        assert!(search(&conn, "rounding").is_empty());
        assert_eq!(search(&conn, "webhook"), [1]);

        conn.execute("delete from issues where id = 1", []).unwrap();
        assert!(search(&conn, "webhook").is_empty());
    }
}
