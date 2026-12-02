// Small presentational pieces shared by the pages. Rendered to static HTML at
// build time; nothing here runs in the browser.
import { ArrowUpRight, type LucideIcon } from 'lucide-react';
import type { ReactNode } from 'react';
import type { Inline } from '../data/markdown';
import type { Status } from '../data/providers';
import { statusLabel } from '../data/providers';
import { SHOTS, type ShotKey, pngSize, shotFile, variantFile, variantWidths } from './shots';

/** Decorative icon: hidden from assistive technology, never focusable. */
export function Icon({ icon: I, size = 18 }: { icon: LucideIcon; size?: number }) {
  return <I aria-hidden="true" focusable="false" size={size} strokeWidth={1.75} className="icon" />;
}

/** Renders parsed Markdown inline nodes; text is escaped by React. */
export function Md({ nodes }: { nodes: readonly Inline[] }) {
  return (
    <>
      {nodes.map((n, i) => {
        switch (n.t) {
          case 'text':
            return n.v;
          case 'code':
            return <code key={i}>{n.v}</code>;
          case 'strong':
            return (
              <strong key={i}>
                <Md nodes={n.c} />
              </strong>
            );
          case 'em':
            return (
              <em key={i}>
                <Md nodes={n.c} />
              </em>
            );
          case 'link':
            return (
              <a key={i} href={n.href}>
                <Md nodes={n.c} />
              </a>
            );
        }
      })}
    </>
  );
}

/** A link to another site (GitHub). Same tab; the arrow marks it as leaving the site. */
export function Out({
  href,
  children,
  className,
}: {
  href: string;
  children: ReactNode;
  className?: string;
}) {
  return (
    <a href={href} className={className ? `out ${className}` : 'out'}>
      {children}
      <ArrowUpRight
        aria-hidden="true"
        focusable="false"
        size={14}
        strokeWidth={2}
        className="out__icon"
      />
    </a>
  );
}

const STATUS_TONE: Record<Status, string> = {
  'live-tested': 'success',
  'fixture-tested': 'accent',
  implemented: 'warning',
  planned: 'neutral',
  'not-supported': 'neutral',
};

export function StatusBadge({ status }: { status: Status }) {
  return <span className={`badge badge--${STATUS_TONE[status]}`}>{statusLabel(status)}</span>;
}

export type CalloutTone = 'info' | 'warning';

export function Callout({
  icon,
  tone = 'info',
  title,
  children,
}: {
  icon: LucideIcon;
  tone?: CalloutTone;
  title: string;
  children: ReactNode;
}) {
  return (
    <div className={`callout callout--${tone}`} role="note">
      <Icon icon={icon} size={20} />
      <div>
        <p className="callout__title">{title}</p>
        {children}
      </div>
    </div>
  );
}

const SIZES =
  '(min-width: 1180px) 1080px, (min-width: 720px) calc(100vw - 96px), calc(100vw - 32px)';

/**
 * A screenshot with responsive variants. When it exists in both themes, both
 * are in the page and CSS shows the one matching the page's theme; lazy
 * loading means the hidden one is never downloaded.
 */
export function Screenshot({
  shot,
  caption,
  sizes = SIZES,
  className,
}: {
  shot: ShotKey;
  caption?: ReactNode;
  sizes?: string;
  className?: string;
}) {
  const s = SHOTS[shot];
  const both = s.themes.length > 1;
  return (
    <figure className={className ? `shot ${className}` : 'shot'}>
      <div className="shot__frame">
        {s.themes.map((theme) => {
          const original = shotFile(s.name, theme);
          const { width, height } = pngSize(original);
          const srcset = [
            ...variantWidths(width).map((w) => `/shots/${variantFile(s.name, theme, w)} ${w}w`),
            `/shots/${original} ${width}w`,
          ].join(', ');
          const fallback = variantWidths(width).at(-1);
          return (
            <img
              key={theme}
              className={both ? `shot__img shot__img--${theme}` : 'shot__img'}
              src={`/shots/${fallback ? variantFile(s.name, theme, fallback) : original}`}
              srcSet={srcset}
              sizes={sizes}
              width={width}
              height={height}
              alt={s.alt}
              loading="lazy"
              decoding="async"
            />
          );
        })}
      </div>
      {caption ? <figcaption>{caption}</figcaption> : null}
    </figure>
  );
}

export function PageHeader({
  eyebrow,
  title,
  children,
}: {
  eyebrow?: string;
  title: string;
  children?: ReactNode;
}) {
  return (
    <header className="page-header">
      {eyebrow ? <p className="eyebrow">{eyebrow}</p> : null}
      <h1>{title}</h1>
      {children ? <div className="lede">{children}</div> : null}
    </header>
  );
}

export function Card({
  icon,
  title,
  children,
}: {
  icon?: LucideIcon;
  title: ReactNode;
  children: ReactNode;
}) {
  return (
    <div className="card">
      {icon ? (
        <span className="card__icon">
          <Icon icon={icon} size={18} />
        </span>
      ) : null}
      <h3 className="card__title">{title}</h3>
      <div className="card__body">{children}</div>
    </div>
  );
}

/**
 * A table from parsed Markdown cells. Wide tables scroll inside a focusable,
 * labelled region instead of widening the page.
 */
export function DataTable({
  label,
  headers,
  rows,
  rowHeaders = true,
}: {
  label: string;
  headers: readonly ReactNode[];
  rows: readonly (readonly ReactNode[])[];
  rowHeaders?: boolean;
}) {
  return (
    <div className="table-wrap" role="region" aria-label={label} tabIndex={0}>
      <table>
        <thead>
          <tr>
            {headers.map((h, i) => (
              <th key={i} scope="col">
                {h}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((row, r) => (
            <tr key={r}>
              {row.map((cell, c) =>
                c === 0 && rowHeaders ? (
                  <th key={c} scope="row">
                    {cell}
                  </th>
                ) : (
                  <td key={c}>{cell}</td>
                ),
              )}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
