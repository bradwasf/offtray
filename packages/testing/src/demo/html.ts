/**
 * HTML layouts for commercial mail in the demo inbox: a rich product
 * newsletter (with remote images, click-tracking links and a tracking pixel,
 * so the app can demonstrate blocking), receipts and service notifications.
 * Every host is under a reserved `.example` domain.
 */

const esc = (s: string) =>
  s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');

export interface NewsletterSection {
  heading: string;
  body: string;
  image?: { src: string; alt: string };
  cta?: { label: string; href: string };
}

export interface NewsletterSpec {
  brand: string;
  accent: string;
  preheader: string;
  title: string;
  intro: string;
  hero: { src: string; alt: string };
  sections: NewsletterSection[];
  footer: string;
  unsubscribeHref: string;
  trackingPixel: string;
}

export function newsletterHtml(n: NewsletterSpec): string {
  const sections = n.sections
    .map(
      (s) => `
        <tr><td style="padding:24px 32px 8px 32px">
          ${
            s.image
              ? `<img src="${esc(s.image.src)}" alt="${esc(s.image.alt)}" width="536" style="display:block;width:100%;max-width:536px;border-radius:6px;margin-bottom:16px">`
              : ''
          }
          <h2 style="margin:0 0 8px 0;font-size:19px;color:#1d2433">${esc(s.heading)}</h2>
          <p style="margin:0 0 12px 0;font-size:15px;line-height:1.6;color:#3b4252">${esc(s.body)}</p>
          ${
            s.cta
              ? `<a href="${esc(s.cta.href)}" style="display:inline-block;background:${n.accent};color:#ffffff;text-decoration:none;padding:10px 18px;border-radius:5px;font-size:14px">${esc(s.cta.label)}</a>`
              : ''
          }
        </td></tr>`,
    )
    .join('');
  return `<!doctype html>
<html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width"><title>${esc(n.title)}</title></head>
<body style="margin:0;padding:0;background:#f3f1ec">
<div style="display:none;max-height:0;overflow:hidden">${esc(n.preheader)}</div>
<table role="presentation" width="100%" cellpadding="0" cellspacing="0" style="background:#f3f1ec"><tr><td align="center" style="padding:24px 12px">
  <table role="presentation" width="600" cellpadding="0" cellspacing="0" style="max-width:600px;background:#ffffff;border-radius:8px;font-family:Helvetica,Arial,sans-serif">
    <tr><td style="padding:20px 32px;border-bottom:3px solid ${n.accent}">
      <span style="font-size:20px;font-weight:bold;letter-spacing:.5px;color:${n.accent}">${esc(n.brand)}</span>
    </td></tr>
    <tr><td><img src="${esc(n.hero.src)}" alt="${esc(n.hero.alt)}" width="600" style="display:block;width:100%;max-width:600px"></td></tr>
    <tr><td style="padding:28px 32px 4px 32px">
      <h1 style="margin:0 0 12px 0;font-size:26px;line-height:1.25;color:#1d2433">${esc(n.title)}</h1>
      <p style="margin:0;font-size:16px;line-height:1.6;color:#3b4252">${esc(n.intro)}</p>
    </td></tr>${sections}
    <tr><td style="padding:28px 32px;font-size:12px;line-height:1.5;color:#7b8190;border-top:1px solid #ece9e2">
      ${esc(n.footer)}<br>
      <a href="${esc(n.unsubscribeHref)}" style="color:#7b8190">Unsubscribe</a> &middot; <a href="${esc(n.unsubscribeHref)}" style="color:#7b8190">Email preferences</a>
    </td></tr>
  </table>
</td></tr></table>
<img src="${esc(n.trackingPixel)}" width="1" height="1" alt="" style="display:block;border:0;width:1px;height:1px">
</body></html>`;
}

export function newsletterText(n: NewsletterSpec): string {
  const parts = [n.title, '', n.intro, ''];
  for (const s of n.sections) {
    parts.push(s.heading, s.body);
    if (s.cta) parts.push(`${s.cta.label}: ${s.cta.href}`);
    parts.push('');
  }
  parts.push(n.footer, `Unsubscribe: ${n.unsubscribeHref}`);
  return parts.join('\n');
}

export interface ReceiptLine {
  item: string;
  qty: number;
  price: number;
}

export interface ReceiptSpec {
  brand: string;
  accent: string;
  heading: string;
  reference: string;
  lines: ReceiptLine[];
  shipping?: number;
  currency: string;
  note: string;
  footer: string;
}

export const money = (v: number, currency: string) => `${currency}${v.toFixed(2)}`;

export function receiptTotal(r: ReceiptSpec): number {
  return r.lines.reduce((s, l) => s + l.qty * l.price, 0) + (r.shipping ?? 0);
}

export function receiptHtml(r: ReceiptSpec): string {
  const rows = r.lines
    .map(
      (l) =>
        `<tr><td style="padding:6px 0">${esc(l.item)}${l.qty > 1 ? ` &times; ${l.qty}` : ''}</td><td align="right" style="padding:6px 0">${money(l.qty * l.price, r.currency)}</td></tr>`,
    )
    .join('');
  const ship =
    r.shipping !== undefined
      ? `<tr><td style="padding:6px 0;color:#6b7280">Shipping</td><td align="right" style="padding:6px 0;color:#6b7280">${money(r.shipping, r.currency)}</td></tr>`
      : '';
  return `<!doctype html><html><head><meta charset="utf-8"></head>
<body style="margin:0;background:#f6f7f9;font-family:Helvetica,Arial,sans-serif;color:#1f2937">
<table role="presentation" width="100%" cellpadding="0" cellspacing="0"><tr><td align="center" style="padding:24px 12px">
<table role="presentation" width="560" cellpadding="0" cellspacing="0" style="max-width:560px;background:#ffffff;border-radius:8px;padding:28px">
<tr><td style="font-size:18px;font-weight:bold;color:${r.accent};padding-bottom:16px">${esc(r.brand)}</td></tr>
<tr><td style="font-size:22px;font-weight:bold;padding-bottom:6px">${esc(r.heading)}</td></tr>
<tr><td style="font-size:13px;color:#6b7280;padding-bottom:18px">Reference ${esc(r.reference)}</td></tr>
<tr><td><table width="100%" cellpadding="0" cellspacing="0" style="font-size:14px;border-top:1px solid #e5e7eb;border-bottom:1px solid #e5e7eb">${rows}${ship}
<tr><td style="padding:10px 0;font-weight:bold">Total</td><td align="right" style="padding:10px 0;font-weight:bold">${money(receiptTotal(r), r.currency)}</td></tr></table></td></tr>
<tr><td style="font-size:14px;line-height:1.6;padding-top:18px">${esc(r.note)}</td></tr>
<tr><td style="font-size:12px;color:#9ca3af;padding-top:22px">${esc(r.footer)}</td></tr>
</table></td></tr></table></body></html>`;
}

export function receiptText(r: ReceiptSpec): string {
  const lines = r.lines.map(
    (l) => `  ${l.item}${l.qty > 1 ? ` x ${l.qty}` : ''}  ${money(l.qty * l.price, r.currency)}`,
  );
  if (r.shipping !== undefined) lines.push(`  Shipping  ${money(r.shipping, r.currency)}`);
  return [
    r.heading,
    `Reference ${r.reference}`,
    '',
    ...lines,
    `  Total  ${money(receiptTotal(r), r.currency)}`,
    '',
    r.note,
    '',
    r.footer,
  ].join('\n');
}

/** A plain, well-structured service notification (security alerts, statements, reminders). */
export function noticeHtml(spec: {
  brand: string;
  accent: string;
  heading: string;
  paragraphs: string[];
  details?: Array<[string, string]>;
  action?: { label: string; href: string };
  footer: string;
}): string {
  const details = spec.details?.length
    ? `<table cellpadding="0" cellspacing="0" style="font-size:14px;margin:12px 0 16px 0">${spec.details
        .map(
          ([k, v]) =>
            `<tr><td style="color:#6b7280;padding:3px 16px 3px 0">${esc(k)}</td><td style="padding:3px 0">${esc(v)}</td></tr>`,
        )
        .join('')}</table>`
    : '';
  const action = spec.action
    ? `<p><a href="${esc(spec.action.href)}" style="display:inline-block;background:${spec.accent};color:#fff;text-decoration:none;padding:10px 18px;border-radius:5px">${esc(spec.action.label)}</a></p>`
    : '';
  return `<!doctype html><html><head><meta charset="utf-8"></head>
<body style="margin:0;background:#f7f7f8;font-family:Helvetica,Arial,sans-serif;color:#1f2937">
<table role="presentation" width="100%" cellpadding="0" cellspacing="0"><tr><td align="center" style="padding:24px 12px">
<table role="presentation" width="540" cellpadding="0" cellspacing="0" style="max-width:540px;background:#fff;border-radius:8px"><tr><td style="padding:28px">
<div style="font-weight:bold;color:${spec.accent};margin-bottom:14px">${esc(spec.brand)}</div>
<h1 style="font-size:20px;margin:0 0 12px 0">${esc(spec.heading)}</h1>
${spec.paragraphs.map((p) => `<p style="font-size:14px;line-height:1.6;margin:0 0 12px 0">${esc(p)}</p>`).join('\n')}
${details}${action}
<p style="font-size:12px;color:#9ca3af;margin-top:22px">${esc(spec.footer)}</p>
</td></tr></table></td></tr></table></body></html>`;
}
