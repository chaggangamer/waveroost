//! Integration-level verification of the artwork pipeline over the
//! PUBLIC API (op_library::process_and_cache / gc_orphans / Artwork /
//! ArtOutcome). Hostile-input coverage: malformed,
//! truncated, MIME-lies, byte-cap, cache-key collisions, GC correctness.

use op_library::{
    gc_orphans, process_and_cache, ArtOutcome, Artwork, MAX_ART_BYTES, THUMB_MAX_DIMENSION,
};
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
    let dir = std::env::temp_dir().join("op-art-int-cache");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

#[test]
fn valid_png_caches_bounded_thumbnail() {
    match process_and_cache(
        &Artwork {
            media_type: Some("image/png".into()),
            data: png_bytes(2000, 100),
        },
        &cache(),
    ) {
        ArtOutcome::Cached(c) => {
            assert!(c.rel_path.starts_with("art/"));
            assert!(c.rel_path.ends_with("_thumb.png"));
            assert_eq!(c.content_hash.len(), 64);
            let full = cache().join(&c.rel_path);
            let (w, h) = image::image_dimensions(&full).expect("thumb readable");
            assert!(w <= THUMB_MAX_DIMENSION && h <= THUMB_MAX_DIMENSION);
        }
        _ => panic!("valid PNG must cache"),
    }
}

#[test]
fn truncated_jpeg_is_skipped_even_though_decoder_is_lenient() {
    let mut data = jpeg_bytes(256, 256);
    data.truncate(data.len() / 2);
    match process_and_cache(
        &Artwork {
            media_type: None,
            data,
        },
        &cache(),
    ) {
        ArtOutcome::Skipped => {}
        _ => panic!("truncated JPEG must be skipped (completeness check)"),
    }
}

#[test]
fn truncated_png_is_skipped() {
    let mut data = png_bytes(64, 64);
    data.truncate(data.len() - 6); // cut into the IEND trailer
    match process_and_cache(
        &Artwork {
            media_type: None,
            data,
        },
        &cache(),
    ) {
        ArtOutcome::Skipped => {}
        _ => panic!("truncated PNG must be skipped"),
    }
}

#[test]
fn mime_lie_is_ignored() {
    // Declared PNG, actual JPEG bytes: sniffer decides; still cached.
    match process_and_cache(
        &Artwork {
            media_type: Some("image/png".into()),
            data: jpeg_bytes(32, 32),
        },
        &cache(),
    ) {
        ArtOutcome::Cached(_) => {}
        _ => panic!("real JPEG inside a PNG MIME lie must still cache"),
    }
}

#[test]
fn non_image_and_oversized_header_inputs_are_skipped() {
    // Pure junk.
    let junk = b"this is definitely not an image, just bytes".to_vec();
    assert!(matches!(
        process_and_cache(
            &Artwork {
                media_type: None,
                data: junk
            },
            &cache()
        ),
        ArtOutcome::Skipped
    ));
    // PNG header declaring 20000x20000 with wrong CRC: refused by limits.
    let mut bomb: Vec<u8> = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr: Vec<u8> = Vec::new();
    ihdr.extend_from_slice(&20000u32.to_be_bytes());
    ihdr.extend_from_slice(&20000u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    bomb.extend_from_slice(&(ihdr.len() as u32).to_be_bytes());
    bomb.extend_from_slice(b"IHDR");
    bomb.extend_from_slice(&ihdr);
    bomb.extend_from_slice(&[0, 0, 0, 0]);
    assert!(matches!(
        process_and_cache(
            &Artwork {
                media_type: None,
                data: bomb
            },
            &cache()
        ),
        ArtOutcome::Skipped
    ));
}

#[test]
fn byte_cap_rejects_before_decode() {
    let data = vec![0u8; MAX_ART_BYTES + 1];
    assert!(matches!(
        process_and_cache(
            &Artwork {
                media_type: None,
                data
            },
            &cache()
        ),
        ArtOutcome::Skipped
    ));
}

#[test]
fn same_content_same_key_and_gc_consistency() {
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
    let (a, b) = match (a, b) {
        (ArtOutcome::Cached(a), ArtOutcome::Cached(b)) => (a, b),
        _ => panic!("both must cache"),
    };
    assert_eq!(a.rel_path, b.rel_path, "content-addressed key");

    // GC keeps the referenced entry and removes the unreferenced one.
    let root = std::env::temp_dir().join("op-art-int-gc");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("art/ab")).unwrap();
    std::fs::write(root.join("art/ab/keep_thumb.png"), png_bytes(8, 8)).unwrap();
    std::fs::write(root.join("art/ab/gone_thumb.png"), png_bytes(8, 8)).unwrap();
    std::fs::write(root.join("art/ab/partial.tmp"), b"x").unwrap();
    let referenced: HashSet<String> = [a.rel_path.clone(), "art/ab/keep_thumb.png".into()]
        .into_iter()
        .collect();
    let removed = gc_orphans(&root, &referenced);
    assert_eq!(removed, 2, "orphan + stale tmp removed");
    assert!(root.join("art/ab/keep_thumb.png").exists());
    assert!(!root.join("art/ab/gone_thumb.png").exists());
}

// ---- opart strict path matcher (op_library::is_valid_art_path) ----

const HEX64: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[test]
fn opart_accepts_only_strict_cache_paths() {
    assert!(op_library::is_valid_art_path(&format!(
        "/art/ab/{HEX64}_thumb.png"
    )));
    assert!(op_library::is_valid_art_path(&format!(
        "/art/f3/{HEX64}.png"
    )));
    assert!(op_library::is_valid_art_path(&format!(
        "/art/f3/{HEX64}.jpg"
    )));
}

#[test]
fn opart_rejects_traversal_and_extra_segments() {
    assert!(!op_library::is_valid_art_path("/art/../../../etc/passwd"));
    assert!(!op_library::is_valid_art_path(&format!(
        "/art/ab/{HEX64}_thumb.png/extra"
    )));
    assert!(!op_library::is_valid_art_path("/art/ab/sub/x.png"));
}

#[test]
fn opart_rejects_bad_bucket_and_name() {
    assert!(!op_library::is_valid_art_path(&format!(
        "/art/zz/{HEX64}_thumb.png"
    )));
    assert!(!op_library::is_valid_art_path(&format!(
        "/art/a/{HEX64}_thumb.png"
    )));
    assert!(!op_library::is_valid_art_path(&format!(
        "/art/ab/short{HEX64}_thumb.png"
    )));
    assert!(!op_library::is_valid_art_path(&format!(
        "/art/ab/{HEX64}%2e%2e.png"
    )));
    assert!(!op_library::is_valid_art_path(&format!(
        "/art/ab/{HEX64}_thumb.jpg"
    )));
    assert!(!op_library::is_valid_art_path(&format!(
        "/art/ab/{HEX64}.exe"
    )));
    assert!(!op_library::is_valid_art_path("/art/ab/"));
    assert!(!op_library::is_valid_art_path("/art/"));
    assert!(!op_library::is_valid_art_path("/"));
}

#[cfg(windows)]
#[test]
fn gc_skips_junction_buckets_and_plain_files_instead_of_dirs() {
    // Security review F3: a junction planted at art/<name> must NOT be
    // traversed (deletions could otherwise escape the cache root), and
    // non-directory entries at the bucket level are ignored. NTFS
    // junctions exist only on Windows; the POSIX twin below keeps the
    // traversal-guard coverage alive on Linux.
    let root = std::env::temp_dir().join("op-art-int-gc-junction");
    let _ = std::fs::remove_dir_all(&root);
    let outside = std::env::temp_dir().join("op-art-int-gc-outside");
    let _ = std::fs::remove_dir_all(&outside);
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("victim.png"), png_bytes(8, 8)).unwrap();

    std::fs::create_dir_all(root.join("art")).unwrap();
    // A junction at art/zz pointing outside the cache root.
    let junction = root.join("art").join("zz");
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&junction)
        .arg(&outside)
        .status()
        .expect("spawn mklink");
    assert!(status.success(), "mklink /J must succeed for the test");
    // A plain FILE at the bucket level (not a directory).
    std::fs::write(root.join("art").join("notadir"), b"x").unwrap();

    let removed = gc_orphans(&root, &HashSet::new());
    assert_eq!(removed, 0, "nothing inside the cache root may be deleted");
    assert!(
        outside.join("victim.png").exists(),
        "files outside the cache root must survive"
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&outside);
}

#[cfg(unix)]
#[test]
fn gc_skips_symlink_buckets_and_plain_files_instead_of_dirs() {
    // POSIX twin of the NTFS junction test (same security-review F3
    // property): a symlinked bucket at art/<name> must NOT be traversed,
    // and non-directory entries at the bucket level are ignored. Windows
    // keeps the junction test above; this keeps the guard covered on
    // Linux instead of silently dropping the coverage.
    let root = std::env::temp_dir().join("op-art-int-gc-symlink");
    let _ = std::fs::remove_dir_all(&root);
    let outside = std::env::temp_dir().join("op-art-int-gc-outside");
    let _ = std::fs::remove_dir_all(&outside);
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("victim.png"), png_bytes(8, 8)).unwrap();

    std::fs::create_dir_all(root.join("art")).unwrap();
    // A symlink at art/zz pointing outside the cache root.
    std::os::unix::fs::symlink(&outside, root.join("art").join("zz")).expect("create symlink");
    // A plain FILE at the bucket level (not a directory).
    std::fs::write(root.join("art").join("notadir"), b"x").unwrap();

    let removed = gc_orphans(&root, &HashSet::new());
    assert_eq!(removed, 0, "nothing inside the cache root may be deleted");
    assert!(
        outside.join("victim.png").exists(),
        "files outside the cache root must survive"
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&outside);
}
