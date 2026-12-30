//! Runtime-flow evidence at the storage layer: a REAL on-disk
//! SQLite database (WAL) scanned from the REAL fixture corpus, then
//! REOPENED — "restart preserves the library" — plus incremental rescan,
//! reparse-on-change, and cancellation behavior against real files.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use op_library::{count_tracks, page_tracks, scan_folder, ScanOptions};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio")
}

fn open_db(path: &std::path::Path) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open(path).expect("open real db");
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    op_db::migrate(&conn, None).expect("migrations");
    conn
}

fn scan(conn: &rusqlite::Connection, root: &PathBuf) -> op_library::ScanReport {
    scan_folder(
        conn,
        root,
        &art_cache(),
        &AtomicBool::new(false),
        |_| {},
        ScanOptions::default(),
    )
    .expect("scan succeeds")
    .report
}

#[test]
fn scan_persists_across_reopen_and_rescans_stay_incremental() {
    let dir = std::env::temp_dir().join(format!("op-lib-persist-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let db_path = dir.join("library.db");

    // First launch-equivalent: scan into a real file DB, then DROP the
    // connection (close) — exactly what an app restart does to the handle.
    {
        let conn = open_db(&db_path);
        let report = scan(&conn, &fixtures());
        assert_eq!(report.ingested, 16, "corpus ingested on first scan");
        assert_eq!(count_tracks(&conn).unwrap(), 16);
    }

    // Restart-equivalent: a brand-new connection sees the full library.
    let conn = open_db(&db_path);
    assert_eq!(count_tracks(&conn).unwrap(), 16, "library survives reopen");
    let page = page_tracks(&conn, 0, 200).unwrap();
    assert_eq!(page.items.len(), 16);
    assert!(
        page.items.iter().any(|t| t.title == "Café Ünïcode ♥"),
        "unicode metadata survived persistence"
    );

    // Unchanged rescan over real files: nothing re-parsed, no duplicates.
    let second = scan(&conn, &fixtures());
    assert_eq!(second.unchanged, 16);
    assert_eq!(second.ingested, 0);
    assert_eq!(count_tracks(&conn).unwrap(), 16);

    // Changed file: mtime bump forces a reparse; upsert keeps row count.
    let touched = dir.join("copied.mp3");
    std::fs::copy(fixtures().join("tagged_unicode.mp3"), &touched).unwrap();
    let first_copy = scan(&conn, &dir);
    assert_eq!(first_copy.ingested, 1);
    let newer = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    let file = std::fs::OpenOptions::new()
        .append(true)
        .open(&touched)
        .unwrap();
    let _ = file.set_modified(newer);
    let second_copy = scan(&conn, &dir);
    assert_eq!(second_copy.ingested, 1, "changed file reparsed");
    assert_eq!(count_tracks(&conn).unwrap(), 17, "upsert, not duplicate");

    // Cancellation before any work is graceful and reports cancelled.
    let cancel = AtomicBool::new(true);
    let outcome = scan_folder(
        &conn,
        &fixtures(),
        &art_cache(),
        &cancel,
        |_| {},
        ScanOptions::default(),
    )
    .expect("cancelled scan returns");
    assert!(outcome.report.cancelled);

    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn scan_level_reconciliation_flags_missing_and_relinks_renamed() {
    let dir = std::env::temp_dir().join(format!("op-lib-recon-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let db_path = dir.join("library.db");
    let conn = open_db(&db_path);

    // Seed: two distinct real files scanned into the library.
    std::fs::copy(
        fixtures().join("tagged_unicode.flac"),
        dir.join("kept.flac"),
    )
    .unwrap();
    std::fs::copy(fixtures().join("tone.flac"), dir.join("doomed.flac")).unwrap();
    let first = scan(&conn, &dir);
    assert_eq!(first.ingested, 2);
    assert_eq!(first.missing_flagged, 0);

    // A real deletion: the file vanishes, the rescan flags the row (never
    // removes it — FR-L11).
    std::fs::remove_file(dir.join("doomed.flac")).unwrap();
    let second = scan(&conn, &dir);
    assert_eq!(second.missing_flagged, 1, "deleted file flagged");
    let (rows, doomed_id, flag): (i64, i64, Option<i64>) = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM tracks),
                    (SELECT id FROM tracks WHERE title='doomed'),
                    (SELECT missing_since FROM tracks WHERE title='doomed')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(rows, 2, "flagged rows are never removed");
    assert!(flag.is_some(), "ER-3 flag set for play-time handling");
    let _ = doomed_id;

    // A real rename: same content under a new name — the rescan re-links
    // the ORIGINAL row (id preserved) and no new row appears.
    std::fs::rename(dir.join("kept.flac"), dir.join("renamed.flac")).unwrap();
    let third = scan(&conn, &dir);
    assert_eq!(third.relinked, 1, "rename re-linked within the scan run");
    // The renamed file was re-processed through the upsert ONTO the
    // re-pointed row (metadata refresh) — ingested counts files pushed
    // through the pipeline, not net-new rows; rows stay at 2.
    assert_eq!(third.ingested, 1);
    let (rows2, path_now, flag2): (i64, String, Option<i64>) = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM tracks), (SELECT path FROM tracks WHERE title='Fjord'),
                    (SELECT missing_since FROM tracks WHERE title='Fjord')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(rows2, 2);
    assert!(path_now.ends_with("renamed.flac"));
    assert_eq!(flag2, None, "relinked row is present again");

    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

fn art_cache() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("op-test-art-cache");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

#[test]
fn artpath_first_art_wins_and_reuses_album() {
    let db_path = std::env::temp_dir().join(format!("op-artpath-test-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&db_path);
    let conn = open_db(&db_path);

    let mk =
        |title: &str, album: &str, path: &str, rel: Option<&str>| op_library::NormalizedTrack {
            path: path.to_string(),
            title: title.to_string(),
            track_no: None,
            disc_no: None,
            duration_sec: Some(180.0),
            sample_rate: Some(44_100),
            genre: None,
            year: None,
            mtime: 1_700_000_000,
            size: 123,
            main_artists: vec!["Artist".to_string()],
            featured_artists: Vec::new(),
            album: album.to_string(),
            album_artist: None,
            compilation: false,
            art_rel: rel.map(|r| r.to_string()),
        };

    let rows = vec![
        mk("One", "Album", "a://one.flac", Some("art/ab/a_thumb.png")),
        mk("Two", "Album", "a://two.flac", Some("art/ab/b_thumb.png")),
        mk(
            "Other",
            "Other Album",
            "a://three.flac",
            Some("art/ab/c_thumb.png"),
        ),
    ];
    op_library::upsert_tracks(&conn, &rows, 1_700_000_000).expect("upsert");

    let album_rows: Vec<(String, Option<String>)> = {
        let mut stmt = conn
            .prepare("SELECT title, artpath FROM albums ORDER BY title")
            .unwrap();
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        rows.flatten().collect()
    };
    assert_eq!(album_rows.len(), 2, "two albums");
    let by_title: std::collections::HashMap<String, Option<String>> =
        album_rows.into_iter().collect();
    assert_eq!(
        by_title.get("Album").and_then(|a| a.as_deref()),
        Some("art/ab/a_thumb.png"),
        "same album: first art wins (COALESCE)"
    );
    assert_eq!(
        by_title.get("Other Album").and_then(|a| a.as_deref()),
        Some("art/ab/c_thumb.png")
    );
    let _ = std::fs::remove_file(&db_path);
}
