import type { OutboxAction, OutboxItem, ViewId } from '@offtray/contracts';
import { Button } from '@offtray/ui';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { CalendarClock, CircleAlert, Clock } from 'lucide-react';
import { useState } from 'react';
import { call, errorMessage } from '../../api/client';
import { qk, usePrefs } from '../../api/queries';
import { formatListTime, formatUpcoming } from '../../lib/time';
import { openCompose } from '../../state/app';
import { showToast } from '../../state/toasts';

const ACTION_LABEL: Record<OutboxAction, string> = {
  mark_sent: 'It was sent',
  restore_draft: 'Restore draft',
  send_now: 'Send now',
};

export const useOutbox = () =>
  useQuery({ queryKey: qk.outbox, queryFn: async () => (await call('listOutbox')).items });

/**
 * Messages in the outbox. Scheduled sends live here, not in a conversation,
 * so the Scheduled view lists them with Cancel. Sends that wait for an owner
 * decision ("delivery uncertain": the provider may have accepted a message,
 * which is never retried automatically; or a scheduled send held because its
 * time passed while the server was offline) are shown in Drafts, Scheduled and
 * Sent with the explicit choices the server offers.
 */
export function OutboxPanel({ view }: { view: ViewId }) {
  const outbox = useOutbox();
  const items = outbox.data ?? [];
  const waiting = items.filter((i) => i.actions.length > 0);
  const scheduled =
    view === 'scheduled'
      ? items.filter((i) => i.status === 'scheduled' || i.status === 'undo_window')
      : [];
  if (waiting.length === 0 && scheduled.length === 0) return null;
  return (
    <section className="outbox-panel" aria-label="Outbox">
      {waiting.length > 0 ? (
        <ul className="outbox-panel__list" aria-label="Messages that need a decision">
          {waiting.map((i) => (
            <OutboxRow key={i.id} item={i} />
          ))}
        </ul>
      ) : null}
      {scheduled.length > 0 ? (
        <ul className="outbox-panel__list" aria-label="Scheduled messages">
          {scheduled.map((i) => (
            <OutboxRow key={i.id} item={i} />
          ))}
        </ul>
      ) : null}
    </section>
  );
}

function OutboxRow({ item }: { item: OutboxItem }) {
  const qc = useQueryClient();
  const prefs = usePrefs();
  const [busy, setBusy] = useState(false);
  const run = async (fn: () => Promise<unknown>, done: string) => {
    setBusy(true);
    try {
      await fn();
      showToast({ message: done });
    } catch (e) {
      showToast({ tone: 'danger', message: errorMessage(e) });
    } finally {
      setBusy(false);
      void qc.invalidateQueries({ queryKey: qk.outbox });
      void qc.invalidateQueries({ queryKey: qk.drafts });
      void qc.invalidateQueries({ queryKey: qk.lists });
      void qc.invalidateQueries({ queryKey: qk.counts });
    }
  };
  const uncertain = item.status === 'unknown';
  const held = item.actions.includes('send_now');
  const subject = item.subject || '(no subject)';
  return (
    <li className="outbox-row" data-status={item.status}>
      <span className="outbox-row__icon" aria-hidden="true">
        {uncertain || held ? (
          <CircleAlert />
        ) : item.status === 'scheduled' ? (
          <CalendarClock />
        ) : (
          <Clock />
        )}
      </span>
      <div className="outbox-row__text">
        <strong dir="auto">{subject}</strong>
        <span className="outbox-row__state">
          {uncertain
            ? 'Delivery uncertain: the provider may have accepted this message. It is never sent again automatically; check your Sent folder or with the recipients, then decide.'
            : held
              ? (item.errorMessage ??
                'Held: the scheduled time passed while the server was offline.')
              : `Scheduled for ${formatUpcoming(new Date(item.sendAt), new Date(), prefs.timezone)}`}
        </span>
      </div>
      <div className="outbox-row__actions">
        {item.actions.length > 0 ? (
          item.actions.map((a) => (
            <Button
              key={a}
              size="sm"
              variant={a === 'restore_draft' ? 'ghost' : 'secondary'}
              disabled={busy}
              onClick={() =>
                void run(
                  () =>
                    call('resolveOutboxItem', {
                      params: { outboxId: item.id },
                      body: { action: a },
                    }),
                  a === 'restore_draft'
                    ? 'The draft is back in Drafts'
                    : a === 'mark_sent'
                      ? 'Marked as sent'
                      : 'Sending now',
                )
              }
            >
              {ACTION_LABEL[a]}
            </Button>
          ))
        ) : item.status === 'scheduled' || item.status === 'undo_window' ? (
          <Button
            size="sm"
            variant="ghost"
            disabled={busy}
            onClick={() =>
              void run(
                () => call('cancelOutboxItem', { params: { outboxId: item.id } }),
                'Cancelled. The draft is back in Drafts',
              )
            }
          >
            Cancel send
          </Button>
        ) : null}
      </div>
    </li>
  );
}

export const useDraftList = () =>
  useQuery({ queryKey: qk.drafts, queryFn: async () => (await call('listDrafts')).items });

/**
 * Drafts kept on this server (the Drafts view). A new message's draft has
 * no conversation yet, so it would not appear among the conversations: it is
 * listed here and opens in the composer.
 */
export function DraftsPanel() {
  const drafts = useDraftList();
  const prefs = usePrefs();
  const items = drafts.data ?? [];
  if (items.length === 0) return null;
  return (
    <section className="outbox-panel" aria-label="Saved drafts">
      <ul className="outbox-panel__list" aria-label="Drafts">
        {items.map((d) => (
          <li key={d.id} className="outbox-row">
            <span className="outbox-row__icon" aria-hidden="true">
              <Clock />
            </span>
            <button
              type="button"
              className="outbox-row__text outbox-row__open"
              onClick={() => openCompose({ kind: d.kind, accountId: d.accountId, draftId: d.id })}
            >
              <strong dir="auto">{d.subject || '(no subject)'}</strong>
              <span className="outbox-row__state">
                {d.to.length > 0
                  ? `To ${d.to.map((a) => a.name || a.address).join(', ')}`
                  : 'No recipients yet'}{' '}
                · Edited {formatListTime(d.updatedAt, new Date(), prefs.timezone)}
                {d.syncConflict ? ' · Conflict: kept both versions' : ''}
              </span>
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
}
