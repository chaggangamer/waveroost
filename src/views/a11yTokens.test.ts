/**
 * Static accessibility verification for the stylesheets (Package E,
 * updated for the neubrutalism palette).
 *
 * LIMITATION (labelled): these checks COMPUTE from the token sources —
 * they never render pixels. Real focus rings, zoom behavior and layout
 * at narrow windows need the real-browser suite (another package's file).
 * What IS proven here:
 *  - the tier-1 primitives are exactly the owner-spec neubrutalism
 *    palette (yellow/red/blue/black/green/orange/paper);
 *  - every muted/accent/danger/success/on-accent text token pair used by
 *    the reviewed views meets WCAG 2.1 AA (4.5:1 for the small text sizes
 *    these views use) against the surfaces it renders on, in BOTH themes
 *    (both themes resolve to the same single neubrutalism look);
 *  - the global :focus-visible outline rule exists with the owner-spec
 *    4px ring and 2px offset (no control removes it);
 *  - the prefers-reduced-motion kill rule for transitions/animations
 *    exists (it is what disables the press-down press effects).
 *
 * The stylesheets are read from disk (node:fs through a computed specifier
 * because the project has no @types/node for a static import, and vitest
 * stubs CSS `?raw` imports to empty strings).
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

/** Relative luminance (WCAG 2.1 definition). */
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

/** Tier-1 primitives: "--op-x: #rrggbb". */
function primitiveMap(css: string): Map<string, string> {
  const map = new Map<string, string>();
  for (const match of css.matchAll(/(--op-[a-z0-9-]+):\s*(#[0-9a-fA-F]{6})/g)) {
    const name = match[1];
    const value = match[2];
    if (name !== undefined && value !== undefined) map.set(name, value);
  }
  return map;
}

/** One theme block from base.css: semantic token -> raw value. */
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

const primitives = primitiveMap(tokenCss);
const light = themeBlock(baseCss, ":root[data-theme='light']");
const dark = themeBlock(baseCss, ":root[data-theme='dark']");

/** Resolve a semantic value ("var(--op-gray-9)" | "#ffffff") to hex. */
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

/** Each [text token, background tokens] pair the reviewed views rely on.
 *  The neubrutalism look is a single theme, so both theme blocks resolve
 *  to the same values; the solids (--danger-solid/--success-solid) are
 *  the destructive/success BUTTON fills (black text on them). */
const PAIRS: Array<{ text: string; backgrounds: string[] }> = [
  {
    text: '--fg-default',
    backgrounds: [
      '--bg-canvas',
      '--bg-surface',
      '--bg-surface-raised',
      '--bg-surface-selected',
      '--accent-muted-bg',
    ],
  },
  { text: '--fg-muted', backgrounds: ['--bg-canvas', '--bg-surface', '--bg-surface-raised'] },
  {
    text: '--accent-text',
    backgrounds: ['--bg-surface-selected', '--bg-surface-raised', '--accent-muted-bg'],
  },
  { text: '--danger-text', backgrounds: ['--bg-canvas', '--bg-surface-raised'] },
  { text: '--success-text', backgrounds: ['--bg-canvas', '--bg-surface-raised'] },
  { text: '--fg-on-accent', backgrounds: ['--accent-solid', '--accent-solid-hover'] },
  { text: '--fg-default', backgrounds: ['--danger-solid', '--success-solid'] },
];

describe('stylesheet a11y (computed from tokens, not rendered)', () => {
  it('carries the owner-spec neubrutalism primitives', () => {
    const expected: Array<[string, string]> = [
      ['--op-yellow', '#ffeb3b'],
      ['--op-red', '#ff5252'],
      ['--op-blue', '#2196f3'],
      ['--op-black', '#000000'],
      ['--op-green', '#4caf50'],
      ['--op-orange', '#ff9800'],
      ['--op-paper', '#fffbeb'],
    ];
    for (const [name, hex] of expected) {
      expect(primitives.get(name), `primitive ${name}`).toBe(hex);
    }
  });

  it.each(['light', 'dark'] as const)('meets 4.5:1 for text pairs in the %s theme', (theme) => {
    const tokens = theme === 'light' ? light : dark;
    for (const pair of PAIRS) {
      const fg = resolve(tokens, pair.text);
      for (const background of pair.backgrounds) {
        const bg = resolve(tokens, background);
        const ratio = contrast(fg, bg);
        if (ratio < 4.5) {
          throw new Error(
            `${theme}: ${pair.text} on ${background} = ${ratio.toFixed(2)}:1 (< 4.5)`,
          );
        }
        expect(ratio).toBeGreaterThanOrEqual(4.5);
      }
    }
  });

  it('keeps the global focus-visible outline rule — 4px black ring, 2px offset (2.4.13)', () => {
    expect(baseCss).toMatch(/:focus-visible\s*\{[^}]*outline:\s*var\(--focus-ring\)/);
    expect(baseCss).toMatch(/:focus-visible\s*\{[^}]*outline-offset:\s*2px/);
    expect(baseCss).toMatch(/--focus-ring:\s*4px solid var\(--border-focus\)/);
  });

  it('keeps the prefers-reduced-motion kill rule (2.3.3)', () => {
    expect(baseCss).toMatch(
      /@media \(prefers-reduced-motion: reduce\)\s*\{[\s\S]*?animation-duration:\s*0\.01ms/,
    );
    expect(baseCss).toMatch(
      /@media \(prefers-reduced-motion: reduce\)\s*\{[\s\S]*?transition-duration:\s*0\.01ms/,
    );
  });
});
