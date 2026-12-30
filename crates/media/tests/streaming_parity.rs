//! F-01 streaming decoder parity: the bounded-memory streaming path must
//! produce the same sample stream as the verified whole-file decode
//! (`decode_file`) on every valid fixture — same rate, same channel count,
//! same length, bit-exact samples. Both paths share `open_format_reader`
//! (same probe, same decoder, same packet order), and Symphonia codecs are
//! deterministic, so divergence would mean a real defect in the streaming
//! loop.
//!
//! `tone.opus` is deliberately excluded from the parity list: Symphonia
//! ships no Opus decoder (the recorded Opus gate). Its consistent failure
//! on both paths is asserted separately.

use std::path::PathBuf;

use op_media::{decode_file, StreamingTrack};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/audio")
        .join(name)
}

/// Every valid fixture the whole-file path decodes today. The corrupt_*
/// fixtures are the ER-1 hostile-input class exercised by decode_file's
/// own tests; MANIFEST.md documents the corpus.
const VALID_FIXTURES: &[&str] = &[
    "gapless_reference.wav",
    "multi_artist.mp3",
    "tagged_no_tags.mp3",
    "tagged_unicode.flac",
    "tagged_unicode.m4a",
    "tagged_unicode.mp3",
    "tone.flac",
    "tone.m4a",
    "tone.ogg",
    "tone.wav",
    "tone_a.mp3",
    "tone_b.mp3",
];

#[test]
fn streaming_matches_whole_file_decode_on_every_valid_fixture() {
    for name in VALID_FIXTURES {
        let path = fixture(name);
        let whole =
            decode_file(&path).unwrap_or_else(|e| panic!("{name}: whole-file decode failed: {e}"));
        let streamed = StreamingTrack::open(&path)
            .unwrap_or_else(|e| panic!("{name}: streaming open failed: {e}"));

        assert_eq!(streamed.sample_rate(), whole.sample_rate, "{name}: rate");
        assert_eq!(
            usize::from(streamed.channels()),
            whole.channels,
            "{name}: channels"
        );

        let samples: Vec<f32> = streamed.collect();
        assert_eq!(samples.len(), whole.samples.len(), "{name}: sample count");
        // Bool form, not assert_eq!: a mismatch must not dump two full
        // sample vectors into the failure output.
        assert!(
            samples == whole.samples,
            "{name}: sample stream diverges from the whole-file decode"
        );
    }
}

/// The recorded Opus gate must behave consistently on the streaming path:
/// the probe succeeds but no Opus decoder exists, so `open` fails with a
/// controlled error exactly like `decode_file`.
#[test]
fn opus_fails_on_both_paths_consistently() {
    let path = fixture("tone.opus");
    let whole = decode_file(&path);
    let streamed = StreamingTrack::open(&path);
    assert!(
        whole.is_err(),
        "opus whole-file decode must keep failing (recorded gate)"
    );
    assert!(
        streamed.is_err(),
        "opus streaming open must fail identically (recorded gate)"
    );
}
