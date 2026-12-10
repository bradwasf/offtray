import * as Dialog from '@radix-ui/react-dialog';
import * as DropdownMenu from '@radix-ui/react-dropdown-menu';
import type { Account, AttachmentMeta, EmailAddress, MessageSummary } from '@offtray/contracts';
import { Avatar, Banner, Button, IconButton } from '@offtray/ui';
import {
  Download,
  Ellipsis,
  Eye,
  File,
  FileImage,
  FileText,
  ImageOff,
  Paperclip,
  Reply,
  X,
} from 'lucide-react';
import { Fragment, type ReactNode, useEffect, useMemo, useState } from 'react';
import { attachmentUrl, errorMessage, fetchAttachment, routeUrl } from '../../api/client';
import { useMessageBody, usePrefs, useRawHeaders } from '../../api/queries';
import { readToken } from '../../app/appearance';
import { displayName } from '../../lib/address';
import { cx } from '../../lib/cx';
import { claimRemoteImages } from '../../lib/shell';
import { formatBytes, formatFull, formatListTime } from '../../lib/time';
import { openCompose, type RouteRuleIntent, setUi } from '../../state/app';
import { domainOf, TOPIC_LABEL, TOPIC_PLURAL } from '../folders/api';
import { showToast } from '../../state/toasts';
import { useCommands } from '../commands/CommandsProvider';
import { containsQuotes, type FrameTheme, hasExplicitColors, paperTheme } from './frameDocument';
import { openLink } from './LinkDialog';
import { MailFrame } from './MailFrame';

interface Props {
  message: MessageSummary;
  account: Account | undefined;
  defaultExpanded: boolean;
  returnFocus: () => void;
}

export function MessageView({ message: m, account, defaultExpanded, returnFocus }: Props) {
  const [expanded, setExpanded] = useState(defaultExpanded);
  const prefs = usePrefs();
  const fromLabel = m.from ? displayName(m.from) : '(no sender)';

  if (!expanded) {
    return (
      <li className="message message--collapsed">
        <button
          type="button"
          className="message__collapsed"
          onClick={() => setExpanded(true)}
          aria-expanded={false}
        >
          <Avatar name={m.from?.name || m.from?.address || '?'} size={24} />
          <span className="message__collapsed-name" dir="auto">
            {fromLabel}
          </span>
          <span className="message__collapsed-snippet" dir="auto">
            {m.snippet}
          </span>
          {m.hasAttachments ? (
            <Paperclip className="message__clip" aria-label="Has attachments" />
          ) : null}
          <time dateTime={m.receivedAt} title={formatFull(m.receivedAt, prefs.timezone)}>
            {formatListTime(m.receivedAt, new Date(), prefs.timezone)}
          </time>
        </button>
      </li>
    );
  }

  return (
    <li className={cx('message', m.unread && 'is-unread')}>
      <MessageHeader m={m} account={account} onCollapse={() => setExpanded(false)} />
      <MessageBodyView m={m} returnFocus={returnFocus} />
      {m.attachments.length > 0 ? (
        <Attachments items={m.attachments.filter((a) => !a.inline || a.preview === 'none')} />
      ) : null}
    </li>
  );
}

function Address({ a }: { a: EmailAddress }) {
  return (
    <span className="addr">
      {a.name ? (
        <bdi className="addr__name" dir="auto">
          {a.name}
        </bdi>
      ) : null}
      <span className={a.name ? 'addr__email' : 'addr__email addr__email--only'}>
        {a.name ? `<${a.address}>` : a.address}
      </span>
    </span>
  );
}

function recipientsSummary(m: MessageSummary, account: Account | undefined): string {
  const mine = new Set(
    [account?.emailAddress, ...(account?.identities.map((i) => i.address) ?? [])]
      .filter(Boolean)
      .map((s) => s?.toLowerCase()),
  );
  const all = [...m.to, ...m.cc];
  const names = all
    .slice(0, 3)
    .map((a) => (mine.has(a.address.toLowerCase()) ? 'me' : a.name?.split(' ')[0] || a.address));
  const extra = all.length - names.length + (m.bcc.length > 0 ? m.bcc.length : 0);
  return `to ${names.join(', ')}${extra > 0 ? ` +${extra}` : ''}`;
}

function MessageHeader({
  m,
  account,
  onCollapse,
}: {
  m: MessageSummary;
  account: Account | undefined;
  onCollapse: () => void;
}) {
  const prefs = usePrefs();
  const [details, setDetails] = useState(false);
  const [raw, setRaw] = useState(false);
  const route = routeTargets(m, account);
  const openRoute = (intent: RouteRuleIntent) => setUi({ routeRule: intent });
  return (
    <header className="message__head">
      <span className="message__avatar-btn" onClick={onCollapse} aria-hidden="true">
        <Avatar name={m.from?.name || m.from?.address || '?'} size={32} />
      </span>
      <div className="message__who">
        <div className="message__from">
          {m.from ? <Address a={m.from} /> : <span className="addr__email">(no sender)</span>}
          {m.topic && route.topic ? (
            <DropdownMenu.Root>
              <DropdownMenu.Trigger asChild>
                <button
                  type="button"
                  className="topic-chip"
                  aria-label={`${TOPIC_LABEL[m.topic]}: detected from the headers. Options`}
                  title="Detected on this server from the message’s headers"
                >
                  {TOPIC_LABEL[m.topic]}
                </button>
              </DropdownMenu.Trigger>
              <DropdownMenu.Portal>
                <DropdownMenu.Content
                  className="menu"
                  align="start"
                  sideOffset={6}
                  collisionPadding={8}
                >
                  <DropdownMenu.Item
                    className="menu__item"
                    onSelect={() => route.topic && openRoute(route.topic)}
                  >
                    <span className="menu__label">Move all {TOPIC_PLURAL[m.topic]} to…</span>
                    <span className="menu__note">App-only</span>
                  </DropdownMenu.Item>
                </DropdownMenu.Content>
              </DropdownMenu.Portal>
            </DropdownMenu.Root>
          ) : null}
        </div>
        <button
          type="button"
          className="message__to"
          aria-expanded={details}
          onClick={() => setDetails((d) => !d)}
        >
          {recipientsSummary(m, account)}
          <span className="message__to-toggle">{details ? 'Hide details' : 'Details'}</span>
        </button>
      </div>
      <div className="message__aside">
        <time dateTime={m.receivedAt} title={formatFull(m.receivedAt, prefs.timezone)}>
          {formatListTime(m.receivedAt, new Date(), prefs.timezone)}
        </time>
        <IconButton
          size="sm"
          label="Reply"
          onClick={() =>
            openCompose({ kind: 'reply', accountId: m.accountId, inReplyToMessageId: m.id })
          }
        >
          <Reply />
        </IconButton>
        <DropdownMenu.Root>
          <DropdownMenu.Trigger asChild>
            <IconButton size="sm" label="Message actions">
              <Ellipsis />
            </IconButton>
          </DropdownMenu.Trigger>
          <DropdownMenu.Portal>
            <DropdownMenu.Content className="menu" align="end" sideOffset={6} collisionPadding={8}>
              <DropdownMenu.Item
                className="menu__item"
                onSelect={() =>
                  openCompose({ kind: 'reply', accountId: m.accountId, inReplyToMessageId: m.id })
                }
              >
                <span className="menu__label">Reply</span>
              </DropdownMenu.Item>
              <DropdownMenu.Item
                className="menu__item"
                onSelect={() =>
                  openCompose({
                    kind: 'reply_all',
                    accountId: m.accountId,
                    inReplyToMessageId: m.id,
                  })
                }
              >
                <span className="menu__label">Reply all</span>
              </DropdownMenu.Item>
              <DropdownMenu.Item
                className="menu__item"
                onSelect={() =>
                  openCompose({ kind: 'forward', accountId: m.accountId, inReplyToMessageId: m.id })
                }
              >
                <span className="menu__label">Forward</span>
              </DropdownMenu.Item>
              <DropdownMenu.Separator className="menu__sep" />
              <DropdownMenu.Item className="menu__item" onSelect={onCollapse}>
                <span className="menu__label">Collapse message</span>
              </DropdownMenu.Item>
              <DropdownMenu.Item className="menu__item" onSelect={() => setRaw(true)}>
                <span className="menu__label">View raw headers</span>
              </DropdownMenu.Item>
              {route.sender || route.domain || route.topic ? (
                <DropdownMenu.Separator className="menu__sep" />
              ) : null}
              {route.sender ? (
                <DropdownMenu.Item
                  className="menu__item"
                  onSelect={() => route.sender && openRoute(route.sender)}
                >
                  <span className="menu__label">
                    Always move mail from {route.sender.value} to…
                  </span>
                </DropdownMenu.Item>
              ) : null}
              {route.domain ? (
                <DropdownMenu.Item
                  className="menu__item"
                  onSelect={() => route.domain && openRoute(route.domain)}
                >
                  <span className="menu__label">
                    Always move mail from {route.domain.value} to…
                  </span>
                </DropdownMenu.Item>
              ) : null}
              {route.topic && m.topic ? (
                <DropdownMenu.Item
                  className="menu__item"
                  onSelect={() => route.topic && openRoute(route.topic)}
                >
                  <span className="menu__label">Move all {TOPIC_PLURAL[m.topic]} to…</span>
                </DropdownMenu.Item>
              ) : null}
            </DropdownMenu.Content>
          </DropdownMenu.Portal>
        </DropdownMenu.Root>
      </div>
      {details ? (
        <dl className="message__details">
          <Row label="From">{m.from ? <Address a={m.from} /> : '—'}</Row>
          {m.replyTo.length ? <Row label="Reply to">{list(m.replyTo)}</Row> : null}
          <Row label="To">{m.to.length ? list(m.to) : '—'}</Row>
          {m.cc.length ? <Row label="Cc">{list(m.cc)}</Row> : null}
          {m.bcc.length ? <Row label="Bcc">{list(m.bcc)}</Row> : null}
          <Row label="Date">{formatFull(m.receivedAt, prefs.timezone)}</Row>
          {m.deliveredTo ? <Row label="Delivered to">{m.deliveredTo}</Row> : null}
          {account ? (
            <Row label="Account">{`${account.displayName} (${account.emailAddress})`}</Row>
          ) : null}
          <div className="message__details-actions">
            <Button size="sm" variant="ghost" onClick={() => setRaw(true)}>
              View raw headers
            </Button>
          </div>
        </dl>
      ) : null}
      <RawHeadersDialog messageId={m.id} open={raw} onOpenChange={setRaw} />
    </header>
  );
}

/**
 * The routing rules a message can seed: its sender, the sender's domain and
 * its detected topic. None for drafts or the owner's own mail.
 */
export function routeTargets(
  m: MessageSummary,
  account: Account | undefined,
): { sender?: RouteRuleIntent; domain?: RouteRuleIntent; topic?: RouteRuleIntent } {
  if (m.isDraft) return {};
  const own = new Set(
    [account?.emailAddress, ...(account?.identities.map((i) => i.address) ?? [])]
      .filter((a): a is string => !!a)
      .map((a) => a.toLowerCase()),
  );
  const address = m.from?.address.trim().toLowerCase() ?? '';
  if (address && own.has(address)) return {};
  const domain = domainOf(address);
  const base = { accountId: m.accountId };
  return {
    sender: address
      ? { ...base, kind: 'sender', value: address, sender: m.from ?? undefined }
      : undefined,
    domain: domain ? { ...base, kind: 'domain', value: domain } : undefined,
    topic: m.topic ? { ...base, kind: 'topic', value: m.topic } : undefined,
  };
}

function list(items: EmailAddress[]): ReactNode {
  return items.map((a, i) => (
    <Fragment key={`${a.address}-${i}`}>
      {i > 0 ? ', ' : null}
      <Address a={a} />
    </Fragment>
  ));
}

function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="message__detail-row">
      <dt>{label}</dt>
      <dd>{children}</dd>
    </div>
  );
}

function RawHeadersDialog({
  messageId,
  open,
  onOpenChange,
}: {
  messageId: MessageSummary['id'];
  open: boolean;
  onOpenChange: (o: boolean) => void;
}) {
  const q = useRawHeaders(messageId, open);
  return (
    <Dialog.Root open={open} onOpenChange={onOpenChange}>
      <Dialog.Portal>
        <Dialog.Overlay className="dialog-scrim" />
        <Dialog.Content className="dialog dialog--wide" aria-describedby={undefined}>
          <div className="dialog__header">
            <Dialog.Title className="dialog__title">Raw headers</Dialog.Title>
            <Dialog.Close asChild>
              <IconButton label="Close">
                <X />
              </IconButton>
            </Dialog.Close>
          </div>
          {/* Rendered strictly as text: never parsed as markup. */}
          <pre className="raw-headers" tabIndex={0}>
            {q.isPending ? 'Loading…' : q.isError ? errorMessage(q.error) : q.data.headers}
          </pre>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

/* ------------------------------------------------------------------- body */

function useFrameTheme(surface: 'paper' | 'theme'): FrameTheme {
  const prefs = usePrefs();
  return useMemo(() => {
    const font = readToken('--font-sans') || 'system-ui, sans-serif';
    if (surface === 'paper') return paperTheme(font);
    const theme = document.documentElement.dataset.theme;
    return {
      surface: 'theme',
      text: readToken('--text') || '#f2f3f5',
      muted: readToken('--text-secondary') || '#a4a9b2',
      link: readToken('--accent') || '#8a9eff',
      border: readToken('--border') || '#24272d',
      quoteBar: readToken('--border-strong') || '#343842',
      fontFamily: font,
      colorScheme: theme === 'light' ? 'light' : 'dark',
    };
    // Re-read tokens whenever appearance changes.
  }, [surface, prefs.theme, prefs.accent]);
}

function MessageBodyView({ m, returnFocus }: { m: MessageSummary; returnFocus: () => void }) {
  const prefs = usePrefs();
  const [remote, setRemote] = useState(false);
  const [showQuotes, setShowQuotes] = useState(false);
  const q = useMessageBody(m.id, remote, m.bodyState === 'ready');
  // The desktop app allows https images only from the owner's "Load images" until this message is left.
  useEffect(() => (remote ? claimRemoteImages() : undefined), [remote]);
  const html = q.data?.html ?? null;
  const surface = html && hasExplicitColors(html) ? 'paper' : 'theme';
  const theme = useFrameTheme(surface);
  const { handleKey } = useCommands();

  if (m.bodyState === 'pending')
    return <p className="message__note">This message is still downloading.</p>;
  if (m.bodyState === 'too_large')
    return (
      <p className="message__note">
        This message is too large to display here. Its attachments are listed below.
      </p>
    );
  if (m.bodyState === 'error')
    return (
      <p className="message__note">
        This message couldn’t be read. <DownloadSource messageId={m.id} />
      </p>
    );
  if (q.isPending) return <div className="message__body-loading" aria-busy="true" />;
  if (q.isError) {
    return (
      <div className="message__note" role="alert">
        Couldn’t load this message. {errorMessage(q.error)}{' '}
        <Button size="sm" variant="ghost" onClick={() => void q.refetch()}>
          Try again
        </Button>
      </div>
    );
  }
  const body = q.data;
  if (body.notice === 'too_expensive') {
    return (
      <div className="message__body">
        <Banner tone="warning" role="note" actions={<DownloadSource messageId={m.id} />}>
          This message can’t be displayed safely: it is too expensive to process. Its text is shown
          below when there is one; the original can be downloaded and opened elsewhere.
        </Banner>
        {body.text ? <PlainText text={body.text} showQuotes /> : null}
      </div>
    );
  }
  const hasQuotes = html
    ? containsQuotes(html)
    : (body.text ?? '').split('\n').some((l) => l.startsWith('>'));

  return (
    <div className="message__body">
      {body.blockedRemoteImages > 0 && !body.remoteImagesLoaded ? (
        <Banner
          tone="info"
          className="remote-banner"
          icon={<ImageOff />}
          actions={
            prefs.remoteImages === 'ask' ? (
              <Button size="sm" variant="secondary" onClick={() => setRemote(true)}>
                Load images
              </Button>
            ) : undefined
          }
        >
          <strong>
            {body.blockedRemoteImages} remote {body.blockedRemoteImages === 1 ? 'image' : 'images'}{' '}
            blocked.
          </strong>{' '}
          Loading them tells the sender when you opened this message and reveals your IP address.
        </Banner>
      ) : null}
      {html ? (
        <div className={cx('message__frame-wrap', surface === 'paper' && 'is-paper')}>
          <MailFrame
            html={html}
            remoteImages={body.remoteImagesLoaded}
            theme={theme}
            showQuotes={showQuotes}
            title={`Message from ${m.from ? displayName(m.from) : 'unknown sender'}`}
            onLink={(l) => openLink(l.href, l.text)}
            onFrameKey={handleKey}
            returnFocus={returnFocus}
          />
        </div>
      ) : (
        <PlainText text={body.text ?? ''} showQuotes={showQuotes} />
      )}
      {body.truncated ? (
        <p className="message__note">This message was shortened because it is very large.</p>
      ) : null}
      {hasQuotes ? (
        <button
          type="button"
          className="quote-toggle"
          aria-expanded={showQuotes}
          onClick={() => setShowQuotes((s) => !s)}
        >
          <Ellipsis aria-hidden="true" />
          <span>{showQuotes ? 'Hide quoted text' : 'Show quoted text'}</span>
        </button>
      ) : null}
    </div>
  );
}

const URL_RE = /\bhttps?:\/\/[^\s<>"'()]+[^\s<>"'().,;:!?]/g;

/** Plain-text bodies are text: rendered by React (escaped), with URLs offered through the link dialog. */
function PlainText({ text, showQuotes }: { text: string; showQuotes: boolean }) {
  const lines = text.split('\n');
  const visible = showQuotes ? lines : lines.filter((l) => !l.startsWith('>'));
  const content = visible.join('\n').replace(/\n{3,}$/g, '\n');
  const parts: ReactNode[] = [];
  let last = 0;
  for (const match of content.matchAll(URL_RE)) {
    const i = match.index;
    if (i > last) parts.push(content.slice(last, i));
    const url = match[0];
    parts.push(
      <button
        key={i}
        type="button"
        className="text-link"
        title={url}
        onClick={() => openLink(url, url)}
      >
        {url}
      </button>,
    );
    last = i + url.length;
  }
  parts.push(content.slice(last));
  return (
    <div className="plain-text" dir="auto">
      {parts}
    </div>
  );
}

/* ------------------------------------------------------------ attachments */

/** Downloads the original source of a message (fetched with the session token). */
function DownloadSource({ messageId }: { messageId: string }) {
  return (
    <Button
      size="sm"
      variant="secondary"
      icon={<Download />}
      onClick={() =>
        void fetchAttachment(routeUrl('getMessageSource', { messageId }))
          .then((blob) => {
            const url = URL.createObjectURL(blob);
            const link = document.createElement('a');
            link.href = url;
            link.download = 'message.eml';
            link.rel = 'noopener';
            document.body.appendChild(link);
            link.click();
            link.remove();
            setTimeout(() => URL.revokeObjectURL(url), 1000);
          })
          .catch((e: unknown) => showToast({ tone: 'danger', message: errorMessage(e) }))
      }
    >
      Download the original message
    </Button>
  );
}

/** With the session token header (never a bare URL: the cookie alone is not enough). */
const fetchBlob = (url: string): Promise<Blob> => fetchAttachment(url);

async function download(a: AttachmentMeta) {
  try {
    const blob = await fetchBlob(attachmentUrl(a.messageId, a.id));
    const url = URL.createObjectURL(blob);
    const link = document.createElement('a');
    link.href = url;
    link.download = a.filename || 'attachment';
    link.rel = 'noopener';
    document.body.appendChild(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 30_000);
  } catch {
    showToast({ tone: 'danger', message: 'The attachment couldn’t be downloaded. Try again.' });
  }
}

function iconFor(a: AttachmentMeta) {
  if (a.mimeType.startsWith('image/')) return <FileImage />;
  if (a.mimeType === 'application/pdf' || a.mimeType.startsWith('text/')) return <FileText />;
  return <File />;
}

function Attachments({ items }: { items: AttachmentMeta[] }) {
  const [preview, setPreview] = useState<AttachmentMeta | null>(null);
  return (
    <div className="attachments">
      <p className="attachments__title">
        <Paperclip aria-hidden="true" /> {items.length}{' '}
        {items.length === 1 ? 'attachment' : 'attachments'}
      </p>
      <ul className="attachments__list">
        {items.map((a) => (
          <li key={a.id} className="attachment">
            <span className="attachment__icon" aria-hidden="true">
              {iconFor(a)}
            </span>
            <span className="attachment__text">
              <span className="attachment__name" dir="auto" title={a.filename}>
                {a.filename || 'Untitled'}
              </span>
              <span className="attachment__meta">{formatBytes(a.sizeBytes)}</span>
            </span>
            {a.preview === 'image' || a.preview === 'text' ? (
              <IconButton
                size="sm"
                label={`Preview ${a.filename}`}
                tooltip="top"
                onClick={() => setPreview(a)}
              >
                <Eye />
              </IconButton>
            ) : null}
            <IconButton
              size="sm"
              label={`Download ${a.filename}`}
              tooltip="top"
              onClick={() => void download(a)}
            >
              <Download />
            </IconButton>
          </li>
        ))}
      </ul>
      {preview ? <PreviewDialog a={preview} onClose={() => setPreview(null)} /> : null}
    </div>
  );
}

/** Previews only inert types (images, plain text), fetched as blobs; never navigates to the attachment. */
function PreviewDialog({ a, onClose }: { a: AttachmentMeta; onClose: () => void }) {
  const [state, setState] = useState<{ url?: string; text?: string; error?: boolean }>({});
  useEffect(() => {
    let revoked = false;
    void fetchBlob(attachmentUrl(a.messageId, a.id, true))
      .then(async (blob) => {
        if (revoked) return;
        if (a.preview === 'text') setState({ text: (await blob.text()).slice(0, 200_000) });
        else setState({ url: URL.createObjectURL(blob) });
      })
      .catch(() => setState({ error: true }));
    return () => {
      revoked = true;
    };
  }, [a]);
  useEffect(() => () => (state.url ? URL.revokeObjectURL(state.url) : undefined), [state.url]);
  return (
    <Dialog.Root open onOpenChange={(o) => (o ? undefined : onClose())}>
      <Dialog.Portal>
        <Dialog.Overlay className="dialog-scrim" />
        <Dialog.Content className="dialog dialog--wide" aria-describedby={undefined}>
          <div className="dialog__header">
            <Dialog.Title className="dialog__title" dir="auto">
              {a.filename}
            </Dialog.Title>
            <Button size="sm" variant="ghost" icon={<Download />} onClick={() => void download(a)}>
              Download
            </Button>
            <Dialog.Close asChild>
              <IconButton label="Close">
                <X />
              </IconButton>
            </Dialog.Close>
          </div>
          <div className="preview">
            {state.error ? <p className="message__note">The preview couldn’t be loaded.</p> : null}
            {state.text !== undefined ? <pre className="raw-headers">{state.text}</pre> : null}
            {state.url ? <img src={state.url} alt={`Preview of ${a.filename}`} /> : null}
          </div>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
