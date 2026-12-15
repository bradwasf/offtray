import { ArrowUpRight } from 'lucide-react';
import { providerName, supportedProviders } from '../../data/providers';
import type { Ctx } from '../layout';
import { Icon, PageHeader } from '../ui';

export function Providers({ ctx }: { ctx: Ctx }) {
  const { site } = ctx;
  return (
    <div className="container">
      <PageHeader eyebrow="Email accounts" title="Supported providers">
        <p>Choose your provider to see how to connect it to {site.identity.displayName}.</p>
      </PageHeader>
      <section id="matrix" aria-label="Supported providers">
        <ul className="provider-directory">
          {supportedProviders(site.providers).map((provider) => {
            const guide = provider.guide.find((node) => node.t === 'link');
            const name = providerName(provider);
            return (
              <li key={name}>
                {guide ? (
                  <a href={guide.href}>
                    {name}
                    <Icon icon={ArrowUpRight} size={19} />
                  </a>
                ) : (
                  name
                )}
              </li>
            );
          })}
        </ul>
      </section>
    </div>
  );
}
