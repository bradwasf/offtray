import * as DropdownMenu from '@radix-ui/react-dropdown-menu';
import type { ConversationDetail, ConversationId } from '@offtray/contracts';
import { AccountDot, Button, IconButton, Kbd } from '@offtray/ui';
import {
  AlarmClock,
  ArrowLeft,
  ChevronDown,
  ChevronUp,
  CircleCheck,
  Ellipsis,
  FolderInput,
  Forward,
  Mail,
  MailOpen,
  Pin,
  Reply,
  ReplyAll,
  Star,
  Trash,
} from 'lucide-react';
import { useEffect, useMemo, useRef } from 'react';
import { errorMessage } from '../../api/client';
import { useAccountMap, useConversation, usePrefs } from '../../api/queries';
import { cx } from '../../lib/cx';
import { keyLabel } from '../../lib/keyboard';
import { formatUpcoming } from '../../lib/time';
import {
  navigate,
  openCompose,
  openConversation,
  setUi,
  useNav,
  useSelection,
} from '../../state/app';
import { useFolderMap } from '../folders/api';
import '../folders/folders.css';
import { AiPanel } from '../ai/AiPanel';
import { canAll, step, triage } from '../commands/commands';
import { useCommands } from '../commands/CommandsProvider';
import type { LayoutMode } from '../layout/MailApp';
import { DropdownMenuItems, conversationMenu } from '../triage/menuModel';
import { MessageView } from './MessageView';

export function Reader({ mode }: { mode: LayoutMode }) {
  const openId = useNav((s) => s.openId);
  return (
    <section
      className="reader-pane"
      aria-label="Conversation"
      data-empty={openId ? undefined : true}
    >
      {openId ? <ConversationView key={openId} id={openId} mode={mode} /> : <ReaderEmpty />}
    </section>
  );
}

function ReaderEmpty() {
  const selected = useSelection((s) => s.ids.size);
  return (
    <div data-tauri-drag-region="" className="pane-header reader-empty">
      <div className="reader-empty__inner">
        <p className="reader-empty__title">
          {selected > 0
            ? `${selected} ${selected === 1 ? 'conversation' : 'conversations'} selected`
            : 'No conversation selected'}
        </p>
        <dl className="reader-empty__keys">
          {(
            [
              ['j k', 'Move through the list'],
              ['enter', 'Open'],
              ['e', 'Mark done'],
              ['mod+k', 'All commands'],
            ] as const
          ).map(([k, label]) => (
            <div key={k}>
              <dt>
                {k
                  .split(' ')
                  .map((part) => keyLabel(part).map((x) => <Kbd key={`${part}${x}`}>{x}</Kbd>))}
              </dt>
              <dd>{label}</dd>
            </div>
          ))}
        </dl>
      </div>
    </div>
  );
}

function ConversationView({ id, mode }: { id: ConversationId; mode: LayoutMode }) {
  const q = useConversation(id);
  const prefs = usePrefs();
  const { ctx } = useCommands();
  const accounts = useAccountMap();
  const scrollRef = useRef<HTMLDivElement>(null);
  const detail = q.data;
  const conv = detail?.conversation;
  const account = conv ? accounts.get(conv.accountId) : undefined;
  const folders = useFolderMap();
  const folder = conv?.folderId ? folders.get(conv.folderId) : undefined;

  // Mark read after a short dwell, so arrowing through the list doesn't mark
  // everything read. Once per time a conversation is opened, and again only
  // when a new message arrives in it: otherwise "Mark unread" on the open
  // conversation would be undone moments later.
  // (This component is mounted per opened conversation, so the note starts empty.)
  const autoRead = useRef<{ id: ConversationId; messages: number } | null>(null);
  const convId = conv?.id;
  const unread = (conv?.unreadCount ?? 0) > 0;
  const messageCount = conv?.messageCount ?? 0;
  useEffect(() => {
    if (!convId) return;
    const seen = autoRead.current;
    if (seen && seen.id === convId && seen.messages >= messageCount) return;
    const settle = () => {
      autoRead.current = { id: convId, messages: messageCount };
    };
    if (!unread || !prefs.markReadOnOpen) return settle();
    const t = setTimeout(() => {
      settle();
      void triage(ctx, { type: 'mark_read', ids: [convId] });
    }, 600);
    return () => clearTimeout(t);
  }, [convId, unread, messageCount, prefs.markReadOnOpen, ctx]);

  // One pane at a time: the list just disappeared, so focus moves to the conversation.
  const subjectRef = useRef<HTMLHeadingElement>(null);
  const loaded = !!conv;
  useEffect(() => {
    if (mode === 'narrow' && loaded) subjectRef.current?.focus({ preventScroll: true });
    // Once per opened conversation, when it has loaded.
  }, [loaded]);

  const expandedDefault = useMemo(
    () => defaultExpanded(detail),
    [detail?.conversation.id, detail?.messages.length],
  );

  if (q.isPending) {
    return (
      <div className="reader">
        <ReaderToolbar id={id} mode={mode} />
        <div className="reader-loading" aria-busy="true" aria-label="Loading conversation">
          <span />
          <span />
          <span />
        </div>
      </div>
    );
  }
  if (q.isError || !detail || !conv) {
    return (
      <div className="reader">
        <ReaderToolbar id={id} mode={mode} />
        <div className="empty" role="alert">
          <p className="empty__title">Couldn’t open this conversation</p>
          <p className="empty__body">{errorMessage(q.error)}</p>
          <Button size="sm" onClick={() => void q.refetch()}>
            Try again
          </Button>
        </div>
      </div>
    );
  }

  const last = detail.messages.filter((m) => !m.isDraft).at(-1);
  const others = conv.participants.length;

  return (
    <article className="reader" aria-labelledby="reader-subject">
      <ReaderToolbar id={id} mode={mode} detail={detail} />
      <div className="reader-scroll" ref={scrollRef} tabIndex={-1} id="reader-scroll">
        <header className="reader-head">
          <h2
            id="reader-subject"
            className="reader-head__subject"
            dir="auto"
            tabIndex={-1}
            ref={subjectRef}
          >
            {conv.subject || '(no subject)'}
          </h2>
          <div className="reader-head__meta">
            {account ? (
              <span className="meta-chip">
                <AccountDot colorIndex={account.colorIndex} />
                {account.displayName}
              </span>
            ) : null}
            {conv.messageCount > 1 ? (
              <span className="meta-chip">{conv.messageCount} messages</span>
            ) : null}
            {folder ? (
              <button
                type="button"
                className="meta-chip meta-chip--button"
                title="Offtray folder; other mail apps don’t see it. Open the folder"
                onClick={() => navigate({ kind: 'folder', folderId: folder.id })}
              >
                <AccountDot colorIndex={folder.colorIndex} />
                <bdi dir="auto">{folder.name}</bdi>
              </button>
            ) : null}
            {conv.pinned ? (
              <span className="meta-chip" title="Pins are kept by this app only">
                <Pin aria-hidden="true" /> Pinned
              </span>
            ) : null}
            {conv.priority === 'high' ? (
              <span className="meta-chip meta-chip--accent">High priority</span>
            ) : null}
            {conv.snoozedUntil ? (
              <span
                className="meta-chip"
                title="Snoozes are kept by this app only; other mail apps still show it"
              >
                <AlarmClock aria-hidden="true" /> Snoozed until{' '}
                {formatUpcoming(new Date(conv.snoozedUntil), new Date(), prefs.timezone)}
              </span>
            ) : null}
          </div>
        </header>
        <AiPanel detail={detail} />
        <ol className="messages" aria-label="Messages">
          {detail.messages.map((m, i) => (
            <MessageView
              key={m.id}
              message={m}
              account={account}
              defaultExpanded={expandedDefault.has(m.id) || i === detail.messages.length - 1}
              returnFocus={() => scrollRef.current?.focus({ preventScroll: true })}
            />
          ))}
        </ol>
        {last ? (
          <div className="reply-bar">
            <button
              type="button"
              className="reply-bar__main"
              onClick={() =>
                openCompose({
                  kind: 'reply',
                  accountId: last.accountId,
                  inReplyToMessageId: last.id,
                })
              }
            >
              <Reply aria-hidden="true" />
              <span>
                Reply to <bdi>{last.from?.name || last.from?.address || 'sender'}</bdi>
              </span>
              <Kbd>R</Kbd>
            </button>
            {others > 1 || last.cc.length > 0 || last.to.length > 1 ? (
              <Button
                variant="ghost"
                size="sm"
                icon={<ReplyAll />}
                onClick={() =>
                  openCompose({
                    kind: 'reply_all',
                    accountId: last.accountId,
                    inReplyToMessageId: last.id,
                  })
                }
              >
                Reply all
              </Button>
            ) : null}
            <Button
              variant="ghost"
              size="sm"
              icon={<Forward />}
              onClick={() =>
                openCompose({
                  kind: 'forward',
                  accountId: last.accountId,
                  inReplyToMessageId: last.id,
                })
              }
            >
              Forward
            </Button>
          </div>
        ) : null}
      </div>
      {mode === 'narrow' ? <ReaderBottomBar id={id} detail={detail} /> : null}
    </article>
  );
}

/** Expanded by default: the latest message and every unread one; earlier read messages collapse. */
function defaultExpanded(detail: ConversationDetail | undefined): Set<string> {
  if (!detail) return new Set();
  return new Set(detail.messages.filter((m) => m.unread).map((m) => m.id));
}

function ReaderToolbar({
  id,
  mode,
  detail,
}: {
  id: ConversationId;
  mode: LayoutMode;
  detail?: ConversationDetail;
}) {
  const { ctx } = useCommands();
  const prefs = usePrefs();
  const conv = detail?.conversation;
  const ids = [id];
  const canDone = canAll(ctx, ids, 'archive');
  const more = (
    <DropdownMenu.Root>
      <DropdownMenu.Trigger asChild>
        <IconButton label="More actions">
          <Ellipsis />
        </IconButton>
      </DropdownMenu.Trigger>
      <DropdownMenu.Portal>
        <DropdownMenu.Content
          className="menu"
          align={mode === 'narrow' ? 'end' : 'start'}
          sideOffset={6}
          collisionPadding={8}
        >
          <DropdownMenuItems entries={conversationMenu(ctx, ids, prefs)} />
        </DropdownMenu.Content>
      </DropdownMenu.Portal>
    </DropdownMenu.Root>
  );
  if (mode === 'narrow') {
    // Phones: back and the menu on top; the actions sit in reach at the bottom.
    return (
      <div
        data-tauri-drag-region=""
        className="pane-header reader-toolbar"
        role="toolbar"
        aria-label="Conversation"
      >
        <IconButton label="Back to list" shortcut="Esc" onClick={() => openConversation(null)}>
          <ArrowLeft />
        </IconButton>
        <span className="toolbar-spacer" />
        {more}
      </div>
    );
  }
  return (
    <div
      data-tauri-drag-region=""
      className="pane-header reader-toolbar"
      role="toolbar"
      aria-label="Conversation actions"
    >
      <Button
        size="sm"
        variant="secondary"
        className="reader-toolbar__done"
        icon={<CircleCheck />}
        disabled={!canDone}
        title={canDone ? 'Mark done (E)' : 'This account has no archive'}
        onClick={() => void triage(ctx, { type: 'done', ids })}
      >
        Done
      </Button>
      <IconButton
        label="Snooze"
        shortcut="H"
        onClick={() => setUi({ picker: { type: 'snooze', ids } })}
      >
        <AlarmClock />
      </IconButton>
      <IconButton
        label="Move to folder…"
        shortcut={keyLabel('shift+v').join(' ')}
        onClick={() => setUi({ picker: { type: 'folder', ids } })}
      >
        <FolderInput />
      </IconButton>
      <IconButton
        label="Move to Trash"
        shortcut="#"
        disabled={!canAll(ctx, ids, 'trash')}
        onClick={() => void triage(ctx, { type: 'trash', ids })}
      >
        <Trash />
      </IconButton>
      <span className="toolbar-sep" aria-hidden="true" />
      <IconButton
        label={conv && conv.unreadCount > 0 ? 'Mark read' : 'Mark unread'}
        shortcut="U"
        onClick={() =>
          void triage(ctx, {
            type: conv && conv.unreadCount > 0 ? 'mark_read' : 'mark_unread',
            ids,
          })
        }
      >
        {conv && conv.unreadCount > 0 ? <MailOpen /> : <Mail />}
      </IconButton>
      <IconButton
        label={conv?.starred ? 'Unstar' : 'Star'}
        shortcut="S"
        className={cx(conv?.starred && 'is-starred')}
        disabled={!canAll(ctx, ids, 'star')}
        onClick={() => void triage(ctx, { type: conv?.starred ? 'unstar' : 'star', ids })}
      >
        <Star />
      </IconButton>
      {more}
      <span className="toolbar-spacer" />
      <IconButton
        label="Previous conversation"
        shortcut="K"
        className="reader-toolbar__nav"
        onClick={() => step(-1)}
      >
        <ChevronUp />
      </IconButton>
      <IconButton
        label="Next conversation"
        shortcut="J"
        className="reader-toolbar__nav"
        onClick={() => step(1)}
      >
        <ChevronDown />
      </IconButton>
    </div>
  );
}

/** Phones: the conversation's actions within thumb reach, above the home indicator. */
function ReaderBottomBar({ id, detail }: { id: ConversationId; detail: ConversationDetail }) {
  const { ctx } = useCommands();
  const conv = detail.conversation;
  const ids = [id];
  const canDone = canAll(ctx, ids, 'archive');
  const unread = conv.unreadCount > 0;
  const last = detail.messages.filter((m) => !m.isDraft).at(-1);
  return (
    <div className="reader-bottombar" role="toolbar" aria-label="Conversation actions">
      <IconButton
        label={canDone ? 'Done' : 'Done (this account has no archive)'}
        shortcut="E"
        disabled={!canDone}
        onClick={() => void triage(ctx, { type: 'done', ids })}
      >
        <CircleCheck />
      </IconButton>
      <IconButton
        label="Snooze"
        shortcut="H"
        onClick={() => setUi({ picker: { type: 'snooze', ids } })}
      >
        <AlarmClock />
      </IconButton>
      <IconButton
        label={unread ? 'Mark read' : 'Mark unread'}
        shortcut="U"
        onClick={() => void triage(ctx, { type: unread ? 'mark_read' : 'mark_unread', ids })}
      >
        {unread ? <MailOpen /> : <Mail />}
      </IconButton>
      <IconButton
        label={conv.starred ? 'Unstar' : 'Star'}
        shortcut="S"
        className={cx(conv.starred && 'is-starred')}
        disabled={!canAll(ctx, ids, 'star')}
        onClick={() => void triage(ctx, { type: conv.starred ? 'unstar' : 'star', ids })}
      >
        <Star />
      </IconButton>
      <IconButton
        label="Move to Trash"
        shortcut="#"
        disabled={!canAll(ctx, ids, 'trash')}
        onClick={() => void triage(ctx, { type: 'trash', ids })}
      >
        <Trash />
      </IconButton>
      {last ? (
        <IconButton
          label="Reply"
          shortcut="R"
          onClick={() =>
            openCompose({ kind: 'reply', accountId: last.accountId, inReplyToMessageId: last.id })
          }
        >
          <Reply />
        </IconButton>
      ) : null}
    </div>
  );
}
