//! M3U export/import (privacy-first, SECURITY.md §2): export writes paths
//! RELATIVE to the export destination folder or the library root so a shared
//! playlist never leaks an absolute local path; a track outside every root
//! exports by file name only. Import resolves relative entries against the
//! playlist's own folder, decodes `file:///` URIs, refuses paths outside
//! every registered root, and skips (never fails on) missing, non-audio, or
//! online entries.

use std::path::{Component, Path, PathBuf};

use crate::scan::SUPPORTED_EXTENSIONS;
use crate::{canonicalize_visible, is_link_path};

pub const MAX_M3U_BYTES: usize = 1024 * 1024;
pub const MAX_M3U_TRACKS: usize = 1000;

/// One parsed (import) or exportable (export) playlist line.
#[derive(Debug, Clone, PartialEq)]
pub struct M3uEntry {
    pub path: PathBuf,
    /// `#EXTINF` title (export) / parsed title (import).
    pub title: Option<String>,
    /// `#EXTINF` seconds; absent or negative headers become `None`.
    pub duration_sec: Option<f64>,
}

#[derive(Debug)]
pub struct M3uPaths {
    pub entries: Vec<M3uEntry>,
    /// Lines skipped as out-of-scope, non-audio, oversized, or online.
    pub skipped: usize,
}

pub struct M3uExport {
    pub text: String,
    /// Video/online entries left out of the export, reported in the summary.
    pub skipped_video: usize,
}

pub fn parse_m3u(
    bytes: &[u8],
    directory: &Path,
    roots: &[PathBuf],
) -> Result<M3uPaths, &'static str> {
    if bytes.len() > MAX_M3U_BYTES {
        return Err("playlist file exceeds 1 MiB");
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "playlist must use UTF-8")?;
    let mut selected = M3uPaths {
        entries: Vec::new(),
        skipped: 0,
    };
    let mut pending_title: Option<String> = None;
    let mut pending_duration: Option<f64> = None;
    let mut entry_lines = 0usize;
    for raw in text.trim_start_matches('\u{feff}').lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') {
            if let Some(extinf) = extinf_payload(line) {
                let (meta, title) = extinf.split_once(',').unwrap_or((extinf, ""));
                pending_duration = meta
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|duration| *duration >= 0.0);
                let title = title.trim();
                pending_title = (!title.is_empty()).then(|| title.to_string());
            }
            continue;
        }
        if selected.entries.len() + selected.skipped >= MAX_M3U_TRACKS {
            return Err("playlist contains more than 1000 tracks");
        }
        entry_lines += 1;
        let title = pending_title.take();
        let duration = pending_duration.take();
        if line.len() > 4096 {
            selected.skipped += 1;
            continue;
        }
        // `file:///` URIs are decoded to paths; every other online target is
        // out of scope for a local-first import and merely counted.
        let resolved = if let Some(decoded) = decode_file_uri(line) {
            let uri_path = PathBuf::from(decoded);
            if uri_path.is_absolute() {
                uri_path
            } else {
                directory.join(uri_path)
            }
        } else if line.contains("://") {
            selected.skipped += 1;
            continue;
        } else {
            directory.join(line)
        };
        let audio = resolved
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
            .is_some_and(|ext| SUPPORTED_EXTENSIONS.contains(&ext.as_str()));
        if !audio {
            selected.skipped += 1;
            continue;
        }
        match scoped_file(&resolved, roots) {
            Some(path) => selected.entries.push(M3uEntry {
                path,
                title,
                duration_sec: duration,
            }),
            None => selected.skipped += 1,
        }
    }
    if entry_lines == 0 {
        return Err("the playlist file contains no tracks");
    }
    Ok(selected)
}

/// Privacy rule (owner requirement): the written playlist must never carry
/// an absolute path for in-root tracks. Paths under the destination folder
/// stay relative to it; other in-root tracks are relative to their root;
/// anything else degrades to the bare file name.
pub fn render_m3u(
    entries: &[M3uEntry],
    roots: &[PathBuf],
    destination_dir: &Path,
) -> Result<M3uExport, &'static str> {
    if entries.len() > MAX_M3U_TRACKS {
        return Err("playlist contains more than 1000 tracks");
    }
    let mut text = "#EXTM3U\n".to_string();
    let mut skipped_video = 0usize;
    for entry in entries {
        let path_text = entry
            .path
            .to_str()
            .ok_or("a track path cannot be written as UTF-8")?;
        let video = entry
            .path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
            .is_some_and(|ext| matches!(ext.as_str(), "mp4" | "webm" | "m4v"));
        if path_text.contains("://") || video {
            skipped_video += 1;
            continue;
        }
        if path_text.contains(['\r', '\n']) {
            return Err("a track path cannot be written as UTF-8 lines");
        }
        if let Some(title) = &entry.title {
            let seconds = entry
                .duration_sec
                .map(|duration| duration.round() as i64)
                .unwrap_or(-1);
            text.push_str(&format!(
                "#EXTINF:{seconds},{}\n",
                title.replace(['\r', '\n'], " ")
            ));
        }
        let shown = privacy_path(&entry.path, destination_dir, roots);
        if text.len() + shown.len() + 1 > MAX_M3U_BYTES {
            return Err("playlist cannot be represented within the M3U size limit");
        }
        text.push_str(&shown);
        text.push('\n');
    }
    Ok(M3uExport {
        text,
        skipped_video,
    })
}

/// Case-insensitive (on Windows) `base`-relative remainder of `path`, with
/// forward slashes for cross-player portability. `None` when `path` is not
/// under `base`.
fn relative_under(path: &Path, base: &Path) -> Option<String> {
    let mut path_components = path.components();
    for base_component in base.components() {
        let component = path_components.next()?;
        let matches = if cfg!(windows) {
            component
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&base_component.as_os_str().to_string_lossy())
        } else {
            component.as_os_str() == base_component.as_os_str()
        };
        if !matches {
            return None;
        }
    }
    let rest: Vec<String> = path_components
        .map(|component| component.as_os_str().to_string_lossy().to_string())
        .collect();
    if rest.is_empty() {
        None
    } else {
        Some(rest.join("/"))
    }
}

fn privacy_path(path: &Path, destination_dir: &Path, roots: &[PathBuf]) -> String {
    if let Some(relative) = relative_under(path, destination_dir) {
        return relative;
    }
    for root in roots {
        if let Some(relative) = relative_under(path, root) {
            return relative;
        }
    }
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "track".to_string())
}

/// `#EXTINF:` payload (case-insensitive header), if this is one.
fn extinf_payload(line: &str) -> Option<&str> {
    if line.len() >= 8 && line[..8].eq_ignore_ascii_case("#EXTINF:") {
        Some(&line[8..])
    } else {
        None
    }
}

/// `file://` URI → plain path (percent-decoded). `file:///C:/x` loses the
/// leading slash so Windows drive paths parse; other schemes return `None`.
fn decode_file_uri(line: &str) -> Option<String> {
    if line.len() < 7 || !line[..7].eq_ignore_ascii_case("file://") {
        return None;
    }
    let mut text = percent_decode(&line[7..]);
    let bytes = text.as_bytes();
    if text.starts_with('/')
        && bytes.len() >= 3
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
    {
        text = text[1..].to_string();
    }
    Some(text)
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && bytes[index + 1].is_ascii_hexdigit()
            && bytes[index + 2].is_ascii_hexdigit()
        {
            let hex = |byte: u8| (byte as char).to_digit(16).unwrap() as u8;
            out.push(hex(bytes[index + 1]) * 16 + hex(bytes[index + 2]));
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn scoped_file(path: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                if !normalized.pop() {
                    return None;
                }
            }
            Component::CurDir => {}
            other => normalized.push(other.as_os_str()),
        }
    }
    if !normalized.is_absolute() {
        return None;
    }
    let root = roots.iter().find(|root| root_contains(root, &normalized))?;
    if is_link_path(root) {
        return None;
    }
    let mut current = root.clone();
    for component in normalized.components().skip(root.components().count()) {
        current.push(component.as_os_str());
        if is_link_path(&current) {
            return None;
        }
    }
    let canonical = canonicalize_visible(&current).ok()?;
    (root_contains(root, &canonical) && canonical.is_file()).then_some(canonical)
}

fn root_contains(root: &Path, path: &Path) -> bool {
    let root_components = root.components();
    root_components.clone().count() < path.components().count()
        && root_components
            .zip(path.components())
            .all(|(expected, actual)| {
                if cfg!(windows) {
                    expected
                        .as_os_str()
                        .to_string_lossy()
                        .eq_ignore_ascii_case(&actual.as_os_str().to_string_lossy())
                } else {
                    expected == actual
                }
            })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("op-m3u-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        crate::canonicalize_visible(&root).unwrap()
    }

    fn touch(path: &Path) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::File::create(path).unwrap();
    }

    fn entry(path: PathBuf, title: Option<&str>) -> M3uEntry {
        M3uEntry {
            path,
            title: title.map(str::to_string),
            duration_sec: None,
        }
    }

    #[test]
    fn m3u_round_trip_keeps_order_titles_and_counts() {
        let root = temp_root("roundtrip");
        touch(&root.join("tone.wav"));
        touch(&root.join("tone.flac"));
        // BOM, CRLF, EXTINF titles, duplicate line.
        let contents = "\u{feff}#EXTM3U\r\n#EXTINF:2,First tone\r\ntone.wav\r\n\
                        #EXTINF:-1,Second tone\r\ntone.flac\r\ntone.wav\r\n";
        let parsed = parse_m3u(contents.as_bytes(), &root, std::slice::from_ref(&root)).unwrap();
        assert_eq!(parsed.entries.len(), 3);
        assert_eq!(parsed.skipped, 0);
        assert_eq!(parsed.entries[0].title.as_deref(), Some("First tone"));
        assert_eq!(parsed.entries[0].duration_sec, Some(2.0));
        assert_eq!(parsed.entries[1].title.as_deref(), Some("Second tone"));
        assert_eq!(parsed.entries[2].path, parsed.entries[0].path);

        // Export relative to the root, then re-import: order, titles, count.
        let export = render_m3u(&parsed.entries, std::slice::from_ref(&root), &root).unwrap();
        assert_eq!(export.skipped_video, 0);
        assert!(export.text.contains("#EXTINF:2,First tone"));
        assert!(export.text.contains("#EXTINF:-1,Second tone"));
        let reparsed =
            parse_m3u(export.text.as_bytes(), &root, std::slice::from_ref(&root)).unwrap();
        assert_eq!(reparsed.entries.len(), 3);
        assert_eq!(
            reparsed.entries.iter().map(|e| &e.path).collect::<Vec<_>>(),
            parsed.entries.iter().map(|e| &e.path).collect::<Vec<_>>()
        );
        assert_eq!(
            reparsed
                .entries
                .iter()
                .map(|e| e.title.clone())
                .collect::<Vec<_>>(),
            parsed
                .entries
                .iter()
                .map(|e| e.title.clone())
                .collect::<Vec<_>>()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn m3u_export_is_relative_and_never_leaks_absolute_paths() {
        let root = temp_root("privacy");
        touch(&root.join("a").join("one.mp3"));
        touch(&root.join("b").join("two.mp3"));
        let destination = root.join("out");
        touch(&destination.join("three.mp3"));
        let entries = vec![
            entry(root.join("a").join("one.mp3"), Some("One")),
            entry(root.join("b").join("two.mp3"), Some("Two")),
            entry(destination.join("three.mp3"), Some("Three")),
        ];
        let export = render_m3u(&entries, &[root.clone()], &destination).unwrap();
        // The owner's hard requirement: no absolute paths — no separators or
        // drive letters that could carry a personal folder name.
        let root_text = root.to_string_lossy().to_string();
        assert!(!export.text.contains(&root_text));
        assert!(!export.text.contains('\\'));
        assert!(!export.text.contains("C:"));
        assert!(export.text.contains("a/one.mp3"));
        assert!(export.text.contains("b/two.mp3"));
        assert!(export.text.contains("three.mp3"));
        assert_eq!(
            export.text,
            "#EXTM3U\n#EXTINF:-1,One\na/one.mp3\n#EXTINF:-1,Two\nb/two.mp3\n\
             #EXTINF:-1,Three\nthree.mp3\n"
        );

        // Receiver places the .m3u inside the mirrored root: root-relative
        // entries resolve (destination-relative ones only resolve where the
        // file was exported — pinned below).
        let reparsed =
            parse_m3u(export.text.as_bytes(), &root, std::slice::from_ref(&root)).unwrap();
        assert_eq!(reparsed.entries.len(), 2);
        assert_eq!(reparsed.skipped, 1);
        assert_eq!(reparsed.entries[0].path, entries[0].path);
        assert_eq!(reparsed.entries[1].path, entries[1].path);
        // Same folder as the export: the destination-relative entry resolves.
        let local = parse_m3u(
            export.text.as_bytes(),
            &destination,
            std::slice::from_ref(&root),
        )
        .unwrap();
        assert_eq!(local.entries.len(), 1);
        assert_eq!(local.entries[0].path, entries[2].path);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn m3u_out_of_root_track_exports_by_file_name_only() {
        let root = temp_root("nameonly");
        touch(&root.join("keep.wav"));
        let elsewhere = temp_root("elsewhere");
        touch(&elsewhere.join("song.mp3"));
        let entries = vec![
            entry(root.join("keep.wav"), Some("Keep")),
            entry(elsewhere.join("song.mp3"), Some("Outside")),
        ];
        let export = render_m3u(&entries, &[root.clone()], &root).unwrap();
        assert!(export.text.contains("song.mp3\n"));
        assert!(!export
            .text
            .contains(&elsewhere.to_string_lossy().to_string()));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&elsewhere);
    }

    #[test]
    fn m3u_import_decodes_file_uris_and_refuses_other_urls() {
        let root = temp_root("fileuri");
        std::fs::create_dir_all(root.join("sub dir")).unwrap();
        touch(&root.join("sub dir").join("spaced name.mp3"));
        // Percent-encode the spaces so the URI exercises the decoder.
        let root_slashes = root.to_string_lossy().replace('\\', "/");
        let contents = format!(
            "file:///{root_slashes}/sub%20dir/spaced%20name.mp3\n\
             https://www.youtube.com/watch?v=x\n\
             file:///{root_slashes}/gone.mp3\n"
        );
        let parsed = parse_m3u(contents.as_bytes(), &root, std::slice::from_ref(&root)).unwrap();
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(
            parsed.entries[0].path,
            root.join("sub dir").join("spaced name.mp3")
        );
        // The YouTube link and the missing file are skipped, never fatal.
        assert_eq!(parsed.skipped, 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn m3u_skips_non_audio_lines_and_resolves_absolute_paths() {
        let root = temp_root("nonaudio");
        touch(&root.join("tone.wav"));
        touch(&root.join("notes.txt"));
        touch(&root.join("clip.mp4"));
        let root_text = root.to_string_lossy().to_string();
        let contents = format!(
            "{root_text}\\tone.wav\n{root_text}/notes.txt\n{root_text}\\clip.mp4\nreadme.md\n"
        );
        let parsed = parse_m3u(contents.as_bytes(), &root, std::slice::from_ref(&root)).unwrap();
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].path, root.join("tone.wav"));
        // notes.txt (non-audio), clip.mp4 (video), readme.md (missing).
        assert_eq!(parsed.skipped, 3);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn m3u_empty_and_comment_only_files_are_a_clear_error() {
        let root = temp_root("empty");
        assert_eq!(
            parse_m3u(b"", &root, std::slice::from_ref(&root)).unwrap_err(),
            "the playlist file contains no tracks"
        );
        assert_eq!(
            parse_m3u(
                b"#EXTM3U\n#PLAYLIST:Nothing\n",
                &root,
                std::slice::from_ref(&root)
            )
            .unwrap_err(),
            "the playlist file contains no tracks"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn m3u_rejects_oversized_files_and_entry_counts() {
        assert!(parse_m3u(
            &vec![b'x'; MAX_M3U_BYTES + 1],
            std::path::Path::new("."),
            &[]
        )
        .is_err());
        let lines = "fixture.wav\n".repeat(MAX_M3U_TRACKS + 1);
        assert!(parse_m3u(lines.as_bytes(), std::path::Path::new("."), &[]).is_err());
    }

    #[test]
    fn m3u_round_trip_preserves_order_and_skips_outside_roots() {
        let root = crate::canonicalize_visible(
            &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio"),
        )
        .unwrap();
        let main = root.join("tone.wav");
        let secondary = root.join("tone.flac");
        let contents = "\u{feff}#EXTM3U\r\n#EXTINF:2,Fixture\r\ntone.wav\r\n../README.md\r\ntone.flac\r\ntone.wav\r\n";
        let parsed = parse_m3u(contents.as_bytes(), &root, std::slice::from_ref(&root)).unwrap();
        assert_eq!(parsed.skipped, 1);
        assert_eq!(
            parsed.entries.iter().map(|e| &e.path).collect::<Vec<_>>(),
            [&main, &secondary, &main]
        );
        let export = render_m3u(&parsed.entries, std::slice::from_ref(&root), &root).unwrap();
        assert_eq!(
            parse_m3u(export.text.as_bytes(), &root, std::slice::from_ref(&root))
                .unwrap()
                .entries
                .iter()
                .map(|e| &e.path)
                .collect::<Vec<_>>(),
            [&main, &secondary, &main]
        );
    }
}
