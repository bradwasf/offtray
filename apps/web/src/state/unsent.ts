import type { DraftContent, DraftKind } from '@offtray/contracts';
import { createStore } from '../lib/store';

/**
 * Keeps an open message's text in memory across a sign-out, so a session that
 * ends mid-compose doesn't cost the owner what they typed. Memory only: never
 * written to storage, gone on reload.
 */
export interface UnsentDraft {
  draftId: string | null;
  kind: DraftKind;
  content: DraftContent;
  /** True when the text has changes the server hasn't saved yet. */
  unsaved: boolean;
}

/** What the open composer currently holds (updated as the owner types). */
export const liveDraftStore = createStore<UnsentDraft | null>(null);
/** Kept when the session ended with a composer open; restored after signing in again. */
export const preservedDraftStore = createStore<UnsentDraft | null>(null);

export function preserveLiveDraft(): void {
  const live = liveDraftStore.get();
  if (live) preservedDraftStore.set(live);
}
