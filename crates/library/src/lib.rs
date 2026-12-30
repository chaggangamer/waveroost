//! Library domain (ARCHITECTURE.md §1 LIBRARY layer): filesystem scan →
//! metadata parse → normalization → transactional ingestion → windowed
//! queries (V1 plan §9). Metadata parsing is isolated behind [`TagSource`]
//! so the parser can be upgraded without touching persistence.
//!
//! Dependencies are already-approved only (symphonia/rusqlite/serde); the
//! reviewed lofty/image/walkdir/rayon upgrades await the owner boundary.

mod artwork;
mod id3v2_guard;
mod ingest;
mod links;
mod m3u;
mod path;
mod playlists;
mod query;
mod reconcile;
mod scan;
mod tags;
mod video_files;
mod video_playlists;

pub use artwork::{
    gc_orphans, process_and_cache, ArtOutcome, CachedArt, MAX_ART_BYTES, MAX_DIMENSION,
    THUMB_MAX_DIMENSION,
};
pub use id3v2_guard::{leading_id3v2_skip_from, MAX_ID3V2_TAG_BYTES};
// Removal + restore (removed-track guard, migration 0012). Aliased to
// avoid the pre-existing playlists::remove_track name collision.
pub use ingest::remove_track as remove_library_track;
pub use ingest::{
    list_removed_tracks, normalize, remove_location, restore_removed_tracks, upsert_tracks,
    IngestError, NormalizedTrack, RemovalError, RemovedTrack,
};
pub use links::{
    add_link, canonicalize_youtube_url, delete_link, is_video_id, link_video_id, list_links,
    set_link_title, LinkRow,
};
pub use m3u::{parse_m3u, render_m3u, M3uEntry, M3uExport, MAX_M3U_BYTES, MAX_M3U_TRACKS};
pub use path::{canonicalize_visible, is_link_path, is_valid_art_path, paths_overlap};
pub use playlists::{
    add_tracks, create_playlist, create_playlist_with_tracks, delete_playlist, duplicate_playlist,
    list_playlists, move_track, playlist_file_paths, playlist_track_entries, playlist_tracks,
    remove_track, rename_playlist, Playlist, PlaylistError, PlaylistTrackEntry, PlaylistTrackRow,
    UnixSeconds,
};
pub use query::{
    browse_groups, browse_tracks, count_tracks, page_tracks, record_track_start, search_tracks,
    track_details, BrowseOptions, GroupKind, GroupPage, LibraryOrder, LibraryPage, TrackDetails,
    TrackRow,
};
pub use reconcile::{reconcile_root, ReconcileCounts};
pub use scan::{
    scan_file_list, scan_folder, ScanError, ScanOptions, ScanOutcome, ScanProgress, ScanReport,
    SUPPORTED_EXTENSIONS,
};
pub use tags::{Artwork, AudioFacts, SymphoniaTags, TagData, TagSource};
pub use video_files::{
    add_video_file, list_video_files, missing_flags, mp4_duration_ms, video_file_path,
    VideoFileError, VideoFileRow, MAX_VIDEO_BYTES,
};
pub use video_playlists::{
    video_playlist_add_link, video_playlist_add_local, video_playlist_add_many_locals,
    video_playlist_create, video_playlist_delete, video_playlist_entries, video_playlist_list,
    video_playlist_move_entry, video_playlist_remove_entry, video_playlist_rename, VideoEntryKind,
    VideoPlaylist, VideoPlaylistEntry, VideoPlaylistError,
    MAX_ENTRIES as MAX_VIDEO_PLAYLIST_ENTRIES, MAX_NAME_LEN as MAX_VIDEO_PLAYLIST_NAME_LEN,
};

/// Library-layer error taxonomy (ARCHITECTURE.md §6): each variant answers
/// charter §33's what/user-action/recoverable at the bridge boundary.
#[derive(Debug)]
pub enum LibraryError {
    Io(std::io::Error),
    Sql(rusqlite::Error),
    /// A controlled per-file parse failure (corrupt/unsupported) — recorded
    /// in the scan report, never fatal to the scan.
    Parse(String),
}

impl std::fmt::Display for LibraryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LibraryError::Io(e) => write!(f, "filesystem error: {e}"),
            LibraryError::Sql(e) => write!(f, "database error: {e}"),
            LibraryError::Parse(msg) => write!(f, "file parse failed: {msg}"),
        }
    }
}

impl std::error::Error for LibraryError {}

impl From<std::io::Error> for LibraryError {
    fn from(e: std::io::Error) -> Self {
        LibraryError::Io(e)
    }
}

impl From<rusqlite::Error> for LibraryError {
    fn from(e: rusqlite::Error) -> Self {
        LibraryError::Sql(e)
    }
}

pub type Result<T> = std::result::Result<T, LibraryError>;
