import * as Dialog from '@radix-ui/react-dialog';
import { Button } from '@offtray/ui';
import { Copy, ExternalLink, TriangleExclamationPoint } from 'lucide-react';
import { parseRecipients } from '../../lib/address';
import { safeExternalUrl, openExternal } from '../../lib/shell';
import { createStore, useStore } from '../../lib/store';
import { openCompose } from '../../state/app';
import { showToast } from '../../state/toasts';

interface Pending {
  url: URL;
  text: string;
}

const store = createStore<Pending | null>(null);

/** A domain-like string shown as the link text, e.g. "www.bank.example" or "https://x.example/...". */
function displayedHost(text: string): string | null {
  const m = /^(?:https?:\/\/)?((?:[\p{L}\p{N}-]+\.)+[\p{L}]{2,})(?:[/:?#]|$)/iu.exec(text.trim());
  return m?.[1]?.toLowerCase() ?? null;
}

/** Entry point for every link activated in mail content. Only http(s) and mailto are ever opened. */
export function openLink(href: string, text: string): void {
  const url = safeExternalUrl(href);
  if (!url) {
    showToast({
      tone: 'danger',
      message: 'This link was blocked: it isn’t a web or email address.',
    });
    return;
  }
  if (url.protocol === 'mailto:') {
    let recipients: string;
    try {
      recipients = decodeURIComponent(url.pathname);
    } catch {
      // A malformed percent escape (e.g. "mailto:a%ZZ@example.com"): open nothing.
      showToast({ tone: 'danger', message: 'This email link is malformed.' });
      return;
    }
    const to = parseRecipients(recipients);
    const subject = url.searchParams.get('subject') ?? undefined;
    openCompose({ kind: 'new', to, subject: subject?.slice(0, 998), fromMailto: true });
    return;
  }
  store.set({ url, text });
}

export function LinkDialogHost() {
  const pending = useStore(store, (s) => s);
  const close = () => store.set(null);
  if (!pending) return null;
  const { url, text } = pending;
  const shown = displayedHost(text);
  const actual = url.hostname.toLowerCase();
  const mismatch = shown !== null && shown !== actual && !actual.endsWith(`.${shown}`);
  const insecure = url.protocol === 'http:';
  const rest = url.href.slice(url.origin.length);

  return (
    <Dialog.Root open onOpenChange={(o) => (o ? undefined : close())}>
      <Dialog.Portal>
        <Dialog.Overlay className="dialog-scrim" />
        <Dialog.Content className="dialog dialog--link" aria-describedby="link-dest">
          <Dialog.Title className="dialog__title">Open link in your browser?</Dialog.Title>
          <div id="link-dest" className="link-dest">
            <p className="link-dest__label">This link goes to</p>
            <p className="link-dest__url" data-testid="link-destination">
              <span className="link-dest__scheme">{url.protocol}//</span>
              <strong className="link-dest__host">{url.host}</strong>
              <span className="link-dest__rest">{rest}</span>
            </p>
          </div>
          {mismatch ? (
            <p className="link-warning" role="alert">
              <TriangleExclamationPoint aria-hidden="true" />
              <span>
                The link text shows <strong>{shown}</strong>, but it actually goes to{' '}
                <strong>{url.hostname}</strong>.
              </span>
            </p>
          ) : null}
          {insecure ? (
            <p className="link-warning">
              <TriangleExclamationPoint aria-hidden="true" />
              <span>This address is not encrypted (http).</span>
            </p>
          ) : null}
          <div className="dialog__actions">
            <Button
              variant="ghost"
              icon={<Copy />}
              onClick={() => {
                void navigator.clipboard?.writeText(url.href).then(
                  () => showToast({ message: 'Link copied' }),
                  () => showToast({ tone: 'danger', message: 'Couldn’t copy the link' }),
                );
                close();
              }}
            >
              Copy link
            </Button>
            <Button variant="ghost" onClick={close}>
              Cancel
            </Button>
            <Button
              variant="primary"
              icon={<ExternalLink />}
              autoFocus
              onClick={() => {
                openExternal(url);
                close();
              }}
            >
              Open
            </Button>
          </div>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
