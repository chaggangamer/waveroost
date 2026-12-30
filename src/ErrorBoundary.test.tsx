// @vitest-environment jsdom
/**
 * Top-level error boundary (F2): a render crash must never blank the
 * whole window. The fallback offers a recoverable screen, logs the error
 * to the console (no paths, no personal data), and never rethrows.
 */
import { act, cleanup, render } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ErrorBoundary } from './ErrorBoundary';

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

function Boom(): never {
  throw new Error('kaboom during render');
}

describe('ErrorBoundary (F2: a crash must not blank the app)', () => {
  it('renders the recoverable fallback with a reload action', () => {
    const errorSpy = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const { getByRole, getByText } = render(
      <ErrorBoundary>
        <Boom />
      </ErrorBoundary>,
    );
    expect(getByText(/something went wrong/i)).toBeTruthy();
    expect(getByRole('button', { name: /reload view/i })).toBeTruthy();
    // The error is logged (dev observability) without leaking paths.
    expect(errorSpy).toHaveBeenCalled();
  });

  it('shows the plain error message text but never rethrows', () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const { getByText } = render(
      <ErrorBoundary>
        <Boom />
      </ErrorBoundary>,
    );
    expect(getByText('kaboom during render')).toBeTruthy();
  });

  it('recovers when Reload view is pressed (the crash was transient)', () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    let shouldThrow = true;
    function MaybeBoom(): string {
      if (shouldThrow) throw new Error('transient');
      return 'recovered';
    }
    const view = render(
      <ErrorBoundary>
        <MaybeBoom />
      </ErrorBoundary>,
    );
    expect(view.getByText('transient')).toBeTruthy();
    shouldThrow = false;
    act(() => {
      view.getByRole('button', { name: /reload view/i }).click();
    });
    expect(view.getByText('recovered')).toBeTruthy();
  });

  it('renders children normally when nothing throws', () => {
    const { getByText } = render(
      <ErrorBoundary>
        <p>fine</p>
      </ErrorBoundary>,
    );
    expect(getByText('fine')).toBeTruthy();
  });

  it('never shows filesystem paths from an error message on the screen', () => {
    const errorSpy = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const leak =
      "Cannot read settings: ENOENT: no such file or directory, open 'C:\\Users\\someone\\AppData\\Roaming\\settings.json'";
    function LeakyBoom(): never {
      throw new Error(leak);
    }
    render(
      <ErrorBoundary>
        <LeakyBoom />
      </ErrorBoundary>,
    );
    const screen = document.body.textContent ?? '';
    // No absolute path reaches the recoverable screen.
    expect(screen).not.toContain('C:\\Users\\someone');
    // The rest of the message stays useful for diagnosis.
    expect(screen).toContain('ENOENT');
    // The boundary's own log honors the same no-paths rule. (React's dev
    // build additionally logs the raw error itself — dev-only behavior
    // outside this component's control, absent from production builds.)
    const boundaryLogged = errorSpy.mock.calls
      .filter((args) => String(args[0]).includes('A view crashed'))
      .map((args) => args.join(' '))
      .join('\n');
    expect(boundaryLogged).not.toContain('C:\\Users\\someone');
    expect(boundaryLogged).toContain('ENOENT');
  });
});

// Mocks for the Video dock subtree test below. vi.mock/vi.hoisted only work
// at the module's top level. They are partial on purpose: the dock imports
// much more from these modules, and a missing export throws on access.
// The tests above never import these modules, so the mocks are inert there.
const dockMocks = vi.hoisted(() => ({
  linkVideoId: vi.fn(),
  videoPlayEvent: vi.fn(() => Promise.resolve()),
  linkOpenExternal: vi.fn(),
  pause: vi.fn(),
  videoGate: { register: vi.fn(), clear: vi.fn(), pauseActive: vi.fn() },
}));
vi.mock('./bridge', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./bridge')>()),
  linkVideoId: dockMocks.linkVideoId,
  videoPlayEvent: dockMocks.videoPlayEvent,
  linkOpenExternal: dockMocks.linkOpenExternal,
}));
vi.mock('./playback/PlaybackProvider', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./playback/PlaybackProvider')>()),
  usePlayback: () => ({ actions: { pause: dockMocks.pause } }),
}));
vi.mock('./views/youtubeController', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./views/youtubeController')>()),
  videoGate: dockMocks.videoGate,
}));

describe('ErrorBoundary around the Video dock subtree (D2)', () => {
  // Regression (D2): a crash thrown while rendering inside the Video
  // panel's subtree (here: inside the dock provider) must land on the
  // recoverable screen — never a blank window — and must not leak the
  // filesystem path quoted by the failing IPC error.
  it('a Video-subtree render crash shows the recoverable screen with paths redacted', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const { VideoDockProvider } = await import('./views/VideoDock');
    function CrashyVideoPanel(): never {
      throw new Error(
        "Cannot load video: EACCES: permission denied, open 'C:\\Users\\someone\\Music\\clip.mp4'",
      );
    }
    const { getByRole, getByText } = render(
      <ErrorBoundary>
        <VideoDockProvider>
          <CrashyVideoPanel />
        </VideoDockProvider>
      </ErrorBoundary>,
    );
    await Promise.resolve();
    // The recoverable screen — not a blank window.
    expect(getByText(/something went wrong in this view/i)).toBeTruthy();
    expect(getByRole('button', { name: /reload view/i })).toBeTruthy();
    // The IPC error's absolute path never reaches the screen; the useful
    // part of the message does.
    const screen = document.body.textContent ?? '';
    expect(screen).not.toContain('C:\\Users\\someone');
    expect(screen).toContain('EACCES');
  });
});
