/**
 * Runs the fake IMAP server, SMTP sink and test PKI in one process, controlled
 * over newline-delimited JSON: requests on stdin, replies on stdout, diagnostics
 * on stderr. The process exits with code 0 when stdin closes (or on SIGINT and
 * SIGTERM) after stopping every server and releasing its port.
 *
 *   node --import tsx packages/testing-protocols/src/cli.ts
 *
 * The protocol is specified in packages/testing-protocols/README.md.
 */
import { createInterface } from 'node:readline';
import { FakeControl } from './rpc';

const control = new FakeControl();
const log = (message: string): void => {
  process.stderr.write(`[fakes] ${message}\n`);
};

// A socket error inside a fake must never take the control channel down.
process.on('uncaughtException', (error) => log(`uncaught exception: ${error.message}`));
process.on('unhandledRejection', (reason) =>
  log(`unhandled rejection: ${reason instanceof Error ? reason.message : String(reason)}`),
);

// Requests are executed strictly in order; replies are written in the same order.
let queue: Promise<void> = Promise.resolve();
let shuttingDown = false;

async function shutdown(): Promise<void> {
  if (shuttingDown) return;
  shuttingDown = true;
  await queue;
  const { stopped } = await control.reset();
  log(`stopped ${stopped.imap} IMAP and ${stopped.smtp} SMTP server(s)`);
  process.exitCode = 0;
  rl.close();
}

const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (shuttingDown) return;
  queue = queue.then(async () => {
    const reply = await control.handleLine(line);
    if (reply !== null) process.stdout.write(`${reply}\n`);
  });
});
rl.on('close', () => {
  void shutdown().then(() => {
    // Nothing is left that keeps the event loop alive; exit explicitly in case a
    // dependency holds a handle, but only after stdout has been flushed.
    process.stdout.write('', () => process.exit(0));
  });
});
process.on('SIGINT', () => rl.close());
process.on('SIGTERM', () => rl.close());
log('ready');
