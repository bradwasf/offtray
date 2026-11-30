/**
 * Writes a dataset to a directory as `.eml` files plus an `index.json`, for
 * manual inspection in any mail client. Messages are streamed one at a time.
 */
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { createDataset } from './datasets';
import { placementToFolder } from './provider-mapping';
import type { DatasetOptions } from './types';

export interface DumpResult {
  directory: string;
  files: number;
  bytes: number;
}

const safeName = (s: string) => s.replace(/[^A-Za-z0-9._-]+/g, '_').slice(0, 120);

export async function dumpDataset(directory: string, options: DatasetOptions): Promise<DumpResult> {
  const dataset = await createDataset(options);
  await mkdir(directory, { recursive: true });
  const index: Array<Record<string, unknown>> = [];
  let bytes = 0;
  let files = 0;
  const width = String(Math.max(1, dataset.size)).length;
  for (const m of dataset.messages()) {
    const folder = safeName(placementToFolder(m.placement).replace(/^label:/, ''));
    const dir = join(directory, folder);
    await mkdir(dir, { recursive: true });
    const name = `${String(files).padStart(width, '0')}-${safeName(m.id)}.eml`;
    const raw = m.raw();
    await writeFile(join(dir, name), raw);
    bytes += raw.length;
    files++;
    index.push({
      file: `${folder}/${name}`,
      id: m.id,
      threadId: m.threadId,
      placement: m.placement,
      flags: m.flags,
      receivedAt: new Date(m.receivedAt).toISOString(),
      sizeBytes: m.sizeBytes,
      subject: m.headers.subject,
      tags: m.tags,
    });
  }
  await writeFile(
    join(directory, 'index.json'),
    JSON.stringify(
      {
        dataset: dataset.name,
        persona: dataset.persona,
        seed: dataset.seed,
        now: new Date(dataset.now).toISOString(),
        owner: dataset.owner,
        identities: dataset.identities,
        mailboxes: dataset.mailboxes,
        messages: index,
      },
      null,
      2,
    ),
  );
  return { directory, files, bytes };
}
