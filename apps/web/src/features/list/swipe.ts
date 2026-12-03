import { createStore } from '../../lib/store';

/**
 * Swipe actions on conversation rows (touch and pen only; a mouse drag never
 * swipes). The decisions are pure and unit-tested; `useRowSwipe` applies them.
 *
 * - Swipe right (leading): toggles read / unread. A long swipe does it; a
 *   shorter one holds the row open on a button.
 * - Swipe left (trailing): Done. A long swipe does it; a shorter one holds the
 *   row open on Snooze and Done buttons.
 *
 * Every swipe action is also a key (E, H, U), a menu item (long press or the
 * row's context menu) and a toolbar button in the reader.
 */

export type SwipeSide = 'leading' | 'trailing';

/** Movement before a gesture counts as a swipe or a scroll. */
export const SWIPE_SLOP = 10;
/** Movement that holds a row open on its buttons. */
export const SWIPE_REVEAL = 56;
/** Fraction of the row width that performs the primary action. */
export const SWIPE_COMMIT = 0.5;
/** Width of the buttons a row is held open on. */
export const TRAY_WIDTH: Record<SwipeSide, number> = { leading: 88, trailing: 168 };
/** Touches this close to the left edge belong to the system's back gesture. */
export const EDGE_GUARD = 20;

export interface SwipeSides {
  leading: boolean;
  trailing: boolean;
}

/** Which way a gesture goes, once it has moved far enough to tell. */
export function lockAxis(dx: number, dy: number): 'x' | 'y' | null {
  if (Math.abs(dx) < SWIPE_SLOP && Math.abs(dy) < SWIPE_SLOP) return null;
  return Math.abs(dx) > Math.abs(dy) * 1.2 ? 'x' : 'y';
}

export function sideOf(offset: number): SwipeSide | null {
  if (offset > 0) return 'leading';
  if (offset < 0) return 'trailing';
  return null;
}

/** Where the row sits while dragging: up to its width; a side without actions only gives a little. */
export function dragOffset(offset: number, width: number, sides: SwipeSides): number {
  const side = sideOf(offset);
  if (!side) return 0;
  if (!sides[side]) return Math.sign(offset) * Math.min(Math.abs(offset) * 0.2, 24);
  return Math.sign(offset) * Math.min(Math.abs(offset), width);
}

export type SwipeEnd =
  { kind: 'close' } | { kind: 'open'; side: SwipeSide } | { kind: 'commit'; side: SwipeSide };

/** What happens when the finger lifts at `offset`. */
export function swipeEnd(offset: number, width: number, sides: SwipeSides): SwipeEnd {
  const side = sideOf(offset);
  if (!side || !sides[side] || width <= 0) return { kind: 'close' };
  const distance = Math.abs(offset);
  if (distance >= width * SWIPE_COMMIT) return { kind: 'commit', side };
  if (distance >= SWIPE_REVEAL) return { kind: 'open', side };
  return { kind: 'close' };
}

/** The resting offset of a row held open on one side. */
export function openOffset(side: SwipeSide): number {
  return side === 'leading' ? TRAY_WIDTH.leading : -TRAY_WIDTH.trailing;
}

/** The one row held open on its buttons, if any. */
export const openSwipeStore = createStore<{ id: string; side: SwipeSide } | null>(null);

export function closeSwipe(): void {
  openSwipeStore.set(null);
}
