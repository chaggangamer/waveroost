/**
 * LRC parser — deterministic, bounded, dependency-free (Batch B).
 *
 * Supports: multiple timestamps per line, fractional seconds at 1–3 digit
 * millisecond precision, the `[offset:+ms]` tag, metadata headers
 * (`[ar:]`, `[ti:]`, `[al:]`, …), timestamped empty-text lines kept as
 * instrumental markers, and arbitrary Unicode text. Malformed lines are
 * skipped silently — parsing never throws.
 *
 * Bounds: at most MAX_LINES entries are collected (then parsing stops),
 * so even a hostile file terminates deterministically.
 */

export interface LrcLine {
  /** Start time in milliseconds, clamped to ≥ 0 after offset application. */
  timeMs: number;
  /** Line text; empty string marks an instrumental gap. */
  text: string;
}

export interface ParsedLrc {
  /** Chronological, stable-ordered lyric lines. */
  lines: LrcLine[];
  /** Metadata headers (ar/ti/al/by/…); the `offset` tag is NOT here — it
   *  is applied to the timestamps directly. */
  metadata: Record<string, string>;
}

/** Deterministic cap: entries stop at MAX_LINES regardless of how they are
 *  distributed across lines (one physical line may carry thousands
 *  of `[mm:ss]` stamps, and each stamp became its own rendered entry — a
 *  single line could blow far past the cap and freeze the view). */
const MAX_LINES = 20000;

/** Inner text of a timestamp tag — `[mm:ss]`, `[mm:ss.x]`, `[mm:ss.xx]`,
 *  `[mm:ss.xxx]`, with `.` or `:` before the fraction. Hours are not part
 *  of the LRC format. */
const TIME_TAG = /^(\d{1,3}):(\d{1,2})(?:[.:](\d{1,3}))?$/;

/** Inner text of a metadata header — `key: value` (e.g. `ti:Song`). */
const META_TAG = /^([A-Za-z][A-Za-z0-9_#]*)\s*:\s*(.*)$/;

function fractionToMs(fraction: string | undefined): number {
  if (fraction === undefined || fraction.length === 0) return 0;
  // 1 digit = tenths, 2 = hundredths, 3 = milliseconds — scale, never pad.
  const value = Number.parseInt(fraction, 10);
  const scale = 10 ** (3 - fraction.length);
  return value * scale;
}

function parseTimeTag(inner: string): number | null {
  const match = TIME_TAG.exec(inner);
  if (match === null) return null;
  const minutes = Number.parseInt(match[1] ?? '0', 10);
  const seconds = Number.parseInt(match[2] ?? '0', 10);
  const ms = fractionToMs(match[3]);
  if (seconds > 59) return null;
  return minutes * 60_000 + seconds * 1000 + ms;
}

/** Parse raw LRC text into sorted, offset-applied lines + metadata. */
export function parseLrc(raw: string): ParsedLrc {
  const lines: LrcLine[] = [];
  const metadata: Record<string, string> = {};
  let offsetMs = 0;
  // Strip a UTF-8 BOM; normalize CRLF for line splitting.
  const text = raw.startsWith('\uFEFF') ? raw.slice(1) : raw;

  for (const rawLine of text.split(/\r\n|\n|\r/)) {
    if (lines.length >= MAX_LINES) break;
    const line = rawLine.trim();
    if (line.length === 0) continue;

    // Consume every leading [tag]; the remainder is the lyric text.
    let rest = line;
    const stamps: number[] = [];
    while (rest.startsWith('[')) {
      const closing = rest.indexOf(']');
      if (closing < 0) break;
      const inner = rest.slice(1, closing);
      const time = parseTimeTag(inner);
      if (time !== null) {
        stamps.push(time);
        rest = rest.slice(closing + 1);
        continue;
      }
      const meta = META_TAG.exec(inner);
      if (meta !== null) {
        const key = (meta[1] ?? '').toLowerCase();
        const value = (meta[2] ?? '').trim();
        metadata[key] = value;
        if (key === 'offset') {
          const parsed = Number.parseInt(value, 10);
          // Last offset tag wins (standard reader behavior).
          if (Number.isFinite(parsed)) offsetMs = parsed;
        }
        rest = rest.slice(closing + 1);
        continue;
      }
      // Unknown tag without a colon (e.g. `[uncategorized]`): stop
      // consuming tags — treat the rest of the line as lyric text so
      // bracketed lyrics survive.
      break;
    }

    if (stamps.length === 0) continue; // no timestamps → nothing to sync
    const lyricText = rest.trim();
    for (const stamp of stamps) {
      if (lines.length >= MAX_LINES) break;
      lines.push({ timeMs: stamp, text: lyricText });
    }
  }

  // Apply the offset once to every stamp, clamped to ≥ 0, then sort
  // stably (equal timestamps keep source order).
  const adjusted = lines.map((entry) => ({
    ...entry,
    timeMs: Math.max(0, entry.timeMs + offsetMs),
  }));
  adjusted.sort((a, b) => a.timeMs - b.timeMs);
  return { lines: adjusted, metadata };
}

/**
 * Index of the line active at `positionMs`: the LAST line whose start is
 * at or before the position. -1 before the first line (no active lyric).
 * Binary search — O(log n), allocation-free.
 */
export function activeLineIndex(lines: LrcLine[], positionMs: number): number {
  if (lines.length === 0 || positionMs < lines[0]!.timeMs) return -1;
  let lo = 0;
  let hi = lines.length - 1;
  let result = 0;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (lines[mid]!.timeMs <= positionMs) {
      result = mid;
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }
  return result;
}
