//! SA-001 hostile regression coverage (2026-11-06): an oversized leading
//! ID3v2 tag must be bounded — the guard skips it before the probe so the
//! upstream unbounded frame-body allocation behavior cannot run — while
//! legitimate embedded covers must still extract through the normal parse
//! path.
//!
//! Fixtures are constructed in-test (pure Rust, std + the approved `image`
//! crate for a real PNG payload); no binary fixture blobs are committed.

use std::io::{Cursor, Write as _};
use std::path::PathBuf;

use op_library::{SymphoniaTags, TagSource};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio")
}

fn temp_dir(name: &str) -> PathBuf {
    // Per-test directory: the harness runs tests in parallel threads, and a
    // shared dir would let one test's cleanup delete another's fixture.
    let dir = std::env::temp_dir().join(format!("op-id3-guard-{}-{name}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// 28-bit syncsafe big-endian encoding (4x7 bits).
fn syncsafe(size: u32) -> [u8; 4] {
    let s = u64::from(size);
    [
        ((s >> 21) & 0x7F) as u8,
        ((s >> 14) & 0x7F) as u8,
        ((s >> 7) & 0x7F) as u8,
        (s & 0x7F) as u8,
    ]
}

/// ID3v2.3 header: "ID3" + (3, 0) + flags + syncsafe size.
fn id3v23_header(flags: u8, size: u32) -> Vec<u8> {
    let mut h = vec![b'I', b'D', b'3', 3, 0, flags];
    h.extend_from_slice(&syncsafe(size));
    h
}

/// ID3v2.3 frame: 4-byte id + u32 BE size + u16 flags + body.
fn id3v23_frame(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut f = id.to_vec();
    f.extend_from_slice(&(body.len() as u32).to_be_bytes());
    f.extend_from_slice(&0u16.to_be_bytes());
    f.extend_from_slice(body);
    f
}

/// A real (tiny) PNG payload via the approved image crate.
fn tiny_png() -> Vec<u8> {
    let img = image::DynamicImage::new_rgb8(2, 2);
    let mut buf = Vec::new();
    img.write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Png)
        .expect("png encode");
    buf
}

/// A complete, legitimate ID3v2.3 tag: TIT2 + APIC (front-cover PNG).
fn legit_tag(title: &str, png: &[u8]) -> Vec<u8> {
    let tit2_body = {
        let mut b = vec![0u8]; // ISO-8859-1 encoding byte
        b.extend_from_slice(title.as_bytes());
        b.push(0); // null terminator
        b
    };
    let apic_body = {
        let mut b = vec![0u8]; // encoding
        b.extend_from_slice(b"image/png\0");
        b.push(3); // picture type: front cover
        b.push(0); // empty description, null-terminated
        b.extend_from_slice(png);
        b
    };
    let mut body = id3v23_frame(b"TIT2", &tit2_body);
    body.extend(id3v23_frame(b"APIC", &apic_body));
    let mut tag = id3v23_header(0x00, body.len() as u32);
    tag.extend(body);
    tag
}

fn cleanup(dir: &PathBuf) {
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn hostile_truncated_oversized_tag_is_a_controlled_failure() {
    let dir = temp_dir("truncated");
    let path = dir.join("hostile-truncated.mp3");
    // Header claims 40 MiB of tag; nothing follows — the guard skips past
    // EOF and the probe ends at EOF (controlled parse failure, no panic,
    // no oversized allocation).
    let mut file = std::fs::File::create(&path).expect("create");
    file.write_all(&id3v23_header(0x00, 40 * 1024 * 1024))
        .expect("write");
    drop(file);

    let result = SymphoniaTags.read(&path);
    assert!(
        result.is_err(),
        "truncated hostile tag must be a controlled parse failure"
    );
    cleanup(&dir);
}

#[test]
fn hostile_oversized_tag_is_skipped_and_audio_still_parses() {
    let dir = temp_dir("full");
    let path = dir.join("hostile-full.mp3");
    let claimed: u32 =
        u32::try_from(op_library::MAX_ID3V2_TAG_BYTES).expect("fits u32") + 1024 * 1024;
    let audio = std::fs::read(fixtures().join("tone_a.mp3")).expect("fixture audio");
    // Header claims ceiling+1 MiB. The body carries a marker TIT2 (which
    // must NEVER surface — the whole outer tag is skipped) followed by
    // zero padding to exactly `claimed` bytes, then real audio at
    // 10 + claimed, exactly where the guard's seek lands. Any tag found
    // after the skip (tone_a.mp3 carries its own legitimate one) parsing
    // is CORRECT behavior — the guard skips only the leading hostile tag.
    let marker_body = {
        let mut b = vec![0u8];
        b.extend_from_slice(b"HOSTILE-OUTER\0");
        b
    };
    let marker_frame = id3v23_frame(b"TIT2", &marker_body);
    let mut file = std::fs::File::create(&path).expect("create");
    file.write_all(&id3v23_header(0x00, claimed))
        .expect("write header");
    file.write_all(&marker_frame).expect("write marker");
    let mut remaining = u64::from(claimed) - marker_frame.len() as u64;
    let chunk = vec![0u8; 64 * 1024];
    while remaining > 0 {
        let n = remaining.min(chunk.len() as u64) as usize;
        file.write_all(&chunk[..n]).expect("write body");
        remaining -= n as u64;
    }
    file.write_all(&audio).expect("write audio");
    drop(file);

    let (tags, facts) = SymphoniaTags
        .read(&path)
        .expect("parse must succeed via the guard's skip path");
    // The pathological OUTER tag is dropped: its marker title never
    // surfaces and it contributes no artwork.
    assert_ne!(
        tags.title.as_deref(),
        Some("HOSTILE-OUTER"),
        "the skipped outer tag must not be parsed"
    );
    assert!(tags.artwork.is_none(), "outer tag contributes no artwork");
    // The container still parses — audio facts flow normally.
    assert!(
        facts.sample_rate.is_some(),
        "audio facts must survive the skip"
    );
    cleanup(&dir);
}

#[test]
fn legitimate_embedded_cover_still_extracts() {
    let dir = temp_dir("legit");
    let path = dir.join("legit-cover.mp3");
    let png = tiny_png();
    let audio = std::fs::read(fixtures().join("tone_a.mp3")).expect("fixture audio");
    // A normal-sized tag (claimed size == actual body) parses as always:
    // TIT2 text and the front-cover PNG both extract.
    let mut file = std::fs::File::create(&path).expect("create");
    file.write_all(&legit_tag("Guarded Title", &png))
        .expect("write tag");
    file.write_all(&audio).expect("write audio");
    drop(file);

    let (tags, facts) = SymphoniaTags.read(&path).expect("legit tag must parse");
    assert_eq!(tags.title.as_deref(), Some("Guarded Title"));
    let art = tags.artwork.expect("front-cover PNG must extract");
    assert_eq!(art.media_type.as_deref(), Some("image/png"));
    assert!(!art.data.is_empty());
    assert!(art.data.len() <= op_library::MAX_ART_BYTES);
    assert!(facts.sample_rate.is_some());
    cleanup(&dir);
}
