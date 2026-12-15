import type { Ctx } from '../layout';
import { NAV } from '../layout';
import { PageHeader } from '../ui';

export function NotFound({ ctx }: { ctx: Ctx }) {
  return (
    <div className="container container--narrow">
      <PageHeader eyebrow="404" title="Page not found">
        <p>
          Return to the <a href={ctx.href('')}>home page</a> or choose a section below.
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
