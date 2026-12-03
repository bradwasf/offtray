import type { Preferences } from '@offtray/contracts';
import { isMacShell } from '../lib/shell';

const root = () => document.documentElement;

function resolveTheme(theme: Preferences['theme']): 'dark' | 'oled' | 'light' {
  if (theme !== 'system') return theme;
  return window.matchMedia?.('(prefers-color-scheme: light)').matches ? 'light' : 'dark';
}

type Appearance = Pick<Preferences, 'theme' | 'accent' | 'density'>;
const CACHE_KEY = 'offtray.appearance.v1';

/** Last applied appearance, cached per device so the first paint matches (layout data only, never mail). */
function cachedAppearance(): Appearance | null {
  try {
    const v = JSON.parse(localStorage.getItem(CACHE_KEY) ?? 'null') as Appearance | null;
    if (
      v &&
      typeof v.theme === 'string' &&
      typeof v.accent === 'string' &&
      typeof v.density === 'string'
    )
      return v;
  } catch {
    // Unavailable storage: fall back to the OS theme.
  }
  return null;
}

/**
 * The browser's own chrome (status bar, title bar of the installed app)
 * follows the app's theme, not only the system's: both `theme-color` metas
 * get the resolved background.
 */
function syncThemeColor(): void {
  const bg = readToken('--bg');
  if (!bg) return;
  for (const meta of document.querySelectorAll<HTMLMetaElement>('meta[name="theme-color"]'))
    meta.content = bg;
}

/** Runs before the first render: shell inset and the last known theme, so nothing flashes. */
export function applyInitialAppearance(): void {
  if (isMacShell()) root().dataset.shell = 'macos';
  const cached = cachedAppearance();
  root().dataset.theme = resolveTheme(cached?.theme ?? 'system');
  if (cached) {
    root().dataset.accent = cached.accent;
    root().dataset.density = cached.density;
  }
  if (cached && cached.theme !== 'system') syncThemeColor();
}

/** Applies theme, accent and density from preferences, following OS changes for `system`. */
export function applyPreferences(
  prefs: Pick<Preferences, 'theme' | 'accent' | 'density'>,
): () => void {
  const apply = () => {
    root().dataset.theme = resolveTheme(prefs.theme);
    root().dataset.accent = prefs.accent;
    root().dataset.density = prefs.density;
    root().dataset.themePref = prefs.theme;
    syncThemeColor();
    try {
      localStorage.setItem(
        CACHE_KEY,
        JSON.stringify({ theme: prefs.theme, accent: prefs.accent, density: prefs.density }),
      );
    } catch {
      // Not remembered; harmless.
    }
  };
  apply();
  const mq = window.matchMedia?.('(prefers-color-scheme: light)');
  if (prefs.theme === 'system' && mq) {
    mq.addEventListener('change', apply);
    return () => mq.removeEventListener('change', apply);
  }
  return () => undefined;
}

/** Reads resolved token values for the mail frame, which cannot see the app's CSS variables. */
export function readToken(name: string): string {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim();
}
