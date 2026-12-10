import { describe, expect, it } from 'vitest';
import {
  dragOffset,
  lockAxis,
  openOffset,
  SWIPE_REVEAL,
  swipeEnd,
  TRAY_WIDTH,
} from '../src/features/list/swipe';

const BOTH = { leading: true, trailing: true };

describe('row swipes', () => {
  it('tells a swipe from a scroll', () => {
    expect(lockAxis(3, 2)).toBeNull();
    expect(lockAxis(30, 4)).toBe('x');
    expect(lockAxis(-30, 4)).toBe('x');
    expect(lockAxis(8, 30)).toBe('y');
    // Diagonal: scrolling wins unless clearly sideways.
    expect(lockAxis(20, 19)).toBe('y');
  });

  it('a long swipe acts, a medium one holds the row open, a short one closes', () => {
    expect(swipeEnd(-200, 360, BOTH)).toEqual({ kind: 'commit', side: 'trailing' });
    expect(swipeEnd(200, 360, BOTH)).toEqual({ kind: 'commit', side: 'leading' });
    expect(swipeEnd(-(SWIPE_REVEAL + 1), 360, BOTH)).toEqual({ kind: 'open', side: 'trailing' });
    expect(swipeEnd(SWIPE_REVEAL + 1, 360, BOTH)).toEqual({ kind: 'open', side: 'leading' });
    expect(swipeEnd(20, 360, BOTH)).toEqual({ kind: 'close' });
    expect(swipeEnd(0, 360, BOTH)).toEqual({ kind: 'close' });
  });

  it('a side without actions never acts and barely moves', () => {
    const noTrailing = { leading: true, trailing: false };
    expect(swipeEnd(-300, 360, noTrailing)).toEqual({ kind: 'close' });
    expect(Math.abs(dragOffset(-300, 360, noTrailing))).toBeLessThanOrEqual(24);
    expect(dragOffset(500, 360, BOTH)).toBe(360);
    expect(dragOffset(-100, 360, BOTH)).toBe(-100);
  });

  it('open rows rest on their buttons', () => {
    expect(openOffset('leading')).toBe(TRAY_WIDTH.leading);
    expect(openOffset('trailing')).toBe(-TRAY_WIDTH.trailing);
  });
});
