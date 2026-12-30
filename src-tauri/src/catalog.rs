use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use reqwest::blocking::{Client, Response};
use reqwest::{redirect, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::{Digest, Sha1};
use tauri::{ipc::Channel, State};
use tauri_plugin_dialog::DialogExt;

use super::{canonicalize_visible, paths_overlap, reserve_scan, AppState, ScanState};

const SEARCH_ROOT: &str = "https://archive.org/advancedsearch.php";
const MAX_JSON: u64 = 2 * 1024 * 1024;
const MAX_AUDIO: u64 = 100 * 1024 * 1024;
// 30 rows per request: above the 20-item stop target in one page for most
// queries, so the landing/first page costs ONE paced request instead of two.
const PAGE_SIZE: u32 = 30;
const MAX_PAGE: u32 = 500;
// A batch keeps fetching archive pages until this many license-verified
// items accumulate, so one sparse page can no longer read as "no results".
const MIN_VALID_ITEMS: usize = 20;
// A batch is ONE archive page: page 2 fetches only on demand (the Next
// button, warmed by the frontend's session-cache prefetch), so the first
// results never wait on a second paced request. Live probe 2026-12: with
// rows=30 and auto-continuation, sparse pages pushed jazz/lofi/piano to a
// second 1s-paced page; one page per batch keeps every query at one
// request, and the parallel-provider merge keeps the page full.
const MAX_SEARCH_PAGES: u32 = 1;
// Downloads stay bounded per item: at most this many original audio files,
// each independently size- and checksum-verified.
const MAX_FILES_PER_ITEM: usize = 6;
// Preview cache bound (spec: 200 MB). prune_preview_cache removes the
// oldest files first until the directory fits; the next preview re-fetches
// what was evicted, so eviction is always safe.
pub(crate) const PREVIEW_CACHE_CAP: u64 = 200 * 1024 * 1024;
// Verified live against advancedsearch.php (2026-12): the fielded
// wildcard `licenseurl:*creativecommons.org*` alone passes NC/ND
// variants the `license()` allowlist then hides entry-by-entry, so the
// search also excludes `*by-nc*` and `*by-nd*` server-side (7976 items
// remain for netlabels+audio; WITH these clauses the searched set
// matches the allowlist). Wildcards containing "/" (e.g.
// *creativecommons.org/licenses/by/*) and parenthesized OR groups over
// them make IA's Elasticsearch answer BACKEND_ERROR, and negated
// wildcards must stay top-level conjunction clauses — the two working
// exclusions below are exactly that shape. Anything still mismatched is
// refused by the exact allowlist in `license()` and counted in
// `skipped`.
const LICENSE_CLAUSE: &str = "licenseurl:*creativecommons.org* \
     AND -licenseurl:*by-nc* AND -licenseurl:*by-nd*";
// Stable provider id sent with every result so the frontend can show or
// route by source; adding a second catalog backend never changes it.
const ARCHIVE_PROVIDER: &str = "archive";
const KIND_AUDIO: &str = "audio";
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub(crate) struct CatalogState(Arc<CatalogRuntime>);

#[derive(Default)]
pub(crate) struct CatalogRuntime {
    client: OnceLock<Result<Client, String>>,
    // The ARCHIVE provider's own pacing slot. Other providers pace through
    // their own slots in providers.rs, so a search on one source never
    // waits on another's last request.
    last_start: Mutex<Option<Instant>>,
    active_download: Mutex<Option<Arc<AtomicBool>>>,
}

/// One candidate file of a catalog item, in the provider-agnostic result
/// model: an absolute URL on an allow-listed host, its format, size, and
/// the provider checksum when the source publishes one.
#[derive(Debug, Serialize, Clone, PartialEq, Deserialize)]
pub(crate) struct CatalogFile {
    url: String,
    format: String,
    size: u64,
    checksum: Option<String>,
}

/// The ONE catalog result model (ADR 003): every provider fills the same
/// shape, so the frontend never learns provider quirks. `files` stays
/// empty in search results and is populated by `detail`.
#[derive(Debug, Serialize, Clone, PartialEq, Deserialize)]
pub(crate) struct CatalogEntry {
    id: String,
    // Owned so the unified model round-trips through the landing disk
    // cache (serde cannot rebuild a &'static str).
    provider: String,
    // Owned for the same cache round-trip as `provider`.
    kind: String,
    title: String,
    creator: String,
    license: String,
    license_url: String,
    attribution: String,
    /// Landing page of the item on the provider's site.
    source_url: String,
    /// Seconds; providers that do not report a duration leave it None.
    duration: Option<u64>,
    files: Vec<CatalogFile>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct CatalogPage {
    items: Vec<CatalogEntry>,
    page: u32,
    more: bool,
    skipped: usize,
}

/// Provider-internal candidate file kept by the archive backend: the raw
/// upload name is the destination filename and `original` drives the
/// originals-before-derivatives selection order. `CatalogFile` is its
/// serialized projection in the unified result model.
#[derive(Debug)]
struct AudioFile {
    name: String,
    /// Absolute download URL on an allow-listed archive host, built once
    /// at parse time so request and destination always agree.
    url: Url,
    format: String,
    size: u64,
    checksum: String,
    // True for archive-uploaded originals; false for IA-generated
    // derivatives (VBR MP3 / Ogg Vorbis re-encodes of the upload).
    original: bool,
}

/// Per-item detail with candidate files: the unified entry plus the
/// backend's working file list (raw names + checksums) the verified
/// download path consumes.
#[derive(Debug)]
pub(crate) struct CatalogDetail {
    entry: CatalogEntry,
    files: Vec<AudioFile>,
}

impl From<&AudioFile> for CatalogFile {
    fn from(file: &AudioFile) -> Self {
        Self {
            url: file.url.to_string(),
            format: file.format.clone(),
            size: file.size,
            checksum: Some(file.checksum.clone()),
        }
    }
}

pub(crate) fn valid_id(id: &str) -> bool {
    (1..=96).contains(&id.len())
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn strings(value: &Value) -> Vec<&str> {
    match value {
        Value::String(value) => vec![value],
        Value::Array(values) => values.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

fn license(raw: &str) -> Option<(String, String)> {
    let url = Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "https" | "http")
        || url.host_str() != Some("creativecommons.org")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let path = url.path().strip_prefix('/')?.trim_end_matches('/');
    let parts = path.split('/').collect::<Vec<_>>();
    let label = match parts.as_slice() {
        ["licenses", kind @ ("by" | "by-sa"), version @ ("1.0" | "2.0" | "2.5" | "3.0" | "4.0")] => {
            let name = if *kind == "by" { "CC BY" } else { "CC BY-SA" };
            format!("{name} {version}")
        }
        ["publicdomain", "zero", "1.0"] => "CC0 1.0".to_string(),
        ["publicdomain", "mark", "1.0"] => "Public Domain Mark 1.0".to_string(),
        _ => return None,
    };
    Some((label, format!("https://creativecommons.org/{path}/")))
}

fn catalog_entry(value: &Value) -> Option<CatalogEntry> {
    let id = value.get("identifier")?.as_str()?;
    if !valid_id(id)
        || value.get("mediatype")?.as_str()? != "audio"
        || !strings(value.get("collection")?).contains(&"netlabels")
        || restricted(value.get("access-restricted-item"))
    {
        return None;
    }
    let licenses = match value.get("licenseurl")? {
        Value::String(value) => vec![value.as_str()],
        Value::Array(values) => values
            .iter()
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>()?,
        _ => return None,
    };
    let first = license(licenses.first()?)?;
    if !licenses
        .iter()
        .all(|raw| license(raw).as_ref() == Some(&first))
    {
        return None;
    }
    let title = value.get("title")?.as_str()?.trim();
    let creator = strings(value.get("creator")?).join("; ");
    let creator = creator.trim();
    if title.is_empty() || creator.is_empty() || title.len() > 512 || creator.len() > 512 {
        return None;
    }
    // The stored attribution is built here once so every import records
    // the same credit line the UI shows.
    let attribution = format!("{creator} — {title} ({})", first.0);
    Some(CatalogEntry {
        id: id.to_string(),
        provider: ARCHIVE_PROVIDER.to_string(),
        // The mediatype check above admits audio only; kind stays explicit
        // so the unified model is complete for future video providers.
        kind: KIND_AUDIO.to_string(),
        title: title.to_string(),
        creator: creator.to_string(),
        license: first.0,
        license_url: first.1,
        attribution,
        source_url: format!("https://archive.org/details/{id}"),
        duration: None,
        files: Vec::new(),
    })
}

fn restricted(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::String(value)) => !value.eq_ignore_ascii_case("false") && value != "0",
        _ => true,
    }
}

fn parse_search(bytes: &[u8], page: u32) -> Result<CatalogPage, String> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|_| "the catalog returned invalid data")?;
    let response = value
        .get("response")
        .ok_or("the catalog search response is missing")?;
    let docs = response
        .get("docs")
        .and_then(Value::as_array)
        .ok_or("catalog entries are missing")?;
    let items: Vec<_> = docs
        .iter()
        .take(PAGE_SIZE as usize)
        .filter_map(catalog_entry)
        .collect();
    let skipped = docs.len().min(PAGE_SIZE as usize) - items.len();
    let available = response
        .get("numFound")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Ok(CatalogPage {
        items,
        page,
        more: page < MAX_PAGE && u64::from(page * PAGE_SIZE) < available,
        skipped,
    })
}

fn parse_detail(bytes: &[u8], id: &str) -> Result<CatalogDetail, String> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| "the item metadata is invalid")?;
    let mut entry = value
        .get("metadata")
        .and_then(catalog_entry)
        .filter(|entry| entry.id == id)
        .ok_or("the item is outside netlabels or has no verified open license")?;
    let files = value
        .get("files")
        .and_then(Value::as_array)
        .ok_or("the item has no file listing")?;
    // Verify every audio file (original or derivative) against the archive
    // checksum, then prefer originals and only fall back to derivatives
    // when the upload has no usable original audio inside the size cap.
    // Bounded so a large listing cannot grow the download unboundedly.
    let mut originals: Vec<AudioFile> = Vec::new();
    let mut derivatives: Vec<AudioFile> = Vec::new();
    for file in files.iter().filter_map(|file| checked_audio_file(file, id)) {
        let bucket = if file.original {
            &mut originals
        } else {
            &mut derivatives
        };
        if bucket.len() < MAX_FILES_PER_ITEM {
            bucket.push(file);
        }
    }
    let files = if originals.is_empty() {
        derivatives
    } else {
        originals
    };
    if files.is_empty() {
        return Err("no audio file of this item has a verifiable size and checksum".to_string());
    }
    entry.files = files.iter().map(CatalogFile::from).collect();
    Ok(CatalogDetail { entry, files })
}

// Derivatives are IA's own re-encodes (VBR MP3, Ogg Vorbis) of the
// uploaded original; their listing carries the same sha1 + size as
// originals, so verification stays identical. Zips are excluded by the
// extension filter below, never by trusting the "format" field.
fn checked_audio_file(value: &Value, id: &str) -> Option<AudioFile> {
    let source = value.get("source")?.as_str()?;
    if source != "original" && source != "derivative" {
        return None;
    }
    let original = source == "original";
    if restricted(value.get("private")) {
        return None;
    }
    let name = value.get("name")?.as_str()?;
    if name.len() > 192 || name.contains(['/', '\\', ':']) || name.chars().any(char::is_control) {
        return None;
    }
    let extension = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    if !op_library::SUPPORTED_EXTENSIONS.contains(&extension.as_str()) {
        return None;
    }
    let size = value.get("size")?;
    let size = size.as_u64().or_else(|| size.as_str()?.parse().ok())?;
    let checksum = value.get("sha1")?.as_str()?;
    if !(1..=MAX_AUDIO).contains(&size)
        || checksum.len() != 40
        || !checksum.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return None;
    }
    Some(AudioFile {
        name: name.to_string(),
        // Built with the canonical path-segment encoder, so hostile bytes
        // in the name can never leave the archive path.
        url: archive_url(&["download", id, name]).ok()?,
        format: extension,
        size,
        checksum: checksum.to_ascii_lowercase(),
        original,
    })
}

fn archive_origin(url: &Url) -> bool {
    if url.scheme() != "https"
        || url.port().is_some()
        || url.password().is_some()
        || !url.username().is_empty()
    {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    if host == "archive.org" {
        return true;
    }
    // Download URLs redirect from archive.org to a numbered datanode.
    // Live-checked 2026-12: nodes answer as both the historic
    // ia<digits>.us.archive.org and the newer dn<digits>.{us,ca}
    // .archive.org naming, so the allowlist admits exactly that shape —
    // a fixed prefix, all digits, a fixed regional suffix — and nothing
    // else (lookalike hosts, other TLDs, ports, credentials all refused
    // above and by the digit check below).
    let Some((prefix, suffix)) = host.split_once('.') else {
        return false;
    };
    if prefix.len() < 3 {
        return false;
    }
    let (node, digits) = prefix.split_at(2);
    if node != "ia" && node != "dn" {
        return false;
    }
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    matches!(suffix, "us.archive.org" | "ca.archive.org")
}

impl CatalogRuntime {
    fn client(&self) -> Result<&Client, String> {
        self.client
            .get_or_init(|| {
                Client::builder()
                    .https_only(true)
                    .user_agent(concat!(
                        "Waveroost/",
                        env!("CARGO_PKG_VERSION"),
                        " (desktop music player)"
                    ))
                    .connect_timeout(Duration::from_secs(8))
                    .timeout(Duration::from_secs(20))
                    .redirect(redirect::Policy::custom(|attempt| {
                        if attempt.previous().len() <= 1 && archive_origin(attempt.url()) {
                            attempt.follow()
                        } else {
                            attempt.stop()
                        }
                    }))
                    .build()
                    .map_err(|_| "could not initialize the catalog connection".to_string())
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    fn get(&self, url: Url, timeout: Duration) -> Result<Response, String> {
        if !archive_origin(&url) {
            return Err("invalid archive origin".to_string());
        }
        let client = self.client()?;
        {
            // Pacing keeps archive requests at least a second apart. A
            // contending request WAITS for its slot instead of failing:
            // rapid chip clicks must never surface "another catalog
            // request is running" — the webview's generation token drops
            // stale responses, so queueing is always safe. Poisoning can
            // only follow a panic in this tiny critical section; the
            // timestamp is recoverable, so the guard is unwrapped. Other
            // providers hold their own slots, so they never queue here.
            let mut last_start = self
                .last_start
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(previous) = *last_start {
                std::thread::sleep(Duration::from_secs(1).saturating_sub(previous.elapsed()));
            }
            *last_start = Some(Instant::now());
        }
        // The pace guard is dropped above: a long download transfer must
        // never hold the slot and stall searches for its whole duration.
        let response = client
            .get(url)
            .timeout(timeout)
            .send()
            .map_err(|_| "catalog unavailable. Check your connection and retry".to_string())?;
        if response.status().as_u16() == 429 {
            return Err("the catalog is rate limited. Wait before retrying".to_string());
        }
        if !response.status().is_success() || !archive_origin(response.url()) {
            return Err("the archive item or catalog is unavailable".to_string());
        }
        Ok(response)
    }

    fn json_bytes(&self, url: Url) -> Result<Vec<u8>, String> {
        let response = self.get(url, Duration::from_secs(20))?;
        if response
            .content_length()
            .is_some_and(|size| size > MAX_JSON)
        {
            return Err("catalog response exceeds the size limit".to_string());
        }
        let mut bytes = Vec::new();
        response
            .take(MAX_JSON + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "could not read the catalog response")?;
        if bytes.len() as u64 > MAX_JSON {
            return Err("catalog response exceeds the size limit".to_string());
        }
        Ok(bytes)
    }
}

fn archive_url(parts: &[&str]) -> Result<Url, String> {
    let mut url = Url::parse("https://archive.org/").map_err(|_| "invalid catalog origin")?;
    url.path_segments_mut()
        .map_err(|_| "invalid archive path")?
        .clear()
        .extend(parts);
    Ok(url)
}

/// One catalog backend (ADR 003): a provider owns its search syntax,
/// license allowlist, host allowlist, pacing, and file verification, so
/// the IPC commands never learn provider quirks and a second source can
/// be added without touching the bridge.
pub(crate) trait CatalogProvider: Send + Sync {
    /// License-verified page of results for `term` (empty term = the
    /// provider's popular-items query).
    fn search(&self, term: &str, page: u32) -> Result<CatalogPage, String>;
    /// One item's detail with its candidate files (checksums included so
    /// every download stays verifiable).
    fn detail(&self, id: &str) -> Result<CatalogDetail, String>;
}

/// Discover V2 providers (ADR-005): Openverse, Wikimedia Commons, and
/// Jamendo, behind the `CatalogProvider` trait. A CHILD of `catalog` so
/// only catalog descendants can construct the module-private result
/// models. Compiled but not routed yet: `catalog_search` serves Archive
/// results only, so the attribute suppresses unused-code warnings until
/// the dispatch is added.
#[allow(dead_code)]
#[path = "providers.rs"]
pub mod providers;

/// The Internet Archive "netlabels" backend: HTTPS-only allow-listed
/// client, CC0/CC-BY/CC-BY-SA/PD license allowlist, 1 req/sec pacing,
/// redirect-checked archive hosts, size caps, and SHA-1 verification.
pub(crate) struct ArchiveProvider {
    runtime: Arc<CatalogRuntime>,
}

impl ArchiveProvider {
    pub(crate) fn new(runtime: Arc<CatalogRuntime>) -> Self {
        Self { runtime }
    }
}

impl CatalogProvider for ArchiveProvider {
    fn search(&self, term: &str, page: u32) -> Result<CatalogPage, String> {
        // Words are sanitized to the archive query's alphabet here, at the
        // provider boundary: only this backend knows its Lucene syntax.
        let cleaned: String = term
            .chars()
            .filter(|character| {
                character.is_alphanumeric() || character.is_whitespace() || *character == '-'
            })
            .collect();
        let search = build_search_query(&cleaned);
        let runtime = &self.runtime;
        let fetch = |page: u32| -> Result<CatalogPage, String> {
            parse_search(&runtime.json_bytes(build_search_url(&search, page)?)?, page)
        };
        accumulate_pages(page, fetch)
    }

    fn detail(&self, id: &str) -> Result<CatalogDetail, String> {
        let bytes = self.runtime.json_bytes(archive_url(&["metadata", id])?)?;
        parse_detail(&bytes, id)
    }
}

/// The exact advancedsearch.php request: only the fields the unified
/// result model reads (fl[]) are requested, 30 rows per page. Keeping the
/// field list here (not inline in the fetch closure) pins it in tests.
fn build_search_url(search: &str, page: u32) -> Result<Url, String> {
    let mut url = Url::parse(SEARCH_ROOT).map_err(|_| "invalid catalog endpoint")?;
    url.query_pairs_mut()
        .append_pair("q", search)
        .append_pair("output", "json")
        .append_pair("rows", &PAGE_SIZE.to_string())
        .append_pair("page", &page.to_string())
        .append_pair("sort[]", "downloads desc")
        .append_pair("sort[]", "identifier asc")
        .extend_pairs(
            [
                "identifier",
                "title",
                "creator",
                "mediatype",
                "collection",
                "licenseurl",
                "access-restricted-item",
            ]
            .into_iter()
            .map(|field| ("fl[]", field)),
        );
    Ok(url)
}

#[tauri::command]
pub(crate) async fn catalog_search(
    state: State<'_, CatalogState>,
    app_state: State<'_, AppState>,
    query: String,
    page: u32,
) -> Result<CatalogPage, String> {
    if query.len() > 240 || !(1..=MAX_PAGE).contains(&page) {
        return Err("invalid catalog search".to_string());
    }
    // Landing instant-open (Discover ship-today): an empty query IS the
    // popular-items page, identical for a day. A fresh cache file answers
    // immediately from disk; the network refresh still runs behind it so
    // the next open sees current data. Page 1 only — deeper landing pages
    // go straight to the network.
    let db_path = app_state.db_path.clone();
    let cache_path = landing_cache_path(&db_path);
    let landing_now = query.trim().is_empty() && page == 1;
    let cached = if landing_now {
        read_landing_cache(&cache_path)
    } else {
        None
    };
    if let Some(cached) = cached {
        // Stale-while-revalidate: the cached page ships now; one fresh
        // fetch rewrites the cache behind it. The task owns the runtime
        // Arc, never the borrowed State.
        let runtime = Arc::clone(&state.0);
        let refresh_query = query;
        tauri::async_runtime::spawn(async move {
            if let Ok(page) = search_merged(&runtime, &refresh_query, page).await {
                write_landing_cache(&cache_path, &page);
            }
        });
        return Ok(cached);
    }
    let page = search_merged(&state.0, &query, page).await?;
    if landing_now {
        write_landing_cache(&cache_path, &page);
    }
    Ok(page)
}

/// One merged search across all providers (the shared path for both the
/// landing refresh and ordinary queries). Every backend runs on its own
/// blocking thread behind its own pacing slot, so the merged page costs
/// the slowest provider, not the sum. Jamendo stays out until the lead
/// wires its Settings client id (and its NC-carried licenses are an owner
/// decision). A provider failure skips only itself; results from the
/// sources that answered still ship.
async fn search_merged(
    runtime: &Arc<CatalogRuntime>,
    query: &str,
    page: u32,
) -> Result<CatalogPage, String> {
    let archive_query = query.to_string();
    let openverse_query = query.to_string();
    let commons_query = query.to_string();
    let archive_runtime = Arc::clone(runtime);
    let archive = tauri::async_runtime::spawn_blocking(move || {
        ArchiveProvider::new(archive_runtime).search(&archive_query, page)
    });
    let openverse = tauri::async_runtime::spawn_blocking(move || {
        providers::OpenverseProvider::default().search(&openverse_query, page)
    });
    let commons = tauri::async_runtime::spawn_blocking(move || {
        providers::CommonsProvider::default().search(&commons_query, page)
    });
    // The three searches are already running concurrently; awaiting the
    // handles one by one only collects, never serializes the work. A join
    // failure flattens into that provider's error, so the merge can still
    // ship results from the sources that answered.
    let archive_result = archive
        .await
        .map_err(|_| "catalog worker stopped".to_string())
        .and_then(std::convert::identity);
    let openverse_result = openverse
        .await
        .map_err(|_| "catalog worker stopped".to_string())
        .and_then(std::convert::identity);
    let commons_result = commons
        .await
        .map_err(|_| "catalog worker stopped".to_string())
        .and_then(std::convert::identity);
    merge_provider_pages(vec![archive_result, openverse_result, commons_result]).inspect(
        |results| {
            if results.skipped > 0 {
                eprintln!(
                    "catalog: skipped {} entries without verified license or catalog metadata",
                    results.skipped
                );
            }
        },
    )
}

/// Folds per-provider outcomes into one page: the first success is the
/// base (its `page` anchors the caller's next batch), later items append,
/// skipped counts add, `more` is true when ANY source offers more. When
/// every provider failed, the first error propagates so the offline/
/// rate-limited wording reaches the UI unchanged.
fn merge_provider_pages(results: Vec<Result<CatalogPage, String>>) -> Result<CatalogPage, String> {
    let mut merged: Option<CatalogPage> = None;
    let mut first_error: Option<String> = None;
    for result in results {
        match result {
            Ok(page) => match &mut merged {
                None => merged = Some(page),
                Some(merged) => {
                    merged.items.extend(page.items);
                    merged.skipped += page.skipped;
                    merged.more = merged.more || page.more;
                    merged.page = merged.page.max(page.page);
                }
            },
            Err(error) if first_error.is_none() => first_error = Some(error),
            Err(_) => {}
        }
    }
    merged.ok_or_else(|| first_error.unwrap_or_else(|| "the catalog returned no pages".to_string()))
}

/// Builds the IA query: the license allowlist is part of the server-side
/// query so sparse pages cannot hide later matches. Words are OR-ed over
/// title/creator/subject (plus a bare term for relevance ranking) so a
/// genre tag match (netlabels tag items by style in `subject`) or a
/// single rare word cannot AND every candidate away. Words arrive
/// pre-sanitized to alphanumerics, whitespace, and hyphens, so no quoting
/// or escaping of Lucene syntax is possible here. An empty word list
/// yields the popular-items query (sorted by downloads downstream).
fn build_search_query(query: &str) -> String {
    let words: Vec<&str> = query.split_whitespace().collect();
    let mut search = format!("collection:netlabels AND mediatype:audio AND {LICENSE_CLAUSE}");
    if !words.is_empty() {
        let terms = words
            .iter()
            .map(|word| {
                format!(
                    "title:\"{word}\" OR creator:\"{word}\" OR subject:\"{word}\" OR \"{word}\""
                )
            })
            .collect::<Vec<_>>()
            .join(" OR ");
        search.push_str(&format!(" AND ({terms})"));
    }
    search
}

/// Fetches consecutive archive pages starting at `start_page` (about one
/// request per second, paced by the shared runtime) until MIN_VALID_ITEMS
/// license-verified items accumulate, the archive runs dry, or
/// MAX_SEARCH_PAGES are consumed. The merged result reports the LAST
/// archive page consumed as `page`, so the caller's next batch starts
/// after it and batches never overlap.
fn accumulate_pages(
    start_page: u32,
    mut fetch: impl FnMut(u32) -> Result<CatalogPage, String>,
) -> Result<CatalogPage, String> {
    let end_page = start_page
        .saturating_add(MAX_SEARCH_PAGES - 1)
        .min(MAX_PAGE);
    let mut merged: Option<CatalogPage> = None;
    for page in start_page..=end_page {
        let next = fetch(page)?;
        match &mut merged {
            None => merged = Some(next),
            Some(merged) => {
                merged.items.extend(next.items);
                merged.skipped += next.skipped;
                merged.page = next.page;
                merged.more = next.more;
            }
        }
        if merged
            .as_ref()
            .is_some_and(|merged| merged.items.len() >= MIN_VALID_ITEMS || !merged.more)
        {
            break;
        }
    }
    merged.ok_or_else(|| "the catalog returned no pages".to_string())
}

fn cancelled(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("download cancelled".to_string())
    } else {
        Ok(())
    }
}

fn copy_verified(
    mut input: impl Read,
    mut output: impl Write,
    file: &AudioFile,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64),
) -> Result<(), String> {
    let mut checksum = Sha1::new();
    let mut received = 0u64;
    let mut reported = Instant::now();
    let mut buffer = [0u8; 32 * 1024];
    loop {
        cancelled(cancel)?;
        let read = input
            .read(&mut buffer)
            .map_err(|_| "download connection was interrupted")?;
        if read == 0 {
            break;
        }
        received += read as u64;
        if received > file.size {
            return Err("download exceeded its declared size".to_string());
        }
        output
            .write_all(&buffer[..read])
            .map_err(|_| "could not write the download")?;
        checksum.update(&buffer[..read]);
        if reported.elapsed() >= Duration::from_millis(200) || received == file.size {
            progress(received);
            reported = Instant::now();
        }
    }
    cancelled(cancel)?;
    if received != file.size || format!("{:x}", checksum.finalize()) != file.checksum {
        return Err("download size or checksum did not match the archive".to_string());
    }
    Ok(())
}

struct PartialFile {
    path: PathBuf,
    file: Option<File>,
}

impl Drop for PartialFile {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = std::fs::remove_file(&self.path);
    }
}

fn download_file(
    runtime: &CatalogRuntime,
    entry_id: &str,
    file: &AudioFile,
    folder: &Path,
    cancel: &AtomicBool,
    emit: impl FnMut(u64),
) -> Result<PathBuf, String> {
    let mut response = runtime.get(
        archive_url(&["download", entry_id, &file.name])?,
        Duration::from_secs(90),
    )?;
    if response
        .content_length()
        .is_some_and(|size| size != file.size)
    {
        return Err("archive content length differs from metadata".to_string());
    }
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let partial_path = folder.join(format!(
        ".waveroost-download-{}-{sequence}.part",
        std::process::id()
    ));
    let file_handle = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&partial_path)
        .map_err(|_| "could not create a download in the selected folder")?;
    let mut partial = PartialFile {
        path: partial_path,
        file: Some(file_handle),
    };
    let handle = partial
        .file
        .as_mut()
        .ok_or("could not open temporary download")?;
    copy_verified(&mut response, &mut *handle, file, cancel, emit)?;
    handle
        .sync_all()
        .map_err(|_| "could not save the download")?;
    drop(partial.file.take());
    cancelled(cancel)?;
    let filename: String = file
        .name
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || "-_. ".contains(character) {
                character
            } else {
                '_'
            }
        })
        .collect();
    let destination = folder.join(format!(
        "{}-{}",
        entry_id,
        filename.trim_end_matches(['.', ' '])
    ));
    std::fs::hard_link(&partial.path, &destination)
        .map_err(|_| "could not publish the verified download. Choose a writable folder that supports hard links and a new filename")?;
    Ok(destination)
}

/// Downloads EVERY verified original audio file of the item, sequentially,
/// each independently size- and checksum-verified and cancel-checked.
/// Bounded by MAX_FILES_PER_ITEM in `parse_detail`. Returns the saved
/// paths; a mid-batch failure aborts the remaining files.
fn download_files(
    runtime: &CatalogRuntime,
    detail: &CatalogDetail,
    folder: &Path,
    cancel: &AtomicBool,
    mut emit: impl FnMut(u64, u64),
) -> Result<Vec<PathBuf>, String> {
    let total: u64 = detail.files.iter().map(|file| file.size).sum();
    let mut completed: u64 = 0;
    let mut destinations = Vec::new();
    for file in &detail.files {
        cancelled(cancel)?;
        destinations.push(download_file(
            runtime,
            &detail.entry.id,
            file,
            folder,
            cancel,
            |received| emit(completed + received, total),
        )?);
        completed += file.size;
    }
    Ok(destinations)
}

#[derive(Serialize, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum CatalogDownloadEvent {
    Progress { received: u64, total: u64 },
    Importing,
}

struct DownloadLease {
    runtime: Arc<CatalogRuntime>,
    flag: Arc<AtomicBool>,
    scan: Option<Arc<Mutex<ScanState>>>,
}

impl DownloadLease {
    fn claim(runtime: Arc<CatalogRuntime>) -> Result<Self, String> {
        let flag = Arc::new(AtomicBool::new(false));
        {
            let mut active = runtime
                .active_download
                .lock()
                .map_err(|_| "catalog state unavailable")?;
            if active.is_some() {
                return Err("a download is already active".to_string());
            }
            *active = Some(Arc::clone(&flag));
        }
        Ok(Self {
            runtime,
            flag,
            scan: None,
        })
    }
}

impl Drop for DownloadLease {
    fn drop(&mut self) {
        if let Some(scan) = &self.scan {
            if let Ok(mut scan) = scan.lock() {
                scan.running = false;
            }
        }
        if let Ok(mut active) = self.runtime.active_download.lock() {
            *active = None;
        }
    }
}

#[tauri::command]
pub(crate) fn catalog_cancel(state: State<'_, CatalogState>) -> Result<(), String> {
    let active = state
        .0
        .active_download
        .lock()
        .map_err(|_| "catalog state unavailable")?;
    if let Some(flag) = active.as_ref() {
        flag.store(true, Ordering::Release);
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn catalog_download(
    state: State<'_, CatalogState>,
    app_state: State<'_, AppState>,
    app: tauri::AppHandle,
    id: String,
    expected_license: String,
    on_event: Channel<CatalogDownloadEvent>,
) -> Result<Option<i64>, String> {
    if !valid_id(&id) || expected_license.len() > 128 || app_state.safe_mode_error.is_some() {
        return Err("the selected catalog download is unavailable".to_string());
    }
    let mut lease = DownloadLease::claim(Arc::clone(&state.0))?;
    let (tx, mut rx) = tauri::async_runtime::channel(1);
    app.dialog()
        .file()
        .set_title("Choose a folder for the verified audio file")
        .pick_folder(move |folder| {
            let _ = tx.blocking_send(folder.map(|folder| PathBuf::from(folder.to_string())));
        });
    let Some(folder) = rx.recv().await.ok_or("folder picker closed unexpectedly")? else {
        return Ok(None);
    };
    cancelled(&lease.flag)?;
    let scan = Arc::clone(&app_state.scan);
    reserve_scan(&scan, Arc::clone(&lease.flag), Vec::new())?;
    lease.scan = Some(scan);
    let db_path = app_state.db_path.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let provider = ArchiveProvider::new(Arc::clone(&lease.runtime));
        let data_dir = db_path.parent().ok_or("library data folder unavailable")?;
        let data_dir =
            canonicalize_visible(data_dir).map_err(|_| "library data folder unavailable")?;
        if op_library::is_link_path(&folder) {
            return Err("choose a regular download folder".to_string());
        }
        let folder = canonicalize_visible(&folder).map_err(|_| "download folder unavailable")?;
        if !folder.is_dir() || paths_overlap(&folder, &data_dir) {
            return Err(
                "choose a download folder outside the application data directory".to_string(),
            );
        }
        let detail = provider.detail(&id)?;
        if detail.entry.license_url != expected_license {
            return Err("the archive license changed. Search again before downloading".to_string());
        }
        cancelled(&lease.flag)?;
        let destinations = download_files(
            &lease.runtime,
            &detail,
            &folder,
            &lease.flag,
            |received, total| {
                let _ = on_event.send(CatalogDownloadEvent::Progress { received, total });
            },
        )?;
        let _ = on_event.send(CatalogDownloadEvent::Importing);
        let mut track_id = None;
        for destination in &destinations {
            track_id = Some(import_verified_file(
                &db_path,
                &data_dir,
                destination,
                &detail.entry,
            )?);
        }
        Ok(track_id)
    })
    .await
    .map_err(|_| "catalog download worker stopped".to_string())?
}

fn import_verified_file(
    db_path: &Path,
    data_dir: &Path,
    path: &Path,
    entry: &CatalogEntry,
) -> Result<i64, String> {
    let conn =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(|_| "download saved. Could not open the library for import")?;
    conn.busy_timeout(Duration::from_secs(5))
        .map_err(|_| "could not configure the library import")?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(|_| "could not configure the library import")?;
    let path = canonicalize_visible(path).map_err(|_| "the saved download is not accessible")?;
    op_library::scan_file_list(
        &conn,
        std::slice::from_ref(&path),
        &data_dir.join("art-cache"),
        &AtomicBool::new(false),
        |_| {},
        op_library::ScanOptions::default(),
    )
    .map_err(|_| "download saved. Could not import the audio file")?;
    // The attribution was built once at parse time, so every import
    // records exactly the credit line the Discover panel shows.
    let credit = entry.attribution.clone();
    conn.query_row(
        "UPDATE tracks SET source = 'internet_archive_netlabels', source_url = ?2,
                license = ?3, license_url = ?4, attribution = ?5 WHERE path = ?1 COLLATE NOCASE
         RETURNING id",
        (
            path.to_string_lossy(),
            &entry.source_url,
            &entry.license,
            &entry.license_url,
            credit,
        ),
        |row| row.get(0),
    )
    .map_err(|_| "download saved. The audio or its attribution could not be indexed".to_string())
}

/// The preview cache lives next to the library database (inside the
/// canonical app-data dir), so queue playback — which trusts imported DB
/// rows, unlike `player_load` — can load preview files while the webview
/// still gains no filesystem reach.
pub(crate) fn preview_cache_dir(db_path: &Path) -> PathBuf {
    db_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("preview-cache")
}

// Landing ("popular") cache: the empty-word search is the same result for
// a day, so it is written as small JSON next to the preview cache and
// served instantly on the next Discover open. Fresh data still refreshes
// behind it (stale-while-revalidate), so the display can only ever lag.
const LANDING_CACHE_FILE: &str = "discover-landing.json";
const LANDING_CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// Path of the landing cache inside `db_path`'s directory (same app-data
/// convention as the preview cache).
pub(crate) fn landing_cache_path(db_path: &Path) -> PathBuf {
    preview_cache_dir(db_path)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(LANDING_CACHE_FILE)
}

/// Reads the landing page from disk when it exists and is younger than
/// the TTL. Any problem (missing file, stale entry, corrupt JSON, a page
/// shape that no longer parses) is a cache miss, never an error: the
/// caller just fetches normally.
pub(crate) fn read_landing_cache(path: &Path) -> Option<CatalogPage> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    modified
        .elapsed()
        .ok()
        .filter(|age| *age < LANDING_CACHE_TTL)?;
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() as u64 > MAX_JSON {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

/// Writes the landing page to disk (atomic replace via a temp file in the
/// same directory). Failure is silently ignored: the cache is an
/// optimization, and a read-only app-data dir must not fail searches.
pub(crate) fn write_landing_cache(path: &Path, page: &CatalogPage) {
    if let Some(dir) = path.parent() {
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
        let temp = dir.join(format!(
            ".{}.{}.tmp",
            LANDING_CACHE_FILE,
            std::process::id()
        ));
        if serde_json::to_vec(page)
            .ok()
            .filter(|bytes| bytes.len() as u64 <= MAX_JSON)
            .and_then(|bytes| std::fs::write(&temp, bytes).ok())
            .and_then(|()| std::fs::rename(&temp, path).ok())
            .is_none()
        {
            let _ = std::fs::remove_file(&temp);
        }
    }
}

/// Empties and removes the preview cache, then recreates the directory:
/// called on app start and before every preview, which makes "cleaned on
/// start" the steady state and keeps the cap a per-session bound.
pub(crate) fn reset_preview_cache(dir: &Path) -> Result<PathBuf, String> {
    if dir.exists() {
        std::fs::remove_dir_all(dir).map_err(|_| "could not clear the preview cache")?;
    }
    std::fs::create_dir_all(dir).map_err(|_| "could not create the preview cache")?;
    Ok(dir.to_path_buf())
}

/// Deletes oldest-first until the cache holds at most `cap` bytes; missing
/// entries (concurrent removal) are skipped. Bounded work: one directory
/// read, then removals only while over the cap.
pub(crate) fn prune_preview_cache(dir: &Path, cap: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let metadata = entry.metadata().ok()?;
            if !metadata.is_file() {
                return None;
            }
            Some((metadata.modified().ok()?, metadata.len(), entry.path()))
        })
        .collect();
    let total: u64 = files.iter().map(|(_, size, _)| size).sum();
    if total <= cap {
        return;
    }
    files.sort();
    let mut remaining = total;
    for (_, size, path) in &files {
        if remaining <= cap {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            remaining -= size;
        }
    }
}

/// Downloads the item's verified audio files into the preview cache and
/// imports them into the library (license + attribution recorded), so
/// playback goes through the ordinary queue/engine path — bottom bar,
/// Resolve the first verified audio file's URL for a catalog item —
/// the streaming path's input. Same file-choice rules as downloads
/// (originals preferred, verified derivatives allowed, zips refused).
pub(crate) fn first_audio_url(
    runtime: &CatalogRuntime,
    id: &str,
) -> Result<(String, String), String> {
    let detail = parse_detail(&runtime.json_bytes(archive_url(&["metadata", id])?)?, id)?;
    let file = detail
        .files
        .first()
        .ok_or_else(|| NO_USABLE_AUDIO_MESSAGE.to_string())?;
    Ok((file.url.to_string(), detail.entry.license_url.clone()))
}

/// The stable no-usable-audio wording shared with the frontend's
/// classifier (discoverHelpers isNoAudioError).
pub(crate) const NO_USABLE_AUDIO_MESSAGE: &str =
    "no audio file of this item has a verifiable size and checksum";

/// Stream ("Listen" v2): resolve the item's verified audio URL and hand
/// it to the audio engine, which streams it progressively (range reader).
/// If the host does not support Range requests, the caller falls back to
/// the download-first preview path. The webview never fetches audio.
#[tauri::command]
pub(crate) async fn catalog_stream(
    state: State<'_, CatalogState>,
    app: tauri::AppHandle,
    id: String,
    expected_license: String,
) -> Result<(), String> {
    if !valid_id(&id) || expected_license.len() > 128 {
        return Err("the selected catalog item is unavailable".to_string());
    }
    let runtime = Arc::clone(&state.0);
    // Metadata fetch is quick and paced like every catalog call.
    let (url, license_url) =
        tauri::async_runtime::spawn_blocking(move || first_audio_url(&runtime, &id))
            .await
            .map_err(|_| "catalog preview worker stopped".to_string())??;
    if license_url != expected_license {
        return Err("the archive license changed. Search again before listening".to_string());
    }
    // Hand the URL straight to the player: the engine's open path streams
    // http(s) targets (crate media range reader, same allowlist posture).
    // Unsupported-range hosts surface RANGE_UNSUPPORTED_MSG so the
    // frontend can fall back to catalog_preview (download-first).
    super::player_load_url(&app, url)
}

/// Preview ("Listen"): downloads the item's verified audio into the
/// preview cache (size+sha1 checked, cache capped), imports it as a
/// normal local track and returns its id — so playback, the bottom bar,
/// license display, and the video gate all behave exactly like a local
/// file. The webview never fetches the audio itself.
#[tauri::command]
pub(crate) async fn catalog_preview(
    state: State<'_, CatalogState>,
    app_state: State<'_, AppState>,
    id: String,
    expected_license: String,
    on_event: Channel<CatalogDownloadEvent>,
) -> Result<i64, String> {
    if !valid_id(&id) || expected_license.len() > 128 || app_state.safe_mode_error.is_some() {
        return Err("the selected catalog item is unavailable".to_string());
    }
    let lease = DownloadLease::claim(Arc::clone(&state.0))?;
    let scan = Arc::clone(&app_state.scan);
    reserve_scan(&scan, Arc::clone(&lease.flag), Vec::new())?;
    // Rebuild the lease with the scan guard (field-by-field: DownloadLease
    // implements Drop, so struct-update cannot move out of it).
    let lease = DownloadLease {
        runtime: Arc::clone(&lease.runtime),
        flag: Arc::clone(&lease.flag),
        scan: Some(scan),
    };
    let db_path = app_state.db_path.clone();
    let runtime = Arc::clone(&state.0);
    tauri::async_runtime::spawn_blocking(move || {
        let provider = ArchiveProvider::new(Arc::clone(&runtime));
        let data_dir = db_path
            .parent()
            .ok_or_else(|| "library data folder unavailable".to_string())
            .and_then(|dir| {
                canonicalize_visible(dir).map_err(|_| "library data folder unavailable".to_string())
            })?;
        let detail = provider.detail(&id)?;
        if detail.entry.license_url != expected_license {
            return Err("the archive license changed. Search again before listening".to_string());
        }
        preview_to_cache(
            &runtime,
            &detail,
            &db_path,
            &data_dir,
            &lease.flag,
            |received, total| {
                let _ = on_event.send(CatalogDownloadEvent::Progress { received, total });
            },
        )
    })
    .await
    .map_err(|_| "catalog preview worker stopped".to_string())?
}

/// Imports an item's verified audio as a normal local track, so playback,
/// the bottom bar, license display, and the video gate all behave exactly
/// like a local file. Returns the first imported track id.
pub(crate) fn preview_to_cache(
    runtime: &CatalogRuntime,
    detail: &CatalogDetail,
    db_path: &Path,
    data_dir: &Path,
    cancel: &AtomicBool,
    emit: impl FnMut(u64, u64),
) -> Result<i64, String> {
    let cache_dir = reset_preview_cache(&preview_cache_dir(db_path))?;
    let destinations = download_files(runtime, detail, &cache_dir, cancel, emit)?;
    // Enforce the session cap after each preview: the cache now holds
    // every file downloaded so far, so pruning here keeps the whole
    // directory under PREVIEW_CACHE_CAP (200 MB) with oldest evicted
    // first; the next preview re-fetches anything evicted.
    prune_preview_cache(&cache_dir, PREVIEW_CACHE_CAP);
    let mut first_track = None;
    for destination in &destinations {
        let track_id = import_verified_file(db_path, data_dir, destination, &detail.entry)?;
        if first_track.is_none() {
            first_track = Some(track_id);
        }
    }
    first_track.ok_or_else(|| "the item contains no importable audio".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test entry factory: every field the unified model carries, filled
    /// with the canonical archive values.
    fn entry(id: &str) -> CatalogEntry {
        CatalogEntry {
            id: id.to_string(),
            provider: ARCHIVE_PROVIDER.to_string(),
            kind: KIND_AUDIO.to_string(),
            title: "t".into(),
            creator: "c".into(),
            license: "CC0 1.0".into(),
            license_url: "https://creativecommons.org/publicdomain/zero/1.0/".into(),
            attribution: "c — t (CC0 1.0)".into(),
            source_url: format!("https://archive.org/details/{id}"),
            duration: None,
            files: Vec::new(),
        }
    }

    #[test]
    fn catalog_search_refuses_missing_or_conflicting_licenses() {
        let bytes = include_bytes!("../tests/fixtures/netlabels-search.json");
        let results = parse_search(bytes, 1).unwrap();
        assert_eq!(results.items.len(), 1);
        // Unified provider shape: every result names its source and kind,
        // carries the built attribution line, and ships no files from a
        // search (files arrive only with the detail call).
        let item = &results.items[0];
        assert_eq!(item.id, "fixture-netlabel");
        assert_eq!(item.provider, "archive");
        assert_eq!(item.kind, "audio");
        assert_eq!(item.license, "CC BY 3.0");
        assert_eq!(
            item.attribution,
            "Fixture artist — Fixture album (CC BY 3.0)"
        );
        assert!(item.duration.is_none());
        assert!(item.files.is_empty());
        assert_eq!(results.skipped, 2);
    }

    #[test]
    fn catalog_download_requires_checked_audio() {
        let bytes = include_bytes!("../tests/fixtures/netlabels-metadata.json");
        let detail = parse_detail(bytes, "fixture-netlabel").unwrap();
        assert_eq!(detail.files.len(), 1);
        assert_eq!(detail.files[0].name, "Fixture tone.wav");
        assert_eq!(detail.files[0].size, 3);
        assert!(parse_detail(bytes, "different-item").is_err());
        let mut output = Vec::new();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        assert!(copy_verified(&b"abc"[..], &mut output, &detail.files[0], &cancel, |_| {}).is_ok());
        assert!(copy_verified(
            &b"abd"[..],
            &mut Vec::new(),
            &detail.files[0],
            &cancel,
            |_| {}
        )
        .is_err());
        assert!(copy_verified(
            &b"abcd"[..],
            &mut Vec::new(),
            &detail.files[0],
            &cancel,
            |_| {}
        )
        .is_err());
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(copy_verified(
            &b"abc"[..],
            &mut Vec::new(),
            &detail.files[0],
            &cancel,
            |_| {}
        )
        .is_err());
    }

    #[test]
    fn archive_origin_admits_only_the_archive_hosts() {
        assert!(archive_origin(
            &Url::parse("https://archive.org/metadata/x").unwrap()
        ));
        assert!(archive_origin(
            &Url::parse("https://ia123456.us.archive.org/x").unwrap()
        ));
        // Live-verified 2026-12: download redirects land on the newer
        // dn<digits>.{us,ca}.archive.org datanodes; both regions admit.
        assert!(archive_origin(
            &Url::parse("https://dn601303.us.archive.org/0/items/x").unwrap()
        ));
        assert!(archive_origin(
            &Url::parse("https://dn710806.ca.archive.org/0/items/x").unwrap()
        ));
        // Lookalikes and non-https origins must all be refused.
        let rejected = [
            "https://archive.org.evil.com/x",
            "https://evil.com/?u=archive.org",
            "https://iaXX.us.archive.org/x",
            "https://ia.us.archive.org/x",
            "https://ia1234.us.archive.org:8443/x",
            "http://archive.org/x",
            "https://user@archive.org/x",
            "https://archive.org@evil.com/x",
            "https://ia1234.example.us.archive.org/x",
            // Datanode shapes that exceed the allowlist: wrong region,
            // wrong prefix length, non-numeric node, hostile TLD.
            "https://dn710806.de.archive.org/x",
            "https://dn.us.archive.org/x",
            "https://dnXX.ca.archive.org/x",
            "https://dn1234.evil.ca.archive.org/x",
        ];
        for raw in rejected {
            assert!(
                !archive_origin(&Url::parse(raw).unwrap()),
                "{raw} must be refused"
            );
        }
    }

    #[test]
    fn valid_id_rejects_hostile_identifier_shapes() {
        for id in [
            "",
            ".hidden",
            "-leading-dash",
            "has space",
            "has/slash",
            "has\\backslash",
            "has:colon",
            "quoted\"id",
            "héllo",
        ] {
            assert!(!valid_id(id), "{id:?} must be refused");
        }
        // Over the 96-char identifier bound.
        assert!(!valid_id(&"a".repeat(97)));
        assert!(valid_id("fixture-netlabel"));
        assert!(valid_id("Fixture.01_a-b"));
    }

    #[test]
    fn checked_audio_file_rejects_path_like_and_oversized_names() {
        let base = serde_json::json!({
            "source": "original",
            "name": "track.wav",
            "size": "10",
            "sha1": "a".repeat(40),
        });
        // The unified projection: an accepted file exposes its absolute
        // archive download URL, format, and checksum through CatalogFile.
        let accepted = checked_audio_file(&base, "fixture-netlabel").unwrap();
        assert_eq!(
            accepted.url.to_string(),
            "https://archive.org/download/fixture-netlabel/track.wav"
        );
        assert_eq!(CatalogFile::from(&accepted).format, "wav");
        assert_eq!(
            CatalogFile::from(&accepted).checksum.as_deref(),
            Some(&accepted.checksum[..])
        );
        let mut hostile = base.clone();
        hostile["name"] = serde_json::json!("../escape.wav");
        assert!(checked_audio_file(&hostile, "fixture-netlabel").is_none());
        hostile["name"] = serde_json::json!("C:\\temp\\evil.wav");
        assert!(checked_audio_file(&hostile, "fixture-netlabel").is_none());
        hostile["name"] = serde_json::json!("bad\u{0}name.wav");
        assert!(checked_audio_file(&hostile, "fixture-netlabel").is_none());
        hostile["name"] = serde_json::json!("evil.mp4");
        assert!(checked_audio_file(&hostile, "fixture-netlabel").is_none());
        hostile["name"] = serde_json::json!("track.wav");
        hostile["size"] = serde_json::json!(MAX_AUDIO + 1);
        assert!(checked_audio_file(&hostile, "fixture-netlabel").is_none());
        hostile["size"] = serde_json::json!("10");
        hostile["sha1"] = serde_json::json!("xyz");
        assert!(checked_audio_file(&hostile, "fixture-netlabel").is_none());
        hostile["sha1"] = serde_json::json!("a".repeat(40));
        hostile["private"] = serde_json::json!(true);
        assert!(checked_audio_file(&hostile, "fixture-netlabel").is_none());
    }

    #[test]
    fn license_urls_outside_the_official_allowlist_are_refused() {
        for raw in [
            "https://creativecommons.org.evil.com/licenses/by/4.0/",
            "https://creativecommons.org/licenses/by-nc/4.0/",
            "https://creativecommons.org/licenses/by/4.0?utm=x",
            "https://creativecommons.org/licenses/by/4.0#frag",
            "https://user@creativecommons.org/licenses/by/4.0/",
            // A NON-default port is refused; the scheme-default :443 is
            // normalized away by url.port() and the stored URL is rebuilt
            // without it, so pin both sides of that policy.
            "https://creativecommons.org:8443/licenses/by/4.0/",
            "https://example.com/licenses/by/4.0/",
            "not a url",
        ] {
            assert!(license(raw).is_none(), "{raw} must be refused");
        }
        let (label, url) = license("https://creativecommons.org/licenses/by-sa/4.0/").unwrap();
        assert_eq!(label, "CC BY-SA 4.0");
        assert_eq!(url, "https://creativecommons.org/licenses/by-sa/4.0/");
        // Same origin via the explicit default port normalizes to the
        // canonical license URL (port dropped, path identical).
        let (_, url443) = license("https://creativecommons.org:443/licenses/by/4.0/").unwrap();
        assert_eq!(url443, "https://creativecommons.org/licenses/by/4.0/");
    }

    #[test]
    fn build_search_query_pins_license_and_ors_words() {
        let base = "collection:netlabels AND mediatype:audio AND licenseurl:*creativecommons.org* \
     AND -licenseurl:*by-nc* AND -licenseurl:*by-nd*";
        // No words: popular-items query, no term clause.
        assert_eq!(build_search_query(""), base);
        assert_eq!(build_search_query("   "), base);
        // One word: OR over title/creator/subject plus the bare ranking term.
        assert_eq!(
            build_search_query("ambient"),
            format!(
                "{base} AND (title:\"ambient\" OR creator:\"ambient\" OR subject:\"ambient\" \
                 OR \"ambient\")"
            )
        );
        // Multiple words stay OR-ed — a single rare word cannot empty the
        // result set the way the old AND-of-quoted-words query did.
        assert_eq!(
            build_search_query("night jazz"),
            format!(
                "{base} AND (title:\"night\" OR creator:\"night\" OR subject:\"night\" OR \"night\" \
                 OR title:\"jazz\" OR creator:\"jazz\" OR subject:\"jazz\" OR \"jazz\")"
            )
        );
        // Hyphenated words keep their hyphen; every word is pre-sanitized
        // by the command, so no Lucene metacharacter can reach the query.
        assert_eq!(
            build_search_query("lo-fi"),
            format!(
                "{base} AND (title:\"lo-fi\" OR creator:\"lo-fi\" OR subject:\"lo-fi\" \
                 OR \"lo-fi\")"
            )
        );
    }

    #[test]
    fn accumulate_pages_merges_until_enough_valid_items() {
        // A batch is ONE archive page (MAX_SEARCH_PAGES=1): sparse results
        // surface as-is and page 2 fetches only on demand (Next + the
        // frontend's prefetch), never inside the batch.
        let mut calls: Vec<u32> = Vec::new();
        let result = accumulate_pages(1, |page| {
            calls.push(page);
            let items = (0..5)
                .map(|index| entry(&format!("item-{page}-{index}")))
                .collect();
            Ok(CatalogPage {
                items,
                page,
                more: page < 4,
                skipped: 45,
            })
        })
        .unwrap();
        assert_eq!(calls, vec![1]);
        assert_eq!(result.items.len(), 5); // sparse page ships without continuation
        assert_eq!(result.page, 1);
        assert_eq!(result.skipped, 45);
        assert!(result.more);
    }

    #[test]
    fn accumulate_pages_stops_early_on_enough_or_dry() {
        // One page with plenty of valid items: never asks for page 2.
        let mut calls: Vec<u32> = Vec::new();
        let result = accumulate_pages(1, |page| {
            calls.push(page);
            let items = (0..MIN_VALID_ITEMS)
                .map(|index| entry(&format!("rich-{index}")))
                .collect();
            Ok(CatalogPage {
                items,
                page,
                more: true,
                skipped: 1,
            })
        })
        .unwrap();
        assert_eq!(calls, vec![1]);
        assert_eq!(result.items.len(), MIN_VALID_ITEMS);
        // A dry archive (more=false) also stops after one fetch.
        let mut calls: Vec<u32> = Vec::new();
        let result = accumulate_pages(1, |page| {
            calls.push(page);
            Ok(CatalogPage {
                items: Vec::new(),
                page,
                more: false,
                skipped: 3,
            })
        })
        .unwrap();
        assert_eq!(calls, vec![1]);
        assert!(result.items.is_empty());
        assert_eq!(result.skipped, 3);
    }

    #[test]
    fn accumulate_pages_caps_batch_size_and_honors_start_page() {
        // A never-dry archive with 1 valid item per page: the batch fetches
        // at most MAX_SEARCH_PAGES pages and reports the last consumed page
        // so the caller's next batch starts after it without overlap.
        let mut calls: Vec<u32> = Vec::new();
        let result = accumulate_pages(7, |page| {
            calls.push(page);
            Ok(CatalogPage {
                items: vec![entry(&format!("drip-{page}"))],
                page,
                more: true,
                skipped: 0,
            })
        })
        .unwrap();
        assert_eq!(
            calls,
            (7..=6 + MAX_SEARCH_PAGES).collect::<Vec<_>>().as_slice()
        );
        assert_eq!(result.page, 6 + MAX_SEARCH_PAGES);
        assert_eq!(result.items.len(), MAX_SEARCH_PAGES as usize);
    }

    #[test]
    fn parse_detail_prefers_originals_and_caps_within_bounds() {
        // Extend the fixture listing with several valid originals plus
        // noise: private and hostile entries must be skipped, and the kept
        // set must be capped at MAX_FILES_PER_ITEM per bucket.
        let mut value: Value =
            serde_json::from_slice(include_bytes!("../tests/fixtures/netlabels-metadata.json"))
                .unwrap();
        let valid = serde_json::json!({
            "source": "original",
            "size": "4",
            "sha1": "b".repeat(40),
        });
        let mut files = vec![
            serde_json::json!({"name": "private.wav", "source": "original", "private": true, "size": "5", "sha1": "c".repeat(40)}),
            serde_json::json!({"name": "../evil.wav", "source": "original", "size": "5", "sha1": "c".repeat(40)}),
            serde_json::json!({"name": "c.ogg", "source": "original", "size": "5"}), // no sha1
        ];
        for index in 0..(MAX_FILES_PER_ITEM + 4) {
            let mut entry = valid.clone();
            entry["name"] = serde_json::json!(format!("track-{index:02}.mp3"));
            files.push(entry);
        }
        value["files"] = serde_json::json!(files);
        let detail = parse_detail(
            serde_json::to_vec(&value).unwrap().as_slice(),
            "fixture-netlabel",
        )
        .unwrap();
        assert_eq!(detail.files.len(), MAX_FILES_PER_ITEM);
        for file in &detail.files {
            assert!(file.name.starts_with("track-"));
            assert_eq!(file.size, 4);
            assert!(file.original);
        }
    }

    #[test]
    fn parse_detail_falls_back_to_verified_derivatives_without_originals() {
        // Items uploaded as lossless over the size cap (or with no original
        // audio at all) still expose IA's verified VBR MP3 / Ogg Vorbis
        // re-encodes; the download must prefer originals but accept those.
        let mut value: Value =
            serde_json::from_slice(include_bytes!("../tests/fixtures/netlabels-metadata.json"))
                .unwrap();
        value["files"] = serde_json::json!([
            {"name": "album.zip", "source": "original", "size": "999999999", "sha1": "d".repeat(40)},
            {"name": "cover.jpg", "source": "original", "size": "128", "sha1": "e".repeat(40)},
            {"name": "track1.mp3", "source": "derivative", "size": "512", "sha1": "f".repeat(40)},
            {"name": "track1.ogg", "source": "derivative", "size": "640", "sha1": "0".repeat(40)}
        ]);
        let detail = parse_detail(
            serde_json::to_vec(&value).unwrap().as_slice(),
            "fixture-netlabel",
        )
        .unwrap();
        assert_eq!(detail.files.len(), 2);
        assert!(!detail.files[0].original);
        assert_eq!(detail.files[0].name, "track1.mp3");
        assert_eq!(detail.files[0].size, 512);
        assert_eq!(detail.files[1].name, "track1.ogg");
    }

    #[test]
    fn parse_detail_refuses_items_with_no_usable_audio() {
        // Zip-only uploads (an unextracted item) have no audio file with a
        // verifiable listing: the detail must fail with the plain message.
        let mut value: Value =
            serde_json::from_slice(include_bytes!("../tests/fixtures/netlabels-metadata.json"))
                .unwrap();
        value["files"] = serde_json::json!([
            {"name": "album.zip", "source": "original", "size": "4096", "sha1": "d".repeat(40)},
            {"name": "track.mp3", "source": "derivative", "size": "512"}
        ]);
        let error = parse_detail(
            serde_json::to_vec(&value).unwrap().as_slice(),
            "fixture-netlabel",
        )
        .unwrap_err();
        assert_eq!(
            error,
            "no audio file of this item has a verifiable size and checksum"
        );
    }

    #[test]
    fn checked_audio_file_accepts_derivatives_and_refuses_unknown_sources() {
        let base = serde_json::json!({
            "name": "track.ogg",
            "size": "10",
            "sha1": "a".repeat(40),
        });
        let mut derivative = base.clone();
        derivative["source"] = serde_json::json!("derivative");
        assert!(checked_audio_file(&derivative, "fixture-netlabel").is_some());
        let mut scraped = base.clone();
        scraped["source"] = serde_json::json!("metadata");
        assert!(checked_audio_file(&scraped, "fixture-netlabel").is_none());
        // A missing source field is refused too: IA audio listings always
        // carry one, and guessing would admit unclassified formats.
        assert!(checked_audio_file(&base, "fixture-netlabel").is_none());
    }

    #[test]
    #[ignore = "live network timing probe; run with --ignored for BEFORE/AFTER numbers"]
    fn timing_time_to_first_results_live() {
        let runtime = Arc::new(CatalogRuntime::default());
        let provider = ArchiveProvider::new(Arc::clone(&runtime));
        for term in ["", "ambient", "jazz", "lofi", "piano", "zzqxvnonsense"] {
            let start = Instant::now();
            let outcome = provider.search(term, 1);
            println!(
                "TIMING query={term:?} first_results={} items={} page={}",
                start.elapsed().as_millis(),
                outcome.as_ref().map(|page| page.items.len()).unwrap_or(0),
                outcome.as_ref().map(|page| page.page).unwrap_or(0),
            );
        }
    }

    #[test]
    fn merge_provider_pages_keeps_every_source_and_first_error_only_when_all_fail() {
        // Two providers succeed: items append, skipped adds, `more` is the
        // disjunction, and the page anchor is the LARGEST consumed page so
        // the caller's next batch never overlaps either source.
        let merged = merge_provider_pages(vec![
            Ok(CatalogPage {
                items: vec![entry("a-1")],
                page: 2,
                more: false,
                skipped: 1,
            }),
            Ok(CatalogPage {
                items: vec![entry("b-1"), entry("b-2")],
                page: 1,
                more: true,
                skipped: 3,
            }),
        ])
        .unwrap();
        assert_eq!(merged.items.len(), 3);
        assert_eq!(merged.page, 2);
        assert!(merged.more);
        assert_eq!(merged.skipped, 4);
        assert_eq!(merged.items[0].id, "a-1");
        // One provider failing is not a failed search.
        let merged = merge_provider_pages(vec![
            Ok(CatalogPage {
                items: vec![entry("a-1")],
                page: 1,
                more: false,
                skipped: 0,
            }),
            Err("the catalog is rate limited. Wait before retrying".to_string()),
        ])
        .unwrap();
        assert_eq!(merged.items.len(), 1);
        // Every provider failing: the FIRST error surfaces (offline wording).
        let error = merge_provider_pages(vec![
            Err("catalog unavailable. Check your connection and retry".to_string()),
            Err("second".to_string()),
        ])
        .unwrap_err();
        assert!(error.contains("catalog unavailable"));
    }

    #[test]
    fn build_search_url_requests_only_the_needed_fields() {
        let url = build_search_url("collection:netlabels", 2).unwrap();
        let pairs: Vec<(String, String)> = url
            .query_pairs()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        // Trim: 30 rows, not 50.
        assert!(pairs.contains(&("rows".to_string(), "30".to_string())));
        assert!(pairs.contains(&("page".to_string(), "2".to_string())));
        // The field list is exactly what the unified model reads.
        let fields: Vec<String> = pairs
            .iter()
            .filter(|(key, _)| key == "fl[]")
            .map(|(_, value)| value.clone())
            .collect();
        assert_eq!(
            fields,
            vec![
                "identifier",
                "title",
                "creator",
                "mediatype",
                "collection",
                "licenseurl",
                "access-restricted-item"
            ]
        );
    }

    #[test]
    fn landing_cache_round_trips_and_expires() {
        let dir = std::env::temp_dir().join(format!("waveroost-landing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("discover-landing.json");
        assert!(read_landing_cache(&path).is_none(), "missing file = miss");
        let page = CatalogPage {
            items: vec![entry("landing-1")],
            page: 1,
            more: true,
            skipped: 2,
        };
        write_landing_cache(&path, &page);
        let cached = read_landing_cache(&path).unwrap();
        assert_eq!(cached.items.len(), 1);
        assert_eq!(cached.items[0].id, "landing-1");
        assert_eq!(cached.skipped, 2);
        assert!(cached.more);
        // A stale file (older than the TTL) is a miss.
        let old =
            std::time::SystemTime::now() - LANDING_CACHE_TTL - std::time::Duration::from_secs(5);
        let handle = std::fs::File::options().write(true).open(&path).unwrap();
        handle.set_modified(old).unwrap();
        drop(handle);
        assert!(read_landing_cache(&path).is_none(), "stale = miss");
        // Corrupt JSON is a miss, never an error.
        std::fs::write(&path, b"{not json").unwrap();
        assert!(read_landing_cache(&path).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_cache_reset_and_prune_stay_bounded_and_ordered() {
        let dir = std::env::temp_dir().join(format!("waveroost-preview-{}", std::process::id()));
        let cache = reset_preview_cache(&dir).unwrap();
        assert!(cache.is_dir());
        // reset on an existing directory wipes prior content.
        std::fs::write(cache.join("stale.bin"), b"old").unwrap();
        let cache = reset_preview_cache(&cache).unwrap();
        assert!(!cache.join("stale.bin").exists());
        // Three files with distinct mtimes; prune must drop the OLDEST
        // first until the total fits the cap.
        let write = |name: &str, bytes: usize, age_secs: u64| {
            let path = cache.join(name);
            let mut handle = std::fs::File::create(&path).unwrap();
            std::io::Write::write_all(&mut handle, &vec![0u8; bytes]).unwrap();
            handle
                .set_modified(
                    std::time::SystemTime::now() - std::time::Duration::from_secs(age_secs),
                )
                .unwrap();
        };
        write("a.bin", 40, 300);
        write("b.bin", 40, 200);
        write("c.bin", 40, 100);
        prune_preview_cache(&cache, 90);
        assert!(!cache.join("a.bin").exists(), "oldest file must go first");
        assert!(cache.join("b.bin").exists());
        assert!(cache.join("c.bin").exists());
        // A cap above the total removes nothing.
        prune_preview_cache(&cache, 1 << 30);
        assert!(cache.join("b.bin").exists());
        // A missing directory is a no-op, never a panic.
        prune_preview_cache(&cache.join("absent"), 90);
        let _ = std::fs::remove_dir_all(&cache);
    }
}
