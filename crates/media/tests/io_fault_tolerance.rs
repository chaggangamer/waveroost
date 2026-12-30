//! F-02 regression (found 2026-11-20): a persistent (non-EOF) I/O fault
//! from the media source must terminate decode with a controlled error —
//! never an unbounded packet loop.
//!
//! The repro uses a bounded mock source (no memory exhaustion, no host
//! harm): a real fixture that probes fine but faults persistently from the
//! midpoint onward — the "failing disk / yanked drive" shape. The decode
//! runs on a side thread with a strict 10 s recv timeout so the suite can
//! never hang; on the pre-fix failure path the spawned thread is allowed
//! to leak (it dies with the test process).

use std::io::{Read, Seek, SeekFrom};
use std::time::Duration;
use symphonia::core::io::{MediaSource, MediaSourceStream};

/// A source that serves the first `fail_after_reads` reads normally, then
/// returns a persistent non-EOF I/O error forever (Other kind — not
/// UnexpectedEof), regardless of position. Read-count arming is
/// deterministic for the pinned symphonia version: the probe makes a
/// handful of reads; the decode loop makes hundreds (one per packet).
struct FaultAfter {
    inner: std::fs::File,
    fail_after_reads: u64,
    reads: u64,
}

impl Read for FaultAfter {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.reads >= self.fail_after_reads {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "simulated persistent fault",
            ));
        }
        let n = Read::read(&mut self.inner, buf)?;
        self.reads += 1;
        Ok(n)
    }
}

impl Seek for FaultAfter {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        Seek::seek(&mut self.inner, pos)
    }
}

impl MediaSource for FaultAfter {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        self.inner.metadata().ok().map(|m| m.len())
    }
}

#[test]
fn persistent_io_error_terminates_bounded() {
    // WAV (not MP3): RIFF's probe reads only the leading header, so the
    // mid-file fault is reached by the DECODE loop, not by an end-seek in
    // the probe (MP3's probe scans for Xing/VBRI at the file end).
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio/tone.wav");
    let file = std::fs::File::open(&path).expect("fixture opens");
    let src = FaultAfter {
        inner: file,
        fail_after_reads: 6, // trace-verified: probe = ~3 reads, full decode = 12
        reads: 0,
    };
    let mss = MediaSourceStream::new(Box::new(src), Default::default());

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = op_media::decode_media_source(mss, Some("wav"));
        let _ = tx.send(result);
    });
    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Err(err)) => {
            // The fix must classify this as a decode-class failure, not an
            // output failure (the recovery decision must route to
            // KeepEngine — rebuilding the device cannot fix a bad source).
            assert!(
                matches!(err, op_media::MediaError::Decode(_)),
                "expected a decode-class error, got: {err}"
            );
        }
        Ok(Ok(_)) => {
            panic!("a persistently faulting source must not decode successfully")
        }
        Err(_) => {
            panic!("decode did not terminate within 10 s — F-02 infinite loop reproduced")
        }
    }
}
