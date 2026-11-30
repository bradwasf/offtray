import type { EmailAddress, ProviderAdapter, ProviderCapabilities } from '@offtray/contracts';

/** One message the harness must place in the fresh provider account before the adapter connects. */
export interface ConformanceFixtureMessage {
  /** Message-ID header of `raw`, with angle brackets. Unique within the fixture. */
  messageId: string;
  raw: Uint8Array;
  /** Mailbox (by role) holding the message at the start. */
  mailbox: 'inbox' | 'archive' | 'sent';
  flags: { seen: boolean; flagged: boolean };
  /** Provider receive time (INTERNALDATE), epoch ms. */
  receivedAt: number;
}

export interface ConformanceFixture {
  now: number;
  owner: EmailAddress;
  messages: ConformanceFixtureMessage[];
  /** User mailbox (label or folder) the harness must create, empty. */
  userMailboxName: string;
  /** Identities the harness should configure. Report `features.unconfirmedIdentity` if the second one exists. */
  identities: {
    confirmed: EmailAddress;
    unconfirmed: EmailAddress;
  };
}

/**
 * Provider-side control surface. Messages are addressed by Message-ID header
 * so the same suite works for every adapter regardless of its key scheme.
 */
export interface ConformanceControl {
  /** Deliver a new message into the inbox as an outside sender would. */
  deliver(raw: Uint8Array): Promise<void>;
  /** Change flags as another mail client would. */
  setFlagsExternally(
    messageId: string,
    change: { add?: Array<'seen' | 'flagged'>; remove?: Array<'seen' | 'flagged'> },
  ): Promise<void>;
  /** Permanently delete every copy of the message, as another client would. */
  removeExternally(messageId: string): Promise<void>;
  /** Invalidate every incremental cursor (history expired). Requires `features.expireCursor`. */
  expireCursor?(): Promise<void>;
  /** Reset the identity of the inbox folder (UIDVALIDITY change). Requires `features.resetMailbox`. */
  resetInbox?(): Promise<void>;
  /** Make the next calls of an operation hang until released. Requires `features.stall`. */
  stall?(operation: 'fetchRaw' | 'listMailboxes' | 'mutate'): Promise<() => void>;
  /** Envelopes the provider accepted for delivery. Requires `features.sentEnvelopes`. */
  sentEnvelopes?(): Promise<Array<{ messageId: string; to: string[] }>>;
}

export interface ConformanceSubject {
  adapter: ProviderAdapter;
  control: ConformanceControl;
  dispose?(): Promise<void>;
}

export interface AdapterConformanceHarness {
  /** Capabilities the adapter must report after connecting. */
  capabilities: ProviderCapabilities;
  /** Create an isolated provider account seeded with the fixture and an adapter for it. */
  createAdapter(fixture: ConformanceFixture): Promise<ConformanceSubject>;
  /** Optional control features; tests needing an absent one are skipped with a visible reason. */
  features?: {
    expireCursor?: boolean;
    resetInbox?: boolean;
    stall?: boolean;
    sentEnvelopes?: boolean;
    unconfirmedIdentity?: boolean;
  };
  /** `exact` (default): fetchRaw must return the fixture bytes unchanged. `headers`: same Message-ID only. */
  rawFidelity?: 'exact' | 'headers';
  /** Reference instant for fixture generation. Default 2026-01-15T12:00:00Z. */
  now?: number;
}
