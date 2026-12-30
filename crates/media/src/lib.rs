//! Audio engine — the spike implementation of the Player seam
//! (ARCHITECTURE.md §2): Symphonia decodes, rodio/cpal outputs, this crate
//! owns playback truth. The UI receives snapshots only.
//!
//! SPIKE SCOPE (documented, honest): tracks decode fully into memory
//! (`Vec<f32>`) — correct for the fixture corpus and deterministic; the
//! production player replaces this with a streaming decoder before any real
//! library lands. Seek uses rodio's native `try_seek` on the
//! buffered source.

use std::collections::VecDeque;
use std::fmt;
use std::io::Seek;
#[cfg(test)]
use std::num::{NonZeroU16, NonZeroU32};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use op_player_core::{transition, PlayerCommand, PlayerState};
use rodio::cpal::traits::{DeviceTrait, HostTrait};
use serde::Serialize;
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

mod opening;
mod range_source;
pub mod streaming;

pub use range_source::{HttpRangeReader, RANGE_UNSUPPORTED_MSG};
pub use streaming::{
    open_playback, open_remote, PlaybackSource, SampleProducer, StreamShared, StreamingTrack,
};

pub type Result<T> = std::result::Result<T, MediaError>;

#[derive(Debug)]
pub enum MediaError {
    Io(std::io::Error),
    /// Controlled probe/decode failure for an untrusted file (ER-1 class).
    Decode(String),
    NoAudioTrack,
    Output(String),
}

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MediaError::Io(e) => write!(f, "file error: {e}"),
            MediaError::Decode(msg) => write!(f, "cannot decode: {msg}"),
            MediaError::NoAudioTrack => write!(f, "no audio track found"),
            MediaError::Output(msg) => write!(f, "audio output error: {msg}"),
        }
    }
}

impl std::error::Error for MediaError {}

/// What a failing playback situation calls for (device-loss
/// recovery). Pure decision — unit-testable without hardware; the shell's
/// recovery command consults it before rebuilding the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceRecovery {
    /// The output device/stream failed — rebuilding the engine (fresh
    /// `DeviceSink`) is the recovery path.
    RebuildOutput,
    /// Nothing suggests an output failure (decode errors, no error at
    /// all) — rebuilding would not help; keep the engine.
    KeepEngine,
}

/// Classify a snapshot error: reliable output-failure wording only (the
/// `MediaError::Output` Display prefix, "audio output error: …", plus
/// device/cpal/rodio wording) means the output side failed; anything else
/// (decode/corrupt file, missing input) is not fixable by rebuilding the
/// device. The bare marker "stream" is deliberately NOT matched — symphonia
/// decode errors legitimately contain it ("stream reset mid-decode").
pub fn device_recovery_decision(snapshot_error: Option<&str>) -> DeviceRecovery {
    const OUTPUT_MARKERS: [&str; 3] = ["device", "cpal", "rodio"];
    let Some(err) = snapshot_error else {
        return DeviceRecovery::KeepEngine;
    };
    let lowered = err.to_lowercase();
    if lowered.starts_with("audio output")
        || OUTPUT_MARKERS.iter().any(|marker| lowered.contains(marker))
    {
        DeviceRecovery::RebuildOutput
    } else {
        DeviceRecovery::KeepEngine
    }
}

/// The observable effect of a Pause command in `state` (audit 2026-11-25
/// item 4 as re-specified by the review pass): Pause must ALWAYS silence
/// the audio output, but the DISPLAYED state must only become `Paused`
/// from `Playing` — from `Error`/`Ended` the snapshot keeps reporting the
/// failure/end (a failed load must never masquerade as a clean pause).
/// Returns `None` where Pause does nothing at all (Idle/Loading/Paused).
pub(crate) fn pause_effect(state: &PlayerState) -> Option<PlayerState> {
    match state {
        PlayerState::Playing => Some(PlayerState::Paused),
        // Audio silenced, state unchanged.
        PlayerState::Ended | PlayerState::Error(_) => Some(state.clone()),
        _ => None,
    }
}

/// The observable effect of a Play/Resume command in `state`: playback
/// resumes ONLY from `Paused`/`Ended` (the frozen transition table).
/// `None` = no action — in particular a Play issued while the engine sits
/// in an `Error` state must not restart anything (the error is stale only
/// after a NEW load).
pub(crate) fn play_effect(state: &PlayerState) -> Option<PlayerState> {
    match state {
        PlayerState::Paused | PlayerState::Ended => Some(PlayerState::Playing),
        _ => None,
    }
}

/// Metadata produced by the probe step. Duration is only available after
/// decode (0.6 audio params carry no frame count), so the matrix test
/// checks duration on decoded samples, not on the probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrackMeta {
    pub sample_rate: u32,
    pub channels: usize,
}

/// Serializable snapshot the UI renders (never mutates).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PlayerSnapshot {
    pub state: String,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub volume: f32,
    pub track: Option<String>,
    pub error: Option<String>,
    #[serde(skip)]
    pub track_path: Option<PathBuf>,
    #[serde(skip)]
    pub resume_playing: bool,
}

#[derive(Debug)]
pub struct DecodedTrack {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub channels: usize,
}

/// Decode a whole file to interleaved f32 via Symphonia (spike scope).
/// Untrusted input: decode errors on individual packets are skipped (per
/// upstream guidance); a stream with NO decodable audio is a controlled Err.
pub fn decode_file(path: &Path) -> Result<DecodedTrack> {
    let mut file = std::fs::File::open(path).map_err(MediaError::Io)?;
    // SA-001 follow-through: the same bounded leading-ID3v2 guard
    // the scan path uses — a hostile oversized leading tag is skipped before
    // the probe so the upstream unbounded frame-body allocation cannot run
    // in the playback path either. Normal files are untouched.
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
    decode_media_source(mss, hint_ext.as_deref())
}

/// Decode from an already-open media source (the seam the production
/// streaming decoder will reuse; also the F-02 regression-test entry).
/// The probe consumes the stream from its current position.
pub fn decode_media_source(
    mss: MediaSourceStream<'static>,
    hint_ext: Option<&str>,
) -> Result<DecodedTrack> {
    let opened = open_format_reader(mss, hint_ext)?;
    let OpenedStream {
        mut format,
        mut decoder,
        track_id,
        sample_rate,
        channels,
        ..
    } = opened;

    let mut samples: Vec<f32> = Vec::new();
    let mut packet_samples: Vec<f32> = Vec::new();
    // F-02 fix (2026-11-20): a persistent non-EOF I/O fault (failing disk,
    // yanked drive) previously spun this loop forever — the regression test
    // io_fault_tolerance reproduces the hang in 10 s. The streak resets on
    // every successfully decoded packet, so isolated I/O hiccups keep the
    // upstream skip-and-continue behavior; only a source that stops making
    // progress terminates the decode with a controlled error.
    const MAX_CONSECUTIVE_IO_ERRORS: u32 = 64;
    let mut io_error_streak: u32 = 0;
    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break, // end of stream
            Err(symphonia::core::errors::Error::ResetRequired) => {
                return Err(MediaError::Decode("stream reset mid-decode".into()));
            }
            Err(symphonia::core::errors::Error::IoError(ref e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break; // truncated stream: keep what we decoded
            }
            Err(symphonia::core::errors::Error::IoError(_)) => {
                io_error_streak += 1;
                if io_error_streak > MAX_CONSECUTIVE_IO_ERRORS {
                    return Err(MediaError::Decode(
                        "persistent I/O errors while decoding".into(),
                    ));
                }
                continue;
            }
            Err(e) => return Err(MediaError::Decode(e.to_string())),
        };
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                io_error_streak = 0;
                // NOTE: copy_to_vec_interleaved REPLACES the vec contents
                // (verified empirically: 0.6.1, final count = last packet),
                // so collect per packet and extend.
                packet_samples.clear();
                decoded.copy_to_vec_interleaved(&mut packet_samples);
                samples.extend_from_slice(&packet_samples);
            }
            // Per upstream guidance: skip corrupt packets, keep decoding.
            Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
            Err(e) => return Err(MediaError::Decode(e.to_string())),
        }
    }
    if samples.is_empty() {
        return Err(MediaError::Decode("decoded zero audio samples".into()));
    }
    Ok(DecodedTrack {
        samples,
        sample_rate,
        channels,
    })
}

/// Shared probe + audio-decoder setup for the whole-file decode and the
/// streaming decoder (F-01): identical probe, default-audio-track selection,
/// codec-parameter validation, and error mapping as the pre-2026-11-21
/// inline code in `decode_media_source`. Returning the reader, the ready
/// decoder, the audio track id, and the validated rate/channel counts lets
/// `streaming::StreamingTrack` reuse this verbatim, so parity between the
/// two decode paths is structural.
/// A successfully probed and configured audio stream: the pieces both
/// decode paths need, shared by the whole-file decode and the streaming
/// decoder (F-01) so parity between them is structural.
pub(crate) struct OpenedStream {
    pub format: Box<dyn FormatReader>,
    pub decoder: Box<dyn AudioDecoder>,
    pub track_id: u32,
    pub sample_rate: u32,
    pub channels: usize,
    /// Container-declared duration of the default audio track in ms when
    /// the format provides one (exact duration without decoding); None for
    /// frame-count-less formats (the consumer counts samples instead).
    pub media_duration_ms: Option<u64>,
}

/// Supported audio parameter bounds. The header-supplied
/// sample rate and channel count previously flowed unchecked into
/// `PlaybackSource::spawn`'s ring sizing (`VecDeque::with_capacity(rate ×
/// channels)`), so a crafted container header asking for an absurd rate
/// requested a tens-of-gigabytes allocation — in Rust an allocation failure
/// ABORTS the process (not a panic), which no containment layer catches and
/// SECURITY.md §1.1 forbids ("malformed media never crashes the app").
/// Bounds: WAV/FLAC/MP3/M4A/OGG in practice stay ≤ 384 000 Hz (SDM-class)
/// and ≤ 8 channels; 64 is the generous ceiling.
pub const MAX_SAMPLE_RATE: u32 = 384_000;
pub const MAX_CHANNELS: usize = 64;

/// Controlled rejection of hostile header parameters (pure — unit-tested).
pub fn validate_audio_params(sample_rate: u32, channels: usize) -> Result<()> {
    if sample_rate == 0 {
        return Err(MediaError::Decode("missing sample rate".into()));
    }
    if sample_rate > MAX_SAMPLE_RATE {
        return Err(MediaError::Decode(format!(
            "sample rate {sample_rate} Hz exceeds the supported maximum ({MAX_SAMPLE_RATE})"
        )));
    }
    if channels == 0 {
        return Err(MediaError::Decode("missing channel count".into()));
    }
    if channels > MAX_CHANNELS {
        return Err(MediaError::Decode(format!(
            "channel count {channels} exceeds the supported maximum ({MAX_CHANNELS})"
        )));
    }
    Ok(())
}

/// Shared probe + audio-decoder setup for the whole-file decode and the
/// streaming decoder (F-01): identical probe, default-audio-track selection,
/// codec-parameter validation, and error mapping as the pre-2026-11-21
/// inline code in `decode_media_source`. Streaming reuses this verbatim.
fn open_format_reader(
    // 'static: both decode paths own their sources (file / boxed fixture),
    // and the streaming path stores the reader inside a rodio source whose
    // `append` bound requires 'static — a borrowed-source caller would
    // carry the lifetime through every wrapper for no benefit.
    mss: MediaSourceStream<'static>,
    hint_ext: Option<&str>,
) -> Result<OpenedStream> {
    let mut hint = Hint::new();
    if let Some(ext) = hint_ext {
        hint.with_extension(ext);
    }
    let fmt_opts: FormatOptions = Default::default();
    let meta_opts: MetadataOptions = Default::default();
    let format = symphonia::default::get_probe()
        .probe(&hint, mss, fmt_opts, meta_opts)
        .map_err(|e| match e {
            symphonia::core::errors::Error::IoError(io) => MediaError::Io(io),
            other => MediaError::Decode(other.to_string()),
        })?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or(MediaError::NoAudioTrack)?;
    let params = track
        .codec_params
        .as_ref()
        .ok_or_else(|| MediaError::Decode("codec parameters missing".into()))?
        .audio()
        .ok_or_else(|| MediaError::Decode("not an audio codec".into()))?
        .clone();
    let dec_opts: AudioDecoderOptions = Default::default();
    let decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &dec_opts)
        .map_err(|e| MediaError::Decode(e.to_string()))?;
    let track_id = track.id;
    // Track-level container duration: symphonia's Duration is a span in
    // stream timebase units — convert through the track's time base.
    let media_duration_ms = track
        .duration
        .zip(track.time_base)
        .and_then(|(dur, tb)| u64::try_from(tb.calc_duration_saturating(dur).as_millis()).ok());

    let sample_rate = params
        .sample_rate
        .filter(|rate| *rate > 0)
        .ok_or_else(|| MediaError::Decode("missing sample rate".into()))?;
    let channels = params
        .channels
        .map(|c| c.count())
        .filter(|count| *count > 0)
        .ok_or_else(|| MediaError::Decode("missing channel count".into()))?;
    // Bounds are enforced HERE so every decode path
    // (whole-file, streaming, probe) rejects a hostile header before any
    // ring or buffer is sized from these numbers.
    validate_audio_params(sample_rate, channels)?;
    Ok(OpenedStream {
        format,
        decoder,
        track_id,
        sample_rate,
        channels,
        media_duration_ms,
    })
}

/// Probe-only metadata (no full decode) — used for the format matrix.
pub fn probe_meta(path: &Path) -> Result<TrackMeta> {
    let mut file = std::fs::File::open(path).map_err(MediaError::Io)?;
    // Same SA-001 guard as decode_file.
    let id3v2_skip = op_library::leading_id3v2_skip_from(&mut file);
    file.seek(std::io::SeekFrom::Start(0))
        .map_err(MediaError::Io)?;
    let mut mss = MediaSourceStream::new(Box::new(file), Default::default());
    if let Some(offset) = id3v2_skip {
        mss.seek(std::io::SeekFrom::Start(offset))
            .map_err(MediaError::Io)?;
    }
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let fmt_opts: FormatOptions = Default::default();
    let meta_opts: MetadataOptions = Default::default();
    let format = symphonia::default::get_probe()
        .probe(&hint, mss, fmt_opts, meta_opts)
        .map_err(|e| match e {
            symphonia::core::errors::Error::IoError(io) => MediaError::Io(io),
            other => MediaError::Decode(other.to_string()),
        })?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or(MediaError::NoAudioTrack)?;
    let params = track
        .codec_params
        .as_ref()
        .ok_or_else(|| MediaError::Decode("codec parameters missing".into()))?
        .audio()
        .ok_or_else(|| MediaError::Decode("not an audio codec".into()))?;
    Ok(TrackMeta {
        sample_rate: params
            .sample_rate
            .ok_or_else(|| MediaError::Decode("missing sample rate".into()))?,
        channels: params
            .channels
            .as_ref()
            .map(|c| c.count())
            .ok_or_else(|| MediaError::Decode("missing channel count".into()))?,
    })
}

/// Internal state of the engine thread.
struct EngineInner {
    state: PlayerState,
    track_name: Option<String>,
    track_path: Option<PathBuf>,
    resume_playing: bool,
    duration_ms: u64,
    volume: f32,
    /// A seek issued while the track was still loading (rapid-seek
    /// correctness): applied after the load completes; rapid seeks during
    /// loading coalesce to the last one.
    pending_seek_ms: Option<u64>,
    /// Engine-side handles to every playing/queued streaming source's
    /// shared state (current track + gapless-appended next). Cleared when
    /// the player queue drains or the audio is discarded; surfaces
    /// asynchronous terminal decode errors and seek failures.
    streams: Vec<Arc<streaming::StreamShared>>,
    track_starts: Option<SyncSender<TrackStarted>>,
    scheduled: Option<ScheduledTrack>,
    command_tx: std::sync::mpsc::Sender<EngineCommand>,
    open_sequence: u64,
    pending_track: Option<PendingTrack>,
    pending_next: Option<(u64, GaplessPlan)>,
    pending_appends: VecDeque<(u64, Option<OpenedSource>)>,
    deferred_plan: Option<GaplessPlan>,
    record_next_play: bool,
}

impl EngineInner {
    fn fresh(
        command_tx: std::sync::mpsc::Sender<EngineCommand>,
        track_starts: Option<SyncSender<TrackStarted>>,
    ) -> Self {
        Self {
            state: PlayerState::Idle,
            track_name: None,
            track_path: None,
            resume_playing: false,
            duration_ms: 0,
            volume: 1.0,
            pending_seek_ms: None,
            streams: Vec::new(),
            track_starts,
            scheduled: None,
            command_tx,
            open_sequence: 0,
            pending_track: None,
            pending_next: None,
            pending_appends: VecDeque::new(),
            deferred_plan: None,
            record_next_play: false,
        }
    }

    fn open_token(&mut self) -> u64 {
        self.open_sequence = self.open_sequence.wrapping_add(1);
        self.open_sequence
    }

    fn snapshot(&self, position_ms: u64) -> PlayerSnapshot {
        PlayerSnapshot {
            state: op_player_core::state_name(&self.state).to_string(),
            position_ms,
            duration_ms: self.duration_ms,
            volume: self.volume,
            track: self.track_name.clone(),
            error: match &self.state {
                PlayerState::Error(msg) => Some(msg.clone()),
                _ => None,
            },
            track_path: self.track_path.clone(),
            resume_playing: matches!(self.state, PlayerState::Playing) || self.resume_playing,
        }
    }

    fn notify_start(&self, event: TrackStarted) {
        if let Some(starts) = &self.track_starts {
            if let Err(TrySendError::Full(_)) = starts.try_send(event) {
                eprintln!("play history queue full");
            }
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct GaplessPlan {
    pub from_id: u64,
    pub to_id: u64,
    pub current_path: PathBuf,
    pub next_path: PathBuf,
}

pub struct TrackStarted {
    pub path: PathBuf,
    pub handoff: Option<GaplessPlan>,
}

#[derive(Debug, Serialize)]
pub struct OutputDevice {
    pub id: String,
    pub name: String,
}

pub fn output_devices() -> Result<Vec<OutputDevice>> {
    let devices = rodio::cpal::default_host()
        .output_devices()
        .map_err(|error| MediaError::Output(error.to_string()))?;
    Ok(devices
        .filter_map(|device| {
            Some(OutputDevice {
                id: device.id().ok()?.to_string(),
                name: device.description().ok()?.name().to_string(),
            })
        })
        .collect())
}

struct ScheduledTrack {
    plan: GaplessPlan,
    start: streaming::TrackStartMarker,
    stream: Arc<StreamShared>,
    duration_ms: u64,
}

#[derive(Clone)]
pub struct GaplessHandle(std::sync::mpsc::Sender<EngineCommand>);

impl GaplessHandle {
    pub fn schedule(&self, plan: Option<GaplessPlan>) {
        let _ = self.0.send(EngineCommand::Schedule(plan));
    }
}

/// Handle the UI talks to. Commands go through the bridge only.
pub struct PlayerEngine {
    tx: std::sync::mpsc::Sender<EngineCommand>,
    snapshot: Arc<Mutex<PlayerSnapshot>>,
    worker: Option<JoinHandle<()>>,
    track_starts: Option<Receiver<TrackStarted>>,
}

struct PendingTrack {
    token: u64,
    path: PathBuf,
    position_ms: u64,
    playing: bool,
    record: bool,
}

enum OpenedFor {
    Track(u64),
    Next(u64),
    Append(u64),
}

type OpenedSource = Result<(PlaybackSource, Arc<StreamShared>)>;

enum EngineCommand {
    Load(PathBuf),
    Restore(PathBuf, u64, bool),
    Play,
    Pause,
    Resume,
    Seek(u64),
    SetVolume(f32),
    Stop,
    /// Queue a second decoded track behind the current one (gapless probe).
    Append(PathBuf),
    Schedule(Option<GaplessPlan>),
    Opened(OpenedFor, OpenedSource),
    Shutdown,
}

impl PlayerEngine {
    /// Start the engine on the default output device (spike: default only —
    /// device CHANGE (FR-A8, new device) recovery remains recorded; automatic
    /// adds automatic device-LOSS detection via rodio's cpal error callback).
    pub fn new() -> Result<Self> {
        Self::with_output(None)
    }

    /// An explicitly selected output must open on that device. The default
    /// path can fall back to another device when the system default fails.
    pub fn with_output(output: Option<&str>) -> Result<Self> {
        let snapshot = Arc::new(Mutex::new(PlayerSnapshot {
            state: "Idle".into(),
            position_ms: 0,
            duration_ms: 0,
            volume: 1.0,
            track: None,
            error: None,
            track_path: None,
            resume_playing: false,
        }));
        // Automatic output-loss detection. The cpal
        // stream error callback runs on the AUDIO thread — it only sets a
        // flag; the engine loop converts it into the typed Error state
        // (output-worded, so the recovery decision fn routes it).
        let device_failed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag_for_callback = Arc::clone(&device_failed);
        let builder = if let Some(output) = output {
            let id: rodio::cpal::DeviceId = output
                .parse()
                .map_err(|_| MediaError::Output("invalid output device".into()))?;
            let device = rodio::cpal::default_host()
                .device_by_id(&id)
                .ok_or_else(|| MediaError::Output("selected output is unavailable".into()))?;
            rodio::DeviceSinkBuilder::from_device(device)
        } else {
            rodio::DeviceSinkBuilder::from_default_device()
        }
        .map_err(|e| MediaError::Output(e.to_string()))?
        .with_error_callback(move |_err: rodio::CpalError| {
            flag_for_callback.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        let device_sink = if output.is_some() {
            builder.open_stream()
        } else {
            builder.open_sink_or_fallback()
        }
        .map_err(|e| MediaError::Output(e.to_string()))?;
        let player = rodio::Player::connect_new(device_sink.mixer());
        player.pause(); // silent until a track is loaded and played
        let (tx, rx) = std::sync::mpsc::channel::<EngineCommand>();
        let (started_tx, started_rx) = std::sync::mpsc::sync_channel(256);
        let snap_for_worker = Arc::clone(&snapshot);
        let tx_for_worker = tx.clone();
        let worker = std::thread::Builder::new()
            .name("op-audio".into())
            .spawn(move || {
                // The DeviceSink must outlive the Player: dropping it stops
                // audio consumption (rodio's log_on_drop warning) and freezes
                // position/EOF tracking. Keep it for the engine's lifetime.
                let _device_sink = device_sink;
                engine_loop(
                    player,
                    rx,
                    tx_for_worker,
                    snap_for_worker,
                    device_failed,
                    started_tx,
                )
            })
            .map_err(|e| MediaError::Output(e.to_string()))?;
        Ok(Self {
            tx,
            snapshot,
            worker: Some(worker),
            track_starts: Some(started_rx),
        })
    }

    fn send(&self, command: EngineCommand) {
        let _ = self.tx.send(command);
    }

    pub fn load(&self, path: PathBuf) {
        self.send(EngineCommand::Load(path));
    }

    pub fn restore(&self, path: PathBuf, position_ms: u64, playing: bool) {
        self.send(EngineCommand::Restore(path, position_ms, playing));
    }

    pub fn append(&self, path: PathBuf) {
        self.send(EngineCommand::Append(path));
    }

    pub fn play(&self) {
        self.send(EngineCommand::Play);
    }
    pub fn pause(&self) {
        self.send(EngineCommand::Pause);
    }
    pub fn resume(&self) {
        self.send(EngineCommand::Resume);
    }
    pub fn seek_ms(&self, ms: u64) {
        self.send(EngineCommand::Seek(ms));
    }
    pub fn set_volume(&self, volume: f32) {
        self.send(EngineCommand::SetVolume(volume.clamp(0.0, 1.0)));
    }
    pub fn stop(&self) {
        self.send(EngineCommand::Stop);
    }

    /// Latest snapshot (authoritative playback truth lives in the engine).
    pub fn snapshot(&self) -> PlayerSnapshot {
        self.snapshot
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| PlayerSnapshot {
                state: "Error".into(),
                position_ms: 0,
                duration_ms: 0,
                volume: 0.0,
                track: None,
                error: Some("engine state poisoned".into()),
                track_path: None,
                resume_playing: false,
            })
    }

    /// Shared snapshot cell (the shell forwards changes to a typed Tauri
    /// channel; the engine stays Tauri-free).
    pub fn snapshot_handle(&self) -> Arc<Mutex<PlayerSnapshot>> {
        Arc::clone(&self.snapshot)
    }

    /// Drain newly started tracks off the engine command thread.
    pub fn take_track_starts(&mut self) -> Option<Receiver<TrackStarted>> {
        self.track_starts.take()
    }

    pub fn gapless_handle(&self) -> GaplessHandle {
        GaplessHandle(self.tx.clone())
    }
}

impl Drop for PlayerEngine {
    fn drop(&mut self) {
        let _ = self.tx.send(EngineCommand::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// rodio source over a decoded track, with NonZero guarantees. Hostile
/// codec parameters (0 channels / 0 rate / u16 overflow) are CONTROLLED
/// ERRORS — the earlier max(1)-adjacent mask is gone; nothing
/// fabricates a buffer from invalid parameters. Test-only since the
/// streaming batch 2: the production path buffers via PlaybackSource
/// (whose spawn re-checks the same NonZero guarantees).
#[cfg(test)]
fn samples_buffer(decoded: DecodedTrack) -> Result<rodio::buffer::SamplesBuffer> {
    let channels = NonZeroU16::try_from(decoded.channels as u16)
        .map_err(|_| MediaError::Decode("invalid channel count".into()))?;
    let rate = NonZeroU32::new(decoded.sample_rate)
        .ok_or_else(|| MediaError::Decode("invalid sample rate".into()))?;
    // F-01 mitigation (2026-11-20): MOVE the decoded samples into the
    // rodio buffer — the previous `.clone()` doubled peak per-track memory
    // for the whole playback duration. Whole-file decode itself remains
    // documented spike scope (streaming decoder = production milestone).
    Ok(rodio::buffer::SamplesBuffer::new(
        channels,
        rate,
        decoded.samples,
    ))
}

/// F-04 containment: run one engine command with panic containment.
/// A panicking command must not kill the worker — the panic is caught,
/// the engine state is reset to a consistent decode-class Error (the
/// recovery decision routes it to KeepEngine; rebuilding the device
/// cannot fix an engine-internal fault), and the worker keeps serving
/// subsequent commands. Returns true when the command panicked.
/// Unit-tested with a deterministic injected panic
/// (`worker_containment_tests`) — the real loop wires this helper to
/// `engine_command`.
fn contained_command(
    inner: &mut EngineInner,
    publish: &mut dyn FnMut(&EngineInner, u64),
    run: impl FnOnce(&mut EngineInner, &mut dyn FnMut(&EngineInner, u64)),
) -> bool {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(inner, publish))) {
        Ok(()) => false,
        Err(_) => {
            inner.pending_seek_ms = None;
            inner.state = PlayerState::Error("cannot decode: audio engine internal error".into());
            publish(inner, 0);
            true
        }
    }
}

fn engine_loop(
    player: rodio::Player,
    rx: std::sync::mpsc::Receiver<EngineCommand>,
    command_tx: std::sync::mpsc::Sender<EngineCommand>,
    snapshot: Arc<Mutex<PlayerSnapshot>>,
    device_failed: Arc<std::sync::atomic::AtomicBool>,
    track_starts: SyncSender<TrackStarted>,
) {
    let mut inner = EngineInner::fresh(command_tx, Some(track_starts));
    let mut publish = |inner: &EngineInner, position_ms: u64| {
        if let Ok(mut snap) = snapshot.lock() {
            *snap = inner.snapshot(position_ms);
        }
    };
    publish(&inner, 0);

    loop {
        let command = rx.recv_timeout(Duration::from_millis(50));
        promote_scheduled(&player, &mut inner, &mut publish);
        match command {
            Ok(EngineCommand::Shutdown) => {
                player.stop();
                return;
            }
            Ok(cmd) => {
                // F-04 containment (2026-11-20): a panic inside a command
                // (e.g. hostile input reaching an upstream decoder panic)
                // previously killed this worker thread silently — the
                // command channel died with it, every later command was
                // dropped by the fire-and-forget senders, and the snapshot
                // froze forever (no dead-worker detection existed). The
                // loop survives: contained_command converts the failed
                // command into a typed Error state the existing recovery
                // UI understands, and keeps serving subsequent commands.
                contained_command(&mut inner, &mut publish, |inner, publish| {
                    engine_command(&player, inner, cmd, publish);
                });
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                player.stop();
                return;
            }
        }
        // Automatic device-loss detection. The cpal error callback
        // (audio thread) sets the flag; the engine converts it into the
        // typed Error state within one 50 ms tick. The flag is READ-AND-
        // CLEARED (swap false) every tick — re-armed for the next failure,
        // and a loss is converted even while the engine sits in a
        // decode-Error state (review 2026-11-09 MEDIUM: the flag was never
        // cleared and conversion was suppressed in Error(_), so a device
        // dying during a decode error stayed invisible to recovery).
        // Conversion is idempotent: an already-output-worded Error state is
        // left as-is (same recovery route). Output wording keeps the
        // decision fn routing RebuildOutput.
        if device_failed.swap(false, std::sync::atomic::Ordering::Relaxed) {
            let already_output = matches!(&inner.state, PlayerState::Error(msg)
                if device_recovery_decision(Some(msg)) == DeviceRecovery::RebuildOutput);
            if !already_output {
                inner.resume_playing = matches!(inner.state, PlayerState::Playing);
                let mut position = player.get_pos().as_millis() as u64;
                if let Some(pending) = inner.pending_track.take() {
                    inner.track_path = Some(pending.path);
                    inner.resume_playing = pending.playing;
                    position = inner.pending_seek_ms.take().unwrap_or(pending.position_ms);
                }
                inner.pending_next = None;
                inner.pending_appends.clear();
                inner.deferred_plan = None;
                player.pause();
                inner.state = PlayerState::Error("audio output error: device stream failed".into());
                publish(&inner, position);
            }
        }
        // Publish position ~20 Hz while playing, and detect natural EOF.
        if matches!(inner.state, PlayerState::Playing) {
            if player.empty() {
                inner.scheduled = None;
                // The whole queue drained. Distinguish a clean EOF from a
                // terminal decode error on any of the played sources: the
                // decode threads report controlled errors in the same
                // wording family the whole-file path used, so recovery
                // routing (KeepEngine) behaves identically.
                let mut ended_error: Option<String> = None;
                for stream in inner.streams.drain(..) {
                    if ended_error.is_none() {
                        ended_error = stream.take_terminal_error();
                    }
                }
                if let Some(msg) = ended_error {
                    inner.state = PlayerState::Error(msg);
                    publish(&inner, player.get_pos().as_millis() as u64);
                } else {
                    inner.state = PlayerState::Ended;
                    publish(&inner, inner.duration_ms);
                }
            } else {
                // Asynchronous seek failures surface within one tick — an
                // accepted-but-failed seek is never reported as success.
                if let Some(msg) = inner.streams.iter().find_map(|s| s.take_seek_failed()) {
                    inner.state = PlayerState::Error(msg);
                }
                publish(&inner, player.get_pos().as_millis() as u64);
            }
        }
    }
}

fn engine_command(
    player: &rodio::Player,
    inner: &mut EngineInner,
    cmd: EngineCommand,
    publish: &mut dyn FnMut(&EngineInner, u64),
) {
    match cmd {
        EngineCommand::Load(path) => {
            request_track(player, inner, path, None, publish);
        }
        EngineCommand::Restore(path, position, playing) => {
            request_track(player, inner, path, Some((position, playing)), publish);
        }
        EngineCommand::Schedule(plan) => schedule_track(inner, plan),
        EngineCommand::Opened(purpose, result) => match purpose {
            OpenedFor::Track(token) => finish_track(player, inner, token, result, publish),
            OpenedFor::Next(token) => finish_schedule(player, inner, token, result),
            OpenedFor::Append(token) => finish_append(player, inner, token, result),
        },
        EngineCommand::Play | EngineCommand::Resume => {
            if let Some(pending) = &mut inner.pending_track {
                pending.playing = true;
            }
            if let Some(next) = play_effect(&inner.state) {
                player.play();
                inner.state = next;
                if std::mem::take(&mut inner.record_next_play) {
                    if let Some(path) = inner.track_path.clone() {
                        inner.notify_start(TrackStarted {
                            path,
                            handoff: None,
                        });
                    }
                }
                let pos = player.get_pos().as_millis() as u64;
                publish(inner, pos);
            }
        }
        EngineCommand::Pause => {
            if let Some(pending) = &mut inner.pending_track {
                pending.playing = false;
                player.pause();
            }
            // Audit 2026-11-25 item 4 (review re-check): Pause ALWAYS
            // silences the output, but only Playing→Paused changes the
            // displayed state — Error/Ended keep reporting their condition.
            if let Some(next) = pause_effect(&inner.state) {
                player.pause();
                inner.state = next;
                let pos = player.get_pos().as_millis() as u64;
                publish(inner, pos);
            }
        }
        EngineCommand::Seek(ms) => {
            if matches!(inner.state, PlayerState::Playing | PlayerState::Paused) {
                let seek_to = Duration::from_millis(ms);
                let result = player.try_seek(seek_to);
                let pos = if result.is_ok() {
                    // Clamp to the track end when the duration is known;
                    // unknown-duration tracks report the requested position.
                    if inner.duration_ms > 0 {
                        ms.min(inner.duration_ms)
                    } else {
                        ms
                    }
                } else {
                    player.get_pos().as_millis() as u64
                };
                inner.state = match result {
                    Ok(()) => inner.state.clone(),
                    Err(_) => PlayerState::Error(format!("seek to {ms} ms failed")),
                };
                publish(inner, pos);
            } else if matches!(inner.state, PlayerState::Loading) {
                // Rapid-seek correctness: remember the latest seek
                // and apply it after the load completes (rapid seeks during
                // loading coalesce — only the last one plays).
                inner.pending_seek_ms = Some(ms);
            }
        }
        EngineCommand::SetVolume(volume) => {
            inner.volume = volume;
            player.set_volume(volume);
            publish(inner, player.get_pos().as_millis() as u64);
        }
        EngineCommand::Stop => {
            inner.pending_track = None;
            inner.pending_next = None;
            inner.pending_appends.clear();
            inner.deferred_plan = None;
            inner.record_next_play = false;
            player.clear();
            inner.track_name = None;
            inner.track_path = None;
            inner.scheduled = None;
            inner.resume_playing = false;
            inner.duration_ms = 0;
            inner.streams.clear();
            // Stop cancels any pending seek (review finding: a stale value
            // must not apply to the next loaded track).
            inner.pending_seek_ms = None;
            inner.state = PlayerState::Idle;
            publish(inner, 0);
        }
        EngineCommand::Shutdown => {
            // Handled in engine_loop; unreachable here.
        }
        EngineCommand::Append(path) => {
            if matches!(inner.state, PlayerState::Playing) && inner.pending_appends.len() < 6 {
                let token = inner.open_token();
                if request_open(inner, path, OpenedFor::Append(token)).is_ok() {
                    inner.pending_appends.push_back((token, None));
                }
            }
        }
    }
}

fn request_open(inner: &EngineInner, path: PathBuf, purpose: OpenedFor) -> Result<()> {
    let command_tx = inner.command_tx.clone();
    // http(s) targets stream progressively through the range reader
    // (Discover "Listen") instead of the file-open path, which would
    // refuse a URL as a nonexistent local file.
    let is_url = {
        let text = path.to_string_lossy();
        text.starts_with("https://") || text.starts_with("http://")
    };
    opening::submit(Box::new(move || {
        let result = if is_url {
            let url = path.to_string_lossy().to_string();
            open_remote(&url, None)
        } else {
            opening::open(&path)
        };
        let _ = command_tx.send(EngineCommand::Opened(purpose, result));
    }))
}

fn finish_append(
    player: &rodio::Player,
    inner: &mut EngineInner,
    token: u64,
    result: OpenedSource,
) {
    let Some((_, ready)) = inner
        .pending_appends
        .iter_mut()
        .find(|(id, _)| *id == token)
    else {
        return;
    };
    *ready = Some(result);
    while inner
        .pending_appends
        .front()
        .is_some_and(|(_, ready)| ready.is_some())
    {
        if let Some((_, Some(Ok((source, stream))))) = inner.pending_appends.pop_front() {
            if matches!(inner.state, PlayerState::Playing | PlayerState::Paused) && !player.empty()
            {
                player.append(source);
                inner.streams.push(stream);
            }
        }
    }
}

fn request_track(
    player: &rodio::Player,
    inner: &mut EngineInner,
    path: PathBuf,
    restore: Option<(u64, bool)>,
    publish: &mut dyn FnMut(&EngineInner, u64),
) {
    if let Some(scheduled) = inner.scheduled.take() {
        scheduled.stream.cancel_before_start(&scheduled.start);
    }
    let token = inner.open_token();
    inner.pending_next = None;
    inner.pending_appends.clear();
    inner.deferred_plan = None;
    inner.pending_seek_ms = None;
    inner.record_next_play = false;
    inner.state = PlayerState::Loading;
    inner.resume_playing = false;
    inner.track_path = None;
    inner.duration_ms = 0;
    player.pause();
    let (position_ms, playing) = restore.unwrap_or((0, true));
    inner.pending_track = Some(PendingTrack {
        token,
        path: path.clone(),
        position_ms,
        playing,
        record: restore.is_none(),
    });
    publish(inner, position_ms);
    if let Err(error) = request_open(inner, path, OpenedFor::Track(token)) {
        finish_track(player, inner, token, Err(error), publish);
    }
}

fn finish_track(
    player: &rodio::Player,
    inner: &mut EngineInner,
    token: u64,
    result: OpenedSource,
    publish: &mut dyn FnMut(&EngineInner, u64),
) {
    if inner.pending_track.as_ref().map(|pending| pending.token) != Some(token) {
        return;
    }
    let Some(pending) = inner.pending_track.take() else {
        return;
    };
    match result {
        Ok((mut source, shared)) => {
            inner.duration_ms = source.duration_ms().unwrap_or(0);
            inner.track_name = pending
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned());
            inner.track_path = Some(pending.path.clone());
            player.clear();
            inner.streams.clear();
            let position = inner.pending_seek_ms.take().unwrap_or(pending.position_ms);
            let position = if inner.duration_ms == 0 {
                position
            } else {
                position.min(inner.duration_ms)
            };
            if position > 0 {
                source.request_seek_ms(position);
            }
            player.append(source);
            inner.streams.push(shared);
            if pending.playing {
                player.play();
                inner.state = transition(&PlayerState::Loading, &PlayerCommand::Play)
                    .unwrap_or(PlayerState::Playing);
                if pending.record {
                    inner.notify_start(TrackStarted {
                        path: pending.path,
                        handoff: None,
                    });
                }
            } else {
                player.pause();
                inner.state = PlayerState::Paused;
                inner.record_next_play = pending.record;
            }
            publish(inner, position);
            if let Some(plan) = inner.deferred_plan.take() {
                schedule_track(inner, Some(plan));
            }
        }
        Err(error) => {
            inner.deferred_plan = None;
            inner.pending_seek_ms = None;
            inner.state = PlayerState::Error(error.to_string());
            publish(inner, 0);
        }
    }
}

fn schedule_track(inner: &mut EngineInner, plan: Option<GaplessPlan>) {
    if inner.pending_track.is_some() {
        inner.deferred_plan = plan;
        return;
    }
    if let Some(scheduled) = &inner.scheduled {
        if plan.as_ref() != Some(&scheduled.plan) {
            scheduled.stream.cancel_before_start(&scheduled.start);
        }
        // Keep at most one reserved source in Rodio per playing track.
        return;
    }
    if inner
        .pending_next
        .as_ref()
        .is_some_and(|(_, pending)| Some(pending) == plan.as_ref())
    {
        return;
    }
    inner.pending_next = None;
    let Some(plan) = plan else { return };
    if inner.track_path.as_ref() != Some(&plan.current_path)
        || !matches!(inner.state, PlayerState::Playing | PlayerState::Paused)
    {
        return;
    }
    let token = inner.open_token();
    if request_open(inner, plan.next_path.clone(), OpenedFor::Next(token)).is_ok() {
        inner.pending_next = Some((token, plan));
    }
}

fn finish_schedule(
    player: &rodio::Player,
    inner: &mut EngineInner,
    token: u64,
    result: OpenedSource,
) {
    if inner.pending_next.as_ref().map(|(token, _)| *token) != Some(token) {
        return;
    }
    let Some((_, plan)) = inner.pending_next.take() else {
        return;
    };
    if let Ok((mut source, stream)) = result {
        if inner.track_path.as_ref() == Some(&plan.current_path)
            && matches!(inner.state, PlayerState::Playing | PlayerState::Paused)
            && !player.empty()
        {
            let duration_ms = source.duration_ms().unwrap_or(0);
            let start = source.track_start();
            inner.scheduled = Some(ScheduledTrack {
                plan,
                start,
                stream,
                duration_ms,
            });
            player.append(source);
        }
    }
}

fn promote_scheduled(
    player: &rodio::Player,
    inner: &mut EngineInner,
    publish: &mut dyn FnMut(&EngineInner, u64),
) {
    if !inner
        .scheduled
        .as_ref()
        .is_some_and(|scheduled| scheduled.start.started())
    {
        return;
    }
    let Some(scheduled) = inner.scheduled.take() else {
        return;
    };
    let path = scheduled.plan.next_path.clone();
    inner.track_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    inner.track_path = Some(path.clone());
    inner.duration_ms = scheduled.duration_ms;
    if inner
        .streams
        .drain(..)
        .any(|stream| stream.take_terminal_error().is_some())
    {
        eprintln!("previous track ended with a decode error");
    }
    inner.streams.push(scheduled.stream);
    publish(inner, player.get_pos().as_millis() as u64);
    inner.notify_start(TrackStarted {
        path,
        handoff: Some(scheduled.plan),
    });
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    #[test]
    fn output_wording_triggers_rebuild() {
        assert_eq!(
            device_recovery_decision(Some("audio output error: device lost")),
            DeviceRecovery::RebuildOutput
        );
        assert_eq!(
            device_recovery_decision(Some("Device unreachable")),
            DeviceRecovery::RebuildOutput
        );
        assert_eq!(
            device_recovery_decision(Some("cpal stream error")),
            DeviceRecovery::RebuildOutput
        );
    }

    #[test]
    fn decode_errors_do_not_trigger_rebuild() {
        assert_eq!(
            device_recovery_decision(Some("cannot decode: corrupt frame")),
            DeviceRecovery::KeepEngine
        );
        assert_eq!(
            device_recovery_decision(Some("track 7 is missing from disk (ER-3)")),
            DeviceRecovery::KeepEngine
        );
        // Review finding: symphonia decode wording contains "stream" — the
        // bare marker must NOT trigger an output rebuild.
        assert_eq!(
            device_recovery_decision(Some("stream reset mid-decode")),
            DeviceRecovery::KeepEngine
        );
    }

    #[test]
    fn no_error_means_no_recovery() {
        assert_eq!(device_recovery_decision(None), DeviceRecovery::KeepEngine);
        assert_eq!(
            device_recovery_decision(Some("")),
            DeviceRecovery::KeepEngine
        );
    }

    /// Audit 2026-11-25 item 4 (review re-check, A3): Pause always acts on
    /// the audio output where audio can still be audible, but the DISPLAYED
    /// state changes only from Playing — Error/Ended keep their snapshot.
    #[test]
    fn pause_silences_output_without_masking_error_or_ended() {
        // Playing → Paused (the only displayed-state change).
        assert_eq!(
            pause_effect(&PlayerState::Playing),
            Some(PlayerState::Paused)
        );
        // Ended/Error: audio silenced, state UNCHANGED (never Paused).
        assert_eq!(pause_effect(&PlayerState::Ended), Some(PlayerState::Ended));
        let err = PlayerState::Error("cannot decode: x".into());
        assert_eq!(pause_effect(&err), Some(err.clone()));
        // The returned state must not be Paused for either.
        assert_ne!(pause_effect(&PlayerState::Ended), Some(PlayerState::Paused));
        assert_ne!(pause_effect(&err), Some(PlayerState::Paused));
        // No-op states.
        assert_eq!(pause_effect(&PlayerState::Idle), None);
        assert_eq!(pause_effect(&PlayerState::Loading), None);
        assert_eq!(pause_effect(&PlayerState::Paused), None);
    }

    /// A3 scenario 1 — load failure then Pause: the failed load lands the
    /// engine in Error (audio silenced at the failure point); a subsequent
    /// Pause silences any leftover audio and KEEPS the Error snapshot.
    #[test]
    fn load_failure_then_pause_keeps_reporting_error() {
        // The load-failure path (engine_command Load Err) sets:
        let after_failed_load = PlayerState::Error("cannot decode: bad.mp3".into());
        // Then the user presses Pause:
        let after_pause = pause_effect(&after_failed_load)
            .expect("Pause must act on leftover audio after a failed load");
        assert_eq!(
            after_pause,
            PlayerState::Error("cannot decode: bad.mp3".into()),
            "Pause must silence audio but must NOT display Paused after a load failure"
        );
    }

    /// A3 scenario 2 — Ended then Pause: a track that finished naturally
    /// pauses as a no-op; the snapshot must stay Ended (not Paused).
    #[test]
    fn pause_after_natural_end_keeps_reporting_ended() {
        let after = pause_effect(&PlayerState::Ended)
            .expect("Pause must still silence the (already idle) output path");
        assert_eq!(after, PlayerState::Ended);
    }

    /// A3 scenario 3 — Error then Play: Play must NOT restart anything
    /// from an Error state (the error is only cleared by a NEW load).
    #[test]
    fn play_from_error_state_does_not_resume() {
        assert_eq!(
            play_effect(&PlayerState::Error("cannot decode: bad.mp3".into())),
            None,
            "Play from Error must be a no-op"
        );
        // Sanity: Play still resumes from Paused/Ended (frozen table).
        assert_eq!(
            play_effect(&PlayerState::Paused),
            Some(PlayerState::Playing)
        );
        assert_eq!(play_effect(&PlayerState::Ended), Some(PlayerState::Playing));
        assert_eq!(play_effect(&PlayerState::Playing), None);
        assert_eq!(play_effect(&PlayerState::Idle), None);
        assert_eq!(play_effect(&PlayerState::Loading), None);
    }
}

#[cfg(test)]
mod samples_buffer_hostile_tests {
    use super::*;

    #[test]
    fn zero_channels_is_a_controlled_error_not_a_mask() {
        let t = DecodedTrack {
            samples: vec![0.0; 8],
            sample_rate: 44_100,
            channels: 0,
        };
        assert!(samples_buffer(t).is_err(), "0 channels must error");
    }

    #[test]
    fn zero_sample_rate_is_a_controlled_error() {
        let t = DecodedTrack {
            samples: vec![0.0; 8],
            sample_rate: 0,
            channels: 2,
        };
        assert!(samples_buffer(t).is_err(), "0 sample rate must error");
    }

    #[test]
    fn channel_count_overflowing_u16_is_a_controlled_error() {
        let t = DecodedTrack {
            samples: vec![0.0; 8],
            sample_rate: 44_100,
            channels: usize::from(u16::MAX) + 1,
        };
        assert!(samples_buffer(t).is_err(), "u16 overflow must error");
    }

    /// A device-loss flag set mid-tick converts to the output-worded Error
    /// state (routing recovery) and is cleared in the same tick — and an
    /// already-output-worded Error state is left untouched (idempotent).
    /// This pins the Increment-1 semantics at the pure-logic level: the
    /// same decision the engine loop applies per tick, without hardware.
    #[test]
    fn device_loss_conversion_decision_semantics() {
        // Output-worded Error + fresh flag: conversion is a no-op (state
        // already routes recovery) and the flag is consumed either way.
        let output_err = PlayerState::Error("audio output error: device stream failed".into());
        let already_output = matches!(&output_err, PlayerState::Error(msg)
            if device_recovery_decision(Some(msg)) == DeviceRecovery::RebuildOutput);
        assert!(already_output, "output-worded error must route recovery");

        // Decode-Error + fresh flag: conversion REQUIRED (the reviewer's
        // scenario — a device dying during a decode error must surface).
        let decode_err = PlayerState::Error("cannot decode: corrupt frame".into());
        let needs_conversion = matches!(&decode_err, PlayerState::Error(msg)
            if device_recovery_decision(Some(msg)) == DeviceRecovery::KeepEngine);
        assert!(needs_conversion, "decode-error state must be converted");
    }
}

#[cfg(test)]
mod worker_containment_tests {
    use super::*;

    #[test]
    fn controls_and_stop_are_processed_while_an_open_is_pending() {
        let (player, _output) = rodio::Player::new();
        let mut inner = EngineInner::fresh(std::sync::mpsc::channel().0, None);
        inner.state = PlayerState::Loading;
        inner.pending_track = Some(PendingTrack {
            token: 1,
            path: PathBuf::from("fixture.wav"),
            position_ms: 0,
            playing: true,
            record: true,
        });
        let mut publish = |_: &EngineInner, _: u64| {};
        engine_command(&player, &mut inner, EngineCommand::Pause, &mut publish);
        engine_command(&player, &mut inner, EngineCommand::Seek(800), &mut publish);
        engine_command(
            &player,
            &mut inner,
            EngineCommand::SetVolume(0.25),
            &mut publish,
        );
        assert!(!inner.pending_track.as_ref().unwrap().playing);
        assert_eq!(inner.pending_seek_ms, Some(800));
        assert_eq!(inner.volume, 0.25);
        engine_command(&player, &mut inner, EngineCommand::Stop, &mut publish);
        finish_track(
            &player,
            &mut inner,
            1,
            Err(MediaError::Decode("late result".into())),
            &mut publish,
        );
        assert_eq!(inner.state, PlayerState::Idle);
    }

    #[test]
    fn track_start_is_reported_only_for_a_successful_load() {
        let (player, _output) = rodio::Player::new();
        let (starts, received) = std::sync::mpsc::sync_channel(4);
        let (tx, commands) = std::sync::mpsc::channel();
        let mut inner = EngineInner::fresh(tx, Some(starts));
        let fixture =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio/tone.wav");
        let mut publish = |_: &EngineInner, _: u64| {};
        engine_command(
            &player,
            &mut inner,
            EngineCommand::Load(fixture.clone()),
            &mut publish,
        );
        engine_command(
            &player,
            &mut inner,
            commands.recv_timeout(Duration::from_secs(2)).unwrap(),
            &mut publish,
        );
        engine_command(&player, &mut inner, EngineCommand::Pause, &mut publish);
        engine_command(&player, &mut inner, EngineCommand::Resume, &mut publish);
        engine_command(
            &player,
            &mut inner,
            EngineCommand::Load(fixture.with_file_name("nonexistent.wav")),
            &mut publish,
        );
        engine_command(
            &player,
            &mut inner,
            commands.recv_timeout(Duration::from_secs(2)).unwrap(),
            &mut publish,
        );
        assert_eq!(
            received
                .try_iter()
                .map(|event| event.path)
                .collect::<Vec<_>>(),
            vec![fixture]
        );
    }

    #[test]
    fn appending_advances_to_the_reserved_source_without_an_ended_state() {
        let (player, mut output) = rodio::Player::new();
        let (starts, received) = std::sync::mpsc::sync_channel(4);
        let (tx, commands) = std::sync::mpsc::channel();
        let mut inner = EngineInner::fresh(tx, Some(starts));
        let first = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio/tone.wav");
        let next = first.with_file_name("tone.flac");
        let mut publish = |inner: &EngineInner, _: u64| {
            assert_ne!(inner.state, PlayerState::Ended);
        };
        engine_command(
            &player,
            &mut inner,
            EngineCommand::Load(first.clone()),
            &mut publish,
        );
        engine_command(
            &player,
            &mut inner,
            commands.recv_timeout(Duration::from_secs(2)).unwrap(),
            &mut publish,
        );
        let plan = GaplessPlan {
            from_id: 1,
            to_id: 2,
            current_path: first,
            next_path: next.clone(),
        };
        engine_command(
            &player,
            &mut inner,
            EngineCommand::Schedule(Some(plan)),
            &mut publish,
        );
        engine_command(
            &player,
            &mut inner,
            commands.recv_timeout(Duration::from_secs(2)).unwrap(),
            &mut publish,
        );
        for _ in 0..300_000 {
            output.next();
            if inner
                .scheduled
                .as_ref()
                .is_some_and(|scheduled| scheduled.start.started())
            {
                break;
            }
        }
        promote_scheduled(&player, &mut inner, &mut publish);
        assert_eq!(inner.track_path.as_ref(), Some(&next));
        assert_eq!(inner.state, PlayerState::Playing);
        let events = received.try_iter().collect::<Vec<_>>();
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].handoff.as_ref().unwrap().to_id, 2);
    }

    /// Deterministic F-04 panic injection: a panicking command is caught,
    /// the state lands in a consistent decode-class Error with transient
    /// fields cleared, and the publish gets exactly one snapshot at
    /// position 0.
    #[test]
    fn panicking_command_is_contained_and_state_recovers() {
        let mut inner = EngineInner {
            state: PlayerState::Loading,
            track_name: Some("tone.wav".into()),
            track_path: None,
            resume_playing: false,
            duration_ms: 42_000,
            volume: 0.5,
            pending_seek_ms: Some(1_000),
            streams: Vec::new(),
            track_starts: None,
            scheduled: None,
            ..EngineInner::fresh(std::sync::mpsc::channel().0, None)
        };
        let mut published: Vec<(String, u64)> = Vec::new();
        let panicked = contained_command(
            &mut inner,
            &mut |i, pos| {
                published.push((op_player_core::state_name(&i.state).to_string(), pos));
            },
            |_inner, _pub| panic!("injected F-04 command panic"),
        );

        assert!(panicked, "the injected panic must be reported");
        assert_eq!(
            inner.state,
            PlayerState::Error("cannot decode: audio engine internal error".into())
        );
        assert_eq!(inner.pending_seek_ms, None, "stale seek must not leak");
        assert_eq!(published, vec![("Error".to_string(), 0)]);
    }

    /// The worker "keeps serving": after a contained panic, the next
    /// (non-panicking) command runs normally and the containment returns
    /// false without touching the recovered state.
    #[test]
    fn worker_continues_serving_after_containment() {
        let mut inner = EngineInner {
            state: PlayerState::Error("cannot decode: audio engine internal error".into()),
            track_name: None,
            track_path: None,
            resume_playing: false,
            duration_ms: 0,
            volume: 1.0,
            pending_seek_ms: None,
            streams: Vec::new(),
            track_starts: None,
            scheduled: None,
            ..EngineInner::fresh(std::sync::mpsc::channel().0, None)
        };
        let mut publish_count = 0u32;
        let panicked_again = contained_command(
            &mut inner,
            &mut |_, _| {
                publish_count += 1;
            },
            |_inner, _pub| panic!("second injected panic"),
        );
        assert!(panicked_again);

        let mut ran = false;
        let clean = contained_command(
            &mut inner,
            &mut |_, _| {
                publish_count += 1;
            },
            |_inner, _pub| ran = true,
        );
        assert!(
            !clean,
            "a successful command must not be reported as a panic"
        );
        assert!(ran, "the next command must actually run");
        assert_eq!(publish_count, 1, "success path must not publish");
    }

    /// The success path leaves the engine state exactly as the command
    /// set it (containment must not clobber normal completions).
    #[test]
    fn success_path_preserves_command_effects() {
        let mut inner = EngineInner {
            state: PlayerState::Idle,
            track_name: None,
            track_path: None,
            resume_playing: false,
            duration_ms: 0,
            volume: 1.0,
            pending_seek_ms: None,
            streams: Vec::new(),
            track_starts: None,
            scheduled: None,
            ..EngineInner::fresh(std::sync::mpsc::channel().0, None)
        };
        let mut publish_count = 0u32;
        let panicked = contained_command(
            &mut inner,
            &mut |_, _| {
                publish_count += 1;
            },
            |inner, _pub| {
                inner.state = PlayerState::Playing;
            },
        );
        assert!(!panicked);
        assert!(matches!(inner.state, PlayerState::Playing));
        assert_eq!(publish_count, 0);
    }
}

// ---- Hostile header parameters are controlled errors ----

#[cfg(test)]
mod audio_param_bounds_tests {
    use super::*;

    #[test]
    fn validator_accepts_normal_and_edge_params() {
        assert!(validate_audio_params(44_100, 2).is_ok());
        assert!(validate_audio_params(1, 1).is_ok());
        assert!(validate_audio_params(MAX_SAMPLE_RATE, MAX_CHANNELS).is_ok());
    }

    #[test]
    fn validator_rejects_hostile_params() {
        assert!(validate_audio_params(0, 2).is_err());
        assert!(validate_audio_params(44_100, 0).is_err());
        let err = validate_audio_params(MAX_SAMPLE_RATE + 1, 2).expect_err("rate over max");
        assert!(err.to_string().contains("sample rate"), "{err}");
        let err = validate_audio_params(44_100, MAX_CHANNELS + 1).expect_err("channels over max");
        assert!(err.to_string().contains("channel"), "{err}");
    }

    /// Minimal PCM16 WAV bytes (RIFF header) with an arbitrary declared
    /// sample rate — the fixture for the end-to-end hostile-header test.
    fn wav_bytes(sample_rate: u32, channels: u16) -> Vec<u8> {
        let data = vec![0u8; channels as usize * 2 * 8]; // 8 frames of silence
        let data_len = data.len() as u32;
        let block_align = channels * 2;
        let byte_rate = sample_rate * u32::from(block_align);
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes()); // PCM
        b.extend_from_slice(&channels.to_le_bytes());
        b.extend_from_slice(&sample_rate.to_le_bytes());
        b.extend_from_slice(&byte_rate.to_le_bytes());
        b.extend_from_slice(&block_align.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes()); // bits
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        b.extend_from_slice(&data);
        b
    }

    /// End-to-end: a crafted WAV header declaring an absurd sample rate is
    /// a CONTROLLED Decode error through the real decode path — never an
    /// allocation abort (the ring-sizing abort vector).
    #[test]
    fn hostile_sample_rate_header_is_a_controlled_error() {
        let dir = std::env::temp_dir().join(format!("op-param-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("bomb.wav");
        std::fs::write(&path, wav_bytes(1_000_000, 2)).expect("write wav");
        let result = decode_file(&path);
        let _ = std::fs::remove_dir_all(&dir);
        let err = result.expect_err("absurd header rate must fail controlled");
        assert!(
            err.to_string().contains("exceeds the supported maximum"),
            "controlled wording: {err}"
        );
    }

    /// Same class through the STREAMING open path (the ring-sizing vector).
    #[test]
    fn hostile_rate_fails_streaming_open_too() {
        let dir = std::env::temp_dir().join(format!("op-param-s-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("bomb.wav");
        std::fs::write(&path, wav_bytes(2_000_000, 2)).expect("write wav");
        let result = StreamingTrack::open(&path);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(result.is_err(), "streaming open must reject the header");
    }
}
