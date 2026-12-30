# ADR-004: In-app YouTube through the official embedded player

Status: **Accepted** (owner approval, 2026-12-12). Supersedes the
"open in the browser only" part of ADR-002. Everything else in
[LEGAL_BOUNDARIES](../LEGAL_BOUNDARIES.md) still applies.

## Goal

Let a saved YouTube link play inside the app, using YouTube's own
IFrame Player, without the app ever extracting media and without giving
the webview any wider access than that one player needs.

## Compliance rules

These are conditions of use, not preferences.

1. **Official player only.** Playback happens in YouTube's IFrame Player
   (privacy-enhanced host `www.youtube-nocookie.com`). No audio or video
   extraction, downloading, `yt-dlp`, scraping, stream-URL tricks, or
   third-party clients.
2. **The player is always visible while it plays.** At least 200 x 200,
   laid out at 16:9. It is never hidden, overlaid, or sized out of view,
   and there is no audio-only mode with a hidden player. Leaving the Video
   panel destroys the player; nothing plays in the background.
3. **Nothing is removed from the player.** Ads, branding and controls are
   shown as YouTube provides them.
4. **No API key.** The YouTube Data API is not used. Titles stay as the
   user entered them; no metadata is fetched.
5. **Only a validated id reaches the frame.** The webview builds the
   embed URL from an 11-character video id returned by the Rust command
   `link_video_id`, which re-checks the stored row. `link_list` blanks out
   any malformed id. The frontend validates the shape again before use.
6. **Separate from local audio.** Videos are not in the library, queue,
   gapless chain, EQ or lyrics. Starting local playback pauses the video,
   and starting the video pauses local playback, so the two are never
   audible at once.
7. **"Open on YouTube" stays** as the fallback whenever the embed cannot
   play.

## Content Security Policy change

Both the production and the development policy gain exactly this:

| Directive | Added origin | Why |
| --- | --- | --- |
| `script-src` | `https://www.youtube.com` | Loads `https://www.youtube.com/iframe_api`, which then loads `https://www.youtube.com/s/player/<id>/www-widgetapi.vflset/www-widgetapi.js` |
| `frame-src` (new directive) | `https://www.youtube-nocookie.com` | The player frame |

Nothing else changes. `img-src` is unchanged because the panel shows no
thumbnails (no `i.ytimg.com`). `connect-src` is unchanged because the
widget talks to its frame with `postMessage`. The Tauri capability file
is unchanged: it is scoped to the local main window, so the YouTube frame
has no access to the app's IPC.

The widget script builds the frame URL from the `host` in `YTConfig`. The
app sets that to `https://www.youtube-nocookie.com` before creating the
player, so the frame can only point at the origin the CSP allows.

## What was verified, and how

Checked on 2026-12-12.

From the official developer documentation
([IFrame Player API reference](https://developers.google.com/youtube/iframe_api_reference),
[player parameters](https://developers.google.com/youtube/player_parameters)):

- The API script URL is `https://www.youtube.com/iframe_api`.
- `origin`, `enablejsapi`, `playsinline`, `rel` and `widget_referrer` are
  documented parameters. `rel=0` limits related videos to the same
  channel; it no longer turns them off.
- The documented `onError` values are 2, 5, 100, 101, 150 and 153.
- Attaching the API to an iframe you create yourself is documented; its
  `src` must carry `enablejsapi=1`.

From the shipped scripts, fetched directly (this is an observation, not
documentation, and can change without notice):

- `iframe_api` loads one further script, from `https://www.youtube.com`.
- The widget script names only `www.youtube.com`, injects no further
  scripts, reads `host` from `window.YTConfig`, and derives `origin` from
  the host page's own location.

Against YouTube's live widget, on 2026-12-12 (Chromium driven by
Playwright; the app's own modules were bundled from the committed sources
and run on a synthetic page served with the exact CSP of each origin —
this is not the Tauri WebView2 window, and audio was muted in
automation):

- On both webview origins, `http://tauri.localhost` with the production
  CSP and `http://localhost:1420` with the development CSP, the player
  reaches ready in under a second (852 ms / 711 ms) and the frame stays
  on `www.youtube-nocookie.com` at 640x360. No error 153 and no other
  player error. Options (a), valid `origin` and `widget_referrer` plus
  the privacy-enhanced host, and (b), `referrerPolicy=
  "strict-origin-when-cross-origin"` on the iframe, were sufficient.
  Option (c), a localhost page hosting the embed, was not needed.
- `playVideo()` reaches the playing state with playback time advancing;
  `videoGate.pauseActive()` pauses it (state 2) — the mutual-exclusion
  path works with the real widget's events.
- Destroying the player on panel close removes the frame's browsing
  context (browser frame count 2 → 1, no iframes left in the document),
  so nothing keeps playing out of sight.
- With the widget's second script blocked, the loader rejects after the
  15 s time limit, which the panel maps to its "did not load" message
  and the "Open on YouTube" fallback.
- Two widget behaviours observed live and now encoded in tests:
  `iframe_api`'s `load` event fires while only a stub exists (`YT.Player`
  arrives with the second script — hence the `YT.ready` wait), and the
  callbacks pass the value as `{ data: <number> }`, not a bare number.

## Not verified

- **WebView2 itself.** Everything above ran in Chromium through
  Playwright, not in the app's WebView2 window. Whether WebView2 passes
  the app's Play button through as a user gesture inside the cross-origin
  frame, and how WebView2's autoplay policy treats the embed, is settled
  by the owner's live check with the disposable profile (checkpoint,
  2026-12-12).
- **`www.youtube-nocookie.com` as an embed host** is still not described
  in the two developer pages above. It was confirmed in the shipped
  widget script and observed live (the frame lands on that host), but it
  is an undocumented value YouTube may change.
- **Error code 152** is not in the official list. It is handled with its
  own message in case YouTube reports it.
- **Real audible overlap.** The pause-each-other logic is unit-tested and
  exercised against the live widget, but "never two audios at once" with
  actual audio hardware is part of the owner's live check.

## Rejected alternatives

- **Any extraction or download of YouTube media** — forbidden by
  LEGAL_BOUNDARIES §2. Permanent reject.
- **Loading the plain `www.youtube.com` frame as well "just in case"** —
  widens the CSP beyond what is needed.
- **A localhost page hosting the embed** to get around a rejected origin
  — not needed: the embed loads and plays from both webview origins under
  the exact CSPs (verified above). It stays rejected unless the owner's
  live check in WebView2 shows otherwise.

## Consequences

- The webview now loads one third-party script and one third-party
  frame. This is the single recorded exception to "no remote content in
  the app surface" (SECURITY §2).
- YouTube sees the app's IP address, the video requested, and the embed
  origin. This is inherent to using YouTube's player and is stated in the
  privacy notes.
- YouTube can change its scripts and rules at any time; the CSP origins
  and the error handling may need to follow.
- A silent player is not waited on forever: the script load gives up
  after 15 s, and a player that constructs but never signals ready or
  error is given up on after 20 s (owner-set), landing on the failure
  state with the "Open on YouTube" fallback.
