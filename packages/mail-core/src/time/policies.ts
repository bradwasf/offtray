/**
 * Restart policies for app-side timers. Pure functions; the engine supplies
 * the rows it loaded from storage and applies the result.
 */

export interface DueSnooze<Id = string> {
  id: Id;
  /** Wake instant, epoch ms. */
  wakeAt: number;
  /** When the snooze was set, epoch ms. Breaks ties between equal wake times. */
  createdAt: number;
}

export interface MissedWakePlan<Id = string> {
  /** Overdue snoozes, to be woken now, in their original order (wakeAt, then createdAt, then input order). */
  wakeNow: Array<DueSnooze<Id>>;
  /** Snoozes still in the future, untouched. */
  pending: Array<DueSnooze<Id>>;
}

/**
 * Missed-wake policy: after a restart (or a sleep/clock jump), every snooze
 * whose wake time has passed wakes immediately, none is dropped and none is
 * re-scheduled to a later preset. They wake in the order they would have
 * woken had the server been running, so the inbox order matches what the
 * owner expected. Invalid wake times (NaN, infinite) are treated as due.
 */
export function planMissedWakes<Id>(
  snoozes: ReadonlyArray<DueSnooze<Id>>,
  now: number,
): MissedWakePlan<Id> {
  const indexed = snoozes.map((s, index) => ({ s, index }));
  const due = indexed.filter(({ s }) => !Number.isFinite(s.wakeAt) || s.wakeAt <= now);
  const pending = indexed.filter(({ s }) => Number.isFinite(s.wakeAt) && s.wakeAt > now);
  const key = (v: number): number => (Number.isFinite(v) ? v : Number.NEGATIVE_INFINITY);
  due.sort(
    (a, b) =>
      key(a.s.wakeAt) - key(b.s.wakeAt) ||
      key(a.s.createdAt) - key(b.s.createdAt) ||
      a.index - b.index,
  );
  pending.sort((a, b) => a.s.wakeAt - b.s.wakeAt || a.index - b.index);
  return { wakeNow: due.map((d) => d.s), pending: pending.map((p) => p.s) };
}

export type ScheduledSendDecision =
  /** Not yet due. */
  | { action: 'wait'; dueInMs: number }
  /** Due, or overdue within the grace period: send now. */
  | { action: 'send'; overdueMs: number }
  /** Overdue beyond the grace period: do not send automatically; ask the owner to confirm. */
  | { action: 'hold_for_confirmation'; overdueMs: number };

export interface ScheduledSendPolicyOptions {
  /** How late a scheduled send may still go out automatically. Default 15 minutes. */
  graceMs?: number;
}

export const DEFAULT_SCHEDULED_SEND_GRACE_MS = 15 * 60_000;

/**
 * Overdue scheduled-send policy. A message scheduled for a time that passed
 * while the server was down is sent automatically only if it is at most
 * `graceMs` late; beyond that the context may have changed ("see you in an
 * hour" sent the next morning), so it is held and flagged for the owner.
 * This applies only to `scheduled` items: an `unknown` send is never retried.
 */
export function decideScheduledSend(
  sendAt: number,
  now: number,
  options: ScheduledSendPolicyOptions = {},
): ScheduledSendDecision {
  const grace = Math.max(0, options.graceMs ?? DEFAULT_SCHEDULED_SEND_GRACE_MS);
  if (!Number.isFinite(sendAt)) return { action: 'hold_for_confirmation', overdueMs: 0 };
  if (sendAt > now) return { action: 'wait', dueInMs: sendAt - now };
  const overdue = now - sendAt;
  return overdue <= grace
    ? { action: 'send', overdueMs: overdue }
    : { action: 'hold_for_confirmation', overdueMs: overdue };
}
