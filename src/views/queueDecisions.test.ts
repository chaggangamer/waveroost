import { describe, expect, it } from 'vitest';
import {
  endedDecision,
  endedWithRepeat,
  nextDecision,
  nextDisabledReason,
  nextEnabled,
  parseRepeat,
  positionOnLoad,
  previousDecision,
  repeatStatusLabel,
  serializeRepeat,
  RAPID_PRESS_MS,
  RESTART_THRESHOLD_SEC,
  type QueueEffect,
  type RepeatSetting,
} from './queueDecisions';

const LOAD = (index: number): QueueEffect => ({ kind: 'load', index });
const NEVER = RAPID_PRESS_MS + 1;

describe('endedDecision (off advances mid-list)', () => {
  it('loop off advances to the next entry until the last, then stops', () => {
    expect(endedDecision('off', 3, 0, NEVER)).toEqual(LOAD(1));
    expect(endedDecision('off', 3, 1, NEVER)).toEqual(LOAD(2));
    expect(endedDecision('off', 3, 2, NEVER)).toEqual({ kind: 'stop' });
    expect(endedDecision('off', 1, 0, NEVER)).toEqual({ kind: 'stop' });
  });

  it('loop one restarts; stale ended right after a load is ignored', () => {
    expect(endedDecision('one', 1, 0, NEVER)).toEqual({ kind: 'restart' });
    expect(endedDecision('one', 3, 2, NEVER)).toEqual({ kind: 'restart' });
    expect(endedDecision('one', 1, 0, RAPID_PRESS_MS - 1)).toEqual({ kind: 'ignore' });
  });

  it('loop list advances with wrap; single-entry list restarts', () => {
    expect(endedDecision('list', 3, 0, NEVER)).toEqual(LOAD(1));
    expect(endedDecision('list', 3, 2, NEVER)).toEqual(LOAD(0));
    expect(endedDecision('list', 1, 0, NEVER)).toEqual({ kind: 'restart' });
  });

  it('every combination for length 1 and >1', () => {
    expect(endedDecision('off', 2, 0, NEVER)).toEqual(LOAD(1));
    expect(endedDecision('off', 2, 1, NEVER)).toEqual({ kind: 'stop' });
    expect(endedDecision('list', 2, 1, NEVER)).toEqual(LOAD(0));
    expect(endedDecision('list', 1, 0, NEVER)).toEqual({ kind: 'restart' });
    expect(endedDecision('one', 2, 1, NEVER)).toEqual({ kind: 'restart' });
  });
});

describe('nextDecision (skip)', () => {
  it('advances mid-list; at the last entry only whole-list repeat wraps', () => {
    expect(nextDecision(false, 3, 1, NEVER, Math.random)).toEqual(LOAD(2));
    // Repeat off at the end: nothing next — the press is ignored (the
    // button is disabled with "End of the list"; media keys land here too).
    expect(nextDecision(false, 3, 2, NEVER, Math.random)).toEqual({ kind: 'ignore' });
    expect(
      nextDecision(false, 3, 2, NEVER, Math.random, { kind: 'list' }),
    ).toEqual(LOAD(0));
    // A single-entry list has nothing next in every repeat mode.
    expect(nextDecision(false, 1, 0, NEVER, Math.random)).toEqual({ kind: 'ignore' });
    expect(
      nextDecision(false, 1, 0, NEVER, Math.random, { kind: 'list' }),
    ).toEqual({ kind: 'ignore' });
  });

  it('nextEnabled agrees with nextDecision (greyed states + tooltips)', () => {
    const OFF: RepeatSetting = { kind: 'off' };
    const LIST: RepeatSetting = { kind: 'list' };
    const VIDEO: RepeatSetting = { kind: 'video', count: 3 };
    // Mid-list: enabled, no tooltip.
    expect(nextEnabled(OFF, 3, 0)).toBe(true);
    expect(nextDisabledReason(OFF, 3, 0)).toBe('');
    // Last entry, repeat off: disabled, "End of the list".
    expect(nextEnabled(OFF, 3, 2)).toBe(false);
    expect(nextDisabledReason(OFF, 3, 2)).toBe('End of the list');
    // Last entry, whole-list repeat: enabled (wraps).
    expect(nextEnabled(LIST, 3, 2)).toBe(true);
    expect(nextDisabledReason(LIST, 3, 2)).toBe('');
    // Shuffle is always enabled with more than one entry.
    expect(nextEnabled(OFF, 3, 2, true)).toBe(true);
    expect(nextDisabledReason(OFF, 3, 2)).toBe('End of the list');
    // No list at all (a directly played video): disabled with the
    // start-from-a-list pointer.
    expect(nextEnabled(OFF, 0, -1)).toBe(false);
    expect(nextDisabledReason(OFF, 0, -1)).toBe('Nothing next. Start from a list to use Next');
    // One-entry list: disabled, it IS the end of the list.
    expect(nextEnabled(OFF, 1, 0)).toBe(false);
    expect(nextDisabledReason(OFF, 1, 0)).toBe('End of the list');
    // Counted this-video repeat does not make the list wrap.
    expect(nextEnabled(VIDEO, 3, 2)).toBe(false);
    expect(nextDisabledReason(VIDEO, 3, 2)).toBe('End of the list');
    expect(nextDecision(false, 3, 2, NEVER, Math.random, VIDEO)).toEqual({ kind: 'ignore' });
  });

  it('shuffle picks a different entry', () => {
    expect(nextDecision(true, 3, 1, NEVER, () => 0.99)).toEqual(LOAD(2));
    // Random pointing at the current entry re-rolls.
    expect(nextDecision(true, 3, 1, NEVER, () => 1)).toEqual(LOAD(2));
  });

  it('ignores rapid presses and empty queues', () => {
    expect(nextDecision(false, 3, 0, RAPID_PRESS_MS - 1, Math.random)).toEqual({ kind: 'ignore' });
    expect(nextDecision(false, 0, 0, NEVER, Math.random)).toEqual({ kind: 'ignore' });
  });
});

describe('previousDecision', () => {
  it('restarts when genuinely into the video', () => {
    expect(previousDecision(RESTART_THRESHOLD_SEC + 1, 3, 1, NEVER)).toEqual({ kind: 'restart' });
  });

  it('goes to the previous entry (wrapping) when near the start', () => {
    // No history: the fallback returns the list's previous entry with an
    // (unchanged, empty) history for the caller to keep.
    expect(previousDecision(1, 3, 1, NEVER, [])).toEqual({
      kind: 'load',
      index: 0,
      history: [],
    });
    expect(previousDecision(0, 3, 0, NEVER, [])).toEqual({
      kind: 'load',
      index: 2,
      history: [],
    });
  });

  it('ignores rapid presses', () => {
    expect(previousDecision(10, 3, 1, RAPID_PRESS_MS - 1)).toEqual({ kind: 'ignore' });
  });
});

describe('positionOnLoad (every load resets position to 0)', () => {
  it('is always zero', () => {
    expect(positionOnLoad()).toBe(0);
  });
});

/**
 * Fuzz (T1): random op sequences over a model of the queue. Invariants:
 * 1. the queue index is ALWAYS in bounds;
 * 2. every load/restart resets the position to 0;
 * 3. a stale event (within RAPID_PRESS_MS of a load) never changes the
 *    entry — the previous video's ENDED cannot skip the fresh one;
 * 4. previous near the start never underflows the index.
 */
describe('fuzz: random next/prev/seek/loop/ended sequences', () => {
  // Deterministic PRNG (mulberry32) so failures reproduce.
  function rng(seed: number): () => number {
    let a = seed >>> 0;
    return () => {
      a |= 0;
      a = (a + 0x6d2b79f5) | 0;
      let t = Math.imul(a ^ (a >>> 15), 1 | a);
      t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
  }

  it('holds the invariants over 300 random sequences of 60 ops', () => {
    const loops = ['off', 'one', 'list'] as const;
    for (let seed = 1; seed <= 300; seed += 1) {
      const random = rng(seed);
      const queueLen = 1 + Math.floor(random() * 5);
      let index = Math.floor(random() * queueLen);
      let loop = loops[Math.floor(random() * loops.length)] as (typeof loops)[number];
      let positionSec = 0;
      let lastLoadMs = -100_000;
      let nowMs = 0;
      let history: number[] = [];

      for (let op = 0; op < 60; op += 1) {
        nowMs += Math.floor(random() * 400);
        const sinceLoad = nowMs - lastLoadMs;
        const pick = random();
        let effect: QueueEffect;
        const shuffle = shuffleOf(random);
        if (pick < 0.2) {
          effect = endedDecision(loop, queueLen, index, sinceLoad, shuffle, random);
        } else if (pick < 0.4) {
          effect = nextDecision(shuffle, queueLen, index, sinceLoad, random);
        } else if (pick < 0.55) {
          effect = previousDecision(positionSec, queueLen, index, sinceLoad, history);
        } else if (pick < 0.75) {
          // A seek — positions are user input, never validated against
          // the queue; the decision fns ignore seeks entirely.
          positionSec = Math.floor(random() * 600);
          continue;
        } else if (pick < 0.9) {
          loop = loops[Math.floor(random() * loops.length)] as (typeof loops)[number];
          continue;
        } else {
          // A fresh load (the user pressed an entry).
          effect = LOAD(Math.floor(random() * queueLen));
        }

        if (effect.kind === 'load') {
          expect(effect.index).toBeGreaterThanOrEqual(0);
          expect(effect.index).toBeLessThan(queueLen);
          if (effect.history === undefined) {
            // The caller pushes the outgoing entry for Previous.
            history = [...history.slice(-49), index];
          } else {
            history = effect.history;
          }
          for (const h of history) {
            expect(h).toBeGreaterThanOrEqual(0);
            expect(h).toBeLessThan(queueLen);
          }
          index = effect.index;
          positionSec = positionOnLoad();
          lastLoadMs = nowMs;
        } else if (effect.kind === 'restart') {
          positionSec = 0;
          lastLoadMs = nowMs;
        } else if (effect.kind === 'stop') {
          // Nothing plays on; the position stays where it ended.
        }
        // 'ignore': nothing changes — in particular the index.
        expect(index).toBeGreaterThanOrEqual(0);
        expect(index).toBeLessThan(queueLen);
      }
    }
  });

  function shuffleOf(random: () => number): boolean {
    return random() < 0.5;
  }

  it('a stale ENDED within the guard window never skips the fresh video', () => {
    // Sequence: next (load B) then old video A's ENDED arrives 100 ms
    // later — must be ignored, B keeps playing.
    const afterNext = nextDecision(false, 2, 0, NEVER, Math.random);
    expect(afterNext).toEqual(LOAD(1));
    const staleEnded = endedDecision('off', 2, 1, 100);
    expect(staleEnded).toEqual({ kind: 'ignore' });
  });
});

describe('shuffle semantics', () => {
  it('auto-advance with shuffle picks a different entry, never the current', () => {
    // random() = 0.99 -> candidate floor(0.99*3) = 2; different from 0.
    expect(endedDecision('off', 3, 0, NEVER, true, () => 0.99)).toEqual(LOAD(2));
    expect(endedDecision('list', 3, 1, NEVER, true, () => 0.99)).toEqual(LOAD(2));
    // random pointing at the current entry re-rolls.
    expect(endedDecision('list', 3, 2, NEVER, true, () => 1)).toEqual(LOAD(0));
  });

  it('auto-advance without shuffle stays sequential (existing matrix)', () => {
    expect(endedDecision('off', 3, 0, NEVER, false, Math.random)).toEqual(LOAD(1));
    expect(endedDecision('off', 3, 2, NEVER, false, Math.random)).toEqual({ kind: 'stop' });
    expect(endedDecision('list', 3, 2, NEVER, false, Math.random)).toEqual(LOAD(0));
  });

  it('shuffle auto-advance with a 2-entry list always advances', () => {
    expect(endedDecision('list', 2, 0, NEVER, true, () => 0.2)).toEqual(LOAD(1));
    expect(endedDecision('list', 2, 1, NEVER, true, () => 0.9)).toEqual(LOAD(0));
  });

  it('previous pops the history stack', () => {
    // Visited 0, then 2, now at 1. Previous -> 2, history shrinks.
    const effect = previousDecision(1, 3, 1, NEVER, [0, 2]);
    expect(effect).toEqual({ kind: 'load', index: 2, history: [0] });
  });

  it('previous with an empty history falls back (restart or sequential)', () => {
    expect(previousDecision(RESTART_THRESHOLD_SEC + 1, 3, 1, NEVER, [])).toEqual({ kind: 'restart' });
    expect(previousDecision(1, 3, 1, NEVER, [])).toEqual({ kind: 'load', index: 0, history: [] });
    expect(previousDecision(0, 3, 0, NEVER, [])).toEqual({ kind: 'load', index: 2, history: [] });
  });
});

describe('nextDecision shuffle degenerate random (regression)', () => {
  // Regression (D6): a random source that keeps mapping to the current
  // entry used to loop forever in nextDecision's unbounded while — the
  // ENDED path got a bounded re-roll, NEXT did not. It must fall through
  // to a different entry instead of hanging the skip.
  it('NEXT with shuffle and a constant random still returns a different entry', () => {
    // floor(0.5 * 3) = 1 === index on every roll; the bounded re-roll
    // falls through to the next entry.
    const effect = nextDecision(true, 3, 1, NEVER, () => 0.5);
    expect(effect).toEqual(LOAD(2));
    expect(effect.kind === 'load' && effect.index !== 1).toBe(true);
  });
});

describe('counted repeat (P1 core)', () => {
  const NEVER = 10_000;

  it('parses stored values, mapping the legacy one to this-video forever', () => {
    expect(parseRepeat('off')).toEqual({ kind: 'off' });
    expect(parseRepeat('list')).toEqual({ kind: 'list' });
    expect(parseRepeat('one')).toEqual({ kind: 'video', count: 'forever' });
    expect(parseRepeat('video:1')).toEqual({ kind: 'video', count: 1 });
    expect(parseRepeat('video:5')).toEqual({ kind: 'video', count: 5 });
    expect(parseRepeat('video:forever')).toEqual({ kind: 'video', count: 'forever' });
    expect(parseRepeat('video:4')).toBeNull();
    expect(parseRepeat('garbage')).toBeNull();
  });

  it('serializes and round-trips (no legacy output)', () => {
    expect(serializeRepeat({ kind: 'off' })).toBe('off');
    expect(serializeRepeat({ kind: 'list' })).toBe('list');
    expect(serializeRepeat({ kind: 'video', count: 3 })).toBe('video:3');
    expect(serializeRepeat(parseRepeat('video:2') ?? { kind: 'off' })).toBe('video:2');
  });

  it('x1 on a single video plays exactly twice, then stops', () => {
    const first = endedWithRepeat({ kind: 'video', count: 1 }, 0, 1, 0, NEVER);
    expect(first).toEqual({ effect: { kind: 'restart' }, repeatsUsed: 1 });
    const second = endedWithRepeat({ kind: 'video', count: 1 }, first.repeatsUsed, 1, 0, NEVER);
    expect(second.effect).toEqual({ kind: 'stop' });
  });

  it('x2 replays twice (three plays total), then stops', () => {
    let used = 0;
    for (let i = 0; i < 2; i += 1) {
      const step = endedWithRepeat({ kind: 'video', count: 2 }, used, 1, 0, NEVER);
      expect(step.effect).toEqual({ kind: 'restart' });
      used = step.repeatsUsed;
    }
    expect(used).toBe(2);
    expect(endedWithRepeat({ kind: 'video', count: 2 }, used, 1, 0, NEVER).effect).toEqual({ kind: 'stop' });
  });

  it('list of 3 with x1: first end repeats, the exhausted counter carries over', () => {
    const repeat = endedWithRepeat({ kind: 'video', count: 1 }, 0, 3, 0, NEVER);
    expect(repeat).toEqual({ effect: { kind: 'restart' }, repeatsUsed: 1 });
    const advance = endedWithRepeat({ kind: 'video', count: 1 }, repeat.repeatsUsed, 3, 0, NEVER);
    expect(advance.effect).toEqual({ kind: 'load', index: 1 });
    // No reset on auto-advance: the next end behaves like Off.
    const after = endedWithRepeat({ kind: 'video', count: 1 }, advance.repeatsUsed, 3, 1, NEVER);
    expect(after.effect).toEqual({ kind: 'load', index: 2 });
  });

  it('forever restarts indefinitely', () => {
    // A real gap since the last load — a fresh ENDED is not stale.
    const step = endedWithRepeat({ kind: 'video', count: 'forever' }, 0, 3, 2, NEVER);
    expect(step).toEqual({ effect: { kind: 'restart' }, repeatsUsed: 0 });
  });

  it('off and whole-list keep the old semantics', () => {
    // Off at the last entry stops (queueLen 3, index 2).
    expect(endedWithRepeat({ kind: 'off' }, 0, 3, 2, NEVER).effect).toEqual({ kind: 'stop' });
    expect(endedWithRepeat({ kind: 'off' }, 0, 3, 0, NEVER).effect).toEqual({ kind: 'load', index: 1 });
    expect(endedWithRepeat({ kind: 'off' }, 0, 1, 0, NEVER).effect).toEqual({ kind: 'stop' });
    // Whole-list on a single video keeps the legacy restart behavior.
    expect(endedWithRepeat({ kind: 'list' }, 0, 1, 0, NEVER).effect).toEqual({ kind: 'restart' });
  });

  it('shuffle on: the exhausted fallthrough jumps to a different entry', () => {
    const step = endedWithRepeat({ kind: 'video', count: 1 }, 1, 3, 1, NEVER, true, () => 0.5);
    expect(step.effect.kind === 'load' && step.effect.index !== 1).toBe(true);
  });

  it('a stale ended event is ignored with the counter untouched', () => {
    const step = endedWithRepeat({ kind: 'video', count: 3 }, 1, 3, 0, 10);
    expect(step).toEqual({ effect: { kind: 'ignore' }, repeatsUsed: 1 });
  });

  it('labels show remaining replays', () => {
    expect(repeatStatusLabel({ kind: 'off' }, 0)).toBe('Loop: off');
    expect(repeatStatusLabel({ kind: 'list' }, 0)).toBe('Repeat: whole list');
    expect(repeatStatusLabel({ kind: 'video', count: 'forever' }, 0)).toBe('Repeat: this video');
    expect(repeatStatusLabel({ kind: 'video', count: 2 }, 0)).toBe('Repeat x2 (2 left)');
    expect(repeatStatusLabel({ kind: 'video', count: 2 }, 1)).toBe('Repeat x2 (1 left)');
  });
});
