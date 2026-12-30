# Security Policy

## Supported versions

Waveroost is pre-1.0; only the latest `main` receives security fixes.

## Reporting a vulnerability

Please report security problems privately: open a GitHub security
advisory ("Report a vulnerability" on the repository's Security tab). If
that is impossible, contact the maintainer directly and allow up to 7
days for an initial response. Please do not open public issues for
security problems.

Include what you found, how to reproduce it, and the affected component
(WebView/frontend, Tauri IPC commands, Rust crates, packaging). We credit
reporters in the fix notes by default; say so if you prefer to remain
anonymous.

## What matters most here

Waveroost is a desktop app whose trust boundary is the Tauri IPC surface
between the webview and the Rust core. The full threat model and posture
live in [docs/SECURITY.md](docs/SECURITY.md) (strict CSP, minimal typed
IPC, local-only data, no telemetry). Areas of special interest:

- the typed IPC commands (`src-tauri/src/lib.rs`, `src/bridge/`) — input
  validation, path handling, error messages;
- the two network integrations and their origins: YouTube's official
  embedded player (ADR-004) and the Internet Archive catalog (ADR-003);
- the local media protocols (`opvid://`, `opart://`) and their
  confinement to app-owned directories;
- the SQLite migrations (append-only, never auto-wipe).

## Scope

Out of scope: the OS webview (WebView2) itself, third-party content
rendered inside YouTube's own player frame, and social engineering of the
machine's user.
