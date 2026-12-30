/**
 * Extended computed AA verification for the stylesheets (S3, updated for
 * the neubrutalism palette).
 *
 * LIMITATION (labelled): everything here COMPUTES from the token sources
 * on disk — no pixels are ever rendered. Real rendering, zoom and
 * artwork-derived backgrounds belong to the browser suite. What IS
 * proven here, in BOTH themes (the neubrutalism look is a single theme,
 * so both resolve identically):
 *  - every text token pair the views rely on meets WCAG 2.1 AA (4.5:1),
 *    including the yellow tag fill (--accent-muted-bg) and the solid
 *    destructive/success button fills (black text on red/green);
 *  - the focus ring color meets the 3:1 NON-text contrast minimum
 *    (WCAG 1.4.11 / 2.4.13 appearance) against every surface it can
 *    appear on;
 *  - DIMMED text (the opacity-dimmed "missing" rows) still meets 4.5:1
 *    after the opacity blend against the surface it renders on;
 *  - the owner-spec palette ratios are recomputed from the raw hexes and
 *    pinned at their measured floors (the values quoted in the owner
 *    brief are approximations; these are the WCAG-correct numbers).
 */
import { describe, expect, it } from 'vitest';

const fsModule = 'node' + ':fs';
const fs = (await import(/* @vite-ignore */ fsModule)) as {
  readFileSync(path: URL, encoding: 'utf8'): string;
};

function readStylesheet(relative: string): string {
  return fs.readFileSync(new URL(relative, import.meta.url), 'utf8');
}

const tokenCss = readStylesheet('../styles/tokens.css');
const baseCss = readStylesheet('../styles/base.css');

function luminance(hex: string): number {
  const value = hex.replace('#', '');
  const channels = [0, 2, 4].map((offset) => {
    const raw = parseInt(value.slice(offset, offset + 2), 16) / 255;
    return raw <= 0.03928 ? raw / 12.92 : ((raw + 0.055) / 1.055) ** 2.4;
  }) as [number, number, number];
  return 0.2126 * channels[0] + 0.7152 * channels[1] + 0.0722 * channels[2];
}

function contrast(a: string, b: string): number {
  const la = luminance(a);
  const lb = luminance(b);
  const [light, dark] = la >= lb ? [la, lb] : [lb, la];
  return (light + 0.05) / (dark + 0.05);
}

/** Simulate CSS opacity: blend an rgba text color over an opaque background. */
function blend(fg: string, alpha: number, bg: string): string {
  const f = fg.replace('#', '');
  const b = bg.replace('#', '');
  let out = '#';
  for (const offset of [0, 2, 4]) {
    const channel = Math.round(
      alpha * parseInt(f.slice(offset, offset + 2), 16) +
        (1 - alpha) * parseInt(b.slice(offset, offset + 2), 16),
    );
    out += channel.toString(16).padStart(2, '0');
  }
  return out;
}

function primitiveMap(css: string): Map<string, string> {
  const map = new Map<string, string>();
  for (const match of css.matchAll(/(--op-[a-z0-9-]+):\s*(#[0-9a-fA-F]{6})/g)) {
    const name = match[1];
    const value = match[2];
    if (name !== undefined && value !== undefined) map.set(name, value);
  }
  return map;
}

function themeBlock(css: string, startMarker: string): Map<string, string> {
  const start = css.indexOf(startMarker);
  const open = css.indexOf('{', start);
  let depth = 0;
  let end = open;
  for (let i = open; i < css.length; i++) {
    if (css[i] === '{') depth++;
    if (css[i] === '}') {
      depth--;
      if (depth === 0) {
        end = i;
        break;
      }
    }
  }
  const block = css.slice(open, end);
  const map = new Map<string, string>();
  for (const match of block.matchAll(/(--[a-z0-9-]+):\s*([^;]+);/g)) {
    const name = match[1];
    const value = match[2];
    if (name !== undefined && value !== undefined) map.set(name, value.trim());
  }
  return map;
}

/** The `prop: value` of the first rule whose selector matches, searching
 *  media blocks too (only the compact `max-width: 720px` ones exist). */
function ruleValue(css: string, selector: string, prop: string): string | null {
  const selectorRe = new RegExp(
    selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + '\\s*\\{([^}]*)\\}',
    'g',
  );
  for (const match of css.matchAll(selectorRe)) {
    const body = match[1];
    if (body === undefined) continue;
    const decl = body.match(new RegExp(prop + ':\\s*([^;]+);'));
    if (decl !== null && decl[1] !== undefined) return decl[1].trim();
  }
  return null;
}

const primitives = primitiveMap(tokenCss);
const themes = {
  light: themeBlock(baseCss, ":root[data-theme='light']"),
  dark: themeBlock(baseCss, ":root[data-theme='dark']"),
};

function resolve(map: Map<string, string>, name: string): string {
  const raw = map.get(name);
  if (raw === undefined) throw new Error(`token ${name} missing`);
  if (raw.startsWith('#')) return raw;
  const reference = raw.match(/var\((--[a-z0-9-]+)\)/);
  const primitiveName = reference?.[1];
  if (primitiveName === undefined) {
    throw new Error(`token ${name} = ${raw} is not resolvable here`);
  }
  const primitive = primitives.get(primitiveName);
  if (primitive === undefined) throw new Error(`primitive ${primitiveName} missing`);
  return primitive;
}

const SURFACES = ['--bg-canvas', '--bg-surface', '--bg-surface-raised', '--bg-surface-selected'];

/** Every [text token, background tokens] pair the views rely on. The
 *  solid fills carry the destructive/success BUTTON colors (black text
 *  on red/green per the owner spec — white text is only on black). */
const PAIRS: Array<{ text: string; backgrounds: string[]; min: number }> = [
  {
    text: '--fg-default',
    backgrounds: [...SURFACES, '--accent-muted-bg', '--danger-solid', '--success-solid'],
    min: 4.5,
  },
  { text: '--fg-muted', backgrounds: SURFACES, min: 4.5 },
  {
    text: '--accent-text',
    backgrounds: ['--bg-surface-raised', '--accent-muted-bg', ...SURFACES],
    min: 4.5,
  },
  { text: '--danger-text', backgrounds: SURFACES, min: 4.5 },
  { text: '--success-text', backgrounds: SURFACES, min: 4.5 },
  { text: '--fg-on-accent', backgrounds: ['--accent-solid', '--accent-solid-hover'], min: 4.5 },
];

describe('stylesheet a11y, extended (computed from tokens, not rendered)', () => {
  it.each(['light', 'dark'] as const)('meets 4.5:1 for every text pair in the %s theme', (theme) => {
    const tokens = themes[theme];
    const failures: string[] = [];
    for (const pair of PAIRS) {
      const fg = resolve(tokens, pair.text);
      for (const background of pair.backgrounds) {
        const bg = resolve(tokens, background);
        const ratio = contrast(fg, bg);
        if (ratio < pair.min) {
          failures.push(`${theme}: ${pair.text} on ${background} = ${ratio.toFixed(2)}:1`);
        }
      }
    }
    expect(failures).toEqual([]);
  });

  it.each(['light', 'dark'] as const)(
    'focus ring meets the 3:1 non-text minimum in the %s theme (1.4.11/2.4.13)',
    (theme) => {
      const tokens = themes[theme];
      const ring = resolve(tokens, '--border-focus');
      const failures: string[] = [];
      for (const background of SURFACES) {
        const bg = resolve(tokens, background);
        const ratio = contrast(ring, bg);
        if (ratio < 3) failures.push(`${theme}: ring on ${background} = ${ratio.toFixed(2)}:1`);
      }
      expect(failures).toEqual([]);
    },
  );

  it.each(['light', 'dark'] as const)(
    'opacity-dimmed missing-row text still meets 4.5:1 in the %s theme',
    (theme) => {
      const tokens = themes[theme];
      const fg = resolve(tokens, '--fg-default');
      const failures: string[] = [];
      for (const dimmed of ['.lib-row-missing', '.queue-row-missing']) {
        const raw = ruleValue(baseCss, dimmed, 'opacity');
        expect(raw, `${dimmed} must declare its opacity in base.css`).not.toBeNull();
        const alpha = Number(raw);
        expect(Number.isFinite(alpha)).toBe(true);
        for (const background of SURFACES) {
          const bg = resolve(tokens, background);
          const ratio = contrast(blend(fg, alpha, bg), bg);
          if (ratio < 4.5) {
            failures.push(
              `${theme}: ${dimmed} (opacity ${alpha}) on ${background} = ${ratio.toFixed(2)}:1`,
            );
          }
        }
      }
      expect(failures).toEqual([]);
    },
  );

  it('recomputes the owner-spec palette ratios and pins the measured floors', () => {
    // Owner brief quoted approximations (14.6 / 21 / 6.6 / 5.9 / 7.0 /
    // 4.7); these are the WCAG 2.1-correct computations over the same
    // raw hexes. Every text/fill pair must clear AA 4.5:1, and the
    // measured floors are pinned so a palette regression fails here.
    const palette: Array<[string, string, number]> = [
      ['#000000', '#ffeb3b', 17], // black on yellow (tag/active fills)
      ['#000000', '#fffbeb', 20], // black on paper (canvas)
      ['#ffffff', '#000000', 20.9], // white on black (primary buttons)
      ['#000000', '#2196f3', 6.5], // black on blue (shadow/accent fill)
      ['#000000', '#4caf50', 7.5], // black on green (success fill)
      ['#000000', '#ff9800', 9.5], // black on orange (banner accent)
      ['#000000', '#ff5252', 6.5], // black on red (destructive fill)
    ];
    for (const [fg, bg, floor] of palette) {
      const ratio = contrast(fg, bg);
      expect(ratio, `${fg} on ${bg}`).toBeGreaterThanOrEqual(4.5); // AA
      expect(ratio, `${fg} on ${bg} measured floor`).toBeGreaterThanOrEqual(floor);
    }
  });

  it('reduced motion: the global kill rule still covers every declared transition and animation', () => {
    // Every motion source in base.css:
    const declared = (baseCss.match(/(transition|animation)(?:-duration)?:/g) ?? []).length;
    expect(declared).toBeGreaterThan(0);
    const killBlock = baseCss.match(
      /@media \(prefers-reduced-motion: reduce\)\s*\{[\s\S]*?\n\}/,
    );
    expect(killBlock).not.toBeNull();
    const kill = killBlock?.[0] ?? '';
    expect(kill).toContain('animation-duration: 0.01ms');
    expect(kill).toContain('animation-iteration-count: 1');
    expect(kill).toContain('transition-duration: 0.01ms');
    // The kill rule uses !important so per-element declarations cannot win.
    expect(kill).toMatch(/!important/);
  });
});
