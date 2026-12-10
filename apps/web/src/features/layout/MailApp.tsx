import { type CSSProperties, lazy, Suspense, useEffect, useRef, useState } from 'react';
import { ErrorBoundary } from '../../app/ErrorBoundary';
import { clamp, LAYOUT_DEFAULTS, LIMITS } from '../../lib/layoutPrefs';
import { layoutStore, openCompose, setUi, useLayout, useNav, useUi } from '../../state/app';
import { preservedDraftStore } from '../../state/unsent';
import { ConversationList } from '../list/ConversationList';
import { CommandPalette } from '../overlays/CommandPalette';
import { Pickers } from '../overlays/Pickers';
import { ShortcutsOverlay } from '../overlays/ShortcutsOverlay';
import { Toasts } from '../overlays/Toasts';
import { Reader } from '../reader/Reader';
import { Sidebar } from '../sidebar/Sidebar';
import { UpdateBanner } from '../../pwa/UpdateBanner';
import { ConnectionBar } from './ConnectionBar';
import { Separator } from './Separator';

const Composer = lazy(() => import('../compose/Composer'));
const Settings = lazy(() => import('../settings/Settings'));

export type LayoutMode = 'wide' | 'medium' | 'narrow';

/** Same thresholds as the container queries in layout.css. */
export function layoutFor(width: number): LayoutMode {
  if (width >= 980) return 'wide';
  if (width >= 600) return 'medium';
  return 'narrow';
}

export function MailApp() {
  const ref = useRef<HTMLDivElement>(null);
  const [mode, setMode] = useState<LayoutMode>(() => layoutFor(window.innerWidth));
  const { sidebarWidth, listWidth, sidebarCollapsed } = useLayout((s) => s);
  const openId = useNav((s) => s.openId);
  const drawer = useUi((s) => s.drawer);
  const compose = useUi((s) => s.compose);
  const settings = useUi((s) => s.settings);

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const ro = new ResizeObserver(([entry]) => {
      if (entry) setMode(layoutFor(entry.contentRect.width));
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // A message that was open when the session ended comes back after signing in again.
  useEffect(() => {
    const kept = preservedDraftStore.get();
    if (!kept) return;
    preservedDraftStore.set(null);
    openCompose({ kind: kept.kind, draftId: kept.draftId ?? undefined, restore: kept.content });
  }, []);

  useEffect(() => {
    document.documentElement.dataset.layout = mode;
    if (mode === 'wide') setUi({ drawer: false });
  }, [mode]);

  const sidebarVisible = mode === 'wide' ? !sidebarCollapsed : drawer;
  const drawerOpen = mode !== 'wide' && drawer;

  // The drawer takes the focus while it is open, closes on Escape, and gives
  // the focus back to whatever opened it.
  useEffect(() => {
    if (!drawerOpen) return;
    const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const nav = ref.current?.querySelector<HTMLElement>('.sidebar');
    nav?.querySelector<HTMLElement>('.nav-item, button')?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      e.preventDefault();
      e.stopPropagation();
      setUi({ drawer: false });
    };
    nav?.addEventListener('keydown', onKey);
    return () => {
      nav?.removeEventListener('keydown', onKey);
      if (opener?.isConnected) opener.focus({ preventScroll: true });
    };
  }, [drawerOpen]);
  const style = {
    '--sidebar-w': `${sidebarWidth}px`,
    '--list-w': `${listWidth}px`,
  } as CSSProperties;

  return (
    <div
      ref={ref}
      className="app"
      data-layout={mode}
      data-sidebar={sidebarVisible ? 'open' : 'closed'}
      data-reader={openId ? 'open' : 'closed'}
      data-fab={mode !== 'wide' || sidebarCollapsed}
      style={style}
    >
      <a className="skip-link" href="#conversation-list">
        Skip to conversations
      </a>
      {mode !== 'wide' && drawer ? (
        <div className="drawer-scrim" onClick={() => setUi({ drawer: false })} aria-hidden="true" />
      ) : null}
      <ErrorBoundary region="sidebar" compact>
        <Sidebar visible={sidebarVisible} mode={mode} />
      </ErrorBoundary>
      {mode === 'wide' && sidebarVisible ? (
        <Separator
          label="Resize sidebar"
          value={sidebarWidth}
          min={LIMITS.sidebar[0]}
          max={LIMITS.sidebar[1]}
          defaultValue={LAYOUT_DEFAULTS.sidebarWidth}
          onChange={(v) =>
            layoutStore.set((s) => ({ ...s, sidebarWidth: clamp(v, ...LIMITS.sidebar) }))
          }
        />
      ) : null}
      <main className="workspace">
        <ErrorBoundary region="conversation list" compact>
          <ConversationList mode={mode} />
        </ErrorBoundary>
        {mode !== 'narrow' ? (
          <Separator
            label="Resize conversation list"
            value={listWidth}
            min={LIMITS.list[0]}
            max={LIMITS.list[1]}
            defaultValue={LAYOUT_DEFAULTS.listWidth}
            onChange={(v) =>
              layoutStore.set((s) => ({ ...s, listWidth: clamp(v, ...LIMITS.list) }))
            }
          />
        ) : null}
        <ErrorBoundary region="conversation" compact resetKey={openId}>
          <Reader mode={mode} />
        </ErrorBoundary>
        {mode !== 'wide' || sidebarCollapsed ? <ConnectionBar /> : null}
      </main>
      <Toasts />
      <UpdateBanner />
      <CommandPalette />
      <ShortcutsOverlay />
      <Pickers />
      {compose ? (
        <Suspense fallback={null}>
          <ErrorBoundary region="composer">
            <Composer key={compose.key} intent={compose} />
          </ErrorBoundary>
        </Suspense>
      ) : null}
      {settings ? (
        <Suspense fallback={null}>
          <ErrorBoundary region="settings">
            <Settings section={settings} />
          </ErrorBoundary>
        </Suspense>
      ) : null}
    </div>
  );
}
