import './settings.css';
import * as Dialog from '@radix-ui/react-dialog';
import * as Popover from '@radix-ui/react-popover';
import type { Account, Preferences } from '@offtray/contracts';
import {
  ACCOUNT_COLOR_NAMES,
  AccountDot,
  Banner,
  Button,
  IconButton,
  SegmentedControl,
  Spinner,
  Switch,
} from '@offtray/ui';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import {
  Info,
  KeyRound,
  Monitor,
  Moon,
  Plus,
  RefreshCw,
  Server,
  Smartphone,
  Sun,
  X,
} from 'lucide-react';
import { type ReactNode, useState } from 'react';
import { offerReauth } from '../overlays/reauth';
import { call, errorMessage } from '../../api/client';
import { qk, useAccounts, usePrefs, useSession, useUpdatePreferences } from '../../api/queries';
import { Wordmark } from '../../app/BootScreens';
import { PRODUCT_VERSION } from '../../app/identity';
import { cx } from '../../lib/cx';
import { isMacShell, showHostSettings } from '../../lib/shell';
import { formatFull } from '../../lib/time';
import { type SettingsSection, setUi, useUi } from '../../state/app';
import { showToast } from '../../state/toasts';
import { confirmAction } from '../overlays/Confirm';
import { HostConfigEditor, HostingIntro, ListeningInfo, RemoteAccessGuide } from '../setup/Hosting';
import { PairingCodePanel } from '../setup/Pairing';
import { PasskeyCreate, PasskeyRow } from '../setup/Passkeys';
import { useDevices, useHostConfig, usePasskeys, useRecoveryStatus } from '../setup/queries';
import { RecoveryCodesReveal } from '../setup/Recovery';
import '../setup/setup.css';
import { AiSettingsSection } from '../ai/AiSettings';
import { FoldersSettings } from '../folders/FoldersSettings';
import { AddAccount, TlsLine } from './AddAccount';
import { InstallSection } from './InstallSection';
import { Reauthorize } from './Reauthorize';
import { needsSignIn } from './reauthorizeShared';
import NotificationsSection from '../notifications/NotificationsSection';

const SECTIONS: { id: Exclude<SettingsSection, 'add-account'>; label: string }[] = [
  { id: 'appearance', label: 'Appearance' },
  { id: 'behaviour', label: 'Behaviour' },
  { id: 'notifications', label: 'Notifications' },
  { id: 'accounts', label: 'Accounts' },
  { id: 'folders', label: 'Folders' },
  { id: 'security', label: 'Devices & security' },
  { id: 'hosting', label: 'Hosting' },
  { id: 'ai', label: 'Local AI' },
  // The desktop app is already an app; the section is for browsers.
  ...(isMacShell() ? [] : [{ id: 'install' as const, label: 'Install on your devices' }]),
  { id: 'about', label: 'About and privacy' },
];

const ACCENT_HEX: Record<Preferences['accent'], { dark: string; light: string }> = {
  indigo: { dark: '#8a9eff', light: '#4152cc' },
  blue: { dark: '#6fb1ff', light: '#1764c4' },
  teal: { dark: '#4fc7bd', light: '#0b7570' },
  green: { dark: '#72c98d', light: '#23753f' },
  amber: { dark: '#e7b062', light: '#8c5800' },
  rose: { dark: '#f08aa7', light: '#b8325c' },
  graphite: { dark: '#b5bbc6', light: '#4b525d' },
};

export default function Settings({ section }: { section: SettingsSection }) {
  const close = () => setUi({ settings: null, reauthAccountId: null });
  const current = section === 'add-account' ? 'accounts' : section;
  return (
    <Dialog.Root open onOpenChange={(o) => (o ? undefined : close())}>
      <Dialog.Portal>
        <Dialog.Overlay className="dialog-scrim" />
        <Dialog.Content className="settings" aria-describedby={undefined}>
          {isMacShell() ? (
            // The window's title-bar strip stays draggable over the settings sheet.
            <div className="drag-strip" data-tauri-drag-region="" aria-hidden="true" />
          ) : null}
          <nav className="settings__nav" aria-label="Settings sections">
            <Dialog.Title className="settings__title">Settings</Dialog.Title>
            <ul>
              {SECTIONS.map((s) => (
                <li key={s.id}>
                  <button
                    type="button"
                    className={cx('nav-item', current === s.id && 'is-current')}
                    aria-current={current === s.id ? 'page' : undefined}
                    onClick={() => setUi({ settings: s.id, reauthAccountId: null })}
                  >
                    <span className="nav-item__label">{s.label}</span>
                  </button>
                </li>
              ))}
            </ul>
          </nav>
          <div className="settings__main">
            <div className="settings__close">
              <Dialog.Close asChild>
                <IconButton label="Close settings" shortcut="Esc">
                  <X />
                </IconButton>
              </Dialog.Close>
            </div>
            <div className="settings__scroll">
              {current === 'appearance' ? <Appearance /> : null}
              {current === 'behaviour' ? <Behaviour /> : null}
              {current === 'notifications' ? <NotificationsSection /> : null}
              {current === 'accounts' ? <Accounts adding={section === 'add-account'} /> : null}
              {current === 'folders' ? <FoldersSettings /> : null}
              {current === 'security' ? <Security /> : null}
              {current === 'hosting' ? <Hosting /> : null}
              {current === 'ai' ? <AiSettingsSection /> : null}
              {current === 'install' ? <InstallSection /> : null}
              {current === 'about' ? <About /> : null}
            </div>
          </div>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

function Section({
  title,
  children,
  description,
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

function Field({ label, hint, children }: { label: string; hint?: string; children: ReactNode }) {
  return (
    <div className="setting-row">
      <div className="setting-row__text">
        <span className="setting-row__label">{label}</span>
        {hint ? <span className="setting-row__hint">{hint}</span> : null}
      </div>
      <div className="setting-row__control">{children}</div>
    </div>
  );
}

/* -------------------------------------------------------------- appearance */

function Appearance() {
  const prefs = usePrefs();
  const update = useUpdatePreferences();
  const tone = document.documentElement.dataset.theme === 'light' ? 'light' : 'dark';
  return (
    <Section title="Appearance">
      <Field label="Theme">
        <SegmentedControl
          label="Theme"
          value={prefs.theme}
          onChange={(theme) => update.mutate({ theme })}
          options={[
            {
              value: 'system',
              label: (
                <>
                  <Monitor aria-hidden="true" className="seg-icon" />
                  System
                </>
              ),
            },
            {
              value: 'dark',
              label: (
                <>
                  <Moon aria-hidden="true" className="seg-icon" />
                  Dark
                </>
              ),
            },
            { value: 'oled', label: 'Black' },
            {
              value: 'light',
              label: (
                <>
                  <Sun aria-hidden="true" className="seg-icon" />
                  Light
                </>
              ),
            },
          ]}
        />
      </Field>
      <Field label="Accent colour">
        <div className="swatches" role="radiogroup" aria-label="Accent colour">
          {(Object.keys(ACCENT_HEX) as Preferences['accent'][]).map((a) => (
            <button
              key={a}
              type="button"
              role="radio"
              aria-checked={prefs.accent === a}
              aria-label={a[0]?.toUpperCase() + a.slice(1)}
              title={a[0]?.toUpperCase() + a.slice(1)}
              className="swatch"
              style={{ background: ACCENT_HEX[a][tone] }}
              onClick={() => update.mutate({ accent: a })}
            />
          ))}
        </div>
      </Field>
      <Field label="Density" hint="Compact fits more conversations on screen">
        <SegmentedControl
          label="Density"
          value={prefs.density}
          onChange={(density) => update.mutate({ density })}
          options={[
            { value: 'comfortable', label: 'Comfortable' },
            { value: 'compact', label: 'Compact' },
          ]}
        />
      </Field>
    </Section>
  );
}

/* --------------------------------------------------------------- behaviour */

const HOURS = Array.from({ length: 24 }, (_, h) => h);
const DAYS = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];
const hourLabel = (h: number) =>
  new Intl.DateTimeFormat(undefined, { hour: 'numeric' }).format(new Date(2026, 0, 1, h));

function zones(): string[] {
  const intl = Intl as typeof Intl & { supportedValuesOf?: (key: string) => string[] };
  return intl.supportedValuesOf?.('timeZone') ?? ['UTC'];
}

function Behaviour() {
  const prefs = usePrefs();
  const update = useUpdatePreferences();
  const set = (patch: Partial<Preferences>) => update.mutate(patch);
  return (
    <>
      <Section title="Reading">
        <Switch
          label="Mark as read when opened"
          description="After a short pause, so moving through the list doesn’t mark everything read."
          checked={prefs.markReadOnOpen}
          onCheckedChange={(v) => set({ markReadOnOpen: v })}
        />
        <Field label="After Done or Trash">
          <SegmentedControl
            label="After Done or Trash"
            value={prefs.afterTriage}
            onChange={(afterTriage) => set({ afterTriage })}
            options={[
              { value: 'next', label: 'Open next' },
              { value: 'list', label: 'Back to list' },
            ]}
          />
        </Field>
        <Field
          label="Remote images"
          hint="Never loaded automatically. They can reveal when you read a message and your IP address."
        >
          <SegmentedControl
            label="Remote images"
            value={prefs.remoteImages}
            onChange={(remoteImages) => set({ remoteImages })}
            options={[
              { value: 'ask', label: 'Offer per message' },
              { value: 'never', label: 'Never' },
            ]}
          />
        </Field>
      </Section>
      <Section title="Sending">
        <Field
          label="Undo Send window"
          hint="How long you can cancel a message after pressing Send."
        >
          <select
            className="ui-input select"
            value={prefs.undoSendSeconds}
            onChange={(e) => set({ undoSendSeconds: Number(e.target.value) })}
            aria-label="Undo Send window"
          >
            {[0, 5, 10, 20, 30, 60].map((s) => (
              <option key={s} value={s}>
                {s === 0 ? 'Off' : `${s} seconds`}
              </option>
            ))}
          </select>
        </Field>
      </Section>
      <Section
        title="Snooze and scheduling"
        description="Used for presets such as “Tomorrow morning”. Snoozes are kept by this app only."
      >
        <Field label="Time zone">
          <select
            className="ui-input select"
            value={prefs.timezone}
            onChange={(e) => set({ timezone: e.target.value })}
            aria-label="Time zone"
          >
            {zones().map((z) => (
              <option key={z} value={z}>
                {z.replace(/_/g, ' ')}
              </option>
            ))}
          </select>
        </Field>
        <Field label="Morning starts at">
          <select
            className="ui-input select"
            value={prefs.snooze.morningHour}
            onChange={(e) =>
              set({ snooze: { ...prefs.snooze, morningHour: Number(e.target.value) } })
            }
            aria-label="Morning starts at"
          >
            {HOURS.map((h) => (
              <option key={h} value={h}>
                {hourLabel(h)}
              </option>
            ))}
          </select>
        </Field>
        <Field label="Evening starts at">
          <select
            className="ui-input select"
            value={prefs.snooze.eveningHour}
            onChange={(e) =>
              set({ snooze: { ...prefs.snooze, eveningHour: Number(e.target.value) } })
            }
            aria-label="Evening starts at"
          >
            {HOURS.map((h) => (
              <option key={h} value={h}>
                {hourLabel(h)}
              </option>
            ))}
          </select>
        </Field>
        <Field label="Weekend day">
          <select
            className="ui-input select"
            value={prefs.snooze.weekendDay}
            onChange={(e) =>
              set({ snooze: { ...prefs.snooze, weekendDay: Number(e.target.value) } })
            }
            aria-label="Weekend day"
          >
            {DAYS.map((d, i) => (
              <option key={d} value={i}>
                {d}
              </option>
            ))}
          </select>
        </Field>
        <Field label="Week starts on">
          <select
            className="ui-input select"
            value={prefs.snooze.weekStartDay}
            onChange={(e) =>
              set({ snooze: { ...prefs.snooze, weekStartDay: Number(e.target.value) } })
            }
            aria-label="Week starts on"
          >
            {DAYS.map((d, i) => (
              <option key={d} value={i}>
                {d}
              </option>
            ))}
          </select>
        </Field>
      </Section>
      <Section title="Notifications">
        <Switch
          label="Notify about new mail"
          checked={prefs.notifications.enabled}
          onCheckedChange={(enabled) => set({ notifications: { ...prefs.notifications, enabled } })}
        />
        <Switch
          label="Show the sender in notifications"
          description="Off by default: notifications only say “New email”, so nothing is visible on a locked screen."
          disabled={!prefs.notifications.enabled}
          checked={prefs.notifications.showSender}
          onCheckedChange={(showSender) =>
            set({ notifications: { ...prefs.notifications, showSender } })
          }
        />
      </Section>
    </>
  );
}

/* ---------------------------------------------------------------- accounts */

const CAPS: [keyof Account['capabilities'], string][] = [
  ['archive', 'Done (archive)'],
  ['trash', 'Trash'],
  ['spam', 'Junk'],
  ['move', 'Move'],
  ['star', 'Star'],
  ['serverDrafts', 'Drafts at provider'],
  ['push', 'Instant updates'],
  ['sendAs', 'Send as aliases'],
];

function Accounts({ adding }: { adding: boolean }) {
  const { data: accounts, isPending } = useAccounts();
  const reauthId = useUi((s) => s.reauthAccountId);
  const renewing = reauthId ? accounts?.find((a) => a.id === reauthId) : undefined;
  if (renewing && !adding) {
    const back = () => setUi({ settings: 'accounts', reauthAccountId: null });
    return (
      <Section title="Re-authorise an account">
        <Reauthorize key={renewing.id} account={renewing} onDone={back} onCancel={back} />
      </Section>
    );
  }
  if (adding) {
    return (
      <Section title="Add an account">
        <AddAccount
          onDone={() => setUi({ settings: 'accounts' })}
          onCancel={() => setUi({ settings: 'accounts' })}
        />
      </Section>
    );
  }
  return (
    <Section title="Accounts">
      {isPending ? <Spinner label="Loading accounts" /> : null}
      <ul className="account-list">
        {accounts?.map((a) => (
          <AccountItem key={a.id} account={a} />
        ))}
      </ul>
      <Button icon={<Plus />} onClick={() => setUi({ settings: 'add-account' })}>
        Add account
      </Button>
    </Section>
  );
}

function AccountItem({ account: a }: { account: Account }) {
  const qc = useQueryClient();
  const prefs = usePrefs();
  const [name, setName] = useState(a.displayName);
  const update = useMutation({
    mutationFn: (body: { displayName?: string; colorIndex?: number; paused?: boolean }) =>
      call('updateAccount', { params: { accountId: a.id }, body }),
    onSuccess: () => qc.invalidateQueries({ queryKey: qk.accounts }),
    onError: (e) => showToast({ tone: 'danger', message: errorMessage(e) }),
  });

  const remove = async () => {
    const ok = await confirmAction({
      title: `Remove “${a.displayName}” from this server?`,
      body: `This deletes the local copy of ${a.emailAddress} on this server: cached mail, drafts that were never synced, pins and snoozes. It does not delete anything at your mail provider; all your mail stays in your account there, and you can add the account again later.`,
      confirmLabel: 'Remove from this server',
      tone: 'danger',
    });
    if (!ok) return;
    try {
      await call('deleteAccount', { params: { accountId: a.id } });
      await qc.invalidateQueries();
      showToast({ message: `${a.displayName} was removed from this server` });
    } catch (e) {
      if (offerReauth(e)) return;
      showToast({ tone: 'danger', message: errorMessage(e) });
    }
  };

  return (
    <li className="account-item">
      <div className="account-item__head">
        <Popover.Root>
          <Popover.Trigger asChild>
            <button
              type="button"
              className="color-button"
              aria-label={`Account colour: ${ACCOUNT_COLOR_NAMES[a.colorIndex] ?? ''}. Change`}
            >
              <AccountDot colorIndex={a.colorIndex} shape="square" />
            </button>
          </Popover.Trigger>
          <Popover.Portal>
            <Popover.Content className="menu color-menu" sideOffset={6}>
              <div role="radiogroup" aria-label="Account colour" className="color-grid">
                {ACCOUNT_COLOR_NAMES.map((n, i) => (
                  <button
                    key={n}
                    type="button"
                    role="radio"
                    aria-checked={a.colorIndex === i}
                    aria-label={n}
                    title={n}
                    className="color-grid__item"
                    onClick={() => update.mutate({ colorIndex: i })}
                  >
                    <AccountDot colorIndex={i} />
                  </button>
                ))}
              </div>
            </Popover.Content>
          </Popover.Portal>
        </Popover.Root>
        <input
          className="account-item__name"
          aria-label="Account name"
          size={Math.max(6, Math.min(32, name.length + 1))}
          value={name}
          onChange={(e) => setName(e.target.value)}
          onBlur={() =>
            name.trim() && name !== a.displayName && update.mutate({ displayName: name.trim() })
          }
        />
        <span className="account-item__email">{a.emailAddress}</span>
      </div>
      {needsSignIn(a) ? (
        <Banner
          tone="danger"
          icon={<KeyRound />}
          actions={
            <Button
              size="sm"
              variant="primary"
              aria-label={`Re-authorise ${a.displayName}`}
              onClick={() => setUi({ settings: 'accounts', reauthAccountId: a.id })}
            >
              Re-authorise…
            </Button>
          }
        >
          {a.emailAddress} needs a new sign-in before it can sync. Mail already on this server stays
          available.
        </Banner>
      ) : null}
      <dl className="account-item__facts">
        <div>
          <dt>Connection</dt>
          <dd>{a.sync.tls ? <TlsLine tls={a.sync.tls} /> : 'Not connected yet'}</dd>
        </div>
        <div>
          <dt>Sync</dt>
          <dd>
            {a.sync.phase === 'idle' && a.sync.lastSuccessAt
              ? `Up to date · ${formatFull(a.sync.lastSuccessAt, prefs.timezone)}`
              : null}
            {a.sync.phase === 'backoff' || a.sync.phase === 'error' ? (
              <span className="text-warning">{a.sync.errorMessage ?? 'Problem syncing'}</span>
            ) : null}
            {a.sync.phase === 'auth_required' ? (
              <span className="text-danger">The provider asked to sign in again.</span>
            ) : null}
            {a.sync.phase === 'initial' || a.sync.phase === 'incremental' ? 'Syncing…' : null}
            {a.sync.phase === 'paused' ? 'Paused' : null}
            {a.sync.coverage.messageCount
              ? ` · ${a.sync.coverage.messageCount.toLocaleString()} messages held on this server`
              : null}
          </dd>
        </div>
        <div>
          <dt>Supports</dt>
          <dd className="caps">
            {CAPS.map(([k, label]) => (
              <span key={k} className={cx('cap', a.capabilities[k] ? 'is-yes' : 'is-no')}>
                <span className="ui-visually-hidden">
                  {a.capabilities[k] ? 'Supported: ' : 'Not supported: '}
                </span>
                {a.capabilities[k] ? '✓' : '–'} {label}
              </span>
            ))}
          </dd>
        </div>
      </dl>
      <div className="account-item__actions">
        <Button
          size="sm"
          variant="ghost"
          onClick={() =>
            void call('syncAccount', { params: { accountId: a.id } }).catch((e: unknown) =>
              showToast({ tone: 'danger', message: errorMessage(e) }),
            )
          }
        >
          Sync now
        </Button>
        <Button
          size="sm"
          variant="ghost"
          onClick={() => update.mutate({ paused: a.sync.phase !== 'paused' })}
        >
          {a.sync.phase === 'paused' ? 'Resume sync' : 'Pause sync'}
        </Button>
        <span className="toolbar-spacer" />
        <Button size="sm" variant="danger" onClick={() => void remove()}>
          Remove…
        </Button>
      </div>
    </li>
  );
}

/* -------------------------------------------------------- devices & security */

function Security() {
  const qc = useQueryClient();
  const prefs = usePrefs();
  const devices = useDevices();
  const passkeys = usePasskeys();
  const recovery = useRecoveryStatus();
  const [addingPasskey, setAddingPasskey] = useState(false);
  const [regenerating, setRegenerating] = useState(false);
  const fmt = (iso: string) => formatFull(iso, prefs.timezone);

  const revoke = async (id: string, current: boolean, name: string) => {
    const ok = await confirmAction({
      title: current ? 'Sign out this device?' : `Sign out “${name}”?`,
      body: current
        ? 'You will need to sign in again to use this device.'
        : 'That device will need to sign in again. Nothing is deleted.',
      confirmLabel: 'Sign out',
      tone: 'danger',
    });
    if (!ok) return;
    try {
      await call('revokeDevice', { params: { sessionId: id as never } });
      await qc.invalidateQueries({ queryKey: qk.devices });
    } catch (e) {
      showToast({ tone: 'danger', message: errorMessage(e) });
    }
  };

  const removePasskey = async (id: string, name: string) => {
    const list = passkeys.data ?? [];
    const remaining = recovery.data?.remaining ?? 0;
    if (list.length === 1 && remaining === 0) {
      const create = await confirmAction({
        title: 'Create recovery codes first',
        body: `“${name}” is your only passkey and you have no recovery codes left. Without either, a new browser could only sign in with a pairing code from a device that’s still signed in. Create recovery codes, then remove the passkey.`,
        confirmLabel: 'Create recovery codes',
        cancelLabel: 'Keep passkey',
        tone: 'primary',
      });
      if (create) setRegenerating(true);
      return;
    }
    const ok = await confirmAction({
      title: `Remove the passkey “${name}”?`,
      body:
        list.length === 1
          ? `It’s your last passkey. You can still sign in with one of your ${remaining} recovery codes or a pairing code.`
          : 'It won’t work for signing in to this server any more. The device itself keeps it until you delete it there.',
      confirmLabel: 'Remove passkey',
      tone: 'danger',
    });
    if (!ok) return;
    try {
      await call('deletePasskey', { params: { passkeyId: id } });
      await qc.invalidateQueries({ queryKey: qk.passkeys });
      showToast({ message: `Removed “${name}”` });
    } catch (e) {
      if (offerReauth(e)) return;
      showToast({ tone: 'danger', message: errorMessage(e) });
    }
  };

  const regenerate = async () => {
    const ok = await confirmAction({
      title: 'Create new recovery codes?',
      body: 'Your current recovery codes will stop working immediately. The new ones are shown once.',
      confirmLabel: 'Create new codes',
      tone: 'danger',
    });
    if (ok) setRegenerating(true);
  };

  const r = recovery.data;
  return (
    <>
      <Section title="Add a device">
        <PairingCodePanel />
      </Section>

      <Section
        title="Signed-in devices"
        description="Devices signed in to this server. Sign out any you don’t recognise."
      >
        {devices.isPending ? <Spinner label="Loading devices" /> : null}
        {devices.isError ? <Banner tone="danger">{errorMessage(devices.error)}</Banner> : null}
        <ul className="device-list">
          {devices.data?.map((d) => (
            <li key={d.id} className="device">
              <span className="device__icon" aria-hidden="true">
                {d.kind === 'desktop' ? <Monitor /> : <Smartphone />}
              </span>
              <span className="device__text">
                <span className="device__name">
                  {d.deviceName}
                  {d.current ? <span className="badge">This device</span> : null}
                </span>
                <span className="device__meta">
                  Last active {fmt(d.lastSeenAt)} · expires {fmt(d.expiresAt)}
                </span>
              </span>
              <Button
                size="sm"
                variant="ghost"
                onClick={() => void revoke(d.id, d.current, d.deviceName)}
              >
                Sign out
              </Button>
            </li>
          ))}
        </ul>
      </Section>

      <Section
        title="Passkeys"
        description="Sign in on a new browser with your fingerprint, face or device PIN. Passkeys can’t be phished or reused elsewhere."
      >
        {passkeys.isPending ? <Spinner label="Loading passkeys" /> : null}
        {passkeys.data?.length ? (
          <ul className="device-list">
            {passkeys.data.map((p) => (
              <PasskeyRow
                key={p.id}
                passkey={p}
                timezoneFormat={fmt}
                onRemove={() => void removePasskey(p.id, p.name)}
              />
            ))}
          </ul>
        ) : passkeys.isSuccess ? (
          <p className="settings__empty">No passkeys yet.</p>
        ) : null}
        {addingPasskey ? (
          <div className="inset-panel">
            <PasskeyCreate
              submitLabel="Add passkey"
              onCreated={(p) => {
                setAddingPasskey(false);
                showToast({ tone: 'success', message: `Added “${p.name}”` });
              }}
            />
            <Button size="sm" variant="ghost" onClick={() => setAddingPasskey(false)}>
              Cancel
            </Button>
          </div>
        ) : (
          <Button icon={<Plus />} onClick={() => setAddingPasskey(true)}>
            Add a passkey
          </Button>
        )}
      </Section>

      <Section
        title="Recovery codes"
        description="Single-use codes that sign you in when you have no passkey and no signed-in device."
      >
        {recovery.isPending ? <Spinner label="Loading recovery status" /> : null}
        {r ? (
          r.generatedAt === null ? (
            <Banner tone="warning">You haven’t created recovery codes yet.</Banner>
          ) : (
            <p className={r.remaining <= 2 ? 'recovery-status is-low' : 'recovery-status'}>
              <strong>
                {r.remaining} {r.remaining === 1 ? 'code' : 'codes'} left
              </strong>{' '}
              · created {fmt(r.generatedAt)}
              {r.remaining <= 2 ? ' · create a new set soon' : ''}
            </p>
          )
        ) : null}
        {regenerating ? (
          <div className="inset-panel">
            <RecoveryCodesReveal
              autoStart
              doneLabel="Done"
              onDone={() => setRegenerating(false)}
              onCancel={() => setRegenerating(false)}
            />
          </div>
        ) : r ? (
          <Button
            icon={<RefreshCw />}
            onClick={() => (r.generatedAt === null ? setRegenerating(true) : void regenerate())}
          >
            {r.generatedAt === null ? 'Create recovery codes' : 'Create new codes…'}
          </Button>
        ) : null}
      </Section>
    </>
  );
}

/* ------------------------------------------------------------------ hosting */

function Hosting() {
  const host = useHostConfig();
  const session = useSession();
  const hostMode = session.data?.mode === 'desktop-host';
  return (
    <>
      <Section title="Hosting">
        <HostingIntro />
        {host.data ? <ListeningInfo host={host.data} /> : <Spinner label="Loading" />}
        {hostMode && isMacShell() ? (
          <Button
            size="sm"
            variant="secondary"
            icon={<Server />}
            onClick={() => showHostSettings()}
          >
            Open server settings…
          </Button>
        ) : null}
      </Section>
      <Section title="Addresses">
        <HostConfigEditor />
      </Section>
      <Section title="Reach it from other devices">
        <RemoteAccessGuide port={host.data?.listen.port ?? 0} />
      </Section>
    </>
  );
}

/* ------------------------------------------------------------------- about */

function About() {
  const status = useQuery({ queryKey: qk.status, queryFn: () => call('getStatus') });
  const { data: accounts = [] } = useAccounts();
  const prefs = usePrefs();
  const s = status.data;
  return (
    <>
      <Section title="About">
        <dl className="facts">
          <div>
            <dt>App</dt>
            <dd>
              <Wordmark size="sm" /> <span className="facts__version">{PRODUCT_VERSION}</span>
            </dd>
          </div>
          <div>
            <dt>Server</dt>
            <dd>
              {s
                ? `${s.serverVersion} · API ${s.apiVersion} · ${s.mode === 'desktop-host' ? 'running on this Mac' : 'headless'}`
                : '…'}
            </dd>
          </div>
          <div>
            <dt>Storage</dt>
            <dd>
              {s
                ? s.storage.encrypted
                  ? `Encrypted (${s.storage.cipher})`
                  : 'Not encrypted'
                : '…'}
            </dd>
          </div>
          {s?.demo ? (
            <div>
              <dt>Data</dt>
              <dd>Synthetic demo data</dd>
            </div>
          ) : null}
        </dl>
        {isMacShell() && s?.mode === 'desktop-host' ? (
          <Button size="sm" variant="secondary" onClick={() => showHostSettings()}>
            Server settings…
          </Button>
        ) : null}
      </Section>
      <Section
        title="Privacy: where this app connects"
        description="This app makes no other network requests: no analytics, telemetry, crash reports, remote fonts or third-party services."
      >
        <ul className="destinations">
          <li>
            <strong>Your mail providers</strong>, to sync and send mail for each account
            {accounts.length ? `: ${accounts.map((a) => a.emailAddress).join(', ')}` : ''}. Always
            encrypted; certificates are always verified.
          </li>
          <li>
            <strong>Image servers named in a message</strong>, only after you choose “Load images”
            for that message.
          </li>
          <li>
            <strong>Websites you open from mail</strong>, in your browser, only after you confirm
            the destination.
          </li>
          <li>
            <strong>Update checks</strong>: {prefs.updateChecks ? 'on' : 'off'}.
          </li>
          <li>
            <strong>This app and the mail server</strong> talk only to each other
            {isMacShell() ? ' on this Mac' : ''}.
          </li>
        </ul>
        <p className="settings__fine">
          <Info aria-hidden="true" className="inline-icon" /> Snooze, pin and priority are stored on
          this server only; other mail apps don’t see them.
        </p>
      </Section>
    </>
  );
}
