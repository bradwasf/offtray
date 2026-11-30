import { COMPOSE_POLICY, EMAIL_POLICY } from './policy';
import { runPipeline, type PipelineLimits } from './pipeline';
import { contentIdKey, type InlineImage } from './url';

export type SanitizeLimits = PipelineLimits;

export const DEFAULT_SANITIZE_LIMITS: Readonly<SanitizeLimits> = Object.freeze({
  maxInputChars: 4_000_000,
  maxOutputBytes: 8 * 1024 * 1024,
  maxDepth: 128,
  maxElements: 50_000,
  maxInlineImageBytes: 2 * 1024 * 1024,
  maxInlineImagesTotalBytes: 6 * 1024 * 1024,
});

export interface SanitizeEmailOptions {
  /** When true, `https:` image sources are kept (never `http:`). Default false. */
  allowRemoteImages: boolean;
  /**
   * Inline parts by Content-ID (with or without angle brackets). Only these can
   * become `data:` images, and only when they are validated inert rasters.
   */
  inlineImages: ReadonlyMap<string, InlineImage>;
  /** Output cap in UTF-8 bytes. */
  maxOutputBytes?: number;
  /** Other limits; see `DEFAULT_SANITIZE_LIMITS`. */
  limits?: Partial<SanitizeLimits>;
}

export interface SanitizedHtml {
  /** Body fragment safe for the sandboxed, script-less, CSP-restricted reader frame. */
  html: string;
  /** Remote (`http:`, `https:`, protocol-relative) image sources removed. */
  blockedRemoteImages: number;
  /** True when quoted history was found and marked with `data-shm-quote`. */
  hasQuotedHistory: boolean;
  /** True when a size, depth or element limit cut content. */
  truncated: boolean;
  /** True when the HTML was replaced by escaped plain text (limit or verification failure). */
  degradedToText: boolean;
}

function resolveLimits(options: {
  maxOutputBytes?: number;
  limits?: Partial<SanitizeLimits>;
}): SanitizeLimits {
  const limits: SanitizeLimits = { ...DEFAULT_SANITIZE_LIMITS };
  for (const key of Object.keys(DEFAULT_SANITIZE_LIMITS) as Array<keyof SanitizeLimits>) {
    const value = options.limits?.[key];
    if (typeof value === 'number' && Number.isFinite(value) && value >= 0)
      limits[key] = Math.floor(value);
  }
  if (typeof options.maxOutputBytes === 'number' && Number.isFinite(options.maxOutputBytes)) {
    limits.maxOutputBytes = Math.max(0, Math.floor(options.maxOutputBytes));
  }
  limits.maxDepth = Math.max(4, Math.min(limits.maxDepth, 512));
  return limits;
}

/**
 * Sanitizes hostile message HTML for display in the reader frame. See the
 * package README for the full rule set. Idempotent: sanitizing the output
 * again with the same options returns the same HTML.
 */
export function sanitizeEmailHtml(html: string, options: SanitizeEmailOptions): SanitizedHtml {
  const inlineImages = new Map<string, InlineImage>();
  for (const [cid, image] of options.inlineImages) inlineImages.set(contentIdKey(cid), image);
  return runPipeline(typeof html === 'string' ? html : '', EMAIL_POLICY, {
    allowRemoteImages: options.allowRemoteImages === true,
    inlineImages,
    limits: resolveLimits(options),
  });
}

export interface SanitizeComposeOptions {
  maxOutputBytes?: number;
  limits?: Partial<SanitizeLimits>;
}

/**
 * Sanitizes owner-authored rich text before it is stored or sent: basic
 * formatting, links, lists, blockquote and a few text styles. No images, no
 * tables, no client-specific attributes (no fingerprinting).
 */
export function sanitizeComposeHtml(html: string, options: SanitizeComposeOptions = {}): string {
  return runPipeline(typeof html === 'string' ? html : '', COMPOSE_POLICY, {
    allowRemoteImages: false,
    inlineImages: new Map(),
    limits: resolveLimits(options),
  }).html;
}
