/**
 * Settings > Notifications: "New email" Web Push for this browser or Home
 * Screen web app, the owner's push preferences and the subscribed devices.
 * (The Mac app's native notifications are under Behaviour.)
 */
import type { Account, PushDevice, PushServiceName, PushState } from '@offtray/contracts';
import { Banner, Button, Spinner, Switch } from '@offtray/ui';
import { useQueryClient } from '@tanstack/react-query';
import { BellRing, Globe, Smartphone } from 'lucide-react';
import { type ReactNode, useMemo, useState } from 'react';
import './notifications.css';
import { call, errorMessage, isApiError } from '../../api/client';
import { useAccounts, usePrefs } from '../../api/queries';
import { PRODUCT_NAME } from '../../app/identity';
import { isMacShell } from '../../lib/shell';
import { formatFull } from '../../lib/time';
import { showToast } from '../../state/toasts';
import { confirmAction } from '../overlays/Confirm';
import { PushSetupError, requestPermission, subscribe, unsubscribe } from './pushClient';
import { pushKey, usePushState, useUpdatePushPreferences } from './queries';
import { currentEnvironment, type PushSupport, pushSupport } from './support';

const SERVICE_LABEL: Record<PushServiceName, string> = {
  apple: 'Apple Push',
  google: 'Google Firebase Cloud Messaging',
  mozilla: 'Mozilla Push',
  microsoft: 'Windows Push',
};

const HOURS = Array.from({ length: 24 }, (_, h) => h);
const hourLabel = (h: number) => `${String(h).padStart(2, '0')}:00`;

function Section({
  title,
  description,
  children,
}: {
  title: string;
  description?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section className="settings__section">
      <h2 className="settings__h2">{title}</h2>
      {description ? <p className="settings__lead">{description}</p> : null}
      {children}
    </section>
  );
}

function SupportNotice({ support }: { support: PushSupport }) {
  switch (support.kind) {
    case 'supported':
      return null;
    case 'mac-app':
      return (
        <Banner tone="info">
          The Mac app shows its own notifications (Settings › Behaviour). Use this page to manage
          your other devices.
        </Banner>
      );
    case 'ios-browser':
      return (
        <Banner tone="info">
          On iPhone and iPad, notifications work only from the Home Screen: tap Share, then “Add to
          Home Screen”, open the app from there and come back to this page.
        </Banner>
      );
    case 'insecure':
      return (
        <Banner tone="warning">
          Browsers allow notifications only on a secure (HTTPS) address. Open this server through
          its HTTPS address to turn them on.
        </Banner>
      );
    case 'denied':
      return (
        <Banner tone="warning">
          Notifications are blocked for this site. Allow them in your browser’s site settings, then
          come back here.
        </Banner>
      );
    case 'unsupported':
      return <Banner tone="info">This browser can’t receive push notifications.</Banner>;
  }
}

export default function NotificationsSection() {
  const state = usePushState();
  const support = useMemo(() => pushSupport(currentEnvironment(isMacShell())), []);

  if (state.isPending) return <Spinner label="Loading notification settings" />;
  if (state.isError) {
    return (
      <Section title="Notifications on your devices">
        <Banner tone={isApiError(state.error, 'unavailable') ? 'info' : 'danger'}>
          {isApiError(state.error, 'unavailable')
            ? 'This server doesn’t send push notifications.'
            : errorMessage(state.error)}
        </Banner>
      </Section>
    );
  }
  return <Loaded state={state.data} support={support} />;
}

function Loaded({ state, support }: { state: PushState; support: PushSupport }) {
  const qc = useQueryClient();
  const prefs = usePrefs();
  const accounts = useAccounts();
  const update = useUpdatePushPreferences();
  const [busy, setBusy] = useState<null | 'enable' | 'disable' | 'test'>(null);
  const fmt = (iso: string) => formatFull(iso, prefs.timezone);
  const p = state.preferences;
  const mine = state.devices.find((d) => d.current) ?? null;
  const refresh = () => qc.invalidateQueries({ queryKey: pushKey });

  const enable = () => {
    // The permission prompt needs the click itself: ask before any await.
    const permission = requestPermission();
    setBusy('enable');
    void (async () => {
      try {
        const key = state.vapidPublicKey ?? (await call('enablePush')).vapidPublicKey;
        const body = await subscribe(permission, key);
        await call('createPushSubscription', { body });
        showToast({ message: 'Notifications are on for this device.' });
      } catch (e) {
        showToast({
          tone: 'danger',
          message: e instanceof PushSetupError ? e.message : errorMessage(e),
        });
      } finally {
        setBusy(null);
        await refresh();
      }
    })();
  };

  const disable = async () => {
    if (!mine) return;
    setBusy('disable');
    try {
      await call('deletePushSubscription', { params: { subscriptionId: mine.id } });
      await unsubscribe();
      showToast({ message: 'Notifications are off for this device.' });
    } catch (e) {
      showToast({ tone: 'danger', message: errorMessage(e) });
    } finally {
      setBusy(null);
      await refresh();
    }
  };

  const test = async () => {
    setBusy('test');
    try {
      const r = await call('testPush');
      const outcome = r.results[0]?.outcome;
      if (outcome === 'delivered') {
        showToast({ message: 'Test sent. It should arrive in a few seconds.' });
      } else if (outcome === 'removed') {
        showToast({
          tone: 'danger',
          message: 'The push service no longer knows this device. Turn notifications on again.',
        });
      } else {
        showToast({
          tone: 'danger',
          message: 'The push service didn’t accept the test. Try later.',
        });
      }
    } catch (e) {
      showToast({ tone: 'danger', message: errorMessage(e) });
    } finally {
      setBusy(null);
      await refresh();
    }
  };

  const remove = async (d: PushDevice) => {
    const ok = await confirmAction({
      title: d.current ? 'Turn off notifications here?' : `Stop notifying “${d.deviceName}”?`,
      body: 'It won’t get “New email” notifications any more. It stays signed in.',
      confirmLabel: 'Stop notifications',
      tone: 'danger',
    });
    if (!ok) return;
    try {
      await call('deletePushSubscription', { params: { subscriptionId: d.id } });
      if (d.current) await unsubscribe();
    } catch (e) {
      showToast({ tone: 'danger', message: errorMessage(e) });
    } finally {
      await refresh();
    }
  };

  const muted = new Set<string>(p.mutedAccountIds);
  const toggleAccount = (a: Account, on: boolean) => {
    const next = new Set(muted);
    if (on) next.delete(a.id);
    else next.add(a.id);
    update.mutate({ mutedAccountIds: [...next] as typeof p.mutedAccountIds });
  };

  return (
    <>
      <Section
        title="Notifications on your devices"
        description={`A “New email” notification on your phone, tablet or browser, even when ${PRODUCT_NAME} isn’t open.`}
      >
        <SupportNotice support={support} />
        {support.kind === 'supported' ? (
          <div className="push-this-device">
            <span className="push-this-device__icon" aria-hidden="true">
              <BellRing />
            </span>
            <span className="push-this-device__text">
              <span className="push-this-device__title">This device</span>
              <span className="push-this-device__state">
                {mine ? 'Notifications are on.' : 'Notifications are off.'}
              </span>
            </span>
            {mine ? (
              <>
                <Button
                  size="sm"
                  disabled={busy !== null}
                  onClick={() => void test()}
                  aria-busy={busy === 'test'}
                >
                  Send a test
                </Button>
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={busy !== null}
                  onClick={() => void disable()}
                  aria-busy={busy === 'disable'}
                >
                  Turn off
                </Button>
              </>
            ) : (
              <Button
                size="sm"
                variant="primary"
                disabled={busy !== null || state.devices.length >= state.maxDevices}
                onClick={enable}
                aria-busy={busy === 'enable'}
              >
                Turn on
              </Button>
            )}
          </div>
        ) : null}
        {!mine && state.devices.length >= state.maxDevices ? (
          <p className="push-hint">
            {state.maxDevices} devices already get notifications. Remove one below first.
          </p>
        ) : null}
        <div className="push-privacy">
          <p>
            <strong>What the push service sees.</strong> Notifications travel through your browser’s
            push service (Apple, Google, Mozilla or Microsoft). Each one is encrypted for your
            device and only says that new email arrived — never who sent it, the subject, the
            account or any text. The push service still sees when a notification is sent, that it is
            always the same size, and the address it gave your device.
          </p>
          <p>
            Delivery is best effort: a notification can arrive late or not at all, for example while
            the device is offline for more than 12 hours. Signing a device out also stops its
            notifications.
          </p>
        </div>
      </Section>

      <Section title="What to notify">
        <Switch
          label="Notify about new email"
          description="For every device below. Turning it off keeps the devices subscribed."
          checked={p.enabled}
          onCheckedChange={(enabled) => update.mutate({ enabled })}
        />
        <Switch
          label="Include the number of new messages"
          description="Off by default: the notification then only says “New email”."
          disabled={!p.enabled}
          checked={p.includeCount}
          onCheckedChange={(includeCount) => update.mutate({ includeCount })}
        />
        <Switch
          label="Quiet hours"
          description={`No notifications during these hours (${prefs.timezone}). Mail that arrives then isn’t announced later.`}
          disabled={!p.enabled}
          checked={p.quietHours !== null}
          onCheckedChange={(on) => update.mutate({ quietHours: on ? { start: 22, end: 7 } : null })}
        />
        {p.quietHours ? (
          <div className="push-quiet">
            <label>
              <span>From</span>
              <select
                className="ui-input select push-quiet__hour"
                value={p.quietHours.start}
                disabled={!p.enabled}
                onChange={(e) =>
                  update.mutate({
                    quietHours: { start: Number(e.target.value), end: p.quietHours?.end ?? 7 },
                  })
                }
              >
                {HOURS.map((h) => (
                  <option key={h} value={h}>
                    {hourLabel(h)}
                  </option>
                ))}
              </select>
            </label>
            <label>
              <span>Until</span>
              <select
                className="ui-input select push-quiet__hour"
                value={p.quietHours.end}
                disabled={!p.enabled}
                onChange={(e) =>
                  update.mutate({
                    quietHours: { start: p.quietHours?.start ?? 22, end: Number(e.target.value) },
                  })
                }
              >
                {HOURS.map((h) => (
                  <option key={h} value={h}>
                    {hourLabel(h)}
                  </option>
                ))}
              </select>
            </label>
          </div>
        ) : null}
        {accounts.data && accounts.data.length > 1 ? (
          <fieldset className="push-accounts" disabled={!p.enabled}>
            <legend className="settings__h3">Accounts</legend>
            {accounts.data.map((a) => (
              <Switch
                key={a.id}
                label={a.displayName || a.emailAddress}
                description={a.displayName ? a.emailAddress : undefined}
                disabled={!p.enabled}
                checked={!muted.has(a.id)}
                onCheckedChange={(on) => toggleAccount(a, on)}
              />
            ))}
          </fieldset>
        ) : null}
      </Section>

      <Section
        title="Devices that get notifications"
        description="Each signed-in browser or Home Screen app that turned notifications on."
      >
        {state.devices.length === 0 ? (
          <p className="settings__empty">No devices yet.</p>
        ) : (
          <ul className="device-list">
            {state.devices.map((d) => (
              <li key={d.id} className="device">
                <span className="device__icon" aria-hidden="true">
                  {d.service === 'apple' ? <Smartphone /> : <Globe />}
                </span>
                <span className="device__text">
                  <span className="device__name">
                    {d.deviceName || 'Unnamed device'}
                    {d.current ? <span className="badge">This device</span> : null}
                  </span>
                  <span className="device__meta">
                    {SERVICE_LABEL[d.service]} · since {fmt(d.createdAt)}
                    {d.lastSuccessAt ? ` · last delivered ${fmt(d.lastSuccessAt)}` : ''}
                    {d.lastFailureAt && (!d.lastSuccessAt || d.lastFailureAt > d.lastSuccessAt)
                      ? ` · last attempt failed ${fmt(d.lastFailureAt)}`
                      : ''}
                  </span>
                </span>
                <Button size="sm" variant="ghost" onClick={() => void remove(d)}>
                  Remove
                </Button>
              </li>
            ))}
          </ul>
        )}
      </Section>
    </>
  );
}
