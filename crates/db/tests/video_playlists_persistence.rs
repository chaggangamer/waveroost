//! Persistence proof (Package C, P5): video playlists and their entries —
//! plus the settings rows the video prefs depend on — survive both a clean
//! reopen and an unclean exit (process killed with the WAL left dirty).
//!
//! The unclean variant snapshots `db` + `-wal` + `-shm` WHILE the writer
//! connection is still open (committed frames are still sitting in the WAL
//! — the tiny data never reaches the auto-checkpoint threshold), so the
//! reopened database sees exactly what a crashed process left behind. The
//! same copy-while-open pattern op-db's own pre-migration backup uses.
//!
//! Temp dirs only — the real library database in the app-data profile is
//! never touched.

use std::path::{Path, PathBuf};

use op_db::{Db, MIGRATIONS};

/// Per-test temp dir, following the crate's existing naming convention.
fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("op-db-vplist-{label}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// Copies the WAL-consistent set (`db` + `-wal` + `-shm`, whichever exist)
/// from `db_path` into `to_dir` — a crash snapshot taken while a connection
/// is open, exactly like `backup_files`.
fn copy_db_set(db_path: &Path, to_dir: &Path) {
    std::fs::create_dir_all(to_dir).expect("snapshot dir");
    let file_name = db_path.file_name().expect("db file name").to_os_string();
    for suffix in ["", "-wal", "-shm"] {
        let source = PathBuf::from(format!("{}{suffix}", db_path.to_string_lossy()));
        if source.exists() {
            let mut target_name = file_name.clone();
            target_name.push(suffix);
            std::fs::copy(&source, to_dir.join(target_name)).expect("copy db set file");
        }
    }
}

/// Fills a freshly-migrated database with the data the video surface owns:
/// one settings row (the video prefs shape), two saved links, one video
/// playlist, and two dense entries.
fn seed(db: &Db) {
    db.conn()
        .execute(
            "INSERT INTO settings (key, value) VALUES ('video.volume', '0.5')",
            [],
        )
        .expect("seed settings");
    db.conn()
        .execute(
            "INSERT INTO links (id, url, video_id, title, date_added)
             VALUES (42, 'https://www.youtube.com/watch?v=oAVhUAaVCVQ', 'oAVhUAaVCVQ', 'First', 1),
                    (43, 'https://www.youtube.com/watch?v=dQw4w9WgXcQ', 'dQw4w9WgXcQ', 'Second', 2)",
            [],
        )
        .expect("seed links");
    db.conn()
        .execute(
            "INSERT INTO video_playlists (id, name, date_added) VALUES (5, 'Mix', 3)",
            [],
        )
        .expect("seed playlist");
    db.conn()
        .execute(
            "INSERT INTO video_playlist_entries (playlist_id, kind, link_id, position, date_added)
             VALUES (5, 'youtube', 42, 0, 4), (5, 'youtube', 43, 1, 5)",
            [],
        )
        .expect("seed entries");
}

/// Asserts the full expected state on an opened database.
fn assert_state(db: &Db) {
    let version: i64 = db
        .conn()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("user_version");
    assert_eq!(version, MIGRATIONS[MIGRATIONS.len() - 1].version);

    let applied: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .expect("schema_migrations count");
    assert_eq!(applied as usize, MIGRATIONS.len());

    let integrity: String = db
        .conn()
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .expect("integrity check");
    assert_eq!(integrity, "ok");

    let setting: String = db
        .conn()
        .query_row(
            "SELECT value FROM settings WHERE key = 'video.volume'",
            [],
            |row| row.get(0),
        )
        .expect("video.volume survives");
    assert_eq!(setting, "0.5");

    let links: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM links", [], |row| row.get(0))
        .expect("links count");
    assert_eq!(links, 2);

    let name: String = db
        .conn()
        .query_row("SELECT name FROM video_playlists WHERE id = 5", [], |row| {
            row.get(0)
        })
        .expect("playlist row");
    assert_eq!(name, "Mix");

    let mut stmt = db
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
    assert_eq!(entries, vec![(42, 0), (43, 1)], "dense positions intact");
}

#[test]
fn video_playlists_persist_across_a_clean_reopen() {
    let dir = temp_dir("reopen");
    let db_path = dir.join("library.db");
    {
        let db = Db::open(&db_path).expect("first open (creates + migrates)");
        seed(&db);
    } // drop = clean close (SQLite checkpoints the WAL on last close)

    let reopened = Db::open(&db_path).expect("reopen");
    assert_state(&reopened);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn video_playlists_survive_an_unclean_exit_with_a_dirty_wal() {
    let dir = temp_dir("crash");
    let snapshot_dir = dir.join("crash-snapshot");
    let db_path = dir.join("library.db");

    // The process is "alive" here: the writer connection stays OPEN while
    // the crash snapshot is taken, so committed frames are still in the WAL.
    let db = Db::open(&db_path).expect("open");
    seed(&db);
    copy_db_set(&db_path, &snapshot_dir);

    // The snapshot really is dirty: the WAL sidecar carries the committed
    // frames (a clean close would have checkpointed and deleted it).
    let wal = std::fs::read(snapshot_dir.join("library.db-wal")).expect("snapshot wal");
    assert!(!wal.is_empty(), "the WAL must be non-empty for this proof");

    // "Crash": everything is dropped without any explicit checkpoint of the
    // snapshot; the reopened database recovers from the copied WAL alone.
    drop(db);
    drop(wal);

    let reopened = Db::open(&snapshot_dir.join("library.db")).expect("reopen after crash");
    assert_state(&reopened);

    let _ = std::fs::remove_dir_all(&dir);
}
