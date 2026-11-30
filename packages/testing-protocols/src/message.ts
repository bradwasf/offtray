/**
 * Tiny synthetic RFC 5322 message builder for protocol tests. Uses reserved
 * domains only; not a MIME library.
 */
export interface SyntheticMessageOptions {
  from?: string;
  to?: string[];
  cc?: string[];
  subject?: string;
  date?: Date;
  messageId?: string;
  inReplyTo?: string;
  references?: string[];
  body?: string;
  /** Adds a small text attachment, making the message multipart/mixed. */
  attachmentName?: string;
}

let counter = 0;

export function syntheticMessage(options: SyntheticMessageOptions = {}): string {
  counter += 1;
  const lines: string[] = [
    `From: ${options.from ?? 'Sender Example <sender@example.test>'}`,
    `To: ${(options.to ?? ['user@example.test']).join(', ')}`,
  ];
  if (options.cc?.length) {
    lines.push(`Cc: ${options.cc.join(', ')}`);
  }
  lines.push(
    `Subject: ${options.subject ?? `Synthetic message ${counter}`}`,
    `Date: ${(options.date ?? new Date()).toUTCString().replace('GMT', '+0000')}`,
    `Message-ID: ${options.messageId ?? `<synthetic-${counter}-${Date.now()}@example.test>`}`,
  );
  if (options.inReplyTo) {
    lines.push(`In-Reply-To: ${options.inReplyTo}`);
  }
  if (options.references?.length) {
    lines.push(`References: ${options.references.join(' ')}`);
  }
  lines.push('MIME-Version: 1.0');
  const body = options.body ?? `Synthetic body ${counter}.`;
  if (options.attachmentName) {
    const boundary = `----=_synthetic_${counter}`;
    lines.push(
      `Content-Type: multipart/mixed; boundary="${boundary}"`,
      '',
      `--${boundary}`,
      'Content-Type: text/plain; charset=utf-8',
      'Content-Transfer-Encoding: 7bit',
      '',
      body,
      `--${boundary}`,
      `Content-Type: text/plain; name="${options.attachmentName}"`,
      `Content-Disposition: attachment; filename="${options.attachmentName}"`,
      'Content-Transfer-Encoding: base64',
      '',
      Buffer.from('synthetic attachment content').toString('base64'),
      `--${boundary}--`,
      '',
    );
  } else {
    lines.push(
      'Content-Type: text/plain; charset=utf-8',
      'Content-Transfer-Encoding: 7bit',
      '',
      body,
      '',
    );
  }
  return lines.join('\r\n');
}
