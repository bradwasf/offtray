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
export const THEME_SCRIPT = `(function(){var d=document.documentElement,k=${JSON.stringify(THEME_STORAGE_KEY)},m=window.matchMedia('(prefers-color-scheme: light)');function get(){try{return localStorage.getItem(k)}catch(e){return null}}function put(v){try{v?localStorage.setItem(k,v):localStorage.removeItem(k)}catch(e){}}var s=get();if(s==='dark'||s==='light')d.setAttribute('data-theme',s);function cur(){var a=d.getAttribute('data-theme');return a==='dark'||a==='light'?a:(m.matches?'light':'dark')}document.addEventListener('DOMContentLoaded',function(){var b=document.getElementById('theme-toggle');if(!b)return;function sync(){var next=cur()==='dark'?'light':'dark';b.setAttribute('aria-label','Switch to '+next+' theme');b.setAttribute('title','Switch to '+next+' theme')}b.hidden=false;sync();b.addEventListener('click',function(){var next=cur()==='dark'?'light':'dark';var system=m.matches?'light':'dark';d.setAttribute('data-theme',next);put(next===system?null:next);sync()});m.addEventListener('change',sync)})})();`;

export function sha256Source(source: string): string {
  return `'sha256-${createHash('sha256').update(source, 'utf8').digest('base64')}'`;
}

/** No third-party origin, no inline code but the hashed theme script, no forms, no frames. */
export function contentSecurityPolicy(): string {
  return [
    "default-src 'self'",
    `script-src ${sha256Source(THEME_SCRIPT)}`,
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
