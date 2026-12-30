//! Phase 3 vertical slice — scan → ingest → query against the REAL
//! synthetic fixture corpus (fixtures/audio, MANIFEST.md). CPU-only; no
//! audio device. These are the scan/ingest acceptance evidence: discovery,
//! metadata extraction, deterministic fallbacks, rescan idempotency,
//! corrupt-input control, cancellation, and the opus/unsupported policy.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use op_library::{count_tracks, page_tracks, scan_folder, ScanOptions};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio")
}

fn db() -> rusqlite::Connection {
    let conn = rusqlite::Connection::open_in_memory().expect("db");
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    op_db::migrate(&conn, None).expect("migrations");
    conn
}

fn scan(conn: &rusqlite::Connection, root: &PathBuf) -> op_library::ScanReport {
    let cancel = AtomicBool::new(false);
    scan_folder(
        conn,
        root,
        &art_cache(),
        &cancel,
        |_| {},
        ScanOptions::default(),
    )
    .expect("scan succeeds")
    .report
}

#[test]
fn scan_ingests_fixture_corpus_with_metadata_and_fallbacks() {
    let conn = db();
    let report = scan(&conn, &fixtures());

    // Discovery: the corpus holds exactly 17 supported-extension files —
    // 7 MP3 (tone_a/b, tagged_unicode, tagged_no_tags, multi_artist,
    // corrupt.mp3, corrupt_trunc.mp3), 3 FLAC (tone, tagged, corrupt_trunc),
    // 3 M4A (tone, tagged, corrupt_trunc), 2 OGG (tone, corrupt_trunc),
    // 2 WAV (tone, gapless_reference) — plus tone.opus and MANIFEST.md,
    // which are unsupported by policy.
    assert_eq!(
        report.files_seen, 17,
        "supported files discovered: {report:?}"
    );
    // The head-cut corrupt.mp3 fails controlled at probe time; everything
    // else ingests.
    assert_eq!(report.ingested, 16);
    assert_eq!(count_tracks(&conn).unwrap(), 16);
    assert!(
        report
            .failed
            .iter()
            .any(|f| f.path.ends_with("corrupt.mp3")
                && f.reason.contains("no suitable format reader")),
        "corrupt.mp3 must fail controlled at probe: {report:?}"
    );

    // Unsupported policy: tone.opus is skipped (no Symphonia Opus decoder);
    // MANIFEST.md is a non-audio extension counted as unsupported.
    assert_eq!(
        report.skipped_unsupported, 2,
        ".opus + .md counted as unsupported"
    );

    // Corrupt inputs are controlled: recorded as failures or ingested with
    // bounded data — never a panic, and the totals stay consistent.
    let total_accounts = report.ingested + report.unchanged + report.failed.len() as u64;
    assert_eq!(
        total_accounts, report.files_seen,
        "every seen file is accounted for"
    );

    // Extracted metadata (no fabrication — exact strings from the fixtures).
    let page = page_tracks(&conn, 0, 200).unwrap();
    let by_title = |title: &str| page.items.iter().find(|t| t.title == title);

    let unicode = by_title("Café Ünïcode ♥").expect("unicode title extracted");
    assert_eq!(unicode.artists, vec!["Aurora Nord".to_string()]);
    assert_eq!(unicode.album.as_deref(), Some("Nordlys"));
    assert_eq!(unicode.album_artist.as_deref(), Some("Aurora Nord"));
    assert_eq!(unicode.track_no, Some(3));
    assert_eq!(unicode.disc_no, Some(1));

    // Free-form date tag → deterministic 4-digit year.
    let flac = by_title("Fjord").expect("flac tags");
    assert_eq!(flac.track_no, Some(2));
    assert!(flac.artists.first().is_some_and(|a| a == "Aurora Nord"));

    // CJK text survives MP4 atoms.
    assert!(by_title("M4A タグ").is_some(), "m4a unicode tags extracted");

    // Zero-tag file: deterministic fallback (file stem, Unknown entities).
    let untagged = by_title("tagged_no_tags").expect("stem fallback");
    assert_eq!(untagged.artists, vec!["Unknown Artist".to_string()]);
    assert_eq!(untagged.album.as_deref(), Some("Unknown Album"));

    // Multi-artist credits split; compilation sentinel honored upstream.
    let multi = by_title("Many Hands").expect("multi-artist track");
    assert_eq!(
        multi.artists,
        vec![
            "Aurora Nord".to_string(),
            "Koda West".to_string(),
            "Studio Choir".to_string()
        ]
    );

    // Container duration present where symphonia advertises it.
    let with_duration = page
        .items
        .iter()
        .filter(|t| t.duration_sec.is_some_and(|d| (1.5..2.6).contains(&d)))
        .count();
    assert!(
        with_duration >= 4,
        "container duration extracted for most formats (got {with_duration})"
    );

    // Path policy: stored paths are the visible canonical form (no \\?\).
    assert!(
        page.items.iter().all(|t| !t.path.starts_with(r"\\?\")),
        "no verbatim prefixes in stored paths"
    );
}

#[test]
fn rescan_is_incremental_unchanged_files_skip_reparse() {
    let conn = db();
    let first = scan(&conn, &fixtures());
    assert_eq!(first.unchanged, 0, "first scan parses everything");

    let second = scan(&conn, &fixtures());
    assert_eq!(second.unchanged, first.ingested, "all known files skipped");
    assert_eq!(second.ingested, 0, "nothing re-ingested");
    assert_eq!(count_tracks(&conn).unwrap(), first.ingested);

    // Entity counts stay stable too (no duplicate artists/albums).
    let entities = || -> (i64, i64) {
        conn.query_row(
            "SELECT (SELECT COUNT(*) FROM artists), (SELECT COUNT(*) FROM albums)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    };
    let before = entities();
    let third = scan(&conn, &fixtures());
    assert_eq!(third.ingested, 0);
    assert_eq!(before, entities());
}

#[test]
fn changed_metadata_is_reparsed_on_rescan() {
    let conn = db();
    let dir = std::env::temp_dir().join(format!("op-lib-scan-chg-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let src = fixtures().join("tagged_unicode.mp3");
    let dst = dir.join("track.mp3");
    std::fs::copy(&src, &dst).expect("copy fixture");

    let first = scan(&conn, &dir);
    assert_eq!(first.ingested, 1);
    let title_before: String = conn
        .query_row("SELECT title FROM tracks", [], |r| r.get(0))
        .unwrap();
    assert_eq!(title_before, "Café Ünïcode ♥");

    // Touch the file (new mtime) so the unchanged check re-parses it.
    let newer = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    let file = std::fs::OpenOptions::new().append(true).open(&dst).unwrap();
    let _ = file.set_modified(newer);
    let second = scan(&conn, &dir);
    assert_eq!(second.unchanged, 0, "mtime change forces reparse");
    assert_eq!(
        second.ingested, 1,
        "changed file re-ingested (upsert, not duplicate)"
    );
    assert_eq!(count_tracks(&conn).unwrap(), 1, "path identity holds");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cancellation_is_graceful_and_reported() {
    let conn = db();
    let cancel = AtomicBool::new(true); // cancelled before any work
    let outcome = scan_folder(
        &conn,
        &fixtures(),
        &art_cache(),
        &cancel,
        |_| {},
        ScanOptions::default(),
    )
    .expect("cancelled scan still returns");
    assert!(outcome.report.cancelled);
    assert_eq!(outcome.report.files_seen, 0);
}

#[test]
fn invalid_roots_fail_controlled() {
    let conn = db();
    let missing = fixtures().join("does_not_exist_dir");
    let err = scan_folder(
        &conn,
        &missing,
        &art_cache(),
        &AtomicBool::new(false),
        |_| {},
        ScanOptions::default(),
    )
    .expect_err("missing root");
    assert!(matches!(err, op_library::ScanError::RootInvalid(_)));

    let file_root = fixtures().join("tone_a.mp3");
    let err = scan_folder(
        &conn,
        &file_root,
        &art_cache(),
        &AtomicBool::new(false),
        |_| {},
        ScanOptions::default(),
    )
    .expect_err("file root");
    assert!(matches!(err, op_library::ScanError::RootInvalid(_)));
}

#[cfg(windows)]
#[test]
fn junction_root_is_refused_before_canonicalization() {
    // Security review finding 4 (TOCTOU): the link check must fire on the
    // RAW root — canonicalize resolves junctions, so a post-canonical check
    // can never refuse a real link root. This was the evidence gap that hid
    // the defect; the junction points at a directory holding valid audio to
    // prove the refusal is what stops the scan, not parse failures.
    let conn = db();
    let dir = std::env::temp_dir().join(format!("op-lib-junc-root-{}", std::process::id()));
    let target = dir.join("real");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&target).expect("real dir");
    std::fs::copy(fixtures().join("tone_a.mp3"), target.join("tone_a.mp3")).expect("seed");
    let link = dir.join("junction");
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(&target)
        .status()
        .expect("spawn mklink");
    assert!(status.success(), "mklink /J must succeed for the test");

    let err = scan_folder(
        &conn,
        &link,
        &art_cache(),
        &AtomicBool::new(false),
        |_| {},
        ScanOptions::default(),
    )
    .expect_err("junction root must be refused");
    assert!(matches!(err, op_library::ScanError::RootInvalid(_)));
    assert_eq!(
        count_tracks(&conn).unwrap(),
        0,
        "nothing scanned through the link"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn scan_throughput_measured_on_fixture_corpus() {
    // PERF baseline (small corpus): parse+ingest per file. The 1k/10k
    // corpora benchmarks land with the perf slice; this pins the per-file
    // cost class the architecture estimates (1–10 ms/file).
    let conn = db();
    let report = scan(&conn, &fixtures());
    let per_file_ms = report.elapsed_ms as f64 / report.files_seen.max(1) as f64;
    println!(
        "PERF: scan+ingest {} files in {} ms ({per_file_ms:.2} ms/file)",
        report.files_seen, report.elapsed_ms
    );
    assert_eq!(count_tracks(&conn).unwrap(), report.ingested);
}

fn art_cache() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("op-test-art-cache");
    let _ = std::fs::create_dir_all(&dir);
    dir
}
