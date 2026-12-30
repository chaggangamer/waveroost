//! The user's own video files (V4, migration 0009): local, user-owned
//! clips added through the native file picker, kept OUT of the music
//! library (a separate table — never presented as local music) and served
//! to a `<video>` element through the restricted `opvid://` protocol.
//!
//! Validation posture: the path is canonicalized server-side (the picker
//! result is re-validated by the add command — the webview can name a
//! file, but every stored path went through the same checks), symlinks
//! are refused, the extension allow-list is mp4/webm/m4v (WebView2 does
//! not play mkv/avi — documented), and an add-time size cap bounds what
//! the protocol will ever serve.

use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;

/// Add-time size cap (generous: well above any sensible phone clip).
pub const MAX_VIDEO_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// Title cap, mirroring the links title cap.
pub const MAX_TITLE_LEN: usize = 200;
/// Container probing reads at most this many leading bytes for the moov
/// box (best-effort duration; non-faststart files beyond the window simply
/// report no duration).
const PROBE_WINDOW: usize = 16 * 1024 * 1024;

const ALLOWED_EXTENSIONS: [&str; 3] = ["mp4", "webm", "m4v"];

#[derive(Debug)]
pub enum VideoFileError {
    Sql(rusqlite::Error),
    Io(std::io::Error),
    /// The path is not an allowed video container.
    UnsupportedExtension,
    /// The path (after canonicalization) is a symlink — refused.
    SymlinkDenied,
    /// The file exceeds MAX_VIDEO_BYTES.
    TooLarge,
    /// The file vanished between pick and add.
    NotFound,
    /// The stored row id does not exist.
    UnknownVideo,
}

impl std::fmt::Display for VideoFileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VideoFileError::Sql(e) => write!(f, "database error: {e}"),
            VideoFileError::Io(e) => write!(f, "filesystem error: {e}"),
            VideoFileError::UnsupportedExtension => {
                f.write_str("only mp4, webm and m4v videos are supported")
            }
            VideoFileError::SymlinkDenied => f.write_str("symlinked videos are not supported"),
            VideoFileError::TooLarge => {
                write!(
                    f,
                    "video is larger than the {} GiB limit",
                    MAX_VIDEO_BYTES >> 30
                )
            }
            VideoFileError::NotFound => f.write_str("video file not found"),
            VideoFileError::UnknownVideo => f.write_str("video not found"),
        }
    }
}

impl std::error::Error for VideoFileError {}

impl From<rusqlite::Error> for VideoFileError {
    fn from(e: rusqlite::Error) -> Self {
        VideoFileError::Sql(e)
    }
}

/// One user-owned video (mirror of the migration-0009 `video_files` row).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VideoFileRow {
    pub id: i64,
    pub path: String,
    pub title: String,
    pub duration_ms: Option<i64>,
    pub size_bytes: i64,
    pub date_added: i64,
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

/// Best-effort duration of an MP4-family container (mp4/m4v): find the
/// `moov` box within the probe window and read `mvhd`'s timescale and
/// duration. Anything unexpected → None ("when available").
pub fn mp4_duration_ms(head: &[u8]) -> Option<i64> {
    fn box_len(bytes: &[u8], at: usize) -> Option<(usize, usize)> {
        // Returns (header_end, total_size). size==1 → 64-bit largesize.
        if at + 8 > bytes.len() {
            return None;
        }
        let size32 = u32::from_be_bytes(bytes[at..at + 4].try_into().ok()?) as usize;
        if size32 == 1 {
            if at + 16 > bytes.len() {
                return None;
            }
            let size64 = u64::from_be_bytes(bytes[at + 8..at + 16].try_into().ok()?) as usize;
            Some((at + 16, size64))
        } else if size32 == 0 {
            // Extends to EOF.
            Some((at + 8, bytes.len() - at))
        } else {
            Some((at + 8, size32))
        }
    }
    fn find_box(
        bytes: &[u8],
        start: usize,
        limit: usize,
        kind: &[u8; 4],
    ) -> Option<(usize, usize)> {
        let mut at = start;
        while at < limit {
            let (header_end, size) = box_len(bytes, at)?;
            if size < header_end - at || at + size > bytes.len() {
                return None;
            }
            if &bytes[at + 4..at + 8] == kind {
                return Some((at + 8, size - (header_end - at)));
            }
            at += size;
        }
        None
    }
    // Walk top-level boxes for `moov`, then its `mvhd`.
    let (moov_body, moov_len) = find_box(head, 0, head.len(), b"moov")?;
    let moov_end = (moov_body + moov_len).min(head.len());
    let (mvhd_body, mvhd_len) = find_box(head, moov_body, moov_end, b"mvhd")?;
    let mvhd_end = (mvhd_body + mvhd_len).min(head.len());
    if mvhd_len < 20 {
        return None;
    }
    let body = &head[mvhd_body..mvhd_end];
    let version = body[0];
    let (timescale, duration): (u64, u64) = if version == 1 {
        if mvhd_len < 32 {
            return None;
        }
        let timescale = u32::from_be_bytes(body[20..24].try_into().ok()?) as u64;
        let duration = u64::from_be_bytes(body[24..32].try_into().ok()?);
        (timescale, duration)
    } else {
        let timescale = u32::from_be_bytes(body[12..16].try_into().ok()?) as u64;
        let duration = u32::from_be_bytes(body[16..20].try_into().ok()?) as u64;
        (timescale, duration)
    };
    if timescale == 0 {
        return None;
    }
    Some(i64::try_from(duration.saturating_mul(1000) / timescale).unwrap_or(0))
}

/// Read the probe window of a file and report its duration (mp4/m4v only).
fn probe_duration(path: &std::path::Path) -> Option<i64> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len == 0 {
        return None;
    }
    let mut head = vec![0u8; PROBE_WINDOW.min(len as usize)];
    file.read_exact(&mut head).ok()?;
    mp4_duration_ms(&head)
}

fn allowed_extension(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ALLOWED_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Validate + store one picked video. The canonical visible path is
/// stored (no `\\?\` prefixes); symlinks are refused; the extension must
/// be allowed; the size is capped. Re-adding the same file is idempotent
/// and returns the (possibly re-titled) existing row.
pub fn add_video_file(
    conn: &Connection,
    raw_path: &str,
    title_override: Option<&str>,
) -> Result<VideoFileRow, VideoFileError> {
    let path = std::path::Path::new(raw_path);
    if !allowed_extension(path) {
        return Err(VideoFileError::UnsupportedExtension);
    }
    let canonical = crate::path::canonicalize_visible(path).map_err(VideoFileError::Io)?;
    if crate::path::is_link_path(&canonical) {
        return Err(VideoFileError::SymlinkDenied);
    }
    if !canonical.is_file() {
        return Err(VideoFileError::NotFound);
    }
    let size = canonical.metadata().map_err(VideoFileError::Io)?.len();
    if size > MAX_VIDEO_BYTES {
        return Err(VideoFileError::TooLarge);
    }
    let duration_ms = probe_duration(&canonical);
    let title: String = match title_override.map(str::trim) {
        Some(t) if !t.is_empty() => t.chars().take(MAX_TITLE_LEN).collect(),
        _ => canonical
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("Video")
            .chars()
            .take(MAX_TITLE_LEN)
            .collect(),
    };
    let path_string = canonical.to_string_lossy().to_string();
    let date_added = now_secs();
    conn.execute(
        "INSERT OR IGNORE INTO video_files (path, title, duration_ms, size_bytes, date_added)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![path_string, title, duration_ms, size as i64, date_added],
    )?;
    let row = conn.query_row(
        "SELECT id, path, title, duration_ms, size_bytes, date_added
             FROM video_files WHERE path = ?1",
        [&path_string],
        |row| {
            Ok(VideoFileRow {
                id: row.get(0)?,
                path: row.get(1)?,
                title: row.get(2)?,
                duration_ms: row.get(3)?,
                size_bytes: row.get(4)?,
                date_added: row.get(5)?,
            })
        },
    )?;
    Ok(row)
}

/// All stored videos, newest first.
pub fn list_video_files(conn: &Connection) -> Result<Vec<VideoFileRow>, VideoFileError> {
    let mut statement = conn.prepare(
        "SELECT id, path, title, duration_ms, size_bytes, date_added
         FROM video_files ORDER BY date_added DESC, id DESC",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(VideoFileRow {
            id: row.get(0)?,
            path: row.get(1)?,
            title: row.get(2)?,
            duration_ms: row.get(3)?,
            size_bytes: row.get(4)?,
            date_added: row.get(5)?,
        })
    })?;
    let mut files = Vec::new();
    for row in rows {
        files.push(row?);
    }
    Ok(files)
}

/// The canonical path of a stored video — re-checked at serve time (the
/// protocol refuses symlinks and resolves the canonical form itself).
pub fn video_file_path(conn: &Connection, id: i64) -> Result<String, VideoFileError> {
    let path: Option<String> = conn
        .query_row("SELECT path FROM video_files WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .optional()?;
    path.ok_or(VideoFileError::UnknownVideo)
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

    /// A synthetic mp4: ftyp + moov{mvhd, timescale, duration}.
    fn synthetic_mp4(duration_units: u32, timescale: u32, version: u8) -> Vec<u8> {
        let mut body = vec![version];
        body.extend_from_slice(&[0, 0, 0]); // flags
        if version == 1 {
            body.extend_from_slice(&[0; 8]); // creation
            body.extend_from_slice(&[0; 8]); // modification
            body.extend_from_slice(&timescale.to_be_bytes());
            body.extend_from_slice(&(duration_units as u64).to_be_bytes());
        } else {
            body.extend_from_slice(&[0; 4]); // creation
            body.extend_from_slice(&[0; 4]); // modification
            body.extend_from_slice(&timescale.to_be_bytes());
            body.extend_from_slice(&duration_units.to_be_bytes());
        }
        body.extend_from_slice(&[0; 6]); // rate + volume
        let mvhd = {
            let mut b = (body.len() as u32 + 8).to_be_bytes().to_vec();
            b.extend_from_slice(b"mvhd");
            b.extend_from_slice(&body);
            b
        };
        let moov = {
            let mut b = (mvhd.len() as u32 + 8).to_be_bytes().to_vec();
            b.extend_from_slice(b"moov");
            b.extend_from_slice(&mvhd);
            b
        };
        let mut out = 16u32.to_be_bytes().to_vec();
        out.extend_from_slice(b"ftmp");
        out.extend_from_slice(&[0; 8]);
        out.extend_from_slice(&moov);
        out
    }

    fn write_file(dir: &std::path::Path, name: &str, bytes: &[u8]) -> String {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path.to_string_lossy().to_string()
    }

    #[test]
    fn mp4_duration_parsed_from_synthetic_containers() {
        assert_eq!(
            mp4_duration_ms(&synthetic_mp4(61_000, 1_000, 0)),
            Some(61_000)
        );
        assert_eq!(
            mp4_duration_ms(&synthetic_mp4(122_000, 2_000, 1)),
            Some(61_000)
        );
        assert_eq!(mp4_duration_ms(b"not an mp4"), None);
        assert_eq!(mp4_duration_ms(&[]), None);
    }

    fn box_bytes(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut b = ((payload.len() as u32) + 8).to_be_bytes().to_vec();
        b.extend_from_slice(kind);
        b.extend_from_slice(payload);
        b
    }

    /// Hostile-container pin (2026-12-16 review): a mvhd v1 payload of
    /// exactly 28 bytes (version+flags, creation, modification, timescale,
    /// then a TRUNCATED 4-byte duration where 8 belong) must be a
    /// controlled `None`. The v1 branch reads `body[24..32]`, so any guard
    /// below 32 panics on a crafted or truncated user video file.
    #[test]
    fn truncated_mvhd_v1_box_is_a_controlled_none_not_a_panic() {
        let mut mvhd_payload = Vec::new();
        mvhd_payload.push(1u8); // version 1
        mvhd_payload.extend_from_slice(&[0, 0, 0]); // flags
        mvhd_payload.extend_from_slice(&[0; 8]); // creation
        mvhd_payload.extend_from_slice(&[0; 8]); // modification
        mvhd_payload.extend_from_slice(&1_000u32.to_be_bytes()); // timescale
        mvhd_payload.extend_from_slice(&[0x12, 0x34, 0x56, 0x78]); // truncated duration (4 of 8)
        let mvhd = box_bytes(b"mvhd", &mvhd_payload);
        let moov = box_bytes(b"moov", &mvhd);
        let mut head = 16u32.to_be_bytes().to_vec();
        head.extend_from_slice(b"ftyp");
        head.extend_from_slice(&[0; 8]);
        head.extend_from_slice(&moov);
        assert_eq!(mp4_duration_ms(&head), None);
    }

    /// Same class, version 0: the v0 branch reads `body[16..20]` under the
    /// `mvhd_len < 20` guard — a payload of exactly 20 parses (no panic).
    #[test]
    fn truncated_mvhd_v0_box_is_a_controlled_none() {
        let mut mvhd_payload = Vec::new();
        mvhd_payload.push(0u8); // version 0
        mvhd_payload.extend_from_slice(&[0, 0, 0]); // flags
        mvhd_payload.extend_from_slice(&[0; 4]); // creation
        mvhd_payload.extend_from_slice(&[0; 4]); // modification
        mvhd_payload.extend_from_slice(&1_000u32.to_be_bytes()); // timescale
        mvhd_payload.extend_from_slice(&61_000u32.to_be_bytes()); // duration
        let mvhd = box_bytes(b"mvhd", &mvhd_payload);
        let moov = box_bytes(b"moov", &mvhd);
        let mut head = 16u32.to_be_bytes().to_vec();
        head.extend_from_slice(b"ftyp");
        head.extend_from_slice(&[0; 8]);
        head.extend_from_slice(&moov);
        assert_eq!(mp4_duration_ms(&head), Some(61_000));
    }

    /// A crafted v1 duration near u64::MAX must not overflow the
    /// `duration * 1000` multiply (debug panics, release wraps to a wrong
    /// duration) — the value saturates instead.
    #[test]
    fn huge_mvhd_v1_duration_saturates_instead_of_overflowing() {
        let mut mvhd_payload = Vec::new();
        mvhd_payload.push(1u8); // version 1
        mvhd_payload.extend_from_slice(&[0, 0, 0]); // flags
        mvhd_payload.extend_from_slice(&[0; 8]); // creation
        mvhd_payload.extend_from_slice(&[0; 8]); // modification
        mvhd_payload.extend_from_slice(&1_000u32.to_be_bytes()); // timescale
        mvhd_payload.extend_from_slice(&u64::MAX.to_be_bytes()); // duration
        let mvhd = box_bytes(b"mvhd", &mvhd_payload);
        let moov = box_bytes(b"moov", &mvhd);
        let mut head = 16u32.to_be_bytes().to_vec();
        head.extend_from_slice(b"ftyp");
        head.extend_from_slice(&[0; 8]);
        head.extend_from_slice(&moov);
        // Saturates instead of panicking (debug) or wrapping (release).
        assert_eq!(mp4_duration_ms(&head), Some((u64::MAX / 1_000) as i64));
    }

    #[test]
    fn add_validates_extension_and_is_idempotent() {
        let conn = conn();
        let dir = std::env::temp_dir().join(format!("op-vf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        // Wrong extension refused.
        let txt = write_file(&dir, "note.txt", b"hi");
        assert!(matches!(
            add_video_file(&conn, &txt, None),
            Err(VideoFileError::UnsupportedExtension)
        ));

        // Real mp4 accepted, duration probed, title from the stem.
        let mp4 = write_file(&dir, "clip.mp4", &synthetic_mp4(61_000, 1_000, 0));
        let row = add_video_file(&conn, &mp4, None).unwrap();
        assert_eq!(row.duration_ms, Some(61_000));
        assert_eq!(row.title, "clip");

        // Re-adding is idempotent: the stored row (first title) wins.
        let again = add_video_file(&conn, &mp4, Some("Renamed")).unwrap();
        assert_eq!(again.id, row.id);
        assert_eq!(again.title, "clip");

        // Listing is newest-first and the serve-time lookup works.
        let listed = list_video_files(&conn).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(video_file_path(&conn, row.id).unwrap(), row.path);
        assert!(matches!(
            video_file_path(&conn, 99_999),
            Err(VideoFileError::UnknownVideo)
        ));

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_file_reported_and_not_stored() {
        let conn = conn();
        let ghost = std::env::temp_dir().join(format!("op-vf-ghost-{}.mp4", std::process::id()));
        assert!(add_video_file(&conn, &ghost.to_string_lossy(), None).is_err());
        assert!(list_video_files(&conn).unwrap().is_empty());
    }

    #[test]
    fn symlinked_video_refused() {
        let conn = conn();
        let dir = std::env::temp_dir().join(format!("op-vf-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mp4 = write_file(&dir, "clip.mp4", &synthetic_mp4(1_000, 1_000, 0));
        #[cfg(unix)]
        {
            let link = dir.join("link.mp4");
            std::os::unix::fs::symlink(&mp4, &link).unwrap();
            assert!(matches!(
                add_video_file(&conn, &link.to_string_lossy(), None),
                Err(VideoFileError::SymlinkDenied)
            ));
        }
        let _ = mp4;
        std::fs::remove_dir_all(&dir).ok();
    }
}

/// Per-row existence flags for the playlist UI's "missing" state: a row
/// whose file vanished shows Locate/Remove, never plays a dead src.
/// Plain exists() (no canonicalize): the flags drive display only — the
/// restricted opvid serve still re-validates the path at play time.
pub fn missing_flags(rows: &[VideoFileRow]) -> Vec<bool> {
    rows.iter()
        .map(|row| !std::path::Path::new(&row.path).exists())
        .collect()
}

#[cfg(test)]
mod missing_tests {
    use super::*;

    #[test]
    fn missing_flags_are_per_row_and_false_for_existing_files() {
        let dir = std::env::temp_dir().join(format!("op-vf-missing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let present = dir.join("present.mp4");
        std::fs::write(&present, b"x").expect("write file");
        // Relative-style stored paths resolve against nothing: missing.
        let rows = vec![
            VideoFileRow {
                id: 1,
                path: present.to_string_lossy().to_string(),
                title: "present".into(),
                duration_ms: None,
                size_bytes: 1,
                date_added: 1,
            },
            VideoFileRow {
                id: 2,
                path: dir.join("gone.mp4").to_string_lossy().to_string(),
                title: "gone".into(),
                duration_ms: None,
                size_bytes: 1,
                date_added: 1,
            },
        ];
        let flags = missing_flags(&rows);
        assert_eq!(flags.len(), 2);
        assert_eq!(flags[0], false, "existing file is not missing");
        assert_eq!(flags[1], true, "absent file is missing");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
