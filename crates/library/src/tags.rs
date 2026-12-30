//! Metadata parsing (V1 plan §9 stage 3) behind the [`TagSource`] seam.
//! The current implementation reads tags + container facts through the
//! already-approved symphonia dependency; the reviewed lofty upgrade
//! (richer multi-value credits, artwork bytes, hostile-file ParseOptions
//! budgets) swaps this impl without touching ingest/scan.

use std::fs::File;
use std::io::{Seek, SeekFrom};
use std::path::Path;

use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataOptions, StandardTag};
use symphonia::core::units::TimeBase;

/// Embedded artwork as extracted (raw bytes + declared MIME hint — the
/// hint is NEVER trusted for decoding; the artwork module sniffs bytes).
#[derive(Debug, Clone)]
pub struct Artwork {
    pub media_type: Option<String>,
    pub data: Vec<u8>,
}

/// Tags as parsed, pre-normalization (no fallbacks applied here).
#[derive(Debug, Default, Clone)]
pub struct TagData {
    /// Front cover if present, else the first visual (artwork
    /// pipeline); bytes over the 8 MiB extraction cap are skipped.
    pub artwork: Option<Artwork>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_no: Option<u64>,
    pub disc_no: Option<u64>,
    pub year: Option<i64>,
    pub genre: Option<String>,
    pub compilation: bool,
}

/// Audio facts from the container (never from tag text).
#[derive(Debug, Default, Clone)]
pub struct AudioFacts {
    pub sample_rate: Option<u32>,
    pub channels: Option<usize>,
    /// Track duration in seconds when the container provides it (symphonia
    /// `Track::duration` × `time_base`). Absent for header-less raw MP3 —
    /// see `SymphoniaTags::duration_by_demux` for the exact fallback.
    pub duration_sec: Option<f64>,
}

pub type TagResult = std::result::Result<(TagData, AudioFacts), SymphoniaError>;

/// Source of truth for per-file tags + container facts. One open per file
/// (V1 plan §9); implementations must be panic-free on hostile input.
pub trait TagSource {
    fn read(&self, path: &Path) -> TagResult;
}

/// symphonia-backed implementation (already-approved dependency).
pub struct SymphoniaTags;

impl TagSource for SymphoniaTags {
    fn read(&self, path: &Path) -> TagResult {
        let mut file = File::open(path)?;
        // SA-001 mitigation: a leading ID3v2 tag claiming > 32 MiB is
        // skipped before the probe, so the upstream unbounded frame-body
        // allocation cannot run for that file (its tags are dropped —
        // deterministic fallbacks apply downstream). See id3v2_guard docs.
        let id3v2_skip = crate::id3v2_guard::leading_id3v2_skip_from(&mut file);
        file.seek(SeekFrom::Start(0))?;
        let mut mss = MediaSourceStream::new(Box::new(file), Default::default());
        if let Some(offset) = id3v2_skip {
            mss.seek(SeekFrom::Start(offset))?;
        }
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let mut format = symphonia::default::get_probe().probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )?;

        // Copy the container facts out of the format reader FIRST: the
        // metadata accessor takes `&mut`, so no track/audio borrow may be
        // alive when it is called (format is mutably borrowed there).
        let (sample_rate, channels, time_base, duration_units) = {
            let track = format
                .default_track(TrackType::Audio)
                .ok_or(SymphoniaError::Unsupported("no audio track"))?;
            let audio = track
                .codec_params
                .as_ref()
                .ok_or(SymphoniaError::Unsupported("codec parameters missing"))?
                .audio()
                .ok_or(SymphoniaError::Unsupported("not an audio codec"))?;
            (
                audio.sample_rate,
                audio.channels.as_ref().map(|c| c.count()),
                track.time_base,
                track.duration.map(|d| d.get()),
            )
        };

        let mut tags = TagData::default();
        // Media-level tags carry the vast majority of metadata (symphonia
        // docs); per-track revisions are read in a later slice if a format
        // proves to need them.
        if let Some(rev) = format.metadata().current() {
            for tag in &rev.media.tags {
                let Some(std_tag) = &tag.std else { continue };
                match std_tag {
                    StandardTag::TrackTitle(s) => tags.title = Some(s.to_string()),
                    StandardTag::Album(s) => tags.album = Some(s.to_string()),
                    StandardTag::Artist(s) => tags.artist = Some(s.to_string()),
                    StandardTag::AlbumArtist(s) => tags.album_artist = Some(s.to_string()),
                    StandardTag::Genre(s) => tags.genre = Some(s.to_string()),
                    StandardTag::TrackNumber(n) => tags.track_no = Some(*n),
                    StandardTag::DiscNumber(n) => tags.disc_no = Some(*n),
                    StandardTag::CompilationFlag(b) => tags.compilation = *b,
                    StandardTag::ReleaseYear(y) => tags.year = Some(i64::from(*y)),
                    StandardTag::ReleaseDate(d) if tags.year.is_none() => {
                        tags.year = year_prefix(d);
                    }
                    _ => {}
                }
            }
        }

        // Embedded artwork extraction: front cover preferred.
        // The declared media_type is a hint only. The byte cap bounds
        // memory at parse time; decode-time limits live in artwork.rs.
        const MAX_ART_BYTES: usize = 8 * 1024 * 1024;
        tags.artwork = if let Some(rev) = format.metadata().current() {
            let pick = rev
                .media
                .visuals
                .iter()
                .find(|v| {
                    matches!(
                        v.usage,
                        Some(symphonia::core::meta::StandardVisualKey::FrontCover)
                    )
                })
                .or_else(|| rev.media.visuals.first());
            pick.and_then(|v| {
                if v.data.len() <= MAX_ART_BYTES && !v.data.is_empty() {
                    Some(Artwork {
                        media_type: v.media_type.clone(),
                        data: v.data.to_vec(),
                    })
                } else {
                    None // over cap or empty: deterministic skip
                }
            })
        } else {
            None
        };

        let duration_sec = match (time_base, duration_units) {
            (Some(tb), Some(dur)) => duration_secs(tb, dur),
            _ => None,
        };
        Ok((
            tags,
            AudioFacts {
                sample_rate,
                channels,
                duration_sec,
            },
        ))
    }
}

/// `ffmpeg -metadata date=` and friends often land in a free-form date tag;
/// the leading 4-digit year is the deterministic extraction.
fn year_prefix(text: &str) -> Option<i64> {
    let digits: String = text.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() == 4 {
        digits.parse().ok()
    } else {
        None
    }
}

fn duration_secs(tb: TimeBase, dur_units: u64) -> Option<f64> {
    tb.calc_duration(symphonia::core::units::Duration::from(dur_units))
        .map(|t| t.as_secs_f64())
}

impl SymphoniaTags {
    /// Exact duration fallback for containers that do not advertise it
    /// (e.g. raw MP3 without Xing/VBRI): demux the whole track and sum
    /// packet durations in timebase units. Demux-only — no PCM decode, no
    /// sample buffering (ARCHITECTURE.md §4 "exact on demand" note).
    pub fn duration_by_demux(path: &Path) -> std::result::Result<Option<f64>, SymphoniaError> {
        let mut file = File::open(path)?;
        // Same SA-001 guard as `read` — this path probes the same tag data.
        let id3v2_skip = crate::id3v2_guard::leading_id3v2_skip_from(&mut file);
        file.seek(SeekFrom::Start(0))?;
        let mut mss = MediaSourceStream::new(Box::new(file), Default::default());
        if let Some(offset) = id3v2_skip {
            mss.seek(SeekFrom::Start(offset))?;
        }
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let mut format = symphonia::default::get_probe().probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )?;
        let Some(track) = format.default_track(TrackType::Audio) else {
            return Ok(None);
        };
        let Some(tb) = track.time_base else {
            return Ok(None);
        };
        let track_id = track.id;
        let mut total: u64 = 0;
        loop {
            match format.next_packet() {
                Ok(Some(packet)) => {
                    if packet.track_id == track_id {
                        total = total.saturating_add(packet.dur.get());
                    }
                }
                Ok(None) => break,
                Err(SymphoniaError::DecodeError(_)) => continue, // skip bad packet
                Err(SymphoniaError::IoError(ref e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    break; // tolerated end-of-stream
                }
                Err(e) => return Err(e),
            }
        }
        if total == 0 {
            return Ok(None);
        }
        Ok(duration_secs(tb, total))
    }
}
