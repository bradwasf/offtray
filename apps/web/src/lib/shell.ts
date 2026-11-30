import { WebToShell } from '@offtray/contracts';

/**
 * The only seam to the desktop app (Tauri). The shell sets
 * `window.__OFFTRAY_SHELL__ = { platform: 'macos', version, post }` before
 * the page loads; everything else in the UI goes through the functions here.
 * Messages are validated against the contract before they are posted and the
 * shell validates them again. Native menu commands come back as
 * `shell-command` CustomEvents (see features/commands).
 */

interface ShellBridge {
  platform: 'macos';
  version: string;
  post: (message: WebToShell) => void;
}

function bridge(): ShellBridge | null {
  if (typeof window === 'undefined') return null;
  const s = window.__OFFTRAY_SHELL__ as Partial<ShellBridge> | undefined;
  if (!s || s.platform !== 'macos') return null;
  return s as ShellBridge;
}

/** True inside the desktop app's window: enables the traffic-light inset and drag strips. */
export function isMacShell(): boolean {
  return bridge() !== null;
}

/** Version string the desktop app reported, if any. */
export function shellVersion(): string | null {
  const v = bridge()?.version;
  return typeof v === 'string' && v.length > 0 ? v : null;
}

/** Posts a validated message to the desktop app. Returns false when there is no shell or it can't take it. */
export function postToShell(message: WebToShell): boolean {
  const s = bridge();
  if (!s || typeof s.post !== 'function') return false;
  const parsed = WebToShell.safeParse(message);
  if (!parsed.success) return false;
  try {
    s.post(parsed.data);
    return true;
  } catch {
    return false;
  }
}

/* ---------------------------------------------------------- remote images */

/**
 * While any message on screen has had "Load images" chosen, the shell may
 * allow `https:` image subresources. Each message view holds a claim while it
 * is mounted with images loaded and releases it when it is left; the shell is
 * told `enabled: false` as soon as the last claim goes, and on page hide.
 */
const imageClaims = new Set<symbol>();

export function claimRemoteImages(): () => void {
  const token = Symbol('remote-images');
  imageClaims.add(token);
  if (imageClaims.size === 1) postToShell({ type: 'remote_images', enabled: true });
  let released = false;
  return () => {
    if (released) return;
    released = true;
    if (imageClaims.delete(token) && imageClaims.size === 0)
      postToShell({ type: 'remote_images', enabled: false });
  };
}

if (typeof window !== 'undefined') {
  window.addEventListener('pagehide', () => {
    if (imageClaims.size === 0) return;
    imageClaims.clear();
    postToShell({ type: 'remote_images', enabled: false });
  });
}

/* ------------------------------------------------------------------ links */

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
  if (postToShell({ type: 'open_external', url: url.href })) return;
  window.open(url.href, '_blank', 'noopener,noreferrer');
}

/** Asks the desktop app to show its native server settings window. */
export function showHostSettings(): boolean {
  return postToShell({ type: 'show_host_settings' });
}
