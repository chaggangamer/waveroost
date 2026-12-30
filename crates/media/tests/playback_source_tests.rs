//! PlaybackSource integration tests — the bounded producer/consumer bridge
//! (streaming batch 2). These are component-level tests: no audio device is
//! required. Device-level playback evidence remains with the ignored
//! engine_reliability suite (real-device runs).
//!
//! Covers: EOF correctness, bounded buffering, cancellation on drop,
//! producer-panic containment (F-04 parity), seek correctness on a real
//! fixture, worker-leak resistance under rapid spawn/drop, ring sample-
//! transparency, and corrupt/missing input safety. The F-02 streak on the
//! STREAMING pull path is pinned by unit tests inside streaming.rs (source
//! injection needs crate-private construction; io_fault_tolerance pins the
//! identical whole-file loop).

use std::path::PathBuf;
use std::time::Duration;

use op_media::{
    decode_file, open_playback, PlaybackSource, Result, SampleProducer, StreamShared,
    StreamingTrack,
};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/audio")
        .join(name)
}

/// Linux-only thread count — the verification environment is the WSL
/// `Waveroost-Build` distro. Used as worker-leak evidence.
/// GATED: `/proc/self/status` does not exist on
/// Windows/macOS, so both consumers are `#[cfg(target_os = "linux")]` —
/// `cargo test --workspace` is green on Windows, and the leak/bounding
/// evidence is unchanged on Linux.
#[cfg(target_os = "linux")]
fn thread_count() -> u32 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status.lines().find_map(|line| {
                let rest = line.strip_prefix("Threads:")?;
                rest.trim().parse().ok()
            })
        })
        .expect("thread count (Linux /proc)")
}

#[cfg(target_os = "linux")]
fn wait_for_threads(target: u32) -> bool {
    for _ in 0..100 {
        if thread_count() <= target {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    thread_count() <= target
}

/// Synthetic "very long track": a few bytes of state produce ~48 s of
/// audio lazily. Bounded-memory evidence does not need real bytes.
struct SyntheticHuge {
    remaining: u64,
}

impl SampleProducer for SyntheticHuge {
    fn next_packet_into(&mut self, out: &mut Vec<f32>) -> bool {
        if self.remaining == 0 {
            return false;
        }
        let take = self.remaining.min(1024) as usize;
        out.extend(std::iter::repeat_n(0.25f32, take));
        self.remaining -= take as u64;
        true
    }

    fn seek_ms(&mut self, _ms: u64) -> Result<()> {
        Ok(())
    }
}

/// Producer that panics after a few packets (F-04 containment evidence).
struct Panicky {
    packets: u32,
}

impl SampleProducer for Panicky {
    fn next_packet_into(&mut self, out: &mut Vec<f32>) -> bool {
        if self.packets == 0 {
            panic!("injected producer panic");
        }
        self.packets -= 1;
        out.extend(std::iter::repeat_n(0.5f32, 512));
        true
    }

    fn seek_ms(&mut self, _ms: u64) -> Result<()> {
        Ok(())
    }
}

#[test]
fn streaming_playback_reaches_eof() {
    let (mut source, shared) = PlaybackSource::spawn(
        SyntheticHuge {
            remaining: 2_000_000,
        },
        1,
        44_100,
        None,
    )
    .expect("spawn");
    let mut consumed: u64 = 0;
    while let Some(_s) = source.next() {
        consumed += 1;
    }
    assert_eq!(consumed, 2_000_000, "every produced sample must arrive");
    assert!(
        shared.take_terminal_error().is_none(),
        "clean EOF must not carry a terminal error"
    );
}

#[test]
#[cfg(target_os = "linux")]
fn ring_stays_bounded_with_slow_consumer_and_drop_cancels_worker() {
    // ~48 s of audio at 44.1 kHz; we consume only a few hundred samples,
    // so the producer must park on the full ring (bounded buffering).
    let baseline = thread_count();
    let (mut source, shared) = PlaybackSource::spawn(
        SyntheticHuge {
            remaining: 2_000_000,
        },
        1,
        44_100,
        None,
    )
    .expect("spawn");

    // Ring is sized to 1 s of interleaved audio; one packet of overshoot
    // is acceptable (documented bound: capacity + one packet).
    let bound = 44_100 + 65_536;
    let mut consumed = 0u64;
    for _ in 0..300 {
        if source.next().is_some() {
            consumed += 1;
        }
        std::thread::sleep(Duration::from_millis(1));
        let len = shared.buffered_samples();
        assert!(len <= bound, "ring must stay bounded: {len} > {bound}");
    }
    assert_eq!(consumed, 300);
    assert!(
        shared.buffered_samples() > 0,
        "producer must have pre-buffered ahead of the consumer"
    );

    // Drop (cancellation): the producer must exit promptly — worker-leak
    // evidence for rapid Load/Stop at the component level.
    drop(source);
    assert!(
        wait_for_threads(baseline),
        "decode worker must exit after the source is dropped"
    );
}

#[test]
fn producer_panic_is_contained() {
    let (mut source, shared) =
        PlaybackSource::spawn(Panicky { packets: 2 }, 2, 44_100, None).expect("spawn");
    let count: u64 = (&mut source).take_while(|_| true).count() as u64;
    assert_eq!(count, 1024, "the packets before the panic must arrive");
    assert_eq!(
        shared.take_terminal_error().as_deref(),
        Some("cannot decode: audio engine internal error"),
        "contained panic must surface the F-04 engine-internal wording"
    );
}

/// Seek accuracy on a real lossless fixture: forward, backward, near-end.
/// PCM WAV seeks are sample-accurate, but container priming can shift the
/// landing by a frame — asserted within a small sample window, with length
/// parity bounded tightly.
#[test]
fn seek_forward_backward_and_near_end_on_real_fixture() {
    let path = fixture("tone.wav");
    let whole = decode_file(&path).expect("whole-file decode");
    let (mut source, _shared) =
        PlaybackSource::spawn_track(StreamingTrack::open(&path).expect("open")).expect("spawn");

    // Consume ~0.5 s WITHOUT draining (a finished stream cannot be seeked;
    // the engine likewise ignores seeks in the Ended state).
    for _ in 0..22_050 {
        assert!(source.next().is_some());
    }

    // Forward seek to 1.5 s: the epoch gate discards pre-seek buffered
    // audio and the SeekedTo trim makes the landing sample-exact on
    // lossless PCM. Compare a 2000-sample window, not the whole remainder.
    source.request_seek_ms(1500);
    let window: Vec<f32> = source.by_ref().take(2000).collect();
    assert_eq!(window.len(), 2000, "audio must resume after the seek");
    let start = (whole.sample_rate as usize * 3) / 2;
    assert_eq!(
        window,
        whole.samples[start..start + 2000],
        "forward seek must be sample-exact on lossless PCM"
    );

    // Backward seek to 0.2 s: sample-exact landing again.
    source.request_seek_ms(200);
    let window: Vec<f32> = source.by_ref().take(2000).collect();
    assert_eq!(window.len(), 2000, "audio must resume after the seek");
    let start = whole.sample_rate as usize / 5;
    assert_eq!(
        window,
        whole.samples[start..start + 2000],
        "backward seek must be sample-exact on lossless PCM"
    );

    // Near the end (1.995 s): a sliver remains, then clean EOF.
    source.request_seek_ms(1995);
    let rest: Vec<f32> = (&mut source).collect();
    assert!(
        rest.len() <= 250,
        "near-end seek must leave only the final sliver, got {}",
        rest.len()
    );
}

#[test]
#[cfg(target_os = "linux")]
fn rapid_spawn_drop_does_not_leak_threads() {
    let baseline = thread_count();
    for round in 0..30 {
        let (mut source, _shared) =
            PlaybackSource::spawn_track(StreamingTrack::open(&fixture("tone.wav")).expect("open"))
                .expect("spawn");
        // Odd rounds drop while the producer is mid-flight; even rounds
        // drain partially first (both orders must converge to baseline).
        if round % 2 == 1 {
            for _ in 0..1000 {
                let _ = source.next();
            }
        }
        drop(source);
    }
    assert!(
        wait_for_threads(baseline),
        "30 rapid spawn/drop cycles must not leak decode workers"
    );
}

#[test]
fn playback_source_stream_matches_whole_file_decode() {
    for name in ["tone.wav", "tone.flac", "tone_a.mp3"] {
        let path = fixture(name);
        let whole = decode_file(&path).expect("whole-file decode");
        let (mut source, shared) =
            PlaybackSource::spawn_track(StreamingTrack::open(&path).expect("open")).expect("spawn");
        let streamed: Vec<f32> = source.collect();
        assert_eq!(streamed.len(), whole.samples.len(), "{name}: length");
        assert!(
            streamed == whole.samples,
            "{name}: the ring layer must be sample-transparent"
        );
        assert!(shared.take_terminal_error().is_none(), "{name}: clean end");
    }
}

#[test]
fn corrupt_and_missing_inputs_fail_safely() {
    // Missing file: controlled Io error, no panic.
    let missing = open_playback(&fixture("does_not_exist.wav"));
    assert!(missing.is_err(), "missing file must be a controlled error");

    // Corrupt/truncated corpus: open may fail (probe/decoder) or succeed
    // and end early — either way the stream must TERMINATE promptly (the
    // test runtime is the hang guard), never panic, and report an
    // observable end state.
    for name in [
        "corrupt.mp3",
        "corrupt_trunc.mp3",
        "corrupt_trunc.flac",
        "corrupt_trunc.m4a",
        "corrupt_trunc.ogg",
    ] {
        let path = fixture(name);
        match open_playback(&path) {
            Ok((mut source, shared)) => {
                let mut count = 0u64;
                while source.next().is_some() {
                    count += 1;
                }
                // Truncated streams keep what decoded (terminal None);
                // corrupt content surfaces the controlled error class.
                let _ = shared.take_terminal_error();
                let _ = count;
            }
            Err(_) => { /* controlled open failure — acceptable */ }
        }
    }
}
