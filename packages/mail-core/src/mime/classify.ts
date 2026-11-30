/**
 * Attachment preview classification. Only inert formats are previewable, and
 * only when the declared type AND the content's magic bytes agree.
 */

export type AttachmentPreview = 'none' | 'image' | 'pdf' | 'text';

export type InertImageType = 'image/png' | 'image/jpeg' | 'image/gif' | 'image/webp';

const DECLARED_IMAGE: Record<string, InertImageType> = {
  'image/png': 'image/png',
  'image/x-png': 'image/png',
  'image/jpeg': 'image/jpeg',
  'image/jpg': 'image/jpeg',
  'image/pjpeg': 'image/jpeg',
  'image/gif': 'image/gif',
  'image/webp': 'image/webp',
};

function startsWith(content: Uint8Array, bytes: readonly number[], offset = 0): boolean {
  if (content.length < offset + bytes.length) return false;
  for (let i = 0; i < bytes.length; i += 1) {
    if (content[offset + i] !== bytes[i]) return false;
  }
  return true;
}

const ascii = (s: string): number[] => Array.from(s, (c) => c.charCodeAt(0));

/** Identifies an inert raster image by its magic bytes alone. */
export function sniffInertImageType(content: Uint8Array): InertImageType | null {
  if (startsWith(content, [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])) return 'image/png';
  if (startsWith(content, [0xff, 0xd8, 0xff])) return 'image/jpeg';
  if (startsWith(content, ascii('GIF87a')) || startsWith(content, ascii('GIF89a'))) {
    return 'image/gif';
  }
  if (startsWith(content, ascii('RIFF')) && startsWith(content, ascii('WEBP'), 8)) {
    return 'image/webp';
  }
  return null;
}

/** Lowercased `type/subtype` without parameters, or null when not a valid media type. */
export function normalizeMimeType(value: string | null | undefined): string | null {
  if (typeof value !== 'string') return null;
  const essence = value.split(';')[0]!.trim().toLowerCase();
  if (essence.length > 255) return null;
  return /^[a-z0-9][a-z0-9!#$&^_.+-]*\/[a-z0-9][a-z0-9!#$&^_.+-]*$/.test(essence) ? essence : null;
}

/** Declared type mapped to the inert image type it claims to be, or null. */
export function declaredInertImageType(mimeType: string | null | undefined): InertImageType | null {
  const essence = normalizeMimeType(mimeType);
  return essence ? (DECLARED_IMAGE[essence] ?? null) : null;
}

const BINARY_SIGNATURES: ReadonlyArray<readonly number[]> = [
  ascii('MZ'),
  [0x7f, 0x45, 0x4c, 0x46],
  ascii('PK\x03\x04'),
  ascii('%PDF-'),
  [0xca, 0xfe, 0xba, 0xbe],
  [0xcf, 0xfa, 0xed, 0xfe],
  [0xd0, 0xcf, 0x11, 0xe0],
  ascii('Rar!'),
  [0x1f, 0x8b],
];

const MARKUP_PREFIX =
  /^(?:\ufeff)?\s*<(?:!doctype|html|head|body|script|svg|\?xml|iframe|object|meta|style|!--)/i;

function looksLikeSafeText(content: Uint8Array): boolean {
  if (BINARY_SIGNATURES.some((sig) => startsWith(content, sig))) return false;
  if (sniffInertImageType(content) !== null) return false;
  const head = content.subarray(0, 65_536);
  if (head.includes(0)) return false;
  let decoded: string;
  try {
    decoded = new TextDecoder('utf-8', { fatal: true }).decode(head);
  } catch {
    // A cut inside a multi-byte sequence at the 64 KiB boundary is fine;
    // anything else is not UTF-8 text we want to preview.
    if (content.length <= head.length) return false;
    try {
      decoded = new TextDecoder('utf-8', { fatal: true }).decode(head.subarray(0, head.length - 4));
    } catch {
      return false;
    }
  }
  return !MARKUP_PREFIX.test(decoded.slice(0, 512));
}

export interface ClassifyInput {
  mimeType: string | null | undefined;
  content: Uint8Array;
}

/**
 * Decides how an attachment may be previewed. `image`: PNG, JPEG, GIF or
 * WebP declared as such and matching its magic bytes. `pdf`: declared
 * `application/pdf` starting with `%PDF-`. `text`: declared `text/plain`,
 * valid UTF-8 without NUL bytes and not sniffable as markup or a known binary.
 * Everything else, including SVG, HTML, Office documents, scripts and
 * archives, is `none` (download only).
 */
export function classifyAttachment(input: ClassifyInput): AttachmentPreview {
  const essence = normalizeMimeType(input.mimeType);
  if (!essence) return 'none';
  const declaredImage = DECLARED_IMAGE[essence];
  if (declaredImage) {
    return sniffInertImageType(input.content) === declaredImage ? 'image' : 'none';
  }
  if (essence === 'application/pdf') {
    return startsWith(input.content, ascii('%PDF-')) ? 'pdf' : 'none';
  }
  if (essence === 'text/plain') {
    return looksLikeSafeText(input.content) ? 'text' : 'none';
  }
  return 'none';
}
