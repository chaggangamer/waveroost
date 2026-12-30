//! SQLite access layer: connection setup, forward-only migrations, and the
//! ER-4 safe-mode contract (V1 plan §6/§7, ARCHITECTURE.md §4).
//!
//! Backup policy (security review): a backup set —
//! `db` + `-wal` + `-shm` — is taken ONLY when migrations are actually
//! pending (a plain copy without the WAL sidecar can be stale after an
//! unclean shutdown), and old backups are pruned to a small bounded set so
//! disk exhaustion can never force spurious safe mode.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;

pub type Result<T> = std::result::Result<T, DbError>;

#[derive(Debug)]
pub enum DbError {
    Sql(rusqlite::Error),
    /// A migration failed inside its transaction. State is rolled back —
    /// the caller (app shell) maps this to ER-4 safe mode.
    MigrationFailed {
        version: i64,
    },
    BackupFailed(std::io::Error),
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DbError::Sql(e) => write!(f, "database error: {e}"),
            DbError::MigrationFailed { version } => {
                write!(f, "migration {version} failed; rolled back")
            }
            DbError::BackupFailed(e) => write!(f, "pre-migration backup failed: {e}"),
        }
    }
}

impl std::error::Error for DbError {}

impl From<rusqlite::Error> for DbError {
    fn from(e: rusqlite::Error) -> Self {
        DbError::Sql(e)
    }
}

pub struct Migration {
    pub version: i64,
    pub name: &'static str,
    pub sql: &'static str,
}

/// Ordered, forward-only migrations. NEVER edit an applied migration —
/// append a new one (V1 plan §7). Indexes beyond these keys are added only
/// after measuring real query patterns (charter §25).
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "settings_and_library_locations",
        sql: "
        CREATE TABLE settings (
            key   TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );

        CREATE TABLE library_locations (
            id         INTEGER PRIMARY KEY,
            path       TEXT NOT NULL UNIQUE COLLATE NOCASE,
            date_added INTEGER NOT NULL
        );
    ",
    },
    // 0002 — library core (ARCHITECTURE.md §4; scope: the
    // entities scan/ingest/query need — track_stats/annotations/play_events/
    // playlists/providers land with the phases that use them).
    Migration {
        version: 2,
        name: "library_core",
        sql: "
        CREATE TABLE artists (
            id           INTEGER PRIMARY KEY,
            name         TEXT NOT NULL,
            sort_name    TEXT,
            mb_artist_id TEXT UNIQUE
        );
        -- Upsert lookup (deterministic entity resolution under the
        -- single-writer model; uniqueness comes from the lookup itself).
        CREATE INDEX artists_by_name ON artists(name COLLATE NOCASE);

        CREATE TABLE albums (
            id                INTEGER PRIMARY KEY,
            title             TEXT NOT NULL,
            sort_title        TEXT,
            album_artist_id   INTEGER REFERENCES artists(id) ON DELETE SET NULL,
            album_artist_text TEXT,
            mb_album_id       TEXT UNIQUE,
            year              INTEGER,
            compilation       INTEGER NOT NULL DEFAULT 0,
            path              TEXT,
            artpath           TEXT
        );
        CREATE INDEX albums_by_artist ON albums(album_artist_id);

        -- Album identity (ARCHITECTURE.md §4, review #5). The reviewed
        -- expression is hardened with COALESCE on the nullable parts: a raw
        -- NULL (no year, no album artist) would make the key NULL and SQLite
        -- unique indexes silently skip NULL keys — duplicate albums on
        -- rescan.
        CREATE UNIQUE INDEX albums_identity ON albums (
            COALESCE(mb_album_id,
                     'k:' || COALESCE(album_artist_id, -1) || ':'
                     || lower(title) || ':' || COALESCE(year, -1))
        );

        CREATE TABLE tracks (
            id              INTEGER PRIMARY KEY,
            path            TEXT NOT NULL UNIQUE COLLATE NOCASE,
            album_id        INTEGER REFERENCES albums(id) ON DELETE CASCADE,
            title           TEXT NOT NULL,
            sort_title      TEXT,
            track_no        INTEGER,
            disc_no         INTEGER,
            duration_sec    REAL,
            sample_rate     INTEGER,
            bitrate         INTEGER,
            replaygain      REAL,
            mb_recording_id TEXT,
            genre           TEXT,
            mtime           INTEGER,
            size            INTEGER,
            date_added      INTEGER NOT NULL,
            -- Denormalized searchable text (ARCHITECTURE.md §4 search_idx):
            -- artist/album renames propagate via the reconcile path.
            search_title       TEXT NOT NULL DEFAULT '',
            search_artists     TEXT NOT NULL DEFAULT '',
            search_album       TEXT NOT NULL DEFAULT '',
            search_albumartist TEXT NOT NULL DEFAULT ''
        );
        -- Child index: FK cascade + album listings.
        CREATE INDEX tracks_by_album ON tracks(album_id);
        CREATE INDEX tracks_by_date_added ON tracks(date_added);

        -- Kodi song_artist shape; PK guarantees per-role dedupe (the
        -- reviewed 'dedupe guaranteed by the PK' intent — ord is data, not
        -- part of identity).
        CREATE TABLE track_artists (
            track_id  INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
            artist_id INTEGER NOT NULL REFERENCES artists(id) ON DELETE CASCADE,
            role      TEXT NOT NULL CHECK (role IN ('main', 'featured')),
            ord       INTEGER NOT NULL,
            PRIMARY KEY (track_id, artist_id, role)
        );

        -- FTS5 external-content index over tracks' denormalized search
        -- columns, trigger-synced in the same transaction as library writes
        -- (ARCHITECTURE.md §4, arch review #1).
        CREATE VIRTUAL TABLE search_idx USING fts5 (
            search_title,
            search_artists,
            search_album,
            search_albumartist,
            content='tracks',
            content_rowid='id',
            tokenize='unicode61 remove_diacritics 2'
        );

        CREATE TRIGGER tracks_ai AFTER INSERT ON tracks BEGIN
            INSERT INTO search_idx (rowid, search_title, search_artists, search_album, search_albumartist)
            VALUES (new.id, new.search_title, new.search_artists, new.search_album, new.search_albumartist);
        END;

        CREATE TRIGGER tracks_ad AFTER DELETE ON tracks BEGIN
            INSERT INTO search_idx (search_idx, rowid, search_title, search_artists, search_album, search_albumartist)
            VALUES ('delete', old.id, old.search_title, old.search_artists, old.search_album, old.search_albumartist);
        END;

        CREATE TRIGGER tracks_au AFTER UPDATE ON tracks BEGIN
            INSERT INTO search_idx (search_idx, rowid, search_title, search_artists, search_album, search_albumartist)
            VALUES ('delete', old.id, old.search_title, old.search_artists, old.search_album, old.search_albumartist);
            INSERT INTO search_idx (rowid, search_title, search_artists, search_album, search_albumartist)
            VALUES (new.id, new.search_title, new.search_artists, new.search_album, new.search_albumartist);
        END;

        INSERT INTO search_idx (search_idx) VALUES ('rebuild');
    ",
    },
    // 0003 — FR-L11 missing flag: a track that disappeared from disk is
    // FLAGGED (never destructively removed — a transiently unavailable
    // drive must not cost library data). NULL = present; a timestamp = the
    // first rescan that found it missing (kept on later scans). Playing a
    // flagged track yields ER-3. Cleanup of long-missing rows is a
    // separately-specified owner decision, intentionally not automated.
    Migration {
        version: 3,
        name: "track_missing_flag",
        sql: "
        ALTER TABLE tracks ADD COLUMN missing_since INTEGER;
    ",
    },
    // 0004 — playlists (FR-P1..P3): name unique case-insensitively
    // (consistent with library_locations/tracks path policy); positions are
    // DENSE and ordered (FR-P2 "persist order exactly"); playlist rows are
    // FKs into tracks so deleting a track cleans every playlist that
    // references it; all edits run transactionally in op-library (FR-P3).
    // A playlist may contain the same track more than once (duplicate
    // entries are distinct rows; the queue spec's stable-id model covers
    // playback of duplicates).
    Migration {
        version: 4,
        name: "playlists",
        sql: "
        CREATE TABLE playlists (
            id         INTEGER PRIMARY KEY,
            name       TEXT NOT NULL,
            date_added INTEGER NOT NULL
        );
        CREATE UNIQUE INDEX playlists_by_name ON playlists(name COLLATE NOCASE);

        CREATE TABLE playlist_tracks (
            playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
            track_id    INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
            position    INTEGER NOT NULL,
            PRIMARY KEY (playlist_id, position)
        );
        CREATE INDEX playlist_tracks_by_track ON playlist_tracks(track_id);
    ",
    },
    // 0005 — links collection (FR-K1..K4): saved YouTube references.
    // Storage-only by design (LEGAL_BOUNDARIES §YouTube): the row is the
    // canonical watch URL plus the parsed video id and a user-typed
    // title — no media is ever fetched, stored, or proxied. UNIQUE(url)
    // with the CANONICAL url makes saving the same video from different
    // share shapes idempotent (same dedupe spirit as the tracks path
    // policy). video_id is the official 11-character id alphabet.
    Migration {
        version: 5,
        name: "links",
        sql: "
        CREATE TABLE links (
            id         INTEGER PRIMARY KEY,
            url        TEXT NOT NULL UNIQUE,
            video_id   TEXT NOT NULL,
            title      TEXT NOT NULL,
            date_added INTEGER NOT NULL
        );
        CREATE INDEX links_by_date ON links(date_added DESC);
    ",
    },
    // 0006 — favorites as a real table (audit 2026-11-25 item 7
    // follow-up). The previous shape stored a JSON id list in
    // settings['favorites'] with read-modify-write from the UI, which
    // loses updates under rapid toggling. The table is keyed by track id
    // (a track can be favorited only once) and cascades on track removal
    // (missing-track removal must not leave dangling favorites). The
    // one-time backfill migrates every legacy settings id that still
    // resolves to a real track; the legacy row is then deleted so the old
    // read-modify-write path can never resurrect.
    Migration {
        version: 6,
        name: "favorites",
        sql: "
        CREATE TABLE favorites (
            track_id   INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
            date_added INTEGER NOT NULL
        );

        INSERT OR IGNORE INTO favorites (track_id, date_added)
        SELECT CAST(je.value AS INTEGER), strftime('%s','now')
        FROM settings, json_each(settings.value) AS je
        WHERE settings.key = 'favorites'
          AND json_valid(settings.value)
          AND CAST(je.value AS INTEGER) IN (SELECT id FROM tracks);

        DELETE FROM settings WHERE key = 'favorites';
    ",
    },
    Migration {
        version: 7,
        name: "catalog_source_and_play_history",
        sql: "
        ALTER TABLE tracks ADD COLUMN source TEXT;
        ALTER TABLE tracks ADD COLUMN source_url TEXT;
        ALTER TABLE tracks ADD COLUMN license TEXT;
        ALTER TABLE tracks ADD COLUMN license_url TEXT;
        ALTER TABLE tracks ADD COLUMN attribution TEXT;
        ALTER TABLE tracks ADD COLUMN play_count INTEGER NOT NULL DEFAULT 0 CHECK (play_count >= 0);
        ALTER TABLE tracks ADD COLUMN last_played_at INTEGER;
        CREATE INDEX tracks_by_last_played ON tracks(last_played_at DESC, id)
            WHERE last_played_at IS NOT NULL;
    ",
    },
    // 0008 — video playlists (V3): ordered lists of saved links
    // (LEGAL_BOUNDARIES §8 storage-only posture — entries reference
    // `links` rows and carry no media). Dense integer positions are
    // rewritten transactionally on every add/remove/move, mirroring the
    // music playlists; deleting a playlist or a link cascades to its
    // entries.
    Migration {
        version: 8,
        name: "video_playlists",
        sql: "
        CREATE TABLE video_playlists (
            id         INTEGER PRIMARY KEY,
            name       TEXT NOT NULL,
            date_added INTEGER NOT NULL
        );
        CREATE UNIQUE INDEX video_playlists_by_name ON video_playlists(name COLLATE NOCASE);

        CREATE TABLE video_playlist_entries (
            playlist_id INTEGER NOT NULL REFERENCES video_playlists(id) ON DELETE CASCADE,
            link_id     INTEGER NOT NULL REFERENCES links(id) ON DELETE CASCADE,
            position    INTEGER NOT NULL,
            date_added  INTEGER NOT NULL,
            PRIMARY KEY (playlist_id, position)
        );
        CREATE INDEX video_playlist_entries_by_link ON video_playlist_entries(link_id);
    ",
    },
    // 0009 — the user's own video files (V4): local, picker-added clips,
    // kept OUT of the music library (a separate table — never presented as
    // local music) and served to a <video> element through the restricted
    // opvid:// protocol. Canonical-visible paths only; symlinks refused at
    // add time; duration is best-effort from the container (nullable).
    Migration {
        version: 9,
        name: "video_files",
        sql: "
        CREATE TABLE video_files (
            id          INTEGER PRIMARY KEY,
            path        TEXT NOT NULL UNIQUE COLLATE NOCASE,
            title       TEXT NOT NULL,
            duration_ms INTEGER,
            size_bytes  INTEGER NOT NULL,
            date_added  INTEGER NOT NULL
        );
    ",
    },
    // 0010 — recently played videos (Package C): a play-events table for
    // SAVED-LINK videos, mirroring the music play-history posture of
    // migration 0007. Storage-only: rows reference `links` and cascade on
    // link delete; repeat plays are separate rows so "recently played"
    // orders by the latest event. Nothing here fetches media
    // (LEGAL_BOUNDARIES §8).
    Migration {
        version: 10,
        name: "video_play_events",
        sql: "
        CREATE TABLE video_play_events (
            id        INTEGER PRIMARY KEY,
            link_id   INTEGER NOT NULL REFERENCES links(id) ON DELETE CASCADE,
            played_at INTEGER NOT NULL
        );
        CREATE INDEX video_play_events_recent
            ON video_play_events(played_at DESC, id DESC);
        CREATE INDEX video_play_events_by_link ON video_play_events(link_id);
    ",
    },
    // 0011 — one playlist system (ADR-006): video_playlist_entries gains
    // a kind column (youtube | local) with EXACTLY ONE reference per row
    // (CHECK). The old table had a NOT NULL link_id FK, so every existing
    // row is a saved-link row: the rebuild backfills kind='youtube'.
    // Table-recreate inside this migration's transaction; the caller's
    // pre-migration backup (ER-4 backup set) is the rollback.
    Migration {
        version: 11,
        name: "one_video_playlist",
        sql: "
        CREATE TABLE video_playlist_entries_new (
            playlist_id   INTEGER NOT NULL REFERENCES video_playlists(id) ON DELETE CASCADE,
            link_id       INTEGER REFERENCES links(id) ON DELETE CASCADE,
            video_file_id INTEGER REFERENCES video_files(id) ON DELETE CASCADE,
            kind          TEXT NOT NULL CHECK (kind IN ('youtube','local')),
            position      INTEGER NOT NULL,
            date_added    INTEGER NOT NULL,
            PRIMARY KEY (playlist_id, position),
            CHECK (
                (kind = 'youtube' AND link_id IS NOT NULL AND video_file_id IS NULL)
                OR
                (kind = 'local' AND video_file_id IS NOT NULL AND link_id IS NULL)
            )
        );
        INSERT INTO video_playlist_entries_new
            (playlist_id, link_id, video_file_id, kind, position, date_added)
            SELECT playlist_id, link_id, NULL, 'youtube', position, date_added
            FROM video_playlist_entries;
        DROP TABLE video_playlist_entries;
        ALTER TABLE video_playlist_entries_new RENAME TO video_playlist_entries;
        CREATE INDEX IF NOT EXISTS video_playlist_entries_by_link
            ON video_playlist_entries(link_id);
        CREATE INDEX video_playlist_entries_by_file
            ON video_playlist_entries(video_file_id);
    ",
    },
    // 0012 — removed-track guard: a track the user removed from the
    // library while its file still sits in a registered folder would be
    // re-ingested by the very next scan. The scanner upsert skips every
    // path listed here; "Restore" deletes the row so the next scan
    // re-ingests. Paths are the SAME canonical-visible form tracks.path
    // uses (scanner + shell both store that), with NOCASE collation so
    // Windows casing drift cannot bypass the guard.
    Migration {
        version: 12,
        name: "removed_tracks",
        sql: "
        CREATE TABLE removed_tracks (
            path       TEXT PRIMARY KEY COLLATE NOCASE,
            removed_at INTEGER NOT NULL
        );
    ",
    },
];

/// How many historical backup sets to keep after a new one is taken.
const MAX_BACKUP_SETS: usize = 3;

/// FNV-1a 64-bit, hex-encoded — a drift detector for applied migrations,
/// not a security primitive (deliberately dependency-free).
fn checksum(sql: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in sql.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn unix_now() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    )
    .unwrap_or(0)
}

/// The database handle. Single writer per the architecture; read pooling
/// arrives with a measured need (ARCHITECTURE.md §4).
pub struct Db {
    conn: Connection,
}

impl Db {
    /// Open (creating if absent), apply pragmas, and run pending migrations.
    /// A WAL-consistent backup set is taken automatically iff migrations are
    /// pending (ER-4: never auto-wipe; rollback keeps state intact).
    pub fn open(path: &Path) -> Result<Self> {
        // Capture existence BEFORE Connection::open creates an empty file —
        // a brand-new database needs no backup.
        let existed = path.exists();
        let conn = Connection::open(path)?;
        Self::init(&conn)?;
        if existed && pending_migrations(&conn)? {
            backup_files(path)?;
        }
        migrate(&conn, None)?;
        Ok(Self { conn })
    }

    /// In-memory database running the real migrations — the standard test
    /// helper (RESEARCH.md testing stack), also useful for ephemeral stores.
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init(&conn)?;
        migrate(&conn, None)?;
        Ok(Self { conn })
    }

    fn init(conn: &Connection) -> Result<()> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // Bounded writer contention: the scan/import workers
        // already carry a 5 s busy timeout; the main connection now gets
        // the same bound so a link/playlist write racing a scan's
        // BEGIN IMMEDIATE chunk waits instead of surfacing an immediate
        // "database is locked". Propagated, never silently ignored.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Ok(())
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }
}

/// True when at least one migration version is still to be applied.
pub fn pending_migrations(conn: &Connection) -> Result<bool> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let max = MIGRATIONS.iter().map(|m| m.version).max().unwrap_or(0);
    Ok(current < max)
}

/// Copy the WAL-consistent backup set (`db` + `-wal` + `-shm`, whichever
/// exist) to `<name>.backup-<unix_ts>` siblings, then prune old sets to
/// [`MAX_BACKUP_SETS`].
pub fn backup_files(path: &Path) -> Result<Option<PathBuf>> {
    if !path.exists() {
        return Ok(None);
    }
    let stamp = unix_now();
    let mut copied: Vec<PathBuf> = Vec::new();
    for suffix in ["", "-wal", "-shm"] {
        let source = PathBuf::from(format!("{}{suffix}", path.to_string_lossy()));
        if source.exists() {
            let target =
                PathBuf::from(format!("{}.backup-{stamp}{suffix}", path.to_string_lossy()));
            std::fs::copy(&source, &target).map_err(DbError::BackupFailed)?;
            copied.push(target);
        }
    }
    if copied.is_empty() {
        return Ok(None);
    }
    prune_backups(path);
    Ok(copied.into_iter().next())
}

/// Keep only the newest [`MAX_BACKUP_SETS`] timestamped sets; delete older.
/// Best-effort: prune failures never block the backup or the migration.
fn prune_backups(path: &Path) {
    let Some(parent) = path.parent() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    let file_name = path.file_name().map(|n| n.to_string_lossy().to_string());
    let Some(file_name) = file_name else {
        return;
    };
    let prefix = format!("{file_name}.backup-");
    let mut sets: Vec<(i64, Vec<PathBuf>)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if let Some(rest) = name.strip_prefix(&prefix) {
            let stamp: i64 = rest
                .split(['-', '.'])
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let existing = sets
                .iter_mut()
                .find(|(s, _)| *s == stamp)
                .map(|(_, files)| files);
            match existing {
                Some(files) => files.push(entry.path()),
                None => sets.push((stamp, vec![entry.path()])),
            }
        }
    }
    sets.sort_by_key(|set| std::cmp::Reverse(set.0));
    for (_, files) in sets.iter().skip(MAX_BACKUP_SETS) {
        for file in files {
            let _ = std::fs::remove_file(file);
        }
    }
}

/// Bootstrap bookkeeping table (outside the versioned schema — created
/// before any migration runs, idempotently).
const BOOTSTRAP_SQL: &str = "
    CREATE TABLE IF NOT EXISTS schema_migrations (
        version    INTEGER PRIMARY KEY,
        name       TEXT NOT NULL,
        checksum   TEXT NOT NULL,
        applied_at INTEGER NOT NULL
    );
";

/// Apply all pending migrations, each in its own IMMEDIATE transaction with
/// the user_version bump and checksum record inside the same transaction —
/// a half-applied migration is impossible (V1 plan §7).
/// `force_failure_at` exists ONLY for tests of the rollback path.
pub fn migrate(conn: &Connection, force_failure_at: Option<i64>) -> Result<()> {
    conn.execute_batch(BOOTSTRAP_SQL)?;
    let current: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    for migration in MIGRATIONS.iter().filter(|m| m.version > current) {
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let outcome = (|| -> Result<()> {
            conn.execute_batch(migration.sql)?;
            if force_failure_at == Some(migration.version) {
                return Err(DbError::MigrationFailed {
                    version: migration.version,
                });
            }
            conn.execute(
                "INSERT INTO schema_migrations (version, name, checksum, applied_at)
                 VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![
                    migration.version,
                    migration.name,
                    checksum(migration.sql),
                    unix_now()
                ],
            )?;
            conn.pragma_update(None, "user_version", migration.version)?;
            Ok(())
        })();
        match outcome {
            Ok(()) => conn.execute_batch("COMMIT")?,
            Err(err) => {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(err);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn last_version(conn: &Connection) -> i64 {
        conn.query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("user_version readable")
    }

    #[test]
    fn fresh_install_applies_all_migrations() {
        let db = Db::open_in_memory().expect("in-memory db");
        assert_eq!(
            last_version(db.conn()),
            MIGRATIONS[MIGRATIONS.len() - 1].version
        );
        // Tables from migration 0001 exist and are usable.
        db.conn()
            .execute(
                "INSERT INTO settings (key, value) VALUES ('theme', 'dark')",
                [],
            )
            .expect("settings insert");
        let theme: String = db
            .conn()
            .query_row("SELECT value FROM settings WHERE key = 'theme'", [], |r| {
                r.get(0)
            })
            .expect("settings read");
        assert_eq!(theme, "dark");
    }

    #[test]
    fn reopening_applies_nothing_new() {
        let db = Db::open_in_memory().expect("in-memory db");
        migrate(db.conn(), None).expect("second migrate is a no-op");
        assert_eq!(
            last_version(db.conn()),
            MIGRATIONS[MIGRATIONS.len() - 1].version
        );
        let applied: i64 = db
            .conn()
            .query_row("SELECT COUNT(*) FROM schema_migrations", [], |r| r.get(0))
            .expect("count");
        assert_eq!(
            applied,
            MIGRATIONS.len() as i64,
            "each migration recorded exactly once"
        );
    }

    /// Migration 0006 (audit item 7 follow-up): legacy settings['favorites']
    /// ids are backfilled ONLY when they resolve to real tracks, the legacy
    /// settings row is deleted, and removing a track cascades its favorite.
    #[test]
    fn favorites_migration_backfills_legacy_ids_and_cascades() {
        let conn = Connection::open_in_memory().expect("db");
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        // Replay migrations 1..=5 to build the pre-0006 legacy state.
        for m in MIGRATIONS.iter().filter(|m| m.version <= 5) {
            conn.execute_batch(m.sql).expect("legacy migration");
            conn.pragma_update(None, "user_version", m.version).unwrap();
        }
        // Legacy favorites JSON: ids 1 and 2 resolve; 999 does not.
        conn.execute(
            "INSERT INTO settings (key, value) VALUES ('favorites', '[1,2,999]')",
            [],
        )
        .unwrap();
        for i in 1..=2 {
            conn.execute(
                "INSERT INTO tracks (path, title, date_added) VALUES (?1, ?2, 1)",
                rusqlite::params![format!(r"C:\M\{i}.mp3"), format!("T{i}")],
            )
            .unwrap();
        }
        // Applying the remaining migrations runs the 0006 backfill.
        migrate(&conn, None).expect("migration 0006 applies");
        let mut ids: Vec<i64> = conn
            .prepare("SELECT track_id FROM favorites ORDER BY track_id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            ids,
            vec![1, 2],
            "resolvable legacy ids migrated, 999 dropped"
        );
        let legacy: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM settings WHERE key = 'favorites'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(legacy, 0, "the legacy settings row is deleted");
        // Cascade: removing a track removes its favorite (never dangling).
        conn.execute("DELETE FROM tracks WHERE id = 1", []).unwrap();
        ids = conn
            .prepare("SELECT track_id FROM favorites ORDER BY track_id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(ids, vec![2], "track removal cascades the favorite");
    }

    /// Migration 0006 robustness: malformed or non-integer legacy JSON must
    /// never FAIL the migration — json_valid filters a malformed value and
    /// CAST drops junk elements; the legacy row is deleted either way.
    #[test]
    fn favorites_migration_survives_malformed_and_non_integer_json() {
        // (a) Malformed JSON: json_valid filters the whole value; the
        // migration succeeds and nothing is backfilled.
        let conn = Connection::open_in_memory().expect("db");
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        for m in MIGRATIONS.iter().filter(|m| m.version <= 5) {
            conn.execute_batch(m.sql).expect("legacy migration");
            conn.pragma_update(None, "user_version", m.version).unwrap();
        }
        conn.execute(
            "INSERT INTO settings (key, value) VALUES ('favorites', 'not json at all')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tracks (path, title, date_added) VALUES ('C:\\M\\1.mp3', 'T1', 1)",
            [],
        )
        .unwrap();
        migrate(&conn, None).expect("malformed favorites JSON must not fail 0006");
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM favorites", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0, "malformed JSON backfills nothing");
        let legacy: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM settings WHERE key = 'favorites'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(legacy, 0, "malformed legacy row is still deleted");

        // (b) Valid JSON with junk elements: CAST drops non-castable
        // values; only elements casting to an EXISTING track id land in
        // favorites (SQLite JSON true -> integer 1 is documented CAST
        // semantics; INSERT OR IGNORE dedupes the PK).
        let conn = Connection::open_in_memory().expect("db");
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        for m in MIGRATIONS.iter().filter(|m| m.version <= 5) {
            conn.execute_batch(m.sql).expect("legacy migration");
            conn.pragma_update(None, "user_version", m.version).unwrap();
        }
        for i in 1..=2 {
            conn.execute(
                "INSERT INTO tracks (path, title, date_added) VALUES (?1, ?2, 1)",
                rusqlite::params![format!(r"C:\M\{i}.mp3"), format!("T{i}")],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO settings (key, value)
             VALUES ('favorites', '[1, \"two\", null, true, {\"x\": 1}, [2]]')",
            [],
        )
        .unwrap();
        migrate(&conn, None).expect("junk elements must not fail 0006");
        let mut ids: Vec<i64> = conn
            .prepare("SELECT track_id FROM favorites ORDER BY track_id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        ids.sort();
        assert_eq!(ids, vec![1], "only castable, existing ids backfill");
    }

    /// Migration 0006 failure path: a failed 0006 rolls back completely —
    /// no favorites table, user_version still 5, and the legacy
    /// settings['favorites'] row is PRESERVED for the retry (ER-4 safe
    /// mode never deletes user state).
    #[test]
    fn favorites_migration_failure_preserves_legacy_settings_row() {
        let conn = Connection::open_in_memory().expect("db");
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        for m in MIGRATIONS.iter().filter(|m| m.version <= 5) {
            conn.execute_batch(m.sql).expect("legacy migration");
            conn.pragma_update(None, "user_version", m.version).unwrap();
        }
        conn.execute(
            "INSERT INTO tracks (path, title, date_added) VALUES ('C:\\M\\1.mp3', 'T1', 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO settings (key, value) VALUES ('favorites', '[1]')",
            [],
        )
        .unwrap();
        let err = migrate(&conn, Some(6)).expect_err("injected failure");
        assert!(matches!(err, DbError::MigrationFailed { version: 6 }));
        assert_eq!(last_version(&conn), 5, "user_version rolled back");
        let table: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='favorites'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(table, 0, "failed 0006 left no favorites table");
        let legacy: String = conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'favorites'",
                [],
                |r| r.get(0),
            )
            .expect("legacy row preserved");
        assert_eq!(legacy, "[1]", "settings['favorites'] survived the rollback");
    }

    #[test]
    fn catalog_and_play_history_migration_preserves_version_six_data() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        for migration in MIGRATIONS.iter().filter(|migration| migration.version <= 6) {
            conn.execute_batch(migration.sql).unwrap();
            conn.pragma_update(None, "user_version", migration.version)
                .unwrap();
        }
        conn.execute_batch(
            "INSERT INTO tracks (id, path, title, date_added) VALUES (1, 'track.wav', 'Fixture', 1);
             INSERT INTO favorites (track_id, date_added) VALUES (1, 2);",
        )
        .unwrap();

        let error = migrate(&conn, Some(7)).expect_err("injected migration failure");
        assert!(matches!(error, DbError::MigrationFailed { version: 7 }));
        assert_eq!(last_version(&conn), 6);
        assert!(conn.prepare("SELECT source_url FROM tracks").is_err());

        migrate(&conn, None).unwrap();
        // Every pending migration applied (whatever the latest version is).
        assert_eq!(last_version(&conn), MIGRATIONS.last().unwrap().version);
        let track = conn
            .query_row(
                "SELECT t.title, t.source_url, t.license, t.play_count, t.last_played_at
                 FROM tracks t JOIN favorites f ON f.track_id = t.id WHERE t.id = 1",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, Option<i64>>(4)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(track, ("Fixture".to_string(), None, None, 0, None));
        migrate(&conn, None).unwrap();
    }

    /// V3 (migration 0008): a v7 database with real-style rows migrates to
    /// the video-playlist schema — old data untouched, new tables present,
    /// and the entry cascades hold under foreign keys.
    #[test]
    fn video_playlist_migration_preserves_version_seven_data() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        for migration in MIGRATIONS.iter().filter(|migration| migration.version <= 7) {
            conn.execute_batch(migration.sql).unwrap();
            conn.pragma_update(None, "user_version", migration.version)
                .unwrap();
        }
        conn.execute_batch(
            "INSERT INTO tracks (id, path, title, date_added)
                 VALUES (1, 'track.wav', 'Fixture', 1);
             INSERT INTO links (id, url, video_id, title, date_added)
                 VALUES (10, 'https://www.youtube.com/watch?v=oAVhUAaVCVQ', 'oAVhUAaVCVQ', 'Kept', 2);
             INSERT INTO settings (key, value) VALUES ('volume', '80');",
        )
        .unwrap();

        migrate(&conn, None).unwrap();
        // Every pending migration applied (whatever the latest version is).
        assert_eq!(last_version(&conn), MIGRATIONS.last().unwrap().version);

        // Old data survives verbatim.
        let kept = conn
            .query_row(
                "SELECT (SELECT count(*) FROM tracks),
                        (SELECT count(*) FROM settings WHERE key = 'volume'),
                        (SELECT title FROM links WHERE id = 10)",
                [],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(kept, (1, 1, "Kept".to_string()));

        // New tables are usable and the cascades hold.
        conn.execute_batch(
            "INSERT INTO video_playlists (id, name, date_added) VALUES (5, 'Mix', 3);
             INSERT INTO video_playlist_entries (playlist_id, kind, link_id, position, date_added)
                 VALUES (5, 'youtube', 10, 0, 4);",
        )
        .unwrap();
        let entry_count = conn
            .query_row("SELECT count(*) FROM video_playlist_entries", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap();
        assert_eq!(entry_count, 1);
        conn.execute("DELETE FROM links WHERE id = 10", []).unwrap();
        let entry_count = conn
            .query_row("SELECT count(*) FROM video_playlist_entries", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap();
        assert_eq!(entry_count, 0, "entries cascade with their link");
        conn.execute("DELETE FROM video_playlists WHERE id = 5", [])
            .unwrap();
    }

    #[test]
    fn pending_migrations_reported_correctly() {
        let db = Db::open_in_memory().expect("in-memory db");
        assert!(!pending_migrations(db.conn()).expect("query"));
        let fresh = Connection::open_in_memory().expect("conn");
        assert!(pending_migrations(&fresh).expect("query"));
    }

    #[test]
    fn failed_migration_rolls_back_completely() {
        let conn = Connection::open_in_memory().expect("conn");
        Db::init(&conn).expect("pragmas");
        let err = migrate(&conn, Some(1)).expect_err("injected failure");
        assert!(matches!(err, DbError::MigrationFailed { version: 1 }));
        assert_eq!(last_version(&conn), 0, "user_version rolled back");
        // The settings table must NOT exist — the transaction was atomic.
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='settings'",
                [],
                |r| r.get(0),
            )
            .expect("master query");
        assert_eq!(exists, 0, "rolled-back migration left no tables");
    }

    #[test]
    fn migration_checksum_is_recorded_and_stable() {
        let db = Db::open_in_memory().expect("in-memory db");
        let (name, ck): (String, String) = db
            .conn()
            .query_row(
                "SELECT name, checksum FROM schema_migrations WHERE version = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("recorded");
        assert_eq!(name, "settings_and_library_locations");
        assert_eq!(ck, checksum(MIGRATIONS[0].sql));
    }

    #[test]
    fn library_locations_reject_case_variants() {
        let db = Db::open_in_memory().expect("in-memory db");
        db.conn()
            .execute(
                "INSERT INTO library_locations (path, date_added) VALUES (?1, ?2)",
                rusqlite::params!["C:\\Music", unix_now()],
            )
            .expect("first insert");
        let dup = db.conn().execute(
            "INSERT INTO library_locations (path, date_added) VALUES (?1, ?2)",
            rusqlite::params!["c:\\music", unix_now()],
        );
        assert!(dup.is_err(), "COLLATE NOCASE must dedupe case variants");
    }

    /// Seed one artist/album/track through the real schema; returns ids.
    fn seed_track(conn: &Connection, path: &str, title: &str, artists: &str) -> i64 {
        conn.execute("INSERT INTO artists (name) VALUES ('Aurora Nord')", [])
            .expect("artist");
        let artist: i64 = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO albums (title, album_artist_id, album_artist_text, year)
             VALUES ('Northern Lights', ?1, 'Aurora Nord', 2020)",
            rusqlite::params![artist],
        )
        .expect("album");
        let album: i64 = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO tracks (path, album_id, title, duration_sec, mtime, size,
                                 date_added, search_title, search_artists,
                                 search_album, search_albumartist)
             VALUES (?1, ?2, ?3, 12.5, 100, 200, 300, ?4, ?5,
                     'Northern Lights', 'Aurora Nord')",
            rusqlite::params![path, album, title, title, artists],
        )
        .expect("track");
        conn.last_insert_rowid()
    }

    #[test]
    fn migration_0002_fts_triggers_stay_synchronized() {
        let db = Db::open_in_memory().expect("db");
        let c = db.conn();
        let track = seed_track(c, r"C:\Music\a.flac", "Fjord Song", "Aurora Nord");

        let count = |q: &str| -> i64 {
            c.query_row(
                "SELECT COUNT(*) FROM search_idx WHERE search_idx MATCH ?1",
                rusqlite::params![q],
                |r| r.get(0),
            )
            .expect("fts count")
        };
        assert_eq!(count("fjord"), 1, "INSERT trigger indexed the track");
        // unicode61 + remove_diacritics 2: diacritics-insensitive matching.
        assert_eq!(count("northern"), 1, "album text searchable");

        // UPDATE keeps the index in step.
        c.execute(
            "UPDATE tracks SET search_title = 'Café Del Mar' WHERE id = ?1",
            rusqlite::params![track],
        )
        .expect("update");
        assert_eq!(count("cafe"), 1, "diacritics folded on update");
        assert_eq!(count("fjord"), 0, "stale entry removed on update");

        // DELETE removes the index entry (FK cascade removes the track).
        c.execute(
            "DELETE FROM albums WHERE id = (SELECT album_id FROM tracks WHERE id = ?1)",
            rusqlite::params![track],
        )
        .expect("album delete");
        let remaining: i64 = c
            .query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))
            .expect("tracks count");
        assert_eq!(remaining, 0, "ON DELETE CASCADE removed the track");
        assert_eq!(count("cafe"), 0, "DELETE trigger cleaned the index");
    }

    #[test]
    fn migration_0002_album_identity_is_exactly_the_identity_expression() {
        let db = Db::open_in_memory().expect("db");
        let c = db.conn();
        c.execute("INSERT INTO artists (name) VALUES ('Aurora Nord')", [])
            .expect("artist");
        let artist: i64 = c.last_insert_rowid();
        c.execute(
            "INSERT INTO albums (title, album_artist_id, album_artist_text, year)
             VALUES ('Northern Lights', ?1, 'Aurora Nord', 2020)",
            rusqlite::params![artist],
        )
        .expect("album");
        // Same identity (case-insensitive title, same artist/year) → rejected.
        let dup = c.execute(
            "INSERT INTO albums (title, album_artist_id, album_artist_text, year)
             VALUES ('northern lights', ?1, 'Aurora Nord', 2020)",
            rusqlite::params![artist],
        );
        assert!(dup.is_err(), "identity expression must dedupe the album");
        // Different year → a different album.
        c.execute(
            "INSERT INTO albums (title, album_artist_id, album_artist_text, year)
             VALUES ('Northern Lights', ?1, 'Aurora Nord', 2021)",
            rusqlite::params![artist],
        )
        .expect("distinct year album");
        // NULL year AND NULL artist must still dedupe (COALESCE hardening).
        c.execute("INSERT INTO albums (title) VALUES ('Unknown Album')", [])
            .expect("anonymous album");
        let dup2 = c.execute("INSERT INTO albums (title) VALUES ('unknown album')", []);
        assert!(
            dup2.is_err(),
            "NULL parts must not bypass album identity (unique index skips NULL keys)"
        );
    }

    #[test]
    fn migration_0002_track_artists_dedupe_per_role() {
        let db = Db::open_in_memory().expect("db");
        let c = db.conn();
        let track = seed_track(c, r"C:\Music\a.flac", "Fjord Song", "Aurora Nord");
        let artist: i64 = c
            .query_row("SELECT id FROM artists LIMIT 1", [], |r| r.get(0))
            .expect("artist id");
        c.execute(
            "INSERT INTO track_artists (track_id, artist_id, role, ord) VALUES (?1, ?2, 'main', 0)",
            rusqlite::params![track, artist],
        )
        .expect("first credit");
        let dup = c.execute(
            "INSERT INTO track_artists (track_id, artist_id, role, ord) VALUES (?1, ?2, 'main', 1)",
            rusqlite::params![track, artist],
        );
        assert!(dup.is_err(), "PK (track, artist, role) dedupes credits");
        // Featured role for the same artist is a distinct credit.
        c.execute(
            "INSERT INTO track_artists (track_id, artist_id, role, ord) VALUES (?1, ?2, 'featured', 1)",
            rusqlite::params![track, artist],
        )
        .expect("featured credit");
        let bad_role = c.execute(
            "INSERT INTO track_artists (track_id, artist_id, role, ord) VALUES (?1, ?2, 'composer', 2)",
            rusqlite::params![track, artist],
        );
        assert!(bad_role.is_err(), "CHECK restricts roles to the v1 set");
    }

    #[test]
    fn migration_0002_track_paths_dedupe_case_variants() {
        let db = Db::open_in_memory().expect("db");
        let c = db.conn();
        seed_track(c, r"C:\Music\a.flac", "Fjord Song", "Aurora Nord");
        let album: i64 = c
            .query_row("SELECT id FROM albums LIMIT 1", [], |r| r.get(0))
            .expect("album id");
        let dup = c.execute(
            "INSERT INTO tracks (path, album_id, title, date_added, search_title,
                                 search_artists, search_album, search_albumartist)
             VALUES (?1, ?2, 'Copy', 1, 'Copy', 'Aurora Nord',
                     'Northern Lights', 'Aurora Nord')",
            rusqlite::params![r"c:\music\A.FLAC", album],
        );
        assert!(dup.is_err(), "track path UNIQUE COLLATE NOCASE dedupes");
    }

    #[test]
    fn open_backs_up_pending_database_including_wal() {
        let dir = std::env::temp_dir().join(format!("op-db-backup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let db_path = dir.join("library.db");
        {
            // A pre-migration database: file exists, user_version stays 0.
            let raw = Connection::open(&db_path).expect("raw db");
            raw.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE old(x);")
                .expect("seed");
        }
        assert!(db_path.exists());
        let db = Db::open(&db_path).expect("open migrates");
        assert_eq!(
            last_version(db.conn()),
            MIGRATIONS[MIGRATIONS.len() - 1].version
        );
        let backups = std::fs::read_dir(&dir)
            .expect("read dir")
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .contains("library.db.backup-")
            })
            .count();
        assert!(backups >= 1, "a backup set was taken before migrating");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_without_pending_migrations_takes_no_backup() {
        let dir = std::env::temp_dir().join(format!("op-db-noback-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let db_path = dir.join("library.db");
        {
            let _db = Db::open(&db_path).expect("first open (creates + migrates)");
        }
        let _db = Db::open(&db_path).expect("second open (nothing pending)");
        let backups = std::fs::read_dir(&dir)
            .expect("read dir")
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .contains("library.db.backup-")
            })
            .count();
        assert_eq!(backups, 0, "no backup when migrations are not pending");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backup_pruning_keeps_a_bounded_set() {
        let dir = std::env::temp_dir().join(format!("op-db-prune-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let db_path = dir.join("library.db");
        // Forge five old backup sets + a live db file, then take one more.
        for stamp in [1, 2, 3, 4, 5] {
            std::fs::write(dir.join(format!("library.db.backup-{stamp}")), b"old").expect("forge");
        }
        std::fs::write(&db_path, b"live").expect("db file");
        backup_files(&db_path).expect("backup");
        let mut backups: Vec<String> = std::fs::read_dir(&dir)
            .expect("read dir")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains("library.db.backup-"))
            .collect();
        backups.sort();
        assert!(
            backups.len() <= MAX_BACKUP_SETS + 1,
            "pruning bounds the set count: {backups:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Migration 0012 (removed-track guard): the table exists, is empty on
    /// fresh databases, and upserts one row — the shape the scanner skip
    /// and the restore path both rely on. COLLATE NOCASE is asserted by
    /// inserting a casing variant of the same path as an UPDATE-free
    /// conflict (the PK must match case-insensitively).
    #[test]
    fn migration_0012_creates_removed_tracks_with_case_insensitive_pk() {
        let conn = Connection::open_in_memory().expect("db");
        migrate(&conn, None).expect("migrations");
        let version: i64 = conn
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                r.get(0)
            })
            .expect("version");
        assert_eq!(version, 12, "migration 0012 is applied last");
        conn.execute(
            "INSERT INTO removed_tracks (path, removed_at)
             VALUES ('C:/Music/A.mp3', 1700000000)",
            [],
        )
        .expect("insert");
        // Same path, different casing: the NOCASE PK upserts, never duplicates.
        conn.execute(
            "INSERT INTO removed_tracks (path, removed_at)
             VALUES ('c:/music/a.mp3', 1700000001)
             ON CONFLICT(path) DO UPDATE SET removed_at = excluded.removed_at",
            [],
        )
        .expect("case-insensitive conflict");
        let (count, removed_at): (i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), MAX(removed_at) FROM removed_tracks",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("count");
        assert_eq!(count, 1, "NOCASE PK collapses casing variants");
        assert_eq!(removed_at, 1700000001, "upsert updated the timestamp");
    }
}
