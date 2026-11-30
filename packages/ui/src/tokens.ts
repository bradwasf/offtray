import { type Hex, mix } from './color';

/**
 * Design tokens. This file is the single source of truth: `tokens.css` is
 * generated from it (`pnpm --filter @offtray/ui generate:css`) and a test fails
 * when the two drift. Components only ever reference the semantic CSS custom
 * properties, never raw colours.
 */

export const THEMES = ['dark', 'oled', 'light'] as const;
export type ThemeName = (typeof THEMES)[number];

export const ACCENTS = ['indigo', 'blue', 'teal', 'green', 'amber', 'rose', 'graphite'] as const;
export type AccentName = (typeof ACCENTS)[number];

export const DENSITIES = ['comfortable', 'compact'] as const;
export type Density = (typeof DENSITIES)[number];

type Tone = 'dark' | 'light';

interface BasePalette {
  tone: Tone;
  /** List and reader background. */
  bg: Hex;
  sidebar: Hex;
  /** Popovers, menus, composer, dialogs. */
  raised: Hex;
  hover: Hex;
  active: Hex;
  input: Hex;
  border: Hex;
  borderStrong: Hex;
  /** Boundary of form controls (checkbox, switch, text field): 3:1 against its surface. */
  borderControl: Hex;
  text: Hex;
  secondary: Hex;
  muted: Hex;
  disabled: Hex;
  success: Hex;
  warning: Hex;
  danger: Hex;
  scrim: string;
  shadow: string;
}

interface AccentSet {
  accent: Hex;
  accentHover: Hex;
  /** Text and icons placed on an accent fill. */
  onAccent: Hex;
}

const dark: BasePalette = {
  tone: 'dark',
  bg: '#0b0c0e',
  sidebar: '#101114',
  raised: '#16181c',
  hover: '#1b1d22',
  active: '#22252b',
  input: '#121317',
  border: '#24272d',
  borderStrong: '#343842',
  borderControl: '#636975',
  text: '#f2f3f5',
  secondary: '#a4a9b2',
  muted: '#8e949f',
  disabled: '#6b717c',
  success: '#6cc28a',
  warning: '#e2b05e',
  danger: '#f08482',
  scrim: 'rgb(0 0 0 / 0.55)',
  shadow:
    '0 0 0 1px rgb(255 255 255 / 0.07), 0 0 0 1px rgb(0 0 0 / 0.5), 0 16px 40px -8px rgb(0 0 0 / 0.7)',
};

const oled: BasePalette = {
  ...dark,
  bg: '#000000',
  sidebar: '#000000',
  raised: '#0f1012',
  hover: '#15171a',
  active: '#1d1f24',
  input: '#0a0b0d',
  border: '#202227',
  borderStrong: '#30333b',
  borderControl: '#5d636e',
  shadow: '0 0 0 1px rgb(255 255 255 / 0.09), 0 16px 40px -8px rgb(0 0 0 / 0.9)',
};

const light: BasePalette = {
  tone: 'light',
  bg: '#ffffff',
  sidebar: '#f5f6f8',
  raised: '#ffffff',
  hover: '#f0f1f4',
  active: '#e7e9ed',
  input: '#ffffff',
  border: '#e3e5ea',
  borderStrong: '#c9ccd3',
  borderControl: '#878c96',
  text: '#16181c',
  secondary: '#4d535d',
  muted: '#5c626d',
  disabled: '#80858f',
  success: '#23774a',
  warning: '#8a5a00',
  danger: '#bf3134',
  scrim: 'rgb(16 18 22 / 0.32)',
  shadow: '0 0 0 1px rgb(16 18 22 / 0.08), 0 12px 32px -8px rgb(16 18 22 / 0.22)',
};

export const BASE_PALETTES: Record<ThemeName, BasePalette> = { dark, oled, light };

export const ACCENT_PALETTES: Record<Tone, Record<AccentName, AccentSet>> = {
  dark: {
    indigo: { accent: '#8a9eff', accentHover: '#a1b1ff', onAccent: '#0b0c0e' },
    blue: { accent: '#6fb1ff', accentHover: '#8cc1ff', onAccent: '#0b0c0e' },
    teal: { accent: '#4fc7bd', accentHover: '#6fd4cb', onAccent: '#0b0c0e' },
    green: { accent: '#72c98d', accentHover: '#8dd5a3', onAccent: '#0b0c0e' },
    amber: { accent: '#e7b062', accentHover: '#eec07e', onAccent: '#0b0c0e' },
    rose: { accent: '#f08aa7', accentHover: '#f4a3ba', onAccent: '#0b0c0e' },
    graphite: { accent: '#b5bbc6', accentHover: '#c8cdd6', onAccent: '#0b0c0e' },
  },
  light: {
    indigo: { accent: '#4152cc', accentHover: '#3443b5', onAccent: '#ffffff' },
    blue: { accent: '#1764c4', accentHover: '#1155aa', onAccent: '#ffffff' },
    teal: { accent: '#0b7570', accentHover: '#08625e', onAccent: '#ffffff' },
    green: { accent: '#23753f', accentHover: '#1b6334', onAccent: '#ffffff' },
    amber: { accent: '#8c5800', accentHover: '#764a00', onAccent: '#ffffff' },
    rose: { accent: '#b8325c', accentHover: '#9f2950', onAccent: '#ffffff' },
    graphite: { accent: '#4b525d', accentHover: '#3c424b', onAccent: '#ffffff' },
  },
};

/** 8-step account identity ramp (accounts carry `colorIndex` 0-7). Similar lightness, distinct hue. */
export const ACCOUNT_RAMP: Record<Tone, readonly Hex[]> = {
  dark: [
    '#7f9dff', // blue
    '#4fc4b0', // teal
    '#e5a656', // amber
    '#e57ba8', // pink
    '#ad8cf5', // violet
    '#82c46c', // green
    '#e98a6c', // coral
    '#5db7e3', // sky
  ],
  light: ['#3558d6', '#0b7f6e', '#9a5d00', '#b83a75', '#7448d0', '#3d7a22', '#b84a26', '#1f6f98'],
};

export const ACCOUNT_COLOR_NAMES = [
  'Blue',
  'Teal',
  'Amber',
  'Pink',
  'Violet',
  'Green',
  'Coral',
  'Sky',
] as const;

/** Fully resolved semantic colour tokens for one theme and accent. */
export interface SemanticColors {
  bg: Hex;
  bgSidebar: Hex;
  bgRaised: Hex;
  bgHover: Hex;
  bgActive: Hex;
  bgSelected: Hex;
  bgSelectedHover: Hex;
  bgInput: Hex;
  border: Hex;
  borderStrong: Hex;
  borderControl: Hex;
  text: Hex;
  textSecondary: Hex;
  textMuted: Hex;
  textDisabled: Hex;
  accent: Hex;
  accentHover: Hex;
  onAccent: Hex;
  accentSubtle: Hex;
  focusRing: Hex;
  unread: Hex;
  success: Hex;
  warning: Hex;
  danger: Hex;
  successSubtle: Hex;
  warningSubtle: Hex;
  dangerSubtle: Hex;
}

export function resolveColors(theme: ThemeName, accentName: AccentName): SemanticColors {
  const p = BASE_PALETTES[theme];
  const a = ACCENT_PALETTES[p.tone][accentName];
  const tint = p.tone === 'dark' ? 0.13 : 0.09;
  const selected = mix(a.accent, p.bg, tint);
  return {
    bg: p.bg,
    bgSidebar: p.sidebar,
    bgRaised: p.raised,
    bgHover: p.hover,
    bgActive: p.active,
    bgSelected: selected,
    bgSelectedHover: mix(a.accent, p.bg, tint + 0.04),
    bgInput: p.input,
    border: p.border,
    borderStrong: p.borderStrong,
    borderControl: p.borderControl,
    text: p.text,
    textSecondary: p.secondary,
    textMuted: p.muted,
    textDisabled: p.disabled,
    accent: a.accent,
    accentHover: a.accentHover,
    onAccent: a.onAccent,
    accentSubtle: mix(a.accent, p.raised, p.tone === 'dark' ? 0.16 : 0.1),
    focusRing: a.accent,
    unread: a.accent,
    success: p.success,
    warning: p.warning,
    danger: p.danger,
    successSubtle: mix(p.success, p.bg, 0.12),
    warningSubtle: mix(p.warning, p.bg, 0.12),
    dangerSubtle: mix(p.danger, p.bg, 0.12),
  };
}

/** The surfaces on which secondary and muted text may appear. */
export function textSurfaces(c: SemanticColors): Hex[] {
  return [c.bg, c.bgSidebar, c.bgRaised, c.bgHover, c.bgSelected, c.bgSelectedHover, c.bgInput];
}

/* ------------------------------------------------------------- scales */

export const SCALE = {
  space: {
    0: '0',
    1: '4px',
    2: '8px',
    3: '12px',
    4: '16px',
    5: '20px',
    6: '24px',
    8: '32px',
    10: '40px',
    12: '48px',
  },
  radius: { sm: '4px', md: '6px', lg: '8px', pill: '999px' },
  font: {
    sans: '-apple-system, BlinkMacSystemFont, "SF Pro Text", "Segoe UI Variable Text", "Segoe UI", system-ui, Roboto, "Helvetica Neue", Arial, sans-serif, "Apple Color Emoji", "Segoe UI Emoji"',
    mono: 'ui-monospace, "SF Mono", SFMono-Regular, Menlo, Consolas, "Liberation Mono", monospace',
  },
  /** px values; rem would also scale, but the app root already honours browser zoom. */
  text: { xs: '11px', sm: '12px', base: '13px', md: '14px', lg: '16px', xl: '20px', '2xl': '24px' },
  leading: { tight: '1.25', base: '1.45', relaxed: '1.6' },
  weight: { regular: '400', medium: '500', semibold: '600', bold: '700' },
  motion: { fast: '120ms', base: '160ms', slow: '200ms', ease: 'cubic-bezier(0.2, 0, 0, 1)' },
  layout: { sidebar: '232px', list: '380px', toolbar: '48px', 'mac-inset': '78px' },
} as const;

export const DENSITY_VARS: Record<Density, Record<string, string>> = {
  comfortable: {
    '--row-pad-y': '10px',
    '--row-pad-x': '14px',
    '--row-gap': '2px',
    '--row-lines': '3',
    '--nav-item-height': '28px',
    '--control-height': '28px',
  },
  compact: {
    '--row-pad-y': '7px',
    '--row-pad-x': '12px',
    '--row-gap': '1px',
    '--row-lines': '2',
    '--nav-item-height': '26px',
    '--control-height': '26px',
  },
};

/* ------------------------------------------------------------- CSS output */

const kebab = (s: string) => s.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`);

function colorDecls(theme: ThemeName, accentName: AccentName, withBase: boolean): string[] {
  const c = resolveColors(theme, accentName);
  const p = BASE_PALETTES[theme];
  const accentKeys = new Set<keyof SemanticColors>([
    'bgSelected',
    'bgSelectedHover',
    'accent',
    'accentHover',
    'onAccent',
    'accentSubtle',
    'focusRing',
    'unread',
  ]);
  const out: string[] = [];
  for (const [k, v] of Object.entries(c) as [keyof SemanticColors, Hex][]) {
    if (withBase || accentKeys.has(k)) out.push(`--${kebab(k)}: ${v};`);
  }
  if (withBase) {
    out.push(`--scrim: ${p.scrim};`);
    out.push(`--shadow-popover: ${p.shadow};`);
    out.push(`color-scheme: ${p.tone};`);
    ACCOUNT_RAMP[p.tone].forEach((hex, i) => out.push(`--acct-${i}: ${hex};`));
  }
  return out;
}

function block(selector: string, decls: string[], indent = ''): string {
  return `${indent}${selector} {\n${decls.map((d) => `${indent}  ${d}`).join('\n')}\n${indent}}\n`;
}

/**
 * Builds the complete token stylesheet. `data-theme` on the root element holds
 * the resolved theme (`dark`, `oled` or `light`; the app resolves `system`).
 * Before the app runs, an element without `data-theme` follows the OS.
 */
export function buildTokenCss(): string {
  const parts: string[] = [
    '/* Generated from src/tokens.ts by scripts/generate-css.ts. Do not edit by hand. */\n',
  ];
  const scales: string[] = [];
  for (const [group, values] of Object.entries(SCALE)) {
    for (const [k, v] of Object.entries(values)) scales.push(`--${group}-${k}: ${v};`);
  }
  for (const [k, v] of Object.entries(DENSITY_VARS.comfortable)) scales.push(`${k}: ${v};`);
  parts.push(block(':root', scales));
  parts.push(
    block(
      ':root[data-density="compact"]',
      Object.entries(DENSITY_VARS.compact).map(([k, v]) => `${k}: ${v};`),
    ),
  );

  parts.push(block(':root,\n:root[data-theme="dark"]', colorDecls('dark', 'indigo', true)));
  parts.push(
    `@media (prefers-color-scheme: light) {\n${block(':root:not([data-theme])', colorDecls('light', 'indigo', true), '  ')}}\n`,
  );
  parts.push(block(':root[data-theme="oled"]', colorDecls('oled', 'indigo', true)));
  parts.push(block(':root[data-theme="light"]', colorDecls('light', 'indigo', true)));

  for (const accentName of ACCENTS) {
    if (accentName === 'indigo') continue;
    parts.push(block(`:root[data-accent="${accentName}"]`, colorDecls('dark', accentName, false)));
    parts.push(
      block(
        `:root[data-theme="oled"][data-accent="${accentName}"]`,
        colorDecls('oled', accentName, false),
      ),
    );
    parts.push(
      block(
        `:root[data-theme="light"][data-accent="${accentName}"]`,
        colorDecls('light', accentName, false),
      ),
    );
  }
  return parts.join('\n');
}
