use std::sync::atomic::{AtomicI64, Ordering};

use aw_core::sqlite::{
    CURRENT_SCHEMA_VERSION, MAX_MIGRATION_BACKUPS, Migration, SqliteError,
    open_and_migrate_daemon_db, open_and_migrate_with_migrations, open_wal_database,
};
use aw_core::{Clock, SystemClock};
use chrono::{DateTime, TimeZone, Utc};
use tempfile::TempDir;

#[derive(Debug)]
struct SteppingClock {
    epoch_secs: AtomicI64,
}

impl SteppingClock {
    fn new(start_secs: i64) -> Self {
        Self {
            epoch_secs: AtomicI64::new(start_secs),
        }
    }

    fn advance(&self, secs: i64) {
        self.epoch_secs.fetch_add(secs, Ordering::SeqCst);
    }
}

impl Clock for SteppingClock {
    fn now(&self) -> DateTime<Utc> {
        Utc.timestamp_opt(self.epoch_secs.load(Ordering::SeqCst), 0)
            .single()
            .expect("valid timestamp")
    }
}

#[test]
fn fresh_daemon_db_migrates_to_current_version_and_seeds_five_statuses() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("daemon.sqlite");
    let backup_dir = dir.path().join("backups");

    let conn = open_and_migrate_daemon_db(&db_path, &backup_dir, &SystemClock)
        .expect("migrate fresh daemon db");

    let user_version: u32 = conn
        .query_row("PRAGMA user_version;", [], |row| row.get(0))
        .expect("query user_version");
    assert_eq!(user_version, CURRENT_SCHEMA_VERSION);

    let journal_mode: String = conn
        .query_row("PRAGMA journal_mode;", [], |row| row.get(0))
        .expect("query journal_mode");
    assert_eq!(journal_mode.to_ascii_lowercase(), "wal");

    let mut stmt = conn
        .prepare("SELECT key, category FROM issue_statuses ORDER BY position ASC")
        .expect("prepare status query");
    let statuses: Vec<(String, String)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("map statuses")
        .map(|r| r.expect("status row"))
        .collect();

    assert_eq!(
        statuses,
        vec![
            ("backlog".to_string(), "unstarted".to_string()),
            ("todo".to_string(), "unstarted".to_string()),
            ("in_progress".to_string(), "started".to_string()),
            ("done".to_string(), "done".to_string()),
            ("canceled".to_string(), "canceled".to_string()),
        ]
    );

    // Reopening an already up-to-date database creates no new backups.
    drop(stmt);
    drop(conn);
    let backups_before: usize = if backup_dir.exists() {
        std::fs::read_dir(&backup_dir).unwrap().count()
    } else {
        0
    };
    let _reopened = open_and_migrate_daemon_db(&db_path, &backup_dir, &SystemClock)
        .expect("reopen up-to-date db");
    let backups_after: usize = if backup_dir.exists() {
        std::fs::read_dir(&backup_dir).unwrap().count()
    } else {
        0
    };
    assert_eq!(
        backups_before, backups_after,
        "idempotent reopen must not create redundant backups"
    );
}

#[test]
fn schema_bumps_create_valid_vacuum_into_backups_and_prune_to_last_five() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("daemon.sqlite");
    let backup_dir = dir.path().join("backups");
    let clock = SteppingClock::new(1_700_000_000);

    let all_migrations = [
        Migration {
            version: 1,
            name: "create_items",
            sql: "CREATE TABLE items (id INTEGER PRIMARY KEY, val TEXT NOT NULL);
                  INSERT INTO items (id, val) VALUES (1, 'v1-data');",
        },
        Migration {
            version: 2,
            name: "add_v2",
            sql: "INSERT INTO items (id, val) VALUES (2, 'v2-data');",
        },
        Migration {
            version: 3,
            name: "add_v3",
            sql: "INSERT INTO items (id, val) VALUES (3, 'v3-data');",
        },
        Migration {
            version: 4,
            name: "add_v4",
            sql: "INSERT INTO items (id, val) VALUES (4, 'v4-data');",
        },
        Migration {
            version: 5,
            name: "add_v5",
            sql: "INSERT INTO items (id, val) VALUES (5, 'v5-data');",
        },
        Migration {
            version: 6,
            name: "add_v6",
            sql: "INSERT INTO items (id, val) VALUES (6, 'v6-data');",
        },
        Migration {
            version: 7,
            name: "add_v7",
            sql: "INSERT INTO items (id, val) VALUES (7, 'v7-data');",
        },
    ];

    // Step through 7 schema-bumping opens (0->1, 1->2, ..., 6->7).
    for target_len in 1..=all_migrations.len() {
        clock.advance(60);
        let conn = open_and_migrate_with_migrations(
            &db_path,
            &backup_dir,
            &all_migrations[..target_len],
            &clock,
        )
        .expect("step migration");
        let v: u32 = conn
            .query_row("PRAGMA user_version;", [], |row| row.get(0))
            .unwrap();
        assert_eq!(v, target_len as u32);
    }

    let mut backups: Vec<std::path::PathBuf> = std::fs::read_dir(&backup_dir)
        .expect("read backups dir")
        .map(|e| e.unwrap().path())
        .collect();
    backups.sort();

    assert_eq!(
        backups.len(),
        MAX_MIGRATION_BACKUPS,
        "backups must be pruned to retain only the last {MAX_MIGRATION_BACKUPS}: {backups:?}"
    );
    assert_eq!(MAX_MIGRATION_BACKUPS, 5);

    // The newest backup was taken right before migrating v6 -> v7, so it must be a valid
    // standalone SQLite database at user_version = 6 containing items 1..=6 (and NOT 7).
    let newest_backup = backups.last().expect("newest backup");
    let backup_conn = open_wal_database(newest_backup).expect("open vacuum backup");
    let backup_ver: u32 = backup_conn
        .query_row("PRAGMA user_version;", [], |row| row.get(0))
        .unwrap();
    assert_eq!(backup_ver, 6);
    let count: i64 = backup_conn
        .query_row("SELECT count(*) FROM items;", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 6);
}

#[test]
fn fails_closed_when_database_schema_version_is_newer_than_binary() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("daemon.sqlite");
    let backup_dir = dir.path().join("backups");

    // Simulate a newer binary that upgraded the database to CURRENT_SCHEMA_VERSION + 3.
    let conn = open_wal_database(&db_path).expect("open raw db");
    let future_version = CURRENT_SCHEMA_VERSION + 3;
    conn.execute_batch(&format!(
        "CREATE TABLE sentinel (v INTEGER);
         INSERT INTO sentinel VALUES (42);
         PRAGMA user_version = {future_version};"
    ))
    .expect("set future schema version");
    drop(conn);

    let err = open_and_migrate_daemon_db(&db_path, &backup_dir, &SystemClock)
        .expect_err("must fail closed on newer DB schema");

    match err {
        SqliteError::SchemaVersionTooNew {
            db_version,
            binary_version,
        } => {
            assert_eq!(db_version, future_version);
            assert_eq!(binary_version, CURRENT_SCHEMA_VERSION);
        }
        other => panic!("expected SchemaVersionTooNew, got {other:?}"),
    }

    // Verify DB was not modified and no backup was created.
    assert!(
        !backup_dir.exists() || std::fs::read_dir(&backup_dir).unwrap().next().is_none(),
        "failed downgrade boot must not mutate backup directory"
    );
    let verify_conn = open_wal_database(&db_path).unwrap();
    let v: u32 = verify_conn
        .query_row("PRAGMA user_version;", [], |row| row.get(0))
        .unwrap();
    assert_eq!(v, future_version);
}

#[test]
fn failed_migration_rolls_back_transactionally_without_advancing_schema_version() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("daemon.sqlite");
    let backup_dir = dir.path().join("backups");

    let migrations = [
        Migration {
            version: 1,
            name: "valid_v1",
            sql: "CREATE TABLE t1 (id INTEGER PRIMARY KEY);",
        },
        Migration {
            version: 2,
            name: "broken_v2",
            sql: "CREATE TABLE t2 (id INTEGER PRIMARY KEY);
                  THIS IS INVALID SQL;",
        },
    ];

    let err = open_and_migrate_with_migrations(&db_path, &backup_dir, &migrations, &SystemClock)
        .expect_err("broken migration should fail");
    assert!(matches!(err, SqliteError::MigrationFailed { version: 2, .. }));

    // Version 1 committed, version 2 rolled back cleanly (t2 must NOT exist, user_version == 1).
    let conn = open_wal_database(&db_path).unwrap();
    let v: u32 = conn
        .query_row("PRAGMA user_version;", [], |row| row.get(0))
        .unwrap();
    assert_eq!(v, 1);
    let t2_exists: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 't2';",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(t2_exists, 0);
}
