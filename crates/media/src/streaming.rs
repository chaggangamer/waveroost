//! Bounded-memory streaming decoder — the F-01 production fix.
//!
//! Batch 2: this module is the decode-side core of the real playback path.
//! `StreamingTrack` stays a lazy packet-by-packet pull decoder (pending
//! queue never holds more than ONE packet); the rodio-facing consumer side
//! (`PlaybackSource`) wraps it with a bounded producer/consumer ring so
//! file I/O and decode never run on the audio pipeline thread and decoder
//! panics stay contained (F-04 preserved for the streaming path).
//!
//! Error semantics are the exact parity of `decode_media_source`: clean
//! ends (EOF, truncated stream) end normally; a decoder-fatal class,
//! ResetRequired, or a persistent I/O fault (F-02 streak cap) records the
//! same controlled message in `terminal_error` and ends the stream.

use std::collections::VecDeque;
use std::io::Seek;
use std::num::{NonZeroU16, NonZeroU32};
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use symphonia::core::codecs::audio::AudioDecoder;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::units::Time;

use crate::{open_format_reader, MediaError, Result};

/// Same cap as the F-02 fix in `crate::decode_media_source`: isolated I/O
/// hiccups keep retrying (the streak resets on every successfully decoded
/// packet); only a source that stops making progress ends the stream.
const MAX_CONSECUTIVE_IO_ERRORS: u32 = 64;

/// A lazy, bounded-memory streaming decode of one audio track as
/// interleaved f32 samples.
pub struct StreamingTrack {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    sample_rate: u32,
    channels: usize,
    /// Container-declared duration (from the track's frame count) when the
    /// format carries it; None means unknown-until-decoded (the consumer
    /// counts samples instead).
    duration_ms: Option<u64>,
    /// Decoded samples of the CURRENT packet awaiting consumption — the
    /// bounded-memory core of this design.
    pending: VecDeque<f32>,
    /// Reusable scratch for one packet's interleaved samples.
    packet_scratch: Vec<f32>,
    io_error_streak: u32,
    finished: bool,
    /// Interleaved samples to DROP after a seek: symphonia's Accurate seek
    /// lands at the packet boundary at-or-before the requested time
    /// (SeekedTo::actual_ts); trimming up to required_ts is the caller's
    /// job. Without the trim, seek lands up to one packet early.
    skip_samples: u64,
    /// The controlled message for a non-EOF end (decoder-fatal, ResetRequired,
    /// persistent I/O). Clean ends leave it None. Same wording as
    /// `decode_media_source` so the recovery routing behaves identically.
    terminal_error: Option<String>,
}

impl StreamingTrack {
    /// Open and set up the stream (probe + audio decoder), mirroring
    /// `decode_file`'s opening path exactly: bounded leading-ID3v2 guard
    /// (SA-001), extension hint, probe, default audio track, validated
    /// parameters. No bulk decoding happens here — only the first packet is
    /// pre-buffered so an undecodable stream fails at `open` and a freshly
    /// opened track reports a real span.
    pub fn open(path: &Path) -> Result<StreamingTrack> {
        let mut file = std::fs::File::open(path).map_err(MediaError::Io)?;
        let id3v2_skip = op_library::leading_id3v2_skip_from(&mut file);
        file.seek(std::io::SeekFrom::Start(0))
            .map_err(MediaError::Io)?;
        let mut mss = MediaSourceStream::new(Box::new(file), Default::default());
        if let Some(offset) = id3v2_skip {
            mss.seek(std::io::SeekFrom::Start(offset))
                .map_err(MediaError::Io)?;
        }
        let hint_ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_string);
        let opened = open_format_reader(mss, hint_ext.as_deref())?;
        Self::from_opened(opened)
    }

    /// Open from an already-built media source — the remote path (Discover
    /// streaming) hands a progressive range reader here. The CALLER owns
    /// the leading-ID3v2 skip (it must seek before wrapping); probing
    /// starts from the source's current position.
    pub fn open_from_media_source(
        source: Box<dyn MediaSource>,
        hint_ext: Option<&str>,
    ) -> Result<StreamingTrack> {
        let mss = MediaSourceStream::new(source, Default::default());
        let opened = open_format_reader(mss, hint_ext)?;
        Self::from_opened(opened)
    }

    /// Shared post-probe construction + bounded pre-prime for both open
    /// paths (file and remote): the audit 2026-11-25 item 14 invariant
    /// holds identically for either source class.
    fn from_opened(opened: crate::OpenedStream) -> Result<StreamingTrack> {
        let mut track = StreamingTrack {
            format: opened.format,
            decoder: opened.decoder,
            track_id: opened.track_id,
            sample_rate: opened.sample_rate,
            channels: opened.channels,
            duration_ms: opened.media_duration_ms,
            pending: VecDeque::new(),
            packet_scratch: Vec::new(),
            io_error_streak: 0,
            finished: false,
            skip_samples: 0,
            terminal_error: None,
        };
        // Bounded pre-prime (audit 2026-11-25 item 14): skip-corrupt-packet
        // semantics apply to the MIDDLE of a stream; at OPEN, zero decoded
        // samples must surface as the controlled error the whole-file path
        // reports ("decoded zero audio samples"), never as a successful open
        // that plays nothing and ends instantly. The loop is capped at the
        // F-02 streak limit so a file that only ever yields I/O errors or
        // foreign-track packets still fails fast.
        track.pull();
        let mut primed = 1u32;
        while track.pending.is_empty() && !track.finished && primed < MAX_CONSECUTIVE_IO_ERRORS {
            track.pull();
            primed += 1;
        }
        if track.pending.is_empty() {
            return Err(match track.terminal_error {
                Some(msg) => MediaError::Decode(msg),
                None => MediaError::Decode("decoded zero audio samples".into()),
            });
        }
        Ok(track)
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u16 {
        // Validated > 0 at open; rodio wants u16 channel counts.
        self.channels as u16
    }

    /// Container-declared duration in ms, when the format provides a frame
    /// count. The consumer falls back to counting samples otherwise.
    pub fn duration_ms(&self) -> Option<u64> {
        self.duration_ms
    }

    /// The controlled message for a non-EOF end, if this stream ended by an
    /// error class instead of running out of audio. None after a clean end.
    pub fn terminal_error(&self) -> Option<&str> {
        self.terminal_error.as_deref()
    }

    /// Decode ONE packet and append its interleaved samples to `out` — the
    /// batched producer-side API: one ring lock acquisition per packet
    /// instead of per sample. Returns false when the stream has ended
    /// (check `terminal_error` for the controlled error class).
    pub fn next_packet_into(&mut self, out: &mut Vec<f32>) -> bool {
        loop {
            while let Some(s) = self.pop_pending() {
                out.push(s);
            }
            if !out.is_empty() {
                return true;
            }
            if self.finished {
                return false;
            }
            self.pull();
        }
    }

    /// Seek to a millisecond position via the format reader (Accurate mode)
    /// and reset the decoder state, per upstream guidance after any seek.
    /// In-memory state (pending samples, error streak, ended flag) resets
    /// too, so the next pull produces samples at the new position. A failed
    /// seek leaves the stream untouched at its current position.
    pub fn seek_ms(&mut self, ms: u64) -> Result<()> {
        let time = Time::try_new((ms / 1000) as i64, ((ms % 1000) * 1_000_000) as u32)
            .ok_or_else(|| MediaError::Decode("seek time out of range".into()))?;
        let seeked = self
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time,
                    track_id: None,
                },
            )
            .map_err(|e| match e {
                SymphoniaError::IoError(io) => MediaError::Io(io),
                other => MediaError::Decode(other.to_string()),
            })?;
        self.decoder.reset();
        self.pending.clear();
        self.packet_scratch.clear();
        self.finished = false;
        self.io_error_streak = 0;
        self.terminal_error = None;
        // Trim from the landing packet to the requested position: Accurate
        // seek starts at the packet boundary at-or-before the request
        // (SeekedTo::actual_ts); trimming to required_ts is the caller's
        // job. ts units are sample FRAMES (track timebase 1/sample_rate);
        // pending samples are interleaved.
        let frames_to_skip = (seeked.required_ts.get() - seeked.actual_ts.get()).max(0) as u64;
        self.skip_samples = frames_to_skip.saturating_mul(self.channels as u64);
        // Best effort: re-prime so the consumer sees a real span promptly.
        self.pull();
        Ok(())
    }

    /// Pop the next deliverable sample from pending, applying the
    /// post-seek trim (see `skip_samples`).
    fn pop_pending(&mut self) -> Option<f32> {
        loop {
            let sample = self.pending.pop_front()?;
            if self.skip_samples > 0 {
                self.skip_samples -= 1;
                continue;
            }
            return Some(sample);
        }
    }

    /// Decode ONE packet into the pending queue. Error mapping mirrors
    /// `decode_media_source`'s loop: end-of-stream and truncated streams
    /// end normally, transient I/O faults retry under the F-02 streak cap,
    /// corrupt packets are skipped (upstream guidance), everything else
    /// records the terminal error and ends the stream.
    fn pull(&mut self) {
        let packet = match self.format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => {
                self.finished = true; // end of stream
                return;
            }
            Err(SymphoniaError::IoError(ref e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                self.finished = true; // truncated stream: keep what we decoded
                return;
            }
            Err(SymphoniaError::IoError(_)) => {
                self.io_error_streak += 1;
                if self.io_error_streak > MAX_CONSECUTIVE_IO_ERRORS {
                    self.finished = true;
                    self.terminal_error = Some("persistent I/O errors while decoding".into());
                }
                return; // retry on the next pull; streak caps the hot loop
            }
            Err(SymphoniaError::ResetRequired) => {
                self.finished = true;
                self.terminal_error = Some("stream reset mid-decode".into());
                return;
            }
            Err(e) => {
                self.finished = true;
                self.terminal_error = Some(e.to_string());
                return;
            }
        };
        if packet.track_id != self.track_id {
            return; // foreign track packet: skip, next pull continues
        }
        match self.decoder.decode(&packet) {
            Ok(decoded) => {
                self.io_error_streak = 0;
                // NOTE: copy_to_vec_interleaved REPLACES the vec contents
                // (verified empirically: 0.6.1, final count = last packet —
                // same note in decode_media_source), so collect per packet.
                self.packet_scratch.clear();
                decoded.copy_to_vec_interleaved(&mut self.packet_scratch);
                self.pending.extend(self.packet_scratch.drain(..));
            }
            // Per upstream guidance: skip corrupt packets, keep decoding.
            Err(SymphoniaError::DecodeError(_)) => {}
            Err(e) => {
                self.finished = true;
                self.terminal_error = Some(e.to_string());
            }
        }
    }
}

impl Iterator for StreamingTrack {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        loop {
            if let Some(sample) = self.pop_pending() {
                return Some(sample);
            }
            if self.finished {
                return None;
            }
            self.pull();
        }
    }
}

impl rodio::Source for StreamingTrack {
    fn current_span_len(&self) -> Option<usize> {
        // Frame-aligned: pending holds interleaved samples of the current
        // packet; Some(0) while between packets (the PlaybackSource ring,
        // not this raw type, feeds rodio in production).
        Some(self.pending.len() / self.channels)
    }

    fn channels(&self) -> NonZeroU16 {
        // Invariant: validated > 0 by open_format_reader before construction.
        NonZeroU16::new(self.channels as u16).expect("channels validated > 0 at open")
    }

    fn sample_rate(&self) -> NonZeroU32 {
        NonZeroU32::new(self.sample_rate).expect("sample rate validated > 0 at open")
    }

    fn total_duration(&self) -> Option<Duration> {
        // Container-declared duration when available; None while unknown
        // (rodio's saturating seek then uses the best available bound).
        self.duration_ms.map(Duration::from_millis)
    }
}

// ---------------------------------------------------------------------------
// PlaybackSource — the bounded producer/consumer bridge between the decode
// thread and rodio's audio pipeline.
//
// Why this layer exists (architecture decision, batch 2):
// - rodio polls the appended source on its MIXER thread; a raw
//   StreamingTrack would run file I/O + codec work there, stalling every
//   sound on slow media.
// - A decoder panic on the mixer thread would kill the whole output
//   pipeline. Running the decoder on a dedicated producer thread keeps the
//   established F-04 containment semantics for the streaming path.
// - The engine's command loop must never wait on disk.
// ---------------------------------------------------------------------------

/// Ring capacity: one second of interleaved samples. Peak audio-side
/// buffering is this plus at most one decoded packet.
fn ring_capacity(channels: u16, sample_rate: u32) -> usize {
    usize::from(channels) * sample_rate as usize
}

/// State shared between the decode (producer) thread and the audio-side
/// consumer. The engine holds an `Arc<StreamShared>` per playing source to
/// surface asynchronous outcomes (terminal decode errors, failed seeks).
pub struct StreamShared {
    ring: Mutex<Ring>,
    cv: Condvar,
    /// Set by `PlaybackSource::drop` (the source is being discarded —
    /// skipped, cleared, or the player is shutting down). The producer
    /// checks it before every push and exits promptly.
    cancelled: AtomicBool,
}

struct Ring {
    samples: VecDeque<f32>,
    /// No further samples will ever arrive (clean end or error end).
    producer_done: bool,
    /// Controlled decode-class error message (same wording family as the
    /// whole-file path) when the end was NOT a clean EOF.
    terminal_error: Option<String>,
    /// Millisecond seek request set by the consumer, taken by the producer.
    seek_request: Option<u64>,
    /// Bumped by the producer after every seek attempt completes (success
    /// or failure). The consumer gates sample delivery on it so no pre-seek
    /// buffered audio leaks into the post-seek stream.
    seek_epoch: u64,
    /// Exact parity wording with the engine's synchronous seek failure:
    /// "seek to {ms} ms failed" (decode-class → KeepEngine routing).
    seek_failed: Option<String>,
}

impl StreamShared {
    pub(super) fn cancel_before_start(&self, start: &TrackStartMarker) -> bool {
        if start.try_transition(STREAM_CANCELLED) {
            self.cancelled.store(true, Ordering::Release);
            self.notify();
            true
        } else {
            false
        }
    }

    /// Take the terminal decode error, if the stream ended by one.
    pub fn take_terminal_error(&self) -> Option<String> {
        match self.ring.lock() {
            Ok(mut ring) => ring.terminal_error.take(),
            Err(_) => None,
        }
    }

    /// Take an asynchronous seek-failure message, if one was recorded.
    pub fn take_seek_failed(&self) -> Option<String> {
        match self.ring.lock() {
            Ok(mut ring) => ring.seek_failed.take(),
            Err(_) => None,
        }
    }

    /// Buffered samples right now — bounded-buffer observability for
    /// tests and diagnostics (peak must stay ~1 s + one packet).
    pub fn buffered_samples(&self) -> usize {
        self.ring.lock().map(|r| r.samples.len()).unwrap_or(0)
    }

    fn notify(&self) {
        self.cv.notify_all();
    }
}

const STREAM_PENDING: u8 = 0;
const STREAM_STARTED: u8 = 1;
const STREAM_CANCELLED: u8 = 2;

#[derive(Clone)]
pub(super) struct TrackStartMarker(Arc<AtomicU8>);

impl TrackStartMarker {
    fn try_transition(&self, state: u8) -> bool {
        self.0
            .compare_exchange(STREAM_PENDING, state, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub(super) fn started(&self) -> bool {
        self.0.load(Ordering::Acquire) == STREAM_STARTED
    }

    fn cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire) == STREAM_CANCELLED
    }
}

/// The producer-side seam the playback source decodes from. Abstracted so
/// tests can drive the bounded ring with synthetic sources (bounded-memory
/// evidence, cancellation, panic containment) without audio fixtures. Not
/// part of the product API surface — production uses `spawn_track`.
pub trait SampleProducer: Send {
    /// Decode one packet's interleaved samples into `out`; false = ended.
    fn next_packet_into(&mut self, out: &mut Vec<f32>) -> bool;
    /// Seek to ms; Err leaves the position untouched.
    fn seek_ms(&mut self, ms: u64) -> Result<()>;
    /// The controlled message when the stream ended by an error class
    /// instead of running out of audio (None after a clean end, None while
    /// still producing). Propagated into the ring when the producer exits —
    /// Removing it made every
    /// decoder-fatal / persistent-I/O end surface as a clean `Ended`.
    fn terminal_error(&self) -> Option<String> {
        None
    }
}

impl SampleProducer for StreamingTrack {
    fn next_packet_into(&mut self, out: &mut Vec<f32>) -> bool {
        StreamingTrack::next_packet_into(self, out)
    }

    fn seek_ms(&mut self, ms: u64) -> Result<()> {
        StreamingTrack::seek_ms(self, ms)
    }

    fn terminal_error(&self) -> Option<String> {
        self.terminal_error.clone()
    }
}

/// The rodio-facing consumer half: pops samples from the bounded ring and
/// never touches the file or codec. Dropping it cancels the producer thread.
pub struct PlaybackSource {
    shared: Arc<StreamShared>,
    channels: NonZeroU16,
    sample_rate: NonZeroU32,
    duration_ms: Option<u64>,
    start_marker: Option<TrackStartMarker>,
}

impl PlaybackSource {
    /// Spawn a decode thread for `producer` and return the appendable
    /// source plus the engine-facing state handle. The producer runs on
    /// its own thread ("op-decode") with panic containment: a panicking
    /// producer ends the stream as a controlled decode-class error instead
    /// of poisoning rodio's pipeline (F-04 parity for the streaming path).
    pub fn spawn<T>(
        producer: T,
        channels: u16,
        sample_rate: u32,
        duration_ms: Option<u64>,
    ) -> Result<(PlaybackSource, Arc<StreamShared>)>
    where
        T: SampleProducer + 'static,
    {
        let channels = NonZeroU16::new(channels)
            .ok_or_else(|| MediaError::Decode("invalid channel count".into()))?;
        let sample_rate = NonZeroU32::new(sample_rate)
            .ok_or_else(|| MediaError::Decode("invalid sample rate".into()))?;
        let shared = Arc::new(StreamShared {
            ring: Mutex::new(Ring {
                samples: VecDeque::with_capacity(ring_capacity(channels.get(), sample_rate.get())),
                producer_done: false,
                terminal_error: None,
                seek_request: None,
                seek_epoch: 0,
                seek_failed: None,
            }),
            cv: Condvar::new(),
            cancelled: AtomicBool::new(false),
        });
        let worker_shared = Arc::clone(&shared);
        // Producer thread lifetime: exits on cancellation (Drop) or stream
        // end; never outlives the source it feeds.
        std::thread::Builder::new()
            .name("op-decode".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    run_stream_producer(producer, &worker_shared)
                }));
                if let Ok(mut guard) = worker_shared.ring.lock() {
                    guard.producer_done = true;
                    match result {
                        // Error-class end: record the producer's controlled
                        // message so the engine's queue-drain reports the
                        // exact whole-file wording instead of a clean Ended
                        // (the failure path below records it).
                        Ok(Some(msg)) => guard.terminal_error = Some(msg),
                        Ok(None) => {} // cancelled, clean end, or poisoned lock
                        Err(_) => {
                            // F-04 parity: contained producer panic → the
                            // exact engine-internal wording the recovery
                            // routes to KeepEngine.
                            guard.terminal_error =
                                Some("cannot decode: audio engine internal error".into());
                        }
                    }
                }
                worker_shared.notify();
            })
            .map(|_handle| {
                let source_shared = Arc::clone(&shared);
                (
                    PlaybackSource {
                        shared: source_shared,
                        channels,
                        sample_rate,
                        duration_ms,
                        start_marker: None,
                    },
                    shared,
                )
            })
            .map_err(|e| MediaError::Decode(format!("decode worker spawn failed: {e}")))
    }

    /// Spawn for a real `StreamingTrack` (production path): channel count,
    /// rate, and container duration come from the opened track.
    pub fn spawn_track(track: StreamingTrack) -> Result<(PlaybackSource, Arc<StreamShared>)> {
        let channels = track.channels();
        let sample_rate = track.sample_rate();
        let duration_ms = track.duration_ms();
        Self::spawn(track, channels, sample_rate, duration_ms)
    }

    /// Container-declared duration in ms, when the format provides one.
    pub fn duration_ms(&self) -> Option<u64> {
        self.duration_ms
    }
}

impl Drop for PlaybackSource {
    fn drop(&mut self) {
        // Runs on whatever thread discards the source (mixer thread on
        // skip/clear/stop, engine thread if never appended). Wakes the
        // producer so it exits instead of parking on a full ring.
        self.shared.cancelled.store(true, Ordering::Relaxed);
        self.shared.notify();
    }
}

/// Producer loop: pull one packet at a time from the streaming track and
/// push it into the bounded ring under backpressure. File I/O (seek) happens
/// strictly OUTSIDE the ring lock. Never blocks indefinitely: every wait is
/// a bounded timeout that re-checks cancellation and seek requests.
/// Returns the producer's terminal error on an error-class end (`None` for
/// cancellation, a clean end, or a panic — the spawn wrapper owns those).
fn run_stream_producer<T: SampleProducer>(mut track: T, shared: &StreamShared) -> Option<String> {
    // Backpressure bound: the ring was sized to ~1 s of interleaved audio
    // at spawn; its actual allocation capacity is the authoritative bound
    // (peak buffering stays capacity + one packet).
    let capacity = match shared.ring.lock() {
        Ok(ring) => ring.samples.capacity().max(1),
        Err(_) => return None,
    };
    let mut batch: Vec<f32> = Vec::new();
    loop {
        if shared.cancelled.load(Ordering::Relaxed) {
            return None;
        }
        // 1. Seek request? Clear stale buffered samples, then perform the
        //    format-level seek with the ring lock RELEASED (disk I/O).
        let seek_request = match shared.ring.lock() {
            Ok(mut ring) => {
                let req = ring.seek_request.take();
                if req.is_some() {
                    ring.samples.clear();
                    ring.seek_failed = None;
                }
                req
            }
            Err(_) => return None,
        };
        if let Some(ms) = seek_request {
            if track.seek_ms(ms).is_err() {
                if let Ok(mut ring) = shared.ring.lock() {
                    // Exact wording parity with the synchronous path.
                    ring.seek_failed = Some(format!("seek to {ms} ms failed"));
                }
            }
            // Bump the epoch on success AND failure: the consumer resumes
            // sample delivery either way (a failed seek reports through
            // seek_failed; the stream continues at its real position).
            if let Ok(mut ring) = shared.ring.lock() {
                ring.seek_epoch = ring.seek_epoch.wrapping_add(1);
            }
            shared.notify();
            continue;
        }
        // 2. Decode one packet (bounded work, no locks held).
        batch.clear();
        if !track.next_packet_into(&mut batch) {
            // Stream ended: clean EOF (terminal_error None) or controlled
            // error end — the terminal error is RETURNED so the spawn
            // wrapper can record it (
            // it was previously dropped and the engine saw a clean end).
            return track.terminal_error();
        }
        // 3. Push under backpressure: wait while full, re-checking cancel
        //    and seek requests on every wake (bounded 100 ms timeouts).
        let mut ring = match shared.ring.lock() {
            Ok(ring) => ring,
            Err(_) => return None,
        };
        while ring.samples.len() >= capacity
            && !shared.cancelled.load(Ordering::Relaxed)
            && ring.seek_request.is_none()
        {
            let (guard, _) = match shared.cv.wait_timeout(ring, Duration::from_millis(100)) {
                Ok(pair) => pair,
                Err(_) => return None,
            };
            ring = guard;
        }
        if shared.cancelled.load(Ordering::Relaxed) || ring.seek_request.is_some() {
            continue; // discard this batch; the loop re-runs from the top
        }
        ring.samples.extend(batch.drain(..));
        drop(ring);
        shared.notify();
    }
}

impl Iterator for PlaybackSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let mut ring = match self.shared.ring.lock() {
            Ok(ring) => ring,
            Err(_) => return None,
        };
        // While a seek request is visible, NO samples flow: the consumer
        // discards buffered (pre-seek) audio and waits for the producer to
        // complete the seek (epoch bump) before delivering fresh samples.
        // Without this gate, one packet of stale audio leaks into the
        // post-seek stream between the request and the producer's clear.
        let mut seek_wait_epoch: Option<u64> = None;
        loop {
            if self
                .start_marker
                .as_ref()
                .is_some_and(TrackStartMarker::cancelled)
            {
                return None;
            }
            if ring.seek_request.is_some() {
                ring.samples.clear();
                if seek_wait_epoch.is_none() {
                    seek_wait_epoch = Some(ring.seek_epoch);
                }
                let snapshot = seek_wait_epoch.expect("set above");
                drop(ring);
                // Wake the producer so it picks the request up promptly.
                self.shared.notify();
                ring = match self.shared.ring.lock() {
                    Ok(ring) => ring,
                    Err(_) => return None,
                };
                while ring.seek_epoch == snapshot {
                    if ring.producer_done {
                        // The decode worker died before the seek completed;
                        // the stream ends instead of waiting forever.
                        return None;
                    }
                    let (guard, _) = match self
                        .shared
                        .cv
                        .wait_timeout(ring, Duration::from_millis(250))
                    {
                        Ok(pair) => pair,
                        Err(_) => return None,
                    };
                    ring = guard;
                }
                continue; // epoch bumped (or request superseded): re-evaluate
            }
            if let Some(sample) = ring.samples.pop_front() {
                if self
                    .start_marker
                    .take()
                    .is_some_and(|marker| !marker.try_transition(STREAM_STARTED))
                {
                    return None;
                }
                drop(ring);
                // Wake the producer — it may be parked on a full ring.
                self.shared.notify();
                return Some(sample);
            }
            if ring.producer_done {
                // Drained AND ended: clean EOF (terminal_error was already
                // or is still available via take_terminal_error for the
                // engine's empty-tick distinction).
                return None;
            }
            // Starved: bounded wait, then re-check (the producer pushes and
            // notifies; the timeout self-heals any missed notify).
            let (guard, _) = match self
                .shared
                .cv
                .wait_timeout(ring, Duration::from_millis(250))
            {
                Ok(pair) => pair,
                Err(_) => return None,
            };
            ring = guard;
        }
    }
}

impl rodio::Source for PlaybackSource {
    fn current_span_len(&self) -> Option<usize> {
        // None = a single infinite span. rodio then ends this sound ONLY
        // via a None yield, and never checks rate/channel changes mid-span
        // (they are constant for the lifetime of one track). A stale
        // Some(0) here could make rodio end the sound during a transient
        // starvation — None eliminates that whole failure class.
        None
    }

    fn channels(&self) -> NonZeroU16 {
        self.channels
    }

    fn sample_rate(&self) -> NonZeroU32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        // Container-declared duration: lets rodio saturate seeks beyond the
        // end instead of erroring on unknown-length sources.
        self.duration_ms.map(Duration::from_millis)
    }

    /// Signalled only: the request is forwarded to the decode thread, which
    /// performs the actual format seek off the audio pipeline. No file I/O
    /// happens here (this runs on rodio's mixer thread). Failure surfaces
    /// asynchronously via `StreamShared::take_seek_failed` within one engine
    /// tick — an accepted-but-failed seek is never reported as success.
    fn try_seek(&mut self, pos: Duration) -> std::result::Result<(), rodio::source::SeekError> {
        let ms = u64::try_from(pos.as_millis()).unwrap_or(u64::MAX);
        self.request_seek_ms(ms);
        Ok(())
    }
}

impl PlaybackSource {
    pub(super) fn track_start(&mut self) -> TrackStartMarker {
        let marker = TrackStartMarker(Arc::new(AtomicU8::new(STREAM_PENDING)));
        self.start_marker = Some(marker.clone());
        marker
    }

    /// Inherent seek-request entry (the rodio `Source::try_seek` impl
    /// delegates here): signal the decode thread to restart at `ms` and
    /// clear the ring. Fast by contract — no file I/O, safe on any thread.
    pub fn request_seek_ms(&mut self, ms: u64) {
        if let Ok(mut ring) = self.shared.ring.lock() {
            ring.seek_request = Some(ms);
        }
        self.shared.notify();
    }
}

/// Production entry: open a file as a bounded streaming playback source
/// plus its engine-facing state handle. Probe/decode errors are the same
/// controlled classes as `decode_file`.
pub fn open_playback(path: &Path) -> Result<(PlaybackSource, Arc<StreamShared>)> {
    let track = StreamingTrack::open(path)?;
    PlaybackSource::spawn_track(track)
}

/// Production entry (Discover streaming): open a remote HTTPS audio URL as
/// a progressive playback source — audio starts as soon as the first
/// packets decode, NOT after a full download; seeks map to ranged requests.
/// Origins are the archive allowlist (`range_source`); a host without
/// Range support fails with `range_source::RANGE_UNSUPPORTED_MSG` so the
/// caller can fall back to download-first. Dropping the returned source is
/// the teardown; the bounded fetch timeout caps any in-flight request.
pub fn open_remote(
    url: &str,
    hint_ext: Option<&str>,
) -> Result<(PlaybackSource, Arc<StreamShared>)> {
    open_remote_inner(url, hint_ext, false)
}

/// Test seam: the loopback fixture server is not on the archive allowlist,
/// so engine-level tests open it with `test_origins` (the production entry
/// above always passes false).
pub(crate) fn open_remote_inner(
    url: &str,
    hint_ext: Option<&str>,
    test_origins: bool,
) -> Result<(PlaybackSource, Arc<StreamShared>)> {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut reader = crate::range_source::HttpRangeReader::open_inner(url, cancel, test_origins)?;
    // SA-001 parity: remote mp3s can carry a leading ID3v2 tag too; run the
    // same bounded guard, then land on the first audio byte. Both seeks
    // stay inside the probe's buffered window (no extra fetches).
    let id3v2_skip = op_library::leading_id3v2_skip_from(&mut reader);
    reader
        .seek(std::io::SeekFrom::Start(0))
        .map_err(MediaError::Io)?;
    if let Some(offset) = id3v2_skip {
        reader
            .seek(std::io::SeekFrom::Start(offset))
            .map_err(MediaError::Io)?;
    }
    let track = StreamingTrack::open_from_media_source(Box::new(reader), hint_ext)?;
    PlaybackSource::spawn_track(track)
}

#[cfg(test)]
mod remote_open_tests {
    //! Engine-level remote path: start/seek/stop through the REAL decoder
    //! with the tone.wav fixture served by the in-process loopback HTTP
    //! server (`range_source::test_server`) — no live network. Proves the
    //! F-01 streaming engine accepts a progressive HTTP source and that
    //! seek through the ring produces post-seek samples (wave parity with
    //! the local file decode after the seek offset).

    use super::*;
    use crate::range_source::test_server::{Options, Server};
    use std::path::PathBuf;

    fn fixture_path() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio/tone.wav")
    }

    /// Full remote decode equals the local file decode sample-for-sample —
    /// the range reader is transparent to the decoder.
    #[test]
    fn remote_stream_decodes_identically_to_the_local_file() {
        let data = std::fs::read(fixture_path()).expect("fixture bytes");
        let server = Server::start_server(data.clone(), Options::default());
        let (mut source, shared) = open_remote_inner(
            &format!("{}/tone.wav", server.base_url()),
            Some("wav"),
            true,
        )
        .expect("remote open");
        let got: Vec<f32> = std::iter::from_fn(|| source.next()).collect();
        assert_eq!(
            shared.take_terminal_error(),
            None,
            "clean end over the network path"
        );
        let local = crate::decode_file(&fixture_path()).expect("local decode");
        assert_eq!(got.len(), local.samples.len(), "full stream arrives");
        assert!(
            got == local.samples,
            "remote decode must match byte-for-byte decode"
        );
        let _ = server; // server outlives the reader's worker threads
    }

    /// Start (samples flow immediately), seek deep into the track, and the
    /// post-seek samples match the local file decode from that offset.
    #[test]
    fn remote_stream_seek_produces_correct_post_seek_samples() {
        let data = std::fs::read(fixture_path()).expect("fixture bytes");
        let server = Server::start_server(data.clone(), Options::default());
        let url = format!("{}/tone.wav", server.base_url());
        let (mut source, shared) = open_remote_inner(&url, Some("wav"), true).expect("remote open");
        // Start: at least one sample flows without a full download (the
        // reader only ever buffers 256 KB windows — a full-file prefetch
        // would be >100x that for a 344 KB fixture; we assert flow, the
        // window bound is pinned by the range_source tests).
        assert!(source.next().is_some(), "audio must start streaming");

        // Seek to ~1 s (44100 frames of a 2 s mono 44.1 kHz track).
        let seek_ms = 1_000u64;
        source.request_seek_ms(seek_ms);

        // Consume; collect post-seek samples.
        let mut post: Vec<f32> = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match source.next() {
                Some(sample) => {
                    post.push(sample);
                    if post.len() == 4_000 {
                        break;
                    }
                }
                None => break,
            }
            assert!(
                std::time::Instant::now() < deadline,
                "post-seek stream must keep producing"
            );
        }
        assert_eq!(post.len(), 4_000, "post-seek samples must arrive");
        assert_eq!(shared.take_terminal_error(), None);
        assert_eq!(shared.take_seek_failed(), None, "seek must succeed");

        // Wave parity: decode the local file, skip to the same offset.
        let local = crate::decode_file(&fixture_path()).expect("local decode");
        let channels = local.channels;
        let start_frame = (seek_ms as usize * local.sample_rate as usize) / 1000;
        let expected: Vec<f32> = local
            .samples
            .iter()
            .skip(start_frame * channels)
            .take(post.len())
            .copied()
            .collect();
        assert_eq!(
            post, expected,
            "post-seek remote samples must match the local decode at the same offset"
        );
    }

    /// A no-Range host fails open_remote with the stable fallback wording.
    #[test]
    fn remote_open_reports_missing_range_support() {
        let data = std::fs::read(fixture_path()).expect("fixture bytes");
        let server = Server::start_server(
            data,
            Options {
                ignore_range: true,
                ..Options::default()
            },
        );
        let outcome = open_remote_inner(
            &format!("{}/tone.wav", server.base_url()),
            Some("wav"),
            true,
        );
        let err = match outcome {
            Err(err) => err,
            Ok(_) => panic!("no-range host must refuse the remote open"),
        };
        match err {
            MediaError::Decode(msg) => {
                assert_eq!(msg, crate::range_source::RANGE_UNSUPPORTED_MSG)
            }
            other => panic!("expected the fallback signal, got: {other}"),
        }
    }

    /// LIVE-network check (ignored by default: `cargo test -p op-media --
    /// --ignored live_remote_engine_decodes`). The full Discover path
    /// against the production host: open_remote → real symphonia decoder
    /// → PlaybackSource ring, with samples flowing while only ~256 KB
    /// windows are fetched. Not part of CI.
    #[test]
    #[ignore = "live network"]
    fn live_remote_engine_decodes() {
        let (mut source, shared) = open_remote(
            "https://archive.org/download/testmp3testfile/mpthreetest.mp3",
            Some("mp3"),
        )
        .expect("live remote open");
        let first = source.next().expect("audio must start streaming");
        assert!(first.is_finite(), "decoded samples must be finite");
        let mut count = 1usize;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while count < 100_000 {
            match source.next() {
                Some(sample) => {
                    assert!(sample.is_finite(), "samples must stay finite");
                    count += 1;
                }
                None => break,
            }
            assert!(
                std::time::Instant::now() < deadline,
                "streaming decode stalled after {count} samples"
            );
        }
        assert!(
            count >= 100_000,
            "expected >2 s of audio, got {count} samples"
        );
        assert_eq!(
            shared.take_terminal_error(),
            None,
            "clean streaming end so far"
        );
        drop(source);
    }
}

#[cfg(test)]
mod gapless_tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn reserved_audio_can_be_cancelled_until_the_first_sample() {
        let fixture =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio/tone.wav");
        let (mut source, shared) = open_playback(&fixture).unwrap();
        let marker = source.track_start();
        assert!(shared.cancel_before_start(&marker));
        assert!(source.next().is_none());
        assert!(!marker.started());

        let (mut source, shared) = open_playback(&fixture).unwrap();
        let marker = source.track_start();
        assert!(source.next().is_some());
        assert!(marker.started());
        assert!(!shared.cancel_before_start(&marker));
        assert!(source.next().is_some());
    }
}

#[cfg(test)]
mod streaming_fault_tests {
    //! F-02 parity on the streaming pull path: a faulting MediaSource
    //! proves the streak cap terminates the pull loop with the same
    //! controlled wording as the whole-file decode, and that isolated
    //! hiccups still decode the stream completely. Source injection needs
    //! crate-private construction, so these live here rather than in the
    //! integration tests.

    use super::*;
    use std::io::{Read, Seek, SeekFrom};

    /// In-memory tone.wav whose reads fail inside a byte band (dying disk
    /// mid-file) or on every Nth read (hiccups). A band (not a threshold)
    /// keeps the probe's trailing-metadata read at end-of-file alive while
    /// the sequential decode still runs into persistent faults.
    struct ByteFaultSource {
        data: Vec<u8>,
        pos: u64,
        fail_within: Option<(u64, u64)>,
        every_nth_read: Option<u32>,
        reads: u32,
    }

    impl Read for ByteFaultSource {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if let Some(every) = self.every_nth_read {
                self.reads = self.reads.wrapping_add(1);
                if self.reads % every == 0 {
                    return Err(std::io::Error::other("intermittent fault"));
                }
            }
            if let Some((lo, hi)) = self.fail_within {
                if self.pos >= lo && self.pos < hi {
                    return Err(std::io::Error::other("persistent fault"));
                }
            }
            let n = ((self.data.len() as u64) - self.pos).min(buf.len() as u64) as usize;
            buf[..n].copy_from_slice(&self.data[self.pos as usize..self.pos as usize + n]);
            self.pos += n as u64;
            Ok(n)
        }
    }

    impl Seek for ByteFaultSource {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            self.pos = match pos {
                SeekFrom::Start(p) => p,
                SeekFrom::End(d) => (self.data.len() as i64 + d) as u64,
                SeekFrom::Current(d) => (self.pos as i64 + d) as u64,
            };
            Ok(self.pos)
        }
    }

    impl symphonia::core::io::MediaSource for ByteFaultSource {
        fn is_seekable(&self) -> bool {
            true
        }
        fn byte_len(&self) -> Option<u64> {
            Some(self.data.len() as u64)
        }
    }

    fn wav_track(
        fail_within: Option<(u64, u64)>,
        every_nth_read: Option<u32>,
    ) -> Result<StreamingTrack> {
        let data = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio/tone.wav"),
        )
        .expect("fixture bytes");
        let mss = MediaSourceStream::new(
            Box::new(ByteFaultSource {
                data,
                pos: 0,
                fail_within,
                every_nth_read,
                reads: 0,
            }),
            Default::default(),
        );
        let opened = crate::open_format_reader(mss, Some("wav"))?;
        Ok(StreamingTrack {
            format: opened.format,
            decoder: opened.decoder,
            track_id: opened.track_id,
            sample_rate: opened.sample_rate,
            channels: opened.channels,
            duration_ms: opened.media_duration_ms,
            pending: VecDeque::new(),
            packet_scratch: Vec::new(),
            io_error_streak: 0,
            finished: false,
            skip_samples: 0,
            terminal_error: None,
        })
    }

    /// The streak cap terminates a mid-file dying disk with the exact
    /// whole-file wording, keeping the samples decoded before the fault.
    #[test]
    fn persistent_io_fault_ends_stream_with_controlled_error() {
        // Fault band 40-80 KB: the probe's trailing read at end-of-file
        // passes, the sequential decode runs into persistent faults at
        // 40 KB (~0.9 s of a 2 s track).
        let mut track = wav_track(Some((40_000, 80_000)), None).expect("open");
        let mut count = 0u64;
        while track.next().is_some() {
            count += 1;
        }
        assert!(count > 0, "samples before the fault must arrive");
        assert!(
            count < 88_200,
            "the stream must end at the fault, not spin or complete ({count})"
        );
        assert_eq!(
            track.terminal_error(),
            Some("persistent I/O errors while decoding")
        );
    }

    /// Isolated hiccups reset the streak: the full stream still decodes
    /// sample-identically to the whole-file path.
    #[test]
    fn intermittent_io_faults_still_decode_completely() {
        let fixture =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio/tone.wav");
        let whole = crate::decode_file(&fixture).expect("whole-file decode");
        let mut track = wav_track(None, Some(50)).expect("open");
        let samples: Vec<f32> = std::iter::from_fn(|| track.next()).collect();
        assert_eq!(samples.len(), whole.samples.len(), "full stream arrives");
        assert!(
            samples == whole.samples,
            "isolated hiccups must not corrupt the stream"
        );
        assert_eq!(track.terminal_error(), None, "clean end despite hiccups");
    }

    /// The PRODUCTION producer path
    /// (`PlaybackSource::spawn` → `run_stream_producer`) must carry a
    /// persistent-I/O fault into `StreamShared::take_terminal_error` so the
    /// engine reports the controlled error, not a clean `Ended`. This
    /// exercises the real spawned thread; the pre-existing tests assert
    /// `StreamingTrack::terminal_error` directly and never cover the ring.
    #[test]
    fn spawned_producer_propagates_persistent_io_terminal_error() {
        let track = wav_track(Some((40_000, 80_000)), None).expect("open");
        let (mut source, shared) = PlaybackSource::spawn_track(track).expect("spawn");
        // Drain the consumer so the producer is never parked on a full ring
        // (the fault at 40 KB is reached well inside the fixture) — the
        // producer records its terminal error when its loop returns.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline && source.next().is_some() {}
        // The ring may still hold pre-fault samples; the terminal error is
        // what the engine's queue-drain reads.
        assert_eq!(
            shared.take_terminal_error().as_deref(),
            Some("persistent I/O errors while decoding"),
            "producer-path fault must reach the engine-facing handle"
        );
        drop(source);
    }

    /// A faulting producer thread must also end (not wedge) after the
    /// terminal error is recorded — drain confirms the stream completes
    /// with fewer samples than a full decode would deliver.
    #[test]
    fn spawned_producer_stream_ends_at_the_fault() {
        let fixture =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio/tone.wav");
        let whole = crate::decode_file(&fixture).expect("whole-file decode");
        let track = wav_track(Some((40_000, 80_000)), None).expect("open");
        let (mut source, shared) = PlaybackSource::spawn_track(track).expect("spawn");
        let mut count = 0usize;
        while source.next().is_some() {
            count += 1;
        }
        assert!(
            count > 0 && count < whole.samples.len(),
            "stream must deliver pre-fault samples only: {count} vs {}",
            whole.samples.len()
        );
        assert_eq!(
            shared.take_terminal_error().as_deref(),
            Some("persistent I/O errors while decoding"),
        );
    }

    /// Audit 2026-11-25 item 14: a stream that probes fine but decodes ZERO
    /// audio must fail `open` with the controlled whole-file wording
    /// ("decoded zero audio samples"), not succeed and end instantly
    /// without any error.
    #[test]
    fn open_on_zero_sample_stream_is_a_controlled_error() {
        // Minimal 44-byte PCM WAV header with a data chunk of length 0:
        // probes successfully (valid container, audio track present) but
        // the very first next_packet is EOF with no samples decoded.
        let mut wav: Vec<u8> = Vec::with_capacity(44);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&36u32.to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
        wav.extend_from_slice(&44_100u32.to_le_bytes());
        wav.extend_from_slice(&(44_100u32 * 4).to_le_bytes()); // byte rate
        wav.extend_from_slice(&4u16.to_le_bytes()); // block align
        wav.extend_from_slice(&16u16.to_le_bytes()); // bits
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&0u32.to_le_bytes()); // EMPTY data chunk
        let dir = std::env::temp_dir().join(format!("op-stream-zero-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("empty.wav");
        std::fs::write(&path, &wav).expect("write header-only wav");
        let outcome = StreamingTrack::open(&path);
        let _ = std::fs::remove_dir_all(&dir);
        match outcome {
            Err(MediaError::Decode(msg)) => {
                assert_eq!(
                    msg, "decoded zero audio samples",
                    "controlled zero-sample wording (whole-file parity)"
                );
            }
            Err(other) => panic!("expected the zero-sample Decode error, got: {other}"),
            Ok(_) => panic!("a zero-sample stream must NOT open successfully"),
        }
    }

    /// A decoder-fatal end at open surfaces the TRACK's controlled message
    /// (parity with the whole-file path's error wording).
    #[test]
    fn open_prefers_the_track_terminal_error_over_the_generic_wording() {
        // A fault band at the very START cannot be used here: the probe
        // itself would fail before a track exists. Instead assert the
        // precedence rule directly on a constructed track whose stream ends
        // by the persistent-I/O class — `open`'s pre-prime returns
        // `terminal_error` whenever it is set, and the generic wording only
        // covers a clean zero-sample end (pinned by the test above).
        let mut track = wav_track(Some((40_000, 80_000)), None).expect("constructed track");
        // Drain packets until the stream ends. `next_packet_into` returns
        // TRUE while `out` has data — clear it each iteration so the call
        // actually advances to the next packet (a leftover buffer would
        // short-circuit and the stream would never reach the fault band).
        let mut out = Vec::new();
        let mut guard = 0;
        loop {
            out.clear();
            if !track.next_packet_into(&mut out) || guard >= 10_000 {
                break;
            }
            guard += 1;
        }
        assert_eq!(
            track.terminal_error(),
            Some("persistent I/O errors while decoding"),
            "error-class end carries the controlled message"
        );
    }
}
