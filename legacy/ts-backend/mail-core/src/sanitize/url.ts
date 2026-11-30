/**
 * URL validation for links and image sources in hostile HTML. Values arrive
 * entity-decoded (the HTML parser decodes them), so obfuscations such as
 * `&#106;avascript:` or `java&#x09;script:` are seen in their decoded form.
 */
import { declaredInertImageType, sniffInertImageType, type InertImageType } from '../mime/classify';

export const MAX_URL_LENGTH = 4096;

/** Any C0/C1 control or whitespace other than a plain space inside the value. */
// eslint-disable-next-line no-control-regex -- detecting control characters is the point
const FORBIDDEN_IN_URL = /[\u0000-\u001f\u007f-\u009f\u2028\u2029]/;

const LINK_PROTOCOLS = new Set(['http:', 'https:', 'mailto:']);

function trimUrl(value: string): string {
  // The URL standard strips leading/trailing C0 controls and spaces; we strip
  // only spaces and reject everything else so nothing is "repaired" silently.
  return value.replace(/^[ ]+|[ ]+$/g, '');
}

/**
 * Returns the normalized absolute href for an `http:`, `https:` or `mailto:`
 * link, or null. Relative URLs are rejected: inside an `srcdoc` frame they
 * would resolve against the application's own origin. Embedded credentials
 * are kept (normalized and visible) so the UI can show the real destination.
 */
export function sanitizeLinkHref(value: string | null | undefined): string | null {
  if (typeof value !== 'string') return null;
  const trimmed = trimUrl(value);
  if (trimmed.length === 0 || trimmed.length > MAX_URL_LENGTH) return null;
  if (FORBIDDEN_IN_URL.test(trimmed)) return null;
  if (!/^[a-z][a-z0-9+.-]*:/i.test(trimmed)) return null;
  let url: URL;
  try {
    url = new URL(trimmed);
  } catch {
    return null;
  }
  if (!LINK_PROTOCOLS.has(url.protocol)) return null;
  if ((url.protocol === 'http:' || url.protocol === 'https:') && url.hostname.length === 0) {
    return null;
  }
  if (url.protocol === 'mailto:' && url.pathname.length === 0 && url.search.length === 0)
    return null;
  const href = url.href;
  if (href.length > MAX_URL_LENGTH || FORBIDDEN_IN_URL.test(href)) return null;
  return href;
}

/** An inline image source the caller can turn into a `data:` URI. */
export interface InlineImage {
  mimeType: string;
  content: Uint8Array;
}

export type ImageSrcDecision =
  | { kind: 'data'; src: string; bytes: number }
  | { kind: 'remote_allowed'; src: string }
  | { kind: 'remote_blocked' }
  | { kind: 'dropped' };

export interface ImageSrcContext {
  allowRemoteImages: boolean;
  inlineImages: ReadonlyMap<string, InlineImage>;
  maxInlineImageBytes: number;
}

/** Content-ID lookup key: no angle brackets, percent-decoded, case-insensitive. */
export function contentIdKey(value: string): string {
  let id = value.trim();
  try {
    id = decodeURIComponent(id);
  } catch {
    // keep the raw value
  }
  return id.replace(/^<|>$/g, '').trim().toLowerCase();
}

/** Encodes validated inert raster bytes as a canonical data URI, or null. */
export function inertImageDataUri(
  content: Uint8Array,
  declared: InertImageType | null,
  maxBytes: number,
): { src: string; bytes: number } | null {
  if (content.byteLength === 0 || content.byteLength > maxBytes) return null;
  const sniffed = sniffInertImageType(content);
  if (sniffed === null || sniffed !== declared) return null;
  const b64 = Buffer.from(content.buffer, content.byteOffset, content.byteLength).toString(
    'base64',
  );
  return { src: `data:${sniffed};base64,${b64}`, bytes: content.byteLength };
}

const DATA_IMAGE = /^data:(image\/(?:png|jpeg|gif|webp));base64,([A-Za-z0-9+/]+={0,2})$/i;

/**
 * Decides what happens to an `<img src>`. `cid:` resolves only to a validated
 * inline raster image supplied by the caller; a `data:` URI survives only as
 * a validated raster image; `https:` survives only when remote images are
 * allowed; everything else (including `http:`, relative and protocol-relative
 * URLs) is dropped. Nothing is ever fetched.
 */
export function decideImageSrc(
  value: string | null | undefined,
  ctx: ImageSrcContext,
): ImageSrcDecision {
  if (typeof value !== 'string') return { kind: 'dropped' };
  const trimmed = trimUrl(value);
  if (trimmed.length === 0 || FORBIDDEN_IN_URL.test(trimmed)) return { kind: 'dropped' };

  if (/^cid:/i.test(trimmed)) {
    const image = ctx.inlineImages.get(contentIdKey(trimmed.slice(4)));
    if (!image) return { kind: 'dropped' };
    const encoded = inertImageDataUri(
      image.content,
      declaredInertImageType(image.mimeType),
      ctx.maxInlineImageBytes,
    );
    return encoded ? { kind: 'data', ...encoded } : { kind: 'dropped' };
  }

  if (/^data:/i.test(trimmed)) {
    // Base64 of maxInlineImageBytes plus the prefix; checked before decoding.
    if (trimmed.length > Math.ceil(ctx.maxInlineImageBytes / 3) * 4 + 64)
      return { kind: 'dropped' };
    const match = DATA_IMAGE.exec(trimmed);
    if (!match) return { kind: 'dropped' };
    const bytes = new Uint8Array(Buffer.from(match[2]!, 'base64'));
    const encoded = inertImageDataUri(
      bytes,
      declaredInertImageType(match[1]),
      ctx.maxInlineImageBytes,
    );
    return encoded ? { kind: 'data', ...encoded } : { kind: 'dropped' };
  }

  const remote = /^https?:/i.test(trimmed) || trimmed.startsWith('//');
  if (!remote) return { kind: 'dropped' };
  if (!ctx.allowRemoteImages || trimmed.length > MAX_URL_LENGTH) return { kind: 'remote_blocked' };
  let url: URL;
  try {
    url = new URL(trimmed);
  } catch {
    return { kind: 'remote_blocked' };
  }
  if (url.protocol !== 'https:' || url.hostname.length === 0) return { kind: 'remote_blocked' };
  if (url.username || url.password) return { kind: 'remote_blocked' };
  return { kind: 'remote_allowed', src: url.href };
}
