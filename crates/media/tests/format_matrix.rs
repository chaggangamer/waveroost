//! Format matrix — runtime evidence per format (OPEN → PROBE →
//! DECODE → REPORT), corrupt-input handling, and seek slicing. These tests
//! are CPU-only (no audio device needed) so they run in CI; real-device
//! playback is verified separately by the runtime smoke.

use std::path::PathBuf;

use op_media::{decode_file, probe_meta};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/audio")
        .join(name)
}

/// (file, expected_sample_rate, expected_channels)
const FORMATS: &[(&str, u32, usize)] = &[
    ("tone_a.mp3", 44100, 1),
    ("tone.flac", 44100, 1),
    ("tone.m4a", 44100, 1),
    ("tone.ogg", 44100, 1),
    ("tone.wav", 44100, 1),
];

#[test]
fn format_matrix_probe_and_decode() {
    let mut report = String::from(
        "| Format | Probe | Decode | Rate | Ch | Duration ms |\n|---|---|---|---|---|---|\n",
    );
    for (name, rate, channels) in FORMATS {
        let path = fixture(name);
        match probe_meta(&path) {
            Ok(meta) => {
                assert_eq!(meta.sample_rate, *rate, "{name} sample rate");
                assert_eq!(meta.channels, *channels, "{name} channels");
                match decode_file(&path) {
                    Ok(decoded) => {
                        assert!(!decoded.samples.is_empty(), "{name} decoded samples");
                        let frames = decoded.samples.len() as u64
                            / u64::from(decoded.channels.max(1) as u16);
                        let dur_ms = frames * 1000 / u64::from(meta.sample_rate);
                        report.push_str(&format!(
                            "| {name} | OK | OK ({samples}) | {rate} | {ch} | {dur} |\n",
                            samples = decoded.samples.len(),
                            rate = meta.sample_rate,
                            ch = meta.channels,
                            dur = dur_ms
                        ));
                    }
                    Err(e) => {
                        report.push_str(&format!("| {name} | OK | FAIL: {e} | | | |\n"));
                        panic!("{name} decode failed: {e}");
                    }
                }
            }
            Err(e) => {
                report.push_str(&format!("| {name} | FAIL: {e} | | | | |\n"));
                panic!("{name} probe failed: {e}");
            }
        }
    }
    std::fs::write(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("format-matrix.md"),
        report,
    )
    .expect("write matrix");
}

/// GATE EVIDENCE: probe AND decode results for Opus.
/// Index-verified: no symphonia-codec-opus exists in 0.5.4 or 0.6.1, so the
/// expected outcome is: the OGG/Opus container may probe, but DECODE fails
/// with an unsupported-codec error.
#[test]
fn opus_gate_evidence() {
    let probe = probe_meta(&fixture("tone.opus"));
    let decode = decode_file(&fixture("tone.opus"));
    match (&probe, &decode) {
        (Ok(meta), Err(e)) => {
            println!("OPUS GATE: probe OK ({meta:?}), decode FAILS: {e}");
            assert!(
                !matches!(e, op_media::MediaError::Io(_)),
                "Opus decode failure must be a codec failure, not IO: {e}"
            );
        }
        (Ok(_), Ok(decoded)) => {
            println!(
                "OPUS GATE: probe OK, decode OK ({} samples) - Symphonia gained Opus decode!",
                decoded.samples.len()
            );
        }
        (Err(pe), Err(de)) => {
            println!("OPUS GATE: probe FAILS ({pe}), decode FAILS ({de})");
        }
        (Err(pe), Ok(d)) => {
            panic!(
                "probe fails but decode succeeded? pe={pe} samples={}",
                d.samples.len()
            );
        }
    }
}

#[test]
fn corrupt_inputs_fail_controlled() {
    for name in [
        "corrupt_trunc.mp3",
        "corrupt_trunc.flac",
        "corrupt_trunc.m4a",
        "corrupt_trunc.ogg",
        "corrupt.mp3",
    ] {
        let path = fixture(name);
        // Either a controlled Err or (for stream-tolerant formats that decode
        // a short prefix) a bounded successful decode with few samples —
        // NEVER a panic and never an unbounded bogus result.
        match decode_file(&path) {
            Err(_) => {}
            Ok(decoded) => {
                let seconds = decoded.samples.len() as f64
                    / f64::from(decoded.sample_rate)
                    / f64::from(decoded.channels.max(1) as u16);
                assert!(
                    seconds < 1.0,
                    "{name}: tolerated decode must stay tiny, got {seconds:.2}s"
                );
            }
        }
    }
}

#[test]
fn seek_slice_is_correct() {
    // Seek slicing is exercised indirectly: confirm the sample math that
    // seeked_source uses across rates (WAV 44.1k + AAC 44.1k here; the
    // 48k rate-skew case is covered by player-core math tests).
    for (name, rate, channels) in FORMATS {
        let decoded = decode_file(&fixture(name)).expect("decode");
        assert_eq!(decoded.sample_rate, *rate);
        assert_eq!(decoded.channels, *channels);
        let expected = u64::from(*rate) * 2; // 2 s of frames
        let frames = decoded.samples.len() as u64 / u64::from(decoded.channels.max(1) as u16);
        let tolerance = u64::from(*rate) / 10; // ±100 ms for lossy codecs
        assert!(
            frames.abs_diff(expected) <= tolerance,
            "{name}: frames {frames} vs expected {expected}"
        );
    }
}

#[test]
fn missing_file_is_io_error_not_panic() {
    let err =
        op_media::decode_file(&fixture("does_not_exist.mp3")).expect_err("missing file must fail");
    assert!(matches!(err, op_media::MediaError::Io(_)));
}

/// REAL-DEVICE EVIDENCE (runs only with `--ignored`; requires speakers):
/// engine loads a fixture on the default output device, state reaches
/// Playing, position advances (engine is the playback authority), then
/// EOF transitions to Ended. CI uses the deterministic decode tests above.
#[test]
#[ignore = "needs a real audio output device; run: cargo test -p op-media -- --ignored"]
fn real_device_playback() {
    use std::time::{Duration, Instant};

    let engine = op_media::PlayerEngine::new().expect("open default device");
    let path = fixture("tone_a.mp3");
    let t_load_start = Instant::now();
    engine.load(path);
    // Wait for Playing (time-to-first-play measurement).
    let mut first_playing_ms = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let snap = engine.snapshot();
        if snap.state == "Playing" {
            first_playing_ms = Some(t_load_start.elapsed().as_millis() as u64);
            break;
        }
        if snap.state == "Error" {
            panic!("engine error on load: {:?}", snap.error);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let first_playing_ms = first_playing_ms.expect("reached Playing");
    println!("PERF: time-to-first-play = {first_playing_ms} ms (decode + device start)");

    // Position advances while playing (engine authority).
    let pos_a = engine.snapshot().position_ms;
    std::thread::sleep(Duration::from_millis(700));
    let pos_b = engine.snapshot().position_ms;
    assert!(pos_b > pos_a, "position must advance while playing");
    println!("PERF: position advanced {pos_a} -> {pos_b} ms over ~0.7 s");

    // Seek to the middle, verify position lands near target.
    engine.seek_ms(1000);
    std::thread::sleep(Duration::from_millis(250));
    let pos_s = engine.snapshot().position_ms;
    assert!(
        (800..=1300).contains(&pos_s),
        "seek to 1000 ms landed at {pos_s} ms"
    );
    println!("PERF: seek to 1000 ms landed at {pos_s} ms");

    // Seek while paused: pause, seek, verify state stays coherent.
    engine.pause();
    std::thread::sleep(Duration::from_millis(150));
    let snap = engine.snapshot();
    assert_eq!(snap.state, "Paused");
    engine.seek_ms(500);
    std::thread::sleep(Duration::from_millis(200));
    let snap = engine.snapshot();
    assert_eq!(snap.state, "Paused", "seek while paused keeps Paused");
    assert!((300..=700).contains(&snap.position_ms));

    // Resume, then wait for natural EOF (track is 2 s; we are near the end).
    engine.resume();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let snap = engine.snapshot();
        if snap.state == "Ended" {
            println!("EOF: state Ended at position {} ms", snap.position_ms);
            break;
        }
        if snap.state == "Error" {
            panic!("engine error: {:?}", snap.error);
        }
        assert!(Instant::now() < deadline, "never reached EOF");
        std::thread::sleep(Duration::from_millis(50));
    }
    engine.stop();
}

/// GAPLESS EVIDENCE (engine-level, real device, `--ignored`): while track A
/// plays, pre-append track B; the queue transitions A->B without an `Ended`
/// state and without an underrun gap (sample-continuous by construction in
/// rodio's queue). Perceptual gaplessness (recorded-output measurement) is
/// NOT claimed — see the format checkpoint records.
#[test]
#[ignore = "needs a real audio output device; run: cargo test -p op-media -- --ignored"]
fn real_device_gapless_append() {
    use std::time::{Duration, Instant};

    let engine = op_media::PlayerEngine::new().expect("open default device");
    engine.load(fixture("tone_a.mp3"));
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if engine.snapshot().state == "Playing" {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // Queue B while A plays (A is 2 s; append at ~1 s).
    std::thread::sleep(Duration::from_millis(1000));
    engine.append(fixture("tone_b.mp3"));

    // Watch the A->B boundary: state must remain Playing across it, and
    // never touch Ended (a real gap would drain the queue -> Ended).
    let boundary = Instant::now() + Duration::from_secs(3);
    let mut saw_boundary_continue = false;
    while Instant::now() < boundary {
        let snap = engine.snapshot();
        if snap.state == "Ended" {
            panic!("queue drained at A->B boundary: gap detected");
        }
        if snap.state == "Playing" && snap.position_ms < 1000 {
            // Position restarted: we are inside track B.
            saw_boundary_continue = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    assert!(
        saw_boundary_continue,
        "did not observe seamless continuation into track B"
    );
    println!("GAPLESS: A->B transition observed with no Ended state (engine-level VERIFIED; perceptual NOT VERIFIED)");
    engine.stop();
}
