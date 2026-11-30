/** Limits applied by `parseMessage`. All are configurable; defaults below. */
export interface MimeLimits {
  /** Raw message size. Exceeding it throws `MailParseError('too_large')`. */
  maxRawBytes: number;
  /** MIME multipart nesting depth. Exceeding it throws `nesting_too_deep`. */
  maxNestingDepth: number;
  /** Total MIME parts including nested message/rfc822. Exceeding it throws `too_many_parts`. */
  maxParts: number;
  /** Attachments returned. Extra ones are dropped and `truncated.attachments` is set. */
  maxAttachments: number;
  /** Header bytes across all parts. Exceeding it throws `headers_too_large`. Also caps `rawHeaders`. */
  maxHeaderBytes: number;
  /** Plain-text body length in characters; longer bodies are cut and flagged. */
  maxTextChars: number;
  /** Original HTML body length in characters; longer bodies are cut and flagged. */
  maxHtmlChars: number;
  /** Inline message/rfc822 parsing depth; deeper messages become attachments. */
  maxRfc822Depth: number;
  /** Addresses kept per address field; extra ones are dropped and flagged. */
  maxAddressesPerField: number;
  /** Addresses rendered from forwarded message/rfc822 parts. Exceeding it throws `too_many_addresses`. */
  maxForwardedAddresses: number;
  /** References kept (root plus most recent ancestors). */
  maxReferences: number;
  /**
   * Wall-clock budget checked between parsing phases. postal-mime offers no
   * cancellation hook, so the budget cannot interrupt the library mid-parse;
   * the structural limits above are what bound its work.
   */
  timeBudgetMs: number;
}

export const DEFAULT_MIME_LIMITS: Readonly<MimeLimits> = Object.freeze({
  maxRawBytes: 64 * 1024 * 1024,
  maxNestingDepth: 32,
  maxParts: 1_000,
  maxAttachments: 250,
  maxHeaderBytes: 1024 * 1024,
  maxTextChars: 2_000_000,
  maxHtmlChars: 4_000_000,
  maxRfc822Depth: 4,
  maxAddressesPerField: 1_000,
  maxForwardedAddresses: 2_000,
  maxReferences: 100,
  timeBudgetMs: 15_000,
});

export function resolveMimeLimits(partial?: Partial<MimeLimits>): MimeLimits {
  const merged: MimeLimits = { ...DEFAULT_MIME_LIMITS };
  if (partial) {
    for (const key of Object.keys(DEFAULT_MIME_LIMITS) as Array<keyof MimeLimits>) {
      const value = partial[key];
      if (typeof value === 'number' && Number.isFinite(value) && value >= 0) {
        merged[key] = Math.floor(value);
      }
    }
  }
  merged.maxNestingDepth = Math.max(1, merged.maxNestingDepth);
  merged.maxParts = Math.max(1, merged.maxParts);
  merged.maxHeaderBytes = Math.max(1024, merged.maxHeaderBytes);
  return merged;
}
