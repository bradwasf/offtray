import { createStore, useStore } from '../lib/store';

export interface ToastAction {
  label: string;
  /** Keyboard hint shown next to the action, e.g. "Z". */
  shortcut?: string;
  run: () => void | Promise<void>;
}

export interface Toast {
  id: number;
  message: string;
  tone: 'neutral' | 'success' | 'danger';
  action?: ToastAction;
  /** Absolute deadline for a visible countdown (Undo Send). */
  countdownUntil?: number;
  /** Auto-dismiss delay in ms; null keeps it until dismissed. */
  duration: number | null;
  createdAt: number;
}

export const toastStore = createStore<Toast[]>([]);
export const useToasts = () => useStore(toastStore, (s) => s);

let seq = 0;
const timers = new Map<number, ReturnType<typeof setTimeout>>();

export function showToast(
  t: Partial<Omit<Toast, 'id' | 'createdAt'>> & { message: string },
): number {
  seq += 1;
  const id = seq;
  const toast: Toast = {
    id,
    tone: t.tone ?? 'neutral',
    message: t.message,
    action: t.action,
    countdownUntil: t.countdownUntil,
    duration: t.duration === undefined ? (t.action ? 8000 : 4000) : t.duration,
    createdAt: Date.now(),
  };
  // Keep at most three on screen; the oldest without a pending countdown goes first.
  toastStore.set((list) => [...list.slice(-2), toast]);
  schedule(toast);
  return id;
}

function schedule(t: Toast): void {
  if (t.duration === null) return;
  timers.set(
    t.id,
    setTimeout(() => dismissToast(t.id), t.duration),
  );
}

export function dismissToast(id: number): void {
  const timer = timers.get(id);
  if (timer) clearTimeout(timer);
  timers.delete(id);
  toastStore.set((list) => list.filter((t) => t.id !== id));
}

/** Pause auto-dismiss while the pointer or focus is on the toast region (WCAG 2.2.1). */
export function pauseToasts(paused: boolean): void {
  for (const t of toastStore.get()) {
    const timer = timers.get(t.id);
    if (paused && timer) {
      clearTimeout(timer);
      timers.delete(t.id);
    } else if (!paused && !timer && t.duration !== null) {
      schedule({ ...t, duration: Math.max(2500, t.duration / 2) });
    }
  }
}

export function updateToast(id: number, patch: Partial<Omit<Toast, 'id'>>): void {
  toastStore.set((list) => list.map((t) => (t.id === id ? { ...t, ...patch } : t)));
}

/** The most recent toast offering an action (the global Undo shortcut runs it). */
export function latestUndo(): Toast | undefined {
  return [...toastStore.get()].reverse().find((t) => t.action);
}
