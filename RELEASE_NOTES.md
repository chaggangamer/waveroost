# Waveroost 0.1.0 — first release

A friendly music player for Windows. Play your own songs, make playlists,
find free music online, and watch your own videos — all on your computer.

## Highlights

- **Library** — point Waveroost at your music folders; it scans, indexes,
  and searches them. Remove tracks safely (the file always stays on your
  disk), restore removed tracks, manage library folders.
- **Playback** — full transport everywhere: Previous, Back 10 s, Play/Pause,
  Forward 10 s, Next, repeat (off / this video ×1 ×2 ×3 ×5 / whole list),
  shuffle. Starting playback from any list queues that list, so
  Next/Previous do something useful right away.
- **Playlists** — music and video playlists together, M3U import/export
  with a privacy-first format (no personal folder paths in shared files).
- **Discover** — find openly licensed music on Internet Archive, Openverse,
  and Wikimedia Commons. Listen streams right away; Download saves the
  track with its license shown. Genre chips, loading skeletons, retry.
- **YouTube links** — save links, watch in the app through YouTube's own
  player, or open them in your browser.
- **Own videos** — play your mp4/webm/m4v files; music and video never
  play at the same time.
- **Neubrutalism look** — bold borders, flat colors, hard shadows, keyboard
  focus rings everywhere, reduced-motion support.

## Status

**Windows desktop is the main, supported version.** The Android app is an
early alpha, made mainly as an experiment: it is debug-signed, not fully
finished, and not fully tested — it may have bugs, and background playback
may not work yet.

What was actually verified on one Android phone: installing and launching
the app, browsing the library and Discover, playing a Discover track, the
media notification (Prev / Pause / Next / Stop), and audio continuing
through Home and screen off. Everything else on Android is untested —
including swipe-from-recents, other devices, and long background sessions.

## Privacy

Everything stays on your computer. The only network traffic is the search
words you type in Discover (sent to the music catalogs) and the songs you
stream or download from them. No accounts, no telemetry, no ads.

About ads: Waveroost has no ads of its own. Your own files and Discover tracks play without ads. YouTube links play in YouTube's official player, so YouTube may show ads there, just like on its website. Waveroost does not block or skip them.

YouTube links play in the visible player inside Waveroost and pause when the app is hidden. For background play, use Open playlist on YouTube: it opens in YouTube, where background play needs YouTube Premium on phones. Your own files and Discover tracks can play in the background in Waveroost.

## Install

**Windows (main, supported):** download `Waveroost_0.1.0_x64-setup.exe`
(or the `.msi`) below and run it. Windows may show a warning because the
app is not signed yet — see the README for what that means. Verify with
`SHA256SUMS.txt` if you like.

**Android (experimental, sideload only, may have bugs):** the APK is
debug-signed and meant for testing. Sideload it manually if you want to
try the alpha; verify with `SHA256SUMS-apk.txt`.

## Known limitations

- No code signature yet (the blue Windows warning is expected).
- Discover only finds openly licensed music — commercial songs are not in
  these catalogs, on purpose.
- Opus files are not decoded yet.
- Windows is the supported platform; the Android APK is an experimental
  alpha (see Status above).

## For developers

See the README for build steps and the verification chain. The repository
history starts fresh at this release.
