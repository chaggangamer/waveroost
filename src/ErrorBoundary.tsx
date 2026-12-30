// @vitest-environment jsdom
/**
 * Top-level error boundary (F2): a render crash must never blank the
 * whole window. The fallback offers a recoverable screen, logs the error
 * to the console (no paths, no personal data), and never rethrows.
 */
import { Component, type ReactNode } from 'react';

interface ErrorBoundaryState {
  message: string | null;
}

/**
 * Absolute-path tokens must never reach the screen or the log: crash
 * messages can embed them (IPC and filesystem errors quote full paths,
 * which leak the machine's user name). Windows drive paths, UNC shares
 * and POSIX home paths are replaced in place; the rest of the message
 * stays readable for diagnosis.
 */
function redactPaths(text: string): string {
  return text
    .replace(/[A-Za-z]:\\[^\s'"*)\]]+/g, '[path removed]')
    .replace(/\\\\[^\s'"*)\]]+/g, '[path removed]')
    .replace(/\/(?:Users|home)\/[^\s'"*)\]]+/g, '[path removed]');
}

export class ErrorBoundary extends Component<
  { children: ReactNode },
  ErrorBoundaryState
> {
  state: ErrorBoundaryState = { message: null };

  static getDerivedStateFromError(error: unknown): ErrorBoundaryState {
    const message =
      error instanceof Error
        ? redactPaths(error.message)
        : 'unexpected error';
    return { message };
  }

  componentDidCatch(error: unknown): void {
    // Console only — no telemetry, no paths, no personal data.
    console.error(
      'A view crashed; showing the recoverable screen. Cause:',
      error instanceof Error ? redactPaths(error.message) : String(error),
    );
  }

  render(): ReactNode {
    if (this.state.message === null) {
      return this.props.children;
    }
    return (
      <div
        role="alert"
        style={{
          margin: 'auto',
          maxWidth: 560,
          padding: 'var(--space-5, 24px)',
          textAlign: 'center',
        }}
      >
        <h2 style={{ fontSize: 'var(--font-size-lg, 18px)' }}>
          Something went wrong in this view
        </h2>
        <p style={{ color: 'var(--fg-muted, #888)' }}>{this.state.message}</p>
        <button
          type="button"
          onClick={() => {
            this.setState({ message: null });
          }}
          style={{ minHeight: 'var(--target-min, 40px)' }}
        >
          Reload view
        </button>
      </div>
    );
  }
}
