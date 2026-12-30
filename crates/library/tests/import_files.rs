//! Manual audio-file import (FR-L12) — direct coverage for
//! `scan_file_list` (the import path previously shipped
//! untested). Same conventions as `scan_fixtures.rs`: the REAL synthetic
//! fixture corpus + disposable temp dirs, in-memory DB, CPU only, no
//! audio device, no user media.
//!
//! Layer map for the O3-A checklist:
//! - valid audio, unsupported extensions, malformed audio, duplicate
//!   import, cancellation, FTS consistency → HERE (scan_file_list).
//! - case-insensitive Windows paths + junctions → HERE (cfg(windows)).
//! - symlinks → HERE (cfg(unix); Windows file-symlink creation needs
//!   privileges the test environment does not grant — junction coverage
//!   pins the reparse-point skip instead).
//! - data-directory overlap + link refusal at the shell boundary → the
//!   shell's `validate_import_paths` tests (src-tauri).
//! - oversized hostile metadata → existing `id3_guard_hostile` +
//!   `artwork_hostile` suites (same pipeline: scan_paths → tags).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use op_library::{count_tracks, scan_file_list, scan_folder, search_tracks, ScanOptions};

fn db() -> rusqlite::Connection {
    let conn = rusqlite::Connection::open_in_memory().expect("db");
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    op_db::migrate(&conn, None).expect("migrations");
    conn
}

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio")
}

fn cache() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "op-import-cache-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("cache root");
    dir
}

fn import(
    conn: &rusqlite::Connection,
    paths: &[PathBuf],
    cache_root: &Path,
    cancel: &AtomicBool,
) -> op_library::ScanReport {
    scan_file_list(
        conn,
        paths,
        cache_root,
        cancel,
        |_| {},
        ScanOptions::default(),
    )
    .expect("import succeeds")
    .report
}

fn fixture(name: &str) -> PathBuf {
    let path = fixtures().join(name);
    assert!(path.is_file(), "fixture {name} must exist on disk");
    path
}

#[test]
fn import_ingests_valid_fixture_files() {
    let conn = db();
    let cache_root = cache();
    let report = import(
        &conn,
        &[fixture("tone_a.mp3"), fixture("tagged_unicode.mp3")],
        &cache_root,
        &AtomicBool::new(false),
    );
    assert_eq!(report.files_seen, 2, "{report:?}");
    assert_eq!(report.ingested, 2, "{report:?}");
    assert_eq!(report.failed.len(), 0, "{report:?}");
    assert_eq!(count_tracks(&conn).unwrap(), 2);
    let _ = std::fs::remove_dir_all(&cache_root);
}

#[test]
fn reimport_is_unchanged_not_duplicated() {
    let conn = db();
    let cache_root = cache();
    let paths = vec![fixture("tone_a.mp3"), fixture("tone_b.mp3")];
    let first = import(&conn, &paths, &cache_root, &AtomicBool::new(false));
    assert_eq!(first.ingested, 2, "{first:?}");
    let second = import(&conn, &paths, &cache_root, &AtomicBool::new(false));
    assert_eq!(
        second.unchanged, 2,
        "same mtime+size → unchanged: {second:?}"
    );
    assert_eq!(second.ingested, 0, "{second:?}");
    assert_eq!(count_tracks(&conn).unwrap(), 2, "no duplicates");
    let _ = std::fs::remove_dir_all(&cache_root);
}

#[test]
fn unsupported_extensions_counted_missing_files_failed() {
    let conn = db();
    let cache_root = cache();
    let report = import(
        &conn,
        &[
            fixture("tone.opus"),
            fixture("tone_a.mp3"),
            // A nonexistent path inside an existing dir: canonicalize
            // fails → controlled "unreadable" failure entry.
            fixtures().join("does_not_exist.mp3"),
        ],
        &cache_root,
        &AtomicBool::new(false),
    );
    assert_eq!(report.skipped_unsupported, 1, ".opus by policy: {report:?}");
    assert_eq!(report.files_seen, 1, "{report:?}");
    assert_eq!(report.ingested, 1, "{report:?}");
    assert!(
        report
            .failed
            .iter()
            .any(|f| f.path.ends_with("does_not_exist.mp3") && f.reason.contains("unreadable")),
        "missing file is a controlled failure: {report:?}"
    );
    let _ = std::fs::remove_dir_all(&cache_root);
}

#[test]
fn corrupt_file_fails_controlled_never_crashes() {
    let conn = db();
    let cache_root = cache();
    let report = import(
        &conn,
        &[fixture("corrupt.mp3"), fixture("tone_a.mp3")],
        &cache_root,
        &AtomicBool::new(false),
    );
    assert_eq!(
        report.ingested, 1,
        "only the valid file ingests: {report:?}"
    );
    assert!(
        report
            .failed
            .iter()
            .any(|f| f.path.ends_with("corrupt.mp3") && f.reason.contains("parse failed")),
        "head-cut MP3 fails controlled at probe: {report:?}"
    );
    assert_eq!(count_tracks(&conn).unwrap(), 1);
    let _ = std::fs::remove_dir_all(&cache_root);
}

#[test]
fn cancellation_before_parse_discards_the_import() {
    let conn = db();
    let cache_root = cache();
    let cancel = AtomicBool::new(true);
    let report = import(
        &conn,
        &[fixture("tone_a.mp3"), fixture("tone_b.mp3")],
        &cache_root,
        &cancel,
    );
    // The collection loop sees the flag per entry; the shared tail skips
    // reconcile/upsert entirely on cancellation.
    assert!(report.cancelled, "{report:?}");
    assert_eq!(report.ingested, 0, "{report:?}");
    assert_eq!(count_tracks(&conn).unwrap(), 0, "partial batch discarded");
    let _ = std::fs::remove_dir_all(&cache_root);
}

#[test]
fn cancellation_mid_collection_still_no_partial_ingest() {
    // Flip the flag in the first progress callback (end of collection):
    // the parse stage must then see the flag and bail — the invariant
    // under test is that NO row ever lands once the flag is set.
    let conn = db();
    let cache_root = cache();
    let cancel = AtomicBool::new(false);
    let paths = vec![fixture("tone_a.mp3"), fixture("tone_b.mp3")];
    let report = scan_file_list(
        &conn,
        &paths,
        &cache_root,
        &cancel,
        |_| {
            cancel.store(true, Ordering::Relaxed);
        },
        ScanOptions::default(),
    )
    .expect("import completes")
    .report;
    assert!(report.cancelled, "{report:?}");
    assert_eq!(count_tracks(&conn).unwrap(), 0);
    let _ = std::fs::remove_dir_all(&cache_root);
}

#[test]
fn fts_search_finds_imported_tracks() {
    let conn = db();
    let cache_root = cache();
    import(
        &conn,
        &[fixture("tagged_unicode.mp3")],
        &cache_root,
        &AtomicBool::new(false),
    );
    // tagged_unicode.mp3: artist "Aurora Nord", album "Nordlys" (ASCII
    // substrings of the unicode-tagged row) — the FTS5 external-content
    // index must see the imported row.
    let page = search_tracks(&conn, "Aurora", 0, 10).expect("search");
    assert!(
        page.items.iter().any(|t| t.title == "Café Ünïcode ♥"),
        "imported track searchable by artist: {:?}",
        page.items
    );
    let page = search_tracks(&conn, "Nordlys", 0, 10).expect("search");
    assert!(!page.items.is_empty(), "searchable by album");
    let _ = std::fs::remove_dir_all(&cache_root);
}

#[test]
fn artpath_if_present_is_cache_relative_contained() {
    let conn = db();
    let cache_root = cache();
    import(
        &conn,
        &[fixture("tagged_unicode.mp3")],
        &cache_root,
        &AtomicBool::new(false),
    );
    let artpath: Option<Option<String>> = conn
        .query_row("SELECT artpath FROM albums LIMIT 1", [], |row| row.get(0))
        .unwrap();
    if let Some(rel) = artpath {
        // rel is the INNER Option<String> (None = "no artwork row") —
        // unwrap to &str for both checks (compiler-verified: Option<String>
        // has neither Display, nor AsRef<OsStr>, nor a substring contains()).
        let rel_str = rel.as_deref().unwrap_or("");
        assert!(!rel_str.contains(".."), "no traversal in artpath: {rel:?}");
        assert!(
            !Path::new(rel_str).is_absolute(),
            "artpath is cache-relative"
        );
    }
    // The corpus carries no embedded art, so the strong generation/
    // containment behavior stays with artwork_hostile (same pipeline).
    let _ = std::fs::remove_dir_all(&cache_root);
}

#[test]
fn import_never_reconciles_sibling_tracks() {
    // FR-L11 policy pin: a manual selection is NOT a full directory
    // listing, so a vanished sibling must NOT be flagged (scan_paths
    // runs reconcile only for folder scans).
    let root = std::env::temp_dir().join(format!("op-import-noreconcile-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("temp root");
    let a = root.join("tone_a.mp3");
    let b = root.join("tone_b.mp3");
    std::fs::copy(fixtures().join("tone_a.mp3"), &a).expect("copy a");
    std::fs::copy(fixtures().join("tone_b.mp3"), &b).expect("copy b");

    let conn = db();
    let cache_root = cache();
    scan_folder(
        &conn,
        &root,
        &cache_root,
        &AtomicBool::new(false),
        |_| {},
        ScanOptions::default(),
    )
    .expect("folder scan");
    assert_eq!(count_tracks(&conn).unwrap(), 2);

    // tone_b vanishes from disk; a file-list import of tone_a alone must
    // leave tone_b's row exactly as it was (no false flag, no deletion).
    std::fs::remove_file(&b).expect("delete sibling");
    let report = import(&conn, &[a.clone()], &cache_root, &AtomicBool::new(false));
    assert_eq!(report.missing_flagged, 0, "imports skip reconciliation");
    assert_eq!(count_tracks(&conn).unwrap(), 2, "no rows removed");
    let missing_since: Option<Option<i64>> = conn
        .query_row(
            "SELECT missing_since FROM tracks WHERE path LIKE '%tone_b%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        matches!(missing_since, None | Some(None)),
        "sibling must stay unflagged: {missing_since:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&cache_root);
}

#[cfg(windows)]
#[test]
fn reimport_with_different_case_dedupes_nocase() {
    // Windows path identity is case-insensitive (tracks.path UNIQUE
    // COLLATE NOCASE); canonicalize resolves the on-disk casing, so a
    // differently-cased re-request hits the unchanged/dedupe path.
    let conn = db();
    let cache_root = cache();
    let normal = fixture("tone_a.mp3");
    let report = import(&conn, &[normal], &cache_root, &AtomicBool::new(false));
    assert_eq!(report.ingested, 1, "{report:?}");
    let upper = fixtures().join("TONE_A.MP3");
    let report = import(&conn, &[upper], &cache_root, &AtomicBool::new(false));
    assert_eq!(
        report.unchanged, 1,
        "case variant resolves to the same row: {report:?}"
    );
    assert_eq!(count_tracks(&conn).unwrap(), 1);
    let _ = std::fs::remove_dir_all(&cache_root);
}

#[cfg(windows)]
#[test]
fn junction_paths_are_skipped_silently() {
    // A directory junction is a reparse point → is_link_path → skipped
    // before the is_file check (no failure entry, no import).
    let root = std::env::temp_dir().join(format!("op-import-junc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("real")).expect("real dir");
    let link = root.join("junction");
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(root.join("real"))
        .status()
        .expect("spawn mklink");
    assert!(status.success(), "mklink /J must succeed for the test");
    let conn = db();
    let cache_root = cache();
    let report = import(&conn, &[link], &cache_root, &AtomicBool::new(false));
    assert_eq!(report.files_seen, 0, "junction skipped: {report:?}");
    assert!(report.failed.is_empty(), "skip is silent: {report:?}");
    assert_eq!(count_tracks(&conn).unwrap(), 0);
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&cache_root);
}

#[cfg(unix)]
#[test]
fn symlink_paths_are_skipped_silently() {
    let root = std::env::temp_dir().join(format!("op-import-sym-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("temp root");
    let target = root.join("tone_a.mp3");
    std::fs::copy(fixtures().join("tone_a.mp3"), &target).expect("copy");
    std::os::unix::fs::symlink(&target, root.join("link.mp3")).expect("symlink");
    let conn = db();
    let cache_root = cache();
    let report = import(
        &conn,
        &[root.join("link.mp3")],
        &cache_root,
        &AtomicBool::new(false),
    );
    assert_eq!(report.files_seen, 0, "symlink skipped: {report:?}");
    assert!(report.failed.is_empty(), "skip is silent: {report:?}");
    assert_eq!(count_tracks(&conn).unwrap(), 0);
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&cache_root);
}
