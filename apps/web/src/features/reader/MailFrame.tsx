import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  buildFrameDocument,
  FRAME_SANDBOX,
  type FrameTheme,
  linkIndexFromHash,
  prepareMailHtml,
} from './frameDocument';

export interface FrameLinkEvent {
  href: string;
  text: string;
}

interface MailFrameProps {
  html: string;
  remoteImages: boolean;
  theme: FrameTheme;
  showQuotes: boolean;
  title: string;
  onLink: (link: FrameLinkEvent) => void;
  /** Key presses inside the frame (engines that deliver them) are forwarded so shortcuts keep working. */
  onFrameKey: (e: KeyboardEvent) => void;
  /** Where focus should return after a pointer click inside the message. */
  returnFocus: () => void;
}

const newNonce = () => Math.random().toString(36).slice(2, 10);

/**
 * Renders mail HTML inside a script-less sandboxed iframe. Nothing inside the
 * frame can run code. The parent observes it through layout only:
 * - height via ResizeObserver;
 * - link activation via `:target` sentinels (see `prepareMailHtml`), which
 *   works even where the engine refuses to run parent listeners in the frame.
 */
export function MailFrame({
  html,
  remoteImages,
  theme,
  showQuotes,
  title,
  onLink,
  onFrameKey,
  returnFocus,
}: MailFrameProps) {
  const ref = useRef<HTMLIFrameElement>(null);
  const [height, setHeight] = useState(80);
  const cb = useRef({ onLink, onFrameKey, returnFocus });
  cb.current = { onLink, onFrameKey, returnFocus };
  const roRef = useRef<ResizeObserver | null>(null);
  const showQuotesRef = useRef(showQuotes);
  showQuotesRef.current = showQuotes;

  const mail = useMemo(() => prepareMailHtml(html, newNonce()), [html]);
  const srcDoc = useMemo(
    () => buildFrameDocument({ mail, remoteImages, theme }),
    [mail, remoteImages, theme],
  );
  const idle = `about:srcdoc#offtray-${mail.nonce}-idle`;

  const measure = useCallback(() => {
    const doc = ref.current?.contentDocument;
    if (!doc?.documentElement) return;
    const h = Math.ceil(
      Math.max(
        doc.documentElement.getBoundingClientRect().height,
        doc.body ? doc.body.getBoundingClientRect().height : 0,
      ),
    );
    if (h > 0) setHeight(Math.min(h, 200_000));
  }, []);

  const checkLink = useCallback(() => {
    const win = ref.current?.contentWindow;
    if (!win) return;
    let hash: string;
    try {
      hash = win.location.hash;
    } catch {
      return;
    }
    const i = linkIndexFromHash(hash, mail.nonce);
    if (i === null) return;
    // Reset to an idle fragment that matches no element, so the same link can be activated again.
    win.location.replace(idle);
    const anchor = win.document.getElementById(
      `offtray-${mail.nonce}-${i}`,
    )?.previousElementSibling;
    cb.current.onLink({
      href: mail.links[i] ?? '',
      text: (anchor?.textContent ?? '').trim().slice(0, 300),
    });
  }, [mail, idle]);

  const onLoad = useCallback(() => {
    const frame = ref.current;
    const doc = frame?.contentDocument;
    if (!frame || !doc) return;
    doc.documentElement.classList.toggle('offtray-show-quotes', showQuotesRef.current);

    // Engines that do deliver events (Chromium) get extra safety and key forwarding.
    const block = (e: Event) => {
      const t = e.target as Element | null;
      if (t?.closest?.('form, button, input, select, textarea, label')) e.preventDefault();
    };
    doc.addEventListener('submit', (e) => e.preventDefault(), true);
    doc.addEventListener('click', block, true);
    doc.addEventListener('keydown', (e) => cb.current.onFrameKey(e), true);

    measure();
    roRef.current?.disconnect();
    if (typeof ResizeObserver !== 'undefined') {
      const ro = new ResizeObserver(() => {
        measure();
        checkLink();
      });
      ro.observe(doc.documentElement);
      if (doc.body) ro.observe(doc.body);
      doc.querySelectorAll(`.offtray-t-${mail.nonce}`).forEach((s) => ro.observe(s));
      ro.observe(frame);
      roRef.current = ro;
    }
  }, [measure, checkLink, mail.nonce]);

  useEffect(() => {
    const doc = ref.current?.contentDocument;
    if (!doc?.documentElement) return;
    doc.documentElement.classList.toggle('offtray-show-quotes', showQuotes);
    measure();
  }, [showQuotes, measure]);

  // A pointer click inside the frame moves focus into it, where app shortcuts
  // cannot be heard in every engine. Hand focus back once there is no text
  // selection to copy; keyboard users who Tab into the frame keep their focus.
  useEffect(() => {
    let lastTab = 0;
    let timer: ReturnType<typeof setInterval> | null = null;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Tab') lastTab = Date.now();
    };
    const stop = () => {
      if (timer) clearInterval(timer);
      timer = null;
    };
    const onBlur = () => {
      setTimeout(() => {
        const frame = ref.current;
        if (!frame || document.activeElement !== frame || Date.now() - lastTab < 400) return;
        stop();
        timer = setInterval(() => {
          if (document.activeElement !== frame) return stop();
          const sel = frame.contentWindow?.getSelection();
          if (!sel || sel.isCollapsed) {
            stop();
            cb.current.returnFocus();
          }
        }, 150);
      }, 0);
    };
    window.addEventListener('keydown', onKey, true);
    window.addEventListener('blur', onBlur);
    return () => {
      stop();
      window.removeEventListener('keydown', onKey, true);
      window.removeEventListener('blur', onBlur);
    };
  }, []);

  useEffect(() => () => roRef.current?.disconnect(), []);

  return (
    <iframe
      ref={ref}
      className={`mail-frame mail-frame--${theme.surface}`}
      title={title}
      sandbox={FRAME_SANDBOX}
      referrerPolicy="no-referrer"
      srcDoc={srcDoc}
      onLoad={onLoad}
      style={{ height }}
      data-testid="mail-frame"
    />
  );
}
