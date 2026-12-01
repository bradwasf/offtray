import type { RecoveryCodes } from '@offtray/contracts';
import { Banner, Button, Spinner } from '@offtray/ui';
import { useQueryClient } from '@tanstack/react-query';
import { Download, LifeBuoy } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { offerReauth } from '../overlays/reauth';
import { call, errorMessage } from '../../api/client';
import { qk } from '../../api/queries';
import { PRODUCT_NAME } from '../../app/identity';
import { CopyButton } from './shared';

export function recoveryFileText(codes: RecoveryCodes, origin: string): string {
  const created = new Date(codes.generatedAt).toLocaleString(undefined, {
    dateStyle: 'long',
    timeStyle: 'short',
  });
  return [
    `${PRODUCT_NAME} recovery codes`,
    `Server: ${origin}`,
    `Created: ${created}`,
    '',
    'Each code signs you in once, when you have no passkey and no signed-in device.',
    'Creating new codes replaces this set. Keep this file private.',
    '',
    ...codes.codes.map((c, i) => `${String(i + 1).padStart(2, ' ')}. ${c}`),
    '',
  ].join('\n');
}

function download(text: string): void {
  const url = URL.createObjectURL(new Blob([text], { type: 'text/plain;charset=utf-8' }));
  const a = document.createElement('a');
  a.href = url;
  a.download = `${PRODUCT_NAME.toLowerCase()}-recovery-codes.txt`;
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/**
 * Creates a fresh set of recovery codes and shows them exactly once. The codes
 * live only in this component's state and are dropped as soon as the owner
 * confirms they saved them.
 */
export function RecoveryCodesReveal({
  autoStart = false,
  startLabel = 'Create recovery codes',
  doneLabel = 'Continue',
  onDone,
  onCancel,
}: {
  autoStart?: boolean;
  startLabel?: string;
  doneLabel?: string;
  onDone: () => void;
  onCancel?: () => void;
}) {
  const qc = useQueryClient();
  const [codes, setCodes] = useState<RecoveryCodes | null>(null);
  const [saved, setSaved] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const listRef = useRef<HTMLOListElement>(null);
  const started = useRef(false);

  const generate = async () => {
    setBusy(true);
    setError(null);
    try {
      const result = await call('regenerateRecoveryCodes');
      setCodes(result);
      setSaved(false);
      requestAnimationFrame(() => listRef.current?.focus());
    } catch (e) {
      setError(`Recovery codes weren’t created. ${errorMessage(e)}`);
      offerReauth(e);
    } finally {
      setBusy(false);
    }
  };

  useEffect(() => {
    if (autoStart && !started.current) {
      started.current = true;
      void generate();
    }
    // Run once on mount when asked to.
  }, [autoStart]);

  // Never keep codes around after this view is gone.
  useEffect(() => () => setCodes(null), []);

  if (!codes) {
    return (
      <div className="recovery-start">
        {busy ? <Spinner label="Creating recovery codes" /> : null}
        {!autoStart || error ? (
          <div className="row-actions">
            <Button
              variant="primary"
              icon={<LifeBuoy />}
              onClick={() => void generate()}
              disabled={busy}
            >
              {startLabel}
            </Button>
            {onCancel ? (
              <Button variant="ghost" onClick={onCancel}>
                Cancel
              </Button>
            ) : null}
          </div>
        ) : null}
        {error ? (
          <Banner tone="danger" role="alert">
            {error}
          </Banner>
        ) : null}
      </div>
    );
  }

  const text = recoveryFileText(codes, location.origin);
  return (
    <div className="recovery" data-testid="recovery-codes">
      <Banner tone="warning">
        <strong>Shown only this once.</strong> Save them in a password manager or print them. Each
        code signs you in one time.
      </Banner>
      <ol
        className="recovery__codes"
        aria-label={`${codes.codes.length} recovery codes`}
        tabIndex={-1}
        ref={listRef}
      >
        {codes.codes.map((c) => (
          <li key={c}>
            <code>{c}</code>
          </li>
        ))}
      </ol>
      <div className="row-actions">
        <CopyButton text={codes.codes.join('\n')} label="Copy all" />
        <Button size="sm" icon={<Download />} onClick={() => download(text)}>
          Download as text
        </Button>
      </div>
      <label className="check-row recovery__confirm">
        <input type="checkbox" checked={saved} onChange={(e) => setSaved(e.target.checked)} />
        <span>I saved these codes somewhere safe</span>
      </label>
      <div className="row-actions row-actions--end">
        <Button
          variant="primary"
          disabled={!saved}
          onClick={() => {
            setCodes(null);
            // Refresh the status only now: views switch on it, and the codes must stay up until saved.
            void qc.invalidateQueries({ queryKey: qk.recovery });
            onDone();
          }}
        >
          {doneLabel}
        </Button>
      </div>
    </div>
  );
}
