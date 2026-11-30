import type { Draft, DraftContent } from '@offtray/contracts';
import { call, isApiError } from '../../api/client';

export type SaveState =
  | { kind: 'idle' }
  | { kind: 'saving' }
  | { kind: 'saved'; at: number }
  | { kind: 'error'; retryAt: number }
  | { kind: 'conflict'; server: Draft };

export function sameContent(a: DraftContent, b: DraftContent): boolean {
  return (
    a.identityId === b.identityId &&
    a.subject === b.subject &&
    a.bodyText === b.bodyText &&
    a.bodyHtml === b.bodyHtml &&
    JSON.stringify([a.to, a.cc, a.bcc]) === JSON.stringify([b.to, b.cc, b.bcc])
  );
}

export function contentOf(d: Draft): DraftContent {
  return {
    identityId: d.identityId,
    to: d.to,
    cc: d.cc,
    bcc: d.bcc,
    subject: d.subject,
    bodyText: d.bodyText,
    bodyHtml: d.bodyHtml,
  };
}

export const SAVE_DEBOUNCE_MS = 900;

/** Retry delays after a failed save: the text stays in memory the whole time. */
export function retryDelay(attempt: number): number {
  return [2_000, 5_000, 10_000, 20_000, 30_000][Math.min(attempt, 4)] ?? 30_000;
}

export type SaveOutcome =
  { ok: true; draft: Draft } | { ok: false; conflict: Draft } | { ok: false; error: unknown };

/**
 * Saves with optimistic concurrency. A 409 never overwrites: the server's
 * current draft is fetched and returned so the owner can choose.
 */
export async function saveDraft(
  draftId: string,
  expectedRevision: number,
  content: DraftContent,
): Promise<SaveOutcome> {
  try {
    const draft = await call('updateDraft', {
      params: { draftId: draftId as Draft['id'] },
      body: { expectedRevision, content },
    });
    return { ok: true, draft };
  } catch (e) {
    if (isApiError(e, 'conflict')) {
      try {
        const server = await call('getDraft', { params: { draftId: draftId as Draft['id'] } });
        return { ok: false, conflict: server };
      } catch (inner) {
        return { ok: false, error: inner };
      }
    }
    return { ok: false, error: e };
  }
}

const ATTACHMENT_WORDS =
  /\b(attach(ed|ment|ments|ing)?|enclosed|see the file|pi[eè]ce jointe|adjunt[oa]|anbei|anexo|allegat[oa])\b/i;

/** Mentions an attachment in the newly written part (quoted history after the first "> " line is ignored). */
export function mentionsAttachment(body: string): boolean {
  const own = body.split(/\n(?:On .{4,200} wrote:\n)?>/)[0] ?? body;
  return ATTACHMENT_WORDS.test(own.split(/\n-{2,}\s?\n/)[0] ?? own);
}
