import { describe, expect, it } from 'vitest';
import {
  BOTTOM_BAR_CLEARANCE,
  clampDockDrag,
  clampMiniSize,
  dockedRect,
  effectiveMode,
  MINI_DEFAULT_HEIGHT,
  MINI_DEFAULT_WIDTH,
  MINI_MARGIN,
  MINI_MIN_HEIGHT,
  MINI_MIN_WIDTH,
  nearestDockCorner,
} from './videoDockHelpers';

describe('mini player size floors (compliance: never below 200x200)', () => {
  it('defaults to 320x180 suggested size clamped up to the hard floor', () => {
    expect(MINI_MIN_WIDTH).toBe(200);
    expect(MINI_MIN_HEIGHT).toBe(200);
    expect(MINI_DEFAULT_WIDTH).toBe(320);
    // The 16:9 suggestion (180) is below the hard 200x200 floor, so the
    // clamp raises it — the floor is the rule, the 320x180 is the wish.
    expect(MINI_DEFAULT_HEIGHT).toBe(clampMiniSize(MINI_DEFAULT_WIDTH, 180).height);
    expect(MINI_DEFAULT_HEIGHT).toBeGreaterThanOrEqual(MINI_MIN_HEIGHT);
    expect(clampMiniSize(320, 180)).toEqual({ width: 320, height: 200 });
    expect(clampMiniSize(160, 90)).toEqual({ width: 200, height: 200 });
    expect(clampMiniSize(480, 270)).toEqual({ width: 480, height: 270 });
  });
});

describe('dockedRect (where the persistent host sits)', () => {
  it('mini: fixed in the bottom-right corner ABOVE the transport bar', () => {
    const rect = dockedRect('mini', null);
    expect(rect).toMatchObject({
      position: 'fixed',
      right: MINI_MARGIN,
      width: MINI_DEFAULT_WIDTH,
    });
    // The transport bar is 64 px tall at bottom 0; the dock
    // must clear it by the margin, never overlap it.
    expect(rect.bottom).toBeGreaterThanOrEqual(64 + MINI_MARGIN);
    expect(BOTTOM_BAR_CLEARANCE).toBe(64);
  });

  it('full: fixed exactly over the Video view slot', () => {
    const slot = { top: 120, left: 260, width: 640, height: 360 };
    expect(dockedRect('full', slot)).toEqual({ position: 'fixed', ...slot });
  });

  it('full requested while the Video view is hidden falls back to the dock', () => {
    expect(dockedRect('full', null)).toEqual(dockedRect('mini', null));
    expect(dockedRect('full', { top: 0, left: 0, width: 0, height: 0 })).toEqual(
      dockedRect('mini', null),
    );
  });

  it('drag offsets snap to the nearest corner and clamp on-screen', () => {
    expect(nearestDockCorner(100, 80, 1280, 720)).toBe('top-left');
    expect(nearestDockCorner(1200, 700, 1280, 720)).toBe('bottom-right');
    expect(nearestDockCorner(100, 700, 1280, 720)).toBe('bottom-left');
    expect(nearestDockCorner(1200, 80, 1280, 720)).toBe('top-right');
    const clamped = clampDockDrag(-9999, 9999, 1280, 720, MINI_DEFAULT_WIDTH, 200);
    expect(clamped.x).toBeLessThanOrEqual(1280 - MINI_DEFAULT_WIDTH / 2);
    expect(clamped.x).toBeGreaterThanOrEqual(-MINI_DEFAULT_WIDTH / 2);
    expect(clamped.y).toBeLessThanOrEqual(720);
    expect(clamped.y).toBeGreaterThanOrEqual(-200);
  });
});

describe('effectiveMode (the user preference meets reality)', () => {
  it('stays full only when the Video view slot is registered', () => {
    expect(effectiveMode('full', true)).toBe('full');
    expect(effectiveMode('full', false)).toBe('mini');
    expect(effectiveMode('mini', true)).toBe('mini');
    expect(effectiveMode('mini', false)).toBe('mini');
  });
});

describe("queue drawer reservation: the dock never covers the open drawer", () => {
  it("mini: right-anchored placement shifts left of an open drawer", () => {
    const base = dockedRect("mini", null);
    const reserved = dockedRect("mini", null, null, "bottom-right", 360);
    expect(reserved.right).toBe(MINI_MARGIN + 360);
    // Bottom clearance to the transport bar is unchanged.
    expect(reserved.bottom).toBe(base.bottom);
  });

  it("drag clamps fully left of the open drawer", () => {
    // 1280x720 viewport, 360 px drawer, 320x200 player: the dock's right
    // edge must stay clear of drawer + margin.
    const clamped = clampDockDrag(1200, 400, 1280, 720, 320, 200, 360);
    expect(clamped.x + 320).toBeLessThanOrEqual(1280 - 360 - MINI_MARGIN);
    // Without a reserve the dock may still use the half-on-screen range.
    const free = clampDockDrag(1200, 400, 1280, 720, 320, 200, 0);
    expect(free.x).toBeGreaterThan(clamped.x);
  });

  it("zero reserve keeps the current geometry", () => {
    expect(dockedRect("mini", null, null, "bottom-right", 0)).toEqual(
      dockedRect("mini", null),
    );
  });
});
