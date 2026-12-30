// @vitest-environment jsdom
/** Unit tests for the shared transport row (always-full mode). */
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { TRANSPORT_LABELS, TransportButtons } from './TransportButtons';

afterEach(cleanup);

type Props = Parameters<typeof TransportButtons>[0];

function renderRow(overrides: Partial<Props> = {}): void {
  render(
    <TransportButtons
      onPrevious={vi.fn()}
      onNext={vi.fn()}
      onSeek={vi.fn()}
      playing={false}
      onTogglePlay={vi.fn()}
      {...overrides}
    />,
  );
}

describe('TransportButtons (full transport everywhere)', () => {
  it('renders all six core controls in the canonical order', () => {
    renderRow();
    const labels = screen
      .getAllByRole('button')
      .map((button) => button.getAttribute('aria-label'));
    expect(labels).toEqual([
      TRANSPORT_LABELS.previous,
      TRANSPORT_LABELS.back,
      'Play',
      TRANSPORT_LABELS.forward,
      TRANSPORT_LABELS.next,
    ]);
  });

  it('previous and next always exist AND the seek steps are real buttons', () => {
    const onPrevious = vi.fn();
    const onNext = vi.fn();
    const onSeek = vi.fn();
    renderRow({ onPrevious, onNext, onSeek });
    fireEvent.click(screen.getByRole('button', { name: 'Previous track' }));
    expect(onPrevious).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole('button', { name: 'Next track' }));
    expect(onNext).toHaveBeenCalledTimes(1);
    // The ±10 s buttons sit BETWEEN the queue buttons (never replace them).
    fireEvent.click(screen.getByRole('button', { name: 'Back 10 seconds' }));
    expect(onSeek).toHaveBeenCalledWith(-10);
    fireEvent.click(screen.getByRole('button', { name: 'Forward 10 seconds' }));
    expect(onSeek).toHaveBeenLastCalledWith(10);
  });

  it('a disabled Next greys out with the tooltip and never fires', () => {
    const onNext = vi.fn();
    renderRow({ onNext, nextDisabled: true, nextDisabledReason: 'End of the list' });
    const next = screen.getByRole('button', { name: 'Next track' }) as HTMLButtonElement;
    expect(next.disabled).toBe(true);
    expect(next.getAttribute('title')).toBe('End of the list');
    fireEvent.click(next);
    expect(onNext).not.toHaveBeenCalled();
  });

  it('play/pause label and glyph follow the playing state and toggle', () => {
    const onTogglePlay = vi.fn();
    renderRow({ onTogglePlay, playing: false });
    fireEvent.click(screen.getByRole('button', { name: 'Play' }));
    expect(onTogglePlay).toHaveBeenCalledTimes(1);
    cleanup();
    renderRow({ onTogglePlay, playing: true });
    expect(screen.getByRole('button', { name: 'Pause' })).toBeTruthy();
  });

  it('compact tightens the type but keeps the touch target', () => {
    renderRow({ compact: true });
    const button = screen.getByRole('button', { name: 'Play' });
    expect(button.style.minHeight).toBe('var(--target-min)');
    expect(button.style.fontSize).toBe('0.9em');
  });

  it('renders the repeat and shuffle slots after Next', () => {
    renderRow({
      repeatSlot: (
        <button type="button" aria-label="Repeat: off">
          ↻ Repeat: off
        </button>
      ),
      shuffleSlot: (
        <button type="button" aria-label="Shuffle off">
          ⇄ Shuffle off
        </button>
      ),
    });
    const labels = screen
      .getAllByRole('button')
      .map((button) => button.getAttribute('aria-label'));
    expect(labels.at(-2)).toBe('Repeat: off');
    expect(labels.at(-1)).toBe('Shuffle off');
  });

  it('omits the slots entirely when none are passed (compact rows)', () => {
    renderRow();
    expect(screen.getAllByRole('button')).toHaveLength(5);
  });
});
