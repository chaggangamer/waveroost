# PROPOSAL (not executed): splitting src-tauri/src/lib.rs

Status: proposal only — the owner asked for the plan, not the refactor.
lib.rs is ~5,100 lines mixing command definitions, protocol handlers,
state, and the app runner. The contract test
(`src/bridge/contract.test.ts`) parses `#[tauri::command]` definitions
from this file via a `?raw` import, so any split must keep the parser's
assumptions working (it reads exactly this path).

## Suggested module layout (one move per PR, chain green after each)

1. `state.rs` — `AppState`, `ScanState` + impls, safe-mode helpers.
   No commands move. Pure cut/paste with `pub(crate)` visibility.
2. `settings.rs` — `get_setting`/`set_setting`, the allowlist +
   `is_allowed_setting_value`, key constants. Command definitions stay
   discoverable by the contract test only if the parser follows `mod`
   files — so this step ALSO extends the contract test to glob
   `src-tauri/src/*.rs` (it already uses `import.meta.glob … ?raw`).
3. `video_protocol.rs` — `opvid` handler + its pure decision core and
   tests (the crate already keeps the pure core testable).
4. `links.rs` (shell side) — `link_*` commands + the canonical-URL
   builder + opener tests (opener rules stay in one file).
5. `library_cmds.rs` / `playback_cmds.rs` — the remaining command groups
   by domain, registration list stays in `lib.rs` `run()`.
6. `lib.rs` ends at ~300 lines: state wiring, plugin registration,
   `invoke_handler(generate_handler![…])`.

## Constraints

- Migrations 1–10 stay append-only in `op-db`; nothing here touches them.
- No behavior change: the commands' names, keys, and registration order
  are covered by the bridge contract test both ways.
- `catalog.rs` already demonstrates the target pattern (module + its own
  commands + tests).
- Do it AFTER the next live-check round so the diff base is stable.
