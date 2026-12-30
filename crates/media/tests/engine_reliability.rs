//! Engine-reliability evidence — REAL-DEVICE tests (`--ignored`).
//! These require a real audio output device and are the only way to verify
//! hardware behavior; headless runs skip them (distinction maintained:
//! unit-test success ≠ device verification).

use std::path::PathBuf;
use std::time::Duration;

use op_media::PlayerEngine;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio")
}

fn wait_playing(engine: &PlayerEngine) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if engine.snapshot().state == "Playing" {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// A 20-second 44.1 kHz stereo sine WAV, synthesized in-test — the repo's
/// fixtures are ~2 s, too short for seek-stress targets. Pure std PCM.
fn long_wav(dir: &PathBuf) -> PathBuf {
    const RATE: u32 = 44_100;
    const SECONDS: u32 = 20;
    let samples = (RATE * SECONDS) as usize;
    let data_len = (samples * 2 * 2) as u32; // stereo, 16-bit
    let mut wav: Vec<u8> = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * 4).to_le_bytes()); // byte rate
    wav.extend_from_slice(&4u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..samples {
        let t = i as f32 / RATE as f32;
        let value = (t * 440.0 * std::f32::consts::TAU).sin() * 0.2;
        let s = (value * 32767.0) as i16;
        wav.extend_from_slice(&s.to_le_bytes());
        wav.extend_from_slice(&s.to_le_bytes());
    }
    let path = dir.join("long-tone.wav");
    std::fs::write(&path, &wav).expect("write wav");
    path
}

#[test]
#[ignore = "needs a real audio output device; run: cargo test -p op-media -- --ignored"]
fn rapid_seeks_coalesce_to_the_last_target() {
    let dir = temp_dir("rapid-seek");
    let track = long_wav(&dir);
    let engine = PlayerEngine::new().expect("device");
    engine.load(track.clone());
    assert!(wait_playing(&engine), "load must reach Playing");
    // Fire 25 rapid seeks at decreasing targets while playing (all within
    // the 20 s duration).
    let mut last = 0u64;
    for i in 0..25 {
        last = 500 * (25 - i) as u64;
        engine.seek_ms(last);
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(300));
    let snap = engine.snapshot();
    assert_eq!(
        snap.state, "Playing",
        "rapid seeks must not error the engine"
    );
    assert!(
        (snap.position_ms as i64 - last as i64).abs() <= 500,
        "final position must be at/near the last target: {} vs {last}",
        snap.position_ms
    );
    drop(engine);
    cleanup(&dir);
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("op-engine-rel-{}-{name}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn cleanup(dir: &PathBuf) {
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[ignore = "needs a real audio output device; run: cargo test -p op-media -- --ignored"]
fn seek_during_loading_is_applied_after_load() {
    let dir = temp_dir("seek-loading");
    let track = long_wav(&dir);
    let engine = PlayerEngine::new().expect("device");
    engine.load(track.clone());
    // Seek immediately — the state is Loading (decode in flight); the
    // pending-seek path must apply it once the source exists.
    engine.seek_ms(2000);
    assert!(wait_playing(&engine), "load must reach Playing");
    std::thread::sleep(Duration::from_millis(200));
    let snap = engine.snapshot();
    assert_eq!(snap.state, "Playing");
    assert!(
        snap.position_ms >= 1900,
        "pending seek must be applied after load: {}",
        snap.position_ms
    );
    drop(engine);
    cleanup(&dir);
}

#[test]
#[ignore = "needs a real audio output device; run: cargo test -p op-media -- --ignored"]
fn engine_drop_joins_the_worker_and_releases_the_device() {
    let engine = PlayerEngine::new().expect("device");
    engine.load(fixtures().join("tone_a.mp3"));
    std::thread::sleep(Duration::from_millis(300));
    let started = std::time::Instant::now();
    drop(engine);
    // Drop must join the worker promptly (resource cleanup, no hang).
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "engine drop must join the worker promptly"
    );
}

#[test]
#[ignore = "needs a real audio output device; run: cargo test -p op-media -- --ignored"]
fn repeated_engine_rebuilds_do_not_leak_devices() {
    // Device-loss recovery shape: build, use, drop, rebuild — 5 cycles must
    // all succeed on the default device.
    for cycle in 0..5 {
        let engine = PlayerEngine::new()
            .unwrap_or_else(|e| panic!("cycle {cycle}: device open failed: {e}"));
        engine.load(fixtures().join("tone_a.mp3"));
        std::thread::sleep(Duration::from_millis(150));
        drop(engine);
        std::thread::sleep(Duration::from_millis(100));
    }
}
