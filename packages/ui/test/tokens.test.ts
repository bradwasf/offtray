import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { formattedTokenCss } from '../scripts/format';
import { ACCENTS, buildTokenCss, resolveColors, THEMES } from '../src/tokens';

describe('token stylesheet', () => {
  it('is up to date with tokens.ts (run `pnpm --filter @offtray/ui generate:css`)', async () => {
    const onDisk = readFileSync(
      fileURLToPath(new URL('../src/tokens.css', import.meta.url)),
      'utf8',
    );
    expect(onDisk).toBe(await formattedTokenCss());
  });

  it('defines every theme and accent selector', () => {
    const css = buildTokenCss();
    for (const theme of THEMES) expect(css).toContain(`:root[data-theme="${theme}"]`);
    for (const accent of ACCENTS.filter((a) => a !== 'indigo')) {
      expect(css).toContain(`:root[data-accent="${accent}"]`);
      expect(css).toContain(`:root[data-theme="light"][data-accent="${accent}"]`);
    }
    expect(css).toContain('--acct-7:');
  });

  it('keeps OLED truly black and light truly light', () => {
    expect(resolveColors('oled', 'indigo').bg).toBe('#000000');
    expect(resolveColors('light', 'indigo').bg).toBe('#ffffff');
  });
});
