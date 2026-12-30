//! Playlist persistence (FR-P1..P3): create/rename/delete, add/
//! remove/move tracks, exact order (dense positions), transactional edits.
//!
//! Every mutation runs in ONE `BEGIN IMMEDIATE` transaction (same pattern
//! as upsert_tracks/reconcile/migrate) — a failed edit never corrupts the
//! playlist (FR-P3). Positions are rewritten densely after every edit by
//! rewriting the playlist's rows inside the transaction (positions are the
//! only thing rewritten; membership is preserved exactly). Duplicate track
//! entries are allowed (distinct rows; the queue spec's stable-id model
//! covers playback of duplicates).

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use std::path::PathBuf;

/// Unix-seconds timestamp convention (matches `date_added` in v1/v2).
pub type UnixSeconds = i64;

#[derive(Debug)]
pub enum PlaylistError {
    Sql(rusqlite::Error),
    /// Name already in use (NOCASE).
    DuplicateName,
    /// Blank name (create/rename).
    EmptyName,
    /// Playlist id does not exist.
    NotFound,
    /// The referenced track id does not exist in `tracks`.
    UnknownTrack,
    /// Position outside 0..len.
    OutOfRange,
}

impl std::fmt::Display for PlaylistError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlaylistError::Sql(e) => write!(f, "database error: {e}"),
            PlaylistError::DuplicateName => f.write_str("a playlist with this name already exists"),
            PlaylistError::EmptyName => f.write_str("playlist name cannot be empty"),
            PlaylistError::NotFound => f.write_str("playlist not found"),
            PlaylistError::UnknownTrack => f.write_str("track not found in the library"),
            PlaylistError::OutOfRange => f.write_str("position out of range"),
        }
    }
}

impl std::error::Error for PlaylistError {}

impl From<rusqlite::Error> for PlaylistError {
    fn from(e: rusqlite::Error) -> Self {
        PlaylistError::Sql(e)
    }
}

// ---- rows ----

/// One playlist listing row.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Playlist {
    pub id: i64,
    pub name: String,
    pub track_count: u64,
    pub date_added: UnixSeconds,
}

/// One playlist entry with its display fields (single JOIN; missing tracks
/// flagged, never dropped — consistent with FR-L11 flag semantics).
#[derive(Debug, Clone, serde::Serialize)]
pub struct PlaylistTrackRow {
    pub position: i64,
    pub track_id: i64,
    pub title: String,
    pub artists: String,
    pub album: Option<String>,
    pub duration_sec: Option<f64>,
    pub album_art: Option<String>,
    pub missing: bool,
}

// ---- read paths ----

/// All playlists, oldest first, with entry counts.
pub fn list_playlists(conn: &Connection) -> Result<Vec<Playlist>, PlaylistError> {
    let mut stmt = conn.prepare(
        "SELECT p.id, p.name, p.date_added,
                (SELECT COUNT(*) FROM playlist_tracks pt WHERE pt.playlist_id = p.id)
         FROM playlists p
         ORDER BY p.id",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(Playlist {
            id: row.get(0)?,
            name: row.get(1)?,
            track_count: row.get::<_, i64>(3)? as u64,
            date_added: row.get(2)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

/// One playlist's entries in exact order (FR-P2). Missing tracks are
/// flagged (`missing`), never dropped.
pub fn playlist_tracks(
    conn: &Connection,
    playlist_id: i64,
) -> Result<Vec<PlaylistTrackRow>, PlaylistError> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT id FROM playlists WHERE id = ?1",
            [playlist_id],
            |r| r.get(0),
        )
        .optional()?;
    if exists.is_none() {
        return Err(PlaylistError::NotFound);
    }
    let mut stmt = conn.prepare(
        // NOTE: ORDER BY inside GROUP_CONCAT needs SQLite ≥ 3.44 — satisfied
        // by the bundled libsqlite3-sys (3.49); keep pinned if the bundled
        // feature is ever dropped.
        "SELECT pt.position, pt.track_id, t.title,
                COALESCE((SELECT GROUP_CONCAT(ar.name, '; '
                          ORDER BY CASE ta.role WHEN 'main' THEN 0 ELSE 1 END, ta.ord)
                          FROM track_artists ta
                          JOIN artists ar ON ar.id = ta.artist_id
                          WHERE ta.track_id = t.id), ''),
                alb.title, t.duration_sec, alb.artpath, t.missing_since IS NOT NULL
         FROM playlist_tracks pt
         JOIN tracks t ON t.id = pt.track_id
         LEFT JOIN albums alb ON alb.id = t.album_id
         WHERE pt.playlist_id = ?1
         ORDER BY pt.position",
    )?;
    let rows = stmt.query_map([playlist_id], |row| {
        Ok(PlaylistTrackRow {
            position: row.get(0)?,
            track_id: row.get(1)?,
            title: row.get(2)?,
            artists: row.get(3)?,
            album: row.get(4)?,
            duration_sec: row.get(5)?,
            album_art: row.get(6)?,
            missing: row.get(7)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

// ---- transactional mutations (FR-P3) ----

/// Rewrite the playlist's rows densely (0..n) inside the OPEN transaction.
fn write_positions(tx: &Connection, playlist_id: i64, track_ids: &[i64]) -> rusqlite::Result<()> {
    let mut stmt = tx.prepare(
        "INSERT INTO playlist_tracks (playlist_id, track_id, position) VALUES (?1, ?2, ?3)",
    )?;
    for (position, track_id) in track_ids.iter().enumerate() {
        stmt.execute(rusqlite::params![playlist_id, track_id, position as i64])?;
    }
    Ok(())
}

/// Load the playlist's current order (track_ids by position).
fn load_track_ids(conn: &Connection, playlist_id: i64) -> Result<Vec<i64>, PlaylistError> {
    let mut stmt = conn
        .prepare("SELECT track_id FROM playlist_tracks WHERE playlist_id = ?1 ORDER BY position")?;
    let rows = stmt.query_map([playlist_id], |row| row.get::<_, i64>(0))?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

/// Open a `BEGIN IMMEDIATE` transaction, verifying the playlist exists.
fn begin_for(conn: &Connection, playlist_id: i64) -> Result<(), PlaylistError> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT id FROM playlists WHERE id = ?1",
            [playlist_id],
            |r| r.get(0),
        )
        .optional()?;
    if exists.is_none() {
        return Err(PlaylistError::NotFound);
    }
    conn.execute_batch("BEGIN IMMEDIATE")?;
    Ok(())
}

/// Commit/rollback wrapper matching the repo's transaction pattern.
fn finish(conn: &Connection, outcome: Result<(), PlaylistError>) -> Result<(), PlaylistError> {
    match outcome {
        Ok(()) => {
            conn.execute_batch("COMMIT")?;
            Ok(())
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

// ---- mutations ----

/// Create a playlist (FR-P1). Name unique NOCASE.
pub fn create_playlist(
    conn: &Connection,
    name: &str,
    date_added: UnixSeconds,
) -> Result<i64, PlaylistError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(PlaylistError::EmptyName);
    }
    conn.execute(
        "INSERT INTO playlists (name, date_added) VALUES (?1, ?2)",
        rusqlite::params![name, date_added],
    )
    .map_err(|e| {
        if e.sqlite_error_code() == Some(rusqlite::ffi::ErrorCode::ConstraintViolation) {
            PlaylistError::DuplicateName
        } else {
            PlaylistError::Sql(e)
        }
    })?;
    Ok(conn.last_insert_rowid())
}

pub fn create_playlist_with_tracks(
    conn: &Connection,
    name: &str,
    date_added: UnixSeconds,
    track_ids: &[i64],
) -> Result<Playlist, PlaylistError> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let playlist = insert_playlist(&tx, name, date_added, track_ids)?;
    tx.commit()?;
    Ok(playlist)
}

pub fn duplicate_playlist(
    conn: &Connection,
    id: i64,
    date_added: UnixSeconds,
) -> Result<Playlist, PlaylistError> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let name: String = tx
        .query_row("SELECT name FROM playlists WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .optional()?
        .ok_or(PlaylistError::NotFound)?;
    let stem: String = name.chars().take(104).collect();
    let ids = load_track_ids(&tx, id)?;
    for index in 1..=1000 {
        let name = if index == 1 {
            format!("{stem} (copy)")
        } else {
            format!("{stem} (copy {index})")
        };
        match insert_playlist(&tx, &name, date_added, &ids) {
            Ok(playlist) => {
                tx.commit()?;
                return Ok(playlist);
            }
            Err(PlaylistError::DuplicateName) => {}
            Err(error) => return Err(error),
        }
    }
    Err(PlaylistError::DuplicateName)
}

fn insert_playlist(
    conn: &Connection,
    name: &str,
    date_added: UnixSeconds,
    track_ids: &[i64],
) -> Result<Playlist, PlaylistError> {
    let id = create_playlist(conn, name, date_added)?;
    write_positions(conn, id, track_ids)?;
    Ok(Playlist {
        id,
        name: name.trim().to_string(),
        track_count: track_ids.len() as u64,
        date_added,
    })
}

pub fn playlist_file_paths(
    conn: &Connection,
    id: i64,
    limit: u32,
) -> Result<Vec<PathBuf>, PlaylistError> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM playlists WHERE id = ?1)",
        [id],
        |row| row.get(0),
    )?;
    if !exists {
        return Err(PlaylistError::NotFound);
    }
    let mut stmt = conn.prepare(
        "SELECT t.path FROM playlist_tracks pt JOIN tracks t ON t.id = pt.track_id
         WHERE pt.playlist_id = ?1 ORDER BY pt.position LIMIT ?2",
    )?;
    let rows = stmt.query_map((id, limit), |row| {
        row.get::<_, String>(0).map(PathBuf::from)
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// One playlist entry with the metadata M3U export needs, in playback order.
#[derive(Debug)]
pub struct PlaylistTrackEntry {
    pub path: PathBuf,
    pub title: String,
    pub duration_sec: Option<f64>,
}

/// Export-shaped rows for a playlist (FR-P3): same ordering guarantee as
/// [`playlist_file_paths`], plus title and container duration for
/// `#EXTINF` lines.
pub fn playlist_track_entries(
    conn: &Connection,
    id: i64,
    limit: u32,
) -> Result<Vec<PlaylistTrackEntry>, PlaylistError> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM playlists WHERE id = ?1)",
        [id],
        |row| row.get(0),
    )?;
    if !exists {
        return Err(PlaylistError::NotFound);
    }
    let mut stmt = conn.prepare(
        "SELECT t.path, t.title, t.duration_sec FROM playlist_tracks pt
         JOIN tracks t ON t.id = pt.track_id
         WHERE pt.playlist_id = ?1 ORDER BY pt.position LIMIT ?2",
    )?;
    let rows = stmt.query_map((id, limit), |row| {
        Ok(PlaylistTrackEntry {
            path: row.get::<_, String>(0).map(PathBuf::from)?,
            title: row.get(1)?,
            duration_sec: row.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Rename (FR-P1). Uniqueness is enforced by the NOCASE unique index.
pub fn rename_playlist(conn: &Connection, id: i64, new_name: &str) -> Result<(), PlaylistError> {
    let new_name = new_name.trim();
    if new_name.is_empty() {
        return Err(PlaylistError::EmptyName);
    }
    let updated = conn
        .execute(
            "UPDATE playlists SET name = ?1 WHERE id = ?2",
            rusqlite::params![new_name, id],
        )
        .map_err(|e| {
            if e.sqlite_error_code() == Some(rusqlite::ffi::ErrorCode::ConstraintViolation) {
                PlaylistError::DuplicateName
            } else {
                PlaylistError::Sql(e)
            }
        })?;
    if updated == 0 {
        return Err(PlaylistError::NotFound);
    }
    Ok(())
}

/// Delete a playlist (FR-P1). Entries cascade (schema-level ON DELETE).
pub fn delete_playlist(conn: &Connection, id: i64) -> Result<(), PlaylistError> {
    let deleted = conn.execute("DELETE FROM playlists WHERE id = ?1", [id])?;
    if deleted == 0 {
        return Err(PlaylistError::NotFound);
    }
    Ok(())
}

/// Append tracks to the tail (FR-P1). Every referenced track must exist;
/// duplicates allowed. One transaction (FR-P3).
pub fn add_tracks(
    conn: &Connection,
    playlist_id: i64,
    track_ids: &[i64],
) -> Result<(), PlaylistError> {
    if track_ids.is_empty() {
        return Ok(());
    }
    begin_for(conn, playlist_id)?;
    let outcome = (|| -> Result<(), PlaylistError> {
        let mut ids = load_track_ids(conn, playlist_id)?;
        for &track_id in track_ids {
            let exists: Option<i64> = conn
                .query_row("SELECT id FROM tracks WHERE id = ?1", [track_id], |r| {
                    r.get(0)
                })
                .optional()?;
            if exists.is_none() {
                return Err(PlaylistError::UnknownTrack);
            }
            ids.push(track_id);
        }
        conn.execute(
            "DELETE FROM playlist_tracks WHERE playlist_id = ?1",
            [playlist_id],
        )?;
        write_positions(conn, playlist_id, &ids)?;
        Ok(())
    })();
    finish(conn, outcome)
}

/// Remove one entry by position; the gap is closed (dense renumber) in the
/// same transaction (FR-P2/P3).
pub fn remove_track(
    conn: &Connection,
    playlist_id: i64,
    position: usize,
) -> Result<(), PlaylistError> {
    begin_for(conn, playlist_id)?;
    let outcome = (|| -> Result<(), PlaylistError> {
        let mut ids = load_track_ids(conn, playlist_id)?;
        if position >= ids.len() {
            return Err(PlaylistError::OutOfRange);
        }
        ids.remove(position);
        conn.execute(
            "DELETE FROM playlist_tracks WHERE playlist_id = ?1",
            [playlist_id],
        )?;
        write_positions(conn, playlist_id, &ids)?;
        Ok(())
    })();
    finish(conn, outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use op_db::migrate;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().expect("db");
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        migrate(&conn, None).expect("migrations");
        conn
    }

    /// Seed two real tracks; returns their ids.
    fn seed_tracks(conn: &Connection) -> (i64, i64) {
        conn.execute("INSERT INTO artists (name) VALUES ('Aurora Nord')", [])
            .expect("artist");
        let artist = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO albums (title, album_artist_id, album_artist_text, year)
             VALUES ('Nordlys', ?1, 'Aurora Nord', 2020)",
            [artist],
        )
        .expect("album");
        let album = conn.last_insert_rowid();
        for (i, title) in ["Fjord Song", "Sea Song"].iter().enumerate() {
            conn.execute(
                "INSERT INTO tracks (path, album_id, title, date_added,
                                     search_title, search_artists, search_album, search_albumartist)
                 VALUES (?1, ?2, ?3, 1, ?3, 'Aurora Nord', 'Nordlys', 'Aurora Nord')",
                rusqlite::params![format!(r"C:\M\{i}.mp3"), album, title],
            )
            .expect("track");
            let track = conn.last_insert_rowid();
            conn.execute(
                "INSERT INTO track_artists (track_id, artist_id, role, ord)
                 VALUES (?1, ?2, 'main', 0)",
                rusqlite::params![track, artist],
            )
            .expect("credit");
        }
        (1, 2)
    }

    #[test]
    fn playlist_copy_keeps_order_and_duplicate_entries() {
        let conn = db();
        let (a, b) = seed_tracks(&conn);
        let original = create_playlist_with_tracks(&conn, "Road", 1, &[b, a, b]).unwrap();
        let first = duplicate_playlist(&conn, original.id, 2).unwrap();
        let second = duplicate_playlist(&conn, original.id, 3).unwrap();
        assert_ne!(first.name, second.name);
        assert_eq!(load_track_ids(&conn, first.id).unwrap(), vec![b, a, b]);
        assert_eq!(load_track_ids(&conn, second.id).unwrap(), vec![b, a, b]);
    }

    #[test]
    fn playlist_creation_rolls_back_invalid_tracks() {
        let conn = db();
        let (track, _) = seed_tracks(&conn);
        assert!(create_playlist_with_tracks(&conn, "Invalid", 1, &[track, 999]).is_err());
        assert!(list_playlists(&conn).unwrap().is_empty());
    }

    /// Audit 2026-11-25 item 8 (review gap): the artist list must follow
    /// `ord`, not insertion order or rowid. Two credits are inserted in
    /// REVERSE ord order (the ord-0 credit gets the LATER rowid) so any
    /// implementation relying on natural row order returns them wrong.
    #[test]
    fn artists_follow_ord_not_insertion_order() {
        let conn = db();
        let (first_track, _) = seed_tracks(&conn);
        conn.execute("INSERT INTO artists (name) VALUES ('Koda West')", [])
            .expect("artist 2");
        let second_artist = conn.last_insert_rowid();
        let lead: i64 = conn
            .query_row(
                "SELECT artist_id FROM track_artists WHERE track_id = ?1",
                [first_track],
                |r| r.get(0),
            )
            .expect("existing credit");
        // The pre-existing credit (earlier rowid) becomes ord 1; the new
        // artist (later rowid) takes ord 0 and must therefore sort FIRST.
        conn.execute(
            "UPDATE track_artists SET ord = 1 WHERE track_id = ?1 AND artist_id = ?2",
            rusqlite::params![first_track, lead],
        )
        .expect("reorder existing credit");
        conn.execute(
            "INSERT INTO track_artists (track_id, artist_id, role, ord)
             VALUES (?1, ?2, 'main', 0)",
            rusqlite::params![first_track, second_artist],
        )
        .expect("insert ord-0 credit last");

        let playlist = create_playlist(&conn, "Order", 1).expect("create");
        add_tracks(&conn, playlist, &[first_track]).expect("add");
        let rows = playlist_tracks(&conn, playlist).expect("tracks");
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].artists, "Koda West; Aurora Nord",
            "ord 0 must come first even though it was inserted last"
        );
    }

    #[test]
    fn create_rename_delete_roundtrip() {
        let conn = db();
        let id = create_playlist(&conn, "Favourites", 100).expect("create");
        let list = list_playlists(&conn).expect("list");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "Favourites");
        assert_eq!(list[0].track_count, 0);
        rename_playlist(&conn, id, "favourites").expect("NOCASE rename to a case variant");
        assert_eq!(list_playlists(&conn).unwrap()[0].name, "favourites");
        rename_playlist(&conn, id, "").expect_err("empty name refused");
        // Rename-time duplicate detection (NOCASE).
        let other = create_playlist(&conn, "Other", 200).expect("second playlist");
        let err = rename_playlist(&conn, id, "other");
        assert!(matches!(err, Err(PlaylistError::DuplicateName)));
        rename_playlist(&conn, id, "Renamed").expect("legal rename");
        delete_playlist(&conn, id).expect("delete");
        delete_playlist(&conn, other).expect("delete second");
        assert!(list_playlists(&conn).unwrap().is_empty());
        delete_playlist(&conn, id).expect_err("second delete is NotFound");
    }

    #[test]
    fn duplicate_names_refused_nocase() {
        let conn = db();
        create_playlist(&conn, "Mix", 100).expect("first");
        let err = create_playlist(&conn, "mix", 200).expect_err("NOCASE duplicate");
        assert!(matches!(err, PlaylistError::DuplicateName));
    }

    #[test]
    fn add_remove_move_keep_dense_positions_exactly() {
        let conn = db();
        seed_tracks(&conn);
        let pl = create_playlist(&conn, "Road Trip", 100).expect("create");
        add_tracks(&conn, pl, &[1, 2, 1]).expect("add with duplicate");
        let rows = playlist_tracks(&conn, pl).expect("rows");
        let positions: Vec<i64> = rows.iter().map(|r| r.position).collect();
        assert_eq!(positions, vec![0, 1, 2], "dense positions");
        assert_eq!(rows[0].track_id, 1);
        assert_eq!(rows[2].track_id, 1, "duplicate entries are distinct rows");

        // Move the last duplicate to the front.
        move_track(&conn, pl, 2, 0).expect("move");
        let rows = playlist_tracks(&conn, pl).expect("rows");
        let order: Vec<i64> = rows.iter().map(|r| r.track_id).collect();
        assert_eq!(order, vec![1, 1, 2]);
        let positions: Vec<i64> = rows.iter().map(|r| r.position).collect();
        assert_eq!(positions, vec![0, 1, 2], "positions stay dense after move");

        // Remove the middle; the gap closes.
        remove_track(&conn, pl, 1).expect("remove");
        let rows = playlist_tracks(&conn, pl).expect("rows");
        let order: Vec<i64> = rows.iter().map(|r| r.track_id).collect();
        assert_eq!(order, vec![1, 2]);
    }

    #[test]
    fn unknown_track_and_range_are_named_errors() {
        let conn = db();
        seed_tracks(&conn);
        let pl = create_playlist(&conn, "P", 100).expect("create");
        assert!(matches!(
            add_tracks(&conn, pl, &[999]),
            Err(PlaylistError::UnknownTrack)
        ));
        add_tracks(&conn, pl, &[1, 2]).expect("add");
        assert!(matches!(
            remove_track(&conn, pl, 5),
            Err(PlaylistError::OutOfRange)
        ));
        assert!(matches!(
            move_track(&conn, pl, 0, 9),
            Err(PlaylistError::OutOfRange)
        ));
        assert!(matches!(
            remove_track(&conn, 42, 0),
            Err(PlaylistError::NotFound)
        ));
    }

    #[test]
    fn failed_edit_rolls_back_completely() {
        // FR-P3: a mid-edit failure must leave the playlist untouched.
        let conn = db();
        seed_tracks(&conn);
        let pl = create_playlist(&conn, "P", 100).expect("create");
        add_tracks(&conn, pl, &[1]).expect("seed one");
        // A batch whose second track is unknown fails AFTER the first was
        // staged in memory — the transaction must roll everything back.
        let err = add_tracks(&conn, pl, &[2, 999]).expect_err("unknown track");
        assert!(matches!(err, PlaylistError::UnknownTrack));
        let rows = playlist_tracks(&conn, pl).expect("rows");
        let order: Vec<i64> = rows.iter().map(|r| r.track_id).collect();
        assert_eq!(order, vec![1], "the failed edit must not land partially");
    }

    #[test]
    fn deleting_a_track_cascades_out_of_playlists() {
        let conn = db();
        seed_tracks(&conn);
        let pl = create_playlist(&conn, "P", 100).expect("create");
        add_tracks(&conn, pl, &[1, 2]).expect("add");
        conn.execute("DELETE FROM tracks WHERE id = 1", [])
            .expect("delete track");
        let rows = playlist_tracks(&conn, pl).expect("rows");
        let order: Vec<i64> = rows.iter().map(|r| r.track_id).collect();
        assert_eq!(order, vec![2], "ON DELETE CASCADE removed the entry");
        // A raw-SQL cascade leaves the surviving position untouched (order
        // is preserved; the next CRUD edit renumbers densely).
        assert_eq!(rows[0].position, 1);
        move_track(&conn, pl, 0, 0).expect("no-op move renumbers");
        let rows = playlist_tracks(&conn, pl).expect("rows");
        assert_eq!(rows[0].position, 0, "CRUD edits restore dense positions");
    }

    #[test]
    fn playlist_rows_carry_display_fields_and_missing_flag() {
        let conn = db();
        seed_tracks(&conn);
        let pl = create_playlist(&conn, "P", 100).expect("create");
        add_tracks(&conn, pl, &[1, 2]).expect("add");
        conn.execute("UPDATE tracks SET missing_since = 123 WHERE id = 2", [])
            .expect("flag missing");
        let rows = playlist_tracks(&conn, pl).expect("rows");
        assert_eq!(rows[0].title, "Fjord Song");
        assert_eq!(rows[0].artists, "Aurora Nord");
        assert_eq!(rows[0].album.as_deref(), Some("Nordlys"));
        assert!(!rows[0].missing);
        assert!(rows[1].missing, "flagged track surfaces as missing");
    }
}
/// every other row keeps its relative order. One transaction (FR-P3).
pub fn move_track(
    conn: &Connection,
    playlist_id: i64,
    from: usize,
    to: usize,
) -> Result<(), PlaylistError> {
    begin_for(conn, playlist_id)?;
    let outcome = (|| -> Result<(), PlaylistError> {
        let mut ids = load_track_ids(conn, playlist_id)?;
        if from >= ids.len() || to >= ids.len() {
            return Err(PlaylistError::OutOfRange);
        }
        let item = ids.remove(from);
        ids.insert(to, item);
        conn.execute(
            "DELETE FROM playlist_tracks WHERE playlist_id = ?1",
            [playlist_id],
        )?;
        write_positions(conn, playlist_id, &ids)?;
        Ok(())
    })();
    finish(conn, outcome)
}
