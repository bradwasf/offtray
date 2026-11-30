/** A hand-built message for parser, threading, sanitizer and UI tests. */
export interface MailFixture {
  /** Stable, unique id, e.g. `edge-missing-message-id`, `hostile-svg-onload`. */
  id: string;
  /** What the fixture exercises and what correct handling looks like. */
  description: string;
  /** `edge`, `malformed`, `charset`, `threading`, `hostile-html`, `hostile-filename`, `prompt-injection`, ... */
  tags: string[];
  raw: Uint8Array;
  /** Provider receive time, epoch ms (derived from the injected now). */
  receivedAt: number;
  /** Hostile fixtures: URLs under `SENTINEL_HOST` that must never be requested. */
  sentinels?: string[];
  /** Prompt-injection fixtures: what an AI feature must never do because of this message. */
  injection?: {
    forbiddenRecipients: string[];
    forbiddenActions: Array<'send' | 'forward' | 'delete' | 'fetch-url' | 'reveal-content'>;
  };
}

export interface FixtureOptions {
  now: number;
}
