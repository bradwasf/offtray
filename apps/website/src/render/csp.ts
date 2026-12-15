// The page's only script and the Content Security Policy that allows exactly
// it (by hash) and nothing else from anywhere but the site itself.
import { createHash } from 'node:crypto';

export const THEME_STORAGE_KEY = 'offtray-site-theme';

/**
 * Inline in <head> so a chosen theme applies before first paint. Without
 * JavaScript the page follows the system appearance and the toggle stays
 * hidden. The choice is kept in this browser's localStorage only (no
 * cookie); choosing the theme the system already uses forgets it again.
 */
export const SITE_SCRIPT = `(function () {
  const root = document.documentElement;
  const key = ${JSON.stringify(THEME_STORAGE_KEY)};
  const system = window.matchMedia('(prefers-color-scheme: light)');
  const preferred = () => system.matches ? 'light' : 'dark';
  try {
    const saved = localStorage.getItem(key);
    if (saved === 'dark' || saved === 'light') root.dataset.theme = saved;
  } catch {}

  document.addEventListener('DOMContentLoaded', () => {
    const toggle = document.getElementById('theme-toggle');
    function sync() {
      const current = root.dataset.theme || preferred();
      const next = current === 'light' ? 'dark' : 'light';
      toggle.title = 'Switch to ' + next + ' theme';
      toggle.setAttribute('aria-label', toggle.title);
      return next;
    }
    sync();
    toggle.hidden = false;
    toggle.addEventListener('click', () => {
      const next = sync();
      root.dataset.theme = next;
      try {
        if (next === preferred()) localStorage.removeItem(key);
        else localStorage.setItem(key, next);
      } catch {}
      sync();
    });
    system.addEventListener('change', sync);

    const copy = document.getElementById('copy-install');
    const code = document.querySelector('#install-commands code');
    if (!copy || !code || !navigator.clipboard?.writeText) return;
    const label = copy.querySelector('span');
    const initial = label.textContent;
    let reset;
    copy.hidden = false;
    copy.addEventListener('click', async () => {
      try {
        await navigator.clipboard.writeText(code.textContent);
        label.textContent = 'Copied';
      } catch {
        label.textContent = 'Select and copy manually';
      }
      clearTimeout(reset);
      reset = setTimeout(() => { label.textContent = initial; }, 3000);
    });
  });
})();`;

export function sha256Source(source: string): string {
  return `'sha256-${createHash('sha256').update(source, 'utf8').digest('base64')}'`;
}

/** No third-party origin, no inline code but the hashed site script, no forms, no frames. */
export function contentSecurityPolicy(): string {
  return [
    "default-src 'self'",
    `script-src ${sha256Source(SITE_SCRIPT)}`,
    "style-src 'self'",
    "img-src 'self'",
    "font-src 'self'",
    "connect-src 'none'",
    "frame-src 'none'",
    "worker-src 'none'",
    "object-src 'none'",
    "base-uri 'none'",
    "form-action 'none'",
  ].join('; ');
}
