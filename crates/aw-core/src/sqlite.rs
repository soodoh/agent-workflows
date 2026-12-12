use std::path::Path;

use rusqlite::Connection;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SqliteError {
    #[error("failed to create sqlite parent directory {path}: {source}")]
    CreateDir {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("sqlite error: {0}")]
    Rusqlite(#[from] rusqlite::Error),
}

/// Opens a bundled SQLite database on disk configured with mandatory WAL concurrency pragmas:
/// `journal_mode = WAL`, `synchronous = NORMAL`, `foreign_keys = ON`, `busy_timeout = 5000`.
pub fn open_wal_database(path: &Path) -> Result<Connection, SqliteError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|source| SqliteError::CreateDir {
            path: parent.display().to_string(),
            source,
        })?;
    }
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;",
    )?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn opens_bundled_sqlite_in_wal_mode_with_fts5() {
        let dir = TempDir::new().expect("tempdir");
        let db_path = dir.path().join("daemon.sqlite");
        let conn = open_wal_database(&db_path).expect("open wal db");

        let journal_mode: String = conn
            .query_row("PRAGMA journal_mode;", [], |row| row.get(0))
            .expect("query journal_mode");
        assert_eq!(journal_mode.to_ascii_lowercase(), "wal");

        let fk: i64 = conn
            .query_row("PRAGMA foreign_keys;", [], |row| row.get(0))
            .expect("query foreign_keys");
        assert_eq!(fk, 1);

        // Verify FTS5 is compiled into the bundled SQLite amalgamation.
        conn.execute_batch(
            "CREATE VIRTUAL TABLE docs USING fts5(title, body);
             INSERT INTO docs(title, body) VALUES ('hello', 'world');",
        )
        .expect("fts5 virtual table");
        let matched: i64 = conn
            .query_row(
                "SELECT count(*) FROM docs WHERE docs MATCH 'world';",
                [],
                |row| row.get(0),
            )
            .expect("fts5 query");
        assert_eq!(matched, 1);
    }
}
