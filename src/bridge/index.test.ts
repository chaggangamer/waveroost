import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  BridgeUnavailableError,
  catalogCancel,
  catalogDownload,
  catalogSearch,
  getAppInfo,
  isTauri,
  linkAdd,
  linkDelete,
  linkList,
  linkOpenExternal,
  linkVideoId,
} from './index';

describe('bridge boundary', () => {
  it('reports non-Tauri environment outside the webview', () => {
    expect(isTauri()).toBe(false);
  });

  it('refuses to invoke commands outside the webview', async () => {
    await expect(getAppInfo()).rejects.toBeInstanceOf(BridgeUnavailableError);
  });

  it('names the bridge error class for UI branching', () => {
    const err = new BridgeUnavailableError();
    expect(err.name).toBe('BridgeUnavailableError');
  });

  it('refuses the link commands outside the webview (ADR 002 boundary)', async () => {
    await expect(
      linkAdd('https://youtu.be/dQw4w9WgXcQ', ''),
    ).rejects.toBeInstanceOf(BridgeUnavailableError);
    await expect(linkList()).rejects.toBeInstanceOf(BridgeUnavailableError);
    await expect(linkDelete(1)).rejects.toBeInstanceOf(BridgeUnavailableError);
    await expect(linkOpenExternal(1)).rejects.toBeInstanceOf(BridgeUnavailableError);
    // The embed path goes through its own command, which re-validates the
    // stored row in Rust (ADR 004).
    await expect(linkVideoId(1)).rejects.toBeInstanceOf(BridgeUnavailableError);
  });

  it('refuses the catalog commands outside the webview (ADR 003 boundary)', async () => {
    await expect(catalogSearch('test', 1)).rejects.toBeInstanceOf(
      BridgeUnavailableError,
    );
    await expect(catalogCancel()).rejects.toBeInstanceOf(BridgeUnavailableError);
    // Non-async function: the early guard throws synchronously, before the
    // Tauri Channel (which needs `window`) is constructed.
    expect(() =>
      catalogDownload('fixture-id', 'CC BY 3.0', () => {}),
    ).toThrow(BridgeUnavailableError);
  });
});

// P1.2: the tray command listener. The event module is mocked; the
// webview itself is simulated via the internals global that isTauri()
// checks.
const trayListen = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/event', () => ({
  listen: trayListen,
}));

describe('tray command bridge (P1.2)', () => {
  afterEach(() => {
    trayListen.mockReset();
  });

  // The routing tests live in onTrayCommand.test.ts (jsdom — this file
  // runs in node, where isTauri() is false by definition and a webview
  // cannot be simulated).
  it('rejects outside the webview like every bridge call', async () => {
    const { onTrayCommand } = await import('./index');
    await expect(onTrayCommand(() => undefined)).rejects.toBeInstanceOf(BridgeUnavailableError);
  });
});
