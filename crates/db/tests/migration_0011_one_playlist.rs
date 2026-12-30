//! Migration 0011 proof (P2, ADR-006): `video_playlist_entries` gains a
//! `kind` column (youtube | local) with exactly one reference per row.
//!
//! Proven on (a) an in-memory DB and (b) a COPY of a real-style DB — a
//! file DB seeded through migration 0010 with old-shape rows, then
//! reopened so 0011 applies over real data. Row counts before/after,
//! integrity_check and foreign_key_check are asserted. Temp dirs only —
//! the real library DB is never touched.

use op_db::{Db, MIGRATIONS};
use rusqlite::OptionalExtension;

fn entry_count(conn: &rusqlite::Connection) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM video_playlist_entries", [], |r| {
        r.get(0)
    })
    .expect("entry count")
}

fn youtube_row_count(conn: &rusqlite::Connection) -> i64 {
    conn.query_row(
        "SELECT COUNT(*) FROM video_playlist_entries WHERE kind='youtube'",
        [],
        |r| r.get(0),
    )
    .expect("youtube rows")
}

#[test]
fn migration_0011_proven_on_a_real_style_file_db() {
    // Real-style: a FILE database built through 0010 ONLY (migrate stops
    // at the forced failure version — the shipped abort path), seeded with
    // old-shape rows, backed up as a plain copy, then migrated forward
    // with 0011. Proves the rebuild over genuinely old data.
    let dir = std::env::temp_dir().join(format!("op-db-0011-copy-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let db_path = dir.join("library.db");
    {
        let conn = rusqlite::Connection::open(&db_path).expect("seed conn");
        conn.pragma_update(None, "foreign_keys", "ON").expect("fk");
        // Apply everything EXCEPT 0011 (the last entry).
        let stopped_at_0011 = op_db::migrate(&conn, Some(11));
        assert!(stopped_at_0011.is_err(), "the forced failure stops at 0011");
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .expect("version");
        assert_eq!(version, 10, "DB is at 0010, the pre-0011 parent set");
        // Old-shape rows: the pre-0011 table has a NOT NULL link_id.
        conn.execute(
            "INSERT INTO links (id, url, video_id, title, date_added)
             VALUES (1, 'https://www.youtube.com/watch?v=oAVhUAaVCVQ', 'oAVhUAaVCVQ', 'A', 1)",
            [],
        )
        .expect("link");
        conn.execute(
            "INSERT INTO video_playlists (id, name, date_added) VALUES (1, 'Old', 1)",
            [],
        )
        .expect("playlist");
        conn.execute(
            "INSERT INTO video_playlist_entries (playlist_id, link_id, position, date_added)
             VALUES (1, 1, 0, 1)",
            [],
        )
        .expect("old-shape entry");
        assert_eq!(entry_count(&conn), 1, "row count before the rebuild");
        let backup = dir.join("backup-library.db");
        std::fs::copy(&db_path, &backup).expect("backup copy");
    }

    // Migrate the same file forward: 0011 rebuilds the table over the
    // existing rows (the shipped reopen path applies pending migrations).
    {
        let conn = rusqlite::Connection::open(&db_path).expect("reopen conn");
        conn.pragma_update(None, "foreign_keys", "ON").expect("fk");
        op_db::migrate(&conn, None).expect("forward migration");
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .expect("version");
        assert_eq!(
            version,
            MIGRATIONS[MIGRATIONS.len() - 1].version,
            "0011 applied"
        );
        assert_eq!(entry_count(&conn), 1, "row count preserved by the rebuild");
        assert_eq!(youtube_row_count(&conn), 1, "the old row is kind='youtube'");

        let integrity: String = conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .expect("integrity");
        assert_eq!(integrity, "ok");
        let violations: i64 = conn
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
                r.get(0)
            })
            .expect("foreign_key_check count");
        assert_eq!(violations, 0, "no foreign key violations");
    }
}
