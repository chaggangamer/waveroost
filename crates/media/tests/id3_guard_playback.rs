//! The bounded ID3v2 guard verified on the PLAYBACK/PROBE path
//! (the op-library edge). A hostile oversized leading tag must
//! be skipped before the probe in `decode_file`/`probe_meta` exactly as in
//! the scan path; normal files must be untouched. Fixtures built in-test
//! (no binary blobs committed); real audio = the repo's own
//! `fixtures/audio/tone_a.mp3`.

use std::io::Write as _;
use std::path::PathBuf;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio")
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("op-id3-playback-{}-{name}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn cleanup(dir: &PathBuf) {
    let _ = std::fs::remove_dir_all(dir);
}

/// 28-bit syncsafe big-endian encoding (4×7 bits).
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

fn write_file(path: &PathBuf, parts: &[&[u8]]) {
    let mut file = std::fs::File::create(path).expect("create");
    for part in parts {
        file.write_all(part).expect("write");
    }
}

#[test]
fn probe_meta_survives_hostile_oversized_leading_tag() {
    let dir = temp_dir("probe");
    let path = dir.join("hostile-full.mp3");
    let claimed: u32 =
        u32::try_from(op_library::MAX_ID3V2_TAG_BYTES).expect("fits u32") + 1024 * 1024;
    let audio = std::fs::read(fixtures().join("tone_a.mp3")).expect("fixture audio");
    // Header claims ceiling+1 MiB; the actual body is exactly that big
    // (zeros), then real audio at 10 + claimed — where the guard's seek
    // lands. The probe must start at the container, never the tag.
    let zeros = vec![0u8; claimed as usize];
    write_file(&path, &[&id3v23_header(0x00, claimed), &zeros, &audio]);
    let meta = op_media::probe_meta(&path).expect("probe must succeed via the skip path");
    assert!(
        meta.sample_rate > 0,
        "container facts must survive the skip"
    );
    cleanup(&dir);
}

#[test]
fn decode_file_survives_hostile_oversized_leading_tag() {
    let dir = temp_dir("decode");
    let path = dir.join("hostile-full.mp3");
    let claimed: u32 =
        u32::try_from(op_library::MAX_ID3V2_TAG_BYTES).expect("fits u32") + 1024 * 1024;
    let audio = std::fs::read(fixtures().join("tone_a.mp3")).expect("fixture audio");
    let zeros = vec![0u8; claimed as usize];
    write_file(&path, &[&id3v23_header(0x00, claimed), &zeros, &audio]);
    let decoded = op_media::decode_file(&path).expect("decode must succeed via the skip path");
    assert!(
        !decoded.samples.is_empty(),
        "real audio must decode after the skipped tag"
    );
    assert!(decoded.sample_rate > 0);
    cleanup(&dir);
}

#[test]
fn truncated_hostile_tag_is_a_controlled_playback_failure() {
    let dir = temp_dir("truncated");
    let path = dir.join("hostile-truncated.mp3");
    // Claims 40 MiB of tag; nothing follows — the guard skips past EOF and
    // the probe ends at EOF (controlled Err; no panic, no big allocation).
    write_file(&path, &[&id3v23_header(0x00, 40 * 1024 * 1024)]);
    assert!(op_media::probe_meta(&path).is_err());
    assert!(op_media::decode_file(&path).is_err());
    cleanup(&dir);
}

#[test]
fn normal_tagged_files_are_untouched() {
    let dir = temp_dir("normal");
    let meta = op_media::probe_meta(&fixtures().join("tone_a.mp3")).expect("plain fixture probes");
    assert!(meta.sample_rate > 0);
    let meta = op_media::probe_meta(&fixtures().join("tagged_unicode.mp3"))
        .expect("tagged fixture probes");
    assert!(meta.sample_rate > 0);
    cleanup(&dir);
}
