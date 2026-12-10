import type { Ctx } from '../layout';
import { NAV } from '../layout';
import { PageHeader } from '../ui';

export function NotFound({ ctx }: { ctx: Ctx }) {
  return (
    <div className="container container--narrow">
      <PageHeader eyebrow="404" title="This page does not exist">
        <p>
          The address may be mistyped, or the page may have moved. Try the{' '}
          <a href={ctx.href('')}>home page</a> or one of these:
        </p>
      </PageHeader>
      <ul className="link-list">
        {NAV.map((item) => (
          <li key={item.path}>
            <a href={ctx.href(item.path)}>{item.label}</a>
          </li>
        ))}
      </ul>
    </div>
  );
}
