import './compose.css';
import * as DropdownMenu from '@radix-ui/react-dropdown-menu';
import type {
  Account,
  CreateDraftRequest,
  Draft,
  DraftContent,
  Identity,
} from '@offtray/contracts';
import { AccountDot, Banner, Button, IconButton, Kbd, Spinner } from '@offtray/ui';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import {
  CalendarClock,
  ChevronDown,
  Maximize2,
  Minimize2,
  Paperclip,
  Trash,
  TriangleExclamationPoint,
  X,
} from 'lucide-react';
import {
  type DragEvent,
  type KeyboardEvent,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { call, errorMessage, isApiError, uploadDraftAttachment } from '../../api/client';
import { qk, useAccounts, usePrefs } from '../../api/queries';
import { isValidAddress } from '../../lib/address';
import { newOperationId } from '../../lib/ids';
import { isApplePlatform } from '../../lib/keyboard';
import { parseLocalDateTime, snoozePresets, toLocalInputValue } from '../../lib/snooze';
import { formatBytes, formatUpcoming } from '../../lib/time';
import {
  closeCompose,
  type ComposeIntent,
  navStore,
  openCompose,
  setUi,
  useUi,
} from '../../state/app';
import { showToast } from '../../state/toasts';
import { confirmAction } from '../overlays/Confirm';
import {
  contentOf,
  draftSyncKey,
  mentionsAttachment,
  retryDelay,
  SAVE_DEBOUNCE_MS,
  type SaveState,
  type SaveStatus,
  saveDraft,
  saveStatus,
  sameContent,
  SYNC_RECHECK_MS,
} from './draftSync';
import { liveDraftStore } from '../../state/unsent';
import { AiReplySuggest } from '../ai/AiReplySuggest';
import { OfflineDraftNote } from './OfflineDraftNote';
import { RecipientField } from './RecipientField';

const KIND_TITLE: Record<Draft['kind'], string> = {
  new: 'New message',
  reply: 'Reply',
  reply_all: 'Reply all',
  forward: 'Forward',
};

function defaultAccount(intent: ComposeIntent, accounts: Account[]): Account | undefined {
  if (intent.accountId) return accounts.find((a) => a.id === intent.accountId);
  const loc = navStore.get().location;
  const fromLoc =
    (loc.kind === 'view' || loc.kind === 'mailbox') && loc.accountId
      ? accounts.find((a) => a.id === loc.accountId)
      : undefined;
  return fromLoc ?? accounts[0];
}

function SaveIndicator({ state, status }: { state: SaveState; status: SaveStatus }) {
  return (
    <span
      className={`save-state save-state--${state.kind} save-state--${status.tone}`}
      role="status"
      aria-live="polite"
      data-testid="save-state"
    >
      {status.tone === 'busy' ? <Spinner size={10} /> : null}
      {status.tone === 'warning' ? <TriangleExclamationPoint aria-hidden="true" /> : null}
      {status.text}
    </span>
  );
}

/** A new draft with the same text, for one that was removed elsewhere. */
async function recreate(d: Draft, content: DraftContent): Promise<Draft | null> {
  const attempt = (body: CreateDraftRequest) => call('createDraft', { body }).catch(() => null);
  return (
    (await attempt({
      accountId: d.accountId,
      kind: d.kind,
      inReplyToMessageId: d.inReplyToMessageId ?? undefined,
      content,
    })) ??
    // The source message may be gone too.
    (await attempt({ accountId: d.accountId, kind: 'new', content }))
  );
}

export default function Composer({ intent }: { intent: ComposeIntent & { key: number } }) {
  const qc = useQueryClient();
  const prefs = usePrefs();
  const { data: accounts = [] } = useAccounts();
  const full = useUi((s) => s.composeFull);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [content, setContent] = useState<DraftContent | null>(null);
  const [saveState, setSaveState] = useState<SaveState>({ kind: 'idle' });
  const [stash, setStash] = useState<DraftContent | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [initError, setInitError] = useState<string | null>(null);
  const [showCc, setShowCc] = useState(false);
  const [sending, setSending] = useState(false);
  const [uploads, setUploads] = useState(0);
  const [dragging, setDragging] = useState(false);
  const [scheduleOpen, setScheduleOpen] = useState(false);
  const [customAt, setCustomAt] = useState(() =>
    toLocalInputValue(new Date(Date.now() + 86_400_000), prefs.timezone),
  );

  const rev = useRef(0);
  const latest = useRef<DraftContent | null>(null);
  latest.current = content;
  const saved = useRef<DraftContent | null>(null);
  const draftRef = useRef<Draft | null>(null);
  draftRef.current = draft;
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const attempts = useRef(0);
  const queue = useRef<Promise<unknown>>(Promise.resolve());
  const started = useRef(false);
  const fileInput = useRef<HTMLInputElement>(null);
  const bodyRef = useRef<HTMLTextAreaElement>(null);
  const titleId = `compose-title-${intent.key}`;

  const enqueue = useCallback(<T,>(fn: () => Promise<T>): Promise<T> => {
    const p = queue.current.then(fn, fn);
    queue.current = p.catch(() => undefined);
    return p;
  }, []);

  const apply = useCallback((d: Draft) => {
    setDraft(d);
    const c = contentOf(d);
    setContent(c);
    saved.current = c;
    rev.current = d.revision;
    if (d.cc.length || d.bcc.length) setShowCc(true);
  }, []);

  /* ------------------------------------------------------------- init */

  const init = useCallback(async () => {
    setInitError(null);
    try {
      if (intent.draftId) {
        const d = await call('getDraft', { params: { draftId: intent.draftId as Draft['id'] } });
        apply(d);
        // Text kept in memory across a sign-out: put it back, and let autosave store it.
        if (intent.restore && !sameContent(contentOf(d), intent.restore))
          setContent(intent.restore);
        return;
      }
      const account = defaultAccount(intent, accounts);
      if (!account) throw new Error('no account');
      const d = await call('createDraft', {
        body: {
          accountId: account.id,
          kind: intent.kind,
          inReplyToMessageId: intent.inReplyToMessageId,
          content: intent.restore
            ? intent.restore
            : intent.to || intent.subject
              ? { to: intent.to ?? [], subject: intent.subject ?? '' }
              : undefined,
        },
      });
      apply(d);
      void qc.invalidateQueries({ queryKey: qk.drafts });
    } catch (e) {
      setInitError(errorMessage(e));
    }
  }, [intent, accounts, apply, qc]);

  useEffect(() => {
    if (started.current || accounts.length === 0) return;
    started.current = true;
    void init();
  }, [init, accounts.length]);

  const focusRecipient =
    (draft?.kind === 'new' || draft?.kind === 'forward') && draft.to.length === 0;

  // Set initial focus before the first paint. A later animation frame could
  // steal a keystroke from a field the user has already selected.
  useLayoutEffect(() => {
    if (!draft || focusRecipient) return;
    const ta = bodyRef.current;
    if (ta) {
      ta.focus();
      ta.setSelectionRange(0, 0);
      ta.scrollTop = 0;
    }
  }, [draft?.id]);

  /* ------------------------------------------------------------- save */

  const flushOnce = useCallback(async (): Promise<boolean> => {
    const d = draftRef.current;
    const c = latest.current;
    if (!d || !c) return false;
    if (saved.current && sameContent(c, saved.current)) return true;
    setSaveState({ kind: 'saving' });
    const outcome = await saveDraft(d.id, rev.current, c);
    if (outcome.ok) {
      attempts.current = 0;
      rev.current = outcome.draft.revision;
      saved.current = c;
      setDraft((prev) =>
        prev
          ? {
              ...prev,
              revision: outcome.draft.revision,
              attachments: outcome.draft.attachments,
              syncState: outcome.draft.syncState,
            }
          : prev,
      );
      setSaveState({ kind: 'saved', at: Date.now() });
      return latest.current ? sameContent(latest.current, c) : true;
    }
    if ('conflict' in outcome) {
      setSaveState({ kind: 'conflict', server: outcome.conflict });
      return false;
    }
    if (isApiError(outcome.error, 'not_found')) {
      // Removed elsewhere (e.g. deleted in another mail app) while open here:
      // keep the text as a new draft rather than losing it.
      const again = await recreate(d, c);
      if (again) {
        apply(again);
        setContent(c);
        saved.current = c;
        setSaveState({ kind: 'saved', at: Date.now() });
        showToast({
          message: 'This draft was removed elsewhere. Your text was kept as a new draft.',
        });
        void qc.invalidateQueries({ queryKey: qk.drafts });
        return true;
      }
      setSaveState({ kind: 'error', retryAt: Date.now() });
      setError('This draft no longer exists on the server. Copy your text before closing.');
      return false;
    }
    const delay = retryDelay(attempts.current);
    attempts.current += 1;
    setSaveState({ kind: 'error', retryAt: Date.now() + delay });
    if (timer.current) clearTimeout(timer.current);
    timer.current = setTimeout(() => void enqueue(flushOnce), delay);
    return false;
  }, [enqueue, apply, qc]);

  useEffect(() => {
    if (!content || !draft || saveState.kind === 'conflict') return;
    if (saved.current && sameContent(content, saved.current)) return;
    if (timer.current) clearTimeout(timer.current);
    timer.current = setTimeout(() => void enqueue(flushOnce), SAVE_DEBOUNCE_MS);
    return () => {
      if (timer.current) clearTimeout(timer.current);
    };
  }, [content, draft, saveState.kind, enqueue, flushOnce]);

  const dirty = !!content && !!saved.current && !sameContent(content, saved.current);

  /* ------------------------------------------------- provider sync state */

  // Drafts events invalidate ['drafts', …], so this follows the provider
  // save; the slow re-check covers a missed event while a save is pending.
  const pending = draft?.syncState === 'syncing' || draft?.syncState === 'error';
  const { data: remote } = useQuery({
    queryKey: draftSyncKey(draft?.id ?? ''),
    queryFn: () => call('getDraft', { params: { draftId: (draft?.id ?? '') as Draft['id'] } }),
    enabled: !!draft,
    refetchInterval: pending ? SYNC_RECHECK_MS : false,
    retry: false,
  });
  // Only the sync state of the revision shown here is taken over. A newer
  // revision (edited on another device or adopted from the provider) never
  // replaces the open text: the next save reports the conflict instead.
  useEffect(() => {
    if (!remote || remote.id !== draftRef.current?.id || remote.revision !== rev.current) return;
    setDraft((prev) =>
      prev && prev.id === remote.id
        ? { ...prev, syncState: remote.syncState, syncConflict: remote.syncConflict }
        : prev,
    );
  }, [remote]);

  const account = accounts.find((a) => a.id === draft?.accountId);
  const status = saveStatus(saveState, dirty, draft, account?.provider);

  // Mirror the open message into memory so a session that ends mid-compose can't lose it.
  useEffect(() => {
    if (!content) return;
    liveDraftStore.set({
      draftId: draft?.id ?? null,
      kind: draft?.kind ?? intent.kind,
      content,
      unsaved: dirty,
    });
  }, [content, draft?.id, draft?.kind, intent.kind, dirty]);
  useEffect(() => () => liveDraftStore.set(null), []);

  // Never lose typed text to an accidental reload.
  useEffect(() => {
    const onUnload = (e: BeforeUnloadEvent) => {
      if (latest.current && saved.current && !sameContent(latest.current, saved.current))
        e.preventDefault();
    };
    window.addEventListener('beforeunload', onUnload);
    return () => window.removeEventListener('beforeunload', onUnload);
  }, []);

  /* ------------------------------------------------------- identities */

  const identities = useMemo(() => {
    const out: { identity: Identity; account: Account }[] = [];
    for (const a of accounts) {
      if (draft && draft.kind !== 'new' && a.id !== draft.accountId) continue;
      for (const i of a.identities) out.push({ identity: i, account: a });
    }
    return out;
  }, [accounts, draft]);
  const currentIdentity = identities.find((x) => x.identity.id === content?.identityId);

  const changeIdentity = async (identityId: string) => {
    const target = identities.find((x) => x.identity.id === identityId);
    if (!target || !content || !draft) return;
    if (target.account.id === draft.accountId) {
      setContent({ ...content, identityId: target.identity.id });
      return;
    }
    // A different account needs its own draft; the text moves with it.
    await enqueue(async () => {
      try {
        const moved = await call('createDraft', {
          body: {
            accountId: target.account.id,
            kind: 'new',
            content: { ...content, identityId: target.identity.id },
          },
        });
        await call('deleteDraft', { params: { draftId: draft.id } }).catch(() => undefined);
        apply(moved);
      } catch (e) {
        setError(`Couldn’t switch the sending account. ${errorMessage(e)}`);
      }
    });
  };

  /* ------------------------------------------------------ attachments */

  const upload = (files: FileList | File[]) => {
    for (const file of Array.from(files)) {
      setUploads((n) => n + 1);
      void enqueue(async () => {
        const d = draftRef.current;
        if (!d) return;
        try {
          const updated = await uploadDraftAttachment(d.id, file);
          rev.current = updated.revision;
          setDraft((prev) =>
            prev ? { ...prev, revision: updated.revision, attachments: updated.attachments } : prev,
          );
        } catch (e) {
          showToast({ tone: 'danger', message: `Couldn’t attach the file. ${errorMessage(e)}` });
        } finally {
          setUploads((n) => n - 1);
        }
      });
    }
  };

  /** Puts an AI reply suggestion (accepted with a click) above the quoted text, selected. */
  const insertSuggestion = (text: string) => {
    setContent((c) => {
      if (!c) return c;
      const sep = c.bodyText === '' ? '' : c.bodyText.startsWith('\n') ? '\n' : '\n\n';
      return { ...c, bodyText: text + sep + c.bodyText };
    });
    requestAnimationFrame(() => {
      const ta = bodyRef.current;
      if (!ta) return;
      ta.focus();
      ta.setSelectionRange(0, text.length);
      ta.scrollTop = 0;
    });
  };

  const removeAttachment = (attachmentId: string) =>
    void enqueue(async () => {
      const d = draftRef.current;
      if (!d) return;
      try {
        const updated = await call('removeDraftAttachment', {
          params: {
            draftId: d.id,
            attachmentId: attachmentId as Draft['attachments'][number]['id'],
          },
        });
        rev.current = updated.revision;
        setDraft((prev) =>
          prev ? { ...prev, revision: updated.revision, attachments: updated.attachments } : prev,
        );
      } catch (e) {
        showToast({
          tone: 'danger',
          message: `Couldn’t remove the attachment. ${errorMessage(e)}`,
        });
      }
    });

  /* ------------------------------------------------------------- send */

  const send = async (sendAt: Date | null) => {
    if (!content || !draft || sending) return;
    setError(null);
    const all = [...content.to, ...content.cc, ...content.bcc];
    if (all.length === 0) return setError('Add at least one recipient.');
    if (all.some((a) => !isValidAddress(a.address)))
      return setError('Fix the highlighted addresses before sending.');
    if (!content.subject.trim()) {
      const ok = await confirmAction({
        title: 'Send without a subject?',
        body: 'The message has no subject line.',
        confirmLabel: 'Send anyway',
        tone: 'primary',
      });
      if (!ok) return;
    }
    if (mentionsAttachment(content.bodyText) && draft.attachments.length === 0) {
      const ok = await confirmAction({
        title: 'Send without an attachment?',
        body: 'Your message mentions an attachment, but nothing is attached.',
        confirmLabel: 'Send anyway',
        cancelLabel: 'Go back',
        tone: 'primary',
      });
      if (!ok) return;
    }
    setSending(true);
    if (timer.current) clearTimeout(timer.current);
    const savedOk = await enqueue(flushOnce);
    if (
      !savedOk &&
      !(saved.current && latest.current && sameContent(saved.current, latest.current))
    ) {
      setSending(false);
      if (saveStateRef.current.kind !== 'conflict')
        setError('The draft couldn’t be saved, so it wasn’t sent. Your text is still here.');
      return;
    }
    try {
      const item = await enqueue(() =>
        call('sendDraft', {
          params: { draftId: draft.id },
          body: {
            idempotencyKey: newOperationId(),
            expectedRevision: rev.current,
            sendAt: sendAt ? sendAt.toISOString() : null,
          },
        }),
      );
      saved.current = latest.current;
      closeCompose();
      void qc.invalidateQueries({ queryKey: qk.drafts });
      void qc.invalidateQueries({ queryKey: qk.outbox });
      const due = Date.parse(item.sendAt);
      const undo = {
        label: 'Undo',
        shortcut: 'Z',
        run: async () => {
          try {
            await call('cancelOutboxItem', { params: { outboxId: item.id } });
            openCompose({ kind: draft.kind, draftId: draft.id });
            void qc.invalidateQueries({ queryKey: qk.outbox });
          } catch (e) {
            showToast({ tone: 'danger', message: `Too late to undo: ${errorMessage(e)}` });
          }
        },
      };
      if (item.status === 'scheduled') {
        showToast({
          message: `Scheduled for ${formatUpcoming(new Date(due), new Date(), prefs.timezone)}`,
          action: undo,
          duration: 10_000,
        });
      } else if (due > Date.now() + 500) {
        showToast({
          message: 'Sending…',
          action: undo,
          countdownUntil: due,
          duration: Math.max(1500, due - Date.now()),
        });
      } else {
        showToast({ message: 'Sent' });
      }
    } catch (e) {
      setSending(false);
      if (isApiError(e, 'conflict')) {
        const server = await call('getDraft', { params: { draftId: draft.id } }).catch(() => null);
        if (server) setSaveState({ kind: 'conflict', server });
        return;
      }
      setError(`Not sent. ${errorMessage(e)} Your message is still here.`);
    }
  };
  const saveStateRef = useRef(saveState);
  saveStateRef.current = saveState;

  /* ------------------------------------------------------ close/discard */

  const isEmpty = (c: DraftContent | null) =>
    !c ||
    (c.to.length + c.cc.length + c.bcc.length === 0 &&
      !c.subject.trim() &&
      !c.bodyText.replace(/--\s?\n[\s\S]*$/, '').trim());

  const close = async () => {
    if (timer.current) clearTimeout(timer.current);
    if (
      draft &&
      isEmpty(latest.current) &&
      draft.attachments.length === 0 &&
      draft.kind === 'new'
    ) {
      closeCompose();
      void call('deleteDraft', { params: { draftId: draft.id } }).then(
        () => qc.invalidateQueries({ queryKey: qk.drafts }),
        () => undefined,
      );
      return;
    }
    const ok = await enqueue(flushOnce);
    if (!ok && dirtyRef.current) {
      const discard = await confirmAction({
        title: 'This draft isn’t saved',
        body: 'The server couldn’t save your latest changes. If you close now, they will be lost.',
        confirmLabel: 'Close and lose changes',
        cancelLabel: 'Keep editing',
        tone: 'danger',
      });
      if (!discard) return;
    }
    closeCompose();
    void qc.invalidateQueries({ queryKey: qk.drafts });
    if (draft && !isEmpty(latest.current)) showToast({ message: 'Saved to Drafts' });
  };
  const dirtyRef = useRef(dirty);
  dirtyRef.current = dirty;

  const discard = async () => {
    if (!draft) return closeCompose();
    if (!isEmpty(latest.current)) {
      const ok = await confirmAction({
        title: 'Discard this draft?',
        body: 'The draft will be deleted from this server.',
        confirmLabel: 'Discard',
        tone: 'danger',
      });
      if (!ok) return;
    }
    if (timer.current) clearTimeout(timer.current);
    try {
      await enqueue(() => call('deleteDraft', { params: { draftId: draft.id } }));
      closeCompose();
      void qc.invalidateQueries({ queryKey: qk.drafts });
      showToast({ message: 'Draft discarded' });
    } catch (e) {
      setError(`Couldn’t discard the draft. ${errorMessage(e)}`);
    }
  };

  const onKeyDown = (e: KeyboardEvent) => {
    const mod = isApplePlatform() ? e.metaKey : e.ctrlKey;
    if (mod && e.key === 'Enter') {
      e.preventDefault();
      void send(null);
    } else if (
      e.key === 'Escape' &&
      !e.defaultPrevented &&
      !(e.target as Element).closest('[role="combobox"][aria-expanded="true"]')
    ) {
      e.preventDefault();
      void close();
    }
  };

  const onDrop = (e: DragEvent) => {
    e.preventDefault();
    setDragging(false);
    if (e.dataTransfer.files.length) upload(e.dataTransfer.files);
  };

  const conflict = saveState.kind === 'conflict' ? saveState.server : null;
  const presets = useMemo(
    () => snoozePresets(new Date(), prefs).filter((p) => p.id !== 'later_today'),
    [prefs, scheduleOpen],
  );
  const customDate = parseLocalDateTime(customAt, prefs.timezone);

  return (
    <section
      className="composer"
      data-full={full || undefined}
      role="dialog"
      aria-modal="false"
      aria-labelledby={titleId}
      onKeyDown={onKeyDown}
      onDragOver={(e) => {
        if (e.dataTransfer.types.includes('Files')) {
          e.preventDefault();
          setDragging(true);
        }
      }}
      onDragLeave={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node)) setDragging(false);
      }}
      onDrop={onDrop}
      data-testid="composer"
    >
      <header className="composer__head">
        <h2 id={titleId} className="composer__title">
          {draft ? KIND_TITLE[draft.kind] : KIND_TITLE[intent.kind]}
        </h2>
        <SaveIndicator state={saveState} status={status} />
        <div className="composer__head-actions">
          <IconButton
            label={full ? 'Shrink' : 'Full window'}
            size="sm"
            onClick={() => setUi({ composeFull: !full })}
          >
            {full ? <Minimize2 /> : <Maximize2 />}
          </IconButton>
          <IconButton
            label="Close (keeps the draft)"
            shortcut="Esc"
            size="sm"
            onClick={() => void close()}
          >
            <X />
          </IconButton>
        </div>
      </header>
      <OfflineDraftNote unsaved={dirty || saveState.kind === 'error'} />

      {initError ? (
        <div className="composer__init-error">
          <Banner
            tone="danger"
            icon={<TriangleExclamationPoint />}
            actions={
              <Button size="sm" onClick={() => void init()}>
                Try again
              </Button>
            }
          >
            Couldn’t start a draft. {initError}
          </Banner>
        </div>
      ) : !content || !draft ? (
        <div className="composer__loading" aria-busy="true">
          <Spinner size={16} label="Preparing draft" />
        </div>
      ) : (
        <>
          {conflict ? (
            <Banner
              tone="warning"
              className="composer__banner"
              icon={<TriangleExclamationPoint />}
              actions={
                <>
                  <Button
                    size="sm"
                    variant="secondary"
                    onClick={() => {
                      rev.current = conflict.revision;
                      setDraft((d) => (d ? { ...d, attachments: conflict.attachments } : d));
                      setSaveState({ kind: 'idle' });
                      saved.current = contentOf(conflict);
                      void enqueue(flushOnce);
                    }}
                  >
                    Keep mine
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() => {
                      setStash(latest.current);
                      apply(conflict);
                      setSaveState({ kind: 'saved', at: Date.now() });
                    }}
                  >
                    Use other version
                  </Button>
                </>
              }
            >
              This draft was changed on another device. Nothing has been overwritten. Choose which
              version to keep.
            </Banner>
          ) : null}
          {stash ? (
            <Banner
              tone="info"
              className="composer__banner"
              actions={
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() => {
                    setContent(stash);
                    setStash(null);
                  }}
                >
                  Restore my version
                </Button>
              }
            >
              Showing the version from the other device. Your version is kept until you close this
              window.
            </Banner>
          ) : null}

          <div className="composer__fields">
            <div className="compose-field">
              <label htmlFor={`from-${intent.key}`} className="compose-field__label">
                From
              </label>
              <div className="from-select">
                {currentIdentity ? (
                  <AccountDot colorIndex={currentIdentity.account.colorIndex} shape="square" />
                ) : null}
                <select
                  id={`from-${intent.key}`}
                  value={content.identityId}
                  onChange={(e) => void changeIdentity(e.target.value)}
                  aria-describedby={
                    currentIdentity && !currentIdentity.identity.providerConfirmed
                      ? `from-note-${intent.key}`
                      : undefined
                  }
                >
                  {identities.map(({ identity, account }) => (
                    <option key={identity.id} value={identity.id}>
                      {identity.name ? `${identity.name} <${identity.address}>` : identity.address}{' '}
                      · {account.displayName}
                    </option>
                  ))}
                </select>
                <ChevronDown className="from-select__chevron" aria-hidden="true" />
              </div>
              {currentIdentity && !currentIdentity.identity.providerConfirmed ? (
                <span id={`from-note-${intent.key}`} className="compose-field__note">
                  Not confirmed by the provider as a sending address
                </span>
              ) : null}
            </div>
            <RecipientField
              accountId={draft.accountId}
              label="To"
              value={content.to}
              onChange={(to) => setContent((c) => (c ? { ...c, to } : c))}
              autoFocus={focusRecipient}
              trailing={
                !showCc ? (
                  <button
                    type="button"
                    className="compose-field__toggle"
                    onClick={() => setShowCc(true)}
                  >
                    Cc Bcc
                  </button>
                ) : null
              }
            />
            {showCc ? (
              <>
                <RecipientField
                  accountId={draft.accountId}
                  label="Cc"
                  value={content.cc}
                  onChange={(cc) => setContent((c) => (c ? { ...c, cc } : c))}
                />
                <RecipientField
                  accountId={draft.accountId}
                  label="Bcc"
                  value={content.bcc}
                  onChange={(bcc) => setContent((c) => (c ? { ...c, bcc } : c))}
                />
              </>
            ) : null}
            <div className="compose-field">
              <label htmlFor={`subject-${intent.key}`} className="compose-field__label">
                Subject
              </label>
              <input
                id={`subject-${intent.key}`}
                className="compose-field__input"
                value={content.subject}
                dir="auto"
                onChange={(e) => setContent((c) => (c ? { ...c, subject: e.target.value } : c))}
              />
            </div>
          </div>

          <textarea
            ref={bodyRef}
            className="composer__body"
            aria-label="Message"
            dir="auto"
            value={content.bodyText}
            onChange={(e) => setContent((c) => (c ? { ...c, bodyText: e.target.value } : c))}
          />

          {draft.attachments.length > 0 || uploads > 0 ? (
            <ul className="composer__attachments" aria-label="Attachments">
              {draft.attachments.map((a) => (
                <li key={a.id} className="compose-attachment">
                  <Paperclip aria-hidden="true" />
                  <span className="compose-attachment__name" dir="auto" title={a.filename}>
                    {a.filename}
                  </span>
                  <span className="compose-attachment__size">{formatBytes(a.sizeBytes)}</span>
                  <button
                    type="button"
                    className="compose-attachment__remove"
                    aria-label={`Remove ${a.filename}`}
                    onClick={() => removeAttachment(a.id)}
                  >
                    <X />
                  </button>
                </li>
              ))}
              {uploads > 0 ? (
                <li className="compose-attachment compose-attachment--uploading">
                  <Spinner size={12} /> Uploading {uploads > 1 ? `${uploads} files` : 'file'}…
                </li>
              ) : null}
            </ul>
          ) : null}

          <AiReplySuggest draft={draft} onInsert={insertSuggestion} />

          {error ? (
            <p className="composer__error" role="alert">
              <TriangleExclamationPoint aria-hidden="true" />
              {error}
            </p>
          ) : null}

          <footer className="composer__foot">
            <div className="send-group">
              <Button
                variant="primary"
                onClick={() => void send(null)}
                disabled={sending || uploads > 0}
              >
                {sending ? <Spinner size={12} /> : null}
                Send
                <Kbd className="send-group__kbd">{isApplePlatform() ? '⌘↩' : 'Ctrl ↩'}</Kbd>
              </Button>
              <DropdownMenu.Root open={scheduleOpen} onOpenChange={setScheduleOpen}>
                <DropdownMenu.Trigger asChild>
                  <button
                    type="button"
                    className="send-group__more"
                    aria-label="Schedule send"
                    disabled={sending}
                  >
                    <CalendarClock />
                  </button>
                </DropdownMenu.Trigger>
                <DropdownMenu.Portal>
                  <DropdownMenu.Content
                    className="menu"
                    side="top"
                    align="start"
                    sideOffset={6}
                    collisionPadding={8}
                  >
                    <DropdownMenu.Label className="menu__heading">Send later</DropdownMenu.Label>
                    {presets.map((p) => (
                      <DropdownMenu.Item
                        key={p.id}
                        className="menu__item"
                        onSelect={() => void send(p.at)}
                      >
                        <span className="menu__label">{p.label}</span>
                        <span className="menu__note">{p.detail}</span>
                      </DropdownMenu.Item>
                    ))}
                    <DropdownMenu.Separator className="menu__sep" />
                    <div className="schedule-custom" onKeyDown={(e) => e.stopPropagation()}>
                      <label htmlFor={`sched-${intent.key}`}>
                        Date and time ({prefs.timezone})
                      </label>
                      <input
                        id={`sched-${intent.key}`}
                        type="datetime-local"
                        className="ui-input"
                        value={customAt}
                        onChange={(e) => setCustomAt(e.target.value)}
                      />
                      <Button
                        size="sm"
                        variant="secondary"
                        disabled={!customDate || customDate.getTime() <= Date.now()}
                        onClick={() => {
                          setScheduleOpen(false);
                          if (customDate) void send(customDate);
                        }}
                      >
                        Schedule
                      </Button>
                    </div>
                  </DropdownMenu.Content>
                </DropdownMenu.Portal>
              </DropdownMenu.Root>
            </div>
            <IconButton
              label="Attach files"
              tooltip="top"
              onClick={() => fileInput.current?.click()}
            >
              <Paperclip />
            </IconButton>
            <input
              ref={fileInput}
              type="file"
              multiple
              hidden
              onChange={(e) => {
                if (e.target.files) upload(e.target.files);
                e.target.value = '';
              }}
            />
            <span className="toolbar-spacer" />
            <IconButton label="Discard draft" tooltip="top" onClick={() => void discard()}>
              <Trash />
            </IconButton>
          </footer>
        </>
      )}
      {dragging ? (
        <div className="composer__drop" aria-hidden="true">
          Drop files to attach
        </div>
      ) : null}
    </section>
  );
}
