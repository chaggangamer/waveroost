//! Windowed library queries (the reviewed keyset/windowed IPC approach —
//! "do not return the entire library to React"): keyset pagination by row
//! id, bounded pages, search via the FTS5 index with query text treated as
//! data (V1 plan §8).

use rusqlite::{named_params, Connection, Rows};
use serde::{Deserialize, Serialize};

/// One row of a tracks page (typed DTO — the bridge serializes this).
#[derive(Debug, Clone, Serialize)]
pub struct TrackRow {
    pub id: i64,
    pub path: String,
    pub title: String,
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_no: Option<i64>,
    pub disc_no: Option<i64>,
    pub duration_sec: Option<f64>,
    pub date_added: i64,
    /// Cache-relative thumbnail path; served read-only via the
    /// opart protocol. Never a filesystem or metadata path.
    pub album_art: Option<String>,
    /// FR-L11 flag (audit 2026-11-25 item 7): the file was not found at
    /// the last scan of its root. The row is kept (never deleted); the UI
    /// greys it out and refuses to queue it silently.
    pub missing: bool,
}

/// A bounded page plus the keyset cursor for the next one.
#[derive(Debug, Clone, Serialize)]
pub struct LibraryPage {
    pub items: Vec<TrackRow>,
    /// `id` to pass as `after_id` for the next page; `None` = end.
    pub next_after: Option<i64>,
}

/// Maximum page size — the windowed boundary is enforced server-side.
pub const MAX_PAGE_SIZE: u32 = 200;

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LibraryOrder {
    #[default]
    Library,
    Artist,
    Album,
    Year,
    RecentlyAdded,
    RecentlyPlayed,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BrowseOptions {
    pub order: LibraryOrder,
    pub query: String,
    pub artist_id: Option<i64>,
    pub album_id: Option<i64>,
    pub year: Option<i64>,
    pub unplayed_only: bool,
}

pub fn browse_tracks(
    conn: &Connection,
    options: &BrowseOptions,
    after_id: i64,
    limit: u32,
) -> Result<LibraryPage, rusqlite::Error> {
    if options.query.len() > 1024 {
        return Err(rusqlite::Error::InvalidParameterName(
            "search query is too long".into(),
        ));
    }
    if options.order == LibraryOrder::Library
        && options.artist_id.is_none()
        && options.album_id.is_none()
        && options.year.is_none()
        && !options.unplayed_only
    {
        return if options.query.trim().is_empty() {
            page_tracks(conn, after_id, limit)
        } else {
            search_tracks(conn, &options.query, after_id, limit)
        };
    }
    let query = sanitize_fts(&options.query);
    if !options.query.trim().is_empty() && query.is_empty() {
        return Ok(LibraryPage {
            items: Vec::new(),
            next_after: None,
        });
    }
    let (key, descending) = match options.order {
        LibraryOrder::Library => ("t.id", false),
        LibraryOrder::Artist => ("t.search_artists COLLATE NOCASE", false),
        LibraryOrder::Album => ("COALESCE(a.title, '') COLLATE NOCASE", false),
        LibraryOrder::Year => ("COALESCE(a.year, 0)", true),
        LibraryOrder::RecentlyAdded => ("t.date_added", true),
        LibraryOrder::RecentlyPlayed => ("t.last_played_at", true),
    };
    let (comparison, direction) = if descending {
        ("<", "DESC")
    } else {
        (">", "ASC")
    };
    let played_filter = if options.order == LibraryOrder::RecentlyPlayed {
        "AND t.last_played_at IS NOT NULL"
    } else {
        ""
    };
    let sql = format!(
        "WITH cursor AS (
            SELECT {key} AS sort_key FROM tracks t LEFT JOIN albums a ON a.id = t.album_id
            WHERE t.id = :after
         )
         SELECT t.id, t.path, t.title, t.album_id, t.track_no, t.disc_no,
                t.duration_sec, t.date_added, t.missing_since IS NOT NULL
         FROM tracks t LEFT JOIN albums a ON a.id = t.album_id
         WHERE (:after = 0 OR ({key}, t.id) {comparison} ((SELECT sort_key FROM cursor), :after))
           AND (:query = '' OR t.id IN (SELECT rowid FROM search_idx WHERE search_idx MATCH :query))
           AND (:artist IS NULL OR EXISTS (
               SELECT 1 FROM track_artists ta WHERE ta.track_id = t.id AND ta.artist_id = :artist
           ))
           AND (:album IS NULL OR t.album_id = :album)
           AND (:year IS NULL OR a.year = :year)
           AND (NOT :unplayed OR t.play_count = 0)
           {played_filter}
         ORDER BY {key} {direction}, t.id {direction} LIMIT :limit"
    );
    let limit = limit.clamp(1, MAX_PAGE_SIZE);
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(named_params! {
        ":after": after_id,
        ":query": query,
        ":artist": options.artist_id,
        ":album": options.album_id,
        ":year": options.year,
        ":unplayed": options.unplayed_only,
        ":limit": limit + 1,
    })?;
    read_tracks(conn, &mut rows, limit)
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupKind {
    Artist,
    Album,
}

#[derive(Debug, Serialize)]
pub struct LibraryGroup {
    pub id: i64,
    pub name: String,
    pub track_count: i64,
}

#[derive(Debug, Serialize)]
pub struct GroupPage {
    pub items: Vec<LibraryGroup>,
    pub next_after: Option<i64>,
}

pub fn browse_groups(
    conn: &Connection,
    kind: GroupKind,
    after_id: i64,
    limit: u32,
) -> Result<GroupPage, rusqlite::Error> {
    let (table, label, join) = match kind {
        GroupKind::Artist => (
            "artists",
            "name",
            "JOIN track_artists ta ON ta.artist_id = g.id
             JOIN tracks t ON t.id = ta.track_id",
        ),
        GroupKind::Album => ("albums", "title", "JOIN tracks t ON t.album_id = g.id"),
    };
    let limit = limit.clamp(1, MAX_PAGE_SIZE);
    let sql = format!(
        "SELECT g.id, g.{label}, COUNT(DISTINCT t.id)
         FROM {table} g {join}
         WHERE ?1 = 0 OR (g.{label} COLLATE NOCASE, g.id) >
             (SELECT {label}, id FROM {table} WHERE id = ?1)
         GROUP BY g.id ORDER BY g.{label} COLLATE NOCASE, g.id LIMIT ?2"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut items = stmt
        .query_map((after_id, limit + 1), |row| {
            Ok(LibraryGroup {
                id: row.get(0)?,
                name: row.get(1)?,
                track_count: row.get(2)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let next_after = if items.len() > limit as usize {
        items.pop();
        items.last().map(|group| group.id)
    } else {
        None
    };
    Ok(GroupPage { items, next_after })
}

#[derive(Debug, Serialize)]
pub struct TrackDetails {
    pub year: Option<i64>,
    pub genre: Option<String>,
    pub sample_rate: Option<i64>,
    pub play_count: i64,
    pub last_played_at: Option<i64>,
    pub source_url: Option<String>,
    pub license: Option<String>,
    pub license_url: Option<String>,
    pub attribution: Option<String>,
}

pub fn track_details(conn: &Connection, id: i64) -> Result<TrackDetails, rusqlite::Error> {
    conn.query_row(
        "SELECT a.year, t.genre, t.sample_rate, t.play_count, t.last_played_at,
                t.source_url, t.license, t.license_url, t.attribution
         FROM tracks t LEFT JOIN albums a ON a.id = t.album_id WHERE t.id = ?1",
        [id],
        |row| {
            Ok(TrackDetails {
                year: row.get(0)?,
                genre: row.get(1)?,
                sample_rate: row.get(2)?,
                play_count: row.get(3)?,
                last_played_at: row.get(4)?,
                source_url: row.get(5)?,
                license: row.get(6)?,
                license_url: row.get(7)?,
                attribution: row.get(8)?,
            })
        },
    )
}

pub fn record_track_start(conn: &Connection, path: &str, now: i64) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE tracks SET play_count = MIN(play_count, 9223372036854775806) + 1,
                last_played_at = MAX(COALESCE(last_played_at, 0), ?2)
         WHERE path = ?1 COLLATE NOCASE",
        (path, now),
    )?;
    Ok(())
}

/// One page of library tracks, ordered by id (stable keyset order).
/// `after_id = 0` returns the first page.
pub fn page_tracks(
    conn: &Connection,
    after_id: i64,
    limit: u32,
) -> Result<LibraryPage, rusqlite::Error> {
    let limit = limit.clamp(1, MAX_PAGE_SIZE);
    let mut stmt = conn.prepare(
        "SELECT id, path, title, album_id, track_no, disc_no, duration_sec, date_added,
                missing_since IS NOT NULL
         FROM tracks
         WHERE id > ?1
         ORDER BY id
         LIMIT ?2",
    )?;
    let mut rows = stmt.query(rusqlite::params![after_id, limit + 1])?;
    read_tracks(conn, &mut rows, limit)
}

fn read_tracks(
    conn: &Connection,
    rows: &mut Rows<'_>,
    limit: u32,
) -> rusqlite::Result<LibraryPage> {
    let mut items = Vec::new();
    let mut next_after = None;
    while let Some(row) = rows.next()? {
        if items.len() == limit as usize {
            next_after = items.last().map(|t: &TrackRow| t.id);
            break;
        }
        let id: i64 = row.get(0)?;
        let album_id: Option<i64> = row.get(3)?;
        let (album, album_artist, album_art) = album_of(conn, album_id);
        items.push(TrackRow {
            id,
            path: row.get(1)?,
            title: row.get(2)?,
            artists: artists_for(conn, id),
            album,
            album_artist,
            track_no: row.get(4)?,
            disc_no: row.get(5)?,
            duration_sec: row.get(6)?,
            date_added: row.get(7)?,
            album_art,
            missing: row.get(8)?,
        });
    }
    Ok(LibraryPage { items, next_after })
}

/// FTS5 search over the denormalized columns. The user text is ALWAYS data:
/// each whitespace-separated term is wrapped in double quotes so no input
/// can change the query syntax (V1 plan §8 security rule).
pub fn search_tracks(
    conn: &Connection,
    query: &str,
    after_id: i64,
    limit: u32,
) -> Result<LibraryPage, rusqlite::Error> {
    let limit = limit.clamp(1, MAX_PAGE_SIZE);
    let sanitized = sanitize_fts(query);
    if sanitized.is_empty() {
        return Ok(LibraryPage {
            items: Vec::new(),
            next_after: None,
        });
    }
    let mut stmt = conn.prepare(
        "SELECT t.id, t.path, t.title, t.album_id, t.track_no, t.disc_no,
                t.duration_sec, t.date_added, t.missing_since IS NOT NULL
         FROM search_idx s
         JOIN tracks t ON t.id = s.rowid
         WHERE search_idx MATCH ?1 AND t.id > ?2
         ORDER BY t.id
         LIMIT ?3",
    )?;
    let mut rows = stmt.query(rusqlite::params![sanitized, after_id, limit + 1])?;
    read_tracks(conn, &mut rows, limit)
}

fn album_of(
    conn: &Connection,
    album_id: Option<i64>,
) -> (Option<String>, Option<String>, Option<String>) {
    album_id
        .and_then(|id| {
            conn.query_row(
                "SELECT title, album_artist_text, artpath FROM albums WHERE id = ?1",
                rusqlite::params![id],
                |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .ok()
        })
        .unwrap_or((None, None, None))
}

/// Wrap every term in double quotes; embedded quotes are stripped. Input
/// stays data — no operator injection (`AND`/`OR`/`NEAR`/`*` become text).
/// Tokens with NO alphanumeric characters are dropped entirely: a
/// punctuation-only phrase would tokenize to zero terms under unicode61 and
/// is either an FTS error or a guaranteed-empty match — returning an empty
/// page for it is deterministic (security review finding 7).
fn sanitize_fts(query: &str) -> String {
    query
        .split_whitespace()
        .filter(|term| term.chars().any(|c| c.is_alphanumeric()))
        .map(|term| format!("\"{}\"", term.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Credits for one track, ordered main-then-featured by `ord`.
fn artists_for(conn: &Connection, track_id: i64) -> Vec<String> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT ar.name
         FROM track_artists ta
         JOIN artists ar ON ar.id = ta.artist_id
         WHERE ta.track_id = ?1
         ORDER BY CASE ta.role WHEN 'main' THEN 0 ELSE 1 END, ta.ord",
    ) else {
        return Vec::new();
    };
    let mapped = stmt.query_map(rusqlite::params![track_id], |row| row.get::<_, String>(0));
    match mapped {
        Ok(rows) => rows.flatten().collect(),
        Err(_) => Vec::new(),
    }
}

/// Total library size (cheap COUNT; windowed UIs use it for progress).
pub fn count_tracks(conn: &Connection) -> Result<u64, rusqlite::Error> {
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))?;
    Ok(n as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::upsert_tracks;
    use crate::tags::TagData;
    use rusqlite::Connection;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().expect("db");
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        op_db::migrate(&conn, None).expect("migrations");
        conn
    }

    fn seed_n(conn: &Connection, n: usize) {
        let batch: Vec<crate::ingest::NormalizedTrack> = (0..n)
            .map(|i| {
                crate::ingest::normalize(
                    &format!(r"C:\M\t{i}.mp3"),
                    TagData {
                        title: Some(format!("Song {i:03}")),
                        artist: Some(format!("Artist {}", i % 7)),
                        album: Some(format!("Album {}", i % 13)),
                        ..Default::default()
                    },
                    i as i64,
                    1000 + i as i64,
                )
            })
            .collect();
        upsert_tracks(conn, &batch, 1000).expect("ingest");
    }

    /// Audit 2026-11-25 item 7: `TrackRow.missing` mirrors
    /// `tracks.missing_since IS NOT NULL` on BOTH query paths (page and
    /// FTS search), so the UI can grey out and refuse to queue flagged
    /// rows instead of failing at play time with ER-3.
    #[test]
    fn missing_flag_is_exposed_on_page_and_search_rows() {
        let conn = db();
        seed_n(&conn, 3);
        // Flag the second track exactly as reconcile does.
        conn.execute(
            "UPDATE tracks SET missing_since = 1700000000
             WHERE id = (SELECT id FROM tracks ORDER BY id LIMIT 1 OFFSET 1)",
            [],
        )
        .expect("flag");
        let page = page_tracks(&conn, 0, 50).unwrap();
        let flags: Vec<bool> = page.items.iter().map(|t| t.missing).collect();
        assert_eq!(flags, vec![false, true, false], "page rows expose the flag");
        let hits = search_tracks(&conn, "Song", 0, 50).unwrap();
        assert!(
            hits.items.iter().any(|t| t.missing),
            "search rows expose the flag too"
        );
        // Present rows stay false (NULL = present).
        assert_eq!(
            hits.items.iter().filter(|t| t.missing).count(),
            1,
            "exactly the flagged row is missing"
        );
    }

    #[test]
    fn pagination_is_keyset_stable_and_bounded() {
        let conn = db();
        seed_n(&conn, 55);
        assert_eq!(count_tracks(&conn).unwrap(), 55);

        let page1 = page_tracks(&conn, 0, 50).unwrap();
        assert_eq!(page1.items.len(), 50);
        assert_eq!(page1.next_after, Some(page1.items[49].id));

        let page2 = page_tracks(&conn, page1.next_after.unwrap(), 50).unwrap();
        assert_eq!(page2.items.len(), 5);
        assert_eq!(page2.next_after, None, "end of library");

        // No duplicates across pages, stable order.
        let ids: Vec<i64> = page1
            .items
            .iter()
            .chain(page2.items.iter())
            .map(|t| t.id)
            .collect();
        assert_eq!(
            ids.len(),
            ids.iter().collect::<std::collections::HashSet<_>>().len()
        );
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        assert_eq!(ids, sorted);
    }

    #[test]
    fn browse_uses_sorted_keysets_and_combines_search_with_filters() {
        let conn = db();
        seed_n(&conn, 10);
        conn.execute("UPDATE albums SET year = 2024 WHERE id IN (SELECT album_id FROM tracks WHERE id IN (2, 9))", []).unwrap();
        conn.execute(
            "UPDATE tracks SET play_count = 1, last_played_at = 1500 WHERE id = 2",
            [],
        )
        .unwrap();

        let order = BrowseOptions {
            order: LibraryOrder::Artist,
            ..BrowseOptions::default()
        };
        let first = browse_tracks(&conn, &order, 0, 1).unwrap();
        let second = browse_tracks(&conn, &order, first.next_after.unwrap(), 1).unwrap();
        assert_eq!(first.items[0].title, "Song 000");
        assert_eq!(second.items[0].title, "Song 007");

        let filters = BrowseOptions {
            query: "Song".to_string(),
            year: Some(2024),
            unplayed_only: true,
            ..BrowseOptions::default()
        };
        let page = browse_tracks(&conn, &filters, 0, 10).unwrap();
        assert_eq!(
            page.items.iter().map(|track| track.id).collect::<Vec<_>>(),
            vec![9]
        );
    }

    #[test]
    fn browse_artist_groups_open_their_tracks_and_details() {
        let conn = db();
        seed_n(&conn, 10);
        let first = browse_groups(&conn, GroupKind::Artist, 0, 1).unwrap();
        assert_eq!(first.items[0].name, "Artist 0");
        assert_eq!(first.items[0].track_count, 2);
        let filter = BrowseOptions {
            artist_id: Some(first.items[0].id),
            ..BrowseOptions::default()
        };
        let tracks = browse_tracks(&conn, &filter, 0, 10).unwrap();
        let id = tracks.items[0].id;
        assert_eq!(track_details(&conn, id).unwrap().play_count, 0);
        record_track_start(&conn, &tracks.items[0].path, 1500).unwrap();
        record_track_start(&conn, &tracks.items[0].path, 1600).unwrap();
        assert_eq!(track_details(&conn, id).unwrap().play_count, 2);
        let history = BrowseOptions {
            order: LibraryOrder::RecentlyPlayed,
            ..BrowseOptions::default()
        };
        let history = browse_tracks(&conn, &history, 0, 10).unwrap();
        assert_eq!(history.items.len(), 1);
        assert_eq!(history.items[0].id, id);
    }

    #[test]
    fn page_limit_is_clamped_to_the_windowed_cap() {
        let conn = db();
        seed_n(&conn, 10);
        // Absurd limits clamp down instead of returning unbounded rows.
        let page = page_tracks(&conn, 0, 5_000).unwrap();
        assert_eq!(page.items.len(), 10, "capped to library size");
        assert_eq!(MAX_PAGE_SIZE, 200, "the server-side window is fixed");
    }

    #[test]
    fn search_matches_text_and_treats_input_as_data() {
        let conn = db();
        seed_n(&conn, 20);
        let hits = search_tracks(&conn, "song 005", 0, 50).unwrap();
        assert_eq!(hits.items.len(), 1, "case-insensitive FTS match");
        assert_eq!(hits.items[0].title, "Song 005");

        // Operator injection is neutralized: quotes stripped, terms quoted.
        let hostile = search_tracks(&conn, "song\" OR NEAR ( 1 1) 1", 0, 50).unwrap();
        assert!(hostile.items.is_empty() || hostile.items.len() <= 1);
    }

    #[test]
    fn search_folds_diacritics() {
        let conn = db();
        let t = crate::ingest::normalize(
            r"C:\M\cafe.mp3",
            TagData {
                title: Some("Café del Mar".into()),
                artist: Some("Luna".into()),
                album: Some("Ibiza".into()),
                ..Default::default()
            },
            1,
            2,
        );
        upsert_tracks(&conn, &[t], 1000).expect("ingest unicode");
        let umlaut = search_tracks(&conn, "cafe", 0, 50).unwrap();
        assert_eq!(umlaut.items.len(), 1, "café matches cafe");
    }

    #[test]
    fn track_rows_carry_ordered_credits() {
        let conn = db();
        let t = crate::ingest::normalize(
            r"C:\M\feat.mp3",
            TagData {
                title: Some("Many Hands".into()),
                artist: Some("Aurora Nord; Koda West feat. Studio Choir".into()),
                album: Some("Collabs".into()),
                album_artist: Some("Various Artists".into()),
                ..Default::default()
            },
            1,
            2,
        );
        upsert_tracks(&conn, &[t], 1000).expect("ingest");
        let page = page_tracks(&conn, 0, 10).unwrap();
        assert_eq!(page.items.len(), 1);
        let row = &page.items[0];
        assert_eq!(
            row.artists,
            vec![
                "Aurora Nord".to_string(),
                "Koda West".to_string(),
                "Studio Choir".to_string()
            ],
            "main credits first, featured after, in ord"
        );
        assert_eq!(row.album.as_deref(), Some("Collabs"));
        assert_eq!(row.album_artist.as_deref(), Some("Various Artists"));
    }

    #[test]
    fn search_treats_input_as_data_with_exact_results() {
        let conn = db();
        seed_n(&conn, 20);
        // Exact pin (was a vacuous `<= 1` assertion — security review
        // finding 7): the operator-shaped string matches nothing.
        let hostile = search_tracks(&conn, "song\" OR NEAR ( 1 1) 1", 0, 50).unwrap();
        assert!(
            hostile.items.is_empty(),
            "injection-shaped query matches nothing"
        );
        assert_eq!(hostile.next_after, None);
        // Punctuation-only queries are a deterministic empty page, not an
        // FTS error surfaced to the UI.
        let punctuation = search_tracks(&conn, "!!! ???", 0, 50).unwrap();
        assert!(punctuation.items.is_empty());
        assert_eq!(punctuation.next_after, None);
        // A mixed query still uses its real tokens.
        let mixed = search_tracks(&conn, "!!! song 003", 0, 50).unwrap();
        assert_eq!(mixed.items.len(), 1);
        assert_eq!(mixed.items[0].title, "Song 003");
    }
}
