//! Path policy (SECURITY.md §2, V1 plan §9): canonical-visible forms,
//! overlap refusal, and the symlink/junction skip rule. Shared by the app
//! shell (which previously carried copies) and the scanner.

use std::path::{Path, PathBuf};

/// Canonicalize, then strip the Windows verbatim (`\\?\`) prefix so paths
/// stored in the DB and shown in the UI are the visible form (security
/// review finding 3; V1 plan §9 long-path rule). UNC paths map back to
/// `\\server\share` form.
pub fn canonicalize_visible(path: &Path) -> std::io::Result<PathBuf> {
    let canonical = std::fs::canonicalize(path)?;
    let mut text = canonical.to_string_lossy().to_string();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        text = format!(r"\\{rest}");
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        text = rest.to_string();
    }
    Ok(PathBuf::from(text))
}

/// True when either path lies inside the other (case-insensitive, on
/// separator boundaries) — a library root and the app-data dir must never
/// overlap in either direction (SECURITY.md §3; review finding 2).
///
/// Input assumption: BOTH paths are canonical forms (e.g. from
/// [`canonicalize_visible`]). Separators are normalized to `/` before the
/// boundary comparison, so Windows backslash canonical forms and POSIX
/// canonical forms both work — the overlap refusal must hold on every
/// platform the shell can run on (Linux-run defect found 2026-11-18: the
/// backslash-only check silently passed overlapping POSIX paths).
pub fn paths_overlap(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let s = p.to_string_lossy().to_lowercase().replace('\\', "/");
        s.trim_end_matches('/').to_string()
    };
    let (a, b) = (norm(a), norm(b));
    a == b || a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
}

/// True when `path` is a filesystem link the scan must skip: symlinks on
/// all platforms, plus **Windows junctions** (security review finding 4:
/// junctions are treated as symlinks and pinned by test). Junctions and
/// symlinks are reparse points; std's `is_symlink` covers symlinks, and a
/// reparse point that `read_link` resolves is a link. Other reparse points
/// (e.g. cloud placeholder files) resolve files normally and are NOT
/// skipped — music folders hosted by cloud placeholders must scan.
pub fn is_link_path(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false; // stat failure is the caller's (controlled) error
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;

        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            && std::fs::read_link(path).is_ok()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlap_detects_both_directions_and_boundaries() {
        assert!(paths_overlap(
            Path::new("C:\\Music"),
            Path::new("C:\\Music")
        ));
        assert!(paths_overlap(
            Path::new("C:\\Music"),
            Path::new("C:\\Music\\Sub")
        ));
        assert!(paths_overlap(
            Path::new("C:\\Music\\Sub"),
            Path::new("C:\\Music")
        ));
        assert!(!paths_overlap(
            Path::new("C:\\Music2"),
            Path::new("C:\\Music")
        ));
        assert!(!paths_overlap(
            Path::new("D:\\Music"),
            Path::new("C:\\Music")
        ));
        assert!(paths_overlap(
            Path::new("c:\\music"),
            Path::new("C:\\MUSIC\\X")
        ));

        // POSIX separator forms (2026-11-18 regression pin): the overlap
        // refusal must hold for forward-slash canonical forms too — the
        // Linux verification run caught the backslash-only boundary check
        // silently passing overlapping POSIX paths.
        assert!(paths_overlap(
            Path::new("/tmp/op-data"),
            Path::new("/tmp/op-data/inside.mp3")
        ));
        assert!(paths_overlap(
            Path::new("/tmp/op-data/inside.mp3"),
            Path::new("/tmp/op-data")
        ));
        assert!(paths_overlap(
            Path::new("/tmp/op-data"),
            Path::new("/tmp/op-data")
        ));
        assert!(!paths_overlap(
            Path::new("/tmp/op-data"),
            Path::new("/tmp/op-data2")
        ));
        // Mixed separators on one platform still normalize to the same form.
        assert!(paths_overlap(
            Path::new("C:\\Music"),
            Path::new("C:/Music/Sub")
        ));
    }

    #[cfg(windows)]
    #[test]
    fn junction_is_detected_as_link_and_pinned() {
        use std::time::Duration;
        let dir = std::env::temp_dir().join(format!("op-lib-junc-{}", std::process::id()));
        let target = dir.join("real");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&target).expect("real dir");
        let link = dir.join("junction");
        // Junction creation via fs_utils-free std is not available; use the
        // `mklink /J` shell equivalent through PowerShell (test-only).
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .status()
            .expect("spawn mklink");
        assert!(status.success(), "mklink /J must succeed for the test");
        std::thread::sleep(Duration::from_millis(50));
        assert!(is_link_path(&link), "junction must be detected as a link");
        assert!(!is_link_path(&target), "a normal directory is not a link");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Strict-match an opart artwork request path: `/art/<2hex>/<64hex>
/// ( _thumb | "" ).(png|jpg)`. Anything else — traversal, extra segments,
/// non-hex bucket, wrong extension, percent-encoding (cache names are pure
/// hex) — is rejected (SECURITY §2 path policy). Pure function so
/// the matcher is unit-testable without a webview; the shell's
/// `register_uri_scheme_protocol("opart")` handler delegates here.
pub fn is_valid_art_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/art/") else {
        return false;
    };
    let mut parts = rest.split('/');
    let (Some(bucket), Some(name)) = (parts.next(), parts.next()) else {
        return false;
    };
    if parts.next().is_some() {
        return false; // no extra segments (blocks ../ and nested paths)
    }
    if bucket.len() != 2 || !bucket.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    // Byte-level split (security review F2): `str::split_at(64)` panics if
    // byte 64 falls inside a multi-byte UTF-8 char. Not reachable from the
    // webview (URIs arrive percent-encoded ASCII) but this fn is pub — a
    // panic here would abort the process (tauri does not catch protocol
    // handler panics).
    let bytes = name.as_bytes();
    if bytes.len() < 64 {
        return false;
    }
    let (hex, ext) = bytes.split_at(64);
    hex.iter().all(u8::is_ascii_hexdigit) && matches!(ext, b"_thumb.png" | b".png" | b".jpg")
}
