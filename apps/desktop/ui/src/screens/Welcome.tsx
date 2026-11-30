import { Compass, Laptop, Server } from 'lucide-react';
import { ChoiceCard, Mark } from '../components';
import type { Route, SetupState } from '../types';

export function Welcome({ state, go }: { state: SetupState; go: (r: Route) => void }) {
  const hasLocal = state.connections.some((c) => c.kind === 'local');
  return (
    <main className="page welcome" aria-labelledby="welcome-title">
      <div className="welcome__brand">
        <Mark size={56} />
        <h1 id="welcome-title" className="welcome__title" tabIndex={-1}>
          {state.identity.name}
        </h1>
      </div>
      <p className="welcome__lead">
        Your mail stays with your providers: Gmail, iCloud, Outlook or any IMAP host.{' '}
        {state.identity.name} is a private client that runs on hardware you control.
      </p>

      <h2 className="eyebrow" id="where">
        Where does your {state.identity.name} server run?
      </h2>
      <div className="choices" role="group" aria-labelledby="where">
        {!hasLocal ? (
          <ChoiceCard
            icon={<Laptop size={20} />}
            title="On this Mac"
            description="The simplest start. Syncs while this Mac is on; your data stays here, encrypted."
            onSelect={() => go('local')}
          />
        ) : null}
        <ChoiceCard
          icon={<Server size={20} />}
          title="On a server I host"
          description="Connect to your always-on server, over Tailscale or your own HTTPS address."
          onSelect={() => go('remote')}
        />
        <ChoiceCard
          icon={<Compass size={20} />}
          title="I don't have a server yet"
          description="A short guide to your options. Nothing is set up until you choose."
          onSelect={() => go('guide')}
        />
      </div>

      <p className="footnote">
        No account with us, no cloud relay, no tracking. Version {state.identity.version}
        {state.identity.developmentBuild ? (
          <>
            {' · '}
            <span className="tag tag--warn">Local development build</span>
          </>
        ) : null}
      </p>
    </main>
  );
}
