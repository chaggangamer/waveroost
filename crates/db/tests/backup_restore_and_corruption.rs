//! Backup/restore and corruption-path proof (S5 hardening).
//!
//! ER-4 contract: migrations NEVER auto-wipe; a WAL-consistent backup set
//! (`db` + `-wal` + `-shm`) is taken automatically iff migrations are
//! pending; on any open failure the app shell enters safe mode
//! (read-only, user data untouched).
//!
//! This file proves, against the CURRENT latest migration (0010):
//!   1. the pre-migration backup set is still taken when a v9 database
//!      migrates, INCLUDING a dirty WAL sidecar (the writer connection is
//!      still open, so committed frames sit in the WAL — the copy-while-
//!      open pattern the backup policy itself uses);
//!   2. a RESTORE of that backup set re-opens cleanly through `Db::open`,
//!      re-applies the pending migration, and the pre-migration data
//!      survives — the whole point of ER-4;
//!   3. a corrupt database file (garbage header, or a truncated real
//!      database) makes `Db::open` return an Err with a non-empty
//!      message — never a panic — which is exactly what lib.rs maps into
//!      ER-4 safe mode (`Err(err) => AppState::safe_mode(format!("{err}"))`,
//!      src-tauri/src/lib.rs), and the UI renders it on the read-only
//!      safe-mode screen (`data-testid="safe-mode"`, src/App.tsx).
//!
//! Temp dirs only — the real library database in the app-data profile is
//! never touched.

use std::path::{Path, PathBuf};

use op_db::{Db, MIGRATIONS};
use rusqlite::Connection;

/// Per-test temp dir, following the crate's existing naming convention.
fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("op-db-bkp-{label}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// Builds a realistic pre-migration (v9) database: settings volume, one
/// saved link, one video playlist with two dense entries. Returns the
/// connection STILL OPEN so the caller controls when (or whether) the WAL
/// is checkpointed.
fn open_v9_database_with_data(db_path: &Path) -> Connection {
    let conn = Connection::open(db_path).expect("raw db");
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    for migration in MIGRATIONS.iter().filter(|m| m.version <= 9) {
        conn.execute_batch(migration.sql).unwrap();
        conn.pragma_update(None, "user_version", migration.version)
            .unwrap();
    }
    conn.execute_batch(
        "INSERT INTO settings (key, value) VALUES ('volume', '0.75');
         INSERT INTO links (id, url, video_id, title, date_added)
             VALUES (42, 'https://www.youtube.com/watch?v=oAVhUAaVCVQ', 'oAVhUAaVCVQ', 'First', 1),
                    (43, 'https://www.youtube.com/watch?v=dQw4w9WgXcQ', 'dQw4w9WgXcQ', 'Second', 2);
         INSERT INTO video_playlists (id, name, date_added) VALUES (5, 'Mix', 3);
         INSERT INTO video_playlist_entries (playlist_id, link_id, position, date_added)
             VALUES (5, 42, 0, 4), (5, 43, 1, 5);",
    )
    .expect("v9 data");
    conn
}

/// Copies the backup set matching `library.db.backup-*` in `dir` back over
/// the live `library.db` files. Only used by tests on temp-dir data. This
/// test takes exactly ONE backup set, so every matching file belongs to it;
/// each sidecar maps back to its live name (`-wal` / `-shm`).
fn restore_backup_set(dir: &Path, live_name: &str) {
    let mut restored = 0;
    for entry in std::fs::read_dir(dir).expect("read dir").flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(rest) = name.strip_prefix(&format!("{live_name}.backup-")) else {
            continue;
        };
        let suffix = if let Some(stamp) = rest.strip_suffix("-wal") {
            assert!(
                stamp.chars().all(|c| c.is_ascii_digit()),
                "unexpected backup sidecar {name}"
            );
            "-wal"
        } else if let Some(stamp) = rest.strip_suffix("-shm") {
            assert!(
                stamp.chars().all(|c| c.is_ascii_digit()),
                "unexpected backup sidecar {name}"
            );
            "-shm"
        } else {
            assert!(
                rest.chars().all(|c| c.is_ascii_digit()),
                "unexpected backup file {name}"
            );
            ""
        };
        std::fs::copy(entry.path(), dir.join(format!("{live_name}{suffix}")))
            .expect("restore backup file");
        restored += 1;
    }
    assert!(restored >= 1, "at least the main backup file must exist");
}

#[test]
fn backup_set_taken_before_v10_migration_and_restore_reopens_cleanly() {
    let dir = temp_dir("backup-restore");
    let db_path = dir.join("library.db");

    // The v9 writer stays open: its committed frames sit in the WAL when
    // Db::open takes the pre-migration backup — the realistic unclean-exit
    // scenario the backup policy exists for.
    let v9_conn = open_v9_database_with_data(&db_path);

    let db = Db::open(&db_path).expect("open migrates v9 -> latest");
    let version: i64 = db
        .conn()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, MIGRATIONS.last().unwrap().version);
    drop(db);
    drop(v9_conn); // clean close of the writer; restore is file-level

    // The backup set was taken with 0010 pending, including the sidecars.
    let backup_names: Vec<String> = std::fs::read_dir(&dir)
        .expect("read dir")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.contains("library.db.backup-"))
        .collect();
    let main_backup = backup_names.iter().any(|n| {
        n.starts_with("library.db.backup-") && !n.ends_with("-wal") && !n.ends_with("-shm")
    });
    assert!(
        main_backup,
        "main backup file must exist, got {backup_names:?}"
    );
    let restored_wal = backup_names
        .iter()
        .any(|n| n.starts_with("library.db.backup-") && n.ends_with("-wal"));
    assert!(
        restored_wal,
        "a WAL-consistent set includes the -wal sidecar, got {backup_names:?}"
    );

    // RESTORE: wipe the live files, copy the backup set back. The restored
    // database is again a v9 database (possibly with a dirty WAL) — the
    // ER-4 promise is that it re-opens cleanly and the migration re-runs.
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(dir.join(format!("library.db{suffix}")));
    }
    restore_backup_set(&dir, "library.db");

    let reopened = Db::open(&db_path).expect("restored backup re-opens cleanly");
    let version: i64 = reopened
        .conn()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(
        version,
        MIGRATIONS.last().unwrap().version,
        "the pending migration re-applies on the restored set"
    );

    // Pre-migration data survives the whole round trip.
    let volume: String = reopened
        .conn()
        .query_row("SELECT value FROM settings WHERE key = 'volume'", [], |r| {
            r.get(0)
        })
        .expect("volume survives restore");
    assert_eq!(volume, "0.75");
    let mut stmt = reopened
        .conn()
        .prepare(
            "SELECT link_id, position FROM video_playlist_entries
             WHERE playlist_id = 5 ORDER BY position",
        )
        .expect("entries statement");
    let entries: Vec<(i64, i64)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("entries query")
        .collect::<Result<Vec<_>, _>>()
        .expect("entries rows");
    assert_eq!(
        entries,
        vec![(42, 0), (43, 1)],
        "v9 entries survive restore"
    );
    let integrity: String = reopened
        .conn()
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");

    let _ = std::fs::remove_dir_all(&dir);
}

/// A file that is not a SQLite database at all must produce a clear Err —
/// never a panic — so the shell's generic `Err(err) => safe_mode` branch
/// engages (ER-4 read-only degradation).
#[test]
fn garbage_header_file_fails_open_without_panicking() {
    let dir = temp_dir("garbage");
    let db_path = dir.join("library.db");
    std::fs::write(
        &db_path,
        b"this is definitely not a SQLite database header, just text padding....",
    )
    .expect("garbage file");

    let err = match Db::open(&db_path) {
        Ok(_) => panic!("a garbage header must fail to open; safe mode would never engage"),
        Err(err) => err,
    };
    let message = err.to_string();
    assert!(!message.is_empty(), "safe mode needs a presentable message");
    assert!(
        message.contains("database"),
        "the message must name the database problem for the safe-mode screen, got: {message}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A truncated real database (header intact, pages missing — the classic
/// partial-write disk failure) must fail open the same way: Err, no panic,
/// non-empty message, safe mode engages.
#[test]
fn truncated_database_fails_open_without_panicking() {
    let dir = temp_dir("truncated");
    let db_path = dir.join("library.db");
    {
        let db = Db::open(&db_path).expect("first open creates a valid database");
        db.conn()
            .execute(
                "INSERT INTO settings (key, value) VALUES ('volume', '0.5')",
                [],
            )
            .expect("seed");
    } // drop = clean close, so the truncation is of a consistent file

    let bytes = std::fs::read(&db_path).expect("read db");
    assert!(bytes.len() > 512, "fixture must have real content to cut");
    std::fs::write(&db_path, &bytes[..bytes.len() / 2]).expect("truncate db file");

    let err = match Db::open(&db_path) {
        Ok(_) => panic!("a truncated database must fail to open; safe mode would never engage"),
        Err(err) => err,
    };
    let message = err.to_string();
    assert!(!message.is_empty(), "safe mode needs a presentable message");
    assert!(
        message.contains("database")
            || message.contains("malformed")
            || message.contains("corrupt"),
        "the message must describe the corruption, got: {message}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
