// @vitest-environment jsdom
/** P1.2: the tray command → playback-action mapping. The bridge and the
 *  playback context are mocked; the real event listener is never opened. */
import { act, render } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { TrayBridge } from './TrayBridge';

const mocks = vi.hoisted(() => ({
  togglePlay: vi.fn(),
  next: vi.fn(),
  onTrayCommand: vi.fn(),
}));

vi.mock('../bridge', () => ({
  onTrayCommand: mocks.onTrayCommand,
}));
vi.mock('./PlaybackProvider', () => ({
  usePlayback: () => ({ actions: { togglePlay: mocks.togglePlay, next: mocks.next } }),
}));

describe('TrayBridge (P1.2)', () => {
  it('maps play_pause to togglePlay and next to next(); unlistens on unmount', async () => {
    let fire: ((command: 'play_pause' | 'next') => void) | undefined;
    const unlisten = vi.fn();
    mocks.onTrayCommand.mockImplementation((handler: (c: 'play_pause' | 'next') => void) => {
      fire = handler;
      return Promise.resolve(unlisten);
    });
    const { unmount } = render(<TrayBridge />);
    await vi.waitFor(() => expect(fire).toBeDefined());
    act(() => fire!('play_pause'));
    act(() => fire!('next'));
    expect(mocks.togglePlay).toHaveBeenCalledTimes(1);
    expect(mocks.next).toHaveBeenCalledTimes(1);
    unmount();
    expect(unlisten).toHaveBeenCalledTimes(1);
  });
});
