//! Normalization (deterministic fallback policy) + transactional batch
//! upsert into the migration-0002 schema (ARCHITECTURE.md §4; V1 plan §9
//! stage "batched transactional upsert"). Metadata parsing stays upstream
//! in `tags.rs` — this module never opens audio files.

use rusqlite::Connection;

use crate::tags::TagData;

/// A fully-normalized track ready for persistence (no Option title/album —
/// fallbacks are applied here, deterministically).
#[derive(Debug, Clone)]
pub struct NormalizedTrack {
    /// Visible canonical path (SECURITY.md §2; no `\\?\` prefixes stored).
    pub path: String,
    pub title: String,
    pub track_no: Option<i64>,
    pub disc_no: Option<i64>,
    pub duration_sec: Option<f64>,
    pub sample_rate: Option<i64>,
    pub genre: Option<String>,
    pub year: Option<i64>,
    pub mtime: i64,
    pub size: i64,
    /// Ordered main credits (FR-L6); multi-artist split per the policy below.
    pub main_artists: Vec<String>,
    pub featured_artists: Vec<String>,
    pub album: String,
    pub album_artist: Option<String>,
    pub compilation: bool,
    /// Relative cached-thumbnail path (artwork pipeline); set by
    /// the scan after per-file processing, never by normalize itself.
    pub art_rel: Option<String>,
}

/// Deterministic fallback policy (no fabricated metadata):
/// - title missing → file stem
/// - artist missing → album artist → "Unknown Artist" (main credits are
///   never empty — the artist entity always exists)
/// - album missing → "Unknown Album"
/// - album artist missing → "Various Artists" iff compilation, else the
///   first main artist (which itself has the Unknown Artist fallback)
/// - compilation = tag flag OR album-artist "Various Artists" sentinel
///   (arch review #5)
/// - multi-artist split on `;` and `feat./ft./featuring` only; `&` is NOT a
///   separator (Simon & Garfunkel stays one credit) — v1 policy, recorded.
pub fn normalize(path: &str, tags: TagData, mtime: i64, size: i64) -> NormalizedTrack {
    let title = tags
        .title
        .clone()
        .unwrap_or_else(|| file_stem(path).to_string());
    let (mut main, featured) = split_credits(tags.artist.as_deref());

    let compilation = tags.compilation || is_various_artists(tags.album_artist.as_deref());

    // Main credits are never empty (the artist entity always resolves).
    if main.is_empty() {
        main.push(
            tags.album_artist
                .clone()
                .unwrap_or_else(|| "Unknown Artist".to_string()),
        );
    }

    let album_artist = match tags.album_artist.clone() {
        Some(a) => Some(a),
        None if compilation => Some("Various Artists".to_string()),
        None => main.first().cloned(),
    };

    NormalizedTrack {
        path: path.to_string(),
        title,
        track_no: tags.track_no.map(|n| n.min(i64::MAX as u64) as i64),
        disc_no: tags.disc_no.map(|n| n.min(i64::MAX as u64) as i64),
        duration_sec: None,
        sample_rate: None,
        genre: tags.genre,
        year: tags.year,
        mtime,
        size,
        main_artists: main,
        featured_artists: featured,
        album: tags.album.unwrap_or_else(|| "Unknown Album".to_string()),
        album_artist,
        compilation,
        art_rel: None,
    }
}

fn file_stem(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

fn is_various_artists(text: Option<&str>) -> bool {
    matches!(text, Some(a) if a.trim().eq_ignore_ascii_case("various artists"))
}

/// Split a raw artist tag into (main, featured). Deterministic, conservative.
fn split_credits(raw: Option<&str>) -> (Vec<String>, Vec<String>) {
    let Some(raw) = raw else {
        return (Vec::new(), Vec::new());
    };
    let mut main = Vec::new();
    let mut featured = Vec::new();
    for segment in raw.split(';') {
        let segment = segment.trim();
        if segment.is_empty() {
            continue;
        }
        // feat./ft./featuring (case-insensitive) — everything after the
        // first marker is a featured credit; the text before stays main.
        // ASCII-only fold: `to_lowercase()` can change byte lengths under
        // Unicode case folding (e.g. U+0130), which would make `idx` an
        // invalid index into `segment` (wrong split, potential panic).
        let lower = segment.to_ascii_lowercase();
        let marker = [" feat. ", " ft. ", " featuring ", " feat ", " ft "]
            .iter()
            .find_map(|m| lower.find(m).map(|idx| (idx, m.len())));
        if let Some((idx, mlen)) = marker {
            // 1:1 byte mapping ⇒ boundaries in `lower` are boundaries in
            // `segment` at the same offsets.
            let head = segment[..idx].trim();
            let tail = &segment[idx + mlen..];
            if !head.is_empty() {
                main.push(head.to_string());
            }
            for part in tail.split(',') {
                let part = part.trim();
                if !part.is_empty() {
                    featured.push(part.to_string());
                }
            }
        } else {
            main.push(segment.to_string());
        }
    }
    (main, featured)
}

/// The album identity expression — must match migration 0002's unique
/// index EXACTLY (keeps resolution index-backed and consistent).
pub const ALBUM_IDENTITY_EXPR: &str = "COALESCE(mb_album_id, \
     'k:' || COALESCE(album_artist_id, -1) || ':' \
     || lower(title) || ':' || COALESCE(year, -1))";

#[derive(Debug, Default, Clone, Copy)]
pub struct IngestCounts {
    pub tracks_upserted: u64,
    pub albums_created: u64,
    pub artists_created: u64,
}

#[derive(Debug)]
pub enum IngestError {
    Sql(rusqlite::Error),
}

impl std::fmt::Display for IngestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IngestError::Sql(e) => write!(f, "database error: {e}"),
        }
    }
}

impl std::error::Error for IngestError {}

/// Upsert a batch of normalized tracks in ONE `BEGIN IMMEDIATE`
/// transaction (same pattern as `op_db::migrate`: explicit SQL transaction
/// against `&Connection`, safe under the shell's state mutex). Rescans are
/// idempotent: track identity = path (NOCASE), album identity = the
/// expression index, artist identity = NOCASE name. `date_added` is set on
/// insert only. Track credits are replaced per track (same transaction).
pub fn upsert_tracks(
    conn: &Connection,
    batch: &[NormalizedTrack],
    date_added: i64,
) -> Result<IngestCounts, IngestError> {
    // Removed-track guard (migration 0012): a user-removed track whose file
    // is still inside a registered folder must not be re-ingested by the
    // next scan. Paths match the scanner's canonical-visible form with
    // NOCASE collation. Restoring a track deletes its guard row, so this
    // filter is the ONLY mechanism — no rescan trigger is needed.
    // Filtered entries are simply absent (not failures); report counters
    // never see them.
    let kept: Vec<NormalizedTrack> = batch
        .iter()
        .filter(|track| {
            conn.query_row(
                "SELECT 1 FROM removed_tracks WHERE path = ?1",
                rusqlite::params![track.path],
                |row| row.get::<_, i64>(0),
            )
            .is_err()
        })
        .cloned()
        .collect();
    let batch = &kept;
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(IngestError::Sql)?;
    let outcome = (|| -> Result<IngestCounts, IngestError> {
        let mut counts = IngestCounts::default();
        for track in batch {
            let main_id = resolve_artist(conn, &track.main_artists[0], &mut counts)?;
            let album_id = resolve_album(
                conn,
                &track.album,
                main_id,
                track.album_artist.as_deref(),
                track.year,
                track.compilation,
                &mut counts,
            )?;

            if let Some(rel) = &track.art_rel {
                conn.execute(
                    "UPDATE albums SET artpath = COALESCE(artpath, ?1) WHERE id = ?2",
                    rusqlite::params![rel, album_id],
                )
                .map_err(IngestError::Sql)?;
            }

            let search_title = track.title.clone();
            let search_artists = track
                .main_artists
                .iter()
                .chain(track.featured_artists.iter())
                .cloned()
                .collect::<Vec<_>>()
                .join("; ");
            let search_album = track.album.clone();
            let search_albumartist = track.album_artist.clone().unwrap_or_default();

            conn.execute(
                "INSERT INTO tracks (path, album_id, title, track_no, disc_no,
                                     duration_sec, sample_rate, genre, mtime, size,
                                     date_added, search_title, search_artists,
                                     search_album, search_albumartist)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                 ON CONFLICT (path) DO UPDATE SET
                     album_id = excluded.album_id,
                     title = excluded.title,
                     track_no = excluded.track_no,
                     disc_no = excluded.disc_no,
                     duration_sec = excluded.duration_sec,
                     sample_rate = excluded.sample_rate,
                     genre = excluded.genre,
                     mtime = excluded.mtime,
                     size = excluded.size,
                     search_title = excluded.search_title,
                     search_artists = excluded.search_artists,
                     search_album = excluded.search_album,
                     search_albumartist = excluded.search_albumartist,
                     -- The file is present again (FR-L11): clear the flag.
                     missing_since = NULL",
                rusqlite::params![
                    track.path,
                    album_id,
                    track.title,
                    track.track_no,
                    track.disc_no,
                    track.duration_sec,
                    track.sample_rate,
                    track.genre,
                    track.mtime,
                    track.size,
                    date_added,
                    search_title,
                    search_artists,
                    search_album,
                    search_albumartist,
                ],
            )
            .map_err(IngestError::Sql)?;
            counts.tracks_upserted += 1;

            let track_id: i64 = conn
                .query_row(
                    "SELECT id FROM tracks WHERE path = ?1 COLLATE NOCASE",
                    rusqlite::params![track.path],
                    |row| row.get(0),
                )
                .map_err(IngestError::Sql)?;

            conn.execute(
                "DELETE FROM track_artists WHERE track_id = ?1",
                rusqlite::params![track_id],
            )
            .map_err(IngestError::Sql)?;
            let credits = track
                .main_artists
                .iter()
                .map(|a| (a, "main"))
                .chain(track.featured_artists.iter().map(|a| (a, "featured")))
                .enumerate();
            for (ord, (artist, role)) in credits {
                let artist_id = resolve_artist(conn, artist, &mut counts)?;
                conn.execute(
                    "INSERT INTO track_artists (track_id, artist_id, role, ord)
                     VALUES (?1, ?2, ?3, ?4)",
                    rusqlite::params![track_id, artist_id, role, ord as i64],
                )
                .map_err(IngestError::Sql)?;
            }
        }
        Ok(counts)
    })();
    match outcome {
        Ok(counts) => {
            conn.execute_batch("COMMIT").map_err(IngestError::Sql)?;
            Ok(counts)
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(err)
        }
    }
}

/// Resolve-or-create an artist entity by NOCASE name (ARCHITECTURE.md §4:
/// real artist entities; deterministic under the single-writer model).
fn resolve_artist(
    conn: &Connection,
    name: &str,
    counts: &mut IngestCounts,
) -> Result<i64, IngestError> {
    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM artists WHERE name = ?1 COLLATE NOCASE",
            rusqlite::params![name],
            |row| row.get(0),
        )
        .ok();
    if let Some(id) = existing {
        return Ok(id);
    }
    conn.execute(
        "INSERT INTO artists (name) VALUES (?1)",
        rusqlite::params![name],
    )
    .map_err(IngestError::Sql)?;
    counts.artists_created += 1;
    Ok(conn.last_insert_rowid())
}

/// Resolve-or-create the album via the identity expression. `year`
/// participates in identity: an album without a year matches only other
/// year-less rows.
#[allow(clippy::too_many_arguments)]
fn resolve_album(
    conn: &Connection,
    title: &str,
    main_artist_id: i64,
    album_artist_text: Option<&str>,
    year: Option<i64>,
    compilation: bool,
    counts: &mut IngestCounts,
) -> Result<i64, IngestError> {
    // The Rust-side key MUST match the SQLite side of the identity
    // expression. SQLite's lower() folds ASCII only, so this fold must be
    // ASCII-only too: full Unicode folding here would make case-variant
    // non-ASCII titles miss the existing album (duplicate rows on rescan).
    let key = format!(
        "k:{}:{}:{}",
        main_artist_id,
        title.to_ascii_lowercase(),
        year.unwrap_or(-1)
    );
    let existing: Option<i64> = conn
        .query_row(
            &format!("SELECT id FROM albums WHERE {ALBUM_IDENTITY_EXPR} = ?1"),
            rusqlite::params![key],
            |row| row.get(0),
        )
        .ok();
    if let Some(id) = existing {
        return Ok(id);
    }
    conn.execute(
        "INSERT INTO albums (title, album_artist_id, album_artist_text, year, compilation)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![
            title,
            main_artist_id,
            album_artist_text.unwrap_or_default(),
            year,
            i64::from(compilation)
        ],
    )
    .map_err(IngestError::Sql)?;
    counts.albums_created += 1;
    Ok(conn.last_insert_rowid())
}

// ---------------------------------------------------------------------------
// Removal + restore (removed-track guard, migration 0012). These live beside
// the upsert because they are the other half of the write path: a removal
// must leave a guard row exactly where the upsert's skip filter looks.
// ---------------------------------------------------------------------------

/// Removal error: the requested track or location does not exist.
#[derive(Debug)]
pub enum RemovalError {
    /// No track row for the id.
    UnknownTrack(i64),
    /// No library location row for the id.
    UnknownLocation(i64),
    Sql(rusqlite::Error),
}

impl std::fmt::Display for RemovalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RemovalError::UnknownTrack(id) => write!(f, "track {id} is not in the library"),
            RemovalError::UnknownLocation(id) => write!(f, "library location {id} not found"),
            RemovalError::Sql(e) => write!(f, "database error: {e}"),
        }
    }
}

impl std::error::Error for RemovalError {}

/// One row of [`list_removed_tracks`].
#[derive(Debug, Clone, serde::Serialize)]
pub struct RemovedTrack {
    pub path: String,
    pub removed_at: i64,
}

/// Remove ONE track from the library (the DB row only — the audio file on
/// disk is never read, moved, or deleted) and record its path in
/// `removed_tracks` so the next scan cannot re-ingest it while the file
/// still sits inside a registered folder. Works for PRESENT and
/// missing-flagged rows alike; playlist entries and favorites cascade via
/// FK; the FTS trigger cleans the search index in the same statement.
/// Returns the guarded path (the shell uses it to purge queue entries).
pub fn remove_track(conn: &Connection, track_id: i64) -> Result<String, RemovalError> {
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(RemovalError::Sql)?;
    let outcome = (|| -> Result<String, RemovalError> {
        let path: String = conn
            .query_row("SELECT path FROM tracks WHERE id = ?1", [track_id], |row| {
                row.get(0)
            })
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => RemovalError::UnknownTrack(track_id),
                other => RemovalError::Sql(other),
            })?;
        // The delete cascades playlists/favorites and fires the FTS trigger;
        // the guard row makes the removal survive the next scan.
        conn.execute("DELETE FROM tracks WHERE id = ?1", [track_id])
            .map_err(RemovalError::Sql)?;
        // OR REPLACE: re-adding + re-removing the same path refreshes the
        // timestamp instead of erroring on the NOCASE PK.
        conn.execute(
            "INSERT INTO removed_tracks (path, removed_at) VALUES (?1, strftime('%s','now'))
             ON CONFLICT(path) DO UPDATE SET removed_at = excluded.removed_at",
            rusqlite::params![path],
        )
        .map_err(RemovalError::Sql)?;
        Ok(path)
    })();
    match outcome {
        Ok(path) => {
            conn.execute_batch("COMMIT").map_err(RemovalError::Sql)?;
            Ok(path)
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(err)
        }
    }
}

/// Remove every track under one registered library location (folder
/// removal): the tracks' DB rows go (files untouched), each path is
/// guarded, and the location row itself is deleted. Returns the removed
/// track ids (the shell purges queue entries).
pub fn remove_location(conn: &Connection, location_id: i64) -> Result<Vec<i64>, RemovalError> {
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(RemovalError::Sql)?;
    let outcome = (|| -> Result<Vec<i64>, RemovalError> {
        let root: String = conn
            .query_row(
                "SELECT path FROM library_locations WHERE id = ?1",
                [location_id],
                |row| row.get(0),
            )
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => RemovalError::UnknownLocation(location_id),
                other => RemovalError::Sql(other),
            })?;
        // Prefix match on the SEPARATOR boundary in a separator-normalized,
        // case-folded space (the same folding paths_overlap uses). The
        // canonical form both sides store makes backslash/slash the only
        // drift; a functional compare avoids LIKE-escape pitfalls when the
        // root itself contains % or _. Folder removal is a rare operation,
        // so the full-scan compare is acceptable.
        let norm = |s: &str| s.to_lowercase().replace('\\', "/");
        let prefix = format!("{}/", norm(&root));
        let mut stmt = conn
            .prepare("SELECT id, path FROM tracks")
            .map_err(RemovalError::Sql)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(RemovalError::Sql)?;
        let removed: Vec<(i64, String)> = rows
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(RemovalError::Sql)?
            .into_iter()
            .filter(|(_, path)| norm(path).starts_with(&prefix))
            .collect();
        drop(stmt);
        for (id, path) in &removed {
            // Cascade cleans playlists/favorites; the FTS trigger fires here.
            conn.execute("DELETE FROM tracks WHERE id = ?1", [id])
                .map_err(RemovalError::Sql)?;
            // OR REPLACE: same refresh-on-conflict semantics as remove_track.
            conn.execute(
                "INSERT INTO removed_tracks (path, removed_at) VALUES (?1, strftime('%s','now'))
                 ON CONFLICT(path) DO UPDATE SET removed_at = excluded.removed_at",
                rusqlite::params![path],
            )
            .map_err(RemovalError::Sql)?;
        }
        conn.execute("DELETE FROM library_locations WHERE id = ?1", [location_id])
            .map_err(RemovalError::Sql)?;
        Ok(removed.into_iter().map(|(id, _)| id).collect())
    })();
    match outcome {
        Ok(ids) => {
            conn.execute_batch("COMMIT").map_err(RemovalError::Sql)?;
            Ok(ids)
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(err)
        }
    }
}

/// List the removed-track guard rows (the Restore control's data), oldest
/// removal first so the list is stable across rescans.
pub fn list_removed_tracks(conn: &Connection) -> Result<Vec<RemovedTrack>, RemovalError> {
    let mut stmt = conn
        .prepare("SELECT path, removed_at FROM removed_tracks ORDER BY removed_at, path")
        .map_err(RemovalError::Sql)?;
    let rows = stmt
        .query_map([], |row| {
            Ok(RemovedTrack {
                path: row.get(0)?,
                removed_at: row.get(1)?,
            })
        })
        .map_err(RemovalError::Sql)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(RemovalError::Sql)
}

/// Clear guard rows so the next scan re-ingests the paths. `None` clears
/// every row (Restore all); `Some(path)` clears one (Restore per item).
/// Returns the number of rows cleared. The CALLER triggers the rescan —
/// the scanner owns ingestion, and the guard filter is the only mechanism
/// (see `upsert_tracks`), so clearing + scanning is the whole contract.
pub fn restore_removed_tracks(
    conn: &Connection,
    path: Option<&str>,
) -> Result<usize, RemovalError> {
    let cleared = match path {
        Some(p) => conn
            .execute(
                "DELETE FROM removed_tracks WHERE path = ?1",
                rusqlite::params![p],
            )
            .map_err(RemovalError::Sql)?,
        None => conn
            .execute("DELETE FROM removed_tracks", [])
            .map_err(RemovalError::Sql)?,
    };
    Ok(cleared)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().expect("db");
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        op_db::migrate(&conn, None).expect("migrations");
        conn
    }

    fn sample(path: &str, title: &str, artist: &str, album: &str) -> NormalizedTrack {
        let mut t = normalize(
            path,
            TagData {
                title: Some(title.to_string()),
                artist: Some(artist.to_string()),
                album: Some(album.to_string()),
                ..Default::default()
            },
            100,
            200,
        );
        t.duration_sec = Some(2.0);
        t.sample_rate = Some(44100);
        t
    }

    #[test]
    fn upsert_is_idempotent_across_rescans() {
        let conn = db();
        let batch = vec![sample(r"C:\M\a.mp3", "Fjord", "Aurora Nord", "Nordlys")];
        let first = upsert_tracks(&conn, &batch, 1000).expect("first");
        let second = upsert_tracks(&conn, &batch, 2000).expect("rescan");
        assert_eq!(first.tracks_upserted, 1);
        assert_eq!(second.tracks_upserted, 1);
        let (tracks, artists, albums): (i64, i64, i64) = conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM tracks), \
                        (SELECT COUNT(*) FROM artists), \
                        (SELECT COUNT(*) FROM albums)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .expect("counts");
        assert_eq!(
            (tracks, artists, albums),
            (1, 1, 1),
            "rescan duplicates nothing"
        );
        // date_added is insert-only.
        let added: i64 = conn
            .query_row("SELECT date_added FROM tracks", [], |r| r.get(0))
            .expect("date_added");
        assert_eq!(added, 1000, "rescan must not bump date_added");
    }

    #[test]
    fn album_identity_groups_tracks_and_case_variants() {
        let conn = db();
        let batch = vec![
            sample(r"C:\M\1.mp3", "One", "Aurora Nord", "Nordlys"),
            sample(r"C:\M\2.mp3", "Two", "Aurora Nord", "nordlys"),
        ];
        upsert_tracks(&conn, &batch, 1000).expect("ingest");
        let albums: i64 = conn
            .query_row("SELECT COUNT(*) FROM albums", [], |r| r.get(0))
            .expect("albums");
        assert_eq!(albums, 1, "case-variant album titles share identity");
        let (album_id_a, album_id_b): (i64, i64) = conn
            .query_row(
                "SELECT (SELECT album_id FROM tracks WHERE title='One'), \
                        (SELECT album_id FROM tracks WHERE title='Two')",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("album ids");
        assert_eq!(album_id_a, album_id_b);
    }

    #[test]
    fn album_identity_matches_sqlite_ascii_folding_exactly() {
        // The Rust-side key must agree with SQLite's ASCII-only lower():
        // non-ASCII case variants are distinct under BOTH folds, so a
        // rescan never duplicates them and never misses (regression for
        // the to_ascii_lowercase fix in resolve_album).
        let conn = db();
        // "Ànima" vs "ÀNIMA": SQLite lower() folds the ASCII N-I-M-A, so
        // both folds agree these are ONE album.
        let batch = vec![
            sample(r"C:\M\1.mp3", "One", "Aurora Nord", "Ànima"),
            sample(r"C:\M\2.mp3", "Two", "Aurora Nord", "ÀNIMA"),
        ];
        upsert_tracks(&conn, &batch, 1000).expect("ingest");
        let albums: i64 = conn
            .query_row("SELECT COUNT(*) FROM albums", [], |r| r.get(0))
            .expect("albums");
        assert_eq!(
            albums, 1,
            "ASCII-letter case variants share identity on both folds"
        );
        // "ànima" differs from "Ànima" in a NON-ASCII letter: distinct under
        // SQLite's ASCII-only lower() AND the Rust ASCII fold — consistent,
        // so a rescan neither duplicates nor misses.
        let batch2 = vec![sample(r"C:\M\3.mp3", "Three", "Aurora Nord", "ànima")];
        upsert_tracks(&conn, &batch2, 1000).expect("ingest 2");
        let albums2: i64 = conn
            .query_row("SELECT COUNT(*) FROM albums", [], |r| r.get(0))
            .expect("albums2");
        assert_eq!(
            albums2, 2,
            "non-ASCII letter case variants are distinct on both folds"
        );
        // Same-fold re-ingest still reuses the album (no duplicates).
        let batch3 = vec![sample(r"C:\M\4.mp3", "Four", "Aurora Nord", "ÀNIMA")];
        upsert_tracks(&conn, &batch3, 1000).expect("ingest 3");
        let albums3: i64 = conn
            .query_row("SELECT COUNT(*) FROM albums", [], |r| r.get(0))
            .expect("albums3");
        assert_eq!(albums3, 2, "same-fold re-ingest reuses the album");
    }

    #[test]
    fn fallbacks_are_deterministic_for_untagged_files() {
        // POSIX twin of the Windows literal keeps the stem-fallback
        // assertion meaningful on Linux (where the Windows literal is
        // one opaque path component).
        let path = if cfg!(windows) {
            r"C:\M\some song.mp3".to_string()
        } else {
            "/tmp/op-ingest-fixture/some song.mp3".to_string()
        };
        let t = normalize(&path, TagData::default(), 1, 2);
        assert_eq!(t.title, "some song", "title falls back to file stem");
        assert_eq!(t.album, "Unknown Album");
        assert_eq!(t.main_artists, vec!["Unknown Artist".to_string()]);
        assert_eq!(t.album_artist, Some("Unknown Artist".to_string()));
        assert!(!t.compilation);
    }

    #[test]
    fn credits_split_on_semicolon_and_feat_only() {
        let (main, featured) = split_credits(Some("Aurora Nord; Koda West feat. Studio Choir"));
        assert_eq!(main, vec!["Aurora Nord", "Koda West"]);
        assert_eq!(featured, vec!["Studio Choir"]);
        let (main2, featured2) = split_credits(Some("Simon & Garfunkel"));
        assert_eq!(main2, vec!["Simon & Garfunkel"], "'&' is not a separator");
        assert!(featured2.is_empty());
    }

    #[test]
    fn credits_survive_unicode_before_the_feat_marker() {
        // Hostile credit text (security review finding 1, empirically
        // panic-inducing under the old full-Unicode fold):
        // - 'İ' (U+0130) EXPANDS 2→3 bytes when lowercased
        // - 'ẞ' (U+1E9E) SHRINKS 3→2 bytes when lowercased
        // either shift made the folded-string marker index an invalid
        // slicing index into the original (panic mid-char or silent
        // credit corruption). The ASCII-only fold removes the entire class.
        let (main, featured) = split_credits(Some("Şemsa İdik feat. Chorus"));
        assert_eq!(main, vec!["Şemsa İdik"]);
        assert_eq!(featured, vec!["Chorus"]);
        // 'İ' immediately before the marker + CJK tail (reviewer panic case).
        let (main2, featured2) = split_credits(Some("İ feat. 日本"));
        assert_eq!(main2, vec!["İ"]);
        assert_eq!(featured2, vec!["日本"]);
        // 'ẞ' shrinkage before the marker + emoji tail.
        let (main3, featured3) = split_credits(Some("ẞ ft. 😀"));
        assert_eq!(main3, vec!["ẞ"]);
        assert_eq!(featured3, vec!["😀"]);
        // Multibyte-only text with no marker passes through untouched.
        let (main4, featured4) = split_credits(Some("坂本龍一"));
        assert_eq!(main4, vec!["坂本龍一"]);
        assert!(featured4.is_empty());
    }

    #[test]
    fn various_artists_sentinel_marks_compilation() {
        let t = normalize(
            r"C:\M\x.mp3",
            TagData {
                artist: Some("A".into()),
                album_artist: Some("Various Artists".into()),
                ..Default::default()
            },
            1,
            2,
        );
        assert!(t.compilation);
        assert_eq!(t.album_artist.as_deref(), Some("Various Artists"));
    }

    #[test]
    fn search_columns_and_fts_stay_in_sync_through_upsert() {
        let conn = db();
        let batch = vec![sample(
            r"C:\M\a.mp3",
            "Fjord Song",
            "Aurora Nord",
            "Nordlys",
        )];
        upsert_tracks(&conn, &batch, 1000).expect("ingest");
        let hits: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM search_idx WHERE search_idx MATCH 'fjord'",
                [],
                |r| r.get(0),
            )
            .expect("fts");
        assert_eq!(hits, 1, "upserted search text is indexed");
    }

    /// Removed-track guard (migration 0012): an upsert batch entry whose
    /// path sits in `removed_tracks` is skipped entirely (the scanner's
    /// "never re-ingest a user-removed track" rule), and deleting the guard
    /// row lets the same path ingest again (the Restore flow).
    #[test]
    fn removed_paths_are_skipped_until_the_guard_row_is_cleared() {
        let conn = Connection::open_in_memory().expect("db");
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        op_db::migrate(&conn, None).expect("migrations");
        let kept = sample(r"C:\M\kept.mp3", "Kept", "A", "AL");
        let guarded = sample(r"C:\M\gone.mp3", "Gone", "A", "AL");
        conn.execute(
            "INSERT INTO removed_tracks (path, removed_at) VALUES (?1, 1700000000)",
            rusqlite::params![guarded.path],
        )
        .expect("guard row");
        upsert_tracks(&conn, &[kept.clone(), guarded.clone()], 1).expect("ingest");

        let gone: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM tracks WHERE path = ?1",
                rusqlite::params![guarded.path],
                |r| r.get(0),
            )
            .expect("gone count");
        let present: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM tracks WHERE path = ?1",
                rusqlite::params![kept.path],
                |r| r.get(0),
            )
            .expect("kept count");
        assert_eq!(gone, 0, "a removed path is never re-ingested");
        assert_eq!(present, 1, "unguarded siblings ingest normally");

        // Restore flow: clearing the row lets the next scan re-ingest.
        conn.execute(
            "DELETE FROM removed_tracks WHERE path = ?1",
            rusqlite::params![guarded.path],
        )
        .expect("restore");
        upsert_tracks(&conn, std::slice::from_ref(&guarded), 2).expect("re-ingest after restore");
        let back: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM tracks WHERE path = ?1",
                rusqlite::params![guarded.path],
                |r| r.get(0),
            )
            .expect("back count");
        assert_eq!(back, 1, "cleared guard lets the path ingest again");
    }

    /// Removal test fixture: two ingested tracks (one under a temp file on
    /// disk so "the audio file is never deleted" is provable), a playlist
    /// containing the first, and a favorite on it.
    fn removal_fixture() -> (Connection, i64, i64, std::path::PathBuf) {
        let conn = Connection::open_in_memory().expect("db");
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        op_db::migrate(&conn, None).expect("migrations");
        // Unique dir per test thread: parallel tests share the process and
        // would otherwise collide on the same temp path.
        let dir = std::env::temp_dir().join(format!(
            "op-remove-{}-{}",
            std::process::id(),
            std::thread::current()
                .name()
                .unwrap_or("t")
                .replace([':', ' '], "_")
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("song.mp3");
        std::fs::write(&file, b"payload").expect("write file");
        let a = sample(&file.to_string_lossy(), "A", "Artist", "AL");
        let b = sample(r"C:\M\other\keep.mp3", "B", "Artist", "AL");
        upsert_tracks(&conn, &[a, b], 1).expect("ingest");
        let id: i64 = conn
            .query_row("SELECT id FROM tracks WHERE title = 'A'", [], |r| r.get(0))
            .expect("track a id");
        let id_b: i64 = conn
            .query_row("SELECT id FROM tracks WHERE title = 'B'", [], |r| r.get(0))
            .expect("track b id");
        let playlist = crate::playlists::create_playlist(&conn, "P", 1).expect("playlist");
        crate::playlists::add_tracks(&conn, playlist, &[id]).expect("add to playlist");
        conn.execute(
            "INSERT INTO favorites (track_id, date_added) VALUES (?1, 1)",
            [id],
        )
        .expect("favorite");
        (conn, id, id_b, file)
    }

    #[test]
    fn remove_track_works_for_present_and_missing_and_never_touches_the_file() {
        let (conn, id, _id_b, file) = removal_fixture();
        // Present row: removal succeeds (the old missing-only rule is gone).
        let path = remove_track(&conn, id).expect("remove present track");
        assert!(path.ends_with("song.mp3"));
        assert!(file.exists(), "the audio file on disk must be untouched");
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))
            .expect("remaining rows");
        assert_eq!(rows, 1, "only the removed row is gone");
        // The guard row is recorded so the next scan skips the path.
        let guards: i64 = conn
            .query_row("SELECT COUNT(*) FROM removed_tracks", [], |r| r.get(0))
            .expect("guard rows");
        assert_eq!(guards, 1);
        // Missing-flagged row: same removal works.
        conn.execute(
            "UPDATE tracks SET missing_since = 1700000000 WHERE title = 'B'",
            [],
        )
        .expect("flag missing");
        let id_b: i64 = conn
            .query_row("SELECT id FROM tracks WHERE title = 'B'", [], |r| r.get(0))
            .expect("track b id");
        remove_track(&conn, id_b).expect("remove missing track");
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))
            .expect("rows after second removal");
        assert_eq!(rows, 0);
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn remove_track_cascades_playlists_and_favorites() {
        let (conn, id, _id_b, file) = removal_fixture();
        remove_track(&conn, id).expect("remove");
        let entries: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM playlist_tracks WHERE track_id = ?1",
                [id],
                |r| r.get(0),
            )
            .expect("playlist entries");
        assert_eq!(entries, 0, "playlist entries cascade via FK");
        let favs: i64 = conn
            .query_row("SELECT COUNT(*) FROM favorites", [], |r| r.get(0))
            .expect("favorites");
        assert_eq!(favs, 0, "favorites cascade via FK");
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn unknown_track_id_is_refused() {
        let (conn, _id, _id_b, file) = removal_fixture();
        let err = remove_track(&conn, 4242).expect_err("unknown refused");
        assert!(err.to_string().contains("not in the library"), "{err}");
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn remove_location_guards_its_tracks_and_deletes_the_location() {
        let (conn, _id, _id_b, file) = removal_fixture();
        conn.execute(
            "INSERT INTO library_locations (path, date_added) VALUES ('C:\\M', 1)",
            [],
        )
        .expect("location");
        let loc: i64 = conn
            .query_row("SELECT id FROM library_locations", [], |r| r.get(0))
            .expect("location id");
        let ids = remove_location(&conn, loc).expect("remove location");
        assert_eq!(ids.len(), 1, "only the track under the root is removed");
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))
            .expect("remaining tracks");
        assert_eq!(rows, 1, "the sibling root's track survives");
        let locations: i64 = conn
            .query_row("SELECT COUNT(*) FROM library_locations", [], |r| r.get(0))
            .expect("locations");
        assert_eq!(locations, 0, "the location row is deleted");
        let guards: i64 = conn
            .query_row("SELECT COUNT(*) FROM removed_tracks", [], |r| r.get(0))
            .expect("guards");
        assert_eq!(guards, 1, "each removed track is guarded");
        assert!(file.exists(), "files on disk are untouched");
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn restore_clears_guards_and_lists_what_is_gone() {
        let (conn, id, _id_b, file) = removal_fixture();
        let path = remove_track(&conn, id).expect("remove");
        let listed = list_removed_tracks(&conn).expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].path, path);
        // Per-item restore clears exactly that row.
        let cleared = restore_removed_tracks(&conn, Some(&path)).expect("restore one");
        assert_eq!(cleared, 1);
        assert!(
            list_removed_tracks(&conn).expect("list").is_empty(),
            "per-item restore empties the list"
        );
        // Restore-all path: remove two, clear all.
        let id_b: i64 = conn
            .query_row("SELECT id FROM tracks WHERE title = 'B'", [], |r| r.get(0))
            .expect("track b id");
        remove_track(&conn, id_b).expect("remove b");
        let cleared = restore_removed_tracks(&conn, None).expect("restore all");
        assert_eq!(cleared, 1);
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }
}
