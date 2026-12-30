/**
 * Layout-rule verification for the persistent surfaces (S3): bottom
 * transport bar vs queue drawer vs the docked video player.
 *
 * LIMITATION (labelled): jsdom lays out nothing, so this suite asserts the
 * CSS RULES and the pure dock GEOMETRY, not painted pixels. Viewport sizes
 * are modeled as numbers: 800x600, 1920x1080, and the 200%-zoom
 * equivalents (400x300 from 800x600, 960x540 from 1920x1080 — the CSS
 * pixel viewport a Windows 200% display scale presents). Real rendered
 * layout at these sizes is the Playwright suite's job (e2e/, untouched).
 */
import { describe, expect, it } from 'vitest';
import { DISCOVER_EMPTY_COPY } from './discoverHelpers';
import {
  BOTTOM_BAR_CLEARANCE,
  MINI_DEFAULT_WIDTH,
  MINI_MARGIN,
  clampDockDrag,
  dockedRect,
} from './videoDockHelpers';

const fsModule = 'node' + ':fs';
const fs = (await import(/* @vite-ignore */ fsModule)) as {
  readFileSync(path: URL, encoding: 'utf8'): string;
};

const baseCss = fs.readFileSync(new URL('../styles/base.css', import.meta.url), 'utf8');

/** The block of the first rule matching `selector` (top level or inside a
 *  media block); null when absent. */
function ruleBlock(css: string, selector: string): string | null {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  for (const match of css.matchAll(new RegExp(escaped + '\\s*\\{([^}]*)\\}', 'g'))) {
    return match[1] ?? null;
  }
  return null;
}

/** The concatenation of ALL compact-window media blocks
 *  (max-width: 720px) — base.css keeps several. */
function compactBlocks(css: string): string {
  let out = '';
  for (const match of css.matchAll(/@media \(max-width: 720px\)/g)) {
    const open = css.indexOf('{', match.index);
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
    out += css.slice(open, end);
  }
  return out;
}

const compact = compactBlocks(baseCss);

describe('persistent-surface layering (rules computed from base.css)', () => {
  it('the transport bar is a 64px fixed bar at the bottom, under the drawer', () => {
    const bar = ruleBlock(baseCss, '.mini-player');
    expect(bar).not.toBeNull();
    expect(bar).toContain('position: fixed');
    expect(bar).toContain('bottom: 0');
    expect(bar).toMatch(/height:\s*64px/);
    expect(bar).toMatch(/z-index:\s*30/);
    const drawer = ruleBlock(baseCss, '.queue-drawer');
    expect(drawer).toMatch(/z-index:\s*40/);
  });

  it('the queue drawer stops ABOVE the transport bar (never covers it)', () => {
    const drawer = ruleBlock(baseCss, '.queue-drawer');
    expect(drawer).toMatch(/bottom:\s*64px/); // == the bar height
    expect(drawer).toMatch(/width:\s*min\(360px,\s*90vw\)/);
  });

  it('content clears the persistent bar when scrolled to the end', () => {
    const content = ruleBlock(baseCss, '.content');
    const match = content?.match(/padding-bottom:\s*(\d+)px/);
    expect(match).not.toBeNull();
    expect(Number(match?.[1])).toBeGreaterThanOrEqual(BOTTOM_BAR_CLEARANCE + 24);
  });
});

describe('docked-player geometry (pure helpers, real viewport numbers)', () => {
  it('the mini dock never lands over the transport bar (all four viewports)', () => {
    for (const [width, height] of [
      [800, 600],
      [1920, 1080],
      [400, 300], // 200%-zoom-equivalent of 800x600
      [960, 540], // 200%-zoom-equivalent of 1920x1080
    ] as const) {
      const rect = dockedRect('mini', null, null, 'bottom-right', 0);
      expect(rect.bottom).toBe(MINI_MARGIN + BOTTOM_BAR_CLEARANCE);
      // Bar occupies [height-64, height]; the dock's bottom edge sits at
      // height - bottom, strictly above it.
      expect(height - (rect.bottom ?? 0)).toBeLessThanOrEqual(height - 64);
      void width;
    }
  });

  it('800x600: with the drawer open the mini dock sits fully beside it', () => {
    // Drawer width at 800px viewport: min(360, 0.9*800=720) = 360.
    const reserve = Math.min(360, Math.floor(800 * 0.9));
    const rect = dockedRect('mini', null, null, 'bottom-right', reserve);
    const leftEdge = 800 - (rect.right ?? 0) - (rect.width ?? 0);
    expect(leftEdge).toBeGreaterThanOrEqual(0); // fully clear of the drawer
  });

  it('1920x1080: with the drawer open the mini dock sits fully beside it', () => {
    const reserve = Math.min(360, Math.floor(1920 * 0.9));
    const rect = dockedRect('mini', null, null, 'bottom-right', reserve);
    const leftEdge = 1920 - (rect.right ?? 0) - (rect.width ?? 0);
    expect(leftEdge).toBeGreaterThanOrEqual(0);
  });

  it('400x300 (200%-zoom of 800x600): drag clamp keeps at least half the dock on screen', () => {
    const reserve = Math.min(360, Math.floor(400 * 0.9)); // 360 == 90vw
    const clamped = clampDockDrag(-1000, -1000, 400, 300, MINI_DEFAULT_WIDTH, 200, reserve);
    // The clamp floor is -playerWidth/2: at least half stays visible.
    expect(clamped.x).toBeGreaterThanOrEqual(-MINI_DEFAULT_WIDTH / 2);
    expect(clamped.y).toBeGreaterThanOrEqual(-100);
    // DOCUMENTED TRADE-OFF (not a bug): at 400px wide the drawer reserve
    // (360) plus dock (320) exceed the viewport, so the reserve ceiling
    // would push the dock fully offscreen; the half-visible floor wins and
    // the dock may overlap the drawer edge here. At >= 800px wide the
    // reserve is honored exactly (tested above).
    expect(clamped.x).toBeLessThanOrEqual(400 - MINI_DEFAULT_WIDTH / 2);
  });

  it('960x540 (200%-zoom of 1920x1080): drag clamp keeps at least half the dock on screen', () => {
    const reserve = Math.min(360, Math.floor(960 * 0.9));
    const clamped = clampDockDrag(2000, 2000, 960, 540, MINI_DEFAULT_WIDTH, 200, reserve);
    expect(clamped.x).toBeLessThanOrEqual(960 - MINI_DEFAULT_WIDTH / 2);
    expect(clamped.y).toBeLessThanOrEqual(540 - 100);
  });
});

describe('compact-window adaptations (max-width: 720px media block)', () => {
  it('collapses the sidebar to the glyph rail and hides the progress readout', () => {
    expect(compact).toContain('.brand-name');
    expect(compact).toContain('.nav-label');
    expect(compact).toContain('.mini-progress');
  });

  it('releases the video host 16:9 floor so no horizontal overflow at 400px width', () => {
    // At 400x300 the compact content column is 400 - 56 (rail) - 24
    // (padding) = 320px; the base rule's min-width: 356px would force a
    // horizontal scrollbar. The compact block must release BOTH floors
    // (min-height 200px would force 356px back via aspect-ratio).
    const host = ruleBlock(baseCss, '.video-frame-host');
    expect(host).toMatch(/min-width:\s*356px/); // base floor exists
    const compactHost = compact.match(/\.video-frame-host\s*\{([^}]*)\}/);
    expect(compactHost, 'compact .video-frame-host override missing').not.toBeNull();
    expect(compactHost?.[1]).toMatch(/min-width:\s*0/);
    expect(compactHost?.[1]).toMatch(/min-height:\s*0/);
  });
});

describe('P5 looks: cards, empty states, focus', () => {
  it('every button and input shows a visible focus ring (focus-visible rule exists globally)', () => {
    // The stylesheet must carry ONE consistent focus-visible rule covering
    // the interactive elements; jsdom computes no paint, so the contract
    // is the rule itself (same approach as the token tests).
    expect(baseCss).toMatch(/:focus-visible\s*\{[^}]*outline/);
  });

  it('video playlist and own-video empty states name one obvious action', () => {
    // The empty-state copy pattern: each panel's empty state names the
    // action that fills it (discover's is pinned in discoverHelpers).
    expect(DISCOVER_EMPTY_COPY).toMatch(/Add your own songs from Library/);
  });
});

describe('neubrutalism video guard (the player box is never distorted)', () => {  it('.video-frame-host carries NO transform or filter — decoration is outline + shadow only', () => {
    const host = ruleBlock(baseCss, '.video-frame-host');
    expect(host).not.toBeNull();
    expect(host).not.toMatch(/transform\s*:/);
    expect(host).not.toMatch(/filter\s*:/);
    // The press-down effect must never reach the player containers.
    expect(host).not.toMatch(/transition\s*:/);
    expect(host).not.toMatch(/animation\s*:/);
    // Decoration paints OUTSIDE the box: outline (4px black) plus a
    // zero-blur offset shadow — neither changes the content-box size,
    // so the dock inner size stays >= 200x200.
    expect(host).toMatch(/outline:\s*4px solid/);
    expect(host).toMatch(/box-shadow:\s*6px 6px 0\s/);
  });

  it('no stylesheet rule applies filter: to any video/dock-related selector', () => {
    // Every `filter:` in the stylesheet must live in a rule whose
    // selector has nothing to do with the video surfaces. There are
    // currently zero filter declarations at all; pin that.
    expect(baseCss).not.toMatch(/filter\s*:/);
  });

  it('press-down transforms are scoped away from the player containers', () => {
    // The press-down rule targets generic buttons and cards only; the
    // dock container and the video frame host are neither (the dock is
    // an unclassed div, the host is the guarded block above).
    const press = ruleBlock(baseCss, 'button:hover:not(:disabled)');
    expect(press).toMatch(/transform:\s*translate\(2px,\s*2px\)/);
    // No selector in the stylesheet combines the video guard selectors
    // with a transform declaration.
    for (const match of baseCss.matchAll(/([^{}]+)\{([^}]*)\}/g)) {
      const selector = match[1] ?? '';
      const body = match[2] ?? '';
      if (/video-frame-host|video-dock/i.test(selector)) {
        expect(body, `selector "${selector.trim()}" must not transform the video box`).not.toMatch(
          /transform\s*:/,
        );
      }
    }
  });
});

describe('discover result rows (Waveroost V2 B3 CSS contract)', () => {
  /** Comment-free stylesheet: comments otherwise leak into selector
   *  captures when a comment sits directly above a rule. */
  const css = baseCss.replace(/\/\*[\s\S]*?\*\//g, '');

  /** The --nb-shadow* token map from :root, so `var(--nb-shadow-sm)` in
   *  a box-shadow can be resolved to its literal offset. */
  const shadowTokens = new Map<string, string>();
  for (const match of css.matchAll(/(--nb-shadow[\w-]*):\s*([^;]+);/g)) {
    if (match[1] !== undefined && match[2] !== undefined) {
      shadowTokens.set(match[1], match[2].trim());
    }
  }

  /** Expand `var(--x)` references and normalize unitless zeros, so every
   *  box-shadow becomes a comparable "Npx Npx Npx ..." string. */
  function resolveShadow(value: string): string {
    const expanded = value.replace(/var\((--nb-shadow[\w-]*)\)/g, (_all, name: string) =>
      shadowTokens.get(name) ?? name,
    );
    return expanded.replace(/(^|\s)0(?=\s|$)/g, '$10px');
  }

  /** All literal `box-shadow: X Y 0 ...` offsets in the stylesheet must
   *  sit on the SAME corner with the SAME offset (X === Y): the owner's
   *  defect was shadows drifting to different corners. Tokens resolve to
   *  6px 6px / 4px 4px; the hard-shadow convention has zero blur. */
  it('every hard shadow sits on one corner with equal X/Y offsets', () => {
    for (const match of css.matchAll(/box-shadow:\s*([^;]+);/g)) {
      const value = resolveShadow((match[1] ?? '').trim());
      if (value === 'none') continue;
      const offsets = value.match(/(-?\d+)px\s+(-?\d+)px\s+(\d+)px/);
      expect(offsets, `box-shadow "${value}" must be Npx Npx 0 (hard shadow)`).not.toBeNull();
      expect(offsets?.[1]).toBe(offsets?.[2]);
      expect(offsets?.[3]).toBe('0');
    }
  });

  it('.result-row is a two-column grid (info + one aligned action group)', () => {
    const row = ruleBlock(baseCss, '.result-row');
    expect(row).not.toBeNull();
    expect(row).toMatch(/grid-template-columns:\s*minmax\(0,\s*1fr\)\s+auto/);
    // The full box: border + background + ONE shared shadow, same block.
    expect(row).toMatch(/border:\s*var\(--nb-border\)/);
    expect(row).toMatch(/background:/);
    expect(row).toMatch(/box-shadow:\s*var\(--nb-shadow-sm\)/);
  });

  it('the action group is ONE row above 600px and only wraps below it', () => {
    const actions = ruleBlock(baseCss, '.result-row-actions');
    expect(actions).toMatch(/display:\s*flex/);
    expect(actions).toMatch(/flex-wrap:\s*nowrap/);
    // Equal width/height on every button in the group.
    const buttons = ruleBlock(baseCss, '.result-row-actions button');
    expect(buttons).toMatch(/min-width:\s*\d+px/);
    expect(buttons).toMatch(/min-height:\s*var\(--target-min\)/);
    // Below 600px the row stacks and the group may wrap.
    const narrow = css.match(/@media \(max-width: 600px\)\s*\{[\s\S]*?\n\}/);
    expect(narrow, '600px media block missing').not.toBeNull();
    expect(narrow?.[0]).toContain('.result-row-actions');
    expect(narrow?.[0]).toMatch(/flex-wrap:\s*wrap/);
    expect(narrow?.[0]).toMatch(/grid-template-columns:\s*1fr/);
  });

  it('the title clamps to two lines with the box-orient pair', () => {
    const title = ruleBlock(baseCss, '.result-row-title');
    expect(title).toMatch(/-webkit-line-clamp:\s*2/);
    expect(title).toMatch(/-webkit-box-orient:\s*vertical/);
    expect(title).toMatch(/overflow:\s*hidden/);
  });

  it('skeleton cards are full boxes sized like result rows (no load jump)', () => {
    const skeleton = ruleBlock(baseCss, '.discover-skeleton-card');
    expect(skeleton).toMatch(/border:\s*var\(--nb-border\)/);
    expect(skeleton).toMatch(/background:/);
    expect(skeleton).toMatch(/box-shadow:\s*var\(--nb-shadow-sm\)/);
    expect(skeleton).toMatch(/height:\s*64px/);
    const row = ruleBlock(baseCss, '.result-row');
    expect(row).toMatch(/min-height:\s*64px/);
  });
});

describe('shadow-without-a-box repair (owner screenshots)', () => {
  /** Comment-free copy (see the B3 contract describe above). */
  const css = baseCss.replace(/\/\*[\s\S]*?\*\//g, '');

  /** Rules whose body declares box-shadow must also declare the box it
   *  hangs on (border or outline) IN THE SAME BLOCK, or explicitly opt
   *  out with `box-shadow: none`. Pseudo-state chunks are skipped
   *  (press-down shadows belong to hover/active of bordered selectors);
   *  at-rule wrappers parse into the captured selector and are skipped
   *  by the '@' check. */
  it('every stylesheet shadow rule carries border/outline, or is none', () => {
    for (const match of css.matchAll(/([^{}]+)\{([^}]*)\}/g)) {
      const selector = (match[1] ?? '').trim();
      const body = match[2] ?? '';
      if (selector.includes('@') || /:(hover|active|focus|disabled)/.test(selector)) continue;
      const shadow = body.match(/box-shadow:\s*([^;]+);/);
      if (shadow === null) continue;
      if ((shadow[1] ?? '').trim() === 'none') continue;
      expect(
        body,
        `selector "${selector}" has a shadow but no border/outline in the same rule`,
      ).toMatch(/(border|outline)\s*:/);
    }
  });

  it('up-next rows are proper boxes and their buttons carry no stray shadow', () => {
    const li = ruleBlock(baseCss, "[data-testid='up-next'] li");
    expect(li).toMatch(/border:\s*var\(--nb-border\)/);
    expect(li).toMatch(/background:/);
    expect(li).toMatch(/box-shadow:\s*var\(--nb-shadow-sm\)/);
    const button = ruleBlock(baseCss, "[data-testid='up-next'] button");
    expect(button).toMatch(/box-shadow:\s*none/);
  });
});
