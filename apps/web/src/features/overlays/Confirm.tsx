import * as Dialog from '@radix-ui/react-dialog';
import { Button } from '@offtray/ui';
import { createStore, useStore } from '../../lib/store';

interface ConfirmRequest {
  title: string;
  body: string;
  confirmLabel: string;
  cancelLabel?: string;
  tone?: 'danger' | 'primary';
  resolve: (ok: boolean) => void;
}

const confirmStore = createStore<ConfirmRequest | null>(null);

/** Asks for explicit confirmation; resolves false on cancel or Escape. */
export function confirmAction(req: Omit<ConfirmRequest, 'resolve'>): Promise<boolean> {
  return new Promise((resolve) => {
    confirmStore.get()?.resolve(false);
    confirmStore.set({ ...req, resolve });
  });
}

export function ConfirmHost() {
  const req = useStore(confirmStore, (s) => s);
  const close = (ok: boolean) => {
    req?.resolve(ok);
    confirmStore.set(null);
  };
  return (
    <Dialog.Root open={req !== null} onOpenChange={(o) => (o ? undefined : close(false))}>
      <Dialog.Portal>
        <Dialog.Overlay className="dialog-scrim" />
        <Dialog.Content className="dialog dialog--confirm" aria-describedby="confirm-body">
          <Dialog.Title className="dialog__title">{req?.title}</Dialog.Title>
          <p id="confirm-body" className="dialog__body">
            {req?.body}
          </p>
          <div className="dialog__actions">
            <Button variant="ghost" onClick={() => close(false)}>
              {req?.cancelLabel ?? 'Cancel'}
            </Button>
            <Button
              variant={req?.tone === 'danger' ? 'danger' : 'primary'}
              onClick={() => close(true)}
              autoFocus
            >
              {req?.confirmLabel}
            </Button>
          </div>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
