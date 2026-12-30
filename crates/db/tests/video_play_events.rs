//! Migration 0010 (Package C, task 7): a play-events table for saved-link
//! videos — `video_play_events` — mirroring the music play-history posture
//! of migration 0007. Append-only: migrations 1-9 are untouched.
//!
//! The proof: a real-style v9 database with a saved link upgrades cleanly
//! through `Db::open` (the reopen path), old data survives verbatim, the
//! new table is usable (repeat plays are separate rows, newest first), and
//! events cascade when their link is deleted. Temp dirs only.

use op_db::{Db, MIGRATIONS};
use rusqlite::Connection;

#[test]
fn video_play_events_migration_preserves_version_nine_data() {
    let dir = std::env::temp_dir().join(format!("op-db-v10-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let db_path = dir.join("library.db");

    {
        // A v9 database: every migration up to 0009 applied by hand, one
        // saved link present.
        let conn = Connection::open(&db_path).expect("raw db");
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        for migration in MIGRATIONS.iter().filter(|m| m.version <= 9) {
            conn.execute_batch(migration.sql).unwrap();
            conn.pragma_update(None, "user_version", migration.version)
                .unwrap();
        }
        conn.execute(
            "INSERT INTO links (id, url, video_id, title, date_added)
             VALUES (10, 'https://www.youtube.com/watch?v=oAVhUAaVCVQ', 'oAVhUAaVCVQ', 'Kept', 2)",
            [],
        )
        .unwrap();
    }

    // Reopen: the pending 0010 migration applies through the public path.
    let db = Db::open(&db_path).expect("open migrates v9 -> latest");
    let conn = db.conn();
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, MIGRATIONS.last().unwrap().version);

    // Old data survives verbatim.
    let title: String = conn
        .query_row("SELECT title FROM links WHERE id = 10", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(title, "Kept");

    // The new table is usable: repeat plays are separate rows, newest
    // first reads back in played order.
    conn.execute(
        "INSERT INTO video_play_events (link_id, played_at) VALUES (10, 100)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO video_play_events (link_id, played_at) VALUES (10, 200)",
        [],
    )
    .unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT link_id, played_at FROM video_play_events ORDER BY played_at DESC, id DESC",
        )
        .unwrap();
    let rows: Vec<(i64, i64)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(rows, vec![(10, 200), (10, 100)]);

    // Events cascade with their link.
    conn.execute("DELETE FROM links WHERE id = 10", []).unwrap();
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM video_play_events", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 0, "play events cascade with their link");

    let _ = std::fs::remove_dir_all(&dir);
}
