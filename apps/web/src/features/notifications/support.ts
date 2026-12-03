/**
 * Whether this page can receive Web Push, and if not, why (so the UI can say
 * what to do instead of failing). Pure: the environment is passed in.
 */

export type PushSupport =
  /** Can subscribe (permission may still be asked). */
  | { kind: 'supported'; permission: NotificationPermission }
  /** Inside the Mac app: it shows native notifications itself. */
  | { kind: 'mac-app' }
  /** iPhone or iPad in a browser tab: needs Add to Home Screen first. */
  | { kind: 'ios-browser' }
  /** Not a secure context (plain HTTP other than localhost). */
  | { kind: 'insecure' }
  /** The owner blocked notifications for this site. */
  | { kind: 'denied' }
  /** The browser has no Web Push. */
  | { kind: 'unsupported' };

export interface PushEnvironment {
  secureContext: boolean;
  serviceWorker: boolean;
  pushManager: boolean;
  notification: boolean;
  permission: NotificationPermission;
  userAgent: string;
  maxTouchPoints: number;
  /** Opened from the Home Screen (iOS `navigator.standalone` or display-mode standalone). */
  standalone: boolean;
  macShell: boolean;
}

/** iPhone, iPod or iPad (iPadOS reports itself as a Mac with touch). */
export function isIos(userAgent: string, maxTouchPoints: number): boolean {
  return /iPhone|iPad|iPod/.test(userAgent) || (/Macintosh/.test(userAgent) && maxTouchPoints > 1);
}

export function pushSupport(env: PushEnvironment): PushSupport {
  if (env.macShell) return { kind: 'mac-app' };
  const ios = isIos(env.userAgent, env.maxTouchPoints);
  if (ios && !env.standalone) return { kind: 'ios-browser' };
  if (!env.secureContext) return { kind: 'insecure' };
  if (!env.serviceWorker || !env.pushManager || !env.notification) return { kind: 'unsupported' };
  if (env.permission === 'denied') return { kind: 'denied' };
  return { kind: 'supported', permission: env.permission };
}

/** The environment of this page. */
export function currentEnvironment(macShell: boolean): PushEnvironment {
  const nav = navigator as Navigator & { standalone?: boolean };
  const hasNotification = typeof window.Notification === 'function';
  let standalone = nav.standalone === true;
  try {
    standalone ||= window.matchMedia?.('(display-mode: standalone)').matches === true;
  } catch {
    // matchMedia missing or refusing the query: not standalone.
  }
  return {
    secureContext: window.isSecureContext === true,
    serviceWorker: 'serviceWorker' in navigator,
    pushManager: 'PushManager' in window,
    notification: hasNotification,
    permission: hasNotification ? Notification.permission : 'default',
    userAgent: nav.userAgent,
    maxTouchPoints: nav.maxTouchPoints ?? 0,
    standalone,
    macShell,
  };
}
