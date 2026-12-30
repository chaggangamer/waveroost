import { describe, expect, it } from 'vitest';

import { stageGradient, stageSeed } from './artworkGradient';

describe('stageGradient', () => {
  it('is deterministic for the same seed', () => {
    const a = stageGradient('cache/ab/cd123.opart');
    const b = stageGradient('cache/ab/cd123.opart');
    expect(a).toEqual(b);
  });

  it('differs across seeds (artwork identity drives the stage)', () => {
    const seeds = ['a.opart', 'b.opart', 'c.opart', 'd.opart', 'e.opart'];
    const colors = new Set(seeds.flatMap((s) => Object.values(stageGradient(s))));
    expect(colors.size).toBeGreaterThan(4);
  });

  it('falls back to the neutral stage without a seed', () => {
    expect(stageGradient(null)).toEqual({ from: '#273d6e', to: '#191b21' });
    expect(stageGradient('')).toEqual({ from: '#273d6e', to: '#191b21' });
  });

  it('keeps both stops dark enough for white text (lightness < 40%)', () => {
    for (const seed of ['x', 'album-1', 'album-2', 'everything everything', 'zz']) {
      const { from, to } = stageGradient(seed);
      for (const color of [from, to]) {
        const lightness = Number(/ (\d+)% \d+%\)/.exec(color)?.[1]);
        expect(lightness).toBeLessThan(40);
      }
    }
  });
});

describe('stageSeed', () => {
  it('prefers the artwork path', () => {
    expect(stageSeed('art.opart', 'Album')).toBe('art.opart');
  });

  it('falls back to the title when no artwork exists', () => {
    expect(stageSeed(null, 'Album')).toBe('Album');
    expect(stageSeed('', 'Album')).toBe('Album');
  });

  it('is null when nothing identifies the album', () => {
    expect(stageSeed(null, null)).toBeNull();
    expect(stageSeed(null, '')).toBeNull();
  });
});
