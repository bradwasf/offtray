import { WebToShell } from '@offtray/contracts';

/** True inside the native macOS shell (WKWebView), which sets `window.__OFFTRAY_SHELL__` before load. */
export function isMacShell(): boolean {
  return typeof window !== 'undefined' && window.__OFFTRAY_SHELL__?.platform === 'macos';
}

/** Posts a validated message to the native shell. Returns false when there is no shell. */
export function postToShell(message: WebToShell): boolean {
  const handler = window.webkit?.messageHandlers?.shell;
  if (!handler) return false;
  const parsed = WebToShell.safeParse(message);
  if (!parsed.success) return false;
  handler.postMessage(parsed.data);
  return true;
}

export const SAFE_LINK_PROTOCOLS = new Set(['http:', 'https:', 'mailto:']);

/** Parses an href from mail content. Only absolute http(s) and mailto URLs are acceptable. */
export function safeExternalUrl(href: string | null | undefined): URL | null {
  if (!href) return null;
  const trimmed = href.trim();
  let url: URL;
  try {
    url = new URL(trimmed);
  } catch {
    return null;
  }
  if (!SAFE_LINK_PROTOCOLS.has(url.protocol)) return null;
  if ((url.protocol === 'http:' || url.protocol === 'https:') && !url.hostname) return null;
  return url;
}

/** Opens an http(s) or mailto URL outside the app, only ever called from an explicit user action. */
export function openExternal(url: URL): void {
  if (!SAFE_LINK_PROTOCOLS.has(url.protocol)) return;
  if (isMacShell() && postToShell({ type: 'open_external', url: url.href })) return;
  window.open(url.href, '_blank', 'noopener,noreferrer');
}
