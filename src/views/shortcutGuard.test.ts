import { describe, expect, it } from 'vitest';
import { isTextEntryOrSliderTarget, type ShortcutTargetLike } from './shortcutGuard';

function fake(tagName: string, extra: Partial<ShortcutTargetLike> = {}): ShortcutTargetLike {
  return { tagName, getAttribute: () => null, ...extra };
}

describe('isTextEntryOrSliderTarget (shortcuts never hijack form controls)', () => {
  it('ignores every INPUT type, including range sliders', () => {
    expect(isTextEntryOrSliderTarget(fake('INPUT'))).toBe(true);
    expect(isTextEntryOrSliderTarget(fake('input'))).toBe(true);
  });

  it('ignores TEXTAREA and SELECT', () => {
    expect(isTextEntryOrSliderTarget(fake('TEXTAREA'))).toBe(true);
    expect(isTextEntryOrSliderTarget(fake('SELECT'))).toBe(true);
  });

  it('ignores contentEditable elements', () => {
    expect(isTextEntryOrSliderTarget(fake('DIV', { isContentEditable: true }))).toBe(true);
  });

  it('ignores ARIA sliders that are not native inputs', () => {
    const ariaSlider: ShortcutTargetLike = {
      tagName: 'DIV',
      getAttribute: (name: string) => (name === 'role' ? 'slider' : null),
    };
    expect(isTextEntryOrSliderTarget(ariaSlider)).toBe(true);
  });

  it('ignores focused buttons, links and interactive roles', () => {
    // Space on a focused button must click THAT button, never also
    // toggle playback; the same for links and ARIA tabs/menu items.
    expect(isTextEntryOrSliderTarget(fake('BUTTON'))).toBe(true);
    expect(isTextEntryOrSliderTarget(fake('A'))).toBe(true);
    const role = (r: string): ShortcutTargetLike => ({
      tagName: 'DIV',
      getAttribute: (name: string) => (name === 'role' ? r : null),
    });
    expect(isTextEntryOrSliderTarget(role('button'))).toBe(true);
    expect(isTextEntryOrSliderTarget(role('tab'))).toBe(true);
    expect(isTextEntryOrSliderTarget(role('menuitem'))).toBe(true);
  });

  it('does NOT ignore non-interactive targets (body, null)', () => {
    expect(isTextEntryOrSliderTarget(fake('BODY'))).toBe(false);
    expect(isTextEntryOrSliderTarget(fake('DIV'))).toBe(false);
    expect(isTextEntryOrSliderTarget(null)).toBe(false);
    expect(isTextEntryOrSliderTarget(undefined)).toBe(false);
  });
});
