//! Artwork processing pipeline (V1 plan §10):
//! strict validation → bounded decode → thumbnail → SHA-256 content key →
//! atomic cache writes. Hostile inputs (pixel bombs, malformed data, MIME
//! lies) degrade to a deterministic skip — they never fail the track that
//! carries them and never touch the network or metadata-provided paths.

use std::io::Cursor;
use std::path::Path;

use image::ImageReader;
use sha2::{Digest, Sha256};

use crate::tags::Artwork;

/// Raw-bytes cap (mirrors the extraction cap in tags.rs).
pub const MAX_ART_BYTES: usize = 8 * 1024 * 1024;
/// Hard decode dimensions — a header-only 50,000×50,000 JPEG passes byte
/// checks and MUST fail here (V1 plan §10 pixel-bomb requirement).
pub const MAX_DIMENSION: u32 = 4096;
/// Bounded decode allocation in bytes (u64 per image::Limits.max_alloc).
pub const MAX_ALLOC_BYTES: u64 = 64 * 1024 * 1024;
/// Thumbnail bounding box (aspect preserved).
pub const THUMB_MAX_DIMENSION: u32 = 512;

/// Result of a successful cache write: the THUMBNAIL path relative to the
/// cache root (DB stores this; the full-res original is cached alongside).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedArt {
    pub rel_path: String,
    pub content_hash: String,
}

pub enum ArtOutcome {
    /// Cached successfully (or already present — content-addressed).
    Cached(CachedArt),
    /// Deterministic skip: over byte cap, not JPEG/PNG, malformed,
    /// truncated, over decode limits. Never an error to the scan.
    Skipped,
    /// Cache I/O failed (disk error) — the caller records it; the track
    /// still ingests.
    IoFailed(std::io::Error),
}

/// Hex-encode a SHA-256 over the raw artwork bytes (content-addressed
/// cache key; sha2 is approved for this use as a cache key only).
fn content_hash(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// Validate + decode + thumbnail + cache. `cache_root` is the app-owned
/// artwork cache directory (never anything derived from tag text).
pub fn process_and_cache(art: &Artwork, cache_root: &Path) -> ArtOutcome {
    if art.data.is_empty() || art.data.len() > MAX_ART_BYTES {
        return ArtOutcome::Skipped;
    }
    // Sniff the format from BYTES; the tag-declared media_type is a hint
    // we deliberately ignore (a MIME lie must not select a decoder).
    let reader = ImageReader::new(Cursor::new(&art.data)).with_guessed_format();
    let Ok(reader) = reader else {
        return ArtOutcome::Skipped;
    };
    let Some(format) = reader.format() else {
        return ArtOutcome::Skipped;
    };
    if !matches!(format, image::ImageFormat::Jpeg | image::ImageFormat::Png) {
        return ArtOutcome::Skipped;
    }
    // Completeness check: zune-jpeg tolerates truncated scan data and
    // returns a partial image (found by the truncated-jpeg hostile test),
    // so decode success alone does NOT prove the file arrived whole.
    // JPEG must end with the EOI marker (FF D9); PNG must end with the
    // IEND chunk (len 0 + "IEND" + CRC).
    let complete = match format {
        image::ImageFormat::Jpeg => art.data.ends_with(&[0xFF, 0xD9]),
        _ => art.data.len() >= 12 && &art.data[art.data.len() - 8..art.data.len() - 4] == b"IEND",
    };
    if !complete {
        return ArtOutcome::Skipped;
    }
    // Bounded decode: dimension + allocation limits are enforced BEFORE the
    // pixel buffer exists. Limits is #[non_exhaustive] (E0639) — build via
    // Default + field assignment (fields are pub; API verified from pinned
    // 0.25.10 source: max_image_width/max_image_height Option<u32>,
    // max_alloc Option<u64>, ImageReader::limits(&mut self, Limits)).
    let mut reader = reader;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(MAX_ALLOC_BYTES);
    reader.limits(limits);
    let decoded = match reader.decode() {
        Ok(img) => img,
        Err(_) => return ArtOutcome::Skipped, // malformed/truncated/over-limit
    };
    if decoded.width() > MAX_DIMENSION || decoded.height() > MAX_DIMENSION {
        return ArtOutcome::Skipped;
    }
    let thumb = decoded.thumbnail(THUMB_MAX_DIMENSION, THUMB_MAX_DIMENSION);

    // Content-addressed cache: <root>/art/<h2>/<hash>_thumb.png — the
    // thumbnail ONLY (security review F5: full-res originals were written
    // and then immediately GC-deleted the same scan since the DB references
    // only the thumbnail; caching them was dead I/O. This pipeline delivers
    // thumbnails; if a future phase needs full-res delivery, re-add the
    // original write AND extend the GC referenced-set to match). Existing
    // files are left untouched (same hash = same content); writes are
    // atomic (temp + rename) so a crash never leaves a partial image.
    let hash = content_hash(&art.data);
    let subdir = cache_root.join("art").join(&hash[..2]);
    let thumb_rel = format!("art/{h2}/{hash}_thumb.png", h2 = &hash[..2]);
    let thumb_path = cache_root.join(&thumb_rel);
    if !thumb_path.exists() {
        if let Err(e) = std::fs::create_dir_all(&subdir) {
            return ArtOutcome::IoFailed(e);
        }
        let mut png = Vec::new();
        // DynamicImage::write_to encodes straight to PNG (no manual
        // ImageEncoder color-type plumbing).
        if thumb
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .is_err()
        {
            return ArtOutcome::Skipped; // encode failure: skip, not error
        }
        if let Err(e) = write_atomic(&thumb_path, &png) {
            return ArtOutcome::IoFailed(e);
        }
    }
    ArtOutcome::Cached(CachedArt {
        rel_path: thumb_rel,
        content_hash: hash,
    })
}

/// Atomic file write: temp file in the target directory, then rename
/// (rename within a directory is atomic on Windows NTFS).
fn write_atomic(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = target.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, target)?;
    Ok(())
}

/// Orphan GC (arch review #17): after a scan, delete cache files whose
/// rel path is no longer referenced by any `albums.artpath`. Returns the
/// number of files removed. Defense against reparse points (security
/// review F3): top-level entries that are not PLAIN directories are
/// skipped, and only strict 2-hex bucket names are traversed — a planted
/// junction can never cause deletions outside the cache root.
pub fn gc_orphans(cache_root: &Path, referenced: &std::collections::HashSet<String>) -> u64 {
    let mut removed: u64 = 0;
    let art_dir = cache_root.join("art");
    let Ok(top) = std::fs::read_dir(&art_dir) else {
        return 0;
    };
    for bucket in top.flatten() {
        // file_type() does NOT follow links: junctions/symlinks are skipped.
        let is_plain_dir = bucket
            .file_type()
            .map(|ft| ft.is_dir() && !ft.is_symlink())
            .unwrap_or(false);
        if !is_plain_dir {
            continue;
        }
        // Only the 2-hex bucket layout the pipeline itself creates.
        let bucket_name = bucket.file_name();
        let bucket_name = bucket_name.to_string_lossy();
        if bucket_name.len() != 2 || !bucket_name.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let Ok(files) = std::fs::read_dir(bucket.path()) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().is_some_and(|e| e == "tmp") {
                if std::fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
                continue; // stale temp from a crash
            }
            let Ok(rel) = path.strip_prefix(cache_root) else {
                continue;
            };
            let rel_text = rel.to_string_lossy().replace('\\', "/");
            if !referenced.contains(&rel_text) && std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn png_bytes(w: u32, h: u32) -> Vec<u8> {
        let img = image::DynamicImage::new_rgb8(w, h);
        let mut buf = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .expect("png encode");
        buf
    }

    fn jpeg_bytes(w: u32, h: u32) -> Vec<u8> {
        let img = image::DynamicImage::new_rgb8(w, h);
        let mut buf = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut buf),
            image::ImageFormat::Jpeg,
        )
        .expect("jpeg encode");
        buf
    }

    fn cache() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("op-art-test-cache");
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn valid_png_is_cached_with_bounded_thumbnail() {
        let out = process_and_cache(
            &Artwork {
                media_type: Some("image/png".into()),
                data: png_bytes(2000, 100),
            },
            &cache(),
        );
        match out {
            ArtOutcome::Cached(c) => {
                assert!(c.rel_path.starts_with("art/"));
                assert!(c.rel_path.ends_with("_thumb.png"));
                assert_eq!(c.content_hash.len(), 64);
                let full = cache().join(&c.rel_path);
                assert!(full.exists(), "thumbnail file must exist");
                let (w, h) = image::image_dimensions(&full).expect("thumb readable");
                assert!(w <= THUMB_MAX_DIMENSION && h <= THUMB_MAX_DIMENSION);
            }
            _ => panic!("valid PNG must be cached"),
        }
    }

    #[test]
    fn valid_jpeg_is_cached() {
        match process_and_cache(
            &Artwork {
                media_type: Some("image/jpeg".into()),
                data: jpeg_bytes(64, 64),
            },
            &cache(),
        ) {
            ArtOutcome::Cached(_) => {}
            _ => panic!("valid JPEG must be cached"),
        }
    }

    #[test]
    fn media_type_lie_is_ignored_bytes_sniffed() {
        // Declared PNG, actual JPEG bytes: the sniffer must win.
        match process_and_cache(
            &Artwork {
                media_type: Some("image/png".into()),
                data: jpeg_bytes(32, 32),
            },
            &cache(),
        ) {
            ArtOutcome::Cached(_) => {} // cached as a JPEG-keyed entry
            _ => panic!("real JPEG inside a PNG MIME lie must still be accepted"),
        }
    }

    #[test]
    fn same_content_maps_to_same_cache_key() {
        let data = png_bytes(50, 50);
        let a = process_and_cache(
            &Artwork {
                media_type: None,
                data: data.clone(),
            },
            &cache(),
        );
        let b = process_and_cache(
            &Artwork {
                media_type: Some("image/jpeg".into()),
                data,
            },
            &cache(),
        );
        match (a, b) {
            (ArtOutcome::Cached(a), ArtOutcome::Cached(b)) => {
                assert_eq!(
                    a.rel_path, b.rel_path,
                    "content-addressed: same bytes, same path"
                );
            }
            _ => panic!("both calls must cache"),
        }
    }

    #[test]
    fn non_image_bytes_are_skipped() {
        let mut junk = vec![0x41u8; 1024];
        junk.extend_from_slice(b"definitely not an image");
        match process_and_cache(
            &Artwork {
                media_type: None,
                data: junk,
            },
            &cache(),
        ) {
            ArtOutcome::Skipped => {}
            _ => panic!("non-image bytes must be skipped"),
        }
    }

    #[test]
    fn empty_artwork_is_skipped() {
        match process_and_cache(
            &Artwork {
                media_type: None,
                data: Vec::new(),
            },
            &cache(),
        ) {
            ArtOutcome::Skipped => {}
            _ => panic!("empty artwork must be skipped"),
        }
    }

    #[test]
    fn over_byte_cap_is_skipped_without_decode() {
        let data = vec![0u8; MAX_ART_BYTES + 1];
        match process_and_cache(
            &Artwork {
                media_type: None,
                data,
            },
            &cache(),
        ) {
            ArtOutcome::Skipped => {}
            _ => panic!("byte cap must reject before any decode"),
        }
    }

    #[test]
    fn png_header_pixel_bomb_is_refused_by_decode_limits() {
        // Hand-built PNG: valid signature + IHDR declaring 20000x20000, no
        // real pixel data. The header alone would pass a byte-count check;
        // the decode-time dimension limit must refuse it.
        let mut data: Vec<u8> = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        let mut ihdr: Vec<u8> = Vec::new();
        ihdr.extend_from_slice(&20000u32.to_be_bytes());
        ihdr.extend_from_slice(&20000u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // bit depth 8, RGB
        let crc_input_len = (ihdr.len() as u32).to_be_bytes();
        data.extend_from_slice(&crc_input_len); // length
        data.extend_from_slice(b"IHDR");
        data.extend_from_slice(&ihdr);
        // CRC intentionally wrong — a malformed chunk must ALSO be refused.
        data.extend_from_slice(&[0, 0, 0, 0]);
        match process_and_cache(
            &Artwork {
                media_type: None,
                data,
            },
            &cache(),
        ) {
            ArtOutcome::Skipped => {}
            _ => panic!("pixel-bomb header must be refused"),
        }
    }

    #[test]
    fn truncated_jpeg_is_skipped() {
        let mut data = jpeg_bytes(256, 256);
        let cut = data.len() / 2;
        data.truncate(cut);
        match process_and_cache(
            &Artwork {
                media_type: None,
                data,
            },
            &cache(),
        ) {
            ArtOutcome::Skipped => {}
            _ => panic!("truncated JPEG must be skipped"),
        }
    }

    #[test]
    fn garbage_after_valid_header_is_skipped() {
        let mut data = png_bytes(16, 16);
        data.truncate(33); // signature + partial IHDR
        data.extend_from_slice(&[0xFF; 64]);
        match process_and_cache(
            &Artwork {
                media_type: None,
                data,
            },
            &cache(),
        ) {
            ArtOutcome::Skipped => {}
            _ => panic!("corrupt trailing data must be skipped"),
        }
    }

    #[test]
    fn gc_removes_orphans_and_stale_tmp_keeps_referenced() {
        let root = std::env::temp_dir().join("op-art-test-gc");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("art/ab")).unwrap();
        let keep = root.join("art/ab/deadbeef_thumb.png");
        std::fs::write(&keep, png_bytes(8, 8)).unwrap();
        let orphan = root.join("art/ab/orphan_thumb.png");
        std::fs::write(&orphan, png_bytes(8, 8)).unwrap();
        let stale = root.join("art/ab/partial.tmp");
        std::fs::write(&stale, b"x").unwrap();
        let referenced: HashSet<String> = ["art/ab/deadbeef_thumb.png".to_string()]
            .into_iter()
            .collect();
        let removed = gc_orphans(&root, &referenced);
        assert_eq!(removed, 2, "orphan + stale tmp removed");
        assert!(keep.exists());
        assert!(!orphan.exists());
        assert!(!stale.exists());
    }

    #[test]
    fn atomic_write_leaves_no_tmp_behind() {
        let root = std::env::temp_dir().join("op-art-test-atomic");
        let _ = std::fs::remove_dir_all(&root);
        let target = root.join("out");
        std::fs::create_dir_all(&root).unwrap();
        write_atomic(&target, b"payload").expect("write");
        assert!(target.exists());
        let leftovers: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|e| e == "tmp"))
            .collect();
        assert!(leftovers.is_empty(), "no .tmp may remain after success");
    }
}
