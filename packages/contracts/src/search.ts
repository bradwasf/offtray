/**
 * Structured search produced by the query parser in `@offtray/mail-core` and
 * executed by `@offtray/storage`. It carries values only: the storage layer binds
 * every value as a parameter and quotes full-text terms itself.
 */
export interface SearchFilter {
  /** Free-text terms and quoted phrases (AND), matched against subject, sender, recipients and body. */
  text: string[];
  /** Each entry must match (AND). */
  from: string[];
  to: string[];
  subject: string[];
  hasAttachment: boolean | null;
  unread: boolean | null;
  starred: boolean | null;
  placement: 'inbox' | 'archive' | 'sent' | 'drafts' | 'trash' | 'junk' | null;
  /** Epoch milliseconds on received time. */
  after: number | null;
  before: number | null;
}
