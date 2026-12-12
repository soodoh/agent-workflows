use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::{Connection, TransactionBehavior};
use thiserror::Error;

use crate::Clock;

pub const CURRENT_SCHEMA_VERSION: u32 = 1;
pub const MAX_MIGRATION_BACKUPS: usize = 5;

static BACKUP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy)]
pub struct Migration {
    pub version: u32,
    pub name: &'static str,
    pub sql: &'static str,
}

#[derive(Debug, Error)]
pub enum SqliteError {
    #[error("failed to create sqlite directory {path}: {source}")]
    CreateDir {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("sqlite I/O error at {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "database schema version {db_version} is newer than this binary's supported schema version {binary_version}; refusing to boot older binary against newer schema"
    )]
    SchemaVersionTooNew {
        db_version: u32,
        binary_version: u32,
    },
    #[error("invalid migration sequence: {0}")]
    InvalidMigrationSequence(String),
    #[error("pre-migration VACUUM INTO backup to {path} failed: {source}")]
    BackupFailed {
        path: String,
        #[source]
        source: rusqlite::Error,
    },
    #[error("migration v{version} ({name}) failed: {source}")]
    MigrationFailed {
        version: u32,
        name: String,
        #[source]
        source: rusqlite::Error,
    },
    #[error("sqlite error: {0}")]
    Rusqlite(#[from] rusqlite::Error),
}

/// Forward-only Daemon SQLite migrations.
pub const DAEMON_MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    name: "local_tracker_v1",
    sql: MIGRATION_0001_LOCAL_TRACKER,
}];

const MIGRATION_0001_LOCAL_TRACKER: &str = r#"
CREATE TABLE local_tracker_projects (
    project_id TEXT PRIMARY KEY,
    prefix TEXT NOT NULL UNIQUE,
    issue_counter INTEGER NOT NULL DEFAULT 0 CHECK (issue_counter >= 0),
    created_at TEXT NOT NULL
);

CREATE TABLE issue_statuses (
    key TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    category TEXT NOT NULL CHECK (category IN ('unstarted', 'started', 'done', 'canceled')),
    color TEXT,
    position INTEGER NOT NULL,
    is_system INTEGER NOT NULL DEFAULT 0
);

INSERT INTO issue_statuses (key, name, category, color, position, is_system) VALUES
    ('backlog',     'Backlog',     'unstarted', '#6b7280', 0, 1),
    ('todo',        'Todo',        'unstarted', '#3b82f6', 1, 1),
    ('in_progress', 'In Progress', 'started',   '#f59e0b', 2, 1),
    ('done',        'Done',        'done',      '#22c55e', 3, 1),
    ('canceled',    'Canceled',    'canceled',  '#ef4444', 4, 1);

CREATE TABLE issues (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES local_tracker_projects(project_id) ON DELETE CASCADE,
    number INTEGER NOT NULL CHECK (number > 0),
    issue_key TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    description_md TEXT NOT NULL DEFAULT '',
    status_key TEXT NOT NULL REFERENCES issue_statuses(key),
    priority TEXT NOT NULL DEFAULT 'none' CHECK (priority IN ('none', 'low', 'medium', 'high', 'urgent')),
    author_kind TEXT NOT NULL CHECK (author_kind IN ('human', 'agent', 'system')),
    author_handle TEXT NOT NULL,
    assignee_kind TEXT CHECK (assignee_kind IS NULL OR assignee_kind IN ('human', 'agent', 'system')),
    assignee_handle TEXT,
    parent_id TEXT REFERENCES issues(id) ON DELETE SET NULL,
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision > 0),
    started_at TEXT,
    completed_at TEXT,
    canceled_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(project_id, number)
);

CREATE INDEX idx_issues_project_status ON issues(project_id, status_key);
CREATE INDEX idx_issues_project_parent ON issues(project_id, parent_id);
CREATE INDEX idx_issues_project_number ON issues(project_id, number);

CREATE TABLE issue_workflow_roles (
    issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
    role TEXT NOT NULL CHECK (role IN (
        'needs-triage',
        'needs-info',
        'ready-for-agent',
        'ready-for-human',
        'agent-working',
        'agent-waiting',
        'wontfix'
    )),
    set_by_kind TEXT NOT NULL CHECK (set_by_kind IN ('human', 'agent', 'system')),
    set_by_handle TEXT NOT NULL,
    set_at TEXT NOT NULL,
    PRIMARY KEY (issue_id, role)
);

CREATE INDEX idx_issue_workflow_roles_role ON issue_workflow_roles(role, issue_id);

CREATE TABLE issue_labels (
    issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    PRIMARY KEY (issue_id, label)
);

CREATE INDEX idx_issue_labels_label ON issue_labels(label, issue_id);

CREATE TABLE issue_blockers (
    issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
    blocker_issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
    created_at TEXT NOT NULL,
    PRIMARY KEY (issue_id, blocker_issue_id),
    CHECK (issue_id <> blocker_issue_id)
);

CREATE INDEX idx_issue_blockers_blocker ON issue_blockers(blocker_issue_id, issue_id);

CREATE TABLE issue_comments (
    id TEXT PRIMARY KEY,
    issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
    parent_comment_id TEXT REFERENCES issue_comments(id) ON DELETE SET NULL,
    author_kind TEXT NOT NULL CHECK (author_kind IN ('human', 'agent', 'system')),
    author_handle TEXT NOT NULL,
    edited_by_handle TEXT,
    edited_by_other INTEGER NOT NULL DEFAULT 0 CHECK (edited_by_other IN (0, 1)),
    body_md TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX idx_issue_comments_issue ON issue_comments(issue_id, created_at);

CREATE TABLE tracker_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id TEXT NOT NULL,
    event_type TEXT NOT NULL,
    issue_key TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX idx_tracker_events_project_seq ON tracker_events(project_id, seq);

CREATE VIRTUAL TABLE issues_fts USING fts5(
    issue_key,
    title,
    description_md,
    content='issues',
    content_rowid='rowid'
);

CREATE TRIGGER issues_fts_ai AFTER INSERT ON issues BEGIN
    INSERT INTO issues_fts(rowid, issue_key, title, description_md)
    VALUES (new.rowid, new.issue_key, new.title, new.description_md);
END;

CREATE TRIGGER issues_fts_ad AFTER DELETE ON issues BEGIN
    INSERT INTO issues_fts(issues_fts, rowid, issue_key, title, description_md)
    VALUES ('delete', old.rowid, old.issue_key, old.title, old.description_md);
END;

CREATE TRIGGER issues_fts_au AFTER UPDATE OF issue_key, title, description_md ON issues BEGIN
    INSERT INTO issues_fts(issues_fts, rowid, issue_key, title, description_md)
    VALUES ('delete', old.rowid, old.issue_key, old.title, old.description_md);
    INSERT INTO issues_fts(rowid, issue_key, title, description_md)
    VALUES (new.rowid, new.issue_key, new.title, new.description_md);
END;
"#;

/// Opens a bundled SQLite database on disk configured with mandatory WAL concurrency pragmas:
/// `journal_mode = WAL`, `synchronous = NORMAL`, `foreign_keys = ON`, `busy_timeout = 5000`.
pub fn open_wal_database(path: &Path) -> Result<Connection, SqliteError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| SqliteError::CreateDir {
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

/// Opens the Daemon SQLite WAL database, refuses to boot if the DB schema is newer than
/// [`CURRENT_SCHEMA_VERSION`], writes a `VACUUM INTO` pre-migration backup under `backup_dir`
/// (retaining the last [`MAX_MIGRATION_BACKUPS`] backups) before any schema bump, and runs
/// pending forward-only transactional migrations.
pub fn open_and_migrate_daemon_db(
    db_path: &Path,
    backup_dir: &Path,
    clock: &dyn Clock,
) -> Result<Connection, SqliteError> {
    open_and_migrate_with_migrations(db_path, backup_dir, DAEMON_MIGRATIONS, clock)
}

/// Opens a SQLite WAL database and runs the provided forward-only migration sequence with
/// downgrade refusal and pre-migration `VACUUM INTO` backup pruning.
pub fn open_and_migrate_with_migrations(
    db_path: &Path,
    backup_dir: &Path,
    migrations: &[Migration],
    clock: &dyn Clock,
) -> Result<Connection, SqliteError> {
    // Validate strictly contiguous 1..=N migration versions.
    for (idx, m) in migrations.iter().enumerate() {
        let expected = (idx + 1) as u32;
        if m.version != expected {
            return Err(SqliteError::InvalidMigrationSequence(format!(
                "expected migration version {expected}, found {} ({})",
                m.version, m.name
            )));
        }
    }

    let latest_version = migrations.last().map(|m| m.version).unwrap_or(0);
    let mut conn = open_wal_database(db_path)?;

    let current_version: u32 = conn.query_row("PRAGMA user_version;", [], |row| row.get(0))?;

    if current_version > latest_version {
        return Err(SqliteError::SchemaVersionTooNew {
            db_version: current_version,
            binary_version: latest_version,
        });
    }

    if current_version == latest_version {
        return Ok(conn);
    }

    // Before applying any schema-bumping migrations, take a consistent VACUUM INTO backup
    // and prune older backups to keep the most recent 5 (ADR-0013).
    create_vacuum_backup(&conn, backup_dir, current_version, clock)?;
    prune_backups(backup_dir, MAX_MIGRATION_BACKUPS)?;

    for migration in migrations.iter().filter(|m| m.version > current_version) {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Err(source) = tx.execute_batch(migration.sql) {
            let _ = tx.rollback();
            return Err(SqliteError::MigrationFailed {
                version: migration.version,
                name: migration.name.to_string(),
                source,
            });
        }
        if let Err(source) = tx.execute_batch(&format!("PRAGMA user_version = {};", migration.version))
        {
            let _ = tx.rollback();
            return Err(SqliteError::MigrationFailed {
                version: migration.version,
                name: migration.name.to_string(),
                source,
            });
        }
        tx.commit().map_err(|source| SqliteError::MigrationFailed {
            version: migration.version,
            name: migration.name.to_string(),
            source,
        })?;
        tracing::info!(
            version = migration.version,
            name = migration.name,
            "applied Daemon SQLite schema migration"
        );
    }

    Ok(conn)
}

fn create_vacuum_backup(
    conn: &Connection,
    backup_dir: &Path,
    from_version: u32,
    clock: &dyn Clock,
) -> Result<PathBuf, SqliteError> {
    fs::create_dir_all(backup_dir).map_err(|source| SqliteError::CreateDir {
        path: backup_dir.display().to_string(),
        source,
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(backup_dir, fs::Permissions::from_mode(0o700));
    }

    let stamp = clock.now().format("%Y%m%dT%H%M%SZ");
    let seq = BACKUP_SEQ.fetch_add(1, Ordering::Relaxed);
    let filename = format!("daemon-{stamp}-s{seq:06}-v{from_version:04}.sqlite");
    let backup_path = backup_dir.join(filename);
    let backup_str = backup_path.to_string_lossy().into_owned();

    conn.execute("VACUUM INTO ?1", [&backup_str])
        .map_err(|source| SqliteError::BackupFailed {
            path: backup_str.clone(),
            source,
        })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&backup_path, fs::Permissions::from_mode(0o600));
    }

    tracing::info!(
        from_version,
        path = %backup_path.display(),
        "created pre-migration SQLite VACUUM INTO backup"
    );
    Ok(backup_path)
}

fn prune_backups(backup_dir: &Path, retain: usize) -> Result<(), SqliteError> {
    if !backup_dir.exists() {
        return Ok(());
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(backup_dir)
        .map_err(|source| SqliteError::Io {
            path: backup_dir.display().to_string(),
            source,
        })?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| name.starts_with("daemon-") && name.ends_with(".sqlite"))
        })
        .collect();

    entries.sort();
    if entries.len() > retain {
        let excess = entries.len() - retain;
        for old_path in entries.into_iter().take(excess) {
            fs::remove_file(&old_path).map_err(|source| SqliteError::Io {
                path: old_path.display().to_string(),
                source,
            })?;
        }
    }
    Ok(())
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
