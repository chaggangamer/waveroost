// @vitest-environment jsdom
/** P1.2 routing tests for onTrayCommand — jsdom, because the webview is
 *  simulated via the __TAURI_INTERNALS__ global that isTauri() checks
 *  (node cannot hold that global: isTauri() is false there by design). */
import { afterEach, describe, expect, it, vi } from 'vitest';

const trayListen = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/event', () => ({
  listen: trayListen,
}));

import { BridgeUnavailableError } from './index';

describe('onTrayCommand routing (P1.2)', () => {
  afterEach(() => {
    delete (window as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
    trayListen.mockReset();
  });

  it('routes only known tray commands to the handler', async () => {
    (window as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__ = {};
    const received: string[] = [];
    let fire: ((payload: string) => void) | undefined;
    trayListen.mockImplementation(
      (_event: string, handler: (e: { payload: string }) => void) => {
        fire = (payload) => handler({ payload });
        return Promise.resolve(() => undefined);
      },
    );
    const { onTrayCommand } = await import('./index');
    const unlisten = await onTrayCommand((command) => received.push(command));
    fire!('play_pause');
    fire!('next');
    fire!('garbage');
    expect(received).toEqual(['play_pause', 'next']);
    expect(trayListen).toHaveBeenCalledWith('tray://command', expect.any(Function));
    expect(typeof unlisten).toBe('function');
  });

  it('rejects outside the webview like every bridge call', async () => {
    const { onTrayCommand } = await import('./index');
    await expect(onTrayCommand(() => undefined)).rejects.toBeInstanceOf(BridgeUnavailableError);
  });
});
