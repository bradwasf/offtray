import { type PointerEvent, type RefObject, useCallback, useEffect, useRef } from 'react';
import { useStore } from '../../lib/store';
import {
  closeSwipe,
  dragOffset,
  EDGE_GUARD,
  lockAxis,
  openOffset,
  openSwipeStore,
  type SwipeSide,
  type SwipeSides,
  swipeEnd,
} from './swipe';

interface Gesture {
  pointerId: number;
  x: number;
  y: number;
  base: number;
  axis: 'x' | 'y' | null;
  offset: number;
}

const reducedMotion = () =>
  window.matchMedia?.('(prefers-reduced-motion: reduce)').matches === true;

/**
 * Pointer handling for one row. The row moves under the finger by direct
 * style updates (no re-render per frame); the outcome goes through
 * `swipeEnd`. Vertical movement is left to the browser (`touch-action: pan-y`).
 */
export function useRowSwipe({
  id,
  rowRef,
  sides,
  enabled,
  onCommit,
}: {
  id: string;
  rowRef: RefObject<HTMLDivElement | null>;
  sides: SwipeSides;
  enabled: boolean;
  onCommit: (side: SwipeSide) => void;
}) {
  const open = useStore(openSwipeStore, (s) => (s?.id === id ? s.side : null));
  const gesture = useRef<Gesture | null>(null);
  const suppressClick = useRef(false);

  const place = useCallback(
    (offset: number, animate: boolean) => {
      const el = rowRef.current;
      if (!el) return;
      el.style.transition = animate && !reducedMotion() ? 'transform 160ms ease-out' : 'none';
      el.style.transform = offset === 0 ? '' : `translateX(${offset}px)`;
      el.dataset.swipe = offset > 0 ? 'leading' : offset < 0 ? 'trailing' : '';
      if (offset === 0) delete el.dataset.swipe;
    },
    [rowRef],
  );

  // Held open on another row, or closed from outside: return to rest.
  useEffect(() => {
    if (gesture.current) return;
    place(open ? openOffset(open) : 0, true);
  }, [open, place]);

  // Any touch elsewhere closes an open row.
  useEffect(() => {
    if (!open) return;
    const onDown = (e: globalThis.PointerEvent) => {
      const el = rowRef.current?.parentElement;
      if (el && e.target instanceof Node && el.contains(e.target)) return;
      closeSwipe();
    };
    document.addEventListener('pointerdown', onDown, true);
    return () => document.removeEventListener('pointerdown', onDown, true);
  }, [open, rowRef]);

  const onPointerDown = (e: PointerEvent<HTMLDivElement>) => {
    if (!enabled || (e.pointerType !== 'touch' && e.pointerType !== 'pen')) return;
    if (!e.isPrimary || e.clientX < EDGE_GUARD) return;
    gesture.current = {
      pointerId: e.pointerId,
      x: e.clientX,
      y: e.clientY,
      base: open ? openOffset(open) : 0,
      axis: null,
      offset: 0,
    };
  };

  const onPointerMove = (e: PointerEvent<HTMLDivElement>) => {
    const g = gesture.current;
    if (!g || e.pointerId !== g.pointerId) return;
    const dx = e.clientX - g.x;
    const dy = e.clientY - g.y;
    if (!g.axis) {
      g.axis = lockAxis(dx, dy);
      if (g.axis === 'y') {
        gesture.current = null;
        return;
      }
      if (g.axis === 'x') {
        try {
          rowRef.current?.setPointerCapture(e.pointerId);
        } catch {
          // The pointer is already gone; the gesture still ends on pointerup or pointercancel.
        }
      }
    }
    if (g.axis !== 'x') return;
    const width = rowRef.current?.offsetWidth ?? 0;
    g.offset = dragOffset(g.base + dx, width, sides);
    place(g.offset, false);
  };

  const finish = (e: PointerEvent<HTMLDivElement>, cancelled: boolean) => {
    const g = gesture.current;
    if (!g || e.pointerId !== g.pointerId) return;
    gesture.current = null;
    if (g.axis !== 'x') {
      // A tap on an open row closes it instead of opening the conversation.
      if (open && !cancelled) {
        suppressClick.current = true;
        closeSwipe();
      }
      return;
    }
    suppressClick.current = true;
    const width = rowRef.current?.offsetWidth ?? 0;
    const end = cancelled ? { kind: 'close' as const } : swipeEnd(g.offset, width, sides);
    if (end.kind === 'commit') {
      const sign = end.side === 'leading' ? 1 : -1;
      place(sign * width, true);
      closeSwipe();
      onCommit(end.side);
      // The row usually leaves the list; if it stays (read toggled), it slides back.
      setTimeout(() => place(0, true), 180);
    } else if (end.kind === 'open') {
      openSwipeStore.set({ id, side: end.side });
      place(openOffset(end.side), true);
    } else {
      if (open) closeSwipe();
      place(0, true);
    }
  };

  const onClickCapture = (e: { preventDefault: () => void; stopPropagation: () => void }) => {
    if (!suppressClick.current) return;
    suppressClick.current = false;
    e.preventDefault();
    e.stopPropagation();
  };

  return {
    open,
    handlers: {
      onPointerDown,
      onPointerMove,
      onPointerUp: (e: PointerEvent<HTMLDivElement>) => finish(e, false),
      onPointerCancel: (e: PointerEvent<HTMLDivElement>) => finish(e, true),
      onClickCapture,
    },
  };
}
