/**
 * @shm/mail-core: mail semantics. This entry point currently exposes the
 * pure, storage-free core (no I/O): MIME parsing, hostile-HTML sanitization,
 * threading decisions, search-query parsing, snooze/schedule time rules,
 * outgoing message construction and retry policy.
 */
export * from './errors';
export * from './mime';
export * from './sanitize';
export * from './threading';
export * from './search';
export * from './time';
export * from './compose';
export * from './retry';
export { QUOTE_ATTR, isAttributionLine, stripQuotedText } from './html/quote-detect';
