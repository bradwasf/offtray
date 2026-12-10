/**
 * The on-screen keyboard. Safari keeps the layout viewport when the keyboard
 * opens and only shrinks the visual viewport, so fixed controls at the bottom
 * (the composer's Send bar) would end up under the keyboard. This publishes
 * how much of the layout viewport the keyboard covers as `--keyboard-inset`
 * (and `data-keyboard="open"`) on the root. Chromium shrinks the layout
 * itself (`interactive-widget=resizes-content`), so the inset stays 0 there.
 */

/** Smaller differences are browser toolbars, not a keyboard. */
export const KEYBOARD_MIN_PX = 120;

export interface ViewportLike {
  height: number;
  offsetTop: number;
  scale: number;
}

/** Pure: the keyboard's overlap with the layout viewport, in CSS pixels (0 when zoomed or none). */
export function keyboardInset(innerHeight: number, vv: ViewportLike | null | undefined): number {
  if (!vv || Math.abs(vv.scale - 1) > 0.01) return 0;
  const covered = Math.round(innerHeight - vv.height - vv.offsetTop);
  return covered >= KEYBOARD_MIN_PX ? covered : 0;
}

export function watchVisualViewport(): void {
  const vv = window.visualViewport;
  if (!vv) return;
  const root = document.documentElement;
  let frame = 0;
  const update = () => {
    frame = 0;
    const inset = keyboardInset(window.innerHeight, vv);
    root.style.setProperty('--keyboard-inset', `${inset}px`);
    if (inset > 0) root.dataset.keyboard = 'open';
    else delete root.dataset.keyboard;
  };
  const schedule = () => {
    if (!frame) frame = requestAnimationFrame(update);
  };
  vv.addEventListener('resize', schedule);
  vv.addEventListener('scroll', schedule);
  update();
}
