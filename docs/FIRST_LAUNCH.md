# Waveroost — installation & first launch

Waveroost is a local-first desktop music player for Windows: your
files stay on your machine, there is no account, no telemetry and no
network access.

## Install (Windows x64)

1. Run `Waveroost_0.1.0_x64-setup.exe` (NSIS installer).
2. Because the build is **unsigned**, Windows may show a SmartScreen or
   "Windows protected your PC" prompt: choose *More info → Run
   anyway*. If **Smart App Control** is ON it may block the
   installation entirely — SAC has no allow-list; this is reported,
   never bypassed (see the delivery report for your options).
3. Follow the installer (default install under *Program Files* is
   standard).

Manual alternative: the raw portable exe
(`waveroost.exe`) can be run directly from any folder.

## Where your data lives

| Item | Location |
|---|---|
| Library database (SQLite, WAL) | `%APPDATA%\Waveroost\` |
| Artwork cache | `%APPDATA%\Waveroost\` |
| Settings (scan roots, queue) | `%APPDATA%\Waveroost\` |

Nothing is written outside this folder (plus your music folders, read
only).

## First launch

1. **Add music** — pick a folder in the library panel; Waveroost scans
   it recursively and indexes metadata (title/artist/album/artwork)
   without moving or modifying your files.
2. **Browse & search** — the library view lists everything imported;
   the search box filters as you type. Large libraries page in
   progressively.
3. **Play** — click a row (or *play later* to append to the queue).
   The transport panel controls play/pause, previous/next, seek,
   volume.
4. **Queue** — reorder within the queue, clear it (the current track
   keeps playing); the queue persists across restarts.

## If something goes wrong

- **"Audio output error"** appears when the output device dies
  (unplugged headphones, monitor audio switch): press **Rebuild audio
  output** in the transport panel; playback state is recovered on the
  new device.
- A corrupt/unsupported file is skipped with a logged error — it never
  takes the player down.
- Safe mode: if the database fails a migration integrity check, the
  app starts in ER-4 safe mode and tells you instead of guessing.

## Known limitations (v0.1.0)

- Opus decoding is not available (no released pure-Rust decoder at
  decision time — recorded decision, ADR-001 gate).
- Gapless playback / crossfade / ReplayGain are the next phase (FR-A9),
  not in this build.
- Windows launch is subject to Smart App Control policy for unsigned
  software.
