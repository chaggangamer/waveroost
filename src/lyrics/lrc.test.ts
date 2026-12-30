import { describe, expect, it } from 'vitest';

import { activeLineIndex, parseLrc, type LrcLine } from './lrc';

function timesOf(lines: LrcLine[]): number[] {
  return lines.map((line) => line.timeMs);
}

describe('parseLrc', () => {
  it('parses 2-digit millisecond precision', () => {
    const { lines } = parseLrc('[00:01.50]first\n[00:03.25]second\n');
    expect(lines).toEqual([
      { timeMs: 1500, text: 'first' },
      { timeMs: 3250, text: 'second' },
    ]);
  });

  it('parses 3-digit and 1-digit millisecond precision', () => {
    const { lines } = parseLrc('[00:01.123]a\n[00:02.5]b\n[00:03]c\n');
    expect(timesOf(lines)).toEqual([1123, 2500, 3000]);
  });

  it('accepts colon as the fraction separator', () => {
    const { lines } = parseLrc('[00:01:500]a\n');
    expect(timesOf(lines)).toEqual([1500]);
  });

  it('handles multiple timestamps on one line', () => {
    const { lines } = parseLrc('[00:01.00][01:45.30]chorus\n');
    expect(lines).toEqual([
      { timeMs: 1000, text: 'chorus' },
      { timeMs: 105_300, text: 'chorus' },
    ]);
  });

  it('reads metadata headers and applies the offset tag once', () => {
    const { lines, metadata } = parseLrc(
      '[ti:Song]\n[ar:Artist]\n[offset:+500]\n[00:01.00]a\n[00:02.00]b\n',
    );
    expect(metadata.ti).toBe('Song');
    expect(metadata.ar).toBe('Artist');
    expect(timesOf(lines)).toEqual([1500, 2500]);
  });

  it('applies a negative offset and clamps to zero', () => {
    const { lines } = parseLrc('[offset:-2000]\n[00:01.00]a\n[00:05.00]b\n');
    expect(timesOf(lines)).toEqual([0, 3000]);
  });

  it('uses the last offset tag when repeated', () => {
    const { lines } = parseLrc('[offset:+500]\n[offset:+1000]\n[00:01.00]a\n');
    expect(timesOf(lines)).toEqual([2000]);
  });

  it('keeps timestamped empty lines as instrumental gaps', () => {
    const { lines } = parseLrc('[00:01.00]verse\n[00:04.00]\n[00:08.00]outro\n');
    expect(lines[1]).toEqual({ timeMs: 4000, text: '' });
  });

  it('skips malformed and empty lines without throwing', () => {
    const { lines } = parseLrc(
      'garbage line\n[not a time]still garbage\n[00:99.99]bad seconds\n\n[00:01.00]kept\n',
    );
    expect(lines).toEqual([{ timeMs: 1000, text: 'kept' }]);
  });

  it('keeps bracketed lyric text that is not a tag', () => {
    const { lines } = parseLrc('[00:01.00]shout [loud] here\n');
    expect(lines[0]?.text).toBe('shout [loud] here');
  });

  it('parses Unicode and multilingual lyrics', () => {
    const { lines } = parseLrc(
      '[00:01.00]夜に駆ける\n[00:02.00]المطر على النافذة\n[00:03.00]Água de beber\n',
    );
    expect(lines[0]?.text).toBe('夜に駆ける');
    expect(lines[1]?.text).toBe('المطر على النافذة');
    expect(lines[2]?.text).toBe('Água de beber');
  });

  it('handles CRLF line endings and a UTF-8 BOM', () => {
    const { lines } = parseLrc('\uFEFF[00:01.00]a\r\n[00:02.00]b\r\n');
    expect(timesOf(lines)).toEqual([1000, 2000]);
  });

  it('sorts out-of-order lines stably', () => {
    const { lines } = parseLrc('[00:05.00]later\n[00:01.00]early\n[00:05.00]auto\n');
    expect(lines.map((line) => line.text)).toEqual(['early', 'later', 'auto']);
  });

  it('is bounded on hostile input', () => {
    const flood = Array.from({ length: 50_000 }, () => '[00:01.00]x').join('\n');
    const { lines } = parseLrc(flood);
    expect(lines.length).toBeLessThanOrEqual(20_000);
  });
});

describe('activeLineIndex', () => {
  const lines = parseLrc('[00:10.00]a\n[00:20.00]b\n[00:30.00]c\n').lines;

  it('returns -1 before the first line', () => {
    expect(activeLineIndex(lines, 0)).toBe(-1);
    expect(activeLineIndex(lines, 9_999)).toBe(-1);
  });

  it('activates exactly at a line start', () => {
    expect(activeLineIndex(lines, 10_000)).toBe(0);
    expect(activeLineIndex(lines, 20_000)).toBe(1);
  });

  it('holds the previous line through gaps', () => {
    expect(activeLineIndex(lines, 19_999)).toBe(0);
    expect(activeLineIndex(lines, 45_000)).toBe(2);
  });

  it('handles seek jumps in both directions', () => {
    expect(activeLineIndex(lines, 29_000)).toBe(1);
    expect(activeLineIndex(lines, 5_000)).toBe(-1);
    expect(activeLineIndex(lines, 30_000)).toBe(2);
  });

  it('is -1 for empty lyrics', () => {
    expect(activeLineIndex([], 1000)).toBe(-1);
  });
});

describe('MAX_LINES stamp cap', () => {
  it('caps entries even when ONE line carries thousands of stamps', () => {
    const stamps = Array.from({ length: 25000 }, () => '[00:01.000]').join('');
    const parsed = parseLrc(stamps + 'x');
    expect(parsed.lines.length).toBe(20000);
  });

  it('keeps normal files untouched by the cap', () => {
    const normal = Array.from(
      { length: 40 },
      (_, i) => `[00:${String(i).padStart(2, '0')}.000]line ${i}`,
    ).join('\n');
    expect(parseLrc(normal).lines.length).toBe(40);
  });
});
