# Audio fixture manifest — Phase 2 spike

All fixtures are **synthetic, ffmpeg 9.0-generated, legally safe** (sine tones,
no copyrighted material). Deterministic regeneration via the exact commands
below. Duration 2 s each unless noted.

| File | Codec | Container | Rate | Ch | Duration | Generation command |
|---|---|---|---|---|---|---|
| `tone_a.mp3` | MP3 (libmp3lame) | MP3 (ID3v2.3) | 44100 | 1 | 2.0 s | `ffmpeg -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=2" -c:a libmp3lame -b:a 128k -id3v2_version 3 -metadata title="Spike Tone A" -metadata artist="Waveroost Fixtures" tone_a.mp3` |
| `tone_b.mp3` | MP3 | MP3 | 44100 | 1 | 2.0 s | same, frequency 442, no tags |
| `tone.flac` | FLAC | FLAC | 44100 | 1 | 2.0 s | `ffmpeg -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=2" -c:a flac tone.flac` |
| `tone.m4a` | AAC-LC | MP4/M4A | 44100 | 1 | 2.0 s | `ffmpeg -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=2" -c:a aac -b:a 128k tone.m4a` |
| `tone.ogg` | Vorbis | OGG | 44100 | 1 | 2.0 s | `ffmpeg -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=2" -c:a libvorbis -q:a 4 tone.ogg` |
| `tone.opus` | Opus | OGG/Opus | 48000 | 1 | 2.0 s | `ffmpeg -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=2" -c:a libopus -b:a 96k tone.opus` |
| `tone.wav` | PCM S16LE | WAV | 44100 | 1 | 2.0 s | `ffmpeg -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=2" -c:a pcm_s16le tone.wav` |
| `gapless_reference.wav` | PCM S16LE | WAV | 44100 | 1 | 4.0 s | same, 4 s — continuous tone; the derived halves must reconstruct it |
| `corrupt_trunc.mp3/flac/m4a/ogg` | — | truncated valid streams | — | — | ~0.5 s | `ffmpeg -i <f> -c copy -t 0.5 corrupt_trunc.*` |
| `corrupt.mp3` | — | head-cut MP3 | — | — | — | `head -c 30000 tone.mp3 > corrupt.mp3` |

## Tagged metadata fixtures (Phase 3 scan→ingest)

| File | Purpose | Generation command |
|---|---|---|
| `tagged_unicode.mp3` | ID3v2.3, Unicode/emoji/diacritics tags | `ffmpeg -f lavfi -i "sine=frequency=440:duration=2:sample_rate=44100" -acodec libmp3lame -b:a 128k -id3v2_version 3 -metadata title="Café Ünïcode ♥" -metadata artist="Aurora Nord" -metadata album="Nordlys" -metadata album_artist="Aurora Nord" -metadata track="3" -metadata disc="1" -metadata date="2020" -metadata genre="Electronic" tagged_unicode.mp3` |
| `tagged_unicode.flac` | Vorbis comments | same audio (flac encoder), title "Fjord", track 2, genre "Ambient" |
| `tagged_unicode.m4a` | MP4/iTunes atoms, CJK tag text | same audio (aac encoder), title "M4A タグ", track 4 |
| `tagged_no_tags.mp3` | zero-tag file (fallback policy input) | `ffmpeg -f lavfi -i "sine=frequency=660:duration=2:sample_rate=44100" -acodec libmp3lame -b:a 128k tagged_no_tags.mp3` |
| `multi_artist.mp3` | multi-artist credits + compilation flag | same audio, artist `Aurora Nord; Koda West feat. Studio Choir`, album_artist `Various Artists`, `compilation=1` |

## Gapless pair

Split the 4 s reference into halves with
`ffmpeg -i gapless_reference.wav -f segment -segment_time 2 gapless_%0d.wav`
(kept unsplit so the pair is derived, never hand-tuned).

## Regeneration

Every fixture is one ffmpeg command from the table; no fixture is hand-edited.
