// The documentation screenshots the site shows (docs/assets/screenshots,
// synthetic demo data only) and the responsive widths made from each.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { REPO_ROOT, SiteDataError } from '../data/repo';

export const SCREENSHOT_DIR = 'docs/assets/screenshots';
/** Target widths for responsive variants; the original is always offered too. */
export const VARIANT_WIDTHS = [720, 1080] as const;

export type Shot = {
  /** File stem without `-dark` / `-light`. */
  readonly name: string;
  readonly alt: string;
  /** Themes the screenshot exists in. With both, the page shows the one matching its theme. */
  readonly themes: readonly ('dark' | 'light')[];
};

export const SHOTS = {
  inbox: {
    name: 'inbox',
    alt: 'The Offtray inbox with a conversation open: a sidebar of views and accounts, the message list and the reader. Synthetic demo data.',
    themes: ['dark', 'light'],
  },
  palette: {
    name: 'command-palette',
    alt: 'The command palette open over the inbox: a command field and conversation actions such as New message, Reply, Mark done and Snooze, each with its keyboard shortcut.',
    themes: ['dark', 'light'],
  },
  composer: {
    name: 'composer',
    alt: 'The composer open beside the reader: sender account, recipient, subject and a plain-text message, with Send and Schedule buttons.',
    themes: ['dark', 'light'],
  },
  newsletter: {
    name: 'newsletter-images-blocked',
    alt: 'A newsletter in the reader: four remote images blocked, a note that loading them tells the sender when the message was opened, and a Load images button.',
    themes: ['dark', 'light'],
  },
  hosting: {
    name: 'settings-hosting',
    alt: 'Settings, Hosting: the server listens on this computer only until an HTTPS address is registered; options for Tailscale Serve, your own HTTPS proxy or the built-in HTTPS listener.',
    themes: ['dark', 'light'],
  },
  devices: {
    name: 'settings-devices',
    alt: 'Settings, Devices and security: add a device with a one-time code, the signed-in devices, passkeys and recovery codes.',
    themes: ['dark', 'light'],
  },
  desktopWelcome: {
    name: 'desktop-welcome',
    alt: 'The desktop app’s first screen, asking where your Offtray server runs: on this Mac or on a server you host.',
    themes: ['dark'],
  },
} as const satisfies Record<string, Shot>;

export type ShotKey = keyof typeof SHOTS;

export const shotFile = (name: string, theme: string) => `${name}-${theme}.png`;
export const variantFile = (name: string, theme: string, width: number) =>
  `${name}-${theme}-${width}w.png`;

/** Pixel size from the PNG header, so <img> reserves its space before loading. */
export function pngSize(file: string): { width: number; height: number } {
  const head = readFileSync(join(REPO_ROOT, SCREENSHOT_DIR, file)).subarray(0, 24);
  if (head.toString('latin1', 12, 16) !== 'IHDR') {
    throw new SiteDataError(`${file}: not a PNG screenshot`);
  }
  return { width: head.readUInt32BE(16), height: head.readUInt32BE(20) };
}

/** Variant widths smaller than the original, ascending. */
export function variantWidths(originalWidth: number): number[] {
  return VARIANT_WIDTHS.filter((w) => w < originalWidth);
}
