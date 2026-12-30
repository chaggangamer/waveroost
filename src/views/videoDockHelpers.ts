/**
 * Pure geometry and mode helpers for the docked video player (V2).
 *
 * Compliance shape (ADR 004): the player is ALWAYS visible while it plays.
 * "Minimize" therefore means a docked mini player — the same player moved
 * to a corner of the app — never hiding it. The layout switch moves the
 * host CONTAINER only (CSS); the iframe element itself is never reparented,
 * because reparenting an iframe reloads it and would interrupt playback.
 */

export type DockMode = 'full' | 'mini';

/** Hard floors from the compliance rules: the player is never smaller than
 *  200 x 200 while it plays. */
export const MINI_MIN_WIDTH = 200;
export const MINI_MIN_HEIGHT = 200;

/** The suggested mini size (16:9 at 320 wide). The height is clamped up to
 *  the hard floor, so the actual default is 320 x 200. */
export const MINI_DEFAULT_WIDTH = 320;
export const MINI_DEFAULT_HEIGHT = clampMiniSize(MINI_DEFAULT_WIDTH, 180).height;

/** Gap between the docked player and the window corner. */
export const MINI_MARGIN = 16;
/** Height of the persistent bottom transport bar (base.css .mini-player);
 *  the dock must never overlap it. */
export const BOTTOM_BAR_CLEARANCE = 64;

/** The four corners a dragged dock can snap to. */
export type DockCorner = 'top-left' | 'top-right' | 'bottom-left' | 'bottom-right';

/** The corner whose quadrant contains the point. */
export function nearestDockCorner(
  x: number,
  y: number,
  viewportWidth: number,
  viewportHeight: number,
): DockCorner {
  const rightHalf = x >= viewportWidth / 2;
  const bottomHalf = y >= viewportHeight / 2;
  if (rightHalf && bottomHalf) return 'bottom-right';
  if (rightHalf) return 'top-right';
  if (bottomHalf) return 'bottom-left';
  return 'top-left';
}

/** Clamp a drag offset so at least half the player stays on screen.
 *  `reserveRightPx` (an open queue drawer's width) pulls
 *  the right limit in so the dock never lands over the drawer. */
export function clampDockDrag(
  x: number,
  y: number,
  viewportWidth: number,
  viewportHeight: number,
  playerWidth: number,
  playerHeight: number,
  reserveRightPx: number = 0,
): { x: number; y: number } {
  const minX = -playerWidth / 2;
  const maxX =
    reserveRightPx > 0
      ? Math.max(minX, viewportWidth - reserveRightPx - MINI_MARGIN - playerWidth)
      : viewportWidth - playerWidth / 2;
  const minY = -playerHeight / 2;
  const maxY = viewportHeight - playerHeight / 2;
  return {
    x: Math.min(Math.max(x, minX), Math.max(minX, maxX)),
    y: Math.min(Math.max(y, minY), Math.max(minY, maxY)),
  };
}

export function clampMiniSize(width: number, height: number): { width: number; height: number } {
  return {
    width: Math.max(MINI_MIN_WIDTH, Math.floor(width)),
    height: Math.max(MINI_MIN_HEIGHT, Math.floor(height)),
  };
}

export interface DockRect {
  top: number;
  left: number;
  width: number;
  height: number;
}

export interface DockStyle {
  position: 'fixed';
  top?: number;
  left?: number;
  right?: number;
  bottom?: number;
  width?: number;
  height?: number;
}

/** Where the persistent host container sits. `full` pins it exactly over
 *  the Video view's slot; anything else (mini, or the Video view hidden)
 *  docks it in a corner ABOVE the persistent transport bar (the bar is
 *  BOTTOM_BAR_CLEARANCE tall at bottom 0 — the dock must never overlap it).
 *  `drag` (px offsets for the dragged container) and `corner` support
 *  dragging with corner snapping; the defaults keep the bottom-right
 *  corner. */
export function dockedRect(
  mode: DockMode,
  slot: DockRect | null,
  drag: { x: number; y: number } | null = null,
  corner: DockCorner = 'bottom-right',
  reserveRightPx: number = 0,
): DockStyle {
  if (
    mode === 'full' &&
    slot !== null &&
    slot.width > 0 &&
    slot.height > 0 &&
    Number.isFinite(slot.top) &&
    Number.isFinite(slot.left)
  ) {
    return { position: 'fixed', top: slot.top, left: slot.left, width: slot.width, height: slot.height };
  }
  // With the queue drawer open the right margin grows by
  // the drawer width, so a right-anchored dock cannot cover it.
  const style: DockStyle = {
    position: 'fixed',
    right: MINI_MARGIN + reserveRightPx,
    bottom: MINI_MARGIN + BOTTOM_BAR_CLEARANCE,
    width: MINI_DEFAULT_WIDTH,
  };
  if (drag !== null) {
    delete style.right;
    delete style.bottom;
    style.left = drag.x;
    style.top = drag.y;
  } else if (corner !== 'bottom-right') {
    delete style.right;
    delete style.bottom;
    if (corner === 'top-left' || corner === 'bottom-left') {
      style.left = MINI_MARGIN;
    } else {
      style.right = MINI_MARGIN;
    }
    if (corner === 'top-left' || corner === 'top-right') {
      style.top = MINI_MARGIN;
    } else {
      style.bottom = MINI_MARGIN + BOTTOM_BAR_CLEARANCE;
    }
  }
  return style;
}

/** The user's layout preference holds only while the Video view (and its
 *  slot) exists; navigating away docks the player automatically so it
 *  stays visible. */
export function effectiveMode(mode: DockMode, slotRegistered: boolean): DockMode {
  if (mode === 'full' && slotRegistered) return 'full';
  return 'mini';
}

/** P1.1 resume points for local (own-video) playback, per file id. The
 *  dock's <video> element can remount when the dock changes layout (tab
 *  switches, drag, resize) or when the whole provider remounts; the
 *  store survives both, so a tab switch never restarts the video at
 *  0:00. Module-scope singleton on purpose — same lifetime policy as
 *  videoTabStore (per app session). */
export interface LocalVideoResume {
  time: number;
  playing: boolean;
}

const localVideoResumeMap = new Map<number, LocalVideoResume>();

export function localVideoResumeSet(fileId: number, resume: LocalVideoResume): void {
  localVideoResumeMap.set(fileId, resume);
}

export function localVideoResumeGet(fileId: number): LocalVideoResume | undefined {
  return localVideoResumeMap.get(fileId);
}

/** Explicit close forgets the file's progress: a reopened dock starts
 *  clean (the position/duration reset in close() has the same intent). */
export function localVideoResumeDelete(fileId: number | undefined): void {
  if (fileId !== undefined) localVideoResumeMap.delete(fileId);
}
