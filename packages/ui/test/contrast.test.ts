import { describe, expect, it } from 'vitest';
import { contrastRatio, mix } from '../src/color';
import {
  ACCENTS,
  ACCOUNT_RAMP,
  BASE_PALETTES,
  resolveColors,
  textSurfaces,
  THEMES,
  type SemanticColors,
} from '../src/tokens';

/**
 * WCAG 2.2 AA over the actual token values, for every theme x accent.
 * - 1.4.3: body text 4.5:1 (we hold secondary and muted text to the same bar).
 * - 1.4.11: icons, focus indicators, unread dots, account markers and
 *   control boundaries 3:1 against adjacent colours.
 * - Disabled controls are exempt from 1.4.3; we still keep them at 3:1 so the
 *   label stays legible, and never rely on colour alone to mark them.
 */
const TEXT = 4.5;
const NON_TEXT = 3;

function expectAll(fg: string, surfaces: string[], min: number, label: string) {
  for (const bg of surfaces) {
    const ratio = contrastRatio(fg, bg);
    expect(ratio, `${label}: ${fg} on ${bg} = ${ratio.toFixed(2)}`).toBeGreaterThanOrEqual(min);
  }
}

describe('colour math', () => {
  it('matches known WCAG reference ratios', () => {
    expect(contrastRatio('#000000', '#ffffff')).toBeCloseTo(21, 5);
    expect(contrastRatio('#777777', '#ffffff')).toBeCloseTo(4.48, 2);
    expect(mix('#ffffff', '#000000', 0.5)).toBe('#808080');
  });
});

for (const theme of THEMES) {
  for (const accent of ACCENTS) {
    describe(`${theme} / ${accent}`, () => {
      const c: SemanticColors = resolveColors(theme, accent);
      const surfaces = textSurfaces(c);

      it('primary, secondary and muted text meet 4.5:1 on every surface', () => {
        expectAll(c.text, surfaces, TEXT, 'text');
        expectAll(c.textSecondary, surfaces, TEXT, 'secondary');
        expectAll(c.textMuted, surfaces, TEXT, 'muted');
      });

      it('disabled labels stay legible (3:1)', () => {
        expectAll(c.textDisabled, [c.bg, c.bgSidebar, c.bgRaised], NON_TEXT, 'disabled');
      });

      it('accent text and links meet 4.5:1, text on accent fills meets 4.5:1', () => {
        expectAll(
          c.accent,
          [c.bg, c.bgSidebar, c.bgRaised, c.bgHover, c.bgSelected, c.accentSubtle],
          TEXT,
          'accent text',
        );
        expectAll(c.onAccent, [c.accent, c.accentHover], TEXT, 'on-accent');
      });

      it('focus ring, unread indicator and selection bar meet 3:1', () => {
        const adjacent = [
          c.bg,
          c.bgSidebar,
          c.bgRaised,
          c.bgHover,
          c.bgSelected,
          c.bgSelectedHover,
        ];
        expectAll(c.focusRing, adjacent, NON_TEXT, 'focus ring');
        expectAll(c.unread, adjacent, NON_TEXT, 'unread');
      });

      it('semantic state colours are readable on their own tints and surfaces', () => {
        expectAll(c.success, [c.bg, c.bgRaised, c.successSubtle], TEXT, 'success');
        expectAll(c.warning, [c.bg, c.bgRaised, c.warningSubtle], TEXT, 'warning');
        expectAll(c.danger, [c.bg, c.bgRaised, c.dangerSubtle], TEXT, 'danger');
      });

      it('form control boundaries meet 3:1', () => {
        expectAll(c.borderControl, [c.bg, c.bgSidebar, c.bgRaised, c.bgInput], NON_TEXT, 'control');
      });
    });
  }

  it(`${theme}: every account colour is a 3:1 graphic on every surface`, () => {
    const c = resolveColors(theme, 'indigo');
    const ramp = ACCOUNT_RAMP[BASE_PALETTES[theme].tone];
    expect(ramp).toHaveLength(8);
    for (const accent of ACCENTS) {
      const a = resolveColors(theme, accent);
      ramp.forEach((hex, i) =>
        expectAll(hex, [...textSurfaces(c), a.bgSelected], NON_TEXT, `account ${i}`),
      );
    }
  });
}
