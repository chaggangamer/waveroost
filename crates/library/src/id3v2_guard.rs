//! Bounded leading-ID3v2 handling (SA-001 mitigation, 2026-11-06).
//!
//! Upstream state (pinned symphonia 0.6.1): the ID3v2 reader materializes
//! every frame body with no size limit — the frame readers carry
//! `// TODO: Apply a limit.` (`id3v2/frames/readers.rs`, APIC) and the
//! root allocation is `read_boxed_slice_exact` in `id3v2/frames.rs` for
//! EVERY frame type; `MetadataOptions::limit_visual_bytes` is
//! dead code (`Id3v2Reader::try_new` binds `_opts` and never reads it).
//! `MediaSourceStream::read_boxed_slice_exact` uses the hardened default
//! (`safe_read_into_boxed_slice`), which grows the buffer progressively, so
//! a frame claim WITH bytes present on disk still ends up fully allocated
//! (syncsafe ceiling ≈ 256 MiB; the APIC reader then copies the remainder
//! into the `Visual`, doubling the transient footprint). A hostile leading
//! tag therefore causes a ~0.5 GiB-class transient per file in the scan
//! thread before Waveroost's 8 MiB extraction cap ever applies.
//!
//! Mitigation (smallest correct, no new dependencies): before probing,
//! inspect ONLY the 10-byte leading ID3v2 header. If the tag claims more
//! than [`MAX_ID3V2_TAG_BYTES`], seek past the claimed tag region so the
//! probe starts at the container. Tags of such a pathological file are
//! dropped (deterministic filename/metadata fallbacks apply downstream);
//! audio facts and duration are unaffected. Worst-case transient for tags
//! under the ceiling is ≤ ~2× the ceiling, matching the artwork decode
//! budget (`MAX_ALLOC_BYTES`).
//!
//! Fail-open policy: anything not positively identified as a plain,
//! oversized leading ID3v2 tag leaves behavior unchanged — unsynchronised
//! tags (0x80), extended headers (0x40), exotic major versions, short or
//! malformed headers all take the normal parse path (their residuals are
//! recorded in SECURITY.md).
//!
//! Scope: the LEADING tag only (the shape the guard is verified against).
//! Trailing metadata (APE/ID3v1/ID3v2-footer) is out of scope; the playback
//! path (op-media) retains the upstream residual and is a recorded
//! follow-up proposal.

use std::io::{Read, Seek};

/// Leading ID3v2 tags claiming more than this are skipped before probing.
/// Rationale: 4× the artwork byte cap (`MAX_ART_BYTES`, 8 MiB); a tag under
/// this ceiling bounds the worst transient to ≈ 2× the ceiling, matching
/// the bounded-decode budget; real-world tags (multi-cover deluxe editions
/// included) stay far below it.
pub const MAX_ID3V2_TAG_BYTES: u64 = 32 * 1024 * 1024;

/// ID3v2 header length: "ID3" + major + revision + flags + syncsafe size.
const HEADER_LEN: usize = 10;

/// Offset to seek to before probing, when the leading ID3v2 tag claims an
/// oversized body. `None` = parse normally (behavior unchanged).
///
/// Testable core over any `Read + Seek` (files in prod, cursors in tests).
///
/// NOTE for callers: this leaves the reader positioned AFTER the header.
/// Every probe path rewinds to 0 first and then seeks to the returned
/// offset only when this returns `Some` — otherwise the probe would start
/// mid-tag and silently lose tags on every normally-tagged file.
/// (exposed crate-public so the op-media playback/probe path
/// reuses the identical guard; the module stays private and the lib.rs
/// re-export is the ONLY public surface.)
pub fn leading_id3v2_skip_from(reader: &mut (impl Read + Seek)) -> Option<u64> {
    let mut header = [0u8; HEADER_LEN];
    reader.read_exact(&mut header).ok()?;

    if &header[0..3] != b"ID3" {
        return None;
    }
    let major = header[3];
    // Only versions 2.2–2.4 exist; anything else is not a tag layout we
    // claim to understand — fail open (symphonia handles/errors as before).
    if !(2..=4).contains(&major) {
        return None;
    }
    let flags = header[5];
    // Unsynchronised tag (v2.3 whole-tag; v2.4 header-level): stored sizes
    // no longer map to on-disk spans — fail open.
    if flags & 0x80 != 0 {
        return None;
    }
    // Extended header present: body layout is version-specific — fail open.
    if flags & 0x40 != 0 {
        return None;
    }
    let tag_size = u64::from(syncsafe(&header[6..HEADER_LEN]));
    if tag_size > MAX_ID3V2_TAG_BYTES {
        // Seek target past the claimed tag body; the probe starts at the
        // container. An overshooting (malformed) claim ends the probe at
        // EOF — a controlled parse failure, no oversized allocation.
        Some(tag_size + HEADER_LEN as u64)
    } else {
        None
    }
}

/// 28-bit big-endian syncsafe integer (4×7 bits, top bit of each byte 0).
fn syncsafe(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .fold(0u32, |acc, &b| (acc << 7) | u32::from(b & 0x7F))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Build a 10-byte ID3v2 header with a syncsafe-encoded size.
    fn id3_header(major: u8, flags: u8, size: u32) -> [u8; HEADER_LEN] {
        let mut h = [0u8; HEADER_LEN];
        h[0..3].copy_from_slice(b"ID3");
        h[3] = major;
        h[4] = 0; // revision
        h[5] = flags;
        let size = u64::from(size);
        h[6] = ((size >> 21) & 0x7F) as u8;
        h[7] = ((size >> 14) & 0x7F) as u8;
        h[8] = ((size >> 7) & 0x7F) as u8;
        h[9] = (size & 0x7F) as u8;
        h
    }

    fn verdict(bytes: &[u8]) -> Option<u64> {
        let mut cursor = Cursor::new(bytes.to_vec());
        leading_id3v2_skip_from(&mut cursor)
    }

    /// Just over the ceiling.
    const HUGE: u32 = (MAX_ID3V2_TAG_BYTES as u32) + (1024 * 1024);

    #[test]
    fn oversized_leading_tag_is_skipped_for_all_supported_versions() {
        for major in [2u8, 3, 4] {
            let mut bytes = id3_header(major, 0x00, HUGE).to_vec();
            bytes.extend_from_slice(b"tag-body-not-read");
            assert_eq!(
                verdict(&bytes),
                Some(u64::from(HUGE) + HEADER_LEN as u64),
                "v2.{major} oversized tag must be skipped"
            );
        }
    }

    #[test]
    fn normal_sized_tag_parses_normally() {
        // 1 MiB claim (typical large cover tag) — the normal parse path.
        let bytes = id3_header(3, 0x00, 1024 * 1024);
        assert_eq!(verdict(&bytes), None);
        // Zero-size and small tags likewise.
        assert_eq!(verdict(&id3_header(3, 0x00, 0)), None);
        assert_eq!(verdict(&id3_header(4, 0x00, 2000)), None);
    }

    #[test]
    fn maximum_syncsafe_claim_is_skipped() {
        // 0x0FFFFFFF = the syncsafe ceiling (~256 MiB) — the F1 attack shape.
        let bytes = id3_header(3, 0x00, 0x0FFF_FFFF);
        assert_eq!(
            verdict(&bytes),
            Some(u64::from(0x0FFF_FFFFu32) + HEADER_LEN as u64)
        );
    }

    #[test]
    fn unsynchronised_flag_fails_open() {
        let bytes = id3_header(3, 0x80, HUGE);
        assert_eq!(
            verdict(&bytes),
            None,
            "unsync tags must take the normal path"
        );
    }

    #[test]
    fn extended_header_flag_fails_open() {
        let bytes = id3_header(4, 0x40, HUGE);
        assert_eq!(
            verdict(&bytes),
            None,
            "extended headers must take the normal path"
        );
    }

    #[test]
    fn non_id3_and_short_input_fail_open() {
        assert_eq!(verdict(b"ID4\x03\x00\x00\x00\x00\x00\x10"), None);
        assert_eq!(verdict(b"fLaC\x00\x00\x00\x22"), None);
        assert_eq!(verdict(b"ID3\x03"), None, "short header must fail open");
    }

    #[test]
    fn exotic_major_versions_fail_open() {
        assert_eq!(verdict(&id3_header(1, 0x00, HUGE)), None);
        assert_eq!(verdict(&id3_header(9, 0x00, HUGE)), None);
    }

    #[test]
    fn empty_input_fails_open() {
        assert_eq!(verdict(b""), None);
    }
}
