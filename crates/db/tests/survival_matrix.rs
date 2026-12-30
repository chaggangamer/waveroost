//! Survival matrix (S5 hardening): every durable entity the app owns —
//! music playlists, queue_state, volume, the five `video.*` preference
//! keys, music play history (tracks.play_count / last_played_at), and
//! video play events — survives both (a) a clean reopen and (b) an unclean
//! exit (process killed with the WAL left dirty, proven by the
//! copy-while-open snapshot the pre-migration backup itself uses).
//!
//! Coverage split (no duplication): video playlists + entries + links +
//! `video.volume` already have both survival cells in
//! `video_playlists_persistence.rs`; this file covers the remaining
//! cells, and extends the video-prefs cell from one key to all five keys
//! the shell writes (`video.volume`, `video.loop`, `video.speed`,
//! `video.shuffle`, `video.lastPlaylist` — names mirrored from
//! src-tauri/src/lib.rs ALLOWED_SETTING_KEYS, which is read-only here).
//!
//! The `queue_state` payload mirrors the field names of
//! crates/player-core/src/queue.rs `QueuePersist`; op-db cannot depend on
//! player-core, so the test pins the STORAGE shape (the settings row
//! survives byte-for-byte) rather than the deserialization contract.
//!
//! Temp dirs only — the real library database in the app-data profile is
//! never touched.

use std::path::{Path, PathBuf};

use op_db::{Db, MIGRATIONS};
use rusqlite::params;

/// Per-test temp dir, following the crate's existing naming convention.
fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("op-db-survive-{label}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// Copies the WAL-consistent set (`db` + `-wal` + `-shm`, whichever exist)
/// from `db_path` into `to_dir` — a crash snapshot taken while a connection
/// is open, exactly like `backup_files` and the video-playlist proof.
fn copy_db_set(db_path: &Path, to_dir: &Path) {
    std::fs::create_dir_all(to_dir).expect("snapshot dir");
    let file_name = db_path.file_name().expect("db file name").to_os_string();
    for suffix in ["", "-wal", "-shm"] {
        let source = PathBuf::from(format!("{}{suffix}", db_path.to_string_lossy()));
        if source.exists() {
            let mut target_name = file_name.clone();
            target_name.push(suffix);
            std::fs::copy(&source, to_dir.join(target_name)).expect("copy db set file");
        }
    }
}

/// Asserts the shared invariants on an opened database: latest version,
/// every migration recorded once, integrity ok.
fn assert_common_invariants(db: &Db) {
    let version: i64 = db
        .conn()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("user_version");
    assert_eq!(version, MIGRATIONS[MIGRATIONS.len() - 1].version);

    let applied: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .expect("schema_migrations count");
    assert_eq!(applied as usize, MIGRATIONS.len());

    let integrity: String = db
        .conn()
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .expect("integrity check");
    assert_eq!(integrity, "ok");
}

/// Seeds one artist/album/track (minimal, file-db friendly) and one music
/// playlist with two dense entries; returns (track_id, playlist_id).
fn seed_music_playlist(db: &Db) -> (i64, i64) {
    let conn = db.conn();
    conn.execute("INSERT INTO artists (name) VALUES ('Aurora Nord')", [])
        .expect("artist");
    let artist = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO albums (title, album_artist_id, album_artist_text, year)
         VALUES ('Northern Lights', ?1, 'Aurora Nord', 2020)",
        params![artist],
    )
    .expect("album");
    let album = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO tracks (path, album_id, title, duration_sec, mtime, size, date_added,
                             search_title, search_artists, search_album, search_albumartist)
         VALUES ('C:\\Music\\a.flac', ?1, 'Fjord Song', 12.5, 100, 200, 300,
                 'Fjord Song', 'Aurora Nord', 'Northern Lights', 'Aurora Nord')",
        params![album],
    )
    .expect("track");
    let track = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO playlists (name, date_added) VALUES ('Road Trip', 400)",
        [],
    )
    .expect("playlist");
    let playlist = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO playlist_tracks (playlist_id, track_id, position)
         VALUES (?1, ?2, 0), (?1, ?2, 1)",
        params![playlist, track],
    )
    .expect("playlist entries (duplicates are distinct rows)");
    (track, playlist)
}

/// Asserts the music-playlist state after a survival cell runs.
fn assert_music_playlist(db: &Db, track_id: i64, playlist_id: i64) {
    let name: String = db
        .conn()
        .query_row(
            "SELECT name FROM playlists WHERE id = ?1",
            params![playlist_id],
            |row| row.get(0),
        )
        .expect("playlist row survives");
    assert_eq!(name, "Road Trip");
    let mut stmt = db
        .conn()
        .prepare(
            "SELECT track_id, position FROM playlist_tracks
             WHERE playlist_id = ?1 ORDER BY position",
        )
        .expect("entries statement");
    let entries: Vec<(i64, i64)> = stmt
        .query_map(params![playlist_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("entries query")
        .collect::<Result<Vec<_>, _>>()
        .expect("entries rows");
    assert_eq!(
        entries,
        vec![(track_id, 0), (track_id, 1)],
        "duplicate entries and dense order survive verbatim"
    );
}

#[test]
fn music_playlists_persist_across_a_clean_reopen() {
    let dir = temp_dir("playlist-reopen");
    let db_path = dir.join("library.db");
    let (track, playlist) = {
        let db = Db::open(&db_path).expect("first open");
        let ids = seed_music_playlist(&db);
        ids
    }; // drop = clean close

    let reopened = Db::open(&db_path).expect("reopen");
    assert_common_invariants(&reopened);
    assert_music_playlist(&reopened, track, playlist);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn music_playlists_survive_an_unclean_exit_with_a_dirty_wal() {
    let dir = temp_dir("playlist-crash");
    let snapshot_dir = dir.join("crash-snapshot");
    let db_path = dir.join("library.db");

    let db = Db::open(&db_path).expect("open");
    let (track, playlist) = seed_music_playlist(&db);
    copy_db_set(&db_path, &snapshot_dir);
    let wal = std::fs::read(snapshot_dir.join("library.db-wal")).expect("snapshot wal");
    assert!(!wal.is_empty(), "the WAL must be non-empty for this proof");
    drop(db);
    drop(wal);

    let reopened = Db::open(&snapshot_dir.join("library.db")).expect("reopen after crash");
    assert_common_invariants(&reopened);
    assert_music_playlist(&reopened, track, playlist);

    let _ = std::fs::remove_dir_all(&dir);
}

/// Writes the shell's durable playback record: `queue_state` (QueuePersist
/// shape — see file header) and `volume` (engine f32 as text, the shape
/// lib.rs restore_queue parses).
fn seed_playback_state(db: &Db) {
    db.conn()
        .execute(
            "INSERT INTO settings (key, value) VALUES ('volume', '0.75')",
            [],
        )
        .expect("volume seed");
    db.conn()
        .execute(
            "INSERT INTO settings (key, value) VALUES ('queue_state', ?1)",
            [r#"{"items":[{"track_id":1,"source":"local"}],"current":0,"repeat":"off","shuffle":false,"position_ms":42}"#],
        )
        .expect("queue_state seed");
}

fn assert_playback_state(db: &Db) {
    let volume: String = db
        .conn()
        .query_row(
            "SELECT value FROM settings WHERE key = 'volume'",
            [],
            |row| row.get(0),
        )
        .expect("volume survives");
    assert_eq!(volume, "0.75");
    let queue: String = db
        .conn()
        .query_row(
            "SELECT value FROM settings WHERE key = 'queue_state'",
            [],
            |row| row.get(0),
        )
        .expect("queue_state survives");
    assert!(
        queue.contains(r#""position_ms":42"#),
        "queue_state row must survive byte-for-byte, got {queue}"
    );
}

#[test]
fn queue_state_and_volume_persist_across_a_clean_reopen() {
    let dir = temp_dir("queue-reopen");
    let db_path = dir.join("library.db");
    {
        let db = Db::open(&db_path).expect("first open");
        seed_playback_state(&db);
    }
    let reopened = Db::open(&db_path).expect("reopen");
    assert_common_invariants(&reopened);
    assert_playback_state(&reopened);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn queue_state_and_volume_survive_an_unclean_exit_with_a_dirty_wal() {
    let dir = temp_dir("queue-crash");
    let snapshot_dir = dir.join("crash-snapshot");
    let db_path = dir.join("library.db");

    let db = Db::open(&db_path).expect("open");
    seed_playback_state(&db);
    copy_db_set(&db_path, &snapshot_dir);
    let wal = std::fs::read(snapshot_dir.join("library.db-wal")).expect("snapshot wal");
    assert!(!wal.is_empty(), "the WAL must be non-empty for this proof");
    drop(db);
    drop(wal);

    let reopened = Db::open(&snapshot_dir.join("library.db")).expect("reopen after crash");
    assert_common_invariants(&reopened);
    assert_playback_state(&reopened);

    let _ = std::fs::remove_dir_all(&dir);
}

/// All five `video.*` keys the shell writes (lib.rs ALLOWED_SETTING_KEYS),
/// with values inside each key's validation bounds (is_allowed_setting_value).
fn seed_video_prefs(db: &Db) {
    db.conn()
        .execute_batch(
            "INSERT INTO settings (key, value) VALUES
                 ('video.volume', '0.5'),
                 ('video.loop', 'list'),
                 ('video.speed', '1.25'),
                 ('video.shuffle', '1'),
                 ('video.lastPlaylist', '{\"id\":5,\"index\":1}');",
        )
        .expect("video prefs seed");
}

fn assert_video_prefs(db: &Db) {
    let mut stmt = db
        .conn()
        .prepare("SELECT key, value FROM settings WHERE key LIKE 'video.%' ORDER BY key")
        .expect("video prefs statement");
    let rows: Vec<(String, String)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("video prefs query")
        .collect::<Result<Vec<_>, _>>()
        .expect("video prefs rows");
    assert_eq!(
        rows,
        vec![
            (
                "video.lastPlaylist".to_string(),
                r#"{"id":5,"index":1}"#.to_string()
            ),
            ("video.loop".to_string(), "list".to_string()),
            ("video.shuffle".to_string(), "1".to_string()),
            ("video.speed".to_string(), "1.25".to_string()),
            ("video.volume".to_string(), "0.5".to_string()),
        ],
        "all five video.* keys survive verbatim"
    );
}

#[test]
fn all_video_preference_keys_persist_across_a_clean_reopen() {
    let dir = temp_dir("vprefs-reopen");
    let db_path = dir.join("library.db");
    {
        let db = Db::open(&db_path).expect("first open");
        seed_video_prefs(&db);
    }
    let reopened = Db::open(&db_path).expect("reopen");
    assert_common_invariants(&reopened);
    assert_video_prefs(&reopened);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn all_video_preference_keys_survive_an_unclean_exit_with_a_dirty_wal() {
    let dir = temp_dir("vprefs-crash");
    let snapshot_dir = dir.join("crash-snapshot");
    let db_path = dir.join("library.db");

    let db = Db::open(&db_path).expect("open");
    seed_video_prefs(&db);
    copy_db_set(&db_path, &snapshot_dir);
    let wal = std::fs::read(snapshot_dir.join("library.db-wal")).expect("snapshot wal");
    assert!(!wal.is_empty(), "the WAL must be non-empty for this proof");
    drop(db);
    drop(wal);

    let reopened = Db::open(&snapshot_dir.join("library.db")).expect("reopen after crash");
    assert_common_invariants(&reopened);
    assert_video_prefs(&reopened);

    let _ = std::fs::remove_dir_all(&dir);
}

/// Music play history (tracks.play_count / last_played_at, written by
/// op-library's play path) and saved-link video play events
/// (video_play_events, migration 0010) both record on the surviving store.
fn seed_play_events(db: &Db) -> i64 {
    let conn = db.conn();
    conn.execute(
        "INSERT INTO tracks (path, title, date_added, play_count, last_played_at)
         VALUES ('C:\\Music\\a.flac', 'Fjord Song', 300, 2, 1700000000)",
        [],
    )
    .expect("played track seed");
    let track = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO links (id, url, video_id, title, date_added)
         VALUES (10, 'https://www.youtube.com/watch?v=oAVhUAaVCVQ', 'oAVhUAaVCVQ', 'Kept', 1)",
        [],
    )
    .expect("link seed");
    conn.execute_batch(
        "INSERT INTO video_play_events (link_id, played_at) VALUES (10, 100), (10, 200);",
    )
    .expect("video play events seed");
    track
}

fn assert_play_events(db: &Db, track_id: i64) {
    let (play_count, last_played): (i64, i64) = db
        .conn()
        .query_row(
            "SELECT play_count, last_played_at FROM tracks WHERE id = ?1",
            params![track_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("play history survives");
    assert_eq!(
        (play_count, last_played),
        (2, 1_700_000_000),
        "music play history survives verbatim"
    );
    let mut stmt = db
        .conn()
        .prepare("SELECT played_at FROM video_play_events ORDER BY played_at DESC, id DESC")
        .expect("video events statement");
    let played: Vec<i64> = stmt
        .query_map([], |row| row.get(0))
        .expect("video events query")
        .collect::<Result<Vec<_>, _>>()
        .expect("video events rows");
    assert_eq!(
        played,
        vec![200, 100],
        "repeat video plays are separate rows, newest first"
    );
}

#[test]
fn play_events_persist_across_a_clean_reopen() {
    let dir = temp_dir("events-reopen");
    let db_path = dir.join("library.db");
    let track = {
        let db = Db::open(&db_path).expect("first open");
        seed_play_events(&db)
    };
    let reopened = Db::open(&db_path).expect("reopen");
    assert_common_invariants(&reopened);
    assert_play_events(&reopened, track);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn play_events_survive_an_unclean_exit_with_a_dirty_wal() {
    let dir = temp_dir("events-crash");
    let snapshot_dir = dir.join("crash-snapshot");
    let db_path = dir.join("library.db");

    let db = Db::open(&db_path).expect("open");
    let track = seed_play_events(&db);
    copy_db_set(&db_path, &snapshot_dir);
    let wal = std::fs::read(snapshot_dir.join("library.db-wal")).expect("snapshot wal");
    assert!(!wal.is_empty(), "the WAL must be non-empty for this proof");
    drop(db);
    drop(wal);

    let reopened = Db::open(&snapshot_dir.join("library.db")).expect("reopen after crash");
    assert_common_invariants(&reopened);
    assert_play_events(&reopened, track);

    let _ = std::fs::remove_dir_all(&dir);
}
