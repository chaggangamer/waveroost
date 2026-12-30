//! The scan pipeline (V1 plan §9): enumerate → stat → skip unchanged →
//! parse (TagSource) → normalize → batched transactional upsert → report.
//! Runs on the caller's thread (the shell spawns it off the UI thread,
//! FR-L2); a shared `AtomicBool` is the cancellation seam; every per-file
//! failure is controlled and reported, never fatal (ER-2/ER-3 mapping at
//! the bridge).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use rusqlite::Connection;

use crate::ingest::{normalize, NormalizedTrack};
use crate::path::{canonicalize_visible, is_link_path};
use crate::tags::{SymphoniaTags, TagSource};

/// Decodable extensions (symphonia features enabled in op-media/op-library).
/// `.opus` is deliberately absent — no Symphonia Opus decoder exists
/// (DECISIONS.md #14); those files are reported as unsupported.
pub const SUPPORTED_EXTENSIONS: &[&str] = &["mp3", "flac", "m4a", "oga", "ogg", "wav"];

/// Depth cap for pathological trees (deterministic bound; deeper entries are
/// simply not reached — recorded policy, not a security control).
const MAX_DEPTH: usize = 32;

/// Batch size for transactional upserts (V1 plan §9: ~200 files).
pub const DEFAULT_BATCH_SIZE: usize = 200;

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub batch_size: usize,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            batch_size: DEFAULT_BATCH_SIZE,
        }
    }
}

/// Live progress (polled by the shell; the typed Tauri channel arrives with
/// the bridge slice — same recorded debt as the player subscription).
#[derive(Debug, Clone, Default)]
pub struct ScanProgress {
    pub files_seen: u64,
    pub ingested: u64,
    pub failed: u64,
    pub skipped_unsupported: u64,
    pub unchanged: u64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct FailedFile {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ScanReport {
    pub root: String,
    pub files_seen: u64,
    pub ingested: u64,
    pub unchanged: u64,
    pub skipped_unsupported: u64,
    /// Controlled per-file failures — CAPPED at [`MAX_REPORTED_FAILURES`]
    /// entries; the rest are counted in `failed_truncated` (security
    /// review finding 5: no unbounded report growth).
    pub failed: Vec<FailedFile>,
    pub failed_truncated: u64,
    /// FR-L11 reconciliation counters.
    pub missing_flagged: u64,
    pub relinked: u64,
    pub reconcile_ambiguous: u64,
    pub cancelled: bool,
    pub elapsed_ms: u128,
    pub albums_created: u64,
    pub artists_created: u64,
}

/// Upper bound on per-file failure entries kept in memory and reported.
const MAX_REPORTED_FAILURES: usize = 100;

/// Above this changed-set size the scan degrades to FLAG-ONLY
/// reconciliation (no relink matching) — the in-RAM matching working set
/// stays proportional to the flagged set, not the corpus (review
/// finding 7). 10k = the benchmark scale.
const MAX_RELINK_CANDIDATES: usize = 10_000;

/// Record a failure, capping the reported vec (counters always advance).
fn record_failure(failed: &mut Vec<FailedFile>, failed_truncated: &mut u64, entry: FailedFile) {
    if failed.len() < MAX_REPORTED_FAILURES {
        failed.push(entry);
    } else {
        *failed_truncated += 1;
    }
}

#[derive(Debug)]
pub enum ScanError {
    /// The root could not be validated (ER-2 class: user can re-pick the
    /// folder; the app continues).
    RootInvalid(String),
    Sql(rusqlite::Error),
    Io(std::io::Error),
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScanError::RootInvalid(msg) => write!(f, "library root invalid: {msg}"),
            ScanError::Sql(e) => write!(f, "database error: {e}"),
            ScanError::Io(e) => write!(f, "filesystem error: {e}"),
        }
    }
}

impl std::error::Error for ScanError {}

/// Result of a completed (or cancelled) scan.
#[derive(Debug)]
pub struct ScanOutcome {
    pub report: ScanReport,
}

/// Scan one folder into the library. `cancel` is checked per entry and
/// between stages; cancellation is graceful (completed batches stay
/// committed, report says `cancelled: true`).
pub fn scan_folder(
    conn: &Connection,
    root: &Path,
    cache_root: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(&ScanProgress),
    options: ScanOptions,
) -> Result<ScanOutcome, ScanError> {
    // 1. Validate the root. Link check runs on the RAW path FIRST —
    //    canonicalize resolves symlinks AND junctions, so a post-canonical
    //    check can never fire for a link root (security review finding 4,
    //    junction TOCTOU). Overlap refusal against the app-data dir is the
    //    shell's job (it owns the data-dir path), re-validated per scan.
    if is_link_path(root) {
        return Err(ScanError::RootInvalid(format!(
            "{} is a link (junction/symlink roots are refused)",
            root.display()
        )));
    }
    let visible = canonicalize_visible(root)
        .map_err(|e| ScanError::RootInvalid(format!("{} ({e})", root.display())))?;
    if !visible.is_dir() {
        return Err(ScanError::RootInvalid(format!(
            "{} is not a folder",
            visible.display()
        )));
    }

    // 2. Enumerate (skip links per policy; controlled errors continue).
    let mut files: Vec<PathBuf> = Vec::new();
    let mut skipped_unsupported: u64 = 0;
    let mut failed = Vec::new();
    let mut failed_truncated: u64 = 0;
    let mut p = ScanProgress::default();
    enumerate(
        &visible,
        0,
        cancel,
        &mut files,
        &mut skipped_unsupported,
        &mut failed,
        &mut failed_truncated,
        &mut p,
    );
    progress(&p);

    // 3..6 + report are shared with the file-import path (same dedupe
    // and upsert pipeline); the folder scan passes its root so
    // reconciliation (FR-L11) can run against the full listing.
    scan_paths(
        conn,
        files,
        cache_root,
        cancel,
        progress,
        options,
        visible.to_string_lossy().to_string(),
        Some(&visible),
        skipped_unsupported,
        failed,
        failed_truncated,
        p,
    )
}

/// Shared pipeline tail (stat -> unchanged filter -> parse -> reconcile ->
/// batched upsert -> artwork GC -> report). reconcile_dir is Some for
/// folder scans (full listing known) and None for manual file imports.
#[allow(clippy::too_many_arguments)]
fn scan_paths(
    conn: &Connection,
    files: Vec<PathBuf>,
    cache_root: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(&ScanProgress),
    options: ScanOptions,
    root_label: String,
    reconcile_dir: Option<&Path>,
    skipped_unsupported: u64,
    mut failed: Vec<FailedFile>,
    mut failed_truncated: u64,
    mut p: ScanProgress,
) -> Result<ScanOutcome, ScanError> {
    // A partial folder listing cannot establish which files have moved or gone missing.
    if reconcile_dir.is_some() && (!failed.is_empty() || failed_truncated != 0) {
        return Err(ScanError::RootInvalid(format!(
            "could not list all files in {root_label}"
        )));
    }
    let started = Instant::now();
    // 3. stat + unchanged check (mtime/size — optimization, never a
    //    security boundary: SECURITY review finding 12).
    let mut stats = Vec::with_capacity(files.len());
    for path in &files {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        match std::fs::symlink_metadata(path) {
            Ok(md) => stats.push((
                path.clone(),
                md.modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(-1),
                md.len() as i64,
            )),
            Err(e) => record_failure(
                &mut failed,
                &mut failed_truncated,
                FailedFile {
                    path: path.to_string_lossy().to_string(),
                    reason: format!("stat failed: {e}"),
                },
            ),
        }
    }

    // Unchanged = same path (NOCASE) with same mtime+size in the DB.
    let mut unchanged: u64 = 0;
    let mut changed: Vec<(PathBuf, i64, i64)> = Vec::new();
    {
        let mut stmt = conn
            .prepare("SELECT mtime, size FROM tracks WHERE path = ?1 COLLATE NOCASE")
            .map_err(ScanError::Sql)?;
        for (path, mtime, size) in stats {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let known = stmt
                .query_row(rusqlite::params![path.to_string_lossy()], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
                })
                .ok();
            if known == Some((mtime, size)) {
                unchanged += 1;
                p.unchanged += 1;
            } else {
                changed.push((path, mtime, size));
            }
        }
    }
    progress(&p);

    // 4. Parse changed files, normalize. Everything is parsed BEFORE any
    //    ingest so reconciliation can run first (delete-free
    //    ordering): a moved file's old row is re-pointed, then the upsert
    //    lands the fresh metadata on it. Memory note: the full changed-set
    //    batch is held in RAM (~1 KB/track); the 100k scale is benchmarked
    //    before any streaming rework (NFR-7 sampler still pending).
    let source = SymphoniaTags;
    let date_added = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let mut batch: Vec<NormalizedTrack> = Vec::with_capacity(changed.len());
    let mut albums_created: u64 = 0;
    let mut artists_created: u64 = 0;

    for (path, mtime, size) in &changed {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        match source.read(path) {
            Ok((tags, facts)) => {
                // Artwork pipeline: per-file bounded decode + cache
                // write; failures/skips never fail the track. Runs BEFORE
                // normalize consumes `tags`.
                let art_rel = match &tags.artwork {
                    Some(art) => match crate::artwork::process_and_cache(art, cache_root) {
                        crate::artwork::ArtOutcome::Cached(cached) => Some(cached.rel_path),
                        crate::artwork::ArtOutcome::IoFailed(e) => {
                            record_failure(
                                &mut failed,
                                &mut failed_truncated,
                                FailedFile {
                                    path: path.to_string_lossy().to_string(),
                                    reason: format!("artwork cache write failed: {e}"),
                                },
                            );
                            None
                        }
                        crate::artwork::ArtOutcome::Skipped => None,
                    },
                    None => None,
                };
                let mut normalized = normalize(&path.to_string_lossy(), tags, *mtime, *size);
                normalized.duration_sec = facts.duration_sec;
                normalized.sample_rate = facts.sample_rate.map(i64::from);
                normalized.art_rel = art_rel;
                batch.push(normalized);
            }
            Err(e) => {
                record_failure(
                    &mut failed,
                    &mut failed_truncated,
                    FailedFile {
                        path: path.to_string_lossy().to_string(),
                        reason: format!("parse failed: {e}"),
                    },
                );
                p.failed += 1;
            }
        }
    }
    progress(&p);

    // 5. Reconcile (FR-L11/ER-3) BEFORE ingesting: flag missing rows,
    //    re-link unambiguous moves (id — and user state — preserved).
    //    Relink matching is skipped above MAX_RELINK_CANDIDATES changed
    //    files (bounded working set at hostile
    //    scale — the scan degrades to flag-only, never to unbounded RAM).
    //    On CANCELLATION the partial batch is DISCARDED entirely (see
    //    review finding 5): ingesting a partial changed-set without
    //    reconcile would insert a moved file as a fresh row while its old
    //    row stays unflagged — permanent duplicates the grace window can
    //    never heal. Cancellation keeps completed transactions only.
    let cancelled_mid_parse = cancel.load(Ordering::Relaxed);
    let reconcile = if cancelled_mid_parse {
        Default::default()
    } else if let Some(dir) = reconcile_dir {
        if batch.len() > MAX_RELINK_CANDIDATES {
            crate::reconcile::reconcile_root(conn, dir, &files, &[], date_added)
                .map_err(ScanError::Sql)?
        } else {
            crate::reconcile::reconcile_root(conn, dir, &files, &batch, date_added)
                .map_err(ScanError::Sql)?
        }
    } else {
        // File-list imports (manual selection) skip reconciliation: a
        // selection is NOT the complete listing of any directory, so the
        // full-listing relink/flag semantics would false-flag sibling
        // tracks. Folder rescans still reconcile normally.
        Default::default()
    };

    // 6. Ingest in bounded chunks (V1 plan §9 ~200 files per transaction).
    let mut ingested: u64 = 0;
    if !cancelled_mid_parse {
        for chunk in batch.chunks(options.batch_size.max(1)) {
            let counts = commit(conn, &mut chunk.to_vec(), date_added).map_err(ScanError::Sql)?;
            ingested += counts.tracks_upserted;
            albums_created += counts.albums_created;
            artists_created += counts.artists_created;
            p.ingested = ingested;
            progress(&p);
            if cancel.load(Ordering::Relaxed) {
                break;
            }
        }
    }
    p.ingested = ingested;
    progress(&p);

    // Artwork orphan GC (arch review #17): cache files no longer referenced
    // by any album are removed after the scan.
    if !cancelled_mid_parse {
        let referenced: std::collections::HashSet<String> = {
            let mut stmt = conn
                .prepare("SELECT DISTINCT artpath FROM albums WHERE artpath IS NOT NULL")
                .map_err(ScanError::Sql)?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(ScanError::Sql)?;
            rows.flatten().collect()
        };
        crate::artwork::gc_orphans(cache_root, &referenced);
    }

    let report = ScanReport {
        root: root_label,
        files_seen: files.len() as u64,
        ingested,
        unchanged,
        skipped_unsupported,
        failed,
        failed_truncated,
        missing_flagged: reconcile.missing_flagged,
        relinked: reconcile.relinked,
        reconcile_ambiguous: reconcile.ambiguous,
        cancelled: cancel.load(Ordering::Relaxed),
        elapsed_ms: started.elapsed().as_millis(),
        albums_created,
        artists_created,
    };
    Ok(ScanOutcome { report })
}

/// Scan an explicit list of files (manual import / drag-and-drop, FR-L12):
/// same dedupe and upsert pipeline as the folder scan, but no location is
/// registered and no reconciliation runs (see scan_paths). Link paths are
/// refused per policy; unsupported extensions are counted, not collected.
pub fn scan_file_list(
    conn: &Connection,
    requested: &[PathBuf],
    cache_root: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(&ScanProgress),
    options: ScanOptions,
) -> Result<ScanOutcome, ScanError> {
    let mut files: Vec<PathBuf> = Vec::with_capacity(requested.len());
    let mut skipped_unsupported: u64 = 0;
    let mut failed = Vec::new();
    let mut failed_truncated: u64 = 0;
    let mut p = ScanProgress::default();
    for path in requested {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if is_link_path(path) {
            continue;
        }
        if !is_supported(path) {
            skipped_unsupported += 1;
            p.skipped_unsupported += 1;
            continue;
        }
        match canonicalize_visible(path) {
            Ok(visible) if visible.is_file() => {
                files.push(visible);
                p.files_seen += 1;
            }
            Ok(_) => record_failure(
                &mut failed,
                &mut failed_truncated,
                FailedFile {
                    path: path.to_string_lossy().to_string(),
                    reason: "not a regular file".to_string(),
                },
            ),
            Err(e) => record_failure(
                &mut failed,
                &mut failed_truncated,
                FailedFile {
                    path: path.to_string_lossy().to_string(),
                    reason: format!("unreadable: {e}"),
                },
            ),
        }
    }
    progress(&p);
    scan_paths(
        conn,
        files,
        cache_root,
        cancel,
        progress,
        options,
        "selected files".to_string(),
        None,
        skipped_unsupported,
        failed,
        failed_truncated,
        p,
    )
}

fn commit(
    conn: &Connection,
    batch: &mut Vec<NormalizedTrack>,
    date_added: i64,
) -> Result<crate::ingest::IngestCounts, rusqlite::Error> {
    let counts = crate::ingest::upsert_tracks(conn, batch, date_added).map_err(|e| match e {
        crate::ingest::IngestError::Sql(e) => e,
    })?;
    batch.clear();
    Ok(counts)
}

/// Depth-first enumeration. Junctions/symlinks are skipped (path policy);
/// permission errors become controlled failures; unsupported extensions
/// are counted, not collected.
#[allow(clippy::too_many_arguments)]
fn enumerate(
    dir: &Path,
    depth: usize,
    cancel: &AtomicBool,
    files: &mut Vec<PathBuf>,
    skipped_unsupported: &mut u64,
    failed: &mut Vec<FailedFile>,
    failed_truncated: &mut u64,
    p: &mut ScanProgress,
) {
    if cancel.load(Ordering::Relaxed) || depth > MAX_DEPTH {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            record_failure(
                failed,
                failed_truncated,
                FailedFile {
                    path: dir.to_string_lossy().to_string(),
                    reason: format!("read_dir failed: {e}"),
                },
            );
            p.failed += 1;
            return;
        }
    };
    for entry in entries {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                record_failure(
                    failed,
                    failed_truncated,
                    FailedFile {
                        path: dir.to_string_lossy().into_owned(),
                        reason: format!("directory entry failed: {error}"),
                    },
                );
                p.failed += 1;
                continue;
            }
        };
        let path = entry.path();
        // Link check runs BEFORE the dir/file branch split: file symlinks
        // (innocent.mp3 -> outside.mp3) must be skipped exactly like
        // directory junctions — SECURITY.md §2 scopes reads to declared
        // roots (security review finding 3). Directory links would already
        // fail is_dir() (entry.file_type() does not follow), but the
        // explicit check keeps the policy in one place.
        if is_link_path(&path) {
            continue;
        }
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(e) => {
                record_failure(
                    failed,
                    failed_truncated,
                    FailedFile {
                        path: path.to_string_lossy().to_string(),
                        reason: format!("file_type failed: {e}"),
                    },
                );
                p.failed += 1;
                continue;
            }
        };
        if file_type.is_dir() {
            enumerate(
                &path,
                depth + 1,
                cancel,
                files,
                skipped_unsupported,
                failed,
                failed_truncated,
                p,
            );
        } else if is_supported(&path) {
            files.push(path);
            p.files_seen += 1;
        } else {
            *skipped_unsupported += 1;
            p.skipped_unsupported += 1;
        }
    }
}

fn is_supported(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| SUPPORTED_EXTENSIONS.contains(&e.to_lowercase().as_str()))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_directory_listing_does_not_mark_tracks_missing() {
        let conn = Connection::open_in_memory().unwrap();
        op_db::migrate(&conn, None).unwrap();
        let root =
            std::env::temp_dir().join(format!("op-incomplete-listing-{}", std::process::id()));
        assert!(!root.exists());
        let path = root.join("unreadable-folder").join("track.wav");
        let track = normalize(&path.to_string_lossy(), Default::default(), 1, 128);
        crate::ingest::upsert_tracks(&conn, &[track], 1).unwrap();

        let outcome = scan_paths(
            &conn,
            Vec::new(),
            &root,
            &AtomicBool::new(false),
            |_| {},
            ScanOptions::default(),
            root.to_string_lossy().into_owned(),
            Some(&root),
            0,
            vec![FailedFile {
                path: path.parent().unwrap().to_string_lossy().into_owned(),
                reason: "directory is temporarily unreadable".to_string(),
            }],
            0,
            ScanProgress::default(),
        );

        let flags: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM tracks WHERE missing_since IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(flags, 0);
        assert!(matches!(outcome, Err(ScanError::RootInvalid(_))));
    }
}
