# ADR-001: Desktop Runtime & Audio Architecture

Status: **Accepted** (2026-10-30) — supersedes the "preferred hypothesis" in
charter §22. Evidence in [docs/RESEARCH.md](../RESEARCH.md); risks and
mitigations below are binding constraints on Phase 1–2 work.

---

## DECISION

Waveroost is built on **Tauri 2** with a **React + TypeScript** UI and a
**Rust core** that owns everything that matters: audio playback, file
scanning, metadata parsing, the SQLite database, and search.

Audio is decoded and played **entirely on the Rust side** (decoder:
Symphonia; output: rodio/cpal). The webview is used for UI rendering **only**
— it never plays audio. The webview `<audio>` element is explicitly rejected
as the playback path.

## CONTEXT

- Charter §22 required researching Tauri, Electron, and credible
  alternatives before treating any stack as final.
- V1 is local-first (charter §21): the audio stack must handle
  MP3/FLAC/AAC-M4A/OGG-Vorbis/Opus/WAV from local files with gapless and
  later crossfade/ReplayGain (FR-A2, FR-A9).
- Performance budgets (NFR-1/2) reward small, fast shells.

## EVIDENCE

1. **Footprint.** Widely-cited benchmarks put Tauri apps at ~2–10 MB binary
   and ~40–100 MB idle RAM vs Electron's ~50–100+ MB and ~200–300 MB
   (Tauri shares the OS webview instead of bundling Chromium per app).
   Sources: [Hacker News real-world comparison](https://news.ycombinator.com/item?id=32550267),
   Electron-vs-Tauri framework comparisons (see RESEARCH.md for full list).
2. **Webview audio is not a viable cross-platform playback path:**
   - Windows WebView2 (Chromium): FLAC/OGG/Opus work natively — but playback
     is attributed to "Microsoft Edge WebView2" in the volume mixer
     ([tauri#11113](https://github.com/tauri-apps/tauri/issues/11113)).
   - Linux WebKitGTK: media depends on system GStreamer plugins (AAC/MP3
     need "ugly"/libav packages), loading local audio through Tauri's custom
     protocol is broken ([tauri#3725](https://github.com/tauri-apps/tauri/issues/3725)),
     and developers report audio glitching; WebKit itself has no native
     OGG/Opus on macOS.
   - Conclusion reached independently of preference: **codec coverage and
     reliability differ per OS webview**; only native-side playback
     guarantees FR-A2 uniformly.
3. **The Rust audio stack is proven for this exact application shape:**
   - [Symphonia](https://github.com/pdeljanov/Symphonia) — pure-Rust safe
     decoders with **gapless playback support** (demuxer+decoder
     coordination), actively maintained.
   - rodio (on cpal) is the standard playback layer; multiple production
     music players combine Tauri 2 + React + Rust + rodio, e.g.
     [harmonia](https://github.com/bgh30539-code/harmonia) (gapless +
     ReplayGain + EQ), [lyra-music](https://github.com/twtrubiks/lyra-music)
     (gapless + resume),
     [RustMusic](https://github.com/LingyunStudio/RustMusic) (10-band EQ,
     WASAPI tagging). Our chosen stack is therefore demonstrated, not
     hypothetical.
4. **Testing reality (from the testing/packaging research note):** Electron
   wins E2E ergonomics (Playwright `_electron`); Tauri's gap is closed by
   WebdriverIO + `@wdio/tauri-service` (embedded provider) plus browser-mode
   renderer tests, at the price of Windows driver-version pinning chores.
   Net: manageable, not disqualifying.
5. **Update-channel security:** Tauri's updater plugin verifies Ed25519
   signatures **independent of OS code-signing** — a free, cryptographically
   verified update channel that does not depend on paid certificates;
   Electron's updater is only fully functional with paid signing (Windows
   SmartScreen/macOS notarization). Relevant to an open-source project with
   no budget (SECURITY.md §6).
6. **Security posture.** Tauri's default-deny IPC (explicit allow-listed
   commands) matches SECURITY.md §2's minimal-IPC requirement more directly
   than Electron's historically broader surface.

## ALTERNATIVES CONSIDERED & WHY REJECTED

| Alternative | Why rejected |
|---|---|
| **Electron + web audio** | Bundles Chromium (size/RAM); webview codec gaps remain on WebKit platforms anyway; fails the same webview-audio test as Tauri's webview. |
| **Electron + native audio (node native modules / Rust sidecar)** | Possible, but pays Electron's footprint *and* carries native-module build complexity per platform — worst of both worlds for this app. |
| **Fully native per platform (Swift/WinUI/GTK)** | Highest polish ceiling, but triples UI work and fails the cross-platform developer-velocity needs of a solo/small-team open-source project. |
| **Flutter desktop** | Same triple-work argument in one language, but desktop OS integration (SMTC/MPRIS, folder watching, media keys) and the local-audio ecosystem are younger; Dart/Rust FFI adds a seam we don't need. |
| **Qt/PySide** | Licensing complexity (LGPL/commercial), Python performance for 100k-track scans, and a UI stack that doesn't match the project's web-type tooling. |
| **Tauri + webview `<audio>`** | Directly contradicted by evidence item 2 — codec gaps and platform bugs would make FR-A2 unreliable. |

## RISKS & MITIGATIONS

1. **Linux WebKitGTK rendering/memory quirks** (incl.
   [tauri#5031](https://github.com/tauri-apps/tauri/issues/5031) multi-window
   memory). *Mitigation:* single-window app; conservative CSS; Linux tested
   from Phase 1, not retrofitted.
2. **Symphonia codec coverage for AAC/M4A and Opus** (supported but the
   newest parts of the crate). *Mitigation:* Phase 2 spike decodes all six
   FR-A2 formats before UI work; ER-1 error path exists regardless; FFmpeg
   remains a documented fallback if a format proves unreliable (revisit via
   ADR before adopting it — and note: shipping FFmpeg triggers the
   license/patent review now recorded in LEGAL_BOUNDARIES.md §3).
3. **Device-change recovery (FR-A8) on rodio/cpal.** *Mitigation:* explicit
   device-rebuild path in the player engine; dedicated integration test.
4. **IPC cost for position updates.** *Mitigation:* engine pushes state
   events at a fixed modest rate (not per animation frame); UI interpolates
   locally between events.
5. **Media-key/OS integration (FR-A7) plugin maturity on Tauri 2.**
   *Mitigation:* verify in the Phase 2 spike; the Player seam
   (ARCHITECTURE.md §2) keeps this replaceable per-platform.
6. **E2E driver friction (Windows msedgedriver must match the WebView2
   Evergreen runtime version, which auto-updates).** *Mitigation:* CI
   resolves the installed WebView2 version (registry key documented in the
   testing note) and auto-downloads the matching driver per run; the bulk of
   test coverage stays in Rust unit/property tests and browser-mode renderer
   tests that don't touch the driver layer at all.
7. **Test-only plugin in the production binary** (`tauri-plugin-wdio-webdriver`
   for the embedded E2E provider). *Mitigation:* compile behind a feature
   flag, never enabled in release builds; reviewed under SECURITY.md §4.

## REVERSIBILITY

Moderate and deliberate: ~all frontend code survives a runtime change
(React UI is shell-agnostic); the Player/Library/DB seams in
ARCHITECTURE.md are the designated swap points. The decision is cheapest to
revisit **now**, before Phase 1 code exists — which is why it is being made
at the end of Phase 0 with evidence.

## LICENSE STATUS

Tauri (Apache-2.0 with MIT portions), Electron (MIT), React (MIT) — verified
public knowledge; Tauri's Apache-2.0 status additionally confirmed by the
maintenance snapshot in the testing/packaging research note (2026-10-30).
Individual Rust crates (Symphonia, rodio, cpal, rusqlite, lofty) get their
licenses verified at adoption time under SECURITY.md §4, before the first
`Cargo.toml` commit.
