//! PERF evidence: 1k-file synthetic corpus scan + windowed query
//! latency, against a REAL file database. The corpus is generated in the
//! temp dir by copying an existing fixture 1000 times (no ffmpeg, no
//! copyrighted material, nothing committed). `#[ignore]`: benchmark only —
//! run with `cargo test -p op-library --test scan_perf -- --ignored
//! --nocapture`.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use op_library::{count_tracks, page_tracks, scan_folder, search_tracks, ScanOptions};

fn corpus_dir() -> PathBuf {
    std::env::temp_dir().join(format!("op-perf-corpus-1k"))
}

fn build_corpus() -> PathBuf {
    let dir = corpus_dir();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("corpus dir");
    let seed = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio/tone_a.mp3");
    for i in 0..1000 {
        let name = format!("track_{i:04}.mp3");
        std::fs::copy(&seed, dir.join(&name)).expect("copy seed");
    }
    dir
}

fn open_db(path: &std::path::Path) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open(path).expect("open db");
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    op_db::migrate(&conn, None).expect("migrations");
    conn
}

#[test]
#[ignore = "perf benchmark; run with --ignored --nocapture"]
fn scan_1k_corpus_and_query_latency() {
    let dir = build_corpus();
    let db_path = std::env::temp_dir().join("op-perf-corpus-1k.db");
    let _ = std::fs::remove_file(&db_path);
    let conn = open_db(&db_path);

    // Cold scan: 1000 real parses + transactional ingestion.
    let started = Instant::now();
    let report = scan_folder(
        &conn,
        &dir,
        &art_cache(),
        &AtomicBool::new(false),
        |_| {},
        ScanOptions::default(),
    )
    .expect("scan completes")
    .report;
    let cold_ms = started.elapsed().as_millis();
    assert_eq!(report.ingested, 1000);
    assert_eq!(count_tracks(&conn).unwrap(), 1000);
    println!(
        "PERF: cold scan 1000 files in {cold_ms} ms ({:.3} ms/file)",
        cold_ms as f64 / 1000.0
    );

    // Warm rescan: stat-only for all unchanged files.
    let warm_started = Instant::now();
    let warm = scan_folder(
        &conn,
        &dir,
        &art_cache(),
        &AtomicBool::new(false),
        |_| {},
        ScanOptions::default(),
    )
    .expect("rescan completes")
    .report;
    let warm_ms = warm_started.elapsed().as_millis();
    assert_eq!(warm.unchanged, 1000);
    assert_eq!(warm.ingested, 0);
    println!(
        "PERF: warm rescan 1000 files in {warm_ms} ms ({:.3} ms/file, stat-only path)",
        warm_ms as f64 / 1000.0
    );

    // Windowed query latency: 20 keyset pages of 100.
    let mut page_total_ms: u128 = 0;
    let mut after = 0i64;
    let mut pages = 0;
    while pages < 20 {
        let t = Instant::now();
        let page = page_tracks(&conn, after, 100).expect("page query");
        page_total_ms += t.elapsed().as_millis();
        pages += 1;
        match page.next_after {
            Some(next) => after = next,
            None => break,
        }
    }
    println!(
        "PERF: keyset pages avg {:.3} ms/page ({} pages, 100 rows each)",
        page_total_ms as f64 / pages as f64,
        pages
    );

    // FTS search latency p95-ish over 25 queries (10 terms, 3-page walks).
    let mut latencies: Vec<u128> = Vec::new();
    for q in ["track", "spike", "tone", "waveroost", "fixt"] {
        for page_no in 0..5u32 {
            let t = Instant::now();
            let _ = search_tracks(&conn, q, (page_no * 100) as i64, 100).expect("search");
            latencies.push(t.elapsed().as_millis());
        }
    }
    latencies.sort_unstable();
    let p95 = latencies[(latencies.len() as f64 * 0.95) as usize % latencies.len()];
    println!(
        "PERF: FTS search p95 {p95} ms over {} queries",
        latencies.len()
    );

    drop(conn);
    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_dir_all(&dir);
}

fn art_cache() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("op-test-art-cache");
    let _ = std::fs::create_dir_all(&dir);
    dir
}
