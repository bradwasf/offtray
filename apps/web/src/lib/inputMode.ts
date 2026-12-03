/**
 * The kind of pointer used last (`data-input` on the root: `touch` or
 * `mouse`). A touch screen keeps `:hover` on whatever was tapped, so hover-only
 * conveniences stay hidden right after a touch, and come back with a mouse or
 * trackpad (a tablet with a keyboard case). Feature detection, not the user agent.
 */
export function watchInputMode(): void {
  const root = document.documentElement;
  window.addEventListener(
    'pointerdown',
    (e) => {
      const mode = e.pointerType === 'mouse' ? 'mouse' : 'touch';
      if (root.dataset.input !== mode) root.dataset.input = mode;
    },
    { capture: true, passive: true },
  );
}
