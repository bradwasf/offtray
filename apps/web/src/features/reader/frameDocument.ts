/**
 * Builds the `srcdoc` for the sandboxed mail frame.
 *
 * Isolation layers owned by the client (the server sanitizer is a separate,
 * independent layer and is NOT relied upon here):
 * 1. `<iframe sandbox="allow-same-origin">`: no scripts, forms, popups, top
 *    navigation, modals or downloads. `allow-same-origin` exists only so the
 *    parent can measure height and intercept link clicks; without
 *    `allow-scripts` nothing in the frame can use that origin.
 * 2. A CSP `<meta>` as the very first element of the document: no network
 *    except `data:` images (plus `https:` images after an explicit, per-message
 *    "Load images"), inline styles only, no fonts, no form targets, no base.
 * 3. A parent-side click/submit interceptor that only ever opens http(s) or
 *    mailto targets, after showing the real destination.
 */

import { safeExternalUrl } from '../../lib/shell';

export const FRAME_SANDBOX = 'allow-same-origin';

export function frameCsp(remoteImages: boolean): string {
  return [
    "default-src 'none'",
    `img-src data:${remoteImages ? ' https:' : ''}`,
    "style-src 'unsafe-inline'",
    "font-src 'none'",
    "form-action 'none'",
    "base-uri 'none'",
  ].join('; ');
}

export interface FrameTheme {
  /** `paper`: the message keeps its own light surface. `theme`: app colours. */
  surface: 'paper' | 'theme';
  text: string;
  muted: string;
  link: string;
  border: string;
  quoteBar: string;
  fontFamily: string;
  colorScheme: 'light' | 'dark';
}

/**
 * Dark-mode rule for HTML mail (documented in the README):
 * HTML that sets any colour or background of its own (CSS `color`,
 * `background`, `background-color`, or the legacy `bgcolor`/`color`
 * attributes, or `<font color>`) is designed for a light page and is shown on
 * a light "paper" surface in every theme, never inverted. HTML without any
 * explicit colours is rendered in the app's own text colours on the app
 * background. Plain-text mail always uses the app colours.
 */
export function hasExplicitColors(html: string): boolean {
  return /(?:^|[\s;"'{])(?:background(?:-color)?|color)\s*:|\s(?:bgcolor|color|text|link)\s*=|<body[^>]*\sbackground\s*=/i.test(
    html,
  );
}

const PAPER: Omit<FrameTheme, 'surface' | 'fontFamily'> = {
  text: '#1d1f23',
  muted: '#5c626d',
  link: '#1f5fbf',
  border: '#d9dce2',
  quoteBar: '#c9ccd3',
  colorScheme: 'light',
};

export function paperTheme(fontFamily: string): FrameTheme {
  return { ...PAPER, surface: 'paper', fontFamily };
}

/** Escapes text for use inside a CSS declaration value we generate ourselves. */
const cssValue = (v: string) => v.replace(/[<>{}\\;]/g, '');

function baseStyles(t: FrameTheme): string {
  const bg = t.surface === 'paper' ? '#ffffff' : 'transparent';
  return `
html{color-scheme:${t.colorScheme};-webkit-text-size-adjust:100%;overflow-x:auto;overflow-y:hidden}
body{margin:0;padding:${t.surface === 'paper' ? '16px' : '0'};background:${bg};color:${cssValue(t.text)};font:14px/1.55 ${cssValue(t.fontFamily)};overflow-wrap:anywhere;word-break:normal}
img,video{max-width:100%;height:auto}
table{max-width:100%}
pre{white-space:pre-wrap}
a{color:${cssValue(t.link)}}
hr{border:0;border-top:1px solid ${cssValue(t.border)}}
blockquote{margin:8px 0;padding:0 0 0 12px;border-left:2px solid ${cssValue(t.quoteBar)};color:${cssValue(t.muted)}}
[data-offtray-quote]{display:none}
html.offtray-show-quotes [data-offtray-quote]{display:block}
`;
}

export interface PreparedMail {
  head: string;
  bodyAttributes: string;
  body: string;
  /** Original hrefs, indexed by the number in the rewritten fragment. */
  links: string[];
  nonce: string;
}

const LINK_SELECTOR = 'a[href], area[href], a[*|href]';

/**
 * Inert pre-pass in the parent document (DOMParser documents never run script
 * or load resources). It rewrites every link to a same-document fragment
 * `about:srcdoc#offtray-<nonce>-<i>` so that activating it cannot navigate
 * anything, and places a sentinel next to it whose `:target` state the parent
 * observes. This is how link clicks are intercepted in engines (WebKit) that do
 * not run parent listeners inside a script-less sandbox. The real destination
 * is kept in the parent and exposed as the link's tooltip.
 *
 * It deliberately does not strip scripts, handlers, images, styles, forms or
 * frames: those are contained by the sandbox and CSP, and the isolation suite
 * proves it without help from this pass or from the server sanitizer.
 */
export function prepareMailHtml(html: string, nonce: string): PreparedMail {
  const doc = new DOMParser().parseFromString(html, 'text/html');
  const links: string[] = [];
  const XLINK = 'http://www.w3.org/1999/xlink';
  doc.querySelectorAll(LINK_SELECTOR).forEach((el) => {
    const href = el.getAttribute('href') ?? el.getAttributeNS(XLINK, 'href') ?? '';
    const i = links.length;
    links.push(href);
    const fragment = `about:srcdoc#offtray-${nonce}-${i}`;
    if (el.hasAttribute('href')) el.setAttribute('href', fragment);
    if (el.hasAttributeNS(XLINK, 'href')) el.setAttributeNS(XLINK, 'xlink:href', fragment);
    for (const a of ['target', 'ping', 'download', 'rel', 'referrerpolicy']) el.removeAttribute(a);
    // The native tooltip shows the real destination (or that the link is blocked).
    el.setAttribute(
      'title',
      safeExternalUrl(href) ? href.slice(0, 2048) : 'Blocked: not a web or email address',
    );
    const sentinel = doc.createElement('span');
    sentinel.id = `offtray-${nonce}-${i}`;
    sentinel.className = `offtray-t-${nonce}`;
    el.after(sentinel);
  });
  const bodyAttributes = [...doc.body.attributes]
    .map((a) => ` ${a.name}="${a.value.replace(/&/g, '&amp;').replace(/"/g, '&quot;')}"`)
    .join('');
  return { head: doc.head.innerHTML, bodyAttributes, body: doc.body.innerHTML, links, nonce };
}

export interface BuildFrameOptions {
  mail: PreparedMail;
  remoteImages: boolean;
  theme: FrameTheme;
  showQuotes?: boolean;
}

/**
 * Wraps message HTML in a document whose first element is the CSP meta. Our
 * base styles come before the message's own so the message wins where it has
 * opinions. Additional CSP metas in the mail can only add restrictions.
 */
export function buildFrameDocument({
  mail,
  remoteImages,
  theme,
  showQuotes,
}: BuildFrameOptions): string {
  const n = mail.nonce;
  const sentinelCss = `.offtray-t-${n}{display:none!important}.offtray-t-${n}:target{display:inline-block!important;width:1px!important;height:1px!important;margin:0 -1px 0 0!important;padding:0!important;border:0!important;vertical-align:top!important;visibility:hidden!important}`;
  return (
    `<!doctype html><html${showQuotes ? ' class="offtray-show-quotes"' : ''}><head>` +
    `<meta http-equiv="Content-Security-Policy" content="${frameCsp(remoteImages)}">` +
    '<meta http-equiv="x-dns-prefetch-control" content="off">' +
    '<meta name="referrer" content="no-referrer">' +
    `<style>${baseStyles(theme)}${sentinelCss}</style>` +
    `${mail.head}</head><body${mail.bodyAttributes}>${mail.body}</body></html>`
  );
}

/** Index of the link whose fragment is active, or null. */
export function linkIndexFromHash(hash: string, nonce: string): number | null {
  const m = new RegExp(`^#offtray-${nonce}-(\\d+)$`).exec(hash);
  return m?.[1] ? Number(m[1]) : null;
}

export function containsQuotes(html: string): boolean {
  return /\sdata-offtray-quote\b/i.test(html);
}
