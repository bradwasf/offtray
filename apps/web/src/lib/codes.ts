/**
 * One-time codes (setup, pairing, recovery) and the generic device label.
 * Codes live only in component state while they are typed or shown: never in
 * URLs, storage or logs.
 */

/**
 * The form sent to the server: separators and spaces removed, upper case.
 * The server is expected to compare codes case-insensitively and to ignore
 * `-` and whitespace, so `k7qf 2m9x-td4p` and `K7QF-2M9X-TD4P` are the same.
 */
export function normalizeCode(input: string): string {
  return input.replace(/[\s\-‐-―_.]+/g, '').toUpperCase();
}

/** Display form while typing: upper case, at most one separator between groups, nothing exotic. */
export function cleanCodeInput(input: string): string {
  return input
    .toUpperCase()
    .replace(/[^A-Z0-9\- ]/g, '')
    .replace(/[- ]{2,}/g, '-')
    .slice(0, 64);
}

/** A code is worth submitting once it has at least 8 significant characters (the contract minimum). */
export function codeLooksComplete(input: string): boolean {
  return normalizeCode(input).length >= 8;
}

/** Splits a code into groups for large display; keeps the server's own grouping when present. */
export function codeGroups(code: string, size = 4): string[] {
  if (/[-\s]/.test(code.trim()))
    return code
      .trim()
      .split(/[-\s]+/)
      .filter(Boolean);
  const n = normalizeCode(code);
  const out: string[] = [];
  for (let i = 0; i < n.length; i += size) out.push(n.slice(i, i + size));
  return out;
}

/* ------------------------------------------------------------- device name */

interface UaData {
  platform?: string;
  mobile?: boolean;
  brands?: { brand: string }[];
}

/**
 * A generic, editable label such as "Safari on Mac". Built only from coarse
 * platform and browser families, never from anything that identifies the
 * person or the machine.
 */
export function defaultDeviceName(
  env: { userAgent: string; uaData?: UaData | null; maxTouchPoints?: number; shell?: boolean } = {
    userAgent: typeof navigator !== 'undefined' ? navigator.userAgent : '',
    uaData:
      typeof navigator !== 'undefined'
        ? ((navigator as Navigator & { userAgentData?: UaData }).userAgentData ?? null)
        : null,
    maxTouchPoints: typeof navigator !== 'undefined' ? navigator.maxTouchPoints : 0,
  },
): string {
  if (env.shell) return 'Desktop app on Mac';
  const ua = env.userAgent;
  const brands = (env.uaData?.brands ?? []).map((b) => b.brand);

  let browser = 'Browser';
  if (brands.some((b) => /Edge/i.test(b)) || /Edg\//.test(ua)) browser = 'Edge';
  else if (/Firefox\//.test(ua) || /FxiOS/.test(ua)) browser = 'Firefox';
  else if (brands.some((b) => /Chrom/i.test(b)) || /Chrome\/|CriOS/.test(ua)) browser = 'Chrome';
  else if (/Safari\//.test(ua) && /Version\//.test(ua)) browser = 'Safari';

  const platformHint = env.uaData?.platform ?? '';
  let platform = '';
  if (/iPhone/.test(ua)) platform = 'iPhone';
  else if (/iPad/.test(ua) || (/Macintosh/.test(ua) && (env.maxTouchPoints ?? 0) > 1))
    platform = 'iPad';
  else if (/Android/i.test(platformHint) || /Android/.test(ua)) platform = 'Android';
  else if (/mac/i.test(platformHint) || /Macintosh|Mac OS X/.test(ua)) platform = 'Mac';
  else if (/Windows/i.test(platformHint) || /Windows/.test(ua)) platform = 'Windows';
  else if (/Chrome OS|CrOS/i.test(platformHint) || /CrOS/.test(ua)) platform = 'ChromeOS';
  else if (/Linux/i.test(platformHint) || /Linux/.test(ua)) platform = 'Linux';

  return platform ? `${browser} on ${platform}` : browser === 'Browser' ? 'Web browser' : browser;
}

/** "4:05" style remaining time for countdowns. */
export function formatCountdown(seconds: number): string {
  const s = Math.max(0, Math.ceil(seconds));
  const m = Math.floor(s / 60);
  return `${m}:${String(s % 60).padStart(2, '0')}`;
}
