/**
 * The local AI routes of the fake API (dev and e2e builds only). Behaves like
 * the real server: off by default, loopback endpoints only, one task at a
 * time with a small queue, cancellable, and suggestions limited to the
 * account's own labels. Test controls: `window.__FAKE_API__.ai`.
 *
 * Nothing here talks to a model; answers are scripted.
 */
import {
  type AiModel,
  type AiSettings,
  type AiTask,
  type AiTaskResult,
  DEFAULT_AI_SETTINGS,
} from '@offtray/contracts';
import { type FakeDb, FieldError, HttpError } from './fakeDb';

export const FAKE_AI_MODEL = 'synthetic-model:8b';

const LOOPBACK =
  /^http:\/\/(127\.(25[0-5]|2[0-4]\d|1?\d?\d)\.(25[0-5]|2[0-4]\d|1?\d?\d)\.(25[0-5]|2[0-4]\d|1?\d?\d)|\[::1\]|localhost):([1-9]\d{0,4})\/?$/i;

/** A scripted answer: a result body (the model name is filled in) or an error. */
export type FakeAiAnswer =
  | { kind: 'result'; result: Record<string, unknown> }
  | { kind: 'error'; status: number; code: string; message: string };

interface Pending {
  cancel: () => void;
}

export class FakeAi {
  settings: AiSettings = { ...DEFAULT_AI_SETTINGS };
  models: AiModel[] = [
    { name: FAKE_AI_MODEL, sizeBytes: 4_900_000_000, parameterSize: '8B', family: 'synthetic' },
    { name: 'synthetic-small:1b', sizeBytes: 1_300_000_000, parameterSize: '1B', family: null },
  ];
  /** Simulated inference time. */
  delayMs = 400;
  /** The model server is not running. */
  down = false;
  /**
   * This device's sign-in is not recent: like the real server, changing the
   * endpoint or turning AI on answers `403 forbidden`.
   */
  signInStale = false;
  /** Tasks run so far (task names only). */
  runs: AiTask[] = [];
  private next = new Map<AiTask, FakeAiAnswer[]>();
  private pending = new Map<string, Pending>();

  constructor(enabled: boolean) {
    if (enabled) this.settings = { ...this.settings, enabled: true, model: FAKE_AI_MODEL };
  }

  /** Answers the next run of `task` with `answer`. */
  script(task: AiTask, answer: FakeAiAnswer): void {
    this.next.set(task, [...(this.next.get(task) ?? []), answer]);
  }

  update(body: AiSettings): AiSettings {
    if (!LOOPBACK.test(body.endpoint) || Number(LOOPBACK.exec(body.endpoint)?.[5]) > 65_535) {
      throw new FieldError('endpoint', 'must be on this machine: 127.0.0.1, [::1] or localhost');
    }
    if (body.model !== null && !/^[A-Za-z0-9][A-Za-z0-9._:/+-]{0,199}$/.test(body.model)) {
      throw new FieldError('model', 'is not a valid model name');
    }
    const endpoint = body.endpoint.replace(/\/$/, '').toLowerCase();
    const sensitive =
      endpoint !== this.settings.endpoint || (body.enabled && !this.settings.enabled);
    if (sensitive && this.signInStale) {
      throw new HttpError(
        403,
        'forbidden',
        'For your security, this needs a recent sign-in. Sign out and sign in again on this device, then try again.',
      );
    }
    this.settings = { ...body, endpoint };
    return this.settings;
  }

  listModels(): { items: AiModel[] } {
    if (!this.settings.enabled) throw new HttpError(409, 'conflict', 'Local AI is turned off.');
    if (this.down)
      throw new HttpError(503, 'unavailable', 'The local model server is not reachable.');
    return { items: this.models };
  }

  cancel(taskId: string): void {
    this.pending.get(taskId)?.cancel();
  }

  async run(db: FakeDb, taskId: string, task: AiTask, conversationId: string) {
    const s = this.settings;
    if (!s.enabled) throw new HttpError(409, 'conflict', 'Local AI is turned off.');
    if (!s.model) throw new HttpError(409, 'conflict', 'Choose a model first.');
    const detail = db.detail(conversationId);
    if (this.pending.has(taskId)) throw new HttpError(409, 'conflict', 'Already running.');
    if (this.pending.size >= 3)
      throw new HttpError(429, 'rate_limited', 'The local model is busy. Try again shortly.', 5);
    this.runs.push(task);
    const model = s.model;
    await new Promise<void>((resolve, reject) => {
      const t = setTimeout(() => {
        this.pending.delete(taskId);
        resolve();
      }, this.delayMs);
      this.pending.set(taskId, {
        cancel: () => {
          clearTimeout(t);
          this.pending.delete(taskId);
          reject(new HttpError(409, 'conflict', 'The task was cancelled.'));
        },
      });
    });
    if (this.down)
      throw new HttpError(503, 'unavailable', 'The local model server is not reachable.');
    const scripted = this.next.get(task)?.shift();
    if (scripted?.kind === 'error')
      throw new HttpError(scripted.status, scripted.code, scripted.message);
    const base = { model, inputTruncated: false };
    if (scripted) return { task, ...base, ...scripted.result } as AiTaskResult;
    switch (task) {
      case 'summarize':
        return {
          task,
          ...base,
          summary: `A synthetic summary of “${detail.conversation.subject}”: the sender asks for a reply and proposes next steps.`,
        } satisfies AiTaskResult;
      case 'action_items':
        return {
          task,
          ...base,
          items: [
            { text: 'Reply with your availability', due: 'Friday' },
            { text: 'Review the attached notes', due: null },
          ],
        } satisfies AiTaskResult;
      case 'suggest_labels': {
        const applied = new Set(detail.conversation.mailboxIds);
        const labels = db
          .mailboxList(detail.conversation.accountId)
          .filter((m) => m.role === null && m.selectable && !applied.has(m.id))
          .slice(0, 2)
          .map((m) => ({ mailboxId: m.id, name: m.path.join(' / ') }));
        return { task, ...base, labels, dropped: 0 } satisfies AiTaskResult;
      }
      case 'draft_reply':
        return {
          task,
          ...base,
          body: 'Thanks for the note. Friday works for me; I will send the details by Thursday.',
        } satisfies AiTaskResult;
      case 'suggest_folder': {
        // Like the real server: only an existing folder survives validation.
        const folders = db.folderList();
        if (folders.length === 0) throw new HttpError(409, 'conflict', 'Create a folder first.');
        const c = db.conv(conversationId);
        const pick =
          folders.find((f) => f.id === db.routeFor(c)) ??
          folders.find((f) => f.id !== detail.conversation.folderId) ??
          folders[0];
        return {
          task,
          ...base,
          folder: pick ? { folderId: pick.id, name: pick.name } : null,
          dropped: 0,
        } satisfies AiTaskResult;
      }
    }
  }
}

export { FieldError };
