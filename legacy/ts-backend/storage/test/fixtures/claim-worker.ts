/**
 * Child process for the send-job contention test. Reads one JSON line from
 * stdin ({ dataDir, keyHex, startAt, now }) so the key never appears in argv,
 * waits until `startAt`, then claims due jobs until none are left and prints
 * the claimed job ids as JSON on stdout.
 */
import { createInterface } from 'node:readline';
import { Store } from '../../src';

const rl = createInterface({ input: process.stdin });
rl.once('line', (line) => {
  rl.close();
  const input = JSON.parse(line) as {
    dataDir: string;
    keyHex: string;
    startAt: number;
    now: number;
  };
  const store = Store.open({
    dataDir: input.dataDir,
    key: Buffer.from(input.keyHex, 'hex'),
    busyTimeoutMs: 20_000,
  });
  while (Date.now() < input.startAt) {
    // spin until the common start time so the workers really contend
  }
  const claimed: string[] = [];
  let empty = 0;
  while (empty < 3) {
    const job = store.outbox.claimDue(input.now);
    if (job) {
      claimed.push(job.id);
      empty = 0;
      // Simulate handing the message to the provider, outside any transaction.
      const until = Date.now() + 3;
      while (Date.now() < until) {
        // busy work
      }
    } else {
      empty++;
    }
  }
  store.close();
  process.stdout.write(JSON.stringify(claimed));
});
