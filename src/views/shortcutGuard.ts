/**
 * Keyboard-shortcut target guard: the app-wide transport shortcuts
 * must never hijack form controls, sliders or focused controls.
 * Pure and DOM-free: callers pass `event.target`, tests pass structural
 * literals, so no jsdom is needed.
 *
 * Covers: INPUT (any type — text, range, checkbox…), TEXTAREA, SELECT,
 * contentEditable elements, focused BUTTONS and LINKS, and ARIA
 * interactive roles that are not native elements (slider, button, tab,
 * menuitem) — a focused control keeps its NATIVE key behavior (Space
 * clicks that button, arrows move the slider), never a seek or a
 * play/pause toggle on top.
 */

export interface ShortcutTargetLike {
  tagName: string;
  isContentEditable?: boolean;
  getAttribute(name: string): string | null;
}

export function isTextEntryOrSliderTarget(target: unknown): boolean {
  const el = target as ShortcutTargetLike | null;
  if (el === null || el === undefined || typeof el.tagName !== 'string') {
    return false;
  }
  const tag = el.tagName.toUpperCase();
  if (
    tag === 'INPUT' ||
    tag === 'TEXTAREA' ||
    tag === 'SELECT' ||
    tag === 'BUTTON' ||
    tag === 'A' ||
    // A focused <video controls>/<audio controls> owns Space and the
    // arrows natively — never hijack them on top of media playback.
    tag === 'VIDEO' ||
    tag === 'AUDIO'
  ) {
    return true;
  }
  if (el.isContentEditable === true) {
    return true;
  }
  const role = el.getAttribute('role');
  return (
    role === 'slider' ||
    role === 'button' ||
    role === 'tab' ||
    role === 'menuitem'
  );
}
