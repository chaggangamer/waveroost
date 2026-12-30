import { describe, expect, it } from 'vitest';
import bridgeSource from './index.ts?raw';

/**
 * IPC contract test (added after live-check finding 2026-12-12).
 *
 * Frontend tests mock `invoke`, so a mismatch between the argument keys the
 * bridge sends and the parameter names a Rust command declares used to pass
 * the whole suite and only fail in the real webview ("missing required key
 * id" for `link_video_id`). This test closes that gap by parsing the real
 * sources, both ways:
 *
 * - every `call(...)` in `src/bridge/index.ts` must target a command that
 *   exists and send exactly that command's non-injected parameters as
 *   camelCase keys (Tauri's default JS-side naming: the snake_case Rust
 *   parameter `after_id` is the JS key `afterId`);
 * - every `#[tauri::command]` must have a bridge caller.
 *
 * Parameters Tauri injects server-side (State, AppHandle, Window,
 * WebviewWindow, Page) are not part of the JS contract and are skipped. A
 * call or parameter shape this parser cannot read fails the test instead
 * of being skipped silently, so new syntax cannot sneak past the guard.
 *
 * The sources arrive as Vite raw imports (`?raw`), so the test needs no
 * Node APIs and stays inside the app's `vite/client` type world.
 */

interface RustCommand {
  where: string;
  keys: string[];
}

interface BridgeCall {
  command: string;
  keys: string[];
  line: number;
}

/** Split `text` on `separator` at nesting depth 0 only ( (), [], <> ). */
function splitTopLevel(text: string, separator: string): string[] {
  const parts: string[] = [];
  let depth = 0;
  let current = '';
  for (const ch of text) {
    if ('([{<'.includes(ch)) depth += 1;
    if (')]}>'.includes(ch)) depth -= 1;
    if (ch === separator && depth === 0) {
      parts.push(current);
      current = '';
    } else {
      current += ch;
    }
  }
  parts.push(current);
  return parts;
}

/** snake_case → the camelCase key Tauri expects from JS. */
function camelCase(name: string): string {
  return name.replace(/_([a-z0-9])/g, (_, c: string) => c.toUpperCase());
}

/** Parameters Tauri fills itself; the JS caller never sends these. */
const INJECTED_PARAM = /\b(State|AppHandle|Window|WebviewWindow|Page)\b/;

function parseRustCommands(
  files: ReadonlyArray<{ where: string; source: string }>,
): Map<string, RustCommand> {
  const commands = new Map<string, RustCommand>();
  for (const { where, source } of files) {
    let at = source.indexOf('#[tauri::command]');
    while (at !== -1) {
      const line = source.slice(0, at).split('\n').length;
      const fnAt = source.indexOf('fn ', at);
      const nameMatch = fnAt === -1 ? null : source.slice(fnAt + 3).match(/^[A-Za-z0-9_]+/);
      if (nameMatch === null) {
        throw new Error(`cannot read the command name after #[tauri::command] in ${where}:${line}`);
      }
      const name = nameMatch[0];
      const open = source.indexOf('(', fnAt);
      let depth = 0;
      let close = open;
      for (; close < source.length; close += 1) {
        if (source[close] === '(') depth += 1;
        else if (source[close] === ')') {
          depth -= 1;
          if (depth === 0) break;
        }
      }
      const keys: string[] = [];
      for (const raw of splitTopLevel(source.slice(open + 1, close), ',')) {
        const param = raw.trim();
        if (param === '') continue;
        const colon = param.indexOf(':');
        if (colon === -1) {
          throw new Error(`cannot read parameter "${param}" of ${name} in ${where}:${line}`);
        }
        const paramName = param.slice(0, colon).trim();
        const paramType = param.slice(colon + 1).trim();
        if (!INJECTED_PARAM.test(paramType)) {
          keys.push(camelCase(paramName));
        }
      }
      if (commands.has(name)) {
        throw new Error(`command ${name} is defined twice`);
      }
      commands.set(name, { where: `${where}:${line}`, keys });
      at = source.indexOf('#[tauri::command]', at + 20);
    }
  }
  return commands;
}

/** One `call<...>('name', { keys })` per line in the bridge; anything the
 *  pattern cannot read must fail loudly (checked via the token count). */
const CALL_PATTERN = /\bcall\b(?:<[^()]*>)?\(\s*'([a-z0-9_]+)'\s*(?:,\s*(\{[^}]*\}))?\s*\)/g;
const CALL_TOKEN = /\bcall\b[<(]/;

function parseBridgeCalls(source: string): BridgeCall[] {
  const calls: BridgeCall[] = [];
  const lines = source.split('\n');
  lines.forEach((text, index) => {
    if (text.includes('function call')) return; // the helper's own definition
    const tokens = (text.match(CALL_TOKEN) ?? []).length;
    if (tokens === 0) return;
    CALL_PATTERN.lastIndex = 0;
    const matches = [...text.matchAll(CALL_PATTERN)];
    if (matches.length !== tokens) {
      throw new Error(`cannot read ${tokens} bridge call(s) on line ${index + 1}: ${text.trim()}`);
    }
    for (const match of matches) {
      const body = match[2];
      const keys =
        body === undefined
          ? []
          : splitTopLevel(body.slice(1, -1), ',').map((part) => {
              const key = part.trim().match(/^([A-Za-z_$][\w$]*)\s*(?::|$)/);
              const value = key === null ? undefined : key[1];
              if (value === undefined) {
                throw new Error(`cannot read bridge argument "${part.trim()}" on line ${index + 1}`);
              }
              return value;
            });
      const command = match[1];
      if (command === undefined) {
        throw new Error(`cannot read a bridge command name on line ${index + 1}`);
      }
      calls.push({ command, keys, line: index + 1 });
    }
  });
  return calls;
}

const rustFiles: Array<{ where: string; source: string }> = Object.entries(
  import.meta.glob<string>('../../src-tauri/src/**/*.rs', {
    query: '?raw',
    import: 'default',
    eager: true,
  }),
).map(([key, source]) => ({
  // Keys are relative to this file ('../../src-tauri/src/lib.rs').
  where: key.replace(/^(\.\.\/)+/, ''),
  source,
}));

const rustCommands = parseRustCommands(rustFiles);
const bridgeCalls = parseBridgeCalls(bridgeSource);

describe('IPC contract: Rust commands ↔ bridge arguments', () => {
  it('parses a realistic number of commands on both sides', () => {
    expect(rustFiles.length).toBeGreaterThan(0);
    expect(rustCommands.size).toBeGreaterThan(50);
    expect(bridgeCalls.length).toBeGreaterThan(50);
  });

  it('every bridge call sends exactly the keys its Rust command declares', () => {
    const problems: string[] = [];
    for (const call of bridgeCalls) {
      const definition = rustCommands.get(call.command);
      if (definition === undefined) {
        problems.push(`bridge line ${call.line}: '${call.command}' matches no #[tauri::command]`);
        continue;
      }
      const expected = [...definition.keys].sort().join(', ');
      const actual = [...call.keys].sort().join(', ');
      if (expected !== actual) {
        problems.push(
          `bridge line ${call.line}: '${call.command}' — Rust (${definition.where}) expects [${expected}], bridge sends [${actual}]`,
        );
      }
    }
    expect(problems).toEqual([]);
  });

  it('every Rust command has a bridge caller', () => {
    const called = new Set(bridgeCalls.map((call) => call.command));
    const missing = [...rustCommands.keys()].filter((name) => !called.has(name));
    expect(missing).toEqual([]);
  });
});
