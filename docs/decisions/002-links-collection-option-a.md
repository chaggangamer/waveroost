# ADR 002 — Links collection: external browser only (Option A)

Status: **ACCEPTED** (owner decision, 2026-11-17 — Phase 9 gates O1/O2)
Date: 2026-11-17

## Context

The Links collection (saved YouTube references, FR-K1..K4) needs a
playback/opening mechanism. Two options were evaluated:

- **Option A — external browser only.** Store and organize links
  locally; opening hands the canonical URL to the system browser through
  a validated shell command.
- **Option B — official embedded playback.** An iframe to the official
  YouTube embed inside the app webview.

Decision inputs (Phase 9 review, 2026-11-17):

- The production CSP has no `frame-src`, so an embed is blocked at
  runtime; allowing it would be a §2 CSP widening needing written
  justification — and contradicts §1's "no iframes to third-party pages"
  and §3's "zero network I/O in V1" (an embed transmits IP + video id,
  and cookies unless deferred, to Google on every play).
- Loading third-party content in the webview could not be runtime-
  verified in the current environment (Smart App Control blocks host
  launch), conflicting with the verification-before-commit convention.
- The project's charter is local-first; a storage-only collection with a
  browser handoff preserves every established security property.

## Decision

**Option A.** Links are storage-only (canonical URL + parsed 11-char
video id + user-typed title + date). Opening a link spawns the system
browser via `link_open_external`; the argument is exclusively the
re-canonicalized `https://www.youtube.com/watch?v=<11-char>` URL as a
single argv element (no shell, no shell plugin). No iframe, no embed, no
network I/O from the app. Enforceable rules: `LEGAL_BOUNDARIES §8`.
Product surface: the links requirement. Security record: `SECURITY.md §1`
(input classes 8–9) and `§2` deviations 4–6.

## Consequences

- The webview never loads third-party content; the CSP stays strict.
- In-app playback of saved links is intentionally absent; revisiting it
  is a separate, gated future decision (Option B) with its own CSP,
  threat-model, privacy-disclosure, and runtime-verification work.
- The manual-import policy (files importable without a registered
  library location) is recorded as an explicit owner decision pending
  ratification in the FR-L12 requirement / SECURITY §1.9 — not assumed.
- macOS uses `xdg-open` today (absent there); adding an `open` branch is
  a recorded follow-up, not part of this decision's scope.
