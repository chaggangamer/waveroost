import { useEffect, useRef, useState } from 'react';
import { formatMs } from '../playback/format';
import { usePlayback } from '../playback/PlaybackProvider';
import { useLyrics } from '../lyrics/useLyrics';

/**
 * Batch D — the synchronized lyrics panel inside Now Playing. Line-level
 * highlighting only (LRC is a line-level format — word-level sync is never
 * faked). Manual scrolling pauses follow; a floating button returns to the
 * current line. Every timestamped line is click-to-seek through the real
 * engine.
 */

/** True when the OS asks for reduced motion (also covers scroll behavior). */
function prefersReducedMotion(): boolean {
  return window.matchMedia('(prefers-reduced-motion: reduce)').matches;
}

export function LyricsPanel() {
  const { state, activeIndex } = useLyrics();
  const { actions } = usePlayback();
  const [follow, setFollow] = useState(true);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const programmaticRef = useRef(false);
  const programmaticTimerRef = useRef<number | null>(null);

  // Auto-follow the active line while the user has not taken over.
  useEffect(() => {
    if (!follow || activeIndex < 0) return;
    const container = scrollRef.current;
    if (container === null) return;
    const el = container.querySelector<HTMLElement>(
      `[data-line-index="${activeIndex}"]`,
    );
    if (el === null) return;
    programmaticRef.current = true;
    el.scrollIntoView({
      block: 'center',
      behavior: prefersReducedMotion() ? 'auto' : 'smooth',
    });
    if (programmaticTimerRef.current !== null) {
      window.clearTimeout(programmaticTimerRef.current);
    }
    programmaticTimerRef.current = window.setTimeout(() => {
      programmaticRef.current = false;
    }, 400);
  }, [activeIndex, follow, state]);

  // New track lyrics: restore follow and start at the top.
  useEffect(() => {
    setFollow(true);
    const container = scrollRef.current;
    if (container !== null) container.scrollTop = 0;
  }, [state]);

  useEffect(() => {
    return () => {
      if (programmaticTimerRef.current !== null) {
        window.clearTimeout(programmaticTimerRef.current);
      }
    };
  }, []);

  if (state.kind === 'unavailable') return null;

  if (state.kind === 'loading') {
    return (
      <section className="lyrics-panel" aria-label="Lyrics" data-testid="lyrics-panel">
        <div className="lyrics-scroll" aria-hidden="true">
          {Array.from({ length: 6 }, (_, i) => (
            <div key={i} className="lyr-skeleton" style={{ width: `${88 - i * 9}%` }} />
          ))}
        </div>
      </section>
    );
  }

  if (state.kind === 'missing') {
    return (
      <section
        className="lyrics-panel lyrics-panel-quiet"
        aria-label="Lyrics"
        data-testid="lyrics-panel"
      >
        <p className="lyr-missing" role="status">
          No lyrics for this track. Add a matching <code>.lrc</code> file next
          to the audio file to see synchronized lyrics.
        </p>
      </section>
    );
  }

  const lines = state.parsed.lines;

  return (
    <section className="lyrics-panel" aria-label="Lyrics" data-testid="lyrics-panel">
      <div
        className="lyrics-scroll"
        ref={scrollRef}
        onScroll={() => {
          if (!programmaticRef.current) setFollow(false);
        }}
      >
        <ul className="lyr-list">
          {lines.map((line, index) => {
            const rel =
              index === activeIndex ? 'active' : index < activeIndex ? 'past' : 'future';
            const label =
              line.text.length > 0
                ? `Seek to ${formatMs(line.timeMs)}: ${line.text}`
                : `Seek to ${formatMs(line.timeMs)} (instrumental)`;
            return (
              <li key={`${line.timeMs}-${index}`}>
                <button
                  type="button"
                  data-line-index={index}
                  className={`lyr-line lyr-${rel}${line.text.length === 0 ? ' lyr-instrumental' : ''}`}
                  aria-current={index === activeIndex ? 'true' : undefined}
                  aria-label={label}
                  title={label}
                  onClick={() => actions.seek(line.timeMs)}
                >
                  {line.text.length > 0 ? line.text : '♪'}
                </button>
              </li>
            );
          })}
        </ul>
      </div>
      {!follow ? (
        <button
          type="button"
          className="lyr-follow-btn"
          onClick={() => {
            setFollow(true);
            if (activeIndex >= 0) {
              const container = scrollRef.current;
              const el = container?.querySelector<HTMLElement>(
                `[data-line-index="${activeIndex}"]`,
              );
              el?.scrollIntoView({
                block: 'center',
                behavior: prefersReducedMotion() ? 'auto' : 'smooth',
              });
            }
          }}
        >
          Follow current line ↓
        </button>
      ) : null}
    </section>
  );
}
