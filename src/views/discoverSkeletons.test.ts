/**
 * Discover skeleton styles (node env — jsdom resolves import.meta.url
 * against its own origin, so stylesheet text is only readable here; same
 * pattern as a11yTokens.test.ts).
 *
 * The owner brief: skeleton cards must NEVER be blank white — the same
 * border/background as real cards plus a quiet pulse, none under
 * prefers-reduced-motion.
 */
import { describe, expect, it } from 'vitest';

const fsModule = 'node' + ':fs';
const fs = (await import(/* @vite-ignore */ fsModule)) as {
  readFileSync(path: URL, encoding: 'utf8'): string;
};

function readStylesheet(relative: string): string {
  return fs.readFileSync(new URL(relative, import.meta.url), 'utf8');
}

const baseCss = readStylesheet('../styles/base.css');

describe('discover skeleton card styles', () => {
  it('pulses quietly (opacity keyframes), never a static blank box', () => {
    expect(baseCss).toContain('@keyframes discover-skeleton-pulse');
    expect(baseCss).toContain('animation: discover-skeleton-pulse');
  });

  it('keeps the real card surface: background, border, radius, shadow', () => {
    const rule = baseCss.slice(
      baseCss.indexOf('.discover-skeleton-card {'),
      baseCss.indexOf('}', baseCss.indexOf('.discover-skeleton-card {')),
    );
    expect(rule).toContain('background: var(--bg-surface)');
    expect(rule).toContain('border: var(--nb-border)');
    expect(rule).toContain('border-radius: var(--nb-radius)');
    expect(rule).toContain('box-shadow: var(--nb-shadow-sm)');
  });

  it('the global prefers-reduced-motion kill covers the pulse', () => {
    const media = baseCss.slice(baseCss.indexOf('@media (prefers-reduced-motion: reduce)'));
    expect(media).toContain('animation-iteration-count');
    expect(media).toContain('animation-duration');
  });
});
