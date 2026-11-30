/**
 * Step-by-step connection test for the onboarding form. Never sends mail.
 * Steps: resolve/policy, IMAP connect+TLS, IMAP auth, capabilities, SMTP
 * connect+TLS, SMTP auth. Messages are fixed, display-safe strings.
 */
import {
  ProviderError,
  type AccountTestResult,
  type ErrorCategory,
  type ImapSmtpSettings,
  type TlsInfo,
} from '@shm/contracts';
import { mapCapabilities } from './adapter';
import { DEFAULT_TIMEOUTS, type ImapSmtpRuntimeOptions, type Timeouts } from './config';
import {
  resolveEndpoint,
  type EndpointPolicyOptions,
  type ValidatedEndpoint,
} from './endpoint-policy';
import { imapError, SAFE_MESSAGES, smtpError } from './errors';
import { openImap } from './imap-client';
import { listFolders } from './mailboxes';
import { isPublicPreset, presetBehaviour } from './presets';
import { closeSmtp, openSmtp, smtpLogin, type SmtpStepState } from './smtp-client';
import { providerTlsOptions } from './tls-policy';

type Step = AccountTestResult['steps'][number];

function ok(name: Step['name'], tls: TlsInfo | null = null): Step {
  return { name, ok: true, errorCategory: null, message: null, tls };
}

function fail(name: Step['name'], err: unknown, tls: TlsInfo | null = null): Step {
  const category: ErrorCategory = err instanceof ProviderError ? err.category : 'transient';
  const message = err instanceof ProviderError ? err.message : SAFE_MESSAGES[category];
  return { name, ok: false, errorCategory: category, message, tls };
}

export interface TestConnectionOptions extends ImapSmtpRuntimeOptions {
  presetId?: string | null;
  /** Owner-supplied CA bundle for a private server. */
  extraCaPem?: string | null;
  signal?: AbortSignal;
}

export async function testImapSmtpConnection(
  settings: ImapSmtpSettings,
  options: TestConnectionOptions = {},
): Promise<AccountTestResult> {
  const signal = options.signal ?? new AbortController().signal;
  const timeouts: Timeouts = { ...DEFAULT_TIMEOUTS, ...options.timeouts };
  const presetId = options.presetId ?? null;
  const policy: EndpointPolicyOptions = {
    allowPrivateNetwork: settings.allowPrivateNetwork && !isPublicPreset(presetId),
    ...(options.resolver ? { resolver: options.resolver } : {}),
    allowNonStandardPorts: options.allowNonStandardPorts === true,
  };
  const credentials = settings.auth;
  const steps: Step[] = [];
  let capabilities: AccountTestResult['capabilities'] = null;

  let imapEndpoint: ValidatedEndpoint;
  let smtpEndpoint: ValidatedEndpoint;
  try {
    imapEndpoint = await resolveEndpoint(settings.imap, 'imap', policy);
    smtpEndpoint = await resolveEndpoint(settings.smtp, 'smtp', policy);
    steps.push(ok('resolve'));
  } catch (err) {
    steps.push(fail('resolve', err));
    return { ok: false, steps, capabilities };
  }

  // IMAP: connect + TLS, then auth, then capabilities.
  try {
    const opened = await openImap(
      {
        endpoint: imapEndpoint,
        tlsOptions: providerTlsOptions({
          expectedName: imapEndpoint.host,
          extraCaPem: options.extraCaPem ?? null,
        }),
        credentials,
        timeouts,
      },
      signal,
    );
    steps.push(ok('imap_connect', opened.tlsInfo), ok('imap_auth', opened.tlsInfo));
    try {
      const mailboxes = await listFolders(opened.client);
      capabilities = mapCapabilities(
        opened.client.capabilities,
        mailboxes,
        presetBehaviour(presetId).automaticSentCopy,
      );
      steps.push(ok('imap_capabilities', opened.tlsInfo));
    } catch (err) {
      steps.push(fail('imap_capabilities', imapError(err), opened.tlsInfo));
    } finally {
      await opened.client.logout().catch(() => undefined);
      opened.client.close();
    }
  } catch (err) {
    const error = err instanceof ProviderError ? err : imapError(err);
    // An auth failure means connect + TLS succeeded; anything else failed at connect.
    if (error.category === 'auth') {
      steps.push(ok('imap_connect'), fail('imap_auth', error));
    } else {
      steps.push(fail('imap_connect', error));
    }
  }

  // SMTP: connect + TLS (EHLO, STARTTLS), then AUTH, then QUIT. No MAIL FROM.
  const smtpState: SmtpStepState = { tcpConnected: false, tlsEstablished: false };
  try {
    const tlsOptions = providerTlsOptions({
      expectedName: smtpEndpoint.host,
      extraCaPem: options.extraCaPem ?? null,
    });
    const session = await openSmtp(smtpEndpoint, tlsOptions, timeouts, signal, smtpState);
    steps.push(ok('smtp_connect', session.tlsInfo));
    try {
      await smtpLogin(session, credentials, signal);
      steps.push(ok('smtp_auth', session.tlsInfo));
    } catch (err) {
      steps.push(fail('smtp_auth', smtpError(err), session.tlsInfo));
    } finally {
      closeSmtp(session);
    }
  } catch (err) {
    steps.push(fail('smtp_connect', smtpError(err)));
  }

  return { ok: steps.every((s) => s.ok), steps, capabilities };
}
