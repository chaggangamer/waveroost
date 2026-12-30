//! Discover V2 catalog providers (ADR-005): Openverse, Wikimedia Commons,
//! and Jamendo behind the Wave-A `CatalogProvider` trait. This module is a
//! child of `catalog` on purpose: the result model's fields are
//! module-private by design, so only catalog descendants may construct
//! `CatalogEntry` / `CatalogFile` / `CatalogDetail` / `AudioFile`.

use std::io::Read;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use reqwest::blocking::Client;
use reqwest::{redirect, Url};
use serde_json::Value;

use super::{
    license, valid_id, AudioFile, CatalogDetail, CatalogEntry, CatalogFile, CatalogPage,
    CatalogProvider, MAX_AUDIO, MAX_JSON, MAX_PAGE,
};

// One shared HTTPS-only client for every non-archive provider. Redirects
// are refused outright: a 3xx could otherwise land a "verified" URL on an
// unlisted host before any allowlist check sees it, and every endpoint
// used here answers 200 directly.
static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();

/// One provider's own pacing slot: requests on this provider are spaced at
/// least `min_interval` apart, and OTHER providers never wait on it. The
/// slot is held only until the request is sent (never during the
/// transfer), so a slow response cannot stall anyone else.
pub(crate) struct Pacer {
    min_interval: Duration,
    last: Mutex<Option<Instant>>,
}

impl Pacer {
    pub(crate) const fn new(min_interval: Duration) -> Self {
        Self {
            min_interval,
            last: Mutex::new(None),
        }
    }

    /// Blocks until at least `min_interval` has passed since this slot's
    /// previous request, then records this one. Poisoning can only follow
    /// a panic in this tiny critical section; the timestamp is
    /// recoverable, so the guard is unwrapped.
    pub(crate) fn wait(&self) {
        let mut last = self
            .last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(previous) = *last {
            std::thread::sleep(self.min_interval.saturating_sub(previous.elapsed()));
        }
        *last = Some(Instant::now());
    }
}

// Archive keeps its 1 req/s slot (catalog.rs). Openverse's anonymous
// search budget, live-checked 2026-12 from the x-ratelimit headers and
// confirmed by Openverse's own issue tracker, is 20 requests/minute burst
// and 200 requests/day sustained — one search is one request, and 3.5 s
// spacing keeps the burst headroom below the documented 20/min.
const OPENVERSE_MIN_INTERVAL: Duration = Duration::from_millis(3500);

fn provider_client() -> Result<&'static Client, String> {
    CLIENT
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
                .redirect(redirect::Policy::none())
                .build()
                .map_err(|_| "could not initialize the catalog connection".to_string())
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn provider_json(url: &Url, pacer: &Pacer) -> Result<Vec<u8>, String> {
    pacer.wait();
    let response = provider_client()?
        .get(url.clone())
        .timeout(Duration::from_secs(20))
        .send()
        .map_err(|_| "catalog unavailable. Check your connection and retry".to_string())?;
    if response.status().as_u16() == 429 {
        return Err("the catalog is rate limited. Wait before retrying".to_string());
    }
    if !response.status().is_success() {
        return Err("the catalog item or search is unavailable".to_string());
    }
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
        .map_err(|_| "could not read the catalog response".to_string())?;
    if bytes.len() as u64 > MAX_JSON {
        return Err("catalog response exceeds the size limit".to_string());
    }
    Ok(bytes)
}

/// The only URL shape a provider result may carry: HTTPS, no credentials,
/// no non-default port, an exactly allow-listed host, no fragment. File
/// URLs may keep their query (the Jamendo storage host selects the file
/// through it); landing pages may not.
fn checked_url(raw: &str, hosts: &[&str], allow_query: bool) -> Option<Url> {
    let url = Url::parse(raw.trim()).ok()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !hosts.contains(&url.host_str()?)
        || url.fragment().is_some()
        || (!allow_query && url.query().is_some())
    {
        return None;
    }
    Some(url)
}

fn num(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn bounded(text: &str) -> bool {
    !text.is_empty() && text.len() <= 512
}

fn clean_term(term: &str) -> String {
    term.chars()
        .filter(|character| {
            character.is_alphanumeric() || character.is_whitespace() || *character == '-'
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn attribution_line(creator: &str, title: &str, license_label: &str) -> String {
    format!("{creator} — {title} ({license_label})")
}

fn sha1_ok(checksum: &str) -> bool {
    checksum.len() == 40 && checksum.bytes().all(|byte| byte.is_ascii_hexdigit())
}

// ---------------------------------------------------------------------------
// Openverse (audio only)
// ---------------------------------------------------------------------------

// Live-recorded 2026-12 (ADR-005): the hosts Openverse audio results
// actually pointed at during the probe queries. Anything else is refused
// at parse time; a new host joins only after a fresh live check.
const OPENVERSE_FILE_HOSTS: &[&str] = &["prod-1.storage.jamendo.com", "cdn.freesound.org"];
const OPENVERSE_LANDING_HOSTS: &[&str] =
    &["www.jamendo.com", "freesound.org", "commons.wikimedia.org"];

/// Openverse is anonymous (its documented budget applies: 20 req/min burst
/// and 200 req/day sustained for unauthenticated callers) and audio-only;
/// NC/ND results are refused here by the shared strict license allowlist.
pub(crate) struct OpenverseProvider {
    pacer: Pacer,
}

impl Default for OpenverseProvider {
    fn default() -> Self {
        Self {
            pacer: Pacer::new(OPENVERSE_MIN_INTERVAL),
        }
    }
}

fn openverse_entry(raw: &Value) -> Option<CatalogEntry> {
    let id = raw.get("id")?.as_str()?;
    if !valid_id(id) {
        return None;
    }
    let title = raw.get("title")?.as_str()?.trim();
    let creator = raw.get("creator")?.as_str()?.trim();
    if !bounded(title) || !bounded(creator) {
        return None;
    }
    // The license URL is the authority; the short code is display data.
    let (label, license_url) = license(raw.get("license_url")?.as_str()?)?;
    // The file host must be allow-listed, and the size is checked only
    // when the provider publishes one (Openverse leaves it null for most
    // music items — the detail call refuses those instead).
    checked_url(raw.get("url")?.as_str()?, OPENVERSE_FILE_HOSTS, true)?;
    if let Some(size) = num(raw.get("filesize")) {
        if size == 0 || size > MAX_AUDIO {
            return None;
        }
    }
    let landing = checked_url(
        raw.get("foreign_landing_url")?.as_str()?,
        OPENVERSE_LANDING_HOSTS,
        false,
    )?
    .to_string();
    let attribution = match raw.get("attribution").and_then(Value::as_str) {
        Some(text) if text.len() <= 512 => text.to_string(),
        _ => attribution_line(creator, title, &label),
    };
    // Openverse durations are milliseconds.
    let duration = num(raw.get("duration"))
        .filter(|ms| *ms > 0)
        .map(|ms| ms / 1000);
    Some(CatalogEntry {
        id: id.to_string(),
        provider: "openverse".to_string(),
        kind: "audio".to_string(),
        title: title.to_string(),
        creator: creator.to_string(),
        license: label,
        license_url,
        attribution,
        source_url: landing,
        duration,
        files: Vec::new(),
    })
}

fn openverse_file(raw: &Value) -> Result<CatalogFile, String> {
    let url = checked_url(
        raw.get("url").and_then(Value::as_str).unwrap_or(""),
        OPENVERSE_FILE_HOSTS,
        true,
    )
    .ok_or("the item file is not on an approved host".to_string())?;
    let size = num(raw.get("filesize"))
        .filter(|size| *size > 0 && *size <= MAX_AUDIO)
        .ok_or("this item does not publish a usable file size".to_string())?;
    let format = raw
        .get("filetype")
        .and_then(Value::as_str)
        .filter(|text| {
            !text.is_empty()
                && text.len() <= 8
                && text.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
        .map(|text| text.to_ascii_lowercase())
        .or_else(|| {
            Path::new(url.path())
                .extension()
                .and_then(|extension| extension.to_str())
                .map(|extension| extension.to_ascii_lowercase())
        })
        .ok_or("the item file format is unknown".to_string())?;
    Ok(CatalogFile {
        url: url.to_string(),
        format,
        size,
        // Openverse publishes no file checksums: the field stays empty and
        // every consumer must treat these candidates as unverified.
        checksum: None,
    })
}

impl CatalogProvider for OpenverseProvider {
    fn search(&self, term: &str, page: u32) -> Result<CatalogPage, String> {
        if !(1..=MAX_PAGE).contains(&page) {
            return Err("invalid catalog page".to_string());
        }
        let mut url = Url::parse("https://api.openverse.org/v1/audio/")
            .map_err(|_| "invalid catalog endpoint".to_string())?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("page_size", "20");
            query.append_pair("page", &page.to_string());
            let cleaned = clean_term(term);
            if !cleaned.is_empty() {
                query.append_pair("q", &cleaned);
            }
        }
        let value: Value = serde_json::from_slice(&provider_json(&url, &self.pacer)?)
            .map_err(|_| "the catalog returned invalid data".to_string())?;
        let results = value
            .get("results")
            .and_then(Value::as_array)
            .ok_or_else(|| "catalog entries are missing".to_string())?;
        let items: Vec<_> = results.iter().filter_map(openverse_entry).collect();
        let skipped = results.len() - items.len();
        // Openverse caps every query at 240 results (ADR-005); page_count
        // already encodes that ceiling, so `more` trusts it directly.
        let page_count = num(value.get("page_count")).unwrap_or(0);
        Ok(CatalogPage {
            items,
            page,
            more: page < MAX_PAGE && u64::from(page) < page_count,
            skipped,
        })
    }

    fn detail(&self, id: &str) -> Result<CatalogDetail, String> {
        if !valid_id(id) {
            return Err("the selected catalog item is unavailable".to_string());
        }
        let url = Url::parse(&format!("https://api.openverse.org/v1/audio/{id}/"))
            .map_err(|_| "invalid catalog endpoint".to_string())?;
        let value: Value = serde_json::from_slice(&provider_json(&url, &self.pacer)?)
            .map_err(|_| "the item metadata is invalid".to_string())?;
        let entry = openverse_entry(&value)
            .filter(|entry| entry.id == id)
            .ok_or("the item has no verified open license or approved file host".to_string())?;
        let file = openverse_file(&value)?;
        Ok(CatalogDetail {
            entry: CatalogEntry {
                files: vec![file],
                ..entry
            },
            // No provider checksum exists, so the verified-download list
            // stays empty: these candidates can never pass size+checksum
            // verification and must not pretend otherwise.
            files: Vec::new(),
        })
    }
}

// ---------------------------------------------------------------------------
// Wikimedia Commons (audio + video)
// ---------------------------------------------------------------------------

const COMMONS_FILE_HOSTS: &[&str] = &["upload.wikimedia.org"];
const COMMONS_LANDING_HOSTS: &[&str] = &["commons.wikimedia.org"];

/// Commons is anonymous; Wikimedia's User-Agent policy and API etiquette
/// apply (ADR-005). Audio comes from `imageinfo` (sha1 + size published),
/// video from `videoinfo` (WebM originals + VP9-WebM transcodes; OGV is
/// refused outright).
pub(crate) struct CommonsProvider {
    // Wikimedia API etiquette (1 req/s) on this provider's own slot.
    pacer: Pacer,
}

impl Default for CommonsProvider {
    fn default() -> Self {
        Self {
            pacer: Pacer::new(Duration::from_secs(1)),
        }
    }
}

fn commons_url(params: &[(&str, String)]) -> Result<Url, String> {
    let mut url = Url::parse("https://commons.wikimedia.org/w/api.php")
        .map_err(|_| "invalid catalog endpoint".to_string())?;
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("action", "query");
        query.append_pair("format", "json");
        for (key, value) in params {
            query.append_pair(key, value);
        }
    }
    Ok(url)
}

fn commons_ext<'a>(info: &'a Value, key: &str) -> Option<&'a str> {
    info.get("extmetadata")?.get(key)?.get("value")?.as_str()
}

/// Commons artist/attribution fields arrive as HTML fragments. Only the
/// text content survives: tags are dropped and the entities MediaWiki
/// emits for author names are decoded — anything else would leak markup
/// into the stored attribution line.
fn strip_html(rough: &str) -> String {
    let mut text = String::with_capacity(rough.len());
    let mut in_tag = false;
    for character in rough.chars() {
        match character {
            '<' => in_tag = true,
            '>' => in_tag = false,
            plain if !in_tag => text.push(plain),
            _ => {}
        }
    }
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Commons hands out deed links ("http://…/publicdomain/zero/1.0/deed.en");
/// the strict allowlist only accepts the canonical license paths, so the
/// deed segment is dropped first. The rebuilt canonical URL is HTTPS
/// because `license()` reconstructs it.
fn commons_license_url(info: &Value) -> Option<(String, String)> {
    let raw = commons_ext(info, "LicenseUrl")?;
    let url = Url::parse(raw.trim()).ok()?;
    if url.host_str() != Some("creativecommons.org") {
        return None;
    }
    let path = url.path().trim_end_matches('/');
    let path = path.strip_suffix("deed.en").unwrap_or(path);
    license(&format!("https://creativecommons.org{path}"))
}

/// The File: page title minus its namespace prefix, bounded and stripped
/// of anything that could not become a plain destination filename.
fn commons_file_name(page: &Value) -> Option<String> {
    let title = page.get("title")?.as_str()?;
    let name = title.strip_prefix("File:")?;
    if name.is_empty()
        || name.len() > 192
        || name.contains(['/', '\\', ':'])
        || name.chars().any(char::is_control)
    {
        return None;
    }
    Some(name.to_string())
}

fn commons_duration(info: &Value) -> Option<u64> {
    info.get("duration")
        .and_then(Value::as_f64)
        .filter(|seconds| *seconds > 0.0)
        .map(|seconds| seconds as u64)
}

type CommonsParts = (CatalogEntry, Vec<CatalogFile>, Vec<AudioFile>);

fn commons_audio_parts(page: &Value) -> Option<CommonsParts> {
    let name = commons_file_name(page)?;
    let (title, extension) = name.rsplit_once('.')?;
    let extension = extension.to_ascii_lowercase();
    // The library's supported set is the authority: opus-only and other
    // unplayable uploads never reach the list (ADR-005).
    if !op_library::SUPPORTED_EXTENSIONS.contains(&extension.as_str()) {
        return None;
    }
    let info = page.get("imageinfo")?.as_array()?.first()?;
    let checksum = info.get("sha1")?.as_str()?;
    let size = num(info.get("size"))?;
    if !sha1_ok(checksum) || size == 0 || size > MAX_AUDIO {
        return None;
    }
    let (label, license_url) = commons_license_url(info)?;
    let creator = strip_html(commons_ext(info, "Artist").unwrap_or(""));
    if !bounded(&creator) {
        return None;
    }
    // The File: page carries its landing URL as a top-level imageinfo /
    // videoinfo field, outside the extmetadata filter set.
    let landing = checked_url(
        info.get("descriptionurl")
            .and_then(Value::as_str)
            .unwrap_or(""),
        COMMONS_LANDING_HOSTS,
        false,
    )?
    .to_string();
    let url = checked_url(info.get("url")?.as_str()?, COMMONS_FILE_HOSTS, true)?;
    let id = page.get("pageid")?.as_u64()?.to_string();
    let attribution = attribution_line(&creator, title, &label);
    let entry = CatalogEntry {
        id,
        provider: "commons".to_string(),
        kind: "audio".to_string(),
        title: title.to_string(),
        creator,
        license: label,
        license_url,
        attribution,
        source_url: landing,
        duration: commons_duration(info),
        files: Vec::new(),
    };
    let file = CatalogFile {
        url: url.to_string(),
        format: extension.clone(),
        size,
        checksum: Some(checksum.to_ascii_lowercase()),
    };
    let audio = AudioFile {
        name,
        url,
        format: extension,
        size,
        checksum: checksum.to_ascii_lowercase(),
        original: true,
    };
    Some((entry, vec![file], vec![audio]))
}

fn commons_video_parts(page: &Value) -> Option<CommonsParts> {
    let name = commons_file_name(page)?;
    let title = name.rsplit_once('.')?.0.to_string();
    let info = page.get("videoinfo")?.as_array()?.first()?;
    let mime = info.get("mime")?.as_str()?;
    let checksum = info.get("sha1")?.as_str().unwrap_or("");
    let size = num(info.get("size")).unwrap_or(0);
    let (label, license_url) = commons_license_url(info)?;
    let creator = strip_html(commons_ext(info, "Artist").unwrap_or(""));
    if !bounded(&creator) {
        return None;
    }
    let landing = checked_url(
        info.get("descriptionurl")
            .and_then(Value::as_str)
            .unwrap_or(""),
        COMMONS_LANDING_HOSTS,
        false,
    )?
    .to_string();
    let duration = info
        .get("duration")
        .and_then(Value::as_f64)
        .filter(|seconds| *seconds > 0.0);
    let mut files: Vec<CatalogFile> = Vec::new();
    // Transcodes come first: they are the smaller, reliably playable
    // shapes, and the original only joins when it is itself WebM/MP4.
    if let Some(derivatives) = info.get("derivatives").and_then(Value::as_array) {
        for derivative in derivatives {
            let kind = derivative.get("type").and_then(Value::as_str).unwrap_or("");
            if !(kind.starts_with("video/webm") || kind.starts_with("video/mp4")) {
                continue;
            }
            // A broken derivative skips only itself, never the item.
            let Some(src) = derivative.get("src").and_then(Value::as_str) else {
                continue;
            };
            let Some(url) = checked_url(src, COMMONS_FILE_HOSTS, true) else {
                continue;
            };
            let Some(transcode_key) = derivative.get("transcodekey").and_then(Value::as_str) else {
                continue;
            };
            // Transcode sizes are not published; the only honest estimate
            // is bandwidth × duration, and only when both sides are known.
            let (Some(bandwidth), Some(seconds)) = (num(derivative.get("bandwidth")), duration)
            else {
                continue;
            };
            let estimated = (bandwidth as f64 / 8.0 * seconds).ceil() as u64;
            if estimated == 0 || estimated > MAX_AUDIO {
                continue;
            }
            let Some((_, transcode_ext)) = transcode_key.rsplit_once('.') else {
                continue;
            };
            files.push(CatalogFile {
                url: url.to_string(),
                format: transcode_ext.to_ascii_lowercase(),
                size: estimated,
                // Transcodes carry no hash: checksum stays "not provided".
                checksum: None,
            });
        }
    }
    let mut verified: Vec<AudioFile> = Vec::new();
    // OGV originals (and any other container) fall through to the
    // transcode list alone; WebM/MP4 originals additionally join as
    // checksum-verified candidates.
    let original = if mime == "video/webm" || mime == "video/mp4" {
        let extension = mime.strip_prefix("video/")?.to_string();
        if sha1_ok(checksum) && size > 0 && size <= MAX_AUDIO {
            checked_url(
                info.get("url").and_then(Value::as_str).unwrap_or(""),
                COMMONS_FILE_HOSTS,
                true,
            )
            .map(|url| (url, extension))
        } else {
            None
        }
    } else {
        None
    };
    if let Some((url, original_ext)) = original {
        files.push(CatalogFile {
            url: url.to_string(),
            format: original_ext.clone(),
            size,
            checksum: Some(checksum.to_ascii_lowercase()),
        });
        verified.push(AudioFile {
            name: name.clone(),
            url,
            format: original_ext,
            size,
            checksum: checksum.to_ascii_lowercase(),
            original: true,
        });
    }
    if files.is_empty() {
        return None;
    }
    let entry = CatalogEntry {
        id: page.get("pageid")?.as_u64()?.to_string(),
        provider: "commons".to_string(),
        kind: "video".to_string(),
        title: title.to_string(),
        attribution: attribution_line(creator.as_str(), &title, label.as_str()),
        creator,
        license: label,
        license_url,
        source_url: landing,
        duration: duration.map(|seconds| seconds as u64),
        files: Vec::new(),
    };
    Some((entry, files, verified))
}

/// One Commons search page for `kind` ("audio" | "video"): items, skipped
/// count, and whether the API offered a continuation.
fn commons_search_page(
    kind: &str,
    term: &str,
    offset: u32,
    pacer: &Pacer,
) -> Result<(Vec<CatalogEntry>, usize, bool), String> {
    let mut search = format!("filetype:{kind}");
    if !term.is_empty() {
        search.push(' ');
        search.push_str(term);
    }
    let mut params: Vec<(&str, String)> = vec![
        ("generator", "search".to_string()),
        ("gsrsearch", search),
        ("gsrnamespace", "6".to_string()),
        ("gsrlimit", "20".to_string()),
        ("gsroffset", offset.to_string()),
        (
            "prop",
            if kind == "audio" {
                "imageinfo"
            } else {
                "videoinfo"
            }
            .to_string(),
        ),
    ];
    if kind == "audio" {
        params.push(("iiprop", "url|size|sha1|mime|extmetadata".to_string()));
        params.push((
            "iiextmetadatafilter",
            "LicenseShortName|LicenseUrl|Artist|AttributionRequired".to_string(),
        ));
    } else {
        params.push((
            "viprop",
            "url|size|sha1|mime|extmetadata|derivatives".to_string(),
        ));
        params.push((
            "viextmetadatafilter",
            "LicenseShortName|LicenseUrl|Artist|AttributionRequired".to_string(),
        ));
    }
    let url = commons_url(&params)?;
    let value: Value = serde_json::from_slice(&provider_json(&url, pacer)?)
        .map_err(|_| "the catalog returned invalid data".to_string())?;
    // CirrusSearch answers "too busy" transiently (live 2026-12): that is
    // an empty page for our purposes — the caller continues, not an error.
    let Some(pages) = value
        .get("query")
        .and_then(|query| query.get("pages"))
        .and_then(Value::as_object)
    else {
        return Ok((Vec::new(), 0, false));
    };
    let mut items = Vec::new();
    for page in pages.values() {
        let parsed = if kind == "audio" {
            commons_audio_parts(page).map(|(entry, _, _)| entry)
        } else {
            commons_video_parts(page).map(|(entry, _, _)| entry)
        };
        if let Some(entry) = parsed {
            items.push(entry);
        }
    }
    let skipped = pages.len() - items.len();
    let more = value.get("continue").is_some();
    Ok((items, skipped, more))
}

fn commons_detail_page(id: &str, video: bool, pacer: &Pacer) -> Result<Value, String> {
    let mut params: Vec<(&str, String)> = vec![
        ("pageids", id.to_string()),
        (
            "prop",
            if video { "videoinfo" } else { "imageinfo" }.to_string(),
        ),
    ];
    if video {
        params.push((
            "viprop",
            "url|size|sha1|mime|extmetadata|derivatives".to_string(),
        ));
        params.push((
            "viextmetadatafilter",
            "LicenseShortName|LicenseUrl|Artist|AttributionRequired".to_string(),
        ));
    } else {
        params.push(("iiprop", "url|size|sha1|mime|extmetadata".to_string()));
        params.push((
            "iiextmetadatafilter",
            "LicenseShortName|LicenseUrl|Artist|AttributionRequired".to_string(),
        ));
    }
    let url = commons_url(&params)?;
    let value: Value = serde_json::from_slice(&provider_json(&url, pacer)?)
        .map_err(|_| "the item metadata is invalid".to_string())?;
    value
        .get("query")
        .and_then(|query| query.get("pages"))
        .and_then(Value::as_object)
        .and_then(|pages| pages.values().next().cloned())
        .ok_or_else(|| "the catalog item is unavailable".to_string())
}

impl CatalogProvider for CommonsProvider {
    fn search(&self, term: &str, page: u32) -> Result<CatalogPage, String> {
        if !(1..=MAX_PAGE).contains(&page) {
            return Err("invalid catalog page".to_string());
        }
        let cleaned = clean_term(term);
        // Audio and video run as two stateless searches per page (paced
        // 1 req/s each on Commons' own slot) and merge into one page.
        let offset = (page - 1) * 20;
        let (audio_items, audio_skipped, audio_more) =
            commons_search_page("audio", &cleaned, offset, &self.pacer)?;
        let (video_items, video_skipped, video_more) =
            commons_search_page("video", &cleaned, offset, &self.pacer)?;
        let mut items = audio_items;
        items.extend(video_items);
        Ok(CatalogPage {
            items,
            page,
            more: page < MAX_PAGE && (audio_more || video_more),
            skipped: audio_skipped + video_skipped,
        })
    }

    fn detail(&self, id: &str) -> Result<CatalogDetail, String> {
        if !valid_id(id) || id.len() > 16 || !id.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err("the selected catalog item is unavailable".to_string());
        }
        // MediaWiki is stateless: the detail is the same query pinned to
        // one pageid. Video first; audio items answer with imageinfo.
        let mut page = commons_detail_page(id, true, &self.pacer)?;
        let parts = if page
            .get("videoinfo")
            .and_then(Value::as_array)
            .is_some_and(|info| !info.is_empty())
        {
            commons_video_parts(&page)
        } else {
            page = commons_detail_page(id, false, &self.pacer)?;
            commons_audio_parts(&page).map(|(entry, mut files, audio)| {
                files.truncate(1);
                (entry, files, audio)
            })
        }
        .ok_or("the item has no verified open license or usable file".to_string())?;
        let (mut entry, files, verified) = parts;
        entry.files = files;
        Ok(CatalogDetail {
            entry,
            files: verified,
        })
    }
}

// ---------------------------------------------------------------------------
// Jamendo (audio, client_id required)
// ---------------------------------------------------------------------------

// The storage host observed live for audiodownload/Openverse file URLs
// (ADR-005); a new host joins only after a fresh live check.
const JAMENDO_FILE_HOSTS: &[&str] = &["prod-1.storage.jamendo.com"];
// Format preference (ADR-005): the storage URL's format parameter picks
// the file; the 96kbit mp31 and anything unknown is refused.
const JAMENDO_FORMATS: &[&str] = &["mp32", "ogg", "flac"];

/// Jamendo needs a `client_id` on every call; it arrives through a
/// Settings field the lead wires. An empty id leaves the provider
/// disabled instead of calling Jamendo with a broken credential.
pub(crate) struct JamendoProvider {
    client_id: String,
    // Jamendo's documented etiquette on its own slot (1 req/s).
    pacer: Pacer,
}

impl JamendoProvider {
    pub(crate) fn new(client_id: String) -> Self {
        Self {
            client_id,
            pacer: Pacer::new(Duration::from_secs(1)),
        }
    }

    fn enabled(&self) -> bool {
        (1..=64).contains(&self.client_id.len())
            && self
                .client_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    }
}

/// Jamendo licenses are carried as data, not filtered here (ADR-005):
/// NC variants stay visible for the owner's strict-filter decision, ND
/// variants are refused because no downstream use of ours honors them.
fn jamendo_license(raw: &str) -> Option<(String, String)> {
    let url = Url::parse(raw.trim()).ok()?;
    if url.scheme() != "https"
        || url.host_str() != Some("creativecommons.org")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let path = url.path().strip_prefix('/')?.trim_end_matches('/');
    let parts = path.split('/').collect::<Vec<_>>();
    let (label, suffix) = match parts.as_slice() {
        ["licenses", kind @ ("by" | "by-sa" | "by-nc" | "by-nc-sa"), version @ ("1.0" | "2.0" | "2.5" | "3.0" | "4.0")] =>
        {
            let name = match *kind {
                "by" => "CC BY",
                "by-sa" => "CC BY-SA",
                "by-nc" => "CC BY-NC",
                _ => "CC BY-NC-SA",
            };
            (
                format!("{name} {version}"),
                format!("licenses/{kind}/{version}"),
            )
        }
        ["publicdomain", "zero", "1.0"] => {
            ("CC0 1.0".to_string(), "publicdomain/zero/1.0".to_string())
        }
        _ => return None,
    };
    Some((label, format!("https://creativecommons.org/{suffix}/")))
}

/// One Jamendo track row → (entry, storage URL, format). None when the
/// row is not listable: missing data, refused license, the artist's
/// download opt-out, or a download outside the approved host/formats.
fn jamendo_parts(raw: &Value) -> Option<(CatalogEntry, Url, String)> {
    let id = raw.get("id")?.as_str()?;
    if !valid_id(id) {
        return None;
    }
    let title = raw.get("name")?.as_str()?.trim();
    let creator = raw.get("artist_name")?.as_str()?.trim();
    if !bounded(title) || !bounded(creator) {
        return None;
    }
    let (label, license_url) = jamendo_license(raw.get("license_ccurl")?.as_str()?)?;
    // Since 2021 artists choose whether downloads are allowed at all
    // (official docs): a missing or false flag refuses the item outright.
    if !raw
        .get("audiodownload_allowed")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    let url = checked_url(
        raw.get("audiodownload")?.as_str()?,
        JAMENDO_FILE_HOSTS,
        true,
    )?;
    let format = url
        .query_pairs()
        .find(|(key, _)| key == "format")?
        .1
        .to_string();
    if !JAMENDO_FORMATS.contains(&format.as_str()) {
        return None;
    }
    let duration = num(raw.get("duration")).filter(|seconds| *seconds > 0);
    // The landing page is built from the validated numeric id, never from
    // a response URL, so it cannot be steered elsewhere.
    let entry = CatalogEntry {
        id: id.to_string(),
        provider: "jamendo".to_string(),
        kind: "audio".to_string(),
        title: title.to_string(),
        creator: creator.to_string(),
        license: label.clone(),
        license_url,
        attribution: attribution_line(creator, title, &label),
        source_url: format!("https://www.jamendo.com/track/{id}"),
        duration,
        files: Vec::new(),
    };
    Some((entry, url, format))
}

fn jamendo_results(value: &Value) -> Result<&Vec<Value>, String> {
    let headers = value
        .get("headers")
        .ok_or_else(|| "the catalog returned invalid data".to_string())?;
    if headers.get("status").and_then(Value::as_str) != Some("success") {
        return Err(headers
            .get("error_message")
            .and_then(Value::as_str)
            .unwrap_or("the catalog refused the request")
            .to_string());
    }
    value
        .get("results")
        .and_then(Value::as_array)
        .ok_or_else(|| "catalog entries are missing".to_string())
}

/// Content-Length of an allow-listed storage URL, via HEAD: Jamendo
/// publishes neither sizes nor checksums, and a usable candidate needs at
/// least a real size against the cap.
fn jamendo_head_size(url: &Url, pacer: &Pacer) -> Result<u64, String> {
    pacer.wait();
    let response = provider_client()?
        .head(url.clone())
        .timeout(Duration::from_secs(20))
        .send()
        .map_err(|_| "catalog unavailable. Check your connection and retry".to_string())?;
    if !response.status().is_success() {
        return Err("the catalog item or search is unavailable".to_string());
    }
    Ok(response.content_length().unwrap_or(0))
}

const JAMENDO_DISABLED: &str = "Jamendo is not configured. Add a client id in Settings";

impl CatalogProvider for JamendoProvider {
    fn search(&self, term: &str, page: u32) -> Result<CatalogPage, String> {
        if !self.enabled() {
            return Err(JAMENDO_DISABLED.to_string());
        }
        if !(1..=MAX_PAGE).contains(&page) {
            return Err("invalid catalog page".to_string());
        }
        let mut url = Url::parse("https://api.jamendo.com/v3.0/tracks/")
            .map_err(|_| "invalid catalog endpoint".to_string())?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("format", "json");
            query.append_pair("client_id", &self.client_id);
            query.append_pair("limit", "20");
            query.append_pair("offset", &((page - 1) * 20).to_string());
            let cleaned = clean_term(term);
            if !cleaned.is_empty() {
                query.append_pair("search", &cleaned);
            }
        }
        let value: Value = serde_json::from_slice(&provider_json(&url, &self.pacer)?)
            .map_err(|_| "the catalog returned invalid data".to_string())?;
        let results = jamendo_results(&value)?;
        let mut items = Vec::new();
        for raw in results {
            if let Some((entry, _, _)) = jamendo_parts(raw) {
                items.push(entry);
            }
        }
        let skipped = results.len() - items.len();
        // Jamendo's response carries no total: a full page is the only
        // honest "maybe more" signal.
        let more = results.len() == 20 && page < MAX_PAGE;
        Ok(CatalogPage {
            items,
            page,
            more,
            skipped,
        })
    }

    fn detail(&self, id: &str) -> Result<CatalogDetail, String> {
        if !self.enabled() {
            return Err(JAMENDO_DISABLED.to_string());
        }
        if !valid_id(id) {
            return Err("the selected catalog item is unavailable".to_string());
        }
        let mut url = Url::parse("https://api.jamendo.com/v3.0/tracks/")
            .map_err(|_| "invalid catalog endpoint".to_string())?;
        url.query_pairs_mut()
            .append_pair("format", "json")
            .append_pair("client_id", &self.client_id)
            .append_pair("id", id);
        let value: Value = serde_json::from_slice(&provider_json(&url, &self.pacer)?)
            .map_err(|_| "the item metadata is invalid".to_string())?;
        let raw = jamendo_results(&value)?
            .first()
            .ok_or_else(|| "the catalog item is unavailable".to_string())?;
        let (entry, file_url, format) =
            jamendo_parts(raw)
                .filter(|(entry, _, _)| entry.id == id)
                .ok_or("the item has no verified open license or approved download".to_string())?;
        let size = jamendo_head_size(&file_url, &self.pacer)?;
        if size == 0 || size > MAX_AUDIO {
            return Err("this item's download size is unusable".to_string());
        }
        let mut entry = entry;
        entry.files = vec![CatalogFile {
            url: file_url.to_string(),
            format,
            size,
            // Jamendo publishes no checksums: the candidate stays an
            // unverified download for any future wiring.
            checksum: None,
        }];
        Ok(CatalogDetail {
            entry,
            files: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Live-captured fixtures (one real API response each, 2026-12-27),
    // except the Jamendo one which is synthetic — see its test comment.
    const OPENVERSE_SEARCH: &[u8] = include_bytes!("../tests/fixtures/openverse-search.json");
    const OPENVERSE_DETAIL: &[u8] = include_bytes!("../tests/fixtures/openverse-detail.json");
    const COMMONS_AUDIO_SEARCH: &[u8] =
        include_bytes!("../tests/fixtures/commons-audio-search.json");
    const COMMONS_AUDIO_DETAIL: &[u8] =
        include_bytes!("../tests/fixtures/commons-audio-detail.json");
    const COMMONS_VIDEO_DETAIL: &[u8] =
        include_bytes!("../tests/fixtures/commons-video-detail.json");
    const JAMENDO_SEARCH: &[u8] = include_bytes!("../tests/fixtures/jamendo-search-synthetic.json");

    fn first_page(value: &Value) -> Value {
        value["query"]["pages"]
            .as_object()
            .unwrap()
            .values()
            .next()
            .unwrap()
            .clone()
    }

    #[test]
    fn separate_pacers_never_serialize_on_one_slot() {
        // Two providers searched back-to-back: each pacer's FIRST request
        // records its own timestamp, so neither waits for the other. With
        // a 1s interval on both slots, serialization through one shared
        // slot would cost >= 1s; independence completes near-instantly.
        let archive_slot = Pacer::new(Duration::from_secs(1));
        let commons_slot = Pacer::new(Duration::from_secs(1));
        let start = Instant::now();
        archive_slot.wait();
        commons_slot.wait();
        assert!(
            start.elapsed() < Duration::from_millis(100),
            "different providers must not wait on each other's slot"
        );
        // The SAME slot does enforce its interval (second wait sleeps).
        let start = Instant::now();
        archive_slot.wait();
        assert!(
            start.elapsed() >= Duration::from_millis(500),
            "one provider's own requests stay spaced apart"
        );
    }

    #[test]
    fn checked_url_admits_only_allowlisted_https_hosts() {
        let hosts = ["a.example"];
        assert!(checked_url("https://a.example/x.mp3", &hosts, false).is_some());
        assert!(checked_url("https://a.example/?f=mp32", &hosts, true).is_some());
        assert!(checked_url("https://a.example/?f=mp32", &hosts, false).is_none());
        assert!(checked_url("http://a.example/x.mp3", &hosts, true).is_none());
        assert!(checked_url("https://b.example/x.mp3", &hosts, true).is_none());
        assert!(checked_url("https://a.example:8443/x.mp3", &hosts, true).is_none());
        assert!(checked_url("https://user@a.example/x.mp3", &hosts, true).is_none());
        assert!(checked_url("https://a.example/x#frag", &hosts, true).is_none());
        assert!(checked_url("not a url", &hosts, true).is_none());
    }

    #[test]
    fn openverse_search_parses_the_live_fixture_and_counts_refusals() {
        let value: Value = serde_json::from_slice(OPENVERSE_SEARCH).unwrap();
        let results = value.get("results").and_then(Value::as_array).unwrap();
        let items: Vec<_> = results.iter().filter_map(openverse_entry).collect();
        assert_eq!(items.len(), 13);
        assert_eq!(results.len() - items.len(), 7);
        for item in &items {
            assert_eq!(item.provider, "openverse");
            assert_eq!(item.kind, "audio");
            assert!(item.files.is_empty());
            assert!(item.license.starts_with("CC"));
            assert!(item.source_url.starts_with("https://"));
            assert!(!item.attribution.is_empty());
        }
        // Millisecond durations are converted to whole seconds.
        assert!(items
            .iter()
            .any(|item| item.duration.is_some_and(|d| d > 0)));
    }

    #[test]
    fn openverse_detail_matches_the_requested_item_and_labels_checksums() {
        let value: Value = serde_json::from_slice(OPENVERSE_DETAIL).unwrap();
        let entry = openverse_entry(&value).unwrap();
        assert_eq!(entry.id, "2cb4f128-e158-42bf-a1c3-4dce05b750db");
        assert_eq!(entry.duration, Some(10));
        assert!(entry.attribution.contains("Ambient Forest Birds"));
        let file = openverse_file(&value).unwrap();
        assert_eq!(file.format, "mp3");
        assert_eq!(file.size, 233534);
        // "Not provided": Openverse publishes no checksums, and the model
        // carries that fact as an absent field.
        assert!(file.checksum.is_none());
        let unknown_size: Value = serde_json::json!({ "url": value["url"], "filesize": null });
        assert!(openverse_file(&unknown_size).is_err());
        let oversized: Value =
            serde_json::json!({ "url": value["url"], "filesize": MAX_AUDIO + 1 });
        assert!(openverse_file(&oversized).is_err());
    }

    #[test]
    fn openverse_refuses_hostile_result_shapes() {
        let kept: Value = serde_json::from_slice(OPENVERSE_DETAIL).unwrap();
        assert!(openverse_entry(&kept).is_some());
        let mut hostile = kept.clone();
        hostile["url"] = serde_json::json!("https://evil.example/x.mp3");
        assert!(openverse_entry(&hostile).is_none());
        hostile["url"] = kept["url"].clone();
        hostile["license_url"] =
            serde_json::json!("https://creativecommons.org/licenses/by-nc/4.0/");
        assert!(openverse_entry(&hostile).is_none());
        hostile["license_url"] = kept["license_url"].clone();
        hostile["filesize"] = serde_json::json!(MAX_AUDIO + 1);
        assert!(openverse_entry(&hostile).is_none());
        hostile["filesize"] = kept["filesize"].clone();
        hostile["foreign_landing_url"] = serde_json::json!("http://freesound.org/people/x");
        assert!(openverse_entry(&hostile).is_none());
        hostile["foreign_landing_url"] =
            serde_json::json!("https://freesound.org.evil.example/sounds/1");
        assert!(openverse_entry(&hostile).is_none());
        hostile["foreign_landing_url"] = kept["foreign_landing_url"].clone();
        hostile["title"] = serde_json::json!("");
        assert!(openverse_entry(&hostile).is_none());
        hostile["title"] = kept["title"].clone();
        hostile["id"] = serde_json::json!("../escape");
        assert!(openverse_entry(&hostile).is_none());
    }

    #[test]
    fn commons_audio_search_parses_licenses_and_skips_unplayable() {
        let value: Value = serde_json::from_slice(COMMONS_AUDIO_SEARCH).unwrap();
        let pages: Vec<_> = value["query"]["pages"]
            .as_object()
            .unwrap()
            .values()
            .collect();
        let items: Vec<_> = pages
            .iter()
            .filter_map(|page| commons_audio_parts(page).map(|(entry, _, _)| entry))
            .collect();
        // Two .opus uploads are refused (unsupported extension).
        assert_eq!(items.len(), 3);
        assert_eq!(pages.len() - items.len(), 2);
        for item in &items {
            assert_eq!(item.provider, "commons");
            assert_eq!(item.kind, "audio");
            assert!(item
                .source_url
                .starts_with("https://commons.wikimedia.org/wiki/"));
        }
        // Deed-style license URLs normalize into the canonical allowlist.
        assert!(items.iter().any(|item| item.license == "CC0 1.0"));
        assert!(items.iter().any(|item| item.license == "CC BY 3.0"));
    }

    #[test]
    fn commons_audio_detail_builds_a_checksum_verified_file() {
        let value: Value = serde_json::from_slice(COMMONS_AUDIO_DETAIL).unwrap();
        let page = first_page(&value);
        let (entry, files, verified) = commons_audio_parts(&page).unwrap();
        assert_eq!(entry.id, page["pageid"].as_u64().unwrap().to_string());
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].checksum.as_deref().map(str::len), Some(40));
        assert_eq!(files[0].size, 2228231);
        assert_eq!(verified.len(), 1);
        assert_eq!(verified[0].size, files[0].size);
        assert!(verified[0].name.ends_with(".oga"));
        // Artist HTML is stripped into the plain attribution line.
        assert_eq!(entry.creator, "Alex- Productions ( No Copyright Music )");
    }

    #[test]
    fn commons_video_detail_prefers_webm_derivatives_and_refuses_ogv() {
        let value: Value = serde_json::from_slice(COMMONS_VIDEO_DETAIL).unwrap();
        let page = first_page(&value);
        let (entry, files, verified) = commons_video_parts(&page).unwrap();
        assert_eq!(entry.kind, "video");
        assert_eq!(entry.creator, "Giles Laurent");
        assert!(files.len() >= 2);
        // Transcodes first (estimated size, no hash), original last with
        // its verified sha1.
        assert!(files[..files.len() - 1]
            .iter()
            .all(|f| f.checksum.is_none()));
        let original = files.last().unwrap();
        assert!(original.checksum.is_some());
        assert_eq!(original.format, "webm");
        assert_eq!(verified.len(), 1);
        assert!(verified[0].name.ends_with(".webm"));
        // An OGV-only item (ogg mime, no derivatives) has no usable file.
        let mut ogv = page.clone();
        ogv["videoinfo"][0]["mime"] = serde_json::json!("video/ogg");
        ogv["videoinfo"][0]
            .as_object_mut()
            .unwrap()
            .remove("derivatives");
        assert!(commons_video_parts(&ogv).is_none());
    }

    #[test]
    fn commons_refuses_hostile_page_shapes() {
        let value: Value = serde_json::from_slice(COMMONS_AUDIO_DETAIL).unwrap();
        let page = first_page(&value);
        let mut hostile = page.clone();
        hostile["imageinfo"][0]["sha1"] = serde_json::json!("short");
        assert!(commons_audio_parts(&hostile).is_none());
        hostile["imageinfo"][0]["sha1"] = page["imageinfo"][0]["sha1"].clone();
        hostile["imageinfo"][0]["size"] = serde_json::json!(MAX_AUDIO + 1);
        assert!(commons_audio_parts(&hostile).is_none());
        hostile["imageinfo"][0]["size"] = page["imageinfo"][0]["size"].clone();
        hostile["imageinfo"][0]["extmetadata"]["LicenseUrl"]["value"] =
            serde_json::json!("https://creativecommons.org/licenses/by-nc/4.0");
        assert!(commons_audio_parts(&hostile).is_none());
        hostile["imageinfo"][0]["extmetadata"]["LicenseUrl"]["value"] =
            serde_json::json!("https://creativecommons.org.evil.example/licenses/by/3.0");
        assert!(commons_audio_parts(&hostile).is_none());
        // A path-like title never becomes a destination filename.
        let mut escaped = page.clone();
        escaped["title"] = serde_json::json!("File:../evil.oga");
        assert!(commons_audio_parts(&escaped).is_none());
        // An artist made only of markup yields an empty creator: refused.
        let mut empty_artist = page.clone();
        empty_artist["imageinfo"][0]["extmetadata"]["Artist"]["value"] =
            serde_json::json!("<span></span>");
        assert!(commons_audio_parts(&empty_artist).is_none());
    }

    // SYNTHETIC fixture: Jamendo's API needs a client_id for every call
    // (a live anonymous call fails with "Invalid Client Id", verified
    // 2026-12), so no live capture was possible this slice. The file was
    // built to the documented /v3.0/tracks response shape and must be
    // replaced with a captured call once the Settings field lands.
    #[test]
    fn jamendo_search_honors_audiodownload_allowed_and_license_data() {
        let value: Value = serde_json::from_slice(JAMENDO_SEARCH).unwrap();
        let results = jamendo_results(&value).unwrap();
        let items: Vec<_> = results
            .iter()
            .filter_map(|raw| jamendo_parts(raw).map(|(entry, _, _)| entry))
            .collect();
        assert_eq!(items.len(), 1);
        assert_eq!(results.len() - items.len(), 1);
        // NC licenses are carried as data for the owner's filter.
        assert_eq!(items[0].license, "CC BY-NC-SA 3.0");
        assert_eq!(
            items[0].license_url,
            "https://creativecommons.org/licenses/by-nc-sa/3.0/"
        );
        assert_eq!(items[0].provider, "jamendo");
        assert_eq!(items[0].source_url, "https://www.jamendo.com/track/163579");
        assert_eq!(items[0].duration, Some(231));
        assert!(items[0].attribution.contains("Fixture Artist"));
    }

    #[test]
    fn jamendo_refuses_nd_licenses_offlist_hosts_and_bad_status() {
        let mut value: Value = serde_json::from_slice(JAMENDO_SEARCH).unwrap();
        value["results"][0]["license_ccurl"] =
            serde_json::json!("https://creativecommons.org/licenses/by-nd/4.0/");
        assert!(jamendo_parts(&value["results"][0]).is_none());
        value["results"][0]["license_ccurl"] =
            serde_json::json!("http://creativecommons.org/licenses/by/4.0/");
        assert!(jamendo_parts(&value["results"][0]).is_none());
        value["results"][0]["license_ccurl"] =
            serde_json::json!("https://creativecommons.org/licenses/by/4.0/");
        value["results"][0]["audiodownload"] =
            serde_json::json!("https://evil.example/?trackid=1&format=mp32");
        assert!(jamendo_parts(&value["results"][0]).is_none());
        value["results"][0]["audiodownload"] =
            serde_json::json!("https://prod-1.storage.jamendo.com/?trackid=1&format=mp31");
        assert!(jamendo_parts(&value["results"][0]).is_none());
        value["results"][0]["audiodownload"] =
            serde_json::json!("https://prod-1.storage.jamendo.com/?trackid=1&format=mp32");
        value["results"][0]["audiodownload_allowed"] = serde_json::json!(false);
        assert!(jamendo_parts(&value["results"][0]).is_none());
        value["headers"]["status"] = serde_json::json!("failed");
        assert!(jamendo_results(&value).is_err());
    }

    #[test]
    fn jamendo_without_client_id_is_disabled() {
        let provider = JamendoProvider::new(String::new());
        assert!(provider.search("ambient", 1).is_err());
        assert!(provider.detail("163579").is_err());
        // Anything beyond Jamendo's own id alphabet never becomes a URL.
        assert!(!JamendoProvider::new("bad id/../".to_string()).enabled());
        assert!(JamendoProvider::new("a1b2c3".to_string()).enabled());
    }
}
