# Waveroost

A friendly music player for Windows. Play your own songs, make playlists,
find free music online, and watch your own videos — all on your computer.

![Waveroost Now Playing](docs/screenshots/now-playing.png)

| | |
| --- | --- |
| ![Library](docs/screenshots/library.png) | ![Now playing bar](docs/screenshots/mini-playing.png) |
| ![Demo](docs/screenshots/demo.gif) | |

(The images above are real screenshots taken from the app with synthetic
demo tracks — "Waveroost Demo" is a generated tone, not a recording.)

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

## 1. Get it

1. Go to the **Releases** page of this repository.
2. Download the installer from the latest release.
3. Double-click the installer and follow the steps.
4. If Windows shows a blue warning, read this: the app is new and does not
   have a paid signature yet. If you downloaded it from the official
   Releases page of this repository, click **More info**, then
   **Run anyway**. If the warning appears for a file from anywhere else,
   do not run it.
5. Windows "Smart App Control" may also block new apps. That is a Windows
   setting, not a Waveroost error — Windows explains how to review it.

## 2. Your first 5 minutes

1. Open Waveroost.
2. Click **Library**.
3. Click **Add music folder**.
4. Pick the folder where your songs live.
5. Wait while Waveroost reads them (big folders take a moment).
6. Click any song to play it.
7. Use the bar at the bottom: play, next, previous, repeat.

## 3. Make a playlist

1. Click **Playlists**.
2. Type a name and press Enter (or the create button).
3. Add songs to it from the Library.
4. Use the up/down arrows to change the order.

## 4. Find free music (Discover)

1. Click **Discover**.
2. Type a word like "jazz" or "lofi", or tap a genre chip.
3. **Listen** plays the song right away — it streams while it loads.
4. **Download** saves the song into your library, with its license shown.
5. Every song there is free to share: the artist chose an open license
   (CC0, CC BY, CC BY-SA, or Public Domain). Commercial songs are not in
   these catalogs — that is on purpose, not a bug.
6. Waveroost searches Internet Archive, Openverse, and Wikimedia Commons.
   Only the words you type are sent to those sites. Nothing else is sent
   anywhere.

## 5. Watch YouTube in the app

1. Click **Links**.
2. Paste a YouTube link and save it.
3. **Play here** shows the video inside Waveroost, using YouTube's own
   player. **Open on YouTube** hands it to your browser instead.

About ads: Waveroost has no ads of its own. Your own files and Discover tracks play without ads. YouTube links play in YouTube's official player, so YouTube may show ads there, just like on its website. Waveroost does not block or skip them.

YouTube links play in the visible player inside Waveroost and pause when the app is hidden. For background play, use Open playlist on YouTube: it opens in YouTube, where background play needs YouTube Premium on phones. Your own files and Discover tracks can play in the background in Waveroost.

## 6. Play your own videos

1. Click **Video**, then **Own videos**.
2. Add an mp4, webm, or m4v file from your computer.
3. It plays in the app; your music and the video never play at the same
   time (one pauses the other).

## 7. Import and export playlists

1. On the Playlists page, use **Export** to save a playlist as an `.m3u`
   file.
2. The file contains no private folders — paths are saved relative
   whenever possible.
3. **Import** reads an `.m3u` back and tells you exactly what happened:
   "12 added, 2 not found, 1 skipped".

## 8. Where your stuff lives

1. Everything — your library, playlists, saved links, settings, and
   downloads — stays on your computer, in your own user profile.
2. Waveroost sends nothing anywhere, except the search words you type in
   Discover (those go to the music catalogs it searches).
3. To remove all Waveroost data, delete the app's folder inside your
   Windows user profile (`%LOCALAPPDATA%`), or uninstall the app and then
   delete that folder.

## 9. If something goes wrong

- **No sound?** Check the output device picker in the app, and your
  system volume.
- **Library is empty?** Add a music folder, then wait for the scan to
  finish.
- **Discover is empty?** Check your internet connection, then press
  Retry. Openly licensed music only — commercial songs will never appear.
- **Video does not load?** Press "Try again" on the player, or use
  "Open on YouTube".

## 10. What Waveroost will never do

- It will never play or extract music from Spotify, YouTube streams, or
  any paid service.
- It will never hide, cover, or strip YouTube's player, ads, or branding.
- It will never send your files, your library, or your personal data
  anywhere.
- It will never add DRM circumvention of any kind.

## 11. For developers

1. Install Node.js and Rust (stable, MSVC toolchain).
2. `npm install`
3. `npm run tauri -- dev` runs the desktop app.
4. `npm test` runs the frontend tests; `cargo test --workspace -j 2
   --offline` runs the Rust tests.
5. The app reads `WAVEROOST_APP_DATA_DIR` (debug builds only) to redirect
   its data folder — set it to a folder under `%LOCALAPPDATA%` for test
   runs, never your real profile.

## 12. License and thanks

Waveroost is MIT licensed — see [LICENSE](LICENSE). Third-party licenses
and credits: [THIRD_PARTY.md](THIRD_PARTY.md). Thanks to the Internet
Archive, Openverse, Wikimedia Commons, and Jamendo for open music catalogs,
and to the Tauri, symphonia, and rodio projects.

## Known limitations

- No code signature yet (see the blue-warning note above).
- No global media keys (system media-key integration is not built yet).
- Discover only finds openly licensed music; some searches give few
  results because the license filter is strict, on purpose.
- Opus files are not decoded yet.
- The installer is Windows-only today.
