import type { DeviceSession, PairingCode } from '@offtray/contracts';
import { Banner, Button, Spinner } from '@offtray/ui';
import { useQueryClient } from '@tanstack/react-query';
import { CircleCheck, MonitorSmartphone, RefreshCw } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { offerReauth } from '../overlays/reauth';
import { call, errorMessage } from '../../api/client';
import { qk } from '../../api/queries';
import { PRODUCT_NAME } from '../../app/identity';
import { codeGroups, formatCountdown } from '../../lib/codes';
import { isLoopbackHost } from '../../lib/origins';
import { useHostConfig } from './queries';
import { useCountdown } from './shared';

/**
 * Creates a short-lived pairing code for signing in another device and shows
 * it large, grouped for typing, with its expiry. While shown, it watches the
 * device list so it can confirm when the new device has signed in.
 */
export function PairingCodePanel() {
  const qc = useQueryClient();
  const host = useHostConfig();
  const [code, setCode] = useState<PairingCode | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [paired, setPaired] = useState<DeviceSession | null>(null);
  const known = useRef<Set<string>>(new Set());
  const deadline = code ? Date.parse(code.expiresAt) : null;
  const left = useCountdown(deadline);
  const expired = code !== null && left === 0;

  const create = async () => {
    setBusy(true);
    setError(null);
    setPaired(null);
    try {
      const devices = await call('listDevices');
      known.current = new Set(devices.items.map((d) => d.id));
      setCode(await call('createPairingCode'));
    } catch (e) {
      setError(`No code was created. ${errorMessage(e)}`);
      offerReauth(e);
    } finally {
      setBusy(false);
    }
  };

  // Watch for the new device while the code is live (every few seconds, only while shown).
  useEffect(() => {
    if (!code || expired) return;
    const t = setInterval(() => {
      void call('listDevices').then(
        (r) => {
          const fresh = r.items.find((d) => !known.current.has(d.id) && !d.current);
          if (fresh) {
            setPaired(fresh);
            setCode(null);
            void qc.invalidateQueries({ queryKey: qk.devices });
          }
        },
        () => undefined,
      );
    }, 3000);
    return () => clearInterval(t);
  }, [code, expired, qc]);

  // The code leaves memory when this panel goes away.
  useEffect(() => () => setCode(null), []);

  const remote = host.data?.origins ?? [];
  const here = isLoopbackHost(location.hostname) ? null : location.origin;
  const addresses = [...new Set([...(here ? [here] : []), ...remote])];

  if (!code) {
    return (
      <div className="pairing pairing--idle">
        {paired ? (
          <Banner tone="success" icon={<CircleCheck />} role="status">
            <strong>{paired.deviceName}</strong> is now signed in.
          </Banner>
        ) : null}
        <p className="pairing__lead">
          Sign in a phone, tablet or another computer with a one-time code from this device. Codes
          work once and expire after a few minutes.
        </p>
        <div className="row-actions">
          <Button
            variant={paired ? 'secondary' : 'primary'}
            icon={<MonitorSmartphone />}
            onClick={() => void create()}
            disabled={busy}
          >
            {busy ? <Spinner size={12} /> : null}
            {paired ? 'Add another device' : 'Add a device'}
          </Button>
        </div>
        {error ? (
          <Banner tone="danger" role="alert">
            {error}
          </Banner>
        ) : null}
      </div>
    );
  }

  const groups = codeGroups(code.code);
  return (
    <div className="pairing" data-testid="pairing-code">
      <div className="pairing__code-wrap">
        <p className="pairing__code" aria-label={`Pairing code: ${groups.join(' ')}`}>
          {groups.map((g, i) => (
            <span key={i} className="pairing__group">
              {g}
            </span>
          ))}
        </p>
        <p className={expired ? 'pairing__expiry is-expired' : 'pairing__expiry'}>
          {expired ? (
            'This code expired.'
          ) : (
            <>
              Expires in <span className="pairing__time">{formatCountdown(left)}</span>
            </>
          )}
        </p>
      </div>
      {expired ? (
        <div className="row-actions">
          <Button
            variant="primary"
            icon={<RefreshCw />}
            onClick={() => void create()}
            disabled={busy}
          >
            Create a new code
          </Button>
          <Button variant="ghost" onClick={() => setCode(null)}>
            Done
          </Button>
        </div>
      ) : (
        <>
          <ol className="pairing__steps">
            <li>
              On the new device, open {PRODUCT_NAME}
              {addresses.length ? (
                <>
                  {' '}
                  at{' '}
                  {addresses.map((a, i) => (
                    <span key={a}>
                      {i > 0 ? ' or ' : ''}
                      <code className="inline-code">{a}</code>
                    </span>
                  ))}
                </>
              ) : (
                <>
                  {' '}
                  at this server’s address. Another computer or phone needs a registered HTTPS
                  address first (Settings › Hosting)
                </>
              )}
              .
            </li>
            <li>
              Choose <strong>Enter a pairing code</strong>.
            </li>
            <li>Type the code above. It works once.</li>
          </ol>
          <p className="pairing__waiting" role="status">
            <Spinner size={11} /> Waiting for the new device…
          </p>
          <div className="row-actions">
            <Button variant="ghost" onClick={() => setCode(null)}>
              Cancel
            </Button>
          </div>
        </>
      )}
    </div>
  );
}
