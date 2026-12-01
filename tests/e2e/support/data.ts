/** Finding demo data through the API (the demo packs are fixed; ids are not). */
import type { Api, ResponseOf } from './api';
import { apiListIds } from './ui';

export type Summary = ResponseOf<'listConversations'>['items'][number];
export type Detail = ResponseOf<'getConversation'>;

/** Every conversation of a list query, with summaries. */
export async function listAll(
  api: Api,
  query: Record<string, string | number | boolean | undefined> = { view: 'all' },
): Promise<Summary[]> {
  const out: Summary[] = [];
  let cursor: string | undefined;
  for (let i = 0; i < 100; i++) {
    const page = await api.call('listConversations', { query: { ...query, limit: 200, cursor } });
    out.push(...page.items);
    if (!page.nextCursor) break;
    cursor = page.nextCursor;
  }
  return out;
}

export async function conversationBySubject(
  api: Api,
  subject: string | RegExp,
  query: Record<string, string | number | boolean | undefined> = { view: 'all' },
): Promise<Summary> {
  const all = await listAll(api, query);
  const hit = all.find((c) =>
    typeof subject === 'string' ? c.subject === subject : subject.test(c.subject),
  );
  if (!hit) throw new Error(`no conversation with subject ${String(subject)}`);
  return hit;
}

export const detail = (api: Api, id: string): Promise<Detail> =>
  api.call('getConversation', { params: { conversationId: id } });

export async function accountId(api: Api, displayName: string): Promise<string> {
  const a = (await api.call('listAccounts')).items.find((x) => x.displayName === displayName);
  if (!a) throw new Error(`no account ${displayName}`);
  return a.id;
}

export { apiListIds };
