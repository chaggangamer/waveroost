//! Runtime proof: headless end-to-end flows over the REAL
//! pipeline — no Tauri, no audio hardware — with recorded timings.
//!
//! - `runtime_proof_5000_files` (#[ignore], run explicitly): 5,000 generated
//!   tiny WAVs through `scan_folder` into a real file-backed WAL database,
//!   rescan idempotence, search + keyset pagination, controlled failure on
//!   an unreadable/missing root, and a mid-scan cancellation that keeps
//!   completed batches.
//! - Regular tests: smaller corpora of the same flows so `cargo test` stays
//!   fast.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use op_db::migrate;
use op_library::{page_tracks, scan_folder, search_tracks, ScanOptions};

/// Minimal PCM16 WAV bytes (8 frames of silence) — a genuinely decodable
/// audio file the scanner's symphonia probe can parse.
fn wav_bytes() -> Vec<u8> {
    let sample_rate: u32 = 44_100;
    let channels: u16 = 2;
    let data = vec![0u8; usize::from(channels) * 2 * 8];
    let data_len = data.len() as u32;
    let block_align = channels * 2;
    let byte_rate = sample_rate * u32::from(block_align);
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&channels.to_le_bytes());
    b.extend_from_slice(&sample_rate.to_le_bytes());
    b.extend_from_slice(&byte_rate.to_le_bytes());
    b.extend_from_slice(&block_align.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes()); // bits
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    b.extend_from_slice(&data);
    b
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "op-proof-{}-{}-{}",
        name,
        std::process::id(),
        std::thread::current()
            .name()
            .unwrap_or("t")
            .replace([':', ' '], "_")
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("temp root");
    dir
}

fn file_db(path: &Path) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open(path).expect("file db");
    conn.pragma_update(None, "journal_mode", "WAL")
        .expect("wal");
    conn.pragma_update(None, "foreign_keys", "ON").expect("fk");
    migrate(&conn, None).expect("migrations");
    conn
}

/// Generate `n` WAV files under `root/n/` and return the elapsed time.
fn generate_corpus(root: &Path, n: usize) -> std::time::Duration {
    let music = root.join("n");
    fs::create_dir_all(&music).expect("music dir");
    let started = Instant::now();
    let bytes = wav_bytes();
    for i in 0..n {
        fs::write(music.join(format!("track_{i:05}.wav")), &bytes).expect("write wav");
    }
    started.elapsed()
}

fn no_progress(_p: &op_library::ScanProgress) {}

#[test]
#[ignore = "runtime proof with timings; run explicitly: cargo test -p op-library --test runtime_proof -- --ignored --nocapture"]
fn runtime_proof_5000_files() {
    let root = temp_dir("5000");
    let db_path = root.join("library.db");
    let conn = file_db(&db_path);

    // 1. Generate + scan 5,000 real audio files.
    let gen_elapsed = generate_corpus(&root, 5_000);
    println!("generate 5000 files: {gen_elapsed:?}");
    let cache = root.join("art-cache");
    fs::create_dir_all(&cache).expect("cache");
    let cancel = AtomicBool::new(false);
    let started = Instant::now();
    let outcome = scan_folder(
        &conn,
        &root.join("n"),
        &cache,
        &cancel,
        no_progress,
        ScanOptions::default(),
    )
    .expect("scan 5000");
    let scan_elapsed = started.elapsed();
    let report = &outcome.report;
    println!(
        "scan 5000 files: {scan_elapsed:?} (report {} ms) · ingested {} · failed {}",
        report.elapsed_ms,
        report.ingested,
        report.failed.len()
    );
    assert_eq!(report.ingested, 5_000, "all files ingested");
    assert_eq!(report.failed.len(), 0);

    // 2. Rescan idempotence: nothing changed, nothing re-ingested.
    let started = Instant::now();
    let rescan = scan_folder(
        &conn,
        &root.join("n"),
        &cache,
        &cancel,
        no_progress,
        ScanOptions::default(),
    )
    .expect("rescan");
    let rescan_elapsed = started.elapsed();
    println!(
        "rescan 5000 files: {rescan_elapsed:?} (report {} ms) · unchanged {} · ingested {}",
        rescan.report.elapsed_ms, rescan.report.unchanged, rescan.report.ingested
    );
    assert_eq!(rescan.report.unchanged, 5_000, "everything unchanged");
    assert_eq!(
        rescan.report.ingested, 0,
        "nothing re-ingested (no duplicates)"
    );

    // 3. Search + keyset pagination over the corpus.
    let started = Instant::now();
    let page1 = page_tracks(&conn, 0, 100).expect("page 1");
    let query_elapsed = started.elapsed();
    println!(
        "first page (100 rows): {query_elapsed:?} · next_after={:?}",
        page1.next_after
    );
    assert_eq!(page1.items.len(), 100);
    let mut pages = 1;
    let mut cursor: Option<i64> = page1.next_after;
    while let Some(after) = cursor {
        let page = page_tracks(&conn, after, 100).expect("page");
        assert!(page.items.len() <= 100);
        pages += 1;
        cursor = page.next_after;
        if page.items.len() < 100 {
            break;
        }
    }
    assert_eq!(pages, 50, "5000 rows / 100 per page");
    let hits = search_tracks(&conn, "track_04999", 0, 10).expect("fts");
    assert_eq!(hits.items.len(), 1, "exact-name FTS hit");

    // 4. Unreadable/missing root: a controlled error, never a panic.
    let missing_root = root.join("does-not-exist");
    let err = scan_folder(
        &conn,
        &missing_root,
        &cache,
        &cancel,
        no_progress,
        ScanOptions::default(),
    )
    .expect_err("missing root is a controlled failure");
    assert!(
        err.to_string().contains("invalid"),
        "root-invalid wording: {err}"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cancel_mid_scan_keeps_completed_batches() {
    let root = temp_dir("cancel");
    let conn = file_db(&root.join("library.db"));
    let music = root.join("n");
    fs::create_dir_all(&music).expect("music dir");
    let bytes = wav_bytes();
    for i in 0..1_500 {
        fs::write(music.join(format!("t_{i:05}.wav")), &bytes).expect("wav");
    }
    let cache = root.join("art-cache");
    fs::create_dir_all(&cache).expect("cache");

    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_for_cb = Arc::clone(&cancel);
    // Cancel only once ingest batches START committing: by design a cancel
    // during enumerate/stat/parse commits nothing (the partial parse batch
    // is discarded), so "completed batches stay
    // committed" is provable only from the ingest stage onward.
    let progress = move |p: &op_library::ScanProgress| {
        if p.ingested >= 200 {
            cancel_for_cb.store(true, Ordering::Relaxed);
        }
    };
    let outcome = scan_folder(
        &conn,
        &music,
        &cache,
        &cancel,
        progress,
        ScanOptions::default(),
    )
    .expect("cancelled scan completes gracefully");
    let report = &outcome.report;
    assert!(report.cancelled, "the report must say cancelled");
    assert!(
        report.ingested >= 200 && report.ingested < 1_500,
        "at least the first batch stays committed: {}",
        report.ingested
    );
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))
        .expect("count");
    assert_eq!(rows as u64, report.ingested, "DB matches the report");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn small_corpus_scan_rescan_search_pages() {
    let root = temp_dir("small");
    let conn = file_db(&root.join("library.db"));
    let music = root.join("n");
    fs::create_dir_all(&music).expect("music dir");
    let bytes = wav_bytes();
    for i in 0..250 {
        fs::write(music.join(format!("s_{i:04}.wav")), &bytes).expect("wav");
    }
    let cache = root.join("art-cache");
    fs::create_dir_all(&cache).expect("cache");
    let cancel = AtomicBool::new(false);

    let first = scan_folder(
        &conn,
        &music,
        &cache,
        &cancel,
        no_progress,
        ScanOptions::default(),
    )
    .expect("first scan");
    assert_eq!(first.report.ingested, 250);

    let rescan = scan_folder(
        &conn,
        &music,
        &cache,
        &cancel,
        no_progress,
        ScanOptions::default(),
    )
    .expect("rescan");
    assert_eq!(rescan.report.unchanged, 250, "mtime/size skip");
    assert_eq!(rescan.report.ingested, 0, "no duplicates");

    // Move one file into a subdirectory KEEPING its name: the evidence
    // tuple (size, duration, title-from-stem, artist) is unchanged, so
    // reconcile re-links the row (id preserved), the upsert refreshes it,
    // and nothing is flagged missing.
    fs::create_dir_all(music.join("sub")).expect("sub dir");
    fs::rename(
        music.join("s_0007.wav"),
        music.join("sub").join("s_0007.wav"),
    )
    .expect("move");
    let after_move = scan_folder(
        &conn,
        &music,
        &cache,
        &cancel,
        no_progress,
        ScanOptions::default(),
    )
    .expect("move scan");
    assert_eq!(after_move.report.relinked, 1, "same-name move re-linked");
    assert_eq!(after_move.report.missing_flagged, 0, "nothing missing");

    // A RENAME (stem change) is intentionally NOT relinked — the evidence
    // tuple includes the stem-derived title, and conservative matching
    // never guesses (FR-L11): the old row is flagged, the renamed file is
    // a new row.
    fs::rename(music.join("s_0009.wav"), music.join("s_0009_renamed.wav")).expect("rename");
    let after_rename = scan_folder(
        &conn,
        &music,
        &cache,
        &cancel,
        no_progress,
        ScanOptions::default(),
    )
    .expect("rename scan");
    assert_eq!(after_rename.report.relinked, 0, "rename is never guessed");
    assert_eq!(after_rename.report.missing_flagged, 1, "old stem flagged");

    // Delete one file: it is FLAGGED, never removed (FR-L11).
    fs::remove_file(music.join("s_0008.wav")).expect("delete");
    let after_delete = scan_folder(
        &conn,
        &music,
        &cache,
        &cancel,
        no_progress,
        ScanOptions::default(),
    )
    .expect("delete scan");
    // BOTH still-missing rows count this scan: the deleted file AND the
    // rename-orphaned old stem (reconcile recounts every still-missing row
    // per scan — COALESCE keeps the earliest flag timestamp).
    assert_eq!(after_delete.report.missing_flagged, 2);
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))
        .expect("count");
    // 250 originals + the renamed file's new row; the flagged old-stem row
    // is KEPT (flag, never remove) and the deleted file's row is kept too.
    assert_eq!(rows, 251, "flagged rows are kept, never removed");

    // Keyset pagination walks the whole library exactly once.
    let mut seen = 0;
    let mut cursor = Some(0i64);
    while let Some(after) = cursor {
        let page = page_tracks(&conn, after, 60).expect("page");
        seen += page.items.len();
        cursor = page.next_after;
    }
    assert_eq!(seen, 251, "pagination covers every row once");

    let hits = search_tracks(&conn, "s_0249", 0, 10).expect("fts");
    let titles: Vec<String> = hits.items.iter().map(|t| t.title.clone()).collect();
    println!("hits for s_0249: {titles:?}");
    assert_eq!(hits.items.len(), 1, "hits: {titles:?}");
    let _ = fs::remove_dir_all(&root);
}
