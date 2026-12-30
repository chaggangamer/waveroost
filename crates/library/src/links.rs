//! The Links collection (FR-K1..K4): saved YouTube references.
//!
//! STORAGE-ONLY by design (LEGAL_BOUNDARIES §YouTube, ADR 002 Option A):
//! no network fetch, no metadata scraping, no downloading/ripping/
//! extracting of any media. A link stores what the user typed plus the
//! parsed video id; the SOLE consumption mechanism is handing the
//! canonical URL to the SYSTEM BROWSER (link_open_external) — there is
//! deliberately NO in-app embed (owner decision, 2026-11-17): the webview
//! never loads third-party content. Waveroost never presents a link as
//! locally stored music.
//!
//! URL validation is deliberately std-only (no `url` crate): the accepted
//! set is small and reviewed, and REJECTING is the safe default — a URL
//! that does not parse as an official YouTube shape never reaches the
//! database, the embed, or the external opener.

use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;

/// Upper bound for a user-typed title (kept small so a hostile paste
/// cannot bloat the row; longer input is truncated, never rejected).
pub const MAX_TITLE_LEN: usize = 200;

/// One saved link (mirror of the migration-0005 `links` row).
#[derive(Debug, Clone, Serialize)]
pub struct LinkRow {
    pub id: i64,
    /// Canonical watch URL — always `https://www.youtube.com/watch?v=<id>`,
    /// so the same video saved from different share shapes dedupes.
    pub url: String,
    /// Parsed 11-character video id.
    pub video_id: String,
    pub title: String,
    pub date_added: i64,
}

/// True for the official 11-character YouTube video id alphabet.
pub fn is_video_id(s: &str) -> bool {
    s.len() == 11
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Accepts the official YouTube URL shapes and returns
/// `(canonical_url, video_id)`. Accepted hosts: youtube.com (with
/// www./m./music. prefixes) and youtu.be. Accepted shapes: `watch?v=`,
/// `youtu.be/<id>`, `shorts/<id>` (plus embed/live/v). http:// and
/// scheme-less pastes are canonicalized to https:// (YouTube always
/// redirects).
pub fn canonicalize_youtube_url(raw: &str) -> Result<(String, String), String> {
    let trimmed = raw.trim();
    if trimmed.contains(char::is_whitespace) {
        return Err("URL must not contain spaces".to_string());
    }
    // Audit 2026-11-25 item 12: the scheme is case-insensitive (RFC 3986),
    // so `HTTPS://` / `Http://` pastes must canonicalize, not be rejected
    // by a case-sensitive prefix test.
    let lower = trimmed.to_ascii_lowercase();
    let prefixed = if lower.starts_with("http://") || lower.starts_with("https://") {
        trimmed.to_string()
    } else {
        // Bare-host paste (browsers hide the scheme) defaults to https —
        // the host allow-list below stays the validator and canonical
        // output is always https.
        format!("https://{trimmed}")
    };
    let lower_prefixed = prefixed.to_ascii_lowercase();
    let rest = if lower_prefixed.starts_with("https://") {
        &prefixed["https://".len()..]
    } else if lower_prefixed.starts_with("http://") {
        &prefixed["http://".len()..]
    } else {
        return Err("only http(s) URLs are accepted".to_string());
    };
    let (host, path_and_query) = match rest.split_once('/') {
        Some((h, p)) => (h.to_ascii_lowercase(), p),
        None => (rest.to_ascii_lowercase(), ""),
    };
    // Audit 2026-11-25 item 12: an explicit default port (`:443` / `:80`)
    // denotes the same origin and must not be rejected; any OTHER port is
    // refused (a non-standard port is not the official YouTube origin).
    let host = match host.rsplit_once(':') {
        Some((base, port)) if port == "443" || port == "80" => base.to_string(),
        Some((_, port)) if port.chars().all(|c| c.is_ascii_digit()) => {
            return Err("only the standard https port is supported".to_string());
        }
        _ => host,
    };
    let host_ok = matches!(
        host.as_str(),
        "youtube.com"
            | "www.youtube.com"
            | "m.youtube.com"
            | "music.youtube.com"
            | "youtu.be"
            | "www.youtu.be"
    );
    if !host_ok {
        return Err("only YouTube URLs are supported".to_string());
    }
    let video_id = if host.ends_with("youtu.be") {
        path_and_query
            .split(['?', '&', '#'])
            .next()
            .unwrap_or("")
            .to_string()
    } else {
        let (path, query) = path_and_query
            .split_once('?')
            .unwrap_or((path_and_query, ""));
        // The path shape is case-insensitive too (RFC 3986): a pasted
        // /WATCH or /Shorts link canonicalizes like its lowercase twin.
        // The VIDEO ID itself is never lowercased (it is case-sensitive).
        let first_seg = path
            .split('/')
            .find(|s| !s.is_empty())
            .unwrap_or("")
            .to_ascii_lowercase();
        match first_seg.as_str() {
            "watch" => query
                .split('&')
                // The query KEY is case-insensitive (RFC 3986): `?V=<id>`
                // is the same parameter; the VALUE keeps its case (video
                // ids are case-sensitive).
                .find(|kv| {
                    kv.split('=')
                        .next()
                        .is_some_and(|k| k.eq_ignore_ascii_case("v"))
                })
                .and_then(|kv| kv.split_once('=').map(|(_, v)| v))
                // Audit 2026-11-25 item 12: a `#fragment` rides on the LAST
                // query value (`v=<id>#t=5`) — strip it before validating,
                // otherwise a timestamp share link is rejected.
                .map(|id| id.split('#').next().unwrap_or(id))
                .unwrap_or("")
                .to_string(),
            "shorts" | "embed" | "live" | "v" => path
                .split('/')
                .nth(1)
                .unwrap_or("")
                .split(['?', '&', '#'])
                .next()
                .unwrap_or("")
                .to_string(),
            _ => {
                return Err(
                    "unsupported YouTube URL shape — use a watch, youtu.be or shorts link"
                        .to_string(),
                )
            }
        }
    };
    if !is_video_id(&video_id) {
        return Err("could not find a valid YouTube video id in that URL".to_string());
    }
    Ok((
        format!("https://www.youtube.com/watch?v={video_id}"),
        video_id,
    ))
}

/// Insert (or return the existing) link for a validated YouTube URL.
/// Idempotent: saving the same video twice returns the existing row.
pub fn add_link(conn: &Connection, raw_url: &str, title: &str) -> Result<LinkRow, String> {
    let (url, video_id) = canonicalize_youtube_url(raw_url)?;
    let title = {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            format!("YouTube video {video_id}")
        } else {
            trimmed.chars().take(MAX_TITLE_LEN).collect()
        }
    };
    let date_added = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    conn.execute(
        "INSERT OR IGNORE INTO links (url, video_id, title, date_added) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![url, video_id, title, date_added],
    )
    .map_err(|e| format!("database error: {e}"))?;
    conn.query_row(
        "SELECT id, url, video_id, title, date_added FROM links WHERE url = ?1",
        rusqlite::params![url],
        |row| {
            Ok(LinkRow {
                id: row.get(0)?,
                url: row.get(1)?,
                video_id: row.get(2)?,
                title: row.get(3)?,
                date_added: row.get(4)?,
            })
        },
    )
    .map_err(|e| format!("database error: {e}"))
}

/// All saved links, newest first (stable tie-break on id).
/// A row whose stored video id is malformed still lists, but its id is
/// blanked: the webview is only ever handed a well-formed id.
pub fn list_links(conn: &Connection) -> Result<Vec<LinkRow>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT id, url, video_id, title, date_added FROM links ORDER BY date_added DESC, id DESC",
        )
        .map_err(|e| format!("database error: {e}"))?;
    let rows = stmt
        .query_map([], |row| {
            let video_id: String = row.get(2)?;
            Ok(LinkRow {
                id: row.get(0)?,
                url: row.get(1)?,
                video_id: if is_video_id(&video_id) {
                    video_id
                } else {
                    String::new()
                },
                title: row.get(3)?,
                date_added: row.get(4)?,
            })
        })
        .map_err(|e| format!("database error: {e}"))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("database error: {e}"))
}

/// Remove one link. Unknown ids are an error (the UI shows it).
pub fn delete_link(conn: &Connection, id: i64) -> Result<(), String> {
    let affected = conn
        .execute("DELETE FROM links WHERE id = ?1", rusqlite::params![id])
        .map_err(|e| format!("database error: {e}"))?;
    if affected == 0 {
        return Err("link not found".to_string());
    }
    Ok(())
}

/// The stored 11-character video id for one saved link — the ONLY value
/// the webview may use to build an embed (ADR 004). Re-validated here so
/// a hand-edited database row can never reach the iframe URL.
/// Set a link's title (B6): used by the user rename (authoritative) and by
/// the oEmbed refresh (the shell owns the network call). Unknown id →
/// NotFound; blank title → EmptyName; long titles are truncated.
pub fn set_link_title(conn: &Connection, id: i64, raw_title: &str) -> Result<String, String> {
    let trimmed = raw_title.trim();
    if trimmed.is_empty() {
        return Err("title cannot be empty".to_string());
    }
    let title: String = trimmed.chars().take(MAX_TITLE_LEN).collect();
    let changed = conn
        .execute(
            "UPDATE links SET title = ?2 WHERE id = ?1",
            rusqlite::params![id, title],
        )
        .map_err(|e| format!("database error: {e}"))?;
    if changed == 0 {
        return Err("link not found".to_string());
    }
    Ok(title)
}

pub fn link_video_id(conn: &Connection, id: i64) -> Result<String, String> {
    let video_id: Option<String> = conn
        .query_row(
            "SELECT video_id FROM links WHERE id = ?1",
            rusqlite::params![id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| format!("database error: {e}"))?;
    match video_id {
        Some(id) if is_video_id(&id) => Ok(id),
        Some(_) => Err("the saved link has an invalid video id".to_string()),
        None => Err("link not found".to_string()),
    }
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

    #[test]
    fn set_link_title_renames_truncates_and_validates() {
        let conn = conn();
        let row = add_link(&conn, "https://www.youtube.com/watch?v=oAVhUAaVCVQ", "").unwrap();
        // B6: the auto name ("YouTube video <id>") is replaced by a user
        // title, which is authoritative from then on.
        let new = set_link_title(&conn, row.id, "  My clip  ").unwrap();
        assert_eq!(new, "My clip");
        let listed = list_links(&conn).unwrap();
        assert_eq!(listed[0].title, "My clip");

        // Long titles truncate to the cap.
        let long = set_link_title(&conn, row.id, &"t".repeat(MAX_TITLE_LEN + 40)).unwrap();
        assert_eq!(long.chars().count(), MAX_TITLE_LEN);

        // Blank refused; unknown id refused.
        assert!(set_link_title(&conn, row.id, "   ").is_err());
        assert!(set_link_title(&conn, 99_999, "x").is_err());
    }

    #[test]
    fn canonicalizes_watch_urls() {
        let (url, id) =
            canonicalize_youtube_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ").unwrap();
        assert_eq!(url, "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
        assert_eq!(id, "dQw4w9WgXcQ");
        // music./m./bare host + http scheme all canonicalize identically.
        for raw in [
            "http://music.youtube.com/watch?t=1&v=dQw4w9WgXcQ",
            "https://m.youtube.com/watch?v=dQw4w9WgXcQ&pp=abc",
            "youtube.com/watch?v=dQw4w9WgXcQ",
        ] {
            let (url2, id2) = canonicalize_youtube_url(raw).unwrap();
            assert_eq!(url2, url);
            assert_eq!(id2, id);
        }
    }

    /// Audit 2026-11-25 item 12: the three rejected-in-error edge cases —
    /// a `#fragment` on a watch URL, an uppercase scheme, and an explicit
    /// default port — must canonicalize to the same watch URL.
    #[test]
    fn canonicalizes_fragment_uppercase_scheme_and_default_port() {
        let expected = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
        for raw in [
            // #fragment after the id (a timestamp link share).
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ#t=5",
            "https://youtu.be/dQw4w9WgXcQ#t=5",
            // Uppercase / mixed-case scheme.
            "HTTPS://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "Http://youtu.be/dQw4w9WgXcQ",
            // Explicit default port.
            "https://www.youtube.com:443/watch?v=dQw4w9WgXcQ",
            "http://youtu.be:80/dQw4w9WgXcQ",
        ] {
            let (url, id) = canonicalize_youtube_url(raw)
                .unwrap_or_else(|e| panic!("{raw} must canonicalize: {e}"));
            assert_eq!(url, expected, "{raw}");
            assert_eq!(id, "dQw4w9WgXcQ", "{raw}");
        }
        // A NON-standard port is not the official origin — refused.
        assert!(
            canonicalize_youtube_url("https://www.youtube.com:8443/watch?v=dQw4w9WgXcQ").is_err()
        );
    }

    #[test]
    fn canonicalizes_short_and_shorts_urls() {
        for raw in [
            "https://youtu.be/dQw4w9WgXcQ",
            "https://youtu.be/dQw4w9WgXcQ?t=7",
            "https://www.youtube.com/shorts/dQw4w9WgXcQ",
            "https://www.youtube.com/embed/dQw4w9WgXcQ",
            // Scheme-less pastes canonicalize identically (2026-11-18).
            "youtu.be/dQw4w9WgXcQ",
            "www.youtube.com/shorts/dQw4w9WgXcQ",
        ] {
            let (url, id) = canonicalize_youtube_url(raw).unwrap();
            assert_eq!(url, "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
            assert_eq!(id, "dQw4w9WgXcQ");
        }
    }

    #[test]
    fn rejects_non_youtube_and_malformed() {
        for raw in [
            "https://example.com/watch?v=dQw4w9WgXcQ",
            "https://youtube.com.evil.example/watch?v=dQw4w9WgXcQ",
            "ftp://youtu.be/dQw4w9WgXcQ",
            "https://www.youtube.com/playlist?list=PL123",
            "https://youtu.be/short-id",
            "https://youtu.be/",
            "not a url",
            // Scheme-less paste regression pins (2026-11-18): bare-host
            // acceptance must NOT weaken the host allow-list — the https://
            // prefix is prepended only, and the same host rules apply.
            "youtube.com.evil.example/watch?v=dQw4w9WgXcQ",
            "example.com/watch?v=dQw4w9WgXcQ",
            "not-a-url-at-all",
        ] {
            assert!(canonicalize_youtube_url(raw).is_err(), "{raw} must reject");
        }
    }

    #[test]
    fn add_is_idempotent_and_lists_newest_first() {
        let conn = conn();
        let first = add_link(&conn, "https://youtu.be/dQw4w9WgXcQ", "").unwrap();
        assert_eq!(first.title, "YouTube video dQw4w9WgXcQ");
        let again = add_link(
            &conn,
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "Renamed",
        )
        .unwrap();
        assert_eq!(again.id, first.id, "same video → same row");
        assert_eq!(again.title, first.title, "existing row keeps its title");
        add_link(&conn, "https://youtu.be/9bZkp7q19f0", "Gangnam").unwrap();
        let links = list_links(&conn).unwrap();
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].video_id, "9bZkp7q19f0", "newest first");
    }

    #[test]
    fn title_is_capped_not_rejected() {
        let conn = conn();
        let long = "x".repeat(500);
        let row = add_link(&conn, "https://youtu.be/dQw4w9WgXcQ", &long).unwrap();
        assert_eq!(row.title.chars().count(), MAX_TITLE_LEN);
    }

    #[test]
    fn delete_removes_and_errors_on_unknown() {
        let conn = conn();
        let row = add_link(&conn, "https://youtu.be/dQw4w9WgXcQ", "").unwrap();
        delete_link(&conn, row.id).unwrap();
        assert!(list_links(&conn).unwrap().is_empty());
        assert!(delete_link(&conn, row.id).is_err());
    }

    #[test]
    fn video_id_returns_the_stored_id_and_rejects_unknown_or_corrupt_rows() {
        let conn = conn();
        let row = add_link(&conn, "https://youtu.be/oAVhUAaVCVQ", "").unwrap();
        assert_eq!(link_video_id(&conn, row.id).unwrap(), "oAVhUAaVCVQ");
        assert!(link_video_id(&conn, row.id + 999).is_err());
        // Defense in depth: a hand-edited DB row with a malformed id must
        // never reach the embed (the webview builds an iframe URL from it).
        conn.execute(
            "INSERT INTO links (url, video_id, title, date_added)
             VALUES ('https://www.youtube.com/watch?v=bad', 'bad', 'x', 1)",
            [],
        )
        .unwrap();
        let bogus_id: i64 = conn
            .query_row("SELECT id FROM links WHERE video_id = 'bad'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(link_video_id(&conn, bogus_id).is_err());
    }

    #[test]
    fn list_never_hands_the_webview_a_malformed_video_id() {
        let conn = conn();
        let good = add_link(&conn, "https://youtu.be/oAVhUAaVCVQ", "Good").unwrap();
        conn.execute(
            "INSERT INTO links (url, video_id, title, date_added)
             VALUES ('https://www.youtube.com/watch?v=bad', 'bad', 'Corrupt', 5)",
            [],
        )
        .unwrap();
        let links = list_links(&conn).unwrap();
        assert_eq!(
            links.len(),
            2,
            "a corrupt row still lists (title stays reachable)"
        );
        assert_eq!(
            links.iter().find(|l| l.id == good.id).unwrap().video_id,
            "oAVhUAaVCVQ"
        );
        assert_eq!(
            links
                .iter()
                .find(|l| l.title == "Corrupt")
                .unwrap()
                .video_id,
            "",
            "a malformed stored id is blanked, never forwarded"
        );
    }
}
