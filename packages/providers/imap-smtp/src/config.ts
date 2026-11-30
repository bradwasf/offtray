/** Adapter configuration (non-secret) and credentials (secret store only). */
import { ServerEndpoint, type PasswordAuth } from '@shm/contracts';
import { z } from 'zod';
import type { HostResolver } from './endpoint-policy';

export const ImapSmtpConfig = z.object({
  imap: ServerEndpoint,
  smtp: ServerEndpoint,
  /** Explicit owner approval for a private-network server. Ignored for public presets. */
  allowPrivateNetwork: z.boolean().default(false),
  /** Preset the account was created from; null or `custom` for manual settings. */
  presetId: z.string().nullable().default(null),
  /** The account's own address: the single sending identity. */
  emailAddress: z.string().min(3).max(320),
  displayName: z.string().max(128).default(''),
  /**
   * Owner-supplied PEM CA bundle for a private server, added to the system
   * roots. The only trust customization there is.
   */
  extraCaPem: z
    .string()
    .max(512 * 1024)
    .nullable()
    .default(null),
});
export type ImapSmtpConfig = z.infer<typeof ImapSmtpConfig>;
export type ImapSmtpConfigInput = z.input<typeof ImapSmtpConfig>;

export type ImapSmtpCredentials = z.infer<typeof PasswordAuth>;

export interface Timeouts {
  /** TCP + TLS handshake + greeting. */
  connectMs: number;
  greetingMs: number;
  /** Socket inactivity. */
  socketMs: number;
  /** Upper bound for any single adapter operation on an open connection. */
  operationMs: number;
}

export const DEFAULT_TIMEOUTS: Timeouts = {
  connectMs: 30_000,
  greetingMs: 15_000,
  socketMs: 120_000,
  operationMs: 300_000,
};

/** Code-level options from the composition root (or tests). Never user-supplied. */
export interface ImapSmtpRuntimeOptions {
  /** DNS resolver; defaults to the system resolver. */
  resolver?: HostResolver;
  /** Permit non-standard ports (port 25 stays forbidden). Tests and explicitly configured private servers. */
  allowNonStandardPorts?: boolean;
  timeouts?: Partial<Timeouts>;
  /** IDLE is re-issued after this long (must stay below the 29 minute server limit). Default 25 minutes. */
  idleKeepaliveMs?: number;
  /** Reconnect backoff for the IDLE connection. */
  reconnectBackoffMs?: { initial: number; max: number };
  /**
   * Whether the provider saves a Sent copy itself. Overrides the preset table until
   * `ProviderPreset` carries this (requested contract change).
   */
  automaticSentCopy?: boolean;
  /** Messages re-polled for flag changes per folder and pass when CONDSTORE is missing. Default 500. */
  flagPollLimit?: number;
}
