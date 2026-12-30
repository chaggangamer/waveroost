import { describe, expect, it } from 'vitest';
import {
  SEEK_STEP_SECONDS,
  VOLUME_STEP,
  videoShortcutAction,
} from './videoShortcuts';

describe('videoShortcutAction (V5 keyboard shortcuts)', () => {
  it('binds space, m, l and the arrows', () => {
    expect(videoShortcutAction(' ', true)).toBe('toggle-play');
    expect(videoShortcutAction('m', true)).toBe('toggle-mute');
    expect(videoShortcutAction('l', true)).toBe('cycle-loop');
    expect(videoShortcutAction('ArrowLeft', true)).toBe('seek-back');
    expect(videoShortcutAction('ArrowRight', true)).toBe('seek-forward');
    expect(videoShortcutAction('ArrowUp', true)).toBe('volume-up');
    expect(videoShortcutAction('ArrowDown', true)).toBe('volume-down');
  });

  it('binds nothing when nothing is loaded', () => {
    expect(videoShortcutAction(' ', false)).toBeNull();
    expect(videoShortcutAction('m', false)).toBeNull();
  });

  it('ignores unbound keys', () => {
    expect(videoShortcutAction('k', true)).toBeNull();
    expect(videoShortcutAction('Escape', true)).toBeNull();
    expect(videoShortcutAction('Enter', true)).toBeNull();
  });

  it('exposes the shared seek/volume steps', () => {
    expect(SEEK_STEP_SECONDS).toBe(5);
    expect(VOLUME_STEP).toBe(5);
  });
});
