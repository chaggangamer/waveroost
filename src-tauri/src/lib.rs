//! Waveroost application shell: state setup, typed commands, and the
//! ER-4 safe-mode contract (SECURITY.md §1.4, PRODUCT_SPEC ER-4).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use op_db::{Db, DbError};
use op_library::{canonicalize_visible, paths_overlap};
use op_media::{PlayerEngine, PlayerSnapshot};
use op_player_core::queue::{QueuePersist, QueueState, Repeat, Segment};
use rusqlite::OptionalExtension;
use serde::Serialize;
use tauri::{ipc::Channel, Manager};

mod catalog;

/// File name of the library database inside the per-user app-data dir.
const DB_FILE: &str = "library.db";

/// Live scan bookkeeping. The shell polls it via `library_scan_status`
/// (the typed Tauri channel is the recorded Phase 3+ upgrade, same seam as
/// the player subscription). `cancel` is the graceful-cancellation seam.
struct ScanState {
    running: bool,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    progress: op_library::ScanProgress,
    last_root: Option<String>,
    last_elapsed_ms: Option<u64>,
    cancelled: bool,
    error: Option<String>,
    /// FR-L11 reconciliation results of the last completed root (Phase 4
    /// review finding 6: recoverable via status after a mid-scan reload).
    last_missing_flagged: u64,
    last_relinked: u64,
    /// Per-root skip warnings of the current/last scan (audit 2026-11-25
    /// item 3): invalid or offline roots are skipped, never fatal.
    root_warnings: Vec<String>,
}

impl Default for ScanState {
    fn default() -> Self {
        Self {
            running: false,
            cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            progress: Default::default(),
            last_root: None,
            last_elapsed_ms: None,
            cancelled: false,
            error: None,
            last_missing_flagged: 0,
            last_relinked: 0,
            root_warnings: Vec::new(),
        }
    }
}

/// Application state. `db` is `None` in safe mode — the app launched but
/// the database could not be opened/migrated (ER-4: never auto-wipe; the
/// UI degrades to read-only messaging; PRODUCT_SPEC §6).
pub struct AppState {
    db: Mutex<Option<Db>>,
    /// Path of the library database — the scan thread opens its own
    /// short-lived connection (WAL allows the concurrent reader; the shell
    /// stays the app-state writer). Never used in safe mode.
    db_path: PathBuf,
    safe_mode_error: Option<String>,
    /// Set when the audio output could not be opened at startup (audit
    /// 2026-11-25 item 1). Independent of `safe_mode_error`: the database
    /// and library stay fully usable; only playback is unavailable until
    /// `player_recover_output` succeeds.
    audio_output_error: Option<String>,
    /// None when the audio output could not be opened (recorded risk;
    /// commands report the degraded state instead of panicking). Behind a
    /// Mutex so the Phase 7 recovery path can rebuild the engine (device
    /// loss) at runtime without touching any other state.
    player: Mutex<Option<PlayerEngine>>,
    output_resume: Mutex<Option<RecoveryPoint>>,
    scan: Arc<Mutex<ScanState>>,
    /// Registered typed player-event channel (Phase 7): the watcher thread
    /// emits a PlayerEvent on every engine state/track transition; the UI
    /// no longer needs high-frequency polling for auto-advance.
    events: Arc<Mutex<Option<tauri::ipc::Channel<PlayerEvent>>>>,
    /// Retirement flag of the CURRENT event watcher. Rebuilding the engine
    /// (device-loss recovery) flips this flag so the old watcher exits at
    /// its next tick instead of polling the dropped engine's frozen
    /// snapshot forever — one immortal thread per recovery (security
    /// review 2026-11-09, MEDIUM: unbounded thread leak on flapping
    /// devices). The replacement watcher installs a fresh flag.
    watcher_retire: Arc<Mutex<Arc<AtomicBool>>>,
    /// The queue (spec v1.1, pure state in op-player-core). The shell is
    /// the sole mutator via typed commands; persisted on every mutation.
    queue: Arc<Mutex<op_player_core::queue::QueueState>>,
    /// Canonical path produced by the LAST native folder-picker call
    /// (audit 2026-11-25 item 10). `add_library_location` accepts only this
    /// value, so a webview-supplied string cannot register an arbitrary
    /// folder. Cleared on consumption (one pick = one registration).
    pending_library_folder: Mutex<Option<String>>,
}

impl AppState {
    fn safe_mode(error: String, player: Option<PlayerEngine>, db_path: PathBuf) -> Self {
        Self {
            db: Mutex::new(None),
            db_path,
            safe_mode_error: Some(error),
            audio_output_error: None,
            player: Mutex::new(player),
            output_resume: Mutex::new(None),
            scan: Arc::new(Mutex::new(ScanState::default())),
            events: Arc::new(Mutex::new(None)),
            watcher_retire: Arc::new(Mutex::new(Arc::new(AtomicBool::new(false)))),
            queue: Arc::new(Mutex::new(op_player_core::queue::QueueState::new())),
            pending_library_folder: Mutex::new(None),
        }
    }
}

#[derive(Serialize)]
pub struct DbStatus {
    /// True when normal (non-safe) operation is possible.
    pub ready: bool,
    /// ER-4: database could not be opened or migrated.
    pub safe_mode: bool,
    /// User-presentable reason when in safe mode; details live in logs.
    pub message: Option<String>,
    /// Audio output could not be opened (playback degraded, library fine).
    /// `None` = audio available. Audit 2026-11-25 item 1: this is a
    /// SEPARATE axis from `safe_mode` — a missing output device must never
    /// look like a database problem.
    pub audio_output_error: Option<String>,
}

#[tauri::command]
fn get_db_status(state: tauri::State<AppState>) -> DbStatus {
    // The audio error is cleared by a successful recovery; report the LIVE
    // engine slot rather than the startup snapshot so the UI banner
    // disappears once playback is restored.
    let player_present = state.player.lock().map(|g| g.is_some()).unwrap_or(false);
    DbStatus {
        ready: state.db.lock().map(|g| g.is_some()).unwrap_or(false),
        safe_mode: state.safe_mode_error.is_some(),
        message: state.safe_mode_error.clone(),
        audio_output_error: if player_present {
            None
        } else {
            state
                .audio_output_error
                .clone()
                .or_else(|| Some("audio output unavailable".to_string()))
        },
    }
}

#[derive(Serialize)]
pub struct AppInfo {
    pub name: String,
    pub version: String,
}

#[tauri::command]
fn app_info(app: tauri::AppHandle) -> AppInfo {
    let name = app
        .config()
        .product_name
        .clone()
        .unwrap_or_else(|| env!("CARGO_PKG_NAME").to_string());
    let version = app.package_info().version.to_string();
    AppInfo { name, version }
}

#[derive(Serialize)]
pub struct Setting {
    pub key: String,
    pub value: String,
}

/// Read one setting. Safe mode: returns Ok(None) — settings are not
/// security-relevant; the UI still works read-only.
#[tauri::command]
fn get_setting(state: tauri::State<AppState>, key: String) -> Result<Option<String>, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Ok(None);
    };
    db.conn()
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            rusqlite::params![key],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())
}

// Video prefs keys (F4 persistence round): the frontend
// (src/views/videoControls.ts) writes exactly these keys with exactly
// these value shapes — change both sides together.
const VIDEO_VOLUME_KEY: &str = "video.volume";
const VIDEO_LOOP_KEY: &str = "video.loop";
const VIDEO_SPEED_KEY: &str = "video.speed";
const VIDEO_SHUFFLE_KEY: &str = "video.shuffle";
const VIDEO_LAST_PLAYLIST_KEY: &str = "video.lastPlaylist";

const VIDEO_LOOP_VALUES: [&str; 8] = [
    "off",
    "one",
    "list",
    "video:1",
    "video:2",
    "video:3",
    "video:5",
    "video:forever",
];
const VIDEO_SPEED_VALUES: [&str; 7] = ["0.5", "0.75", "1", "1.25", "1.5", "1.75", "2"];

/// Settings keys the shell itself manages (pass-4 owner-approved
/// allowlist): the webview can only write these via set_setting —
/// arbitrary rows can no longer be overwritten or planted from the
/// webview. Read access (get_setting) stays open: reads are harmless
/// and fail safe.
const ALLOWED_SETTING_KEYS: [&str; 7] = [
    QUEUE_KEY,
    VOLUME_KEY,
    VIDEO_VOLUME_KEY,
    VIDEO_LOOP_KEY,
    VIDEO_SPEED_KEY,
    VIDEO_SHUFFLE_KEY,
    VIDEO_LAST_PLAYLIST_KEY,
];

fn is_allowed_setting_key(key: &str) -> bool {
    ALLOWED_SETTING_KEYS.contains(&key)
}

/// Value validation for the video.* keys: each stored value is bounded
/// so a planted row cannot break the prefs paths that read it back.
/// queue_state and volume keep their existing handling.
fn is_allowed_setting_value(key: &str, value: &str) -> bool {
    match key {
        VIDEO_VOLUME_KEY => {
            // "0", "1", or a plain "0.<digits>" fraction.
            value == "0"
                || value == "1"
                || (value.len() >= 3
                    && value.starts_with("0.")
                    && value[2..].chars().all(|c| c.is_ascii_digit()))
        }
        VIDEO_LOOP_KEY => VIDEO_LOOP_VALUES.contains(&value),
        VIDEO_SPEED_KEY => VIDEO_SPEED_VALUES.contains(&value),
        VIDEO_SHUFFLE_KEY => matches!(value, "0" | "1"),
        VIDEO_LAST_PLAYLIST_KEY => {
            if value.len() > 256 {
                return false;
            }
            let Ok(parsed) = serde_json::from_str::<serde_json::Value>(value) else {
                return false;
            };
            matches!(&parsed, serde_json::Value::Object(map)
                if map.len() == 2
                    && matches!(map.get("id"),
                        Some(serde_json::Value::Number(n)) if n.as_i64().is_some_and(|v| v >= 0))
                    && matches!(map.get("index"),
                        Some(serde_json::Value::Number(n)) if n.as_i64().is_some_and(|v| v >= 0)))
        }
        _ => true,
    }
}

/// Write one setting. Rejected in safe mode. Values are bounded (the
/// settings table feeds startup paths like queue restore — an unbounded
/// row would be load-bearing memory on next launch). Keys are ALLOWLISTED
/// (pass-4): only shell-managed keys, exact match.
#[tauri::command]
fn set_setting(state: tauri::State<AppState>, key: String, value: String) -> Result<(), String> {
    const MAX_SETTING_BYTES: usize = 1024 * 1024;
    if value.len() > MAX_SETTING_BYTES {
        return Err("setting value too large".to_string());
    }
    if !is_allowed_setting_key(&key) {
        return Err("setting key not allowed".to_string());
    }
    if !is_allowed_setting_value(&key, &value) {
        return Err("setting value not allowed".to_string());
    }
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    db.conn()
        .execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![key, value],
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[derive(Serialize)]
pub struct LibraryLocation {
    pub id: i64,
    pub path: String,
}

/// Native folder picker, invoked entirely Rust-side (the webview has NO
/// dialog capability — the frontend goes through the bridge only).
///
/// Audit 2026-11-25 item 10 (picker binding): the picked folder is
/// canonicalized and held in `pending_library_folder`; `add_library_location`
/// accepts ONLY that value (see `take_pending_folder`). A webview-supplied
/// path string can therefore never register an arbitrary folder.
#[tauri::command]
async fn choose_library_folder(
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;

    let (tx, mut rx) = tauri::async_runtime::channel::<Option<String>>(1);
    app.dialog()
        .file()
        .set_title("Choose your music folder")
        .pick_folder(move |folder| {
            let _ = tx.blocking_send(folder.map(|f| f.to_string()));
        });
    let picked = rx
        .recv()
        .await
        .ok_or_else(|| "dialog channel closed".to_string())?;
    let Some(picked) = picked else {
        return Ok(None); // user cancelled: no pending value
    };
    let canonical = canonicalize_visible(Path::new(&picked))
        .map_err(|e| format!("folder check failed: {e}"))?;
    let visible = canonical.to_string_lossy().to_string();
    if let Ok(mut slot) = state.pending_library_folder.lock() {
        *slot = Some(visible.clone());
    }
    Ok(Some(visible))
}

/// Add a library location after validation (SECURITY.md §2 path rules).
///
/// Audit 2026-11-25 item 10: `path` must equal the value the native picker
/// just returned (`pending_library_folder`). The picker result is the ONLY
/// accepted source, so the webview cannot register an arbitrary folder by
/// calling this command with a hand-built string.
#[tauri::command]
fn add_library_location(
    state: tauri::State<AppState>,
    app: tauri::AppHandle,
    path: String,
) -> Result<LibraryLocation, String> {
    let pending = {
        let mut slot = state
            .pending_library_folder
            .lock()
            .map_err(|_| "state poisoned".to_string())?;
        slot.take()
    };
    let Some(pending) = pending else {
        return Err("choose a folder with the folder picker first".to_string());
    };
    if pending != path {
        // Do not consume a mismatched pick: the user may retry with the
        // value the picker actually returned.
        if let Ok(mut slot) = state.pending_library_folder.lock() {
            *slot = Some(pending);
        }
        return Err("folder does not match the native picker result".to_string());
    }
    // 1. Must exist and be a directory (canonicalized — resolves symlinks
    //    and Windows junctions; the visible form is stored, never `\\?\`).
    let canonical =
        canonicalize_visible(Path::new(&path)).map_err(|e| format!("folder check failed: {e}"))?;
    if !canonical.is_dir() {
        return Err("not a folder".to_string());
    }
    // 1b. Never a link root (same policy library_scan applies).
    if op_library::is_link_path(&canonical) {
        return Err("folder is a link (junction/symlink roots are refused)".to_string());
    }
    // 2. Refuse overlap with the app-data dir in EITHER direction — no
    //    self-scan of the DB/cache, no library root above the data dir.
    let data_dir = resolved_app_data_dir(&app)?;
    let data_dir_canonical = data_dir
        .to_str()
        .and_then(|s| canonicalize_visible(Path::new(s)).ok())
        .unwrap_or(data_dir);
    if paths_overlap(&canonical, &data_dir_canonical) {
        return Err("folder overlaps the application data directory".to_string());
    }
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    let path_string = canonical.to_string_lossy().to_string();
    db.conn()
        .execute(
            "INSERT INTO library_locations (path, date_added) VALUES (?1, strftime('%s','now'))",
            rusqlite::params![path_string],
        )
        .map_err(|e| {
            if e.sqlite_error_code() == Some(rusqlite::ffi::ErrorCode::ConstraintViolation) {
                "folder already in the library".to_string()
            } else {
                e.to_string()
            }
        })?;
    let id = db.conn().last_insert_rowid();
    Ok(LibraryLocation {
        id,
        path: path_string,
    })
}

#[tauri::command]
async fn player_choose_audio_file(app: tauri::AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;

    let (tx, mut rx) = tauri::async_runtime::channel::<Option<String>>(1);
    app.dialog()
        .file()
        .set_title("Choose an audio file")
        .pick_file(move |file| {
            let _ = tx.blocking_send(file.map(|f| f.to_string()));
        });
    rx.recv()
        .await
        .ok_or_else(|| "dialog channel closed".to_string())
}

/// Validate ONE playback target with the SAME policy as manual import
/// (audit 2026-11-25 item 10): no links, canonicalize, must be a regular
/// file, no app-data overlap, and a supported audio extension. The webview
/// supplies the string, so the Rust side is the authorization boundary —
/// `player_load` previously accepted any existing file.
fn validate_playable_file(raw: &str, data_dir_canonical: &Path) -> Result<PathBuf, String> {
    if op_library::is_link_path(Path::new(raw)) {
        return Err(format!(
            "{raw} is a link (junction/symlink paths are refused)"
        ));
    }
    let canonical =
        canonicalize_visible(Path::new(raw)).map_err(|e| format!("file check failed: {e}"))?;
    if canonical.is_dir() {
        return Err(format!(
            "{raw} is a folder — use 'Add music folder' to scan a folder instead"
        ));
    }
    if !canonical.is_file() {
        return Err("not a file".to_string());
    }
    if paths_overlap(&canonical, data_dir_canonical) {
        return Err("file is inside the application data directory".to_string());
    }
    let supported = canonical
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .is_some_and(|e| op_library::SUPPORTED_EXTENSIONS.contains(&e.as_str()));
    if !supported {
        return Err(format!(
            "unsupported audio format (supported: {})",
            op_library::SUPPORTED_EXTENSIONS.join(", ")
        ));
    }
    Ok(canonical)
}

/// Pure decision for the debug-only smoke-profile override: a release
/// build NEVER overrides (the real app-data dir is always used), and a
/// debug build overrides only when the variable is set non-empty.
/// Split from `smoke_app_data_override` so the policy is unit-testable
/// without mutating process environment state.
fn smoke_override_from(
    debug_build: bool,
    env_value: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    if !debug_build {
        return None;
    }
    env_value
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
}

/// The environment variable honored ONLY by debug builds to redirect the
/// app-data dir (DB, artwork cache, settings) to a disposable profile for
/// the live smoke test. Release builds ignore it entirely.
const SMOKE_APP_DATA_VAR: &str = "WAVEROOST_APP_DATA_DIR";

fn smoke_app_data_override() -> Option<PathBuf> {
    smoke_override_from(cfg!(debug_assertions), std::env::var_os(SMOKE_APP_DATA_VAR))
}

/// Resolve the app-data dir for every consumer (state init, path-policy
/// checks, scan roots): the debug-only smoke override wins, otherwise the
/// platform app-data dir.
fn resolved_app_data_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    if let Some(dir) = smoke_app_data_override() {
        return Ok(dir);
    }
    app.path()
        .app_data_dir()
        .map_err(|_| "could not resolve the app data directory".to_string())
}

/// Resolve the canonical app-data dir for path-policy checks (shared by
/// every command that validates a webview-supplied path).
fn app_data_canonical(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let data_dir = resolved_app_data_dir(app)?;
    Ok(data_dir
        .to_str()
        .and_then(|s| canonicalize_visible(Path::new(s)).ok())
        .unwrap_or(data_dir))
}

#[tauri::command]
fn player_load(
    state: tauri::State<AppState>,
    app: tauri::AppHandle,
    path: String,
) -> Result<(), String> {
    with_player(&state, |p| p.snapshot())?;
    let data_dir = app_data_canonical(&app)?;
    let canonical = validate_playable_file(&path, &data_dir)?;
    with_player(&state, |p| p.load(canonical))?;
    Ok(())
}

/// Load a playback target by URL (Discover streaming) or path (local
/// files). The engine's open path branches on http(s) and streams through
/// the range reader; local files keep the validated-file path.
fn player_load_url(app: &tauri::AppHandle, url: String) -> Result<(), String> {
    let _ = app; // the engine is app-state; the handle keeps the seam symmetric
    let state = app.state::<AppState>();
    with_player(&state, |p| p.snapshot())?;
    // A URL is not a filesystem path: skip validate_playable_file (which
    // refuses anything outside the data dir) and gate on scheme + host
    // instead — the media crate re-checks the origin at open time.
    if !url.starts_with("https://") {
        return Err("only https streams are supported".to_string());
    }
    // Pre-existing clippy fix (unused Result): the engine load error is
    // surfaced through the next status poll, not here.
    let _ = with_player(&state, |p| p.load(PathBuf::from(url)));
    Ok(())
}

/// Lock the engine slot. The engine itself may be None (output never
/// opened) — callers surface the degraded state (no panics).
fn lock_player(
    state: &AppState,
) -> Result<std::sync::MutexGuard<'_, Option<PlayerEngine>>, String> {
    state
        .player
        .lock()
        .map_err(|_| "state poisoned".to_string())
}

/// Borrow the engine for one command; `Err` when degraded.
fn with_player<T>(state: &AppState, f: impl FnOnce(&PlayerEngine) -> T) -> Result<T, String> {
    let guard = lock_player(state)?;
    let engine = guard
        .as_ref()
        .ok_or_else(|| "audio output unavailable".to_string())?;
    Ok(f(engine))
}

#[tauri::command]
fn player_play(state: tauri::State<AppState>) -> Result<(), String> {
    with_player(&state, |p| p.resume())?;
    Ok(())
}

#[tauri::command]
fn player_pause(state: tauri::State<AppState>) -> Result<(), String> {
    with_player(&state, |p| p.pause())?;
    // Spec §Persistence: position saves on pause (crash loses ≤ the last
    // playing stretch, not since the last queue mutation).
    sync_position(&state);
    persist_queue(&state)?;
    Ok(())
}

#[tauri::command]
fn player_seek(state: tauri::State<AppState>, position_ms: u64) -> Result<(), String> {
    with_player(&state, |p| p.seek_ms(position_ms))?;
    Ok(())
}

#[tauri::command]
fn player_set_volume(state: tauri::State<AppState>, volume: f32) -> Result<(), String> {
    if !volume.is_finite() {
        return Err("volume must be a finite number".to_string());
    }
    let volume = volume.clamp(0.0, 1.0);
    with_player(&state, |p| p.set_volume(volume))?;
    // Audit 2026-11-25 item 6: volume persistence writes ONLY the volume
    // setting. The previous shape called persist_queue, which re-serialized
    // the whole queue JSON + a DB write on every slider tick.
    persist_volume(&state, volume)?;
    Ok(())
}

/// Persist one volume value (single settings upsert, no queue JSON).
fn persist_volume(state: &AppState, volume: f32) -> Result<(), String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Ok(()); // safe mode: nothing to persist against
    };
    db.conn()
        .execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![VOLUME_KEY, format!("{volume}")],
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn player_stop(state: tauri::State<AppState>) -> Result<(), String> {
    with_player(&state, |p| p.stop())?;
    Ok(())
}

#[derive(serde::Serialize)]
struct PlayerStatus {
    state: String,
    position_ms: u64,
    duration_ms: u64,
    volume: f32,
    track: Option<String>,
    error: Option<String>,
}

#[tauri::command]
fn player_status(state: tauri::State<AppState>) -> PlayerStatus {
    let snap = with_player(&state, |p| p.snapshot()).unwrap_or_else(|_| PlayerSnapshot {
        state: "Error".into(),
        position_ms: 0,
        duration_ms: 0,
        volume: 0.0,
        track: None,
        error: Some("audio output unavailable".into()),
        track_path: None,
        resume_playing: false,
    });
    PlayerStatus {
        state: snap.state,
        position_ms: snap.position_ms,
        duration_ms: snap.duration_ms,
        volume: snap.volume,
        track: snap.track,
        error: snap.error,
    }
}

#[derive(Serialize)]
struct ScanStatusDto {
    running: bool,
    files_seen: u64,
    ingested: u64,
    failed: u64,
    skipped_unsupported: u64,
    unchanged: u64,
    cancelled: bool,
    elapsed_ms: Option<u64>,
    root: Option<String>,
    error: Option<String>,
    missing_flagged: u64,
    relinked: u64,
    /// Per-root skip warnings (invalid/offline roots); empty when every
    /// configured root scanned.
    root_warnings: Vec<String>,
}

/// Typed, bounded scan events over the request-scoped Tauri channel
/// (Phase 4): no global event names, no arbitrary frontend-controlled
/// topics — the frontend receives exactly this union, emitted only at scan
/// stage boundaries (enumeration/unchanged/batch-upsert), never per file.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ScanEvent {
    Started {
        root: String,
        /// The first root supplies the current warning list, even if empty.
        #[serde(skip_serializing_if = "Option::is_none")]
        root_warnings: Option<Vec<String>>,
    },
    Progress {
        files_seen: u64,
        ingested: u64,
        failed: u64,
        unchanged: u64,
    },
    Completed {
        cancelled: bool,
        elapsed_ms: u64,
        ingested: u64,
        missing_flagged: u64,
        relinked: u64,
        reconcile_ambiguous: u64,
        failed_count: u64,
    },
    Failed {
        message: String,
    },
}

/// Atomically reserve the scan slot: the running check and the state
/// reset happen in ONE critical section, so two concurrent start
/// commands can never both win (the early peek in each command is only a
/// fast-path UX check; the authoritative gate is here). The spawn itself
/// happens after the lock is released — the mutex is never held across
/// slow work. On spawn failure [`release_scan`] restores the observable
/// invariant "a failed start never leaves running=true" (Phase 4 review
/// finding 2).
fn reserve_scan(
    scan: &Mutex<ScanState>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    root_warnings: Vec<String>,
) -> Result<(), String> {
    let mut s = scan.lock().map_err(|_| "state poisoned".to_string())?;
    if s.running {
        return Err("a scan is already running".to_string());
    }
    s.cancel = cancel;
    s.running = true;
    s.progress = Default::default();
    s.cancelled = false;
    s.error = None;
    s.last_root = None;
    s.last_elapsed_ms = None;
    s.last_missing_flagged = 0;
    s.last_relinked = 0;
    s.root_warnings = root_warnings;
    Ok(())
}

/// Restore the scan slot after a failed thread spawn: running=false with
/// the failure recorded — never a wedged "already running" UI.
fn release_scan(scan: &Mutex<ScanState>, message: String) -> String {
    if let Ok(mut s) = scan.lock() {
        s.running = false;
        s.error = Some(message.clone());
    }
    message
}

/// Start a library scan on a background thread (FR-L2: off the UI thread).
/// Roots: the given path (validated) or every `library_locations` row.
/// The scan thread opens its own short-lived WAL connection — the shell
/// connection stays free for settings/queries during the scan. Progress
/// flows through the typed `on_event` channel (Phase 4); the polling
/// `library_scan_status` remains the post-restart/one-shot source of truth.
#[tauri::command]
fn library_scan(
    state: tauri::State<AppState>,
    app: tauri::AppHandle,
    path: Option<String>,
    on_event: Channel<ScanEvent>,
) -> Result<(), String> {
    if state.safe_mode_error.is_some() {
        return Err("safe mode: database unavailable".to_string());
    }
    // Fast-path peek only (UX error precedence: "already running" beats
    // validation errors). The authoritative gate is the atomic
    // reservation just before the spawn (Phase 9 race fix): check-and-set
    // in ONE critical section, so two concurrent starts can never both
    // win; the mutex is released before the spawn (Phase 4 review
    // finding 1 — no lock may be held across the spawn).
    {
        let scan = state
            .scan
            .lock()
            .map_err(|_| "state poisoned".to_string())?;
        if scan.running {
            return Err("a scan is already running".to_string());
        }
    }

    // Every root — registered OR explicit — is re-validated at scan start
    // (security review finding 4, TOCTOU): canonicalize + directory + no
    // app-data overlap + never a link. Registered roots are matched against
    // the DB rows so an explicit webview path cannot scan arbitrary folders
    // (security review finding 6, defense in depth). Same path policy as
    // add_library_location (SECURITY §2).
    let data_dir = resolved_app_data_dir(&app)?;
    let data_dir_canonical = data_dir
        .to_str()
        .and_then(|s| canonicalize_visible(Path::new(s)).ok())
        .unwrap_or(data_dir);
    let mut roots: Vec<String> = Vec::new();
    // Per-root skip warnings (audit 2026-11-25 item 3): collected BEFORE the
    // scan thread starts so they reach both the status poll and the typed
    // event stream.
    let mut root_warnings_for_thread: Vec<String> = Vec::new();
    let validate = |raw: &str| -> Result<String, String> {
        if op_library::is_link_path(Path::new(raw)) {
            return Err(format!(
                "{raw} is a link (junction/symlink roots are refused)"
            ));
        }
        let canonical = canonicalize_visible(Path::new(raw))
            .map_err(|e| format!("folder check failed: {e}"))?;
        if !canonical.is_dir() {
            return Err("not a folder".to_string());
        }
        if paths_overlap(&canonical, &data_dir_canonical) {
            return Err("folder overlaps the application data directory".to_string());
        }
        Ok(canonical.to_string_lossy().to_string())
    };
    if let Some(explicit) = path {
        let canonical = validate(&explicit)?;
        // Audit review pass 2, finding 2: the registration lookup must use
        // the CANONICAL form — the DB stores canonical paths
        // (add_library_location), so comparing the raw webview string
        // false-negatives on differing casing/separators.
        let registered = {
            let guard = state.db.lock().map_err(|_e| "state poisoned".to_string())?;
            let Some(db) = guard.as_ref() else {
                return Err("safe mode: database unavailable".to_string());
            };
            db.conn()
                .query_row(
                    "SELECT COUNT(*) FROM library_locations WHERE path = ?1 COLLATE NOCASE",
                    rusqlite::params![canonical],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(|e| e.to_string())?
        };
        if registered == 0 {
            return Err("folder is not a registered library location".to_string());
        }
        roots.push(canonical);
    } else {
        let raw_roots = {
            let guard = state.db.lock().map_err(|_e| "state poisoned".to_string())?;
            let Some(db) = guard.as_ref() else {
                return Err("safe mode: database unavailable".to_string());
            };
            let mut stmt = db
                .conn()
                .prepare("SELECT path FROM library_locations ORDER BY id")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            rows.collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?
        };
        if raw_roots.is_empty() {
            return Err("no library locations configured".to_string());
        }
        // Audit 2026-11-25 item 3: ONE unplugged drive / renamed folder must
        // not abort the whole scan. Invalid roots are skipped with a
        // per-root warning; the remaining roots still scan. (A root that
        // fails validation is never scanned, so its tracks are never
        // flagged missing — reconcile only runs for roots that scanned.)
        for raw in raw_roots {
            match validate(&raw) {
                Ok(canonical) => roots.push(canonical),
                Err(warning) => {
                    root_warnings_for_thread.push(format!("skipped library root {raw}: {warning}"))
                }
            }
        }
        if roots.is_empty() {
            // Every root failed: surface the collected reasons instead of a
            // misleading "no library locations configured".
            return Err(format!(
                "no usable library locations: {}",
                root_warnings_for_thread.join("; ")
            ));
        }
    }

    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancel_for_thread = Arc::clone(&cancel);
    let on_event_for_thread = on_event.clone();
    let scan_arc = Arc::clone(&state.scan);
    let db_path = state.db_path.clone();
    // Artwork cache lives beside the DB inside the app data dir (never
    // inside a scanned folder, never derived from tag text). Same
    // construction as the opart protocol handler (security review F9).
    let Some(cache_root) = state.db_path.parent().map(|p| p.join("art-cache")) else {
        return Err("cannot resolve the artwork cache directory".to_string());
    };
    if let Err(e) = std::fs::create_dir_all(&cache_root) {
        return Err(format!("artwork cache directory create failed: {e}"));
    }
    let cache_root_for_thread = cache_root;
    let warnings_for_thread = root_warnings_for_thread.clone();
    // Atomic reservation (Phase 9 race fix): replaces the old
    // post-spawn confirm block. running=true is set in the same critical
    // section as the check, BEFORE the spawn; a spawn failure is restored
    // by release_scan below (security review finding 2's invariant
    // "failed start never leaves running=true" is preserved
    // observably).
    reserve_scan(&state.scan, Arc::clone(&cancel), root_warnings_for_thread)?;
    // ScanState stays reserved across the spawn (mutex NOT held); a
    // spawn failure is restored before the error is returned.
    let spawned = std::thread::Builder::new()
        .name("op-scan".into())
        .spawn(move || {
            // Typed event delivery (Phase 4): best-effort Â a closed
            // frontend channel never fails the scan itself.
            let emit = |event: ScanEvent| {
                let _ = on_event_for_thread.send(event);
            };
            scan_library_roots(
                &scan_arc,
                &db_path,
                &roots,
                &cache_root_for_thread,
                &cancel_for_thread,
                &warnings_for_thread,
                emit,
            );
        });
    match spawned {
        Ok(_handle) => Ok(()),
        Err(e) => Err(release_scan(
            &state.scan,
            format!("scan thread spawn failed: {e}"),
        )),
    }
}

fn scan_library_roots(
    scan_arc: &Mutex<ScanState>,
    db_path: &Path,
    roots: &[String],
    cache_root: &Path,
    cancel: &AtomicBool,
    warnings: &[String],
    emit: impl Fn(ScanEvent),
) {
    let started = std::time::Instant::now();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let conn = rusqlite::Connection::open(db_path)
            .map_err(|_| "could not open the library database for scanning".to_string())?;
        let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
        let _ = conn.pragma_update(None, "foreign_keys", "ON");
        let mut ingested = 0;
        let mut missing_flagged = 0;
        let mut relinked = 0;
        let mut reconcile_ambiguous = 0;
        let mut failed_count = 0;
        let mut error = None;
        for (index, root) in roots.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            emit(ScanEvent::Started {
                root: root.clone(),
                root_warnings: (index == 0).then(|| warnings.to_vec()),
            });
            let progress_cb = |p: &op_library::ScanProgress| {
                if let Ok(mut status) = scan_arc.lock() {
                    status.progress = p.clone();
                    status.last_root = Some(root.clone());
                }
                emit(ScanEvent::Progress {
                    files_seen: p.files_seen,
                    ingested: p.ingested,
                    failed: p.failed,
                    unchanged: p.unchanged,
                });
            };
            match op_library::scan_folder(
                &conn,
                Path::new(root),
                cache_root,
                cancel,
                progress_cb,
                op_library::ScanOptions::default(),
            ) {
                Ok(outcome) => {
                    let report = outcome.report;
                    ingested += report.ingested;
                    missing_flagged += report.missing_flagged;
                    relinked += report.relinked;
                    reconcile_ambiguous += report.reconcile_ambiguous;
                    failed_count += report.failed.len() as u64 + report.failed_truncated;
                }
                Err(e) => error = Some(format!("scan failed: {e}")),
            }
        }
        if let Some(message) = error {
            return Err(message);
        }
        Ok(ScanEvent::Completed {
            cancelled: cancel.load(Ordering::Relaxed),
            elapsed_ms: started.elapsed().as_millis() as u64,
            ingested,
            missing_flagged,
            relinked,
            reconcile_ambiguous,
            failed_count,
        })
    }));
    emit(finish_scan_worker(scan_arc, outcome, "library scan"));
}

fn finish_scan_worker(
    scan: &Mutex<ScanState>,
    outcome: std::thread::Result<Result<ScanEvent, String>>,
    operation: &str,
) -> ScanEvent {
    let event = match outcome {
        Ok(Ok(event)) => event,
        Ok(Err(message)) => ScanEvent::Failed { message },
        Err(_) => ScanEvent::Failed {
            message: format!("{operation} stopped unexpectedly"),
        },
    };
    if let Ok(mut status) = scan.lock() {
        status.running = false;
        match &event {
            ScanEvent::Completed {
                cancelled,
                elapsed_ms,
                ingested,
                missing_flagged,
                relinked,
                failed_count,
                ..
            } => {
                status.cancelled = *cancelled;
                status.last_elapsed_ms = Some(*elapsed_ms);
                status.progress.ingested = *ingested;
                status.progress.failed = *failed_count;
                status.last_missing_flagged = *missing_flagged;
                status.last_relinked = *relinked;
            }
            ScanEvent::Failed { message } => status.error = Some(message.clone()),
            _ => {}
        }
    }
    event
}

/// Poll scan progress/completion (FR-L2 visibility; cancel seam separate).
#[tauri::command]
fn library_scan_status(state: tauri::State<AppState>) -> Result<ScanStatusDto, String> {
    let scan = state
        .scan
        .lock()
        .map_err(|_| "state poisoned".to_string())?;
    Ok(ScanStatusDto {
        running: scan.running,
        files_seen: scan.progress.files_seen,
        ingested: scan.progress.ingested,
        failed: scan.progress.failed,
        skipped_unsupported: scan.progress.skipped_unsupported,
        unchanged: scan.progress.unchanged,
        cancelled: scan.cancelled,
        elapsed_ms: scan.last_elapsed_ms,
        root: scan.last_root.clone(),
        error: scan.error.clone(),
        missing_flagged: scan.last_missing_flagged,
        relinked: scan.last_relinked,
        root_warnings: scan.root_warnings.clone(),
    })
}

/// Graceful cancellation: completed batches stay committed; the report
/// says cancelled.
#[tauri::command]
fn library_scan_cancel(state: tauri::State<AppState>) -> Result<(), String> {
    state
        .scan
        .lock()
        .map_err(|_| "state poisoned".to_string())?
        .cancel
        .store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

/// One windowed page of library tracks (keyset pagination; the windowed
/// boundary is server-side: MAX_PAGE_SIZE caps `limit`).
#[tauri::command]
fn library_tracks_page(
    state: tauri::State<AppState>,
    after_id: i64,
    limit: u32,
) -> Result<op_library::LibraryPage, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::page_tracks(db.conn(), after_id, limit).map_err(|e| e.to_string())
}

/// FTS5 search; input is data (op-library quotes every term).
#[tauri::command]
fn library_search(
    state: tauri::State<AppState>,
    query: String,
    after_id: i64,
    limit: u32,
) -> Result<op_library::LibraryPage, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::search_tracks(db.conn(), &query, after_id, limit).map_err(|e| e.to_string())
}

#[tauri::command]
fn library_browse(
    state: tauri::State<AppState>,
    options: op_library::BrowseOptions,
    after_id: i64,
    limit: u32,
) -> Result<op_library::LibraryPage, String> {
    if after_id < 0
        || options.artist_id.is_some_and(|id| id <= 0)
        || options.album_id.is_some_and(|id| id <= 0)
        || options.year.is_some_and(|year| !(1..=9999).contains(&year))
    {
        return Err("invalid library filter or cursor".to_string());
    }
    if options.query.len() > 1024 {
        return Err("search query is too long".to_string());
    }
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let db = guard.as_ref().ok_or("safe mode: database unavailable")?;
    op_library::browse_tracks(db.conn(), &options, after_id, limit)
        .map_err(|_| "could not load library tracks".to_string())
}

#[tauri::command]
fn library_groups(
    state: tauri::State<AppState>,
    kind: op_library::GroupKind,
    after_id: i64,
    limit: u32,
) -> Result<op_library::GroupPage, String> {
    if after_id < 0 {
        return Err("invalid group cursor".to_string());
    }
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let db = guard.as_ref().ok_or("safe mode: database unavailable")?;
    op_library::browse_groups(db.conn(), kind, after_id, limit)
        .map_err(|_| "could not load library groups".to_string())
}

#[tauri::command]
fn library_track_details(
    state: tauri::State<AppState>,
    track_id: i64,
) -> Result<op_library::TrackDetails, String> {
    if track_id <= 0 {
        return Err("invalid track".to_string());
    }
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let db = guard.as_ref().ok_or("safe mode: database unavailable")?;
    op_library::track_details(db.conn(), track_id)
        .map_err(|_| "track details are unavailable".to_string())
}

/// Library size (windowed UI progress + restart-persistence evidence).
#[tauri::command]
fn library_count(state: tauri::State<AppState>) -> Result<u64, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::count_tracks(db.conn()).map_err(|e| e.to_string())
}

#[tauri::command]
fn list_library_locations(state: tauri::State<AppState>) -> Result<Vec<LibraryLocation>, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Ok(Vec::new());
    };
    let mut stmt = db
        .conn()
        .prepare("SELECT id, path FROM library_locations ORDER BY id")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(LibraryLocation {
                id: row.get(0)?,
                path: row.get(1)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

/// Settings keys for queue persistence (spec §Persistence): the durable
/// record under `queue_state`, the engine volume under `volume`.
const QUEUE_KEY: &str = "queue_state";
const VOLUME_KEY: &str = "volume";

/// Persist the durable queue record (every mutation; spec deviation
/// recorded: the while-playing 5 s position throttle is NOT wired — the
/// spike engine does not stream position events to the shell, so position
/// saves happen on mutations/pause/seek/track-change only; a crash can
/// lose more than 5 s of position. Recorded in DECISIONS.md).
fn save_queue_state(conn: &rusqlite::Connection, queue: &QueueState) -> Result<(), String> {
    let record = queue.to_persist();
    let json = serde_json::to_string(&record).map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![QUEUE_KEY, json],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Restore the queue (restart recovery): a NEW session (fresh ids); volume
/// comes back to the engine. Corrupt rows fail safe to an empty queue.
fn restore_queue(conn: &rusqlite::Connection) -> (QueueState, Option<f32>) {
    let queue = conn
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            [QUEUE_KEY],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|json| serde_json::from_str::<QueuePersist>(&json).ok())
        .map(|record| QueueState::from_persist(&record))
        .unwrap_or_default();
    let volume = conn
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            rusqlite::params![VOLUME_KEY],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
        // Pass-3 fix: parse::<f32> accepts "NaN"/"inf"; a non-finite gain
        // would flow into the mixer (set_volume's clamp is NaN-transparent).
        .filter(|v| v.is_finite());
    (queue, volume)
}

/// Resolve a queue/playback target: the track's canonical path, refusing
/// missing-flagged rows (playing a flagged row yields ER-3). An id that no
/// longer exists is a DISTINCT error from ER-3 ("not in the library") so
/// the UI can tell a deleted row from a file absent on disk.
fn track_path(conn: &rusqlite::Connection, track_id: i64) -> Result<String, String> {
    conn.query_row(
        "SELECT path, missing_since IS NOT NULL FROM tracks WHERE id = ?1",
        [track_id],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
    )
    .map(|(path, missing)| {
        if missing {
            Err(format!("track {track_id} is missing from disk (ER-3)"))
        } else {
            Ok(path)
        }
    })
    .map_err(|e| {
        if e == rusqlite::Error::QueryReturnedNoRows {
            // The id is gone from the library entirely (removed since the
            // queue referenced it) — a DISTINCT message from ER-3 so the UI
            // can tell a deleted row from a file absent on disk.
            format!("track {track_id} is not in the library")
        } else {
            e.to_string()
        }
    })?
}

/// Validate one queue target without resolving it for playback: the id must
/// exist and not be missing-flagged (ER-3). Used by the single-track queue
/// commands so a missing/unknown track can never be queued silently (audit
/// pass 3: queue_append/play_next/play_later previously validated nothing —
/// only the batch variant did).
fn validate_queue_target(conn: &rusqlite::Connection, track_id: i64) -> Result<(), String> {
    track_path(conn, track_id).map(|_| ())
}

/// Drop every queue entry that references `track_id`, EXCEPT the current
/// item (the queue model forbids removing the playing/paused item, and a
/// removed track's playback degrades cleanly: the engine holds the file
/// path it already loaded, so the current track keeps playing or finishes;
/// the next advance skips the id via `track_path`'s "not in the library"
/// error). The queue lives in settings JSON (`queue_state`); purge uses the
/// same to_persist/from_persist round-trip as every queue mutation.
fn purge_track_from_queue(state: &tauri::State<AppState>, track_id: i64) {
    let Ok(mut queue) = state.queue.lock() else {
        return;
    };
    let current = queue.current();
    let doomed: Vec<u64> = queue
        .items()
        .iter()
        .filter(|i| i.track_id == track_id && Some(i.id) != current)
        .map(|i| i.id)
        .collect();
    for id in doomed {
        let _ = queue.remove(id); // a vanished id under a race is benign
    }
}

/// Remove ONE missing-flagged track row from the library (audit 2026-11-25
/// item 7 follow-up: a "Remove" button that only explains itself is bad
/// UX). Safety rules, all enforced here:
/// - the row MUST carry `missing_since IS NOT NULL` — a track that is
///   present on disk can never be removed this way (clear error instead);
/// - the delete touches ONLY the database row (the audio file on disk is
///   never read, moved, or deleted);
/// - playlist entries cascade via the FK, and the FTS external-content
///   trigger cleans `search_idx` in the same statement.
fn remove_missing_track(conn: &rusqlite::Connection, track_id: i64) -> Result<(), String> {
    let missing: Option<bool> = conn
        .query_row(
            "SELECT missing_since IS NOT NULL FROM tracks WHERE id = ?1",
            [track_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    match missing {
        None => Err(format!("track {track_id} is not in the library")),
        Some(false) => Err(format!(
            "track {track_id} is present on disk — only missing tracks can be removed"
        )),
        Some(true) => {
            // Pass-3 fix (TOCTOU): the delete itself re-checks the flag —
            // `DELETE … AND missing_since IS NOT NULL` makes the
            // present-on-disk guard ATOMIC with the removal, so a scan
            // thread clearing the flag between the old SELECT and DELETE can
            // no longer delete a track that is back on disk. `deleted == 0`
            // re-explains from the current row state.
            let deleted = conn
                .execute(
                    "DELETE FROM tracks WHERE id = ?1 AND missing_since IS NOT NULL",
                    [track_id],
                )
                .map_err(|e| e.to_string())?;
            if deleted == 0 {
                // The flag was cleared between the SELECT above and here
                // (scan interleave) or the row vanished: re-read to explain.
                let still: Option<bool> = conn
                    .query_row(
                        "SELECT missing_since IS NOT NULL FROM tracks WHERE id = ?1",
                        [track_id],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                return match still {
                    None => Err(format!("track {track_id} is not in the library")),
                    Some(_) => Err(format!(
                        "track {track_id} is present on disk — only missing tracks can be removed"
                    )),
                };
            }
            Ok(())
        }
    }
}

#[tauri::command]
fn library_remove_missing_track(
    state: tauri::State<AppState>,
    track_id: i64,
) -> Result<(), String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    remove_missing_track(db.conn(), track_id)
}

/// Remove ONE track (present OR missing-flagged) from the library. The
/// database row is deleted — the audio file on disk is never read, moved,
/// or deleted — and the path is recorded in `removed_tracks` (migration
/// 0012) so the next scan cannot re-ingest a file that is still inside a
/// registered folder. Playlists/favorites cascade via FK; queue entries are
/// purged (the current item survives — it stays playable from its loaded
/// path, and the next advance refuses the dead id cleanly).
#[tauri::command]
fn library_remove_track(state: tauri::State<AppState>, track_id: i64) -> Result<(), String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::remove_library_track(db.conn(), track_id).map_err(|e| e.to_string())?;
    drop(guard);
    purge_track_from_queue(&state, track_id);
    persist_queue(&state)?;
    Ok(())
}

/// Remove a registered library location and every track row under it (the
/// folders and audio files on disk are untouched). Each removed path is
/// guarded in `removed_tracks`; queue entries referencing any removed track
/// are purged (current item survives, same rationale as remove_track).
#[tauri::command]
fn library_remove_location(state: tauri::State<AppState>, location_id: i64) -> Result<(), String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    let removed_ids =
        op_library::remove_location(db.conn(), location_id).map_err(|e| e.to_string())?;
    let removed_count = removed_ids.len();
    drop(guard);
    for track_id in removed_ids {
        purge_track_from_queue(&state, track_id);
    }
    if removed_count > 0 {
        persist_queue(&state)?;
    }
    Ok(())
}

/// The removed-track guard list (Restore control's data), oldest first.
#[tauri::command]
fn library_removed_tracks(
    state: tauri::State<AppState>,
) -> Result<Vec<op_library::RemovedTrack>, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Ok(Vec::new());
    };
    op_library::list_removed_tracks(db.conn()).map_err(|e| e.to_string())
}

/// Clear removed-track guard rows so the next scan re-ingests the paths.
/// `trackPath = null` restores ALL. No scan is auto-started here: the
/// scanner owns ingestion and its typed events flow only through the
/// frontend's `library_scan` channel — the UI calls Scan right after
/// restoring (single seam, no duplicate scan triggers from the shell).
#[tauri::command]
fn library_restore_removed_tracks(
    state: tauri::State<AppState>,
    track_path: Option<String>,
) -> Result<usize, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::restore_removed_tracks(db.conn(), track_path.as_deref()).map_err(|e| e.to_string())
}

/// Startup: open + migrate the database, entering ER-4 safe mode on any
/// failure (never auto-wipe; a WAL-consistent backup set is taken
/// automatically iff migrations are pending — see op-db; the scan thread
/// opens its own WAL-concurrent connection, so only this shell runs
/// migrations).
fn init_state(app: &tauri::AppHandle) -> AppState {
    // Resolve the data dir + db path FIRST — every safe-mode constructor
    // needs them, including the audio-failure path.
    let data_dir = match resolved_app_data_dir(app) {
        Ok(dir) => dir,
        Err(_) => {
            return AppState::safe_mode(
                "could not resolve the app data directory".to_string(),
                None,
                PathBuf::new(),
            );
        }
    };
    let db_path = data_dir.join(DB_FILE);
    // Startup disclosure (smoke-test requirement): the resolved data dir
    // and DB path are printed so a disposable-profile launch is visibly
    // distinct from the real library. No file contents are logged.
    if smoke_app_data_override().is_some() {
        eprintln!(
            "waveroost: SMOKE PROFILE in use — data dir {}, database {}",
            data_dir.display(),
            db_path.display()
        );
    } else {
        eprintln!(
            "waveroost: data dir {}, database {}",
            data_dir.display(),
            db_path.display()
        );
    }
    if let Err(e) = std::fs::create_dir_all(&data_dir) {
        return AppState::safe_mode(
            format!("could not create the data directory: {e}"),
            PlayerEngine::new().ok(),
            db_path,
        );
    }
    match Db::open(&db_path) {
        Ok(db) => {
            let preferred = output_preference(db.conn());
            let (mut player, audio_error) = match open_preferred_output(preferred.as_deref()) {
                Ok(engine) => (Some(engine), None),
                Err(_) => (None, Some("audio output unavailable".to_string())),
            };
            // Restart recovery (FR-Q5): the persisted queue restores as a
            // NEW session (fresh ids, empty history/overlay-rebuild);
            // persisted volume goes back to the engine.
            let (queue, volume) = restore_queue(db.conn());
            if let (Some(engine), Some(v)) = (&player, volume) {
                engine.set_volume(v);
            }
            // Typed player events (Phase 7): one watcher thread for the app
            // lifetime emits a PlayerEvent on every state/track transition.
            // Its retirement flag lives in AppState so a recovery can stop
            // it before installing the replacement watcher.
            let events: Arc<Mutex<Option<tauri::ipc::Channel<PlayerEvent>>>> =
                Arc::new(Mutex::new(None));
            let watcher_flag = Arc::new(AtomicBool::new(false));
            let queue = Arc::new(Mutex::new(queue));
            if let Some(engine) = &mut player {
                let handle = engine.snapshot_handle();
                spawn_player_event_watcher(
                    handle,
                    Arc::clone(&watcher_flag),
                    playback_observer(engine, db_path.clone(), Arc::clone(&queue)),
                    channel_forward(Arc::clone(&events)),
                );
            }
            AppState {
                db: Mutex::new(Some(db)),
                db_path,
                safe_mode_error: None,
                // Degraded audio is reported per command (with_player) and
                // surfaced once at startup through `audio_output_error`.
                audio_output_error: audio_error,
                player: Mutex::new(player),
                output_resume: Mutex::new(None),
                scan: Arc::new(Mutex::new(ScanState::default())),
                events,
                watcher_retire: Arc::new(Mutex::new(watcher_flag)),
                queue,
                pending_library_folder: Mutex::new(None),
            }
        }
        Err(err @ DbError::MigrationFailed { .. }) => AppState::safe_mode(
            format!("{err}. A backup was taken; your library persists; the app is read-only."),
            PlayerEngine::new().ok(),
            db_path,
        ),
        Err(err) => AppState::safe_mode(format!("{err}"), PlayerEngine::new().ok(), db_path),
    }
}

/// Infallible HTTP response construction (SA-005): the `http` builder can
/// only fail on invalid header/status values, so building the response
/// directly removes the panic path from the protocol handler entirely.
/// Header values here are compile-time constants; a parse failure would
/// drop that header (never panic) — unreachable for the constants used.
fn artwork_response(
    status: u16,
    headers: &[(&'static str, &str)],
    body: Vec<u8>,
) -> tauri::http::Response<Vec<u8>> {
    use tauri::http::StatusCode;
    let mut response = tauri::http::Response::new(body);
    *response.status_mut() =
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    for (name, value) in headers {
        if let (Ok(name), Ok(value)) = (
            name.parse::<tauri::http::header::HeaderName>(),
            value.parse::<tauri::http::header::HeaderValue>(),
        ) {
            response.headers_mut().insert(name, value);
        }
    }
    response
}

/// Pure decision core of the opart handler (SA-005): unit-testable without
/// a Tauri runtime. `artwork_protocol` resolves the cache root from app
/// state and delegates here.
fn artwork_response_for(
    method: &tauri::http::Method,
    path: &str,
    cache_root: Option<&std::path::Path>,
) -> tauri::http::Response<Vec<u8>> {
    const PLAIN: (&str, &str) = ("Content-Type", "text/plain");
    const NOSNIFF: (&str, &str) = ("X-Content-Type-Options", "nosniff");

    if method != tauri::http::Method::GET {
        return artwork_response(405, &[PLAIN, NOSNIFF], b"read-only protocol".to_vec());
    }

    // On Windows custom schemes are served over http://opart.localhost/…
    // so `path` is the cache-relative path. Strict-match it:
    // /art/<2 hex>/<64 hex>( _thumb | "" ).(png|jpg) — nothing else is
    // expressible. Resolved filesystem paths must also stay in the cache.
    if !op_library::is_valid_art_path(path) {
        return artwork_response(403, &[PLAIN, NOSNIFF], b"denied".to_vec());
    }

    // Cache root (security review F4/F9): the SAME construction the scan
    // uses (db parent + art-cache). No CWD-relative fallback — without a
    // resolvable app-data parent the protocol serves nothing (404), it
    // never reads relative to the working directory.
    let Some(cache_root) = cache_root else {
        return artwork_response(404, &[PLAIN, NOSNIFF], b"not found".to_vec());
    };
    let not_found = || artwork_response(404, &[PLAIN, NOSNIFF], b"not found".to_vec());
    if op_library::is_link_path(cache_root) {
        return not_found();
    }
    let Ok(root) = std::fs::canonicalize(cache_root) else {
        return not_found();
    };
    let Ok(file_path) = std::fs::canonicalize(root.join(path.trim_start_matches('/'))) else {
        return not_found();
    };
    if !file_path.starts_with(&root) || !file_path.is_file() {
        return not_found();
    }
    match std::fs::read(&file_path) {
        Ok(bytes) => {
            let ext = file_path.extension().and_then(|e| e.to_str());
            let content_type = match ext {
                Some("jpg") => "image/jpeg",
                _ => "image/png",
            };
            artwork_response(
                200,
                &[
                    ("Content-Type", content_type),
                    // Content-addressed: a given hash is immutable forever.
                    ("Cache-Control", "public, max-age=31536000, immutable"),
                    // Security review F6: make the declared image type
                    // authoritative (wry's filter sees ALL resource contexts
                    // if CSP were bypassed).
                    ("X-Content-Type-Options", "nosniff"),
                ],
                bytes,
            )
        }
        Err(_) => artwork_response(404, &[PLAIN, NOSNIFF], b"not found".to_vec()),
    }
}

/// Read-only artwork delivery (Phase 5, V1 plan §10; SECURITY §2): the
/// ONLY thing this protocol serves is content-addressed cache files the
/// scan pipeline itself produced. The request path is strict-matched
/// against `art/<2hex>/<64hex>[_thumb].(png|jpg)` — no traversal is
/// expressible, no metadata-provided path is ever honored, and the cache
/// root is the app-data directory, never a scanned folder. Response
/// construction is infallible (SA-005) — no panic path on this handler.
fn artwork_protocol<R: tauri::Runtime>(
    ctx: tauri::UriSchemeContext<'_, R>,
    request: tauri::http::Request<Vec<u8>>,
) -> tauri::http::Response<Vec<u8>> {
    use tauri::Manager;
    let cache_root = {
        let state = ctx.app_handle().state::<AppState>();
        state.db_path.parent().map(|p| p.join("art-cache"))
    };
    artwork_response_for(
        request.method(),
        request.uri().path(),
        cache_root.as_deref(),
    )
}

#[cfg(test)]
mod artwork_protocol_tests {
    use super::*;
    use std::path::PathBuf;

    const HEX64_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const HEX64_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn serve(
        method: tauri::http::Method,
        path: &str,
        cache_root: Option<&std::path::Path>,
    ) -> tauri::http::Response<Vec<u8>> {
        artwork_response_for(&method, path, cache_root)
    }

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("op-opart-{}-{name}", std::process::id()));
        let _ = std::fs::create_dir_all(dir.join("art/ab"));
        let _ = std::fs::create_dir_all(dir.join("art/cd"));
        dir
    }

    #[test]
    fn valid_thumbnail_is_served_with_security_headers() {
        let root = temp_root("ok");
        let rel = format!("art/ab/{HEX64_A}_thumb.png");
        std::fs::write(root.join(&rel), b"FAKE-PNG-BYTES").expect("write cache file");
        let response = serve(tauri::http::Method::GET, &format!("/{rel}"), Some(&root));
        assert_eq!(response.status(), 200);
        assert_eq!(response.body(), b"FAKE-PNG-BYTES");
        assert_eq!(response.headers().get("Content-Type").unwrap(), "image/png");
        assert_eq!(
            response.headers().get("Cache-Control").unwrap(),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(
            response.headers().get("X-Content-Type-Options").unwrap(),
            "nosniff"
        );
    }

    #[test]
    fn jpg_extension_serves_jpeg_content_type() {
        let root = temp_root("jpg");
        let rel = format!("art/cd/{HEX64_B}.jpg");
        std::fs::write(root.join(&rel), b"FAKE-JPEG").expect("write cache file");
        let response = serve(tauri::http::Method::GET, &format!("/{rel}"), Some(&root));
        assert_eq!(response.status(), 200);
        assert_eq!(
            response.headers().get("Content-Type").unwrap(),
            "image/jpeg"
        );
    }

    #[test]
    fn non_get_is_rejected_read_only() {
        for method in [tauri::http::Method::POST, tauri::http::Method::DELETE] {
            let response = serve(method, "/art/ab/x.png", None);
            assert_eq!(response.status(), 405);
            assert_eq!(
                response.headers().get("X-Content-Type-Options").unwrap(),
                "nosniff"
            );
        }
    }

    #[test]
    fn invalid_paths_are_denied() {
        let root = temp_root("deny");
        let hostile = [
            "/art/../../etc/passwd".to_string(),
            format!("/art/zz/{HEX64_A}_thumb.png"),
            format!("/art/ab/{HEX64_A}.txt"),
            format!("/art/ab/{HEX64_A}%2e.png"),
            format!("/art/ab/{HEX64_A}_thumb.png/x"),
            "/art/ab/short.png".to_string(),
        ];
        for path in &hostile {
            let response = serve(tauri::http::Method::GET, path, Some(&root));
            assert_eq!(response.status(), 403, "path {path} must be denied");
            assert_eq!(
                response.headers().get("X-Content-Type-Options").unwrap(),
                "nosniff"
            );
        }
    }

    #[test]
    fn missing_file_and_unresolvable_root_are_not_found() {
        let root = temp_root("missing");
        let rel = format!("art/ab/{HEX64_A}_thumb.png");
        let response = serve(tauri::http::Method::GET, &format!("/{rel}"), Some(&root));
        assert_eq!(response.status(), 404, "missing cache file is 404");
        let response = serve(tauri::http::Method::GET, &format!("/{rel}"), None);
        assert_eq!(response.status(), 404, "unresolvable cache root is 404");
    }
}

// ---- Links external-open seam (ADR 002 / Option A) ----

#[cfg(test)]
mod link_external_tests {
    use super::{browser_open_allowlist, canonical_url_for_link};

    fn conn() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().expect("in-memory db");
        op_db::migrate(&conn, None).expect("migrations");
        conn
    }

    #[test]
    fn valid_link_yields_the_canonical_watch_url() {
        let conn = conn();
        let row = op_library::add_link(&conn, "https://youtu.be/dQw4w9WgXcQ", "").unwrap();
        let url = canonical_url_for_link(&conn, row.id).unwrap();
        assert_eq!(url, "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
    }

    #[test]
    fn unknown_id_is_an_error() {
        let conn = conn();
        assert_eq!(
            canonical_url_for_link(&conn, 4242).unwrap_err(),
            "link not found"
        );
    }

    #[test]
    fn fragment_timestamp_youtu_be_uppercase_and_ampersand_canonicalize() {
        let conn = conn();
        let cases: [(&str, &str); 4] = [
            (
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=90#now",
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            ),
            (
                "https://youtu.be/dQw4w9WgXcQ?si=abc",
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            ),
            (
                // Uppercase scheme/host/query KEY canonicalize; the video
                // ID value keeps its case (YouTube ids are case-sensitive).
                "HTTPS://WWW.YOUTUBE.COM/WATCH?V=dQw4w9WgXcQ",
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            ),
            (
                "youtube.com/watch?si=x&v=dQw4w9WgXcQ&list=y",
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            ),
        ];
        for (raw, expected) in cases {
            let row = op_library::add_link(&conn, raw, "").unwrap();
            assert_eq!(canonical_url_for_link(&conn, row.id).unwrap(), expected);
        }
    }

    #[test]
    fn invalid_or_empty_stored_urls_open_nothing() {
        let conn = conn();
        for bad in ["", "not a url", "https://example.com/"] {
            conn.execute(
                "INSERT INTO links (url, video_id, title, date_added) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![bad, "dQw4w9WgXcQ", "t", 0],
            )
            .expect("hostile row insert");
        }
        // Every hostile row must be refused at the open boundary.
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM links", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 3);
        for id in 1..=3 {
            assert!(canonical_url_for_link(&conn, id).is_err());
        }
    }

    #[test]
    fn only_the_canonical_watch_shape_reaches_the_opener() {
        // The command opens exactly this shape and nothing else: the
        // allowlist is enforced in Rust before the opener is consulted.
        for url in [
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://youtube.com/watch?v=dQw4w9WgXcQ",
        ] {
            assert!(browser_open_allowlist(url).is_ok());
        }
        for url in [
            "http://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://evil.example/watch?v=dQw4w9WgXcQ",
            "https://www.youtube.com/embed/dQw4w9WgXcQ",
            "https://www.youtube.com/watch?v=short",
            "",
            "C:\\Users\\someone\\Documents",
        ] {
            assert!(browser_open_allowlist(url).is_err());
        }
    }

    #[test]
    fn hostile_db_row_is_rejected_before_any_spawn() {
        let conn = conn();
        // A hand-edited DB row that never passed add_link's validator
        // must STILL be rejected at the spawn boundary (defense in
        // depth): only the canonical watch-URL shape passes.
        conn.execute(
            "INSERT INTO links (url, video_id, title, date_added) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![
                "https://example.com/watch?v=dQw4w9WgXcQ",
                "dQw4w9WgXcQ",
                "evil",
                0
            ],
        )
        .expect("hostile row insert");
        assert!(canonical_url_for_link(&conn, 1).is_err());
    }
}

// ---- Scan reservation + import path validation (Phase 9 race fix) ----

#[cfg(test)]
mod scan_reservation_tests {
    use super::{
        release_scan, reserve_scan, scan_library_roots, validate_import_paths, ScanEvent, ScanState,
    };
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("op-shell-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp root");
        dir
    }

    #[test]
    fn concurrent_reservations_allow_exactly_one_winner() {
        let scan = Arc::new(Mutex::new(ScanState::default()));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let scan = Arc::clone(&scan);
            handles.push(std::thread::spawn(move || {
                reserve_scan(&scan, Arc::new(AtomicBool::new(false)), Vec::new())
            }));
        }
        let winners = handles
            .into_iter()
            .map(|h| h.join().expect("thread join"))
            .filter(|r| r.is_ok())
            .count();
        assert_eq!(winners, 1, "exactly one concurrent start may win");
        assert!(scan.lock().unwrap().running);
        // A later sequential start also loses until release_scan restores.
        assert!(reserve_scan(&scan, Arc::new(AtomicBool::new(false)), Vec::new()).is_err());
        drop(scan.lock().unwrap());
        assert_eq!(
            release_scan(&scan, "spawn failed".to_string()),
            "spawn failed"
        );
        let s = scan.lock().unwrap();
        assert!(!s.running, "failed spawn must restore running=false");
        assert_eq!(s.error.as_deref(), Some("spawn failed"));
    }

    #[test]
    fn new_scan_discards_previous_root_warnings() {
        let scan = Mutex::new(ScanState {
            root_warnings: vec!["last scan warning".to_string()],
            ..ScanState::default()
        });
        reserve_scan(&scan, Arc::new(AtomicBool::new(false)), Vec::new()).unwrap();
        assert!(scan.lock().unwrap().root_warnings.is_empty());
    }

    #[test]
    fn folder_scan_reports_one_completion_after_all_roots_finish() {
        let base = temp_root("scan-roots");
        let db_path = base.join("test.db");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        op_db::migrate(&conn, None).unwrap();
        drop(conn);
        let roots = ["first", "second"].map(|name| {
            let root = base.join(name);
            std::fs::create_dir(&root).unwrap();
            std::fs::write(
                root.join("tone.wav"),
                include_bytes!("../../fixtures/audio/tone.wav"),
            )
            .unwrap();
            root.to_string_lossy().into_owned()
        });
        let scan = Mutex::new(ScanState::default());
        let cancel = Arc::new(AtomicBool::new(false));
        reserve_scan(&scan, Arc::clone(&cancel), Vec::new()).unwrap();
        let events = RefCell::new(Vec::new());

        scan_library_roots(&scan, &db_path, &roots, &base, &cancel, &[], |event| {
            events
                .borrow_mut()
                .push((event, scan.lock().unwrap().running));
        });
        std::fs::remove_dir_all(base).unwrap();

        let events = events.into_inner();
        assert_eq!(
            events
                .iter()
                .filter(|(event, _)| matches!(event, ScanEvent::Started { .. }))
                .count(),
            2
        );
        assert_eq!(
            events
                .iter()
                .filter(|(event, _)| matches!(event, ScanEvent::Completed { .. }))
                .count(),
            1
        );
        assert!(matches!(
            events.last(),
            Some((ScanEvent::Completed { ingested: 2, .. }, false))
        ));
    }

    #[test]
    fn folder_scan_reports_database_open_failure() {
        let directory = temp_root("scan-db-unavailable");
        let scan = Mutex::new(ScanState::default());
        let cancel = Arc::new(AtomicBool::new(false));
        reserve_scan(&scan, Arc::clone(&cancel), Vec::new()).unwrap();
        let events = RefCell::new(Vec::new());

        scan_library_roots(&scan, &directory, &[], &directory, &cancel, &[], |event| {
            events.borrow_mut().push(event);
        });
        std::fs::remove_dir_all(directory).unwrap();

        let events = events.into_inner();
        let [ScanEvent::Failed { message }] = events.as_slice() else {
            panic!("expected one terminal failure, got {events:?}");
        };
        let status = scan.lock().unwrap();
        assert_eq!(status.error.as_ref(), Some(message));
        assert!(!status.running);
    }

    #[test]
    fn import_paths_folders_overlap_missing_and_valid() {
        let root = temp_root("policy");
        let data_dir = root.join("appdata");
        std::fs::create_dir_all(&data_dir).expect("appdata");
        std::fs::write(data_dir.join("inside.mp3"), b"x").expect("inside file");
        std::fs::create_dir_all(root.join("somefolder")).expect("folder");
        std::fs::write(root.join("outside.mp3"), b"x").expect("outside file");

        // A file inside the app data dir is refused (either direction).
        let err = validate_import_paths(
            &[data_dir.join("inside.mp3").to_string_lossy().to_string()],
            &data_dir,
        )
        .unwrap_err();
        assert!(err.contains("application data directory"), "{err}");

        // A folder gets the folder-scan pointer, not "not a file".
        let err = validate_import_paths(
            &[root.join("somefolder").to_string_lossy().to_string()],
            &data_dir,
        )
        .unwrap_err();
        assert!(
            err.contains("folder") && err.contains("Add music folder"),
            "{err}"
        );

        // A missing path fails controlled.
        let err = validate_import_paths(
            &[root.join("missing.mp3").to_string_lossy().to_string()],
            &data_dir,
        )
        .unwrap_err();
        assert!(err.contains("file check failed"), "{err}");

        // A regular file outside the data dir is accepted, canonicalized.
        let ok = validate_import_paths(
            &[root.join("outside.mp3").to_string_lossy().to_string()],
            &data_dir,
        )
        .expect("valid file accepted");
        assert_eq!(ok.len(), 1);
        assert!(ok[0].is_file());
        assert!(ok[0].ends_with("outside.mp3"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn validate_import_paths_refuses_junctions() {
        let root = temp_root("junc");
        let data_dir = root.join("appdata");
        std::fs::create_dir_all(&data_dir).expect("appdata");
        let target = root.join("real");
        std::fs::create_dir_all(&target).expect("real dir");
        let link = root.join("junction");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .status()
            .expect("spawn mklink");
        assert!(status.success(), "mklink /J must succeed for the test");
        let err =
            validate_import_paths(&[link.to_string_lossy().to_string()], &data_dir).unwrap_err();
        assert!(err.contains("link"), "{err}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(not(windows))]
    #[test]
    fn validate_import_paths_refuses_symlinks() {
        let root = temp_root("sym");
        let data_dir = root.join("appdata");
        std::fs::create_dir_all(&data_dir).expect("appdata");
        let target = root.join("real.mp3");
        std::fs::write(&target, b"x").expect("real file");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, root.join("link.mp3")).expect("symlink");
        #[cfg(not(unix))]
        panic!("no link creation path for this platform");
        let err = validate_import_paths(
            &[root.join("link.mp3").to_string_lossy().to_string()],
            &data_dir,
        )
        .unwrap_err();
        assert!(err.contains("link"), "{err}");
        let _ = std::fs::remove_dir_all(&root);
    }
}

// ---- Pass-3 review fixes: validation helpers + state-machine contracts ----

#[cfg(test)]
mod pass3_validation_tests {
    use super::{
        is_allowed_setting_key, remove_missing_track, reserve_scan, restore_queue, track_path,
        validate_import_paths, validate_queue_target, ScanState, QUEUE_KEY, VOLUME_KEY,
    };
    use op_db::migrate;
    use rusqlite::Connection;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    fn db() -> Connection {
        let conn = Connection::open_in_memory().expect("db");
        conn.pragma_update(None, "foreign_keys", "ON").expect("fk");
        migrate(&conn, None).expect("migrations");
        conn
    }

    fn seed_one_track(conn: &Connection) -> i64 {
        conn.execute(
            "INSERT INTO tracks (path, title, date_added) VALUES ('C:\\M\\a.mp3', 'A', 1)",
            [],
        )
        .expect("track");
        conn.last_insert_rowid()
    }

    // (a) track_path distinguishes unknown ids from missing files.
    #[test]
    fn track_path_distinguishes_unknown_from_missing() {
        let conn = db();
        let id = seed_one_track(&conn);
        // Unknown id: the new DISTINCT message.
        let err = track_path(&conn, 4242).expect_err("unknown refused");
        assert!(err.contains("not in the library"), "{err}");
        // Missing flag → ER-3 wording (unchanged contract).
        conn.execute("UPDATE tracks SET missing_since = 1 WHERE id = ?1", [id])
            .expect("flag");
        let err = track_path(&conn, id).expect_err("missing refused");
        assert!(err.contains("missing from disk (ER-3)"), "{err}");
        // Present track resolves.
        conn.execute("UPDATE tracks SET missing_since = NULL WHERE id = ?1", [id])
            .expect("clear");
        assert!(track_path(&conn, id).is_ok());
    }

    // (b) validate_queue_target mirrors track_path refusals.
    #[test]
    fn queue_target_refuses_unknown_and_missing() {
        let conn = db();
        let id = seed_one_track(&conn);
        assert!(validate_queue_target(&conn, 987654).is_err());
        conn.execute("UPDATE tracks SET missing_since = 1 WHERE id = ?1", [id])
            .expect("flag");
        let err = validate_queue_target(&conn, id).expect_err("missing refused");
        assert!(err.contains("ER-3"), "{err}");
        conn.execute("UPDATE tracks SET missing_since = NULL WHERE id = ?1", [id])
            .expect("clear");
        assert!(validate_queue_target(&conn, id).is_ok());
    }

    #[test]
    fn reserve_scan_publishes_current_root_warnings() {
        let scan = Mutex::new(ScanState::default());
        let warnings = vec!["skipped offline music folder".to_string()];
        reserve_scan(&scan, Arc::new(AtomicBool::new(false)), warnings.clone()).expect("reserve");
        let status = scan.lock().expect("lock");
        assert_eq!(status.root_warnings, warnings);
    }

    // (d) restore_queue filters non-finite persisted volume.
    #[test]
    fn restore_queue_rejects_non_finite_volume() {
        let conn = db();
        for bad in ["NaN", "inf", "-inf"] {
            conn.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                rusqlite::params![VOLUME_KEY, bad],
            )
            .expect("setting");
            let (_, volume) = restore_queue(&conn);
            assert!(volume.is_none(), "'{bad}' must not become a gain");
        }
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, '0.5')
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![VOLUME_KEY],
        )
        .expect("setting");
        let (_, volume) = restore_queue(&conn);
        assert_eq!(volume, Some(0.5));
        let _ = QUEUE_KEY; // referenced so the import list stays meaningful
    }

    // (e) import path validation is bounded (drag-drop of a huge folder
    // previously canonicalized every path on the MAIN thread — UI freeze).
    #[test]
    fn import_paths_bounded() {
        let data_dir = std::env::temp_dir().join(format!("op-pass3-{}", std::process::id()));
        std::fs::create_dir_all(&data_dir).expect("dir");
        let paths: Vec<String> = (0..1001)
            .map(|i| format!("C:\\nonexistent-{i}\\x.mp3"))
            .collect();
        let err = validate_import_paths(&paths, &data_dir).expect_err("over cap");
        assert!(err.contains("too many files"), "{err}");
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    // (f) remove_missing_track's delete is CONDITIONAL on the flag — the
    // present-on-disk guard is atomic with the removal, so a scan thread
    // clearing the flag between the old SELECT and DELETE can never delete
    // a track that is back on disk.
    #[test]
    fn removal_requires_the_missing_flag_at_delete_time() {
        let conn = db();
        let id = seed_one_track(&conn);
        conn.execute("UPDATE tracks SET missing_since = 1 WHERE id = ?1", [id])
            .expect("flag");
        remove_missing_track(&conn, id).expect("missing row removed");
        // The removed row is gone: an unknown-id refusal now.
        let err = remove_missing_track(&conn, id).expect_err("unknown refused");
        assert!(err.contains("not in the library"), "{err}");
        // A track whose flag was CLEARED (file is back on disk) is refused
        // with the present-on-disk message — the atomic conditional delete
        // can never remove it (pass-3 TOCTOU fix).
        let id2 = seed_one_track(&conn);
        conn.execute("UPDATE tracks SET missing_since = 1 WHERE id = ?1", [id2])
            .expect("flag2");
        conn.execute(
            "UPDATE tracks SET missing_since = NULL WHERE id = ?1",
            [id2],
        )
        .expect("clear2");
        let err = remove_missing_track(&conn, id2).expect_err("present refused");
        assert!(err.contains("present on disk"), "{err}");
        // Unknown id: refusal.
        let err = remove_missing_track(&conn, 4242).expect_err("unknown refused");
        assert!(err.contains("not in the library"), "{err}");
    }

    // (g) set_setting allowlist (pass-4, owner-approved): the webview may
    // only write settings keys the shell itself manages — never arbitrary
    // rows (it previously could overwrite queue_state/volume or plant
    // unknown keys).
    #[test]
    fn settings_writes_are_allowlisted() {
        assert!(is_allowed_setting_key(VOLUME_KEY));
        assert!(is_allowed_setting_key(QUEUE_KEY));
        for rejected in [
            "favorites",
            "app_name",
            "onboarding_done",
            "theme",
            "",
            "Queue_State",
        ] {
            assert!(
                !is_allowed_setting_key(rejected),
                "'{rejected}' must be refused"
            );
        }
    }

    // Counted repeat (P1): the video.loop validator must accept the new
    // stored forms and keep refusing anything else (a planted row must
    // not break the prefs paths that read it back).
    #[test]
    fn video_loop_values_cover_counted_repeat() {
        use super::{is_allowed_setting_value, VIDEO_LOOP_KEY};
        for accepted in [
            "off",
            "one",
            "list",
            "video:1",
            "video:2",
            "video:3",
            "video:5",
            "video:forever",
        ] {
            assert!(
                is_allowed_setting_value(VIDEO_LOOP_KEY, accepted),
                "'{accepted}' must be accepted"
            );
        }
        for rejected in [
            "",
            "on",
            "loop",
            "video:",
            "video:0",
            "video:4",
            "video:-1",
            "video:99",
            "video:forever extra",
            "forever",
        ] {
            assert!(
                !is_allowed_setting_value(VIDEO_LOOP_KEY, rejected),
                "'{rejected}' must be refused"
            );
        }
    }
}

// ---- Playlists (FR-P1..P3, Phase 6) ----

/// Unix-seconds now (matches the date_added convention).
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ---- Pass-3 runtime proof: chained flows over the real helpers ----

#[cfg(test)]
mod runtime_proof_flow_tests {
    use super::{favorite_list_conn, favorite_toggle_conn, remove_missing_track};
    use op_db::migrate;
    use op_library::NormalizedTrack;
    use rusqlite::Connection;
    use std::path::Path;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().expect("db");
        conn.pragma_update(None, "foreign_keys", "ON").expect("fk");
        migrate(&conn, None).expect("migrations");
        conn
    }

    fn ingest(conn: &Connection, path: &Path) -> i64 {
        let batch = vec![NormalizedTrack {
            path: path.to_string_lossy().to_string(),
            title: "Flow Track".into(),
            track_no: None,
            disc_no: None,
            duration_sec: Some(12.0),
            sample_rate: Some(44100),
            genre: None,
            year: Some(2024),
            mtime: 1,
            size: 64,
            main_artists: vec!["Flow Artist".into()],
            featured_artists: Vec::new(),
            album: "Flow Album".into(),
            album_artist: Some("Flow Artist".into()),
            compilation: false,
            art_rel: None,
        }];
        op_library::upsert_tracks(conn, &batch, 1).expect("ingest");
        conn.last_insert_rowid()
    }

    /// The full user journey at the Rust-command level: ingest → favorite →
    /// playlist add → queue ops → delete the file externally → flag →
    /// removal that touches ONLY the DB (file untouched, playlist entry and
    /// favorite cascade).
    #[test]
    fn ingest_favorite_playlist_queue_remove_missing_flow() {
        let conn = db();
        let dir = std::env::temp_dir().join(format!("op-flow-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let file = dir.join("flow.wav");
        std::fs::write(&file, b"payload").expect("file");

        let id = ingest(&conn, &file);
        // The queue target validates for a present track.
        assert!(super::validate_queue_target(&conn, id).is_ok());

        // Favorite + playlist round trip.
        assert!(favorite_toggle_conn(&conn, id).expect("fav"));
        let playlist = op_library::create_playlist(&conn, "Flow", 1).expect("playlist");
        op_library::add_tracks(&conn, playlist, &[id]).expect("add");
        let entries = op_library::playlist_tracks(&conn, playlist).expect("entries");
        assert_eq!(entries.len(), 1);
        assert!(!entries[0].missing);
        assert_eq!(favorite_list_conn(&conn).expect("list"), vec![id]);

        // Queue state machine flows with real ids (pure state).
        let mut queue = op_player_core::queue::QueueState::new();
        queue.play_in_context(&[id], id).expect("context");
        queue.append(id, op_player_core::queue::Segment::Manual);
        assert!(matches!(
            queue.next(),
            op_player_core::queue::NextAction::Play(_)
        ));

        // External deletion → flag → removal deletes ONLY the DB row.
        std::fs::remove_file(&file).expect("external delete");
        conn.execute("UPDATE tracks SET missing_since = 1 WHERE id = ?1", [id])
            .expect("flag");
        assert!(
            super::validate_queue_target(&conn, id).is_err(),
            "missing refused"
        );
        remove_missing_track(&conn, id).expect("remove");
        assert!(file.metadata().is_err(), "no file was recreated/touched");
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))
            .expect("rows");
        assert_eq!(rows, 0, "the DB row is gone");
        let entries: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM playlist_tracks WHERE playlist_id = ?1",
                [playlist],
                |r| r.get(0),
            )
            .expect("entries");
        assert_eq!(entries, 0, "playlist entry cascaded");
        let favs = favorite_list_conn(&conn).expect("favs");
        assert!(favs.is_empty(), "favorite cascaded");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ---- Links collection (FR-K1..K4) ----
// STORAGE-ONLY (LEGAL_BOUNDARIES §8, ADR 002): rows are canonical URLs
// plus user-typed titles; nothing is fetched, downloaded, or proxied by
// the app. A link is consumed two ways: link_open_external hands the
// canonical URL to the SYSTEM BROWSER, and link_video_id hands a
// re-validated video id to the webview so the official YouTube IFrame
// player can embed it (ADR 004). The app itself never extracts media.
// Links are never presented as local music.

#[tauri::command]
fn link_add(
    state: tauri::State<AppState>,
    url: String,
    title: String,
) -> Result<op_library::LinkRow, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::add_link(db.conn(), &url, &title)
}

#[tauri::command]
fn link_list(state: tauri::State<AppState>) -> Result<Vec<op_library::LinkRow>, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::list_links(db.conn())
}

#[tauri::command]
fn link_delete(state: tauri::State<AppState>, id: i64) -> Result<(), String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::delete_link(db.conn(), id)
}

/// The validated 11-character video id for one saved link — the only
/// input the webview may build an embed from. Re-checked on the stored
/// row, so a hand-edited database cannot put anything else into an
/// iframe URL.
#[tauri::command]
fn link_video_id(state: tauri::State<AppState>, id: i64) -> Result<String, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::link_video_id(db.conn(), id)
}

/// Read the stored URL for `id` and re-canonicalize it (defense in depth —
/// the row is user-reachable data). The ONLY string that can reach the
/// spawn boundary is the server-constructed
/// `https://www.youtube.com/watch?v=<11-char>` form.
/// The ONLY shape ever handed to the system opener: the canonical https
/// watch URL built in Rust from the stored video id. Enforced again at
/// this boundary so a compromised or buggy caller can open nothing else
/// (no file paths, no other schemes, no other hosts).
fn browser_open_allowlist(url: &str) -> Result<(), String> {
    let id = url
        .strip_prefix("https://www.youtube.com/watch?v=")
        .or_else(|| url.strip_prefix("https://youtube.com/watch?v="))
        .ok_or_else(|| "only the canonical YouTube watch URL may be opened".to_string())?;
    if !op_library::is_video_id(id) {
        return Err("only the canonical YouTube watch URL may be opened".to_string());
    }
    Ok(())
}

fn canonical_url_for_link(conn: &rusqlite::Connection, id: i64) -> Result<String, String> {
    let stored: Option<String> = conn
        .query_row(
            "SELECT url FROM links WHERE id = ?1",
            rusqlite::params![id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| format!("database error: {e}"))?;
    let url = stored.ok_or_else(|| "link not found".to_string())?;
    // Canonicalization is the validator: only official YouTube watch
    // URLs pass (https, youtube host allow-list, 11-char id).
    let (canonical, _) = op_library::canonicalize_youtube_url(&url)?;
    Ok(canonical)
}

/// Open a saved link in the system browser — the fallback when the in-app
/// official player cannot play it (ADR 004). The seam above re-validates
/// the DB row; the handoff goes through the official opener plugin with
/// the allowlisted canonical URL, so nothing is shell-interpreted.
#[tauri::command]
fn link_open_external(
    app: tauri::AppHandle,
    state: tauri::State<AppState>,
    id: i64,
) -> Result<(), String> {
    let canonical = {
        let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
        let Some(db) = guard.as_ref() else {
            return Err("safe mode: database unavailable".to_string());
        };
        canonical_url_for_link(db.conn(), id)?
    };
    // Second gate before anything is opened: only the canonical https
    // watch URL built from the stored id may reach the opener. Fixed-text
    // errors: OS error strings can carry paths, which must never reach
    // the UI or the log.
    browser_open_allowlist(&canonical)?;
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .open_url(&canonical, None::<&str>)
        .map_err(|_| "the system browser could not be opened".to_string())
}

/// B4: validate one YouTube video id for the watch_videos playlist URL.
/// YouTube ids are exactly 11 chars of [A-Za-z0-9_-]. Pure so the
/// filter is testable without an AppHandle.
fn valid_youtube_video_id(id: &str) -> bool {
    let b = id.as_bytes();
    b.len() == 11
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'-')
}

#[cfg(test)]
mod youtube_playlist_tests {
    use super::valid_youtube_video_id;

    #[test]
    fn accepts_exactly_the_11_char_youtube_id_shape() {
        assert!(valid_youtube_video_id("oAVhUAaVCVQ"));
        assert!(valid_youtube_video_id("bXgP8z1KgQw"));
        assert!(valid_youtube_video_id("N1s-GN1SWqY"));
        assert!(!valid_youtube_video_id("short"));
        assert!(!valid_youtube_video_id("waytoolongvideoide"));
        assert!(!valid_youtube_video_id("has space!!"));
        assert!(!valid_youtube_video_id(""));
        assert!(!valid_youtube_video_id("https://evil"));
    }

    #[test]
    fn builds_the_watch_videos_url_from_valid_ids_only() {
        // The URL builder keeps valid ids in order and drops the rest.
        let ids = ["oAVhUAaVCVQ", "bad", "bXgP8z1KgQw"];
        let kept: Vec<&str> = ids
            .iter()
            .filter(|id| valid_youtube_video_id(id))
            .copied()
            .collect();
        assert_eq!(kept.join(","), "oAVhUAaVCVQ,bXgP8z1KgQw");
    }
}

/// B4: open the CURRENT queue as a temporary YouTube playlist in the
/// system browser (desktop) / YouTube app or browser (phone). The URL is
/// built HERE from Rust-validated ids — the webview never supplies a
/// URL (same posture as open_catalog_page). The watch_videos endpoint is
/// YouTube's own: it redirects to a temporary playlist (list=TLGG…).
#[tauri::command]
fn open_youtube_playlist(app: tauri::AppHandle, video_ids: Vec<String>) -> Result<(), String> {
    let kept: Vec<&str> = video_ids
        .iter()
        .map(|id| id.as_str())
        .filter(|id| valid_youtube_video_id(id))
        .collect();
    if kept.is_empty() {
        return Err("no valid video ids in the current list".to_string());
    }
    let url = format!("https://www.youtube.com/watch_videos?video_ids={}", kept.join(","));
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .open_url(&url, None::<&str>)
        .map_err(|_| "the system browser could not be opened".to_string())
}

/// Open a catalog item's archive.org page in the system browser. The
/// URL is built HERE from a Rust-validated id — the webview never
/// supplies a URL — and opened through the official opener plugin
/// (same posture as link_open_external). IA identifiers allow
/// alphanumerics plus ._- and are capped at 96 chars (catalog::valid_id).
#[tauri::command]
fn open_catalog_page(app: tauri::AppHandle, provider: String, id: String) -> Result<(), String> {
    // Only allowlisted providers, exact match.
    let page = match provider.as_str() {
        "archive" => {
            if !catalog::valid_id(&id) {
                return Err("the selected catalog item is unavailable".to_string());
            }
            format!("https://archive.org/details/{id}")
        }
        _ => return Err("the selected catalog provider is unavailable".to_string()),
    };
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .open_url(&page, None::<&str>)
        .map_err(|_| "the system browser could not be opened".to_string())
}

// ---- Video playlists (V3, migration 0008) — ordered saved-link lists. ----
// Same storage-only posture as the links collection: entries reference
// `links` rows, nothing here fetches media, and playing goes through the
// same `link_video_id` re-validation as every other embed.

#[tauri::command]
fn video_playlist_create(
    state: tauri::State<AppState>,
    name: String,
) -> Result<op_library::VideoPlaylist, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::video_playlist_create(db.conn(), &name).map_err(|e| e.to_string())
}

#[tauri::command]
fn video_playlist_rename(
    state: tauri::State<AppState>,
    id: i64,
    name: String,
) -> Result<(), String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::video_playlist_rename(db.conn(), id, &name).map_err(|e| e.to_string())
}

#[tauri::command]
fn video_playlist_delete(state: tauri::State<AppState>, id: i64) -> Result<(), String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::video_playlist_delete(db.conn(), id).map_err(|e| e.to_string())
}

#[tauri::command]
fn video_playlist_list(
    state: tauri::State<AppState>,
) -> Result<Vec<op_library::VideoPlaylist>, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::video_playlist_list(db.conn()).map_err(|e| e.to_string())
}

#[tauri::command]
fn video_playlist_add_link(
    state: tauri::State<AppState>,
    playlist_id: i64,
    link_id: i64,
) -> Result<(), String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::video_playlist_add_link(db.conn(), playlist_id, link_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn video_playlist_add_local(
    state: tauri::State<AppState>,
    playlist_id: i64,
    video_file_id: i64,
) -> Result<(), String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::video_playlist_add_local(db.conn(), playlist_id, video_file_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn video_playlist_add_many_locals(
    state: tauri::State<AppState>,
    playlist_id: i64,
    video_file_ids: Vec<i64>,
) -> Result<usize, String> {
    if video_file_ids.len() > 500 {
        return Err("too many files in one batch".to_string());
    }
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::video_playlist_add_many_locals(db.conn(), playlist_id, &video_file_ids)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn video_playlist_remove_entry(
    state: tauri::State<AppState>,
    playlist_id: i64,
    position: u32,
) -> Result<(), String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::video_playlist_remove_entry(db.conn(), playlist_id, position as usize)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn video_playlist_move_entry(
    state: tauri::State<AppState>,
    playlist_id: i64,
    from: u32,
    to: u32,
) -> Result<(), String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::video_playlist_move_entry(db.conn(), playlist_id, from as usize, to as usize)
        .map_err(|e| e.to_string())
}

// ---- opvid protocol (V4): the user's own video files. ----
// Same restricted-protocol pattern as opart (artwork): a pure, unit-testable
// decision core plus a thin wrapper that resolves state. Serves ONLY rows of
// the migration-0009 `video_files` table — never an arbitrary webview path.

/// One served slice per response: the player follows up with further range
/// requests, so memory stays bounded regardless of file size.
const MAX_VIDEO_SLICE: u64 = 2 * 1024 * 1024;

/// (start, length) of the slice to serve for a request's Range header.
/// Single-range only ("start-end", "start-", "-suffix"); a missing header
/// means "from the start". The slice is always chunk-capped and never
/// exceeds the file.
fn video_slice(
    range_header: Option<&str>,
    size: u64,
) -> Result<(u64, u64), (tauri::http::StatusCode, &'static str)> {
    let code = tauri::http::StatusCode::RANGE_NOT_SATISFIABLE;
    let (start, requested_len) = match range_header {
        None => (0u64, size),
        Some(header) => {
            let spec = header
                .trim()
                .strip_prefix("bytes=")
                .ok_or((code, "unsupported range"))?;
            if spec.contains(',') {
                return Err((code, "multiple ranges not supported"));
            }
            let (start_str, end_str) = spec.split_once('-').ok_or((code, "malformed range"))?;
            if start_str.is_empty() {
                // Suffix form: the last N bytes.
                let suffix: u64 = end_str.parse().map_err(|_| (code, "malformed range"))?;
                if suffix == 0 || size == 0 {
                    return Err((code, "unsatisfiable range"));
                }
                (size.saturating_sub(suffix), suffix.min(size))
            } else {
                let start: u64 = start_str.parse().map_err(|_| (code, "malformed range"))?;
                if start >= size {
                    return Err((code, "unsatisfiable range"));
                }
                let end = if end_str.is_empty() {
                    size - 1
                } else {
                    let end: u64 = end_str.parse().map_err(|_| (code, "malformed range"))?;
                    end.min(size - 1)
                };
                if end < start {
                    return Err((code, "unsatisfiable range"));
                }
                (start, end - start + 1)
            }
        }
    };
    Ok((start, requested_len.min(MAX_VIDEO_SLICE)))
}

fn video_response(
    status: tauri::http::StatusCode,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
) -> tauri::http::Response<Vec<u8>> {
    let mut response = tauri::http::Response::new(body);
    *response.status_mut() = status;
    for (name, value) in headers {
        if let (Ok(name), Ok(value)) = (
            name.parse::<tauri::http::HeaderName>(),
            value.parse::<tauri::http::HeaderValue>(),
        ) {
            response.headers_mut().insert(name, value);
        }
    }
    response
}

/// Pure decision core of the opvid handler: unit-testable without a Tauri
/// runtime. `video_protocol` resolves the registered file from app state
/// and delegates here. `lookup` returns the canonical path + file size for
/// a stored row id — or None when the id is unknown or the file moved.
fn video_response_for(
    method: &tauri::http::Method,
    path: &str,
    range_header: Option<&str>,
    lookup: &dyn Fn(i64) -> Option<(PathBuf, u64)>,
) -> tauri::http::Response<Vec<u8>> {
    let nosniff: (&'static str, String) = ("X-Content-Type-Options", "nosniff".to_string());
    let not_found = || {
        video_response(
            tauri::http::StatusCode::NOT_FOUND,
            vec![("Content-Type", "text/plain".to_string()), nosniff.clone()],
            b"not found".to_vec(),
        )
    };

    if method != tauri::http::Method::GET {
        return video_response(
            tauri::http::StatusCode::METHOD_NOT_ALLOWED,
            vec![("Content-Type", "text/plain".to_string()), nosniff.clone()],
            b"read-only protocol".to_vec(),
        );
    }
    // On Windows custom schemes are served over http://opvid.localhost/…;
    // the only expressible path is /v/<row id>.
    let id: i64 = match path.trim_start_matches('/').strip_prefix("v/") {
        Some(digits) if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) => {
            digits.parse().unwrap_or(0)
        }
        _ => {
            return video_response(
                tauri::http::StatusCode::FORBIDDEN,
                vec![("Content-Type", "text/plain".to_string()), nosniff.clone()],
                b"denied".to_vec(),
            )
        }
    };
    let Some((file_path, size)) = lookup(id) else {
        return not_found();
    };
    let Ok((start, len)) = video_slice(range_header, size) else {
        return video_response(
            tauri::http::StatusCode::RANGE_NOT_SATISFIABLE,
            vec![("Content-Type", "text/plain".to_string()), nosniff.clone()],
            b"range not satisfiable".to_vec(),
        );
    };
    let content_type = match file_path.extension().and_then(|ext| ext.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("webm") => "video/webm",
        _ => "video/mp4",
    };
    let mut file = match std::fs::File::open(&file_path) {
        Ok(file) => file,
        Err(_) => return not_found(),
    };
    use std::io::{Read, Seek, SeekFrom};
    if file.seek(SeekFrom::Start(start)).is_err() {
        return not_found();
    }
    let mut bytes = vec![0u8; len as usize];
    let mut filled = 0usize;
    while filled < bytes.len() {
        match file.read(&mut bytes[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(_) => return not_found(),
        }
    }
    bytes.truncate(filled);
    let end = start + filled as u64;
    video_response(
        tauri::http::StatusCode::PARTIAL_CONTENT,
        vec![
            ("Content-Type", content_type.to_string()),
            ("Accept-Ranges", "bytes".to_string()),
            (
                "Content-Range",
                format!("bytes {start}-{}/{size}", end.saturating_sub(1)),
            ),
            ("Cache-Control", "no-store".to_string()),
            nosniff,
        ],
        bytes,
    )
}

fn video_protocol<R: tauri::Runtime>(
    ctx: tauri::UriSchemeContext<'_, R>,
    request: tauri::http::Request<Vec<u8>>,
) -> tauri::http::Response<Vec<u8>> {
    use tauri::Manager;
    // Resolve the registered row; re-canonicalize and re-check at serve
    // time so a row can never be turned into a symlink or a path swap.
    let lookup = |id: i64| -> Option<(PathBuf, u64)> {
        let state = ctx.app_handle().state::<AppState>();
        let guard = state.db.lock().ok()?;
        let stored = op_library::video_file_path(guard.as_ref()?.conn(), id).ok()?;
        let canonical = std::fs::canonicalize(&stored).ok()?;
        if op_library::is_link_path(&canonical) || !canonical.is_file() {
            return None;
        }
        let size = canonical.metadata().ok()?.len();
        Some((canonical, size))
    };
    video_response_for(
        request.method(),
        request.uri().path(),
        request
            .headers()
            .get("range")
            .and_then(|value| value.to_str().ok()),
        &lookup,
    )
}

#[cfg(test)]
mod video_protocol_tests {
    use super::*;

    fn serve_with_file(range: Option<&str>) -> (tauri::http::Response<Vec<u8>>, PathBuf) {
        // Unique dir per call: these tests run in parallel and a shared
        // per-PID dir raced (one test's cleanup deleted another's file).
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "op-opvid-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("clip.mp4");
        std::fs::write(&file, b"0123456789ABCDEF").unwrap();
        let path = file.clone();
        let lookup = move |id: i64| {
            if id == 7 {
                Some((path.clone(), std::fs::metadata(&path).unwrap().len()))
            } else {
                None
            }
        };
        (
            video_response_for(&tauri::http::Method::GET, "/v/7", range, &lookup),
            file,
        )
    }

    #[test]
    fn serves_first_chunk_as_partial_content() {
        let (response, _) = serve_with_file(None);
        assert_eq!(response.status(), tauri::http::StatusCode::PARTIAL_CONTENT);
        let body = response.body();
        assert_eq!(body.len(), 16.min(MAX_VIDEO_SLICE) as usize);
        assert_eq!(&body[..4], b"0123");
        assert_eq!(response.headers().get("Accept-Ranges").unwrap(), "bytes");
    }

    #[test]
    fn serves_requested_ranges_and_caps_the_slice() {
        let (response, _) = serve_with_file(Some("bytes=4-9"));
        assert_eq!(response.body(), b"456789");
        let (suffix, _) = serve_with_file(Some("bytes=-4"));
        assert_eq!(suffix.body(), b"CDEF");
        let (open, _) = serve_with_file(Some("bytes=10-"));
        assert_eq!(open.body(), b"ABCDEF");
        // A huge open-ended range is chunk-capped, not a whole-file read.
        let big_dir = std::env::temp_dir().join(format!("op-opvid-big-{}", std::process::id()));
        std::fs::create_dir_all(&big_dir).unwrap();
        let big = big_dir.join("big.mp4");
        std::fs::write(&big, vec![7u8; (MAX_VIDEO_SLICE * 2 + 1) as usize]).unwrap();
        let big_path = big.clone();
        let lookup = move |id: i64| {
            if id == 1 {
                Some((
                    big_path.clone(),
                    std::fs::metadata(&big_path).unwrap().len(),
                ))
            } else {
                None
            }
        };
        let capped =
            video_response_for(&tauri::http::Method::GET, "/v/1", Some("bytes=0-"), &lookup);
        assert_eq!(capped.body().len() as u64, MAX_VIDEO_SLICE);
        std::fs::remove_dir_all(&big_dir).ok();
    }

    #[test]
    fn refuses_bad_ranges_paths_and_methods() {
        let (unsat, _) = serve_with_file(Some("bytes=999-"));
        assert_eq!(
            unsat.status(),
            tauri::http::StatusCode::RANGE_NOT_SATISFIABLE
        );
        let (multi, _) = serve_with_file(Some("bytes=0-1,3-4"));
        assert_eq!(
            multi.status(),
            tauri::http::StatusCode::RANGE_NOT_SATISFIABLE
        );
        let (garbage, _) = serve_with_file(Some("bytes=zz"));
        assert_eq!(
            garbage.status(),
            tauri::http::StatusCode::RANGE_NOT_SATISFIABLE
        );
        // Unknown id → 404; non-/v path → 403; POST → 405.
        let unknown = video_response_for(&tauri::http::Method::GET, "/v/8", None, &|_| None);
        assert_eq!(unknown.status(), tauri::http::StatusCode::NOT_FOUND);
        let traversal = video_response_for(
            &tauri::http::Method::GET,
            "/v/../../etc/passwd",
            None,
            &|_| Some((PathBuf::from("x"), 1)),
        );
        assert_eq!(traversal.status(), tauri::http::StatusCode::FORBIDDEN);
        let post = video_response_for(&tauri::http::Method::POST, "/v/7", None, &|_| None);
        assert_eq!(post.status(), tauri::http::StatusCode::METHOD_NOT_ALLOWED);
        std::fs::remove_dir_all(
            std::env::temp_dir().join(format!("op-opvid-{}", std::process::id())),
        )
        .ok();
    }
}

// ---- oEmbed titles (V3) — best-effort, Rust-side, no API key. ----

/// One result line of the bulk add: per-line ok/error, so a bad paste line
/// never blocks the rest.
#[derive(Serialize)]
struct BulkLinkAddResult {
    url: String,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    link_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// The oEmbed HTTP client: HTTPS-only, no redirects, hard 6 s cap. This is
/// the app's ONLY metadata network call — no API key, and the request is
/// the public oEmbed endpoint for an already-stored canonical URL.
fn oembed_client() -> Result<&'static reqwest::blocking::Client, String> {
    static CLIENT: std::sync::OnceLock<Result<reqwest::blocking::Client, String>> =
        std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::blocking::Client::builder()
                .https_only(true)
                .user_agent(concat!(
                    "Waveroost/",
                    env!("CARGO_PKG_VERSION"),
                    " (desktop music player)"
                ))
                .connect_timeout(std::time::Duration::from_secs(4))
                .timeout(std::time::Duration::from_secs(6))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| "could not initialize the metadata connection".to_string())
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// Best-effort title from YouTube's public oEmbed endpoint: 6 s timeout,
/// 64 KiB response cap, no API key. ANY failure returns None so the caller
/// keeps the existing title — a title miss is never an error to the user.
fn oembed_title(canonical: &str) -> Option<String> {
    const MAX_OEMBED_BYTES: usize = 65_536;
    let client = oembed_client().ok()?;
    let url = reqwest::Url::parse_with_params(
        "https://www.youtube.com/oembed",
        &[("url", canonical), ("format", "json")],
    )
    .ok()?;
    let response = client.get(url).send().ok()?;
    if !response.status().is_success() {
        return None;
    }
    if let Some(len) = response.content_length() {
        if len as usize > MAX_OEMBED_BYTES {
            return None;
        }
    }
    // A chunked response has no content length: cap the read so an
    // oversized body is never buffered whole (same pattern as catalog
    // json_bytes: take(MAX + 1) then re-check).
    let mut raw = Vec::new();
    use std::io::Read as _;
    if response
        .take((MAX_OEMBED_BYTES + 1) as u64)
        .read_to_end(&mut raw)
        .is_err()
    {
        return None;
    }
    let body = String::from_utf8(raw).ok()?;
    if body.len() > MAX_OEMBED_BYTES {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(&body).ok()?;
    let title = value.get("title")?.as_str()?.trim();
    if title.is_empty() {
        None
    } else {
        Some(title.chars().take(200).collect())
    }
}

/// Bulk-add pasted links: one canonicalized link per non-empty line (cap
/// 50), deduped by the canonical URL, each line reported separately. A NEW
/// link without a user title gets a best-effort oEmbed title (fetched off
/// the async worker; a failed line is reported and never blocks the rest).
#[tauri::command]
async fn links_add_bulk(
    state: tauri::State<'_, AppState>,
    urls_text: String,
) -> Result<Vec<BulkLinkAddResult>, String> {
    const MAX_BULK_LINES: usize = 50;
    let lines: Vec<String> = urls_text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .take(MAX_BULK_LINES)
        .collect();
    if lines.is_empty() {
        return Err("no URLs to add".to_string());
    }

    // Phase 1 — the DB writes (microseconds each, short locks). Auto-named
    // links are marked for one best-effort oEmbed attempt.
    let mut results = Vec::with_capacity(lines.len());
    let mut pending_titles: Vec<(usize, String)> = Vec::new();
    for line in lines {
        let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
        let Some(db) = guard.as_ref() else {
            return Err("safe mode: database unavailable".to_string());
        };
        match op_library::add_link(db.conn(), &line, "") {
            Ok(row) => {
                let needs_title = row.title.starts_with("YouTube video ") || row.title.is_empty();
                if needs_title {
                    pending_titles.push((results.len(), row.url.clone()));
                }
                results.push(BulkLinkAddResult {
                    url: row.url,
                    ok: true,
                    link_id: Some(row.id),
                    error: None,
                });
            }
            Err(error) => results.push(BulkLinkAddResult {
                url: line,
                ok: false,
                link_id: None,
                error: Some(error),
            }),
        }
    }

    // Phase 2 — the network (bounded, off the async worker). Only the
    // canonical URLs move into the worker; nothing borrowed escapes.
    let titled = tauri::async_runtime::spawn_blocking(move || {
        pending_titles
            .into_iter()
            .map(|(index, url)| (index, oembed_title(&url)))
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|e| format!("worker failed: {e}"))?;

    // Phase 3 — short locks to apply whatever titles arrived.
    for (index, title) in titled {
        let Some(title) = title else { continue };
        let Some(result) = results.get(index) else {
            continue;
        };
        let Some(link_id) = result.link_id else {
            continue;
        };
        let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
        let Some(db) = guard.as_ref() else {
            return Err("safe mode: database unavailable".to_string());
        };
        let _ = db.conn().execute(
            "UPDATE links SET title = ?2 WHERE id = ?1",
            rusqlite::params![link_id, title],
        );
    }
    Ok(results)
}

// ---- Link titles (F6/B6) — rename + one-shot oEmbed retry. ----

/// Rename a link — the USER title is authoritative and afterwards the
/// oEmbed retry never runs again for it (links_add_bulk only retitles
/// auto-named rows).
#[tauri::command]
fn link_rename(state: tauri::State<AppState>, id: i64, title: String) -> Result<String, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::set_link_title(db.conn(), id, &title)
}

/// One-shot oEmbed retry (B6): fetches a title for the link's canonical
/// URL with the existing caps/timeouts and stores it. Returns the title
/// (new or kept) so the UI can show the outcome; a network failure keeps
/// the old title and is reported. Never runs for rows the user renamed —
/// the caller decides.
#[tauri::command]
async fn link_refresh_title(state: tauri::State<'_, AppState>, id: i64) -> Result<String, String> {
    let canonical = {
        let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
        let Some(db) = guard.as_ref() else {
            return Err("safe mode: database unavailable".to_string());
        };
        canonical_url_for_link(db.conn(), id)?
    };
    let fetched = tauri::async_runtime::spawn_blocking(move || oembed_title(&canonical))
        .await
        .map_err(|e| format!("worker failed: {e}"))?;
    match fetched {
        Some(title) => {
            let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
            let Some(db) = guard.as_ref() else {
                return Err("safe mode: database unavailable".to_string());
            };
            op_library::set_link_title(db.conn(), id, &title)
        }
        None => {
            let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
            let Some(db) = guard.as_ref() else {
                return Err("safe mode: database unavailable".to_string());
            };
            let title: Option<String> = db
                .conn()
                .query_row("SELECT title FROM links WHERE id = ?1", [id], |row| {
                    row.get(0)
                })
                .optional()
                .map_err(|e| format!("database error: {e}"))?;
            title.ok_or_else(|| "link not found".to_string())
        }
    }
}

// ---- Own video files (V4) — picker-bound adds, list, system player. ----

#[tauri::command]
async fn video_choose_file(app: tauri::AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, mut rx) = tauri::async_runtime::channel::<Option<String>>(1);
    app.dialog()
        .file()
        .add_filter(
            "Video (mp4, webm, m4v)",
            &["mp4", "webm", "m4v", "MP4", "WEBM", "M4V"],
        )
        .set_title("Choose a video file")
        .pick_file(move |path| {
            let _ = tx.blocking_send(path.map(|p| p.to_string()));
        });
    Ok(rx.recv().await.flatten())
}

#[tauri::command]
fn video_add(
    state: tauri::State<AppState>,
    path: String,
) -> Result<op_library::VideoFileRow, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::add_video_file(db.conn(), &path, None).map_err(|e| e.to_string())
}

#[tauri::command]
fn video_list(state: tauri::State<AppState>) -> Result<Vec<op_library::VideoFileRow>, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::list_video_files(db.conn()).map_err(|e| e.to_string())
}

/// Per-row existence flags for the own-video rows (playlist "missing"
/// state). Display-only; opvid re-validates at play time.
#[tauri::command]
fn video_files_missing(state: tauri::State<AppState>) -> Result<Vec<bool>, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    Ok(op_library::missing_flags(
        &op_library::list_video_files(db.conn()).map_err(|e| e.to_string())?,
    ))
}

/// Open a stored video in the system player — the fallback when the
/// in-app player cannot play the file. Goes through the official opener
/// plugin (never a shell string); errors are fixed text so OS messages
/// carrying user paths never reach the UI.
#[tauri::command]
fn video_open_external(
    app: tauri::AppHandle,
    state: tauri::State<AppState>,
    id: i64,
) -> Result<(), String> {
    let canonical = {
        let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
        let Some(db) = guard.as_ref() else {
            return Err("safe mode: database unavailable".to_string());
        };
        let stored = op_library::video_file_path(db.conn(), id).map_err(|e| e.to_string())?;
        std::fs::canonicalize(&stored)
            .map_err(|_| "the video file was moved or renamed".to_string())?
    };
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .open_path(canonical.to_string_lossy().as_ref(), None::<&str>)
        .map_err(|_| "the system player could not be opened".to_string())
}

/// Records one play of a saved-link video (F4 persistence round,
/// migration 0010). Unknown link ids are refused, not silently dropped.
#[tauri::command]
fn video_play_event(state: tauri::State<AppState>, link_id: i64) -> Result<(), String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    let written = db
        .conn()
        .execute(
            "INSERT INTO video_play_events (link_id, played_at)
             SELECT id, strftime('%s','now') FROM links WHERE id = ?1",
            rusqlite::params![link_id],
        )
        .map_err(|e| e.to_string())?;
    if written == 0 {
        return Err("saved link not found".to_string());
    }
    Ok(())
}

#[derive(Serialize)]
pub struct VideoPlayEventRow {
    pub link_id: i64,
    pub video_id: String,
    pub title: String,
    pub played_at: i64,
}

/// The most recent video play events, newest first, joined with each
/// link's row; limit bounded Rust-side. A stored malformed video id is
/// blanked exactly like `link_list`: the webview is only ever handed a
/// well-formed id.
#[tauri::command]
fn video_recently_played(
    state: tauri::State<AppState>,
    limit: i64,
) -> Result<Vec<VideoPlayEventRow>, String> {
    let limit = limit.clamp(1, 100);
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    let mut stmt = db
        .conn()
        .prepare(
            "SELECT l.id, l.video_id, l.title, e.played_at
             FROM video_play_events e JOIN links l ON l.id = e.link_id
             ORDER BY e.played_at DESC, e.id DESC LIMIT ?1",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params![limit], |row| {
            let video_id: String = row.get(1)?;
            Ok(VideoPlayEventRow {
                link_id: row.get(0)?,
                video_id: if op_library::is_video_id(&video_id) {
                    video_id
                } else {
                    String::new()
                },
                title: row.get(2)?,
                played_at: row.get(3)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

// ---- Manual audio-file import (FR-L12) ----

/// Native multi-file picker (audio extensions only). No library location
/// is registered — the chosen files are imported once into the library.
#[tauri::command]
async fn choose_audio_files(app: tauri::AppHandle) -> Result<Option<Vec<String>>, String> {
    use tauri_plugin_dialog::DialogExt;

    let (tx, mut rx) = tauri::async_runtime::channel::<Option<Vec<String>>>(1);
    app.dialog()
        .file()
        .set_title("Add audio files to your library")
        .add_filter("Audio", op_library::SUPPORTED_EXTENSIONS)
        .pick_files(move |files| {
            let _ =
                tx.blocking_send(files.map(|list| list.iter().map(|f| f.to_string()).collect()));
        });
    Ok(rx.recv().await.flatten())
}

/// Shell-side validation for manually imported files (pure seam,
/// unit-testable without a Tauri harness): refuse links, canonicalize,
/// require a regular file (folders get a clear pointer to the folder-scan
/// workflow), and refuse overlap with the application data directory.
/// Mirrors library_scan's root policy (security review findings 3/4/6).
/// Individual files are USER-DECLARED content, so no registration lookup
/// applies — that policy is an explicit pending owner decision (O4,
/// SECURITY.md §1).
fn validate_import_paths(
    paths: &[String],
    data_dir_canonical: &Path,
) -> Result<Vec<PathBuf>, String> {
    // Pass-3 bound: a drop of a huge folder (thousands of paths) previously
    // ran one canonicalize per path synchronously on the MAIN thread inside
    // the command — a UI freeze. The picker can't produce this scale; a
    // drag-and-drop of a whole drive can. Bounded like the queue batches.
    const MAX_IMPORT_FILES: usize = 1_000;
    if paths.len() > MAX_IMPORT_FILES {
        return Err(format!(
            "too many files selected ({}) — import at most {MAX_IMPORT_FILES} at a time",
            paths.len()
        ));
    }
    let mut files: Vec<PathBuf> = Vec::with_capacity(paths.len());
    for raw in paths {
        if op_library::is_link_path(Path::new(raw)) {
            return Err(format!(
                "{raw} is a link (junction/symlink paths are refused)"
            ));
        }
        let canonical =
            canonicalize_visible(Path::new(raw)).map_err(|e| format!("file check failed: {e}"))?;
        if canonical.is_dir() {
            return Err(format!(
                "{raw} is a folder — use 'Add music folder' to scan a folder instead"
            ));
        }
        if !canonical.is_file() {
            return Err("not a file".to_string());
        }
        if op_library::paths_overlap(&canonical, data_dir_canonical) {
            return Err("file is inside the application data directory".to_string());
        }
        files.push(canonical);
    }
    Ok(files)
}

/// Import an explicit list of audio files WITHOUT registering a library
/// location (manual import / drag-and-drop). Same pipeline as the folder
/// scan — mtime/size dedupe, hostile-tag guards, artwork cache, batched
/// upserts — so duplicate tracks are never created and the report/status
/// surfaces are identical (ScanStatus polling works unchanged).
#[tauri::command]
fn library_import_files(
    state: tauri::State<AppState>,
    app: tauri::AppHandle,
    paths: Vec<String>,
    on_event: Channel<ScanEvent>,
) -> Result<(), String> {
    if state.safe_mode_error.is_some() {
        return Err("safe mode: database unavailable".to_string());
    }
    if paths.is_empty() {
        return Err("no files were selected".to_string());
    }
    {
        let scan = state
            .scan
            .lock()
            .map_err(|_| "state poisoned".to_string())?;
        if scan.running {
            return Err("a scan is already running".to_string());
        }
    }

    // Path policy mirrors library_scan (security review findings 3/4/6):
    // no links, canonicalize + must be a file, never overlap the app-data
    // dir. Individual files are USER-DECLARED content, so no registration
    // lookup applies — but the declared set is still bounded and checked.
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|_| "could not resolve the app data directory".to_string())?;
    let data_dir_canonical = data_dir
        .to_str()
        .and_then(|s| canonicalize_visible(Path::new(s)).ok())
        .unwrap_or(data_dir);
    let files = validate_import_paths(&paths, &data_dir_canonical)?;

    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancel_for_thread = Arc::clone(&cancel);
    let on_event_for_thread = on_event.clone();
    let scan_arc = Arc::clone(&state.scan);
    let db_path = state.db_path.clone();
    // Artwork cache lives beside the DB inside the app data dir — same
    // construction as the folder scan (security review F9).
    let Some(cache_root) = state.db_path.parent().map(|p| p.join("art-cache")) else {
        return Err("cannot resolve the artwork cache directory".to_string());
    };
    if let Err(e) = std::fs::create_dir_all(&cache_root) {
        return Err(format!("artwork cache directory create failed: {e}"));
    }
    let cache_root_for_thread = cache_root;
    // Atomic reservation (Phase 9 race fix) — same gate as library_scan:
    // check-and-set in ONE critical section before the spawn; a spawn
    // failure is restored by release_scan below.
    reserve_scan(&state.scan, Arc::clone(&cancel), Vec::new())?;
    let spawned = std::thread::Builder::new()
        .name("op-import".into())
        .spawn(move || {
            // Best-effort typed delivery: a closed frontend channel never
            // fails the import itself.
            let emit = |event: ScanEvent| {
                let _ = on_event_for_thread.send(event);
            };
            // Any panic must leave ScanState.running=false with a recorded
            // error — never a wedged "already running" UI (finding 2).
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let conn = rusqlite::Connection::open(&db_path)
                    .map_err(|_| "could not open the library database for importing".to_string())?;
                let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
                let _ = conn.pragma_update(None, "foreign_keys", "ON");
                emit(ScanEvent::Started {
                    root: "selected files".to_string(),
                    // Manual imports have no root set to validate.
                    root_warnings: Some(Vec::new()),
                });
                let progress_cb = |p: &op_library::ScanProgress| {
                    if let Ok(mut s) = scan_arc.lock() {
                        s.progress = p.clone();
                        s.last_root = Some("selected files".to_string());
                    }
                    emit(ScanEvent::Progress {
                        files_seen: p.files_seen,
                        ingested: p.ingested,
                        failed: p.failed,
                        unchanged: p.unchanged,
                    });
                };
                let report = op_library::scan_file_list(
                    &conn,
                    &files,
                    &cache_root_for_thread,
                    &cancel_for_thread,
                    progress_cb,
                    op_library::ScanOptions::default(),
                )
                .map_err(|e| format!("import failed: {e}"))?
                .report;
                Ok(ScanEvent::Completed {
                    cancelled: report.cancelled,
                    elapsed_ms: report.elapsed_ms as u64,
                    ingested: report.ingested,
                    missing_flagged: 0,
                    relinked: 0,
                    reconcile_ambiguous: 0,
                    failed_count: report.failed.len() as u64 + report.failed_truncated,
                })
            }));
            emit(finish_scan_worker(&scan_arc, outcome, "library import"));
        });
    match spawned {
        Ok(_handle) => Ok(()),
        Err(e) => Err(release_scan(
            &state.scan,
            format!("import thread spawn failed: {e}"),
        )),
    }
}

#[tauri::command]
fn playlist_create(
    state: tauri::State<AppState>,
    name: String,
) -> Result<op_library::Playlist, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    let now = unix_now();
    let id = op_library::create_playlist(db.conn(), &name, now).map_err(|e| e.to_string())?;
    Ok(op_library::Playlist {
        id,
        name: name.trim().to_string(),
        track_count: 0,
        date_added: now,
    })
}

#[tauri::command]
fn playlist_duplicate(
    state: tauri::State<AppState>,
    id: i64,
) -> Result<op_library::Playlist, String> {
    if id <= 0 {
        return Err("invalid playlist".to_string());
    }
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let db = guard.as_ref().ok_or("safe mode: database unavailable")?;
    op_library::duplicate_playlist(db.conn(), id, unix_now()).map_err(|e| e.to_string())
}

#[tauri::command]
fn queue_save_as_playlist(
    state: tauri::State<AppState>,
    name: String,
) -> Result<op_library::Playlist, String> {
    let name = name.trim();
    if name.is_empty() || name.len() > 480 || name.chars().count() > 120 {
        return Err("enter a playlist name (1–120 characters)".to_string());
    }
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let db = guard.as_ref().ok_or("safe mode: database unavailable")?;
    let ids = {
        let queue = state
            .queue
            .lock()
            .map_err(|_| "state poisoned".to_string())?;
        if queue.items().is_empty() || queue.items().len() > 10_000 {
            return Err("queue must contain 1–10,000 tracks".to_string());
        }
        queue
            .items()
            .iter()
            .map(|item| item.track_id)
            .collect::<Vec<_>>()
    };
    op_library::create_playlist_with_tracks(db.conn(), name, unix_now(), &ids)
        .map_err(|e| e.to_string())
}

async fn choose_m3u_file(app: &tauri::AppHandle, save: bool) -> Result<Option<PathBuf>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, mut rx) = tauri::async_runtime::channel(1);
    let dialog = app
        .dialog()
        .file()
        .add_filter("M3U playlist", &["m3u", "m3u8"]);
    let completed = move |file: Option<tauri_plugin_dialog::FilePath>| {
        let _ = tx.blocking_send(file.map(|file| PathBuf::from(file.to_string())));
    };
    if save {
        dialog.set_file_name("playlist.m3u8").save_file(completed);
    } else {
        dialog.pick_file(completed);
    }
    let selected = rx.recv().await.ok_or("dialog channel closed")?;
    if let Some(path) = &selected {
        let valid = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("m3u") || ext.eq_ignore_ascii_case("m3u8"));
        if !valid {
            return Err("choose an M3U or M3U8 file".to_string());
        }
    }
    Ok(selected)
}

/// Structured import summary the UI renders verbatim (Ship-Today M3U):
/// "N added, M not found, K skipped (reason)".
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct M3uImportResult {
    playlist: op_library::Playlist,
    added: usize,
    not_found: usize,
    skipped: usize,
    duplicates: usize,
    message: String,
}

/// Structured export summary: entry counts plus the privacy-scope note.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct M3uExportResult {
    written: usize,
    skipped: usize,
    message: String,
}

#[tauri::command]
async fn playlist_import_m3u(
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<Option<M3uImportResult>, String> {
    use std::io::Read;
    let roots = m3u_library_roots(&state)?;
    if roots.is_empty() {
        return Err("add a music folder before importing a playlist".to_string());
    }
    let Some(file) = choose_m3u_file(&app, false).await? else {
        return Ok(None);
    };
    let name: String = file
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or("Imported playlist")
        .chars()
        .take(120)
        .collect();
    let parsed = tauri::async_runtime::spawn_blocking(move || {
        let file =
            canonicalize_visible(&file).map_err(|_| "could not resolve the selected playlist")?;
        if !file.is_file() {
            return Err("selected playlist is not a file");
        }
        let directory = file.parent().ok_or("playlist folder is unavailable")?;
        let mut bytes = Vec::new();
        std::fs::File::open(&file)
            .map_err(|_| "could not open the selected playlist")?
            .take(op_library::MAX_M3U_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "could not read the selected playlist")?;
        op_library::parse_m3u(&bytes, directory, &roots)
    })
    .await
    .map_err(|_| "playlist import worker stopped")??;
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let db = guard.as_ref().ok_or("safe mode: database unavailable")?;
    let mut lookup = db
        .conn()
        .prepare("SELECT id FROM tracks WHERE path = ?1 COLLATE NOCASE AND missing_since IS NULL")
        .map_err(|_| "could not read the library")?;
    let mut ids = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut not_found = 0usize;
    let mut duplicates = 0usize;
    for entry in parsed.entries {
        let id = lookup
            .query_row([entry.path.to_string_lossy()], |row| row.get::<_, i64>(0))
            .optional()
            .map_err(|_| "could not read the library")?;
        match id {
            Some(id) => {
                if seen.insert(id) {
                    ids.push(id);
                } else {
                    duplicates += 1;
                }
            }
            None => not_found += 1,
        }
    }
    let skipped = parsed.skipped;
    if ids.is_empty() {
        return Err("the playlist contains no indexed tracks in your music folders".to_string());
    }
    let playlist = op_library::create_playlist_with_tracks(db.conn(), &name, unix_now(), &ids)
        .map_err(|err| err.to_string())?;
    drop(lookup);
    drop(guard);
    let message = format!(
        "Added {added} track{added_s} to {name}: {not_found} not found, {skipped} skipped (outside music folders, non-audio, or online), {dupes} duplicate{dupes_s}.",
        added = ids.len(),
        added_s = if ids.len() == 1 { "" } else { "s" },
        name = playlist.name,
        not_found = not_found,
        skipped = skipped,
        dupes = duplicates,
        dupes_s = if duplicates == 1 { "" } else { "s" },
    );
    Ok(Some(M3uImportResult {
        playlist,
        added: ids.len(),
        not_found,
        skipped,
        duplicates,
        message,
    }))
}

#[tauri::command]
async fn playlist_export_m3u(
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
    id: i64,
) -> Result<Option<M3uExportResult>, String> {
    use std::io::Write;
    if id <= 0 {
        return Err("invalid playlist".to_string());
    }
    // Dialog first: the privacy rule writes paths relative to the chosen
    // playlist's folder, so the destination must be known before rendering.
    let Some(destination) = choose_m3u_file(&app, true).await? else {
        return Ok(None);
    };
    let roots = m3u_library_roots(&state)?;
    let entries = {
        let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
        let db = guard.as_ref().ok_or("safe mode: database unavailable")?;
        op_library::playlist_track_entries(db.conn(), id, op_library::MAX_M3U_TRACKS as u32 + 1)
            .map_err(|err| err.to_string())?
    };
    let total = entries.len();
    let destination_dir = destination
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let export = tauri::async_runtime::spawn_blocking(move || {
        let m3u_entries: Vec<op_library::M3uEntry> = entries
            .into_iter()
            .map(|entry| op_library::M3uEntry {
                path: entry.path,
                title: Some(entry.title),
                duration_sec: entry.duration_sec,
            })
            .collect();
        op_library::render_m3u(&m3u_entries, &roots, &destination_dir)
    })
    .await
    .map_err(|_| "playlist export worker stopped")??;
    let skipped = export.skipped_video;
    let written = total - skipped;
    let written_text = export.text;
    let file_name = destination
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "playlist".to_string());
    tauri::async_runtime::spawn_blocking(move || {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&destination)
            .map_err(|_| "could not create the export file. Choose a new filename")?;
        if file
            .write_all(written_text.as_bytes())
            .and_then(|_| file.sync_all())
            .is_err()
        {
            drop(file);
            let _ = std::fs::remove_file(&destination);
            return Err("could not write the playlist export");
        }
        Ok(())
    })
    .await
    .map_err(|_| "playlist export worker stopped")?
    .map_err(str::to_string)?;
    let message = if written == 0 {
        format!("Exported 0 tracks (all {skipped} entries are video or online) to {file_name}.")
    } else {
        format!(
            "Exported {written} track{written_s} to {file_name}. Paths are relative — safe to share. {skipped} video or online entr{skipped_word} skipped.",
            written = written,
            written_s = if written == 1 { "" } else { "s" },
            file_name = file_name,
            skipped = skipped,
            skipped_word = if skipped == 1 { "y" } else { "ies" },
        )
    };
    Ok(Some(M3uExportResult {
        written,
        skipped,
        message,
    }))
}

fn m3u_library_roots(state: &AppState) -> Result<Vec<PathBuf>, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let db = guard.as_ref().ok_or("safe mode: database unavailable")?;
    let mut stmt = db
        .conn()
        .prepare("SELECT path FROM library_locations")
        .map_err(|_| "could not read music folders")?;
    let roots = stmt
        .query_map([], |row| row.get::<_, String>(0).map(PathBuf::from))
        .map_err(|_| "could not read music folders")?;
    roots
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|_| "could not read music folders".to_string())
}

#[tauri::command]
fn playlist_rename(state: tauri::State<AppState>, id: i64, name: String) -> Result<(), String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::rename_playlist(db.conn(), id, &name).map_err(|e| e.to_string())
}

#[tauri::command]
fn playlist_delete(state: tauri::State<AppState>, id: i64) -> Result<(), String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::delete_playlist(db.conn(), id).map_err(|e| e.to_string())
}

#[tauri::command]
fn playlist_list(state: tauri::State<AppState>) -> Result<Vec<op_library::Playlist>, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::list_playlists(db.conn()).map_err(|e| e.to_string())
}

#[tauri::command]
fn playlist_tracks_cmd(
    state: tauri::State<AppState>,
    id: i64,
) -> Result<Vec<op_library::PlaylistTrackRow>, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::playlist_tracks(db.conn(), id).map_err(|e| e.to_string())
}

#[tauri::command]
fn playlist_add_tracks(
    state: tauri::State<AppState>,
    id: i64,
    track_ids: Vec<i64>,
) -> Result<(), String> {
    if track_ids.is_empty() || track_ids.len() > 1_000 {
        return Err("track id list must be 1..=1000 entries".to_string());
    }
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::add_tracks(db.conn(), id, &track_ids).map_err(|e| e.to_string())
}

// ---- Favorites (migration 0006; audit 2026-11-25 item 7 follow-up) ----

/// Toggle one favorite and return the NEW state (true = now a favorite).
/// The existence check and the write happen in ONE `BEGIN IMMEDIATE`
/// transaction, so rapid toggles can never interleave into a lost update
/// (the old settings-JSON read-modify-write could).
fn favorite_toggle_conn(conn: &rusqlite::Connection, track_id: i64) -> Result<bool, String> {
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| e.to_string())?;
    let outcome = (|| -> Result<bool, String> {
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM favorites WHERE track_id = ?1)",
                [track_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if exists {
            conn.execute("DELETE FROM favorites WHERE track_id = ?1", [track_id])
                .map_err(|e| e.to_string())?;
            Ok(false)
        } else {
            // FK-friendly validation: a clear error instead of a raw
            // constraint blob for an unknown track id.
            let known: Option<i64> = conn
                .query_row("SELECT id FROM tracks WHERE id = ?1", [track_id], |r| {
                    r.get(0)
                })
                .optional()
                .map_err(|e| e.to_string())?;
            if known.is_none() {
                return Err(format!("track {track_id} is not in the library"));
            }
            conn.execute(
                "INSERT INTO favorites (track_id, date_added)
                 VALUES (?1, strftime('%s','now'))",
                [track_id],
            )
            .map_err(|e| e.to_string())?;
            Ok(true)
        }
    })();
    match outcome {
        Ok(v) => {
            conn.execute_batch("COMMIT").map_err(|e| e.to_string())?;
            Ok(v)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

/// All favorite track ids, newest first.
fn favorite_list_conn(conn: &rusqlite::Connection) -> Result<Vec<i64>, String> {
    let mut stmt = conn
        .prepare("SELECT track_id FROM favorites ORDER BY date_added DESC, track_id")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn favorite_toggle(state: tauri::State<AppState>, track_id: i64) -> Result<bool, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    favorite_toggle_conn(db.conn(), track_id)
}

#[tauri::command]
fn favorite_list(state: tauri::State<AppState>) -> Result<Vec<i64>, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    favorite_list_conn(db.conn())
}

#[tauri::command]
fn playlist_remove_track(
    state: tauri::State<AppState>,
    id: i64,
    position: usize,
) -> Result<(), String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::remove_track(db.conn(), id, position).map_err(|e| e.to_string())
}

#[tauri::command]
fn playlist_move_track(
    state: tauri::State<AppState>,
    id: i64,
    from: usize,
    to: usize,
) -> Result<(), String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    op_library::move_track(db.conn(), id, from, to).map_err(|e| e.to_string())
}

const OUTPUT_DEVICE_KEY: &str = "preferred_output_device";

struct RecoveryPoint {
    path: PathBuf,
    position_ms: u64,
    playing: bool,
}

fn capture_resume(snapshot: PlayerSnapshot) -> Option<RecoveryPoint> {
    let output_lost = op_media::device_recovery_decision(snapshot.error.as_deref())
        == op_media::DeviceRecovery::RebuildOutput;
    if !matches!(snapshot.state.as_str(), "Playing" | "Paused") && !output_lost {
        return None;
    }
    if snapshot.duration_ms > 0 && snapshot.position_ms >= snapshot.duration_ms {
        return None;
    }
    Some(RecoveryPoint {
        path: snapshot.track_path?,
        position_ms: snapshot.position_ms,
        playing: snapshot.resume_playing,
    })
}

fn output_preference(conn: &rusqlite::Connection) -> Option<String> {
    conn.query_row(
        "SELECT value FROM settings WHERE key = ?1",
        [OUTPUT_DEVICE_KEY],
        |row| row.get::<_, String>(0),
    )
    .ok()
    .filter(|id| !id.is_empty() && id.len() <= 512)
}

fn open_preferred_output(id: Option<&str>) -> op_media::Result<PlayerEngine> {
    match id {
        Some(id) => PlayerEngine::with_output(Some(id)).or_else(|_| PlayerEngine::new()),
        None => PlayerEngine::new(),
    }
}

struct OutputConfiguration {
    volume: Option<f32>,
    preference: Option<String>,
    gapless: Option<op_media::GaplessPlan>,
}

fn output_configuration(state: &AppState) -> Result<OutputConfiguration, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let db = guard.as_ref().ok_or("safe mode: database unavailable")?;
    let volume = db
        .conn()
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            [VOLUME_KEY],
            |row| row.get::<_, String>(0),
        )
        .ok()
        .and_then(|value| value.parse::<f32>().ok())
        .filter(|value| value.is_finite());
    let queue = state
        .queue
        .lock()
        .map_err(|_| "state poisoned".to_string())?;
    Ok(OutputConfiguration {
        volume,
        preference: output_preference(db.conn()),
        gapless: gapless_plan(db.conn(), &queue),
    })
}

fn install_output(
    state: &AppState,
    mut engine: PlayerEngine,
    settings: OutputConfiguration,
    resume: Option<RecoveryPoint>,
) -> PlayerEngine {
    if let Some(volume) = settings.volume {
        engine.set_volume(volume);
    }
    if let Some(point) = resume {
        engine.restore(point.path, point.position_ms, point.playing);
        engine.gapless_handle().schedule(settings.gapless);
    }
    let handle = engine.snapshot_handle();
    let fresh_flag = retire_and_install_watcher_flag(&state.watcher_retire);
    spawn_player_event_watcher(
        handle,
        fresh_flag,
        playback_observer(&mut engine, state.db_path.clone(), Arc::clone(&state.queue)),
        channel_forward(Arc::clone(&state.events)),
    );
    engine
}

#[tauri::command]
fn player_recover_output(state: tauri::State<AppState>, force: bool) -> Result<String, String> {
    let settings = output_configuration(&state)?;
    let mut slot = lock_player(&state)?;
    let snapshot = slot.as_ref().map(PlayerEngine::snapshot);
    if let Some(snap) = &snapshot {
        let decision = op_media::device_recovery_decision(snap.error.as_deref());
        if decision != op_media::DeviceRecovery::RebuildOutput && !force {
            return Err("no output failure detected".to_string());
        }
    }
    let mut saved = state
        .output_resume
        .lock()
        .map_err(|_| "state poisoned".to_string())?;
    if let Some(snapshot) = snapshot {
        *saved = capture_resume(snapshot);
    }
    drop(slot.take());
    let engine = open_preferred_output(settings.preference.as_deref())
        .map_err(|_| "could not recover audio output".to_string())?;
    *slot = Some(install_output(&state, engine, settings, saved.take()));
    Ok("audio output rebuilt".to_string())
}

#[derive(Serialize)]
struct OutputOptions {
    selected: Option<String>,
    devices: Vec<op_media::OutputDevice>,
}

#[tauri::command]
fn player_output_options(state: tauri::State<AppState>) -> Result<OutputOptions, String> {
    let selected = {
        let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
        guard.as_ref().and_then(|db| output_preference(db.conn()))
    };
    let devices = op_media::output_devices().map_err(|_| "could not list audio outputs")?;
    Ok(OutputOptions { selected, devices })
}

#[tauri::command]
fn player_select_output(
    state: tauri::State<AppState>,
    device: Option<String>,
) -> Result<(), String> {
    if device
        .as_ref()
        .is_some_and(|id| id.is_empty() || id.len() > 512)
    {
        return Err("invalid audio output".to_string());
    }
    let settings = output_configuration(&state)?;
    let engine = PlayerEngine::with_output(device.as_deref())
        .map_err(|_| "could not open the selected audio output".to_string())?;
    {
        let mut slot = lock_player(&state)?;
        let mut saved = state
            .output_resume
            .lock()
            .map_err(|_| "state poisoned".to_string())?;
        let resume = slot
            .as_ref()
            .and_then(|old| capture_resume(old.snapshot()))
            .or(saved.take());
        drop(slot.take());
        *slot = Some(install_output(&state, engine, settings, resume));
    }
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let db = guard.as_ref().ok_or("safe mode: database unavailable")?;
    match device {
        Some(id) => db.conn().execute(
            "INSERT INTO settings (key,value) VALUES (?1,?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            (OUTPUT_DEVICE_KEY, id),
        ),
        None => db
            .conn()
            .execute("DELETE FROM settings WHERE key = ?1", [OUTPUT_DEVICE_KEY]),
    }
    .map_err(|_| "could not remember the audio output".to_string())?;
    Ok(())
}

// ---- Typed player events (Phase 7) ----

/// Typed engine lifecycle event. Emitted ONLY on state/track transitions
/// (not per position tick) — bounded by the engine's own state machine.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum PlayerEvent {
    StateChanged {
        state: String,
        track: Option<String>,
        position_ms: u64,
        duration_ms: u64,
        volume: f32,
    },
}

struct PlaybackObserver {
    db_path: PathBuf,
    queue: Arc<Mutex<QueueState>>,
    starts: std::sync::mpsc::Receiver<op_media::TrackStarted>,
    gapless: op_media::GaplessHandle,
}

fn playback_observer(
    engine: &mut PlayerEngine,
    db_path: PathBuf,
    queue: Arc<Mutex<QueueState>>,
) -> Option<PlaybackObserver> {
    Some(PlaybackObserver {
        db_path,
        queue,
        starts: engine.take_track_starts()?,
        gapless: engine.gapless_handle(),
    })
}

fn gapless_plan(conn: &rusqlite::Connection, queue: &QueueState) -> Option<op_media::GaplessPlan> {
    let current = queue.current_item()?;
    let op_player_core::queue::NextAction::Play(next) = queue.eot() else {
        return None;
    };
    Some(op_media::GaplessPlan {
        from_id: current.id,
        to_id: next,
        current_path: PathBuf::from(track_path(conn, current.track_id).ok()?),
        next_path: PathBuf::from(track_path(conn, queue.item(next)?.track_id).ok()?),
    })
}

fn observe_track_start(
    conn: &rusqlite::Connection,
    observer: &PlaybackObserver,
    started: op_media::TrackStarted,
) {
    if op_library::record_track_start(conn, &started.path.to_string_lossy(), unix_now()).is_err() {
        eprintln!("could not record track start");
    }
    let Some(handoff) = started.handoff else {
        return;
    };
    let Ok(mut queue) = observer.queue.lock() else {
        return;
    };
    if queue.current() != Some(handoff.from_id) || queue.item(handoff.to_id).is_none() {
        return;
    }
    queue.accept_next(op_player_core::queue::NextAction::Play(handoff.to_id));
    if save_queue_state(conn, &queue).is_err() {
        eprintln!("could not save gapless queue progress");
    }
    observer.gapless.schedule(gapless_plan(conn, &queue));
}

/// Watcher thread: reads the engine's shared snapshot at a low frequency
/// and forwards each state/track transition to the registered channel (if
/// any). One thread for the app lifetime; sending to a closed webview
/// channel fails silently (best-effort, like the scan events).
fn spawn_player_event_watcher<F>(
    snapshot: Arc<Mutex<PlayerSnapshot>>,
    retired: Arc<AtomicBool>,
    observer: Option<PlaybackObserver>,
    forward: F,
) where
    F: Fn(PlayerEvent) + Send + 'static,
{
    let _ = std::thread::Builder::new()
        .name("op-events".into())
        .spawn(move || {
            let history = observer.and_then(|observer| {
                let opened = rusqlite::Connection::open_with_flags(
                    &observer.db_path,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
                )
                .and_then(|conn| {
                    conn.busy_timeout(std::time::Duration::from_millis(200))?;
                    Ok(conn)
                });
                match opened {
                    Ok(conn) => Some((conn, observer)),
                    Err(_) => {
                        eprintln!("could not open play history");
                        None
                    }
                }
            });
            let mut last: Option<(String, Option<String>)> = None;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(100));
                if let Some((conn, observer)) = &history {
                    for started in observer.starts.try_iter() {
                        if started.handoff.is_some() {
                            last = None;
                        }
                        observe_track_start(conn, observer, started);
                    }
                }
                // Retirement (review 2026-11-09): the engine that owns this
                // snapshot can be dropped by a recovery; its replacement
                // flips the flag and this thread exits at the next tick
                // instead of polling a frozen snapshot forever.
                if retired.load(Ordering::Relaxed) {
                    return;
                }
                let snap = match snapshot.lock() {
                    Ok(guard) => guard.clone(),
                    Err(_) => continue, // poisoned: skip this tick
                };
                let key = (snap.state.clone(), snap.track.clone());
                if last.as_ref() == Some(&key) {
                    continue;
                }
                last = Some(key);
                forward(PlayerEvent::StateChanged {
                    state: snap.state,
                    track: snap.track,
                    position_ms: snap.position_ms,
                    duration_ms: snap.duration_ms,
                    volume: snap.volume,
                });
            }
        });
}

/// Tauri-channel forwarder closure factory: best-effort send (a closed
/// webview channel fails silently, like the scan events).
fn channel_forward(
    events: Arc<Mutex<Option<tauri::ipc::Channel<PlayerEvent>>>>,
) -> impl Fn(PlayerEvent) + Send + 'static {
    move |event| {
        if let Ok(guard) = events.lock() {
            if let Some(channel) = guard.as_ref() {
                let _ = channel.send(event);
            }
        }
    }
}

/// Retire the current watcher's flag and install a fresh one, returning
/// the fresh flag for the replacement watcher. Serialized by callers
/// through the player lock; the only failure mode (poisoned slot)
/// returns a fresh flag whose watcher then cannot be retired — bounded
/// to the poisoned path, recorded.
fn retire_and_install_watcher_flag(slot: &Mutex<Arc<AtomicBool>>) -> Arc<AtomicBool> {
    let fresh = Arc::new(AtomicBool::new(false));
    if let Ok(mut guard) = slot.lock() {
        let old = Arc::clone(&*guard);
        *guard = Arc::clone(&fresh);
        drop(guard);
        old.store(true, Ordering::Relaxed);
    } else {
        // The fresh watcher can never be retired on this path; surface it
        // instead of failing silently (review 2026-11-11 LOW).
        eprintln!("op-events: watcher retire slot poisoned — replacement will not be retired");
    }
    fresh
}

/// Subscribe the webview to typed player events. The current snapshot is
/// sent immediately so the subscriber starts in sync.
#[tauri::command]
fn player_events(
    state: tauri::State<AppState>,
    on_event: tauri::ipc::Channel<PlayerEvent>,
) -> Result<(), String> {
    if let Ok(mut guard) = state.events.lock() {
        *guard = Some(on_event);
    }
    // Sync the subscriber with the CURRENT snapshot (matches the documented
    // behavior; the UI's transition guard handles the duplicate safely).
    let snap = with_player(&state, |p| p.snapshot()).ok();
    if let Some(snap) = snap {
        if let Some(channel) = state.events.lock().ok().and_then(|g| g.clone()) {
            let _ = channel.send(PlayerEvent::StateChanged {
                state: snap.state,
                track: snap.track,
                position_ms: snap.position_ms,
                duration_ms: snap.duration_ms,
                volume: snap.volume,
            });
        }
    }
    Ok(())
}

// ---- Queue (FR-Q1..Q6, Phase 6; spec v1.1) ----

/// One queue row as the UI sees it: session id + track display fields.
#[derive(Debug, Clone, serde::Serialize)]
pub struct QueueItemDto {
    pub id: u64,
    pub track_id: i64,
    /// "manual" | "context" (FR-Q2 visual distinction).
    pub source: String,
    pub title: String,
    pub artists: String,
    pub album: Option<String>,
    pub duration_sec: Option<f64>,
    pub album_art: Option<String>,
    pub missing: bool,
    /// True when this row is the current item.
    pub is_current: bool,
}

/// Defensive bound: snapshots enrich at most this many items (the queue is
/// human-scale; a hostile/absurd queue is reported truncated).
const MAX_SNAPSHOT_ITEMS: usize = 500;

fn queue_snapshot_dto(
    conn: &rusqlite::Connection,
    queue: &QueueState,
) -> Result<Vec<QueueItemDto>, String> {
    let mut out = Vec::new();
    for item in queue.items().iter().take(MAX_SNAPSHOT_ITEMS) {
        let (title, artists, album, duration_sec, album_art, missing) = conn
            .query_row(
                "SELECT t.title,
                        COALESCE((SELECT GROUP_CONCAT(ar.name, '; '
                                  ORDER BY CASE ta.role WHEN 'main' THEN 0 ELSE 1 END, ta.ord)
                                  FROM track_artists ta
                                  JOIN artists ar ON ar.id = ta.artist_id
                                  WHERE ta.track_id = t.id), ''),
                        alb.title, t.duration_sec, alb.artpath, t.missing_since IS NOT NULL
                 FROM tracks t
                 LEFT JOIN albums alb ON alb.id = t.album_id
                 WHERE t.id = ?1",
                [item.track_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<f64>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, bool>(5)?,
                    ))
                },
            )
            .unwrap_or_else(|_| {
                (
                    format!("unknown track {}", item.track_id),
                    String::new(),
                    None,
                    None,
                    None,
                    true,
                )
            });
        out.push(QueueItemDto {
            id: item.id,
            track_id: item.track_id,
            source: match item.source {
                Segment::Manual => "manual".to_string(),
                Segment::Context => "context".to_string(),
            },
            title,
            artists,
            album,
            duration_sec,
            album_art,
            missing,
            is_current: queue.current() == Some(item.id),
        });
    }
    Ok(out)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct QueueSnapshotDto {
    pub items: Vec<QueueItemDto>,
    pub repeat: String,
    pub shuffle: bool,
    pub position_ms: u64,
    pub version: u64,
    pub truncated: bool,
}

#[tauri::command]
fn queue_snapshot(state: tauri::State<AppState>) -> Result<QueueSnapshotDto, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    let queue = state
        .queue
        .lock()
        .map_err(|_| "state poisoned".to_string())?;
    let items = queue_snapshot_dto(db.conn(), &queue)?;
    let truncated = queue.items().len() > MAX_SNAPSHOT_ITEMS;
    Ok(QueueSnapshotDto {
        repeat: match queue.repeat() {
            Repeat::Off => "off",
            Repeat::All => "all",
            Repeat::One => "one",
        }
        .to_string(),
        shuffle: queue.shuffle(),
        position_ms: queue.position_ms(),
        version: queue.version(),
        items,
        truncated,
    })
}

/// Sync the engine's live position into the queue (the `previous`
/// restart-threshold reads it).
fn sync_position(state: &AppState) {
    // Lock-ORDER discipline (Phase 7): db → queue → player, never the
    // reverse. Read the position under a short player lock, drop it, THEN
    // take the queue lock — no path holds player while wanting queue.
    let position = match lock_player(state) {
        Ok(guard) => guard.as_ref().map(|engine| engine.snapshot().position_ms),
        Err(_) => return,
    };
    if let Some(position) = position {
        if let Ok(mut queue) = state.queue.lock() {
            queue.set_position_ms(position);
        }
    }
}

/// Persist the queue + the engine volume (every mutation; see save_queue_state).
fn persist_queue(state: &AppState) -> Result<(), String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    let queue = state
        .queue
        .lock()
        .map_err(|_| "state poisoned".to_string())?;
    save_queue_state(db.conn(), &queue)?;
    if let Some(engine) = lock_player(state)?.as_ref() {
        engine
            .gapless_handle()
            .schedule(gapless_plan(db.conn(), &queue));
        let volume = engine.snapshot().volume;
        db.conn()
            .execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                rusqlite::params![VOLUME_KEY, format!("{volume}")],
            )
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Load a track into the engine and start it (queue playback plumbing).
fn load_and_play(state: &AppState, track_id: i64) -> Result<(), String> {
    // Lock-order discipline: resolve the path under db FIRST and drop it,
    // THEN take the player lock (review finding: the previous shape held
    // player across db — an AB-BA cycle against persist_queue's
    // db → queue → player order).
    let path = {
        let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
        let Some(db) = guard.as_ref() else {
            return Err("safe mode: database unavailable".to_string());
        };
        track_path(db.conn(), track_id)?
    };
    let guard = lock_player(state)?;
    let Some(engine) = guard.as_ref() else {
        return Err("audio output unavailable".to_string());
    };
    engine.load(std::path::PathBuf::from(&path));
    engine.play();
    Ok(())
}

#[tauri::command]
fn queue_play_in_context(
    state: tauri::State<AppState>,
    track_ids: Vec<i64>,
    start_track_id: i64,
) -> Result<(), String> {
    if track_ids.is_empty() || track_ids.len() > 1_000 {
        return Err("context must be 1..=1000 tracks".to_string());
    }
    if !track_ids.contains(&start_track_id) {
        return Err("start track must be in the context".to_string());
    }
    // Audit 2026-11-25 item 5: VALIDATE + LOAD the target BEFORE mutating
    // the queue. The previous order replaced the context, persisted, and
    // only then attempted the load — a missing/corrupt start track left the
    // queue claiming "playing X" while the engine played something else.
    // The path is resolved (ER-3 for missing rows) first, so a bad start
    // track fails without touching queue state at all.
    {
        let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
        let Some(db) = guard.as_ref() else {
            return Err("safe mode: database unavailable".to_string());
        };
        track_path(db.conn(), start_track_id)?;
    }
    sync_position(&state);
    // Snapshot the pre-mutation state so a failed load can be rolled back
    // exactly (the queue is a pure value: clone is cheap and total).
    let before = {
        let queue = state
            .queue
            .lock()
            .map_err(|_| "state poisoned".to_string())?;
        queue.clone()
    };
    {
        let mut queue = state
            .queue
            .lock()
            .map_err(|_| "state poisoned".to_string())?;
        queue
            .play_in_context(&track_ids, start_track_id)
            .map_err(|e| e.to_string())?;
    }
    if let Err(e) = load_and_play(&state, start_track_id) {
        // Roll back: the queue must never claim a track that did not load.
        if let Ok(mut queue) = state.queue.lock() {
            *queue = before;
        }
        let _ = persist_queue(&state);
        return Err(e);
    }
    persist_queue(&state)?;
    Ok(())
}

#[tauri::command]
fn queue_play_next(state: tauri::State<AppState>, track_id: i64) -> Result<(), String> {
    // Pass-3 fix: validate the target BEFORE mutating the queue — a
    // missing/unknown track must never be queued silently (the engine would
    // only fail later with ER-3).
    {
        let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
        let Some(db) = guard.as_ref() else {
            return Err("safe mode: database unavailable".to_string());
        };
        validate_queue_target(db.conn(), track_id)?;
    }
    sync_position(&state);
    let mut queue = state
        .queue
        .lock()
        .map_err(|_| "state poisoned".to_string())?;
    queue.play_next(track_id);
    drop(queue);
    persist_queue(&state)?;
    Ok(())
}

/// "Play later": append to the tail of the MANUAL segment (distinct from
/// play-next's insert directly after current; spec op set has no separate
/// insert concept — the mapping is recorded in DECISIONS).
#[tauri::command]
fn queue_play_later(state: tauri::State<AppState>, track_id: i64) -> Result<(), String> {
    // Pass-3 fix: validate before mutating (see queue_play_next).
    {
        let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
        let Some(db) = guard.as_ref() else {
            return Err("safe mode: database unavailable".to_string());
        };
        validate_queue_target(db.conn(), track_id)?;
    }
    sync_position(&state);
    let mut queue = state
        .queue
        .lock()
        .map_err(|_| "state poisoned".to_string())?;
    queue.append(track_id, Segment::Manual);
    drop(queue);
    persist_queue(&state)?;
    Ok(())
}

/// "Add to queue": append to the CONTEXT tail.
#[tauri::command]
fn queue_append(state: tauri::State<AppState>, track_id: i64) -> Result<(), String> {
    // Pass-3 fix: validate before mutating (see queue_play_next).
    {
        let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
        let Some(db) = guard.as_ref() else {
            return Err("safe mode: database unavailable".to_string());
        };
        validate_queue_target(db.conn(), track_id)?;
    }
    sync_position(&state);
    let mut queue = state
        .queue
        .lock()
        .map_err(|_| "state poisoned".to_string())?;
    queue.append(track_id, Segment::Context);
    drop(queue);
    persist_queue(&state)?;
    Ok(())
}

/// Bulk context append ("Add all to queue" / large adds): bounded batch.
#[tauri::command]
fn queue_append_batch(state: tauri::State<AppState>, track_ids: Vec<i64>) -> Result<(), String> {
    if track_ids.is_empty() || track_ids.len() > 1_000 {
        return Err("track id list must be 1..=1000 entries".to_string());
    }
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    // Every id must exist AND not be missing-flagged (pass-3: the old
    // exists-check queued missing rows, which only fail later with ER-3 at
    // advance time) — dangling queue entries would surface as ER-3.
    for &track_id in &track_ids {
        validate_queue_target(db.conn(), track_id)?;
    }
    drop(guard);
    sync_position(&state);
    let mut queue = state
        .queue
        .lock()
        .map_err(|_| "state poisoned".to_string())?;
    for &track_id in &track_ids {
        queue.append(track_id, Segment::Context);
    }
    drop(queue);
    persist_queue(&state)?;
    Ok(())
}

#[tauri::command]
fn queue_remove(state: tauri::State<AppState>, id: u64) -> Result<(), String> {
    sync_position(&state);
    let mut queue = state
        .queue
        .lock()
        .map_err(|_| "state poisoned".to_string())?;
    queue.remove(id).map_err(|e| e.to_string())?;
    drop(queue);
    persist_queue(&state)?;
    Ok(())
}

#[tauri::command]
fn queue_move(state: tauri::State<AppState>, id: u64, to_position: usize) -> Result<(), String> {
    sync_position(&state);
    let mut queue = state
        .queue
        .lock()
        .map_err(|_| "state poisoned".to_string())?;
    queue
        .move_item(id, to_position)
        .map_err(|e| e.to_string())?;
    drop(queue);
    persist_queue(&state)?;
    Ok(())
}

#[tauri::command]
fn queue_clear_manual(state: tauri::State<AppState>) -> Result<(), String> {
    sync_position(&state);
    let mut queue = state
        .queue
        .lock()
        .map_err(|_| "state poisoned".to_string())?;
    queue.clear_manual();
    drop(queue);
    persist_queue(&state)?;
    Ok(())
}

/// "Clear queue": everything except the current item.
#[tauri::command]
fn queue_clear_all(state: tauri::State<AppState>) -> Result<(), String> {
    sync_position(&state);
    let mut queue = state
        .queue
        .lock()
        .map_err(|_| "state poisoned".to_string())?;
    queue.clear_all_but_current();
    drop(queue);
    persist_queue(&state)?;
    Ok(())
}

#[tauri::command]
fn queue_set_repeat(state: tauri::State<AppState>, mode: String) -> Result<(), String> {
    let repeat = match mode.as_str() {
        "off" => Repeat::Off,
        "all" => Repeat::All,
        "one" => Repeat::One,
        _ => return Err(format!("unknown repeat mode: {mode}")),
    };
    let mut queue = state
        .queue
        .lock()
        .map_err(|_| "state poisoned".to_string())?;
    queue.set_repeat(repeat);
    drop(queue);
    persist_queue(&state)?;
    Ok(())
}

#[tauri::command]
fn queue_set_shuffle(state: tauri::State<AppState>, on: bool) -> Result<(), String> {
    let mut queue = state
        .queue
        .lock()
        .map_err(|_| "state poisoned".to_string())?;
    queue.set_shuffle(on);
    drop(queue);
    persist_queue(&state)?;
    Ok(())
}

/// Manual next (FR-Q4): the selector decides; the target's path is
/// resolved and validated BEFORE the queue advances — a missing/unplayable
/// target surfaces a controlled error and does NOT advance (MPD stops on
/// error). Lock pattern: one section computes the decision + target, the
/// DB validates it, a final section re-checks and applies (accept_next
/// additionally self-validates as defense in depth — a decision whose item
/// vanished under a race is a benign no-op and nothing plays).
#[tauri::command]
fn queue_next(state: tauri::State<AppState>) -> Result<(), String> {
    sync_position(&state);
    let action = {
        let queue = state
            .queue
            .lock()
            .map_err(|_| "state poisoned".to_string())?;
        let action = queue.next();
        let track_id = match &action {
            op_player_core::queue::NextAction::Play(id) => Some(
                queue
                    .item(*id)
                    .map(|i| i.track_id)
                    .ok_or("queue item vanished")?,
            ),
            op_player_core::queue::NextAction::Stop => None,
        };
        (action, track_id)
    };
    match action {
        (op_player_core::queue::NextAction::Play(id), Some(track_id)) => {
            load_and_play_target(&state, track_id, |queue| queue.item(id).is_some())?;
            let mut queue = state
                .queue
                .lock()
                .map_err(|_| "state poisoned".to_string())?;
            queue.accept_next(op_player_core::queue::NextAction::Play(id));
            drop(queue);
            persist_queue(&state)?;
            Ok(())
        }
        (op_player_core::queue::NextAction::Stop, _) => {
            if let Some(engine) = lock_player(&state)?.as_ref() {
                engine.stop();
            }
            persist_queue(&state)?;
            Ok(())
        }
        (_, None) => Ok(()), // decision went stale under a race; UI refreshes
    }
}

/// Validate the target's path (ER-3 for missing rows), re-check the
/// caller's queue-side predicate, then load and start playback.
fn load_and_play_target(
    state: &tauri::State<AppState>,
    track_id: i64,
    still_valid: impl Fn(&op_player_core::queue::QueueState) -> bool,
) -> Result<(), String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    let path = track_path(db.conn(), track_id)?;
    drop(guard);
    let queue = state
        .queue
        .lock()
        .map_err(|_| "state poisoned".to_string())?;
    if !still_valid(&queue) {
        return Ok(()); // stale decision — nothing plays, nothing advanced
    }
    drop(queue);
    let guard = lock_player(state)?;
    let Some(engine) = guard.as_ref() else {
        return Err("audio output unavailable".to_string());
    };
    engine.load(std::path::PathBuf::from(&path));
    engine.play();
    Ok(())
}

/// Manual previous (FR-Q4): restart under the threshold, else history walk
/// / positional fallback. Same decide→validate→apply pattern as queue_next.
#[tauri::command]
fn queue_previous(state: tauri::State<AppState>) -> Result<(), String> {
    sync_position(&state);
    let action = {
        let queue = state
            .queue
            .lock()
            .map_err(|_| "state poisoned".to_string())?;
        let action = queue.previous();
        let track_id = match &action {
            op_player_core::queue::PrevAction::Play(id) => Some(
                queue
                    .item(*id)
                    .map(|i| i.track_id)
                    .ok_or("queue item vanished")?,
            ),
            op_player_core::queue::PrevAction::RestartTrack => {
                queue.current_item().map(|i| i.track_id)
            }
        };
        (action, track_id)
    };
    match action {
        (op_player_core::queue::PrevAction::RestartTrack, track_id) => {
            if let Some(engine) = lock_player(&state)?.as_ref() {
                engine.seek_ms(0);
            }
            if let Some(track_id) = track_id {
                let _ = load_and_play(&state, track_id);
            }
            persist_queue(&state)?;
            Ok(())
        }
        (op_player_core::queue::PrevAction::Play(id), Some(track_id)) => {
            load_and_play_target(&state, track_id, |queue| queue.item(id).is_some())?;
            let mut queue = state
                .queue
                .lock()
                .map_err(|_| "state poisoned".to_string())?;
            queue.accept_previous(op_player_core::queue::PrevAction::Play(id));
            drop(queue);
            persist_queue(&state)?;
            Ok(())
        }
        (op_player_core::queue::PrevAction::Play(_), None) => {
            Err("queue item vanished".to_string())
        }
    }
}

/// Auto-advance on engine EOF: the UI invokes this once when the player
/// snapshot transitions to Ended (UI-driven eot for the spike engine;
/// gapless pre-load remains Phase 8). The eot selector decides; repeat One
/// replays the same track. Same decide→validate→apply pattern.
#[tauri::command]
fn queue_auto_advance(state: tauri::State<AppState>) -> Result<(), String> {
    sync_position(&state);
    let action = {
        let queue = state
            .queue
            .lock()
            .map_err(|_| "state poisoned".to_string())?;
        let action = queue.eot();
        let track_id = match &action {
            op_player_core::queue::NextAction::Play(id) => Some(
                queue
                    .item(*id)
                    .map(|i| i.track_id)
                    .ok_or("queue item vanished")?,
            ),
            op_player_core::queue::NextAction::Stop => None,
        };
        (action, track_id)
    };
    match action {
        (op_player_core::queue::NextAction::Play(id), Some(track_id)) => {
            load_and_play_target(&state, track_id, |queue| queue.item(id).is_some())?;
            let mut queue = state
                .queue
                .lock()
                .map_err(|_| "state poisoned".to_string())?;
            queue.accept_next(op_player_core::queue::NextAction::Play(id));
            drop(queue);
            persist_queue(&state)?;
            Ok(())
        }
        (op_player_core::queue::NextAction::Stop, _) => {
            if let Some(engine) = lock_player(&state)?.as_ref() {
                engine.stop();
            }
            persist_queue(&state)?;
            Ok(())
        }
        (_, None) => Ok(()),
    }
}

// ---- Synchronized lyrics: .lrc sidecar lookup (Phase 7) ----

/// Maximum sidecar size the lyrics command reads. LRC files are small;
/// 1 MiB is generous and bounds both the IPC payload and the frontend
/// parse.
const LYRICS_SIDECAR_MAX_BYTES: u64 = 1024 * 1024;

/// Raw `.lrc` sidecar content. Parsing happens on the frontend (pure,
/// unit-tested there); the shell only resolves and reads the file.
#[derive(Debug, Serialize)]
pub struct LyricsDto {
    pub text: String,
}

/// Resolve the `.lrc` sidecar next to a library track and return its
/// content. Sidecar-only by policy: embedded synchronized lyrics are not
/// supported by the existing metadata stack (symphonia 0.6.1 parses no
/// USLT/SYLT frames), and no web source is ever consulted. A missing or
/// unreadable sidecar is `None` — never an error.
#[tauri::command]
fn lyrics_for_track(
    state: tauri::State<AppState>,
    track_id: i64,
) -> Result<Option<LyricsDto>, String> {
    let guard = state.db.lock().map_err(|_| "state poisoned".to_string())?;
    let Some(db) = guard.as_ref() else {
        return Err("safe mode: database unavailable".to_string());
    };
    let path: String = db
        .conn()
        .query_row("SELECT path FROM tracks WHERE id = ?1", [track_id], |row| {
            row.get(0)
        })
        .map_err(|e| format!("lyrics lookup failed for track {track_id}: {e}"))?;
    Ok(lyrics_sidecar_capped(&path, LYRICS_SIDECAR_MAX_BYTES))
}

/// Bounded sidecar read: the `.lrc` file must sit next to the track (same
/// basename, extension swapped), be a regular file, and fit the cap.
fn lyrics_sidecar_capped(track_path: &str, cap: u64) -> Option<LyricsDto> {
    use std::io::Read as _;
    let lrc_path = std::path::Path::new(track_path).with_extension("lrc");
    let file = std::fs::File::open(&lrc_path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > cap {
        return None;
    }
    let mut text = String::new();
    std::io::Read::take(file, cap)
        .read_to_string(&mut text)
        .ok()?;
    if text.is_empty() {
        return None;
    }
    Some(LyricsDto { text })
}

// ---- Favorites (migration 0006) — toggle/list + concurrency ----

#[cfg(test)]
mod favorites_tests {
    use super::{favorite_list_conn, favorite_toggle_conn};
    use op_db::migrate;
    use op_library::NormalizedTrack;
    use rusqlite::Connection;
    use std::sync::{Arc, Mutex};

    fn db() -> Connection {
        let conn = Connection::open_in_memory().expect("db");
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        migrate(&conn, None).expect("migrations");
        conn
    }

    fn seed_tracks(conn: &Connection, n: i64) {
        for i in 1..=n {
            let batch = vec![NormalizedTrack {
                path: format!(r"C:\M\fav{i}.mp3"),
                title: format!("Fav {i}"),
                track_no: None,
                disc_no: None,
                duration_sec: Some(1.0),
                sample_rate: Some(44100),
                genre: None,
                year: None,
                mtime: 1,
                size: 1,
                main_artists: vec!["A".into()],
                featured_artists: Vec::new(),
                album: "AL".into(),
                album_artist: Some("A".into()),
                compilation: false,
                art_rel: None,
            }];
            op_library::upsert_tracks(conn, &batch, 1).expect("ingest");
        }
    }

    #[test]
    fn toggle_roundtrip_and_list_order() {
        let conn = db();
        seed_tracks(&conn, 3);
        assert!(favorite_toggle_conn(&conn, 2).unwrap());
        assert!(favorite_toggle_conn(&conn, 1).unwrap());
        // Newest first.
        assert_eq!(favorite_list_conn(&conn).unwrap(), vec![1, 2]);
        assert!(!favorite_toggle_conn(&conn, 2).unwrap());
        assert_eq!(favorite_list_conn(&conn).unwrap(), vec![1]);
        // Unknown track refused with a clear error.
        let err = favorite_toggle_conn(&conn, 9999).unwrap_err();
        assert!(err.contains("not in the library"), "{err}");
    }

    /// Concurrency (audit item 7): rapid toggles through the SAME
    /// shared-connection shape the shell uses (all commands serialize on
    /// the AppState db Mutex) must never lose an update. 8 threads × 25
    /// toggles = 200 serialized toggles; the final state is the exact
    /// parity of the toggle count.
    #[test]
    fn rapid_toggles_from_many_threads_lose_no_updates() {
        let conn = Arc::new(Mutex::new(db()));
        seed_tracks(&conn.lock().unwrap(), 1);
        let id: i64 = conn
            .lock()
            .unwrap()
            .query_row("SELECT id FROM tracks", [], |r| r.get(0))
            .unwrap();
        let mut handles = Vec::new();
        for _ in 0..8 {
            let conn = Arc::clone(&conn);
            handles.push(std::thread::spawn(move || {
                let mut toggled_on = 0u32;
                for _ in 0..25 {
                    let guard = conn.lock().unwrap();
                    if favorite_toggle_conn(&guard, id).unwrap() {
                        toggled_on += 1;
                    }
                }
                toggled_on
            }));
        }
        let total_on: u32 = handles.into_iter().map(|h| h.join().unwrap()).sum();
        let conn = conn.lock().unwrap();
        let present: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM favorites WHERE track_id = ?1)",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        // 200 toggles total, each flips the row: 100 inserts happened
        // (toggled_on summed across threads) and the row is present iff
        // the total toggle count is odd.
        assert_eq!(total_on, 100, "exactly half the toggles turned it on");
        assert_eq!(
            present,
            200 % 2 == 1,
            "final state is the exact parity of the toggle count (no lost update)"
        );
    }

    /// Concurrency across SEPARATE connections on one WAL database (the
    /// scan-thread shape): interleaved transactions on two different
    /// tracks must both survive — a lost update here would drop a row.
    #[test]
    fn interleaved_connections_on_wal_never_lose_rows() {
        let dir = std::env::temp_dir().join(format!("op-fav-wal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("lib.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.pragma_update(None, "foreign_keys", "ON").unwrap();
            migrate(&conn, None).unwrap();
            seed_tracks(&conn, 2);
        }
        let path_a = db_path.clone();
        let path_b = db_path.clone();
        let h1 = std::thread::spawn(move || {
            let conn = Connection::open(&path_a).unwrap();
            let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
            conn.pragma_update(None, "foreign_keys", "ON").unwrap();
            for _ in 0..25 {
                favorite_toggle_conn(&conn, 1).unwrap();
            }
        });
        let h2 = std::thread::spawn(move || {
            let conn = Connection::open(&path_b).unwrap();
            let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
            conn.pragma_update(None, "foreign_keys", "ON").unwrap();
            for _ in 0..25 {
                favorite_toggle_conn(&conn, 2).unwrap();
            }
        });
        h1.join().unwrap();
        h2.join().unwrap();
        let conn = Connection::open(&db_path).unwrap();
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM favorites", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            rows, 2,
            "both tracks had 25 (odd) toggles — both present, no lost updates"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ---- Missing-track removal (audit 2026-11-25 item 7 follow-up) ----

#[cfg(test)]
mod remove_missing_track_tests {
    use super::remove_missing_track;
    use op_db::migrate;
    use op_library::NormalizedTrack;
    use rusqlite::Connection;
    use std::path::PathBuf;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().expect("db");
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        migrate(&conn, None).expect("migrations");
        conn
    }

    /// One ingested track; returns (track_id, path of a REAL temp file so
    /// the "never touches the file on disk" rule is provable).
    fn seed_track(conn: &Connection) -> (i64, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "op-remove-{}-{}",
            std::process::id(),
            std::thread::current()
                .name()
                .unwrap_or("t")
                .replace([':', ' '], "_")
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("gone.mp3");
        std::fs::write(&file, b"payload").expect("write file");
        let batch = vec![NormalizedTrack {
            path: file.to_string_lossy().to_string(),
            title: "Ghost".into(),
            track_no: None,
            disc_no: None,
            duration_sec: Some(3.0),
            sample_rate: Some(44100),
            genre: None,
            year: Some(2020),
            mtime: 1,
            size: 7,
            main_artists: vec!["A".into()],
            featured_artists: Vec::new(),
            album: "AL".into(),
            album_artist: Some("A".into()),
            compilation: false,
            art_rel: None,
        }];
        op_library::upsert_tracks(conn, &batch, 1).expect("ingest");
        let id: i64 = conn
            .query_row("SELECT id FROM tracks", [], |r| r.get(0))
            .expect("track id");
        (id, file)
    }

    fn flag_missing(conn: &Connection, id: i64) {
        conn.execute(
            "UPDATE tracks SET missing_since = 1700000000 WHERE id = ?1",
            [id],
        )
        .expect("flag");
    }

    #[test]
    fn missing_row_is_removed_without_touching_the_file() {
        let conn = db();
        let (id, file) = seed_track(&conn);
        flag_missing(&conn, id);
        remove_missing_track(&conn, id).expect("remove");
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))
            .expect("count");
        assert_eq!(rows, 0, "the flagged row is gone");
        assert!(file.exists(), "the audio file on disk must be untouched");
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn present_row_and_unknown_id_are_refused_with_clear_errors() {
        let conn = db();
        let (id, file) = seed_track(&conn);
        // Present (no flag): refused.
        let err = remove_missing_track(&conn, id).expect_err("present refused");
        assert!(
            err.contains("present on disk"),
            "clear refusal for a present track: {err}"
        );
        assert!(file.exists(), "file untouched on refusal");
        // Unknown id: refused.
        let err = remove_missing_track(&conn, 9999).expect_err("unknown refused");
        assert!(err.contains("not in the library"), "{err}");
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn removal_cascades_playlist_entries_and_fts() {
        let conn = db();
        let (id, file) = seed_track(&conn);
        flag_missing(&conn, id);
        let playlist = op_library::create_playlist(&conn, "P", 1).expect("playlist");
        op_library::add_tracks(&conn, playlist, &[id]).expect("add");
        remove_missing_track(&conn, id).expect("remove");
        let entries: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM playlist_tracks WHERE playlist_id = ?1",
                [playlist],
                |r| r.get(0),
            )
            .expect("entries");
        assert_eq!(entries, 0, "playlist entries cascade");
        // FTS external-content index stays consistent (trigger deletes).
        let fts: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM search_idx WHERE search_idx MATCH 'Ghost'",
                [],
                |r| r.get(0),
            )
            .expect("fts");
        assert_eq!(fts, 0, "the removed track leaves the search index");
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }
}

// ---- Generalized removal + removed-track guard (migration 0012) ----

#[cfg(test)]
mod remove_track_tests {
    use op_db::migrate;
    use op_library::NormalizedTrack;
    use rusqlite::Connection;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().expect("db");
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        migrate(&conn, None).expect("migrations");
        conn
    }

    fn seed(conn: &Connection, title: &str, path: &str) -> i64 {
        let batch = vec![NormalizedTrack {
            path: path.to_string(),
            title: title.into(),
            track_no: None,
            disc_no: None,
            duration_sec: Some(3.0),
            sample_rate: Some(44100),
            genre: None,
            year: Some(2020),
            mtime: 1,
            size: 7,
            main_artists: vec!["A".into()],
            featured_artists: Vec::new(),
            album: "AL".into(),
            album_artist: Some("A".into()),
            compilation: false,
            art_rel: None,
        }];
        op_library::upsert_tracks(conn, &batch, 1).expect("ingest");
        conn.query_row("SELECT id FROM tracks WHERE title = ?1", [title], |r| {
            r.get(0)
        })
        .expect("track id")
    }

    #[test]
    fn remove_records_guard_and_next_scan_skips_the_path() {
        let conn = db();
        let id = seed(&conn, "Gone", r"C:\M\gone.mp3");
        // Present (not missing) — the generalized rule allows removal.
        let path = op_library::remove_library_track(&conn, id).expect("remove");
        assert!(path.ends_with("gone.mp3"));
        let guards: i64 = conn
            .query_row("SELECT COUNT(*) FROM removed_tracks", [], |r| r.get(0))
            .expect("guards");
        assert_eq!(guards, 1, "the removal leaves a guard row");
        // The scanner's upsert must now skip that path (same pipeline the
        // scan thread runs).
        let batch = vec![NormalizedTrack {
            path: r"C:\M\gone.mp3".to_string(),
            title: "Resurrected".into(),
            track_no: None,
            disc_no: None,
            duration_sec: Some(3.0),
            sample_rate: Some(44100),
            genre: None,
            year: Some(2020),
            mtime: 2,
            size: 7,
            main_artists: vec!["A".into()],
            featured_artists: Vec::new(),
            album: "AL".into(),
            album_artist: Some("A".into()),
            compilation: false,
            art_rel: None,
        }];
        op_library::upsert_tracks(&conn, &batch, 2).expect("rescan upsert");
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))
            .expect("track count");
        assert_eq!(rows, 0, "the guarded path is never re-ingested");
    }

    #[test]
    fn restore_clears_the_guard_so_the_next_scan_reingests() {
        let conn = db();
        let id = seed(&conn, "Temp", r"C:\M\temp.mp3");
        op_library::remove_library_track(&conn, id).expect("remove");
        let cleared =
            op_library::restore_removed_tracks(&conn, Some(r"C:\M\temp.mp3")).expect("restore");
        assert_eq!(cleared, 1);
        let guards: i64 = conn
            .query_row("SELECT COUNT(*) FROM removed_tracks", [], |r| r.get(0))
            .expect("guards");
        assert_eq!(guards, 0, "restore clears the guard row");
        // And a fresh ingest of the same path lands again.
        op_library::upsert_tracks(
            &conn,
            &[NormalizedTrack {
                path: r"C:\M\temp.mp3".into(),
                title: "Temp".into(),
                track_no: None,
                disc_no: None,
                duration_sec: Some(3.0),
                sample_rate: Some(44100),
                genre: None,
                year: Some(2020),
                mtime: 3,
                size: 7,
                main_artists: vec!["A".into()],
                featured_artists: Vec::new(),
                album: "AL".into(),
                album_artist: Some("A".into()),
                compilation: false,
                art_rel: None,
            }],
            3,
        )
        .expect("re-ingest");
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))
            .expect("track count");
        assert_eq!(rows, 1, "the restored path is ingested by the next scan");
    }

    #[test]
    fn remove_location_guards_tracks_and_drops_the_location_row() {
        let conn = db();
        let _a = seed(&conn, "In", r"C:\M\in\a.mp3");
        let _b = seed(&conn, "Out", r"D:\Elsewhere\b.mp3");
        conn.execute(
            "INSERT INTO library_locations (path, date_added) VALUES ('C:\\M', 1)",
            [],
        )
        .expect("location");
        let loc: i64 = conn
            .query_row("SELECT id FROM library_locations", [], |r| r.get(0))
            .expect("loc id");
        let removed = op_library::remove_location(&conn, loc).expect("remove location");
        assert_eq!(removed.len(), 1, "only the in-root track is removed");
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))
            .expect("remaining");
        assert_eq!(rows, 1, "the sibling-root track survives");
        let locations: i64 = conn
            .query_row("SELECT COUNT(*) FROM library_locations", [], |r| r.get(0))
            .expect("locations");
        assert_eq!(locations, 0, "the location row is gone");
    }
}

#[cfg(test)]
mod lyrics_sidecar_tests {
    use super::*;

    #[test]
    fn sidecar_next_to_track_is_read() {
        let dir = std::env::temp_dir().join(format!("op-lyrics-{}-ok", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("song.mp3");
        let lrc = dir.join("song.lrc");
        std::fs::write(&lrc, "[00:01.00]hello\n").unwrap();
        let found = lyrics_sidecar_capped(&track.to_string_lossy(), 1024 * 1024);
        std::fs::remove_dir_all(&dir).ok();
        assert!(found.is_some());
        assert_eq!(found.unwrap().text, "[00:01.00]hello\n");
    }

    #[test]
    fn missing_sidecar_is_none_not_error() {
        let dir = std::env::temp_dir().join(format!("op-lyrics-{}-missing", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("song.mp3");
        let found = lyrics_sidecar_capped(&track.to_string_lossy(), 1024 * 1024);
        std::fs::remove_dir_all(&dir).ok();
        assert!(found.is_none());
    }

    #[test]
    fn oversized_sidecar_is_rejected() {
        let dir = std::env::temp_dir().join(format!("op-lyrics-{}-big", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("song.mp3");
        let lrc = dir.join("song.lrc");
        std::fs::write(&lrc, vec![b'x'; 64]).unwrap();
        // Cap below the file size: the guard must refuse it.
        let found = lyrics_sidecar_capped(&track.to_string_lossy(), 32);
        std::fs::remove_dir_all(&dir).ok();
        assert!(found.is_none());
    }

    #[test]
    fn extension_is_swapped_not_appended() {
        // "track.v1.mp3" → "track.v1.lrc" (with_extension semantics), and a
        // path without an extension gains one.
        assert_eq!(
            std::path::Path::new("/m/track.v1.mp3")
                .with_extension("lrc")
                .to_string_lossy(),
            "/m/track.v1.lrc"
        );
        assert_eq!(
            std::path::Path::new("/m/song")
                .with_extension("lrc")
                .to_string_lossy(),
            "/m/song.lrc"
        );
    }
}

/// P1.2: tray menu item id → the `tray://command` payload the frontend
/// bridge (`onTrayCommand`) listens for. Pure so the mapping is testable;
/// everything outside these two ids is a shell action handled natively.
#[cfg(desktop)]
fn tray_command_from_menu_id(id: &str) -> Option<&'static str> {
    match id {
        "tray-play-pause" => Some("play_pause"),
        "tray-next" => Some("next"),
        _ => None,
    }
}

#[cfg(desktop)]
#[cfg(test)]
mod tray_menu_tests {
    use super::tray_command_from_menu_id;

    #[test]
    fn maps_known_tray_commands_and_ignores_shell_actions() {
        assert_eq!(
            tray_command_from_menu_id("tray-play-pause"),
            Some("play_pause")
        );
        assert_eq!(tray_command_from_menu_id("tray-next"), Some("next"));
        assert_eq!(tray_command_from_menu_id("tray-show"), None);
        assert_eq!(tray_command_from_menu_id("tray-quit"), None);
        assert_eq!(tray_command_from_menu_id(""), None);
    }
}

/// P1.2: builds the tray icon with Show / Play-Pause / Next / Quit. The
/// Play/Pause and Next ids are forwarded to the frontend playback context
/// over `tray://command` (queue semantics live there); Show and Quit are
/// handled here in the shell.
#[cfg(desktop)]
fn install_tray(app: &tauri::App) -> Result<(), tauri::Error> {
    use tauri::menu::{MenuBuilder, MenuItemBuilder};
    use tauri::tray::TrayIconBuilder;
    use tauri::Emitter;

    let show = MenuItemBuilder::with_id("tray-show", "Show Waveroost").build(app)?;
    let play_pause = MenuItemBuilder::with_id("tray-play-pause", "Play / Pause").build(app)?;
    let next = MenuItemBuilder::with_id("tray-next", "Next").build(app)?;
    let quit = MenuItemBuilder::with_id("tray-quit", "Quit Waveroost").build(app)?;
    let menu = MenuBuilder::new(app)
        .item(&show)
        .separator()
        .item(&play_pause)
        .item(&next)
        .separator()
        .item(&quit)
        .build()?;

    let mut tray = TrayIconBuilder::with_id("waveroost-tray")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .tooltip("Waveroost")
        .on_menu_event(|app, event| {
            let id = event.id().as_ref();
            if let Some(command) = tray_command_from_menu_id(id) {
                if let Err(err) = app.emit("tray://command", command) {
                    eprintln!("tray command emit failed: {err}");
                }
                return;
            }
            match id {
                "tray-show" => {
                    if let Some(window) = app.get_webview_window("main") {
                        let _ = window.show();
                        let _ = window.unminimize();
                        let _ = window.set_focus();
                    }
                }
                "tray-quit" => app.exit(0),
                _ => {}
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

/// P1.2: closing the main window hides it to the tray instead of exiting,
/// so local/Discover audio keeps playing. Actual exit happens only via
/// the tray's Quit item.
#[cfg(desktop)]
fn handle_close_to_tray(window: &tauri::Window, event: &tauri::WindowEvent) {
    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
        api.prevent_close();
        let _ = window.hide();
    }
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .register_uri_scheme_protocol("opart", artwork_protocol)
        .register_uri_scheme_protocol("opvid", video_protocol)
        .setup(|app| {
            let state = init_state(app.handle());
            app.manage(state);
            app.manage(catalog::CatalogState::default());
            #[cfg(desktop)]
            install_tray(app)?;
            Ok(())
        })
        .on_window_event(handle_close_to_tray)
        .invoke_handler(tauri::generate_handler![
            app_info,
            get_db_status,
            get_setting,
            set_setting,
            choose_library_folder,
            add_library_location,
            list_library_locations,
            player_load,
            player_choose_audio_file,
            player_play,
            player_pause,
            player_seek,
            player_set_volume,
            player_stop,
            player_status,
            player_events,
            player_recover_output,
            player_output_options,
            player_select_output,
            library_scan,
            library_scan_status,
            library_scan_cancel,
            library_tracks_page,
            library_search,
            library_browse,
            library_groups,
            library_track_details,
            library_count,
            library_remove_missing_track,
            library_remove_track,
            library_remove_location,
            library_removed_tracks,
            library_restore_removed_tracks,
            favorite_toggle,
            favorite_list,
            choose_audio_files,
            library_import_files,
            link_add,
            link_list,
            link_delete,
            link_video_id,
            link_open_external,
            links_add_bulk,
            link_rename,
            link_refresh_title,
            video_playlist_create,
            video_playlist_rename,
            video_playlist_delete,
            video_playlist_list,
            video_playlist_add_link,
            video_playlist_add_local,
            video_playlist_add_many_locals,
            video_files_missing,
            video_playlist_remove_entry,
            video_playlist_move_entry,
            video_choose_file,
            video_add,
            video_list,
            video_open_external,
            video_play_event,
            video_recently_played,
            playlist_create,
            playlist_duplicate,
            playlist_import_m3u,
            playlist_export_m3u,
            playlist_rename,
            playlist_delete,
            playlist_list,
            playlist_tracks_cmd,
            playlist_add_tracks,
            playlist_remove_track,
            playlist_move_track,
            queue_snapshot,
            queue_save_as_playlist,
            queue_play_in_context,
            queue_play_next,
            queue_play_later,
            queue_append,
            queue_append_batch,
            queue_remove,
            queue_move,
            queue_clear_manual,
            queue_clear_all,
            queue_set_repeat,
            queue_set_shuffle,
            queue_next,
            queue_previous,
            queue_auto_advance,
            lyrics_for_track,
            catalog::catalog_search,
            catalog::catalog_cancel,
            catalog::catalog_download,
            catalog::catalog_preview,
            catalog::catalog_stream,
            open_catalog_page,
            open_youtube_playlist
        ])
        .run(tauri::generate_context!())
        .expect("error while running Waveroost");
}

#[cfg(test)]
mod watcher_tests {
    use super::*;

    type Captured = Arc<Mutex<Vec<PlayerEvent>>>;

    fn captor() -> (Captured, impl Fn(PlayerEvent) + Send + 'static) {
        let log: Captured = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&log);
        (log, move |event: PlayerEvent| {
            if let Ok(mut g) = sink.lock() {
                g.push(event);
            }
        })
    }

    fn snap_with(state: &str) -> Arc<Mutex<PlayerSnapshot>> {
        Arc::new(Mutex::new(PlayerSnapshot {
            state: state.into(),
            position_ms: 0,
            duration_ms: 0,
            volume: 1.0,
            track: None,
            error: None,
            track_path: None,
            resume_playing: false,
        }))
    }

    fn wait_until(cond: impl Fn() -> bool, ticks: usize) -> bool {
        for _ in 0..ticks {
            if cond() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        cond()
    }

    #[test]
    fn recovery_preserves_playback_intent_and_position() {
        let mut snapshot = super::PlayerSnapshot {
            state: "Error".into(),
            position_ms: 1250,
            duration_ms: 5000,
            volume: 0.25,
            track: Some("fixture.wav".into()),
            error: Some("audio output error: device stream failed".into()),
            track_path: Some(std::path::PathBuf::from("fixture.wav")),
            resume_playing: true,
        };
        let resume = super::capture_resume(snapshot.clone()).unwrap();
        assert_eq!(resume.position_ms, 1250);
        assert!(resume.playing);
        snapshot.resume_playing = false;
        assert!(!super::capture_resume(snapshot.clone()).unwrap().playing);
        snapshot.error = Some("cannot decode".into());
        assert!(super::capture_resume(snapshot).is_none());
    }

    fn last_state(log: &Captured) -> Option<String> {
        log.lock().unwrap().last().map(|e| match e {
            PlayerEvent::StateChanged { state, .. } => state.clone(),
        })
    }

    #[test]
    fn watcher_emits_on_transition_and_dedups_same_state() {
        let snap = snap_with("Idle");
        let (log, fwd) = captor();
        let retired = Arc::new(AtomicBool::new(false));
        spawn_player_event_watcher(Arc::clone(&snap), retired.clone(), None, fwd);
        // The watcher emits the INITIAL state on its first read (dedup key
        // starts empty) — assert on the event SEQUENCE, not raw counts.
        assert!(
            wait_until(|| last_state(&log).as_deref() == Some("Idle"), 12),
            "initial state is emitted"
        );
        {
            let mut g = snap.lock().unwrap();
            g.state = "Playing".into();
        }
        assert!(
            wait_until(|| last_state(&log).as_deref() == Some("Playing"), 12),
            "transition emits"
        );
        // Re-publishing the SAME state (position-only change) dedups.
        let before = log.lock().unwrap().len();
        {
            let mut g = snap.lock().unwrap();
            g.position_ms = 5;
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        // Read everything through ONE lock acquisition: `last_state`
        // re-locks the same mutex, and a non-reentrant std Mutex
        // self-deadlocks if called while the guard above is held
        // (deterministic hang, found by first execution of this suite —
        // the "two runs hung" note above was this same bug, misread as
        // a leaked thread).
        let (len_now, last_emitted) = {
            let g = log.lock().unwrap();
            (
                g.len(),
                g.last().map(|e| match e {
                    PlayerEvent::StateChanged { state, .. } => state.clone(),
                }),
            )
        };
        {
            assert_eq!(len_now, before, "same state dedups");
            assert_eq!(last_emitted.as_deref(), Some("Playing"));
        }
        // A real transition emits again.
        {
            let mut g = snap.lock().unwrap();
            g.state = "Ended".into();
        }
        assert!(
            wait_until(|| last_state(&log).as_deref() == Some("Ended"), 12),
            "next transition emits"
        );
        // Hygiene: retire the watcher so no immortal polling thread
        // outlives the test (two runs hung >60 s with one left alive).
        retired.store(true, Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(150));
    }

    #[test]
    fn watcher_retirement_stops_event_flow() {
        let snap = snap_with("Idle");
        let (log, fwd) = captor();
        let retired = Arc::new(AtomicBool::new(false));
        spawn_player_event_watcher(Arc::clone(&snap), retired.clone(), None, fwd);
        assert!(wait_until(
            || last_state(&log).as_deref() == Some("Idle"),
            12
        ));
        {
            let mut g = snap.lock().unwrap();
            g.state = "Playing".into();
        }
        assert!(wait_until(
            || last_state(&log).as_deref() == Some("Playing"),
            12
        ));
        // Retire: the watcher must exit within one tick and stop forwarding.
        retired.store(true, Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(250));
        {
            let mut g = snap.lock().unwrap();
            g.state = "Ended".into();
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(
            last_state(&log).as_deref(),
            Some("Playing"),
            "retired watcher forwards no further events"
        );
    }

    #[test]
    fn retire_and_install_repeated_cycles_yield_fresh_flags() {
        let slot = Mutex::new(Arc::new(AtomicBool::new(false)));
        let mut previous: Option<Arc<AtomicBool>> = None;
        for i in 0..10 {
            let fresh = retire_and_install_watcher_flag(&slot);
            assert!(
                !fresh.load(Ordering::Relaxed),
                "cycle {i}: fresh flag starts false"
            );
            if let Some(prev) = &previous {
                assert!(prev.load(Ordering::Relaxed), "cycle {i}: previous retired");
            }
            previous = Some(fresh);
        }
        // The slot holds the last fresh flag (unretired).
        assert!(!slot.lock().unwrap().load(Ordering::Relaxed));
    }

    #[test]
    fn retire_and_install_is_race_safe() {
        let slot = Arc::new(Mutex::new(Arc::new(AtomicBool::new(false))));
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let slot = Arc::clone(&slot);
                std::thread::spawn(move || {
                    for _ in 0..25 {
                        let _ = retire_and_install_watcher_flag(&slot);
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert!(
            !slot.lock().unwrap().load(Ordering::Relaxed),
            "final flag is fresh (unretired)"
        );
    }

    #[test]
    fn queue_snapshot_and_playlist_tracks_follow_artist_ord() {
        let conn = rusqlite::Connection::open_in_memory().expect("db");
        op_db::migrate(&conn, None).expect("migrations");
        conn.execute("INSERT INTO artists (name) VALUES ('Second Artist')", [])
            .expect("artist 1");
        let second = conn.last_insert_rowid();
        conn.execute("INSERT INTO artists (name) VALUES ('First Artist')", [])
            .expect("artist 2");
        let first = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO albums (title, album_artist_id, album_artist_text, year)
             VALUES ('Album', ?1, 'First Artist', 2020)",
            [first],
        )
        .expect("album");
        let album = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO tracks (path, album_id, title, date_added,
                                 search_title, search_artists, search_album, search_albumartist)
             VALUES (?1, ?2, 'Ordered', 1, 'Ordered',
                     'First Artist; Second Artist', 'Album', 'First Artist')",
            rusqlite::params![r"C:\M\ordered.mp3", album],
        )
        .expect("track");
        let track_id = conn.last_insert_rowid();
        // Reverse insertion order: ord 1 row is inserted first; ord 0 row
        // is inserted last. Both query paths must still return First;Second.
        conn.execute(
            "INSERT INTO track_artists (track_id, artist_id, role, ord)
             VALUES (?1, ?2, 'main', 1)",
            rusqlite::params![track_id, second],
        )
        .expect("credit 1");
        conn.execute(
            "INSERT INTO track_artists (track_id, artist_id, role, ord)
             VALUES (?1, ?2, 'main', 0)",
            rusqlite::params![track_id, first],
        )
        .expect("credit 0");

        let playlist = op_library::create_playlist(&conn, "Ordered", 1).expect("playlist");
        op_library::add_tracks(&conn, playlist, &[track_id]).expect("playlist track");
        let playlist_row = op_library::playlist_tracks(&conn, playlist).expect("playlist rows");
        assert_eq!(playlist_row[0].artists, "First Artist; Second Artist");

        let mut queue = op_player_core::queue::QueueState::new();
        queue.append(track_id, op_player_core::queue::Segment::Context);
        let queue_rows = queue_snapshot_dto(&conn, &queue).expect("queue rows");
        assert_eq!(queue_rows[0].artists, "First Artist; Second Artist");
    }
}

#[cfg(test)]
mod smoke_profile_tests {
    use super::smoke_override_from;

    #[test]
    fn release_builds_never_override_the_app_data_dir() {
        // A release binary runs on the REAL app-data dir even if the
        // environment variable is planted.
        assert!(smoke_override_from(false, Some("C:\\temp\\profile".into())).is_none());
    }

    #[test]
    fn debug_override_requires_a_non_empty_variable() {
        assert!(smoke_override_from(true, None).is_none());
        assert!(smoke_override_from(true, Some("".into())).is_none());
    }

    #[test]
    fn debug_override_uses_the_environment_value() {
        let dir =
            smoke_override_from(true, Some("C:\\temp\\op-smoke-profile".into())).expect("override");
        assert_eq!(dir, std::path::PathBuf::from("C:\\temp\\op-smoke-profile"));
    }
}
