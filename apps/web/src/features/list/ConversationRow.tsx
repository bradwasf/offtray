import type { ConversationSummary, EmailAddress } from '@offtray/contracts';
import { AccountDot } from '@offtray/ui';
import {
  AlarmClock,
  Check,
  CircleCheck,
  LoaderCircle,
  Paperclip,
  Pin,
  Star,
  Trash,
  TriangleExclamationPoint,
} from 'lucide-react';
import { Fragment, memo, type MouseEvent } from 'react';
import { shortName } from '../../lib/address';
import { cx } from '../../lib/cx';
import { formatFull, formatListTime, formatUpcoming } from '../../lib/time';

export interface RowProps {
  conv: ConversationSummary;
  index: number;
  setSize: number;
  active: boolean;
  open: boolean;
  checked: boolean;
  selectionMode: boolean;
  /** Show the account marker (unified views with more than one account). */
  accountColor: number | null;
  accountName: string | null;
  selfAddresses: ReadonlySet<string>;
  now: number;
  timeZone: string;
  canDone: boolean;
  onRowClick: (e: MouseEvent, id: ConversationSummary['id']) => void;
  onQuickAction: (
    id: ConversationSummary['id'],
    action: 'done' | 'snooze' | 'star' | 'trash',
  ) => void;
  onToggleCheck: (id: ConversationSummary['id']) => void;
}

/** Names for the sender line: full display name for a single sender, first names for threads, "me" for the owner. */
export function senderNames(participants: EmailAddress[], self: ReadonlySet<string>): string[] {
  const isMe = (p: EmailAddress) => self.has(p.address.toLowerCase());
  if (participants.length === 1) {
    const p = participants[0];
    if (!p) return [];
    return [isMe(p) ? 'me' : p.name?.trim() || p.address];
  }
  return participants.slice(-3).map((p) => (isMe(p) ? 'me' : shortName(p)));
}

export function senderLine(participants: EmailAddress[], self: ReadonlySet<string>): string {
  return senderNames(participants, self).join(', ');
}

/** State words read before the visible text (which forms the rest of the accessible name). */
function stateText(p: RowProps): string {
  const c = p.conv;
  return [
    c.unreadCount > 0 ? 'Unread' : null,
    c.priority === 'high' ? 'High priority' : null,
    c.starred ? 'Starred' : null,
    c.pinned ? 'Pinned' : null,
    c.hasAttachments ? 'Has attachments' : null,
    c.snoozedUntil
      ? `Snoozed until ${formatUpcoming(new Date(c.snoozedUntil), new Date(p.now), p.timeZone)}`
      : null,
    c.failed ? 'Last change failed' : c.pending ? 'Change pending' : null,
    p.accountName ? `${p.accountName} account` : null,
  ]
    .filter(Boolean)
    .join(', ');
}

export const ConversationRow = memo(function ConversationRow(p: RowProps) {
  const c = p.conv;
  const unread = c.unreadCount > 0;
  const time = formatListTime(c.lastMessageAt, new Date(p.now), p.timeZone);
  const quick = (action: 'done' | 'snooze' | 'star' | 'trash') => (e: MouseEvent) => {
    e.stopPropagation();
    p.onQuickAction(c.id, action);
  };

  return (
    <div
      id={`conv-${c.id}`}
      role="option"
      aria-selected={p.checked || (!p.selectionMode && p.open)}
      aria-posinset={p.index + 1}
      aria-setsize={p.setSize}
      data-id={c.id}
      className={cx(
        'row',
        unread && 'is-unread',
        p.active && 'is-active',
        p.open && 'is-open',
        p.checked && 'is-checked',
        p.selectionMode && 'is-selecting',
        c.failed && 'is-failed',
      )}
      onClick={(e) => p.onRowClick(e, c.id)}
    >
      <div className="row__gutter" aria-hidden="true">
        {p.selectionMode ? (
          <span
            className={cx('row__check', p.checked && 'is-on')}
            onClick={(e) => {
              e.stopPropagation();
              p.onToggleCheck(c.id);
            }}
          >
            {p.checked ? <Check /> : null}
          </span>
        ) : unread ? (
          <span className="row__dot" />
        ) : null}
      </div>
      <div className="row__body">
        <span className="ui-visually-hidden">{`${stateText(p)}. `}</span>
        <div className="row__line row__line--top">
          <span className="row__sender">
            {senderNames(c.participants, p.selfAddresses).map((n, i) => (
              <Fragment key={i}>
                {i > 0 ? ', ' : null}
                <bdi>{n}</bdi>
              </Fragment>
            ))}
          </span>
          {c.messageCount > 1 ? <span className="row__thread-count">{c.messageCount}</span> : null}
          <span className="row__meta">
            {c.failed ? (
              <span
                className="row__state row__state--failed"
                title="The last change failed"
                aria-hidden="true"
              >
                <TriangleExclamationPoint />
                Failed
              </span>
            ) : c.pending ? (
              <span className="row__state" title="Waiting for the provider">
                <LoaderCircle className="spin" />
              </span>
            ) : null}
            {c.hasAttachments ? <Paperclip className="row__icon" /> : null}
            {c.pinned ? <Pin className="row__icon row__icon--pin" /> : null}
            {c.starred ? <Star className="row__icon row__icon--star" /> : null}
            {c.snoozedUntil ? (
              <span className="row__snooze">
                <AlarmClock className="row__icon" />
                {formatListTime(c.snoozedUntil, new Date(p.now), p.timeZone)}
              </span>
            ) : null}
            {p.accountColor !== null ? (
              <span title={p.accountName ?? undefined} className="row__acct">
                <AccountDot colorIndex={p.accountColor} shape="square" />
              </span>
            ) : null}
            <time
              className="row__time"
              dateTime={c.lastMessageAt}
              title={formatFull(c.lastMessageAt, p.timeZone)}
            >
              {time}
            </time>
          </span>
        </div>
        <div className="row__line">
          {c.priority === 'high' ? (
            <span className="row__priority" aria-hidden="true">
              High
            </span>
          ) : null}
          <span className="row__subject" dir="auto">
            {c.subject || '(no subject)'}
          </span>
          <span className="row__snippet row__snippet--inline" dir="auto">
            {c.snippet}
          </span>
        </div>
        <div className="row__line row__line--snippet">
          <span className="row__snippet" dir="auto">
            {c.snippet}
          </span>
        </div>
      </div>
      <div className="row__actions" aria-hidden="true">
        {p.canDone ? (
          <span className="row__action" title="Done (E)" onClick={quick('done')}>
            <CircleCheck />
          </span>
        ) : null}
        <span className="row__action" title="Snooze (H)" onClick={quick('snooze')}>
          <AlarmClock />
        </span>
        <span
          className={cx('row__action', c.starred && 'is-on')}
          title="Star (S)"
          onClick={quick('star')}
        >
          <Star />
        </span>
        <span className="row__action" title="Trash (#)" onClick={quick('trash')}>
          <Trash />
        </span>
      </div>
    </div>
  );
});
