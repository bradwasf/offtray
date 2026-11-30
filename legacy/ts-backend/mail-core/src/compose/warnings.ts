/**
 * Non-blocking compose warnings shown before sending.
 */
import { stripQuotedText } from '../html/quote-detect';
import { htmlToText } from '../mime/text';

export type ComposeWarningCode =
  'missing_attachment' | 'blank_subject' | 'many_recipients' | 'oversize';

export interface ComposeWarningInput {
  subject: string;
  text: string | null;
  html: string | null;
  attachments: ReadonlyArray<{ sizeBytes: number }>;
  recipientCount: number;
}

export interface ComposeWarningOptions {
  /** Recipient count from which a warning is shown. Default 25. */
  manyRecipients?: number;
  /** Total attachment size from which a warning is shown. Default 20 MiB (below common provider limits once base64-encoded). */
  oversizeBytes?: number;
}

/**
 * Words that suggest an attachment, in several languages. Matched only in the
 * owner's own text (quoted history removed).
 */
const ATTACHMENT_HINT = new RegExp(
  [
    String.raw`\battach(?:ed|ment|ments|ing)?\b`,
    String.raw`\benclos(?:ed|ure)\b`,
    String.raw`\bsee the file\b`,
    String.raw`\banbei\b`,
    String.raw`\bangeh(?:\u00e4|ae)ngt\b`,
    String.raw`\banhang\b`,
    String.raw`\bpi(?:\u00e8|e)ce jointe\b`,
    String.raw`\bci-joint\b`,
    String.raw`\badjunt[oa]s?\b`,
    String.raw`\ballegat[oi]\b`,
    String.raw`\bbijlage\b`,
    String.raw`\bbijgevoegd\b`,
    String.raw`\bvedh(?:\u00e6|ae)ft\b`,
    String.raw`\bbifogad\b`,
    String.raw`\bza(?:\u0142|l)(?:\u0105|a)cz(?:nik|eniu)\b`,
  ].join('|'),
  'iu',
);

export function composeWarnings(
  input: ComposeWarningInput,
  options: ComposeWarningOptions = {},
): ComposeWarningCode[] {
  const warnings: ComposeWarningCode[] = [];
  const manyRecipients = options.manyRecipients ?? 25;
  const oversizeBytes = options.oversizeBytes ?? 20 * 1024 * 1024;

  if (input.attachments.length === 0) {
    const own =
      input.text ??
      (input.html ? htmlToText(input.html, { skipQuotes: true, maxLength: 200_000 }) : '');
    const body = stripQuotedText(own.slice(0, 200_000));
    if (ATTACHMENT_HINT.test(body) || ATTACHMENT_HINT.test(input.subject ?? ''))
      warnings.push('missing_attachment');
  }
  if ((input.subject ?? '').trim().length === 0) warnings.push('blank_subject');
  if (input.recipientCount >= manyRecipients) warnings.push('many_recipients');
  const total = input.attachments.reduce(
    (sum, a) => sum + (Number.isFinite(a.sizeBytes) ? a.sizeBytes : 0),
    0,
  );
  if (total >= oversizeBytes) warnings.push('oversize');
  return warnings;
}
