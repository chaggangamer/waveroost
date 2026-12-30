//! Video playlists (V3, migration 0008): ordered lists of saved YouTube
//! links. A playlist row is a name plus dated entries pointing at `links`
//! rows — the same storage-only posture as the links collection itself
//! (LEGAL_BOUNDARIES §8): nothing here fetches media, and the only video
//! data handed upward is the link's own re-validated row.
//!
//! Ordering mirrors the music playlists: dense integer positions rewritten
//! inside one transaction on every add/remove/move, so there are never gaps
//! or duplicates. Deleting a playlist or a link cascades to its entries
//! (ON DELETE CASCADE in migration 0008).

use rusqlite::{Connection, OptionalExtension};

/// Name cap, mirroring the links title cap.
pub const MAX_NAME_LEN: usize = 200;
/// Size cap per playlist: 500 entries is far past any sensible video list
/// and bounds every rewrite.
pub const MAX_ENTRIES: usize = 500;

#[derive(Debug)]
pub enum VideoPlaylistError {
    Sql(rusqlite::Error),
    /// Name already in use (NOCASE).
    DuplicateName,
    /// Blank name (create/rename).
    EmptyName,
    /// Playlist id does not exist.
    NotFound,
    /// The referenced link id does not exist in `links`.
    UnknownLink,
    /// The referenced video file id does not exist in `video_files`.
    UnknownVideoFile,
    /// The playlist already contains this link (duplicates are refused;
    /// decided in the F4 UX round — silent appends looked like data loss).
    AlreadyInList,
    /// The entry position is outside 0..len.
    OutOfRange,
    /// The playlist already holds MAX_ENTRIES entries.
    TooManyEntries,
}

impl std::fmt::Display for VideoPlaylistError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VideoPlaylistError::Sql(e) => write!(f, "database error: {e}"),
            VideoPlaylistError::DuplicateName => {
                f.write_str("a video playlist with this name already exists")
            }
            VideoPlaylistError::EmptyName => f.write_str("video playlist name cannot be empty"),
            VideoPlaylistError::NotFound => f.write_str("video playlist not found"),
            VideoPlaylistError::UnknownLink => f.write_str("saved link not found"),
            VideoPlaylistError::UnknownVideoFile => f.write_str("own video not found"),
            VideoPlaylistError::AlreadyInList => f.write_str("that video is already in this list"),
            VideoPlaylistError::OutOfRange => f.write_str("position out of range"),
            VideoPlaylistError::TooManyEntries => {
                write!(f, "video playlist is full ({MAX_ENTRIES} entries)")
            }
        }
    }
}

impl std::error::Error for VideoPlaylistError {}

impl From<rusqlite::Error> for VideoPlaylistError {
    fn from(e: rusqlite::Error) -> Self {
        VideoPlaylistError::Sql(e)
    }
}

/// One entry with the fields its link carries — enough for the webview to
/// play it through the `link_video_id` contract without a second query.
/// Which collection an entry references (migration 0011). Exactly one
/// of the two ids is set per row — enforced by the DB CHECK too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoEntryKind {
    YouTube,
    Local,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct VideoPlaylistEntry {
    pub kind: VideoEntryKind,
    /// Set for kind = YouTube only.
    pub link_id: Option<i64>,
    /// Set for kind = Local only.
    pub video_file_id: Option<i64>,
    pub position: i64,
    pub date_added: i64,
    /// The canonical watch URL (YouTube rows) — empty for local rows.
    pub url: String,
    /// The validated 11-char id (YouTube rows) — empty for local rows.
    pub video_id: String,
    /// The saved title (YouTube) or file title (local).
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct VideoPlaylist {
    pub id: i64,
    pub name: String,
    pub date_added: i64,
    pub entries: Vec<VideoPlaylistEntry>,
}

fn now_secs() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    )
    .unwrap_or(0)
}

fn normalize_name(name: &str) -> Result<String, VideoPlaylistError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(VideoPlaylistError::EmptyName);
    }
    Ok(trimmed.chars().take(MAX_NAME_LEN).collect())
}

/// Map the UNIQUE(name COLLATE NOCASE) violation to a user-facing error.
fn map_unique_name(err: rusqlite::Error) -> VideoPlaylistError {
    if let rusqlite::Error::SqliteFailure(code, Some(message)) = &err {
        if code.code == rusqlite::ErrorCode::ConstraintViolation
            && message.contains("video_playlists.name")
        {
            return VideoPlaylistError::DuplicateName;
        }
    }
    VideoPlaylistError::Sql(err)
}

fn begin(conn: &Connection) -> Result<(), VideoPlaylistError> {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    Ok(())
}

fn finish<T>(
    conn: &Connection,
    outcome: Result<T, VideoPlaylistError>,
) -> Result<T, VideoPlaylistError> {
    let value = match outcome {
        Ok(value) => value,
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK");
            return Err(err);
        }
    };
    conn.execute_batch("COMMIT")?;
    Ok(value)
}

/// One entry row joined with its link; ordered by position.
fn load_entries(
    conn: &Connection,
    playlist_id: i64,
) -> Result<Vec<VideoPlaylistEntry>, VideoPlaylistError> {
    let mut statement = conn.prepare(
        "SELECT e.position, e.kind, e.link_id, e.video_file_id, e.date_added,
                l.url, l.video_id, l.title, vf.title
         FROM video_playlist_entries e
         LEFT JOIN links l ON l.id = e.link_id
         LEFT JOIN video_files vf ON vf.id = e.video_file_id
         WHERE e.playlist_id = ?1
         ORDER BY e.position",
    )?;
    let rows = statement.query_map(rusqlite::params![playlist_id], |row| {
        // A hand-edited malformed video_id is blanked for the webview —
        // the same rule as link_list (only validated ids reach the player).
        let kind: String = row.get(1)?;
        let video_id: Option<String> = row.get(6)?;
        Ok(VideoPlaylistEntry {
            kind: if kind == "local" {
                VideoEntryKind::Local
            } else {
                VideoEntryKind::YouTube
            },
            link_id: row.get(2)?,
            video_file_id: row.get(3)?,
            position: row.get(0)?,
            date_added: row.get(4)?,
            url: row.get::<_, Option<String>>(5)?.unwrap_or_default(),
            video_id: video_id
                .filter(|id| crate::links::is_video_id(id))
                .unwrap_or_default(),
            title: row.get::<_, Option<String>>(7)?.unwrap_or_default(),
        })
    })?;
    let mut entries = Vec::new();
    for row in rows {
        entries.push(row?);
    }
    Ok(entries)
}

/// One playlist's entries in position order (public: the webview's
/// single-playlist view and the controller both read through this).
pub fn video_playlist_entries(
    conn: &Connection,
    playlist_id: i64,
) -> Result<Vec<VideoPlaylistEntry>, VideoPlaylistError> {
    load_entries(conn, playlist_id)
}

/// (link_id, date_added) pairs in position order — dates survive rewrites.
/// One stored entry in position order: kind + its reference id + the
/// date (dates survive rewrites). Exactly one reference id is set.
struct StoredEntry {
    kind: VideoEntryKind,
    link_id: Option<i64>,
    video_file_id: Option<i64>,
    date_added: i64,
}

fn load_rows(conn: &Connection, playlist_id: i64) -> Result<Vec<StoredEntry>, VideoPlaylistError> {
    let mut statement = conn.prepare(
        "SELECT kind, link_id, video_file_id, date_added FROM video_playlist_entries
         WHERE playlist_id = ?1 ORDER BY position",
    )?;
    let rows = statement.query_map(rusqlite::params![playlist_id], |row| {
        let kind: String = row.get(0)?;
        Ok(StoredEntry {
            kind: if kind == "local" {
                VideoEntryKind::Local
            } else {
                VideoEntryKind::YouTube
            },
            link_id: row.get(1)?,
            video_file_id: row.get(2)?,
            date_added: row.get(3)?,
        })
    })?;
    let mut entries = Vec::new();
    for row in rows {
        entries.push(row?);
    }
    Ok(entries)
}

fn write_rows(
    conn: &Connection,
    playlist_id: i64,
    rows: &[StoredEntry],
) -> Result<(), VideoPlaylistError> {
    conn.execute(
        "DELETE FROM video_playlist_entries WHERE playlist_id = ?1",
        [playlist_id],
    )?;
    for (position, entry) in rows.iter().enumerate() {
        let kind = match entry.kind {
            VideoEntryKind::YouTube => "youtube",
            VideoEntryKind::Local => "local",
        };
        conn.execute(
            "INSERT INTO video_playlist_entries (playlist_id, kind, link_id, video_file_id, position, date_added)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![playlist_id, kind, entry.link_id, entry.video_file_id, position as i64, entry.date_added],
        )?;
    }
    Ok(())
}

fn playlist_exists(conn: &Connection, playlist_id: i64) -> Result<bool, VideoPlaylistError> {
    let id: Option<i64> = conn
        .query_row(
            "SELECT id FROM video_playlists WHERE id = ?1",
            [playlist_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(id.is_some())
}

/// All video playlists, newest first, entries in position order.
pub fn video_playlist_list(conn: &Connection) -> Result<Vec<VideoPlaylist>, VideoPlaylistError> {
    let mut statement = conn.prepare(
        "SELECT id, name, date_added FROM video_playlists ORDER BY date_added DESC, id DESC",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(VideoPlaylist {
            id: row.get(0)?,
            name: row.get(1)?,
            date_added: row.get(2)?,
            entries: Vec::new(),
        })
    })?;
    let mut playlists = Vec::new();
    for row in rows {
        let mut playlist = row?;
        playlist.entries = load_entries(conn, playlist.id)?;
        playlists.push(playlist);
    }
    Ok(playlists)
}

pub fn video_playlist_create(
    conn: &Connection,
    name: &str,
) -> Result<VideoPlaylist, VideoPlaylistError> {
    let name = normalize_name(name)?;
    let date_added = now_secs();
    conn.execute(
        "INSERT INTO video_playlists (name, date_added) VALUES (?1, ?2)",
        rusqlite::params![name, date_added],
    )
    .map_err(map_unique_name)?;
    let id = conn.last_insert_rowid();
    Ok(VideoPlaylist {
        id,
        name,
        date_added,
        entries: Vec::new(),
    })
}

pub fn video_playlist_rename(
    conn: &Connection,
    playlist_id: i64,
    name: &str,
) -> Result<(), VideoPlaylistError> {
    let name = normalize_name(name)?;
    let changed = conn
        .execute(
            "UPDATE video_playlists SET name = ?2 WHERE id = ?1",
            rusqlite::params![playlist_id, name],
        )
        .map_err(map_unique_name)?;
    if changed == 0 {
        return Err(VideoPlaylistError::NotFound);
    }
    Ok(())
}

pub fn video_playlist_delete(
    conn: &Connection,
    playlist_id: i64,
) -> Result<(), VideoPlaylistError> {
    let changed = conn.execute("DELETE FROM video_playlists WHERE id = ?1", [playlist_id])?;
    if changed == 0 {
        return Err(VideoPlaylistError::NotFound);
    }
    Ok(())
}

pub fn video_playlist_add_link(
    conn: &Connection,
    playlist_id: i64,
    link_id: i64,
) -> Result<(), VideoPlaylistError> {
    if !playlist_exists(conn, playlist_id)? {
        return Err(VideoPlaylistError::NotFound);
    }
    let link: Option<i64> = conn
        .query_row("SELECT id FROM links WHERE id = ?1", [link_id], |row| {
            row.get(0)
        })
        .optional()?;
    if link.is_none() {
        return Err(VideoPlaylistError::UnknownLink);
    }
    begin(conn)?;
    let outcome = (|| -> Result<(), VideoPlaylistError> {
        let mut rows = load_rows(conn, playlist_id)?;
        if rows
            .iter()
            .any(|e| e.kind == VideoEntryKind::YouTube && e.link_id == Some(link_id))
        {
            return Err(VideoPlaylistError::AlreadyInList);
        }
        if rows.len() >= MAX_ENTRIES {
            return Err(VideoPlaylistError::TooManyEntries);
        }
        rows.push(StoredEntry {
            kind: VideoEntryKind::YouTube,
            link_id: Some(link_id),
            video_file_id: None,
            date_added: now_secs(),
        });
        write_rows(conn, playlist_id, &rows)?;
        Ok(())
    })();
    finish(conn, outcome)
}

/// Add one of the user's OWN video files (kind='local'). The file row
/// must exist; duplicates are refused with the same message as links.
pub fn video_playlist_add_local(
    conn: &Connection,
    playlist_id: i64,
    video_file_id: i64,
) -> Result<(), VideoPlaylistError> {
    if !playlist_exists(conn, playlist_id)? {
        return Err(VideoPlaylistError::NotFound);
    }
    let file: Option<i64> = conn
        .query_row(
            "SELECT id FROM video_files WHERE id = ?1",
            [video_file_id],
            |row| row.get(0),
        )
        .optional()?;
    if file.is_none() {
        return Err(VideoPlaylistError::UnknownVideoFile);
    }
    begin(conn)?;
    let outcome = (|| -> Result<(), VideoPlaylistError> {
        let mut rows = load_rows(conn, playlist_id)?;
        if rows
            .iter()
            .any(|e| e.kind == VideoEntryKind::Local && e.video_file_id == Some(video_file_id))
        {
            return Err(VideoPlaylistError::AlreadyInList);
        }
        if rows.len() >= MAX_ENTRIES {
            return Err(VideoPlaylistError::TooManyEntries);
        }
        rows.push(StoredEntry {
            kind: VideoEntryKind::Local,
            link_id: None,
            video_file_id: Some(video_file_id),
            date_added: now_secs(),
        });
        write_rows(conn, playlist_id, &rows)?;
        Ok(())
    })();
    finish(conn, outcome)
}

/// Add several own-video files in order, ALL OR NOTHING: one unknown id
/// rolls the whole batch back (a partial add looks like success with a
/// silent gap). Returns the number appended.
pub fn video_playlist_add_many_locals(
    conn: &Connection,
    playlist_id: i64,
    video_file_ids: &[i64],
) -> Result<usize, VideoPlaylistError> {
    if !playlist_exists(conn, playlist_id)? {
        return Err(VideoPlaylistError::NotFound);
    }
    begin(conn)?;
    let outcome = (|| -> Result<usize, VideoPlaylistError> {
        let mut rows = load_rows(conn, playlist_id)?;
        if rows.len() + video_file_ids.len() > MAX_ENTRIES {
            return Err(VideoPlaylistError::TooManyEntries);
        }
        for id in video_file_ids {
            let exists: Option<i64> = conn
                .query_row("SELECT id FROM video_files WHERE id = ?1", [id], |row| {
                    row.get(0)
                })
                .optional()?;
            if exists.is_none() {
                return Err(VideoPlaylistError::UnknownVideoFile);
            }
            if rows
                .iter()
                .any(|e| e.kind == VideoEntryKind::Local && e.video_file_id == Some(*id))
            {
                return Err(VideoPlaylistError::AlreadyInList);
            }
        }
        let before = rows.len();
        for id in video_file_ids {
            rows.push(StoredEntry {
                kind: VideoEntryKind::Local,
                link_id: None,
                video_file_id: Some(*id),
                date_added: now_secs(),
            });
        }
        write_rows(conn, playlist_id, &rows)?;
        Ok(rows.len() - before)
    })();
    finish(conn, outcome)
}

pub fn video_playlist_remove_entry(
    conn: &Connection,
    playlist_id: i64,
    position: usize,
) -> Result<(), VideoPlaylistError> {
    begin(conn)?;
    let outcome = (|| -> Result<(), VideoPlaylistError> {
        let mut rows = load_rows(conn, playlist_id)?;
        if !playlist_exists(conn, playlist_id)? || position >= rows.len() {
            return Err(VideoPlaylistError::OutOfRange);
        }
        rows.remove(position);
        write_rows(conn, playlist_id, &rows)?;
        Ok(())
    })();
    finish(conn, outcome)
}

/// Move one entry from `from` to `to`; the list is renumbered densely.
pub fn video_playlist_move_entry(
    conn: &Connection,
    playlist_id: i64,
    from: usize,
    to: usize,
) -> Result<(), VideoPlaylistError> {
    begin(conn)?;
    let outcome = (|| -> Result<(), VideoPlaylistError> {
        let mut rows = load_rows(conn, playlist_id)?;
        if from >= rows.len() || to >= rows.len() {
            return Err(VideoPlaylistError::OutOfRange);
        }
        let item = rows.remove(from);
        rows.insert(to, item);
        write_rows(conn, playlist_id, &rows)?;
        Ok(())
    })();
    finish(conn, outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use op_db::migrate;

    fn conn() -> Connection {
        let conn = Connection::open_in_memory().expect("in-memory db");
        migrate(&conn, None).expect("migrations");
        conn
    }

    /// A saved link row to reference; returns the row id.
    fn add_link(conn: &Connection, url: &str, video_id: &str) -> i64 {
        conn.execute(
            "INSERT INTO links (url, video_id, title, date_added) VALUES (?1, ?2, ?3, 1)",
            rusqlite::params![url, video_id, format!("t-{video_id}")],
        )
        .expect("insert link");
        conn.last_insert_rowid()
    }

    #[test]
    fn create_list_rename_delete_roundtrip() {
        let conn = conn();
        let created = video_playlist_create(&conn, "Chill mixes").unwrap();
        assert_eq!(created.name, "Chill mixes");
        assert!(created.entries.is_empty());

        video_playlist_rename(&conn, created.id, "Focus mixes").unwrap();
        let listed = video_playlist_list(&conn).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "Focus mixes");

        video_playlist_delete(&conn, created.id).unwrap();
        assert!(video_playlist_list(&conn).unwrap().is_empty());
        assert!(matches!(
            video_playlist_delete(&conn, created.id),
            Err(VideoPlaylistError::NotFound)
        ));
    }

    #[test]
    fn adding_the_same_link_twice_is_rejected_with_a_clear_error() {
        let conn = conn();
        let link = add_link(&conn, "https://youtu.be/dQw4w9WgXcQ", "dQw4w9WgXcQ");
        let list = video_playlist_create(&conn, "List").unwrap();
        video_playlist_add_link(&conn, list.id, link).unwrap();
        // A duplicate must be BLOCKED with a message the UI can show as-is
        // (F4 decision: duplicates are refused, not silently appended).
        let err = video_playlist_add_link(&conn, list.id, link).unwrap_err();
        assert_eq!(err.to_string(), "that video is already in this list");
        assert_eq!(load_rows(&conn, list.id).unwrap().len(), 1);
    }

    #[test]
    fn blank_and_duplicate_names_rejected_nocase() {
        let conn = conn();
        assert!(matches!(
            video_playlist_create(&conn, "   "),
            Err(VideoPlaylistError::EmptyName)
        ));
        video_playlist_create(&conn, "Late night").unwrap();
        assert!(matches!(
            video_playlist_create(&conn, "late NIGHT"),
            Err(VideoPlaylistError::DuplicateName)
        ));
        let created = video_playlist_create(&conn, "x").unwrap();
        assert!(matches!(
            video_playlist_rename(&conn, created.id, "LATE NIGHT"),
            Err(VideoPlaylistError::DuplicateName)
        ));
    }

    #[test]
    fn long_names_truncated_to_cap() {
        let conn = conn();
        let long = "n".repeat(MAX_NAME_LEN + 50);
        let created = video_playlist_create(&conn, &long).unwrap();
        assert_eq!(created.name.chars().count(), MAX_NAME_LEN);
    }

    #[test]
    fn add_link_appends_in_order_and_validates() {
        let conn = conn();
        let first = add_link(
            &conn,
            "https://www.youtube.com/watch?v=oAVhUAaVCVQ",
            "oAVhUAaVCVQ",
        );
        let second = add_link(
            &conn,
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "dQw4w9WgXcQ",
        );
        let playlist = video_playlist_create(&conn, "Mix").unwrap();

        video_playlist_add_link(&conn, playlist.id, first).unwrap();
        video_playlist_add_link(&conn, playlist.id, second).unwrap();

        let listed = video_playlist_list(&conn).unwrap();
        assert_eq!(listed[0].entries.len(), 2);
        assert_eq!(listed[0].entries[0].link_id, Some(first));
        assert_eq!(listed[0].entries[0].position, 0);
        assert_eq!(listed[0].entries[0].video_id, "oAVhUAaVCVQ");
        assert_eq!(listed[0].entries[1].link_id, Some(second));

        assert!(matches!(
            video_playlist_add_link(&conn, playlist.id, 99_999),
            Err(VideoPlaylistError::UnknownLink)
        ));
        assert!(matches!(
            video_playlist_add_link(&conn, 99_999, first),
            Err(VideoPlaylistError::NotFound)
        ));
    }

    #[test]
    fn entry_cap_enforced() {
        let conn = conn();
        let playlist = video_playlist_create(&conn, "Big").unwrap();
        for i in 0..MAX_ENTRIES {
            let video_id = format!("vid{i:08}x");
            let link = add_link(
                &conn,
                &format!("https://www.youtube.com/watch?v={video_id}"),
                &video_id,
            );
            video_playlist_add_link(&conn, playlist.id, link).unwrap();
        }
        let extra = add_link(
            &conn,
            "https://www.youtube.com/watch?v=vidOVERFLOW",
            "vidOVERFLOW",
        );
        assert!(matches!(
            video_playlist_add_link(&conn, playlist.id, extra),
            Err(VideoPlaylistError::TooManyEntries)
        ));
        // The failed add left the list untouched (rolled back).
        let listed = video_playlist_list(&conn).unwrap();
        assert_eq!(listed[0].entries.len(), MAX_ENTRIES);
    }

    #[test]
    fn remove_entry_closes_gap() {
        let conn = conn();
        let ids: Vec<i64> = (0..3)
            .map(|i| {
                let video_id = format!("vid{i:08}x");
                add_link(
                    &conn,
                    &format!("https://www.youtube.com/watch?v={video_id}"),
                    &video_id,
                )
            })
            .collect();
        let playlist = video_playlist_create(&conn, "R").unwrap();
        for &id in &ids {
            video_playlist_add_link(&conn, playlist.id, id).unwrap();
        }
        video_playlist_remove_entry(&conn, playlist.id, 1).unwrap();
        let listed = video_playlist_list(&conn).unwrap();
        let positions: Vec<i64> = listed[0].entries.iter().map(|e| e.position).collect();
        assert_eq!(positions, vec![0, 1]);
        assert_eq!(listed[0].entries[0].link_id, Some(ids[0]));
        assert_eq!(listed[0].entries[1].link_id, Some(ids[2]));
        assert!(matches!(
            video_playlist_remove_entry(&conn, playlist.id, 5),
            Err(VideoPlaylistError::OutOfRange)
        ));
    }

    #[test]
    fn move_entry_reorders() {
        let conn = conn();
        let ids: Vec<i64> = (0..3)
            .map(|i| {
                let video_id = format!("vid{i:08}x");
                add_link(
                    &conn,
                    &format!("https://www.youtube.com/watch?v={video_id}"),
                    &video_id,
                )
            })
            .collect();
        let playlist = video_playlist_create(&conn, "M").unwrap();
        for &id in &ids {
            video_playlist_add_link(&conn, playlist.id, id).unwrap();
        }
        video_playlist_move_entry(&conn, playlist.id, 2, 0).unwrap();
        let listed = video_playlist_list(&conn).unwrap();
        let order: Vec<i64> = listed[0]
            .entries
            .iter()
            .map(|e| e.link_id.expect("youtube rows in this legacy test"))
            .collect();
        assert_eq!(order, vec![ids[2], ids[0], ids[1]]);
        assert!(matches!(
            video_playlist_move_entry(&conn, playlist.id, 0, 9),
            Err(VideoPlaylistError::OutOfRange)
        ));
    }

    #[test]
    fn deleting_playlist_or_link_cascades_entries() {
        let conn = conn();
        let link = add_link(
            &conn,
            "https://www.youtube.com/watch?v=oAVhUAaVCVQ",
            "oAVhUAaVCVQ",
        );
        let playlist = video_playlist_create(&conn, "C").unwrap();
        video_playlist_add_link(&conn, playlist.id, link).unwrap();
        let other = video_playlist_create(&conn, "D").unwrap();
        video_playlist_add_link(&conn, other.id, link).unwrap();

        // Deleting the link cascades out of both lists.
        conn.execute("DELETE FROM links WHERE id = ?1", [link])
            .unwrap();
        assert!(video_playlist_list(&conn).unwrap()[0].entries.is_empty());

        // Deleting a playlist removes its entries only.
        let link2 = add_link(
            &conn,
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "dQw4w9WgXcQ",
        );
        video_playlist_add_link(&conn, other.id, link2).unwrap();
        video_playlist_delete(&conn, other.id).unwrap();
        let listed = video_playlist_list(&conn).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, playlist.id);
        assert!(listed[0].entries.is_empty());
    }

    #[test]
    fn hand_edited_malformed_video_id_is_blanked_for_the_webview() {
        let conn = conn();
        conn.execute(
            "INSERT INTO links (url, video_id, title, date_added)
                 VALUES ('https://www.youtube.com/watch?v=oAVhUAaVCVQ', 'not valid!', 'T', 1)",
            [],
        )
        .unwrap();
        let link: i64 = conn
            .query_row("SELECT id FROM links", [], |r| r.get(0))
            .unwrap();
        let playlist = video_playlist_create(&conn, "V").unwrap();
        video_playlist_add_link(&conn, playlist.id, link).unwrap();
        let listed = video_playlist_list(&conn).unwrap();
        assert_eq!(listed[0].entries[0].video_id, "");
    }

    #[test]
    fn reorder_keeps_entry_dates() {
        let conn = conn();
        let link = add_link(
            &conn,
            "https://www.youtube.com/watch?v=oAVhUAaVCVQ",
            "oAVhUAaVCVQ",
        );
        let playlist = video_playlist_create(&conn, "Dates").unwrap();
        video_playlist_add_link(&conn, playlist.id, link).unwrap();
        let before = video_playlist_list(&conn).unwrap()[0].entries[0].date_added;
        video_playlist_move_entry(&conn, playlist.id, 0, 0).unwrap();
        let after = video_playlist_list(&conn).unwrap()[0].entries[0].date_added;
        assert_eq!(before, after);
    }
}

#[cfg(test)]
mod kind_tests {
    use super::*;
    use op_db::migrate;

    fn conn() -> Connection {
        let conn = Connection::open_in_memory().expect("in-memory db");
        migrate(&conn, None).expect("migrations");
        conn
    }

    fn add_link(conn: &Connection, url: &str, video_id: &str) -> i64 {
        conn.execute(
            "INSERT INTO links (url, video_id, title, date_added) VALUES (?1, ?2, ?3, 1)",
            rusqlite::params![url, video_id, format!("t-{video_id}")],
        )
        .expect("insert link");
        conn.last_insert_rowid()
    }

    fn add_file(conn: &Connection, path: &str) -> i64 {
        conn.execute(
            "INSERT INTO video_files (path, title, duration_ms, size_bytes, date_added)
             VALUES (?1, ?2, 1000, 10, 1)",
            rusqlite::params![path, format!("t-{path}")],
        )
        .expect("insert file");
        conn.last_insert_rowid()
    }

    #[test]
    fn a_local_file_joins_a_link_playlist_and_positions_interleave() {
        let conn = conn();
        let list = video_playlist_create(&conn, "Mixed").unwrap();
        let link = add_link(&conn, "https://youtu.be/dQw4w9WgXcQ", "dQw4w9WgXcQ");
        video_playlist_add_link(&conn, list.id, link).unwrap();
        let file = add_file(&conn, "music/clip.mp4");
        video_playlist_add_local(&conn, list.id, file).unwrap();

        let entries = video_playlist_entries(&conn, list.id).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].kind, VideoEntryKind::YouTube);
        assert_eq!(entries[0].link_id, Some(link));
        assert_eq!(entries[1].kind, VideoEntryKind::Local);
        assert_eq!(entries[1].video_file_id, Some(file));
        assert!(
            entries[1].url.is_empty(),
            "a local row carries no YouTube url"
        );

        // The same file twice is refused (same duplicate rule as links).
        let err = video_playlist_add_local(&conn, list.id, file).unwrap_err();
        assert_eq!(err.to_string(), "that video is already in this list");

        // An unknown file id is refused.
        assert!(matches!(
            video_playlist_add_local(&conn, list.id, file + 999),
            Err(VideoPlaylistError::UnknownVideoFile)
        ));

        // Move across kinds: the local entry to position 0.
        video_playlist_move_entry(&conn, list.id, 1, 0).unwrap();
        let entries = video_playlist_entries(&conn, list.id).unwrap();
        assert_eq!(entries[0].kind, VideoEntryKind::Local);
        assert_eq!(entries[1].kind, VideoEntryKind::YouTube);
    }

    #[test]
    fn add_many_locals_appends_in_order_and_is_atomic() {
        let conn = conn();
        let list = video_playlist_create(&conn, "Batch").unwrap();
        let f1 = add_file(&conn, "music/a.mp4");
        let f2 = add_file(&conn, "music/b.mp4");
        // f3 does not exist: the whole batch must roll back.
        let added = video_playlist_add_many_locals(&conn, list.id, &[f1, f2, f3_absent()]);
        assert!(added.is_err());
        assert_eq!(
            video_playlist_entries(&conn, list.id).unwrap().len(),
            0,
            "atomic"
        );
        let added = video_playlist_add_many_locals(&conn, list.id, &[f1, f2]).unwrap();
        assert_eq!(added, 2);
        let entries = video_playlist_entries(&conn, list.id).unwrap();
        assert_eq!(entries[0].video_file_id, Some(f1));
        assert_eq!(entries[1].video_file_id, Some(f2));
    }

    fn f3_absent() -> i64 {
        999_999
    }
}
