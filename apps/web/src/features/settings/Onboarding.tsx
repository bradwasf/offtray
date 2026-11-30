import './settings.css';
import { Banner, Spinner } from '@offtray/ui';
import { useQueryClient } from '@tanstack/react-query';
import { FlaskConical, Mail } from 'lucide-react';
import { useState } from 'react';
import { call, errorMessage } from '../../api/client';
import { Pickers } from '../overlays/Pickers';
import { Toasts } from '../overlays/Toasts';
import { AddAccount } from './AddAccount';

/** First run: no accounts yet. Two honest choices, nothing pre-selected. */
export default function Onboarding() {
  const qc = useQueryClient();
  const [mode, setMode] = useState<'choose' | 'add'>('choose');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const demo = async () => {
    setBusy(true);
    setError(null);
    try {
      await call('createAccount', {
        body: { provider: 'mock', displayName: 'Demo', dataset: 'demo' },
      });
      await qc.invalidateQueries();
    } catch (e) {
      setError(errorMessage(e));
      setBusy(false);
    }
  };

  return (
    <main className="onboarding">
      <div className="pane-header onboarding__drag" />
      <div className="onboarding__inner">
        <h1 className="onboarding__title">Welcome to {__APP_NAME__}</h1>
        <p className="onboarding__lead">
          Your mail stays with your providers. This app keeps an encrypted copy on your own computer
          and talks to nobody else.
        </p>
        {mode === 'choose' ? (
          <div className="onboarding__choices">
            <button type="button" className="choice" onClick={() => setMode('add')}>
              <Mail aria-hidden="true" />
              <span className="choice__title">Add an account</span>
              <span className="choice__body">
                Connect an IMAP/SMTP mailbox with an app password.
              </span>
            </button>
            <button type="button" className="choice" onClick={() => void demo()} disabled={busy}>
              {busy ? <Spinner size={18} /> : <FlaskConical aria-hidden="true" />}
              <span className="choice__title">Explore with demo data</span>
              <span className="choice__body">
                Synthetic mail to try everything. Remove it any time.
              </span>
            </button>
          </div>
        ) : (
          <div className="onboarding__form">
            <AddAccount
              onDone={() => void qc.invalidateQueries()}
              onCancel={() => setMode('choose')}
            />
          </div>
        )}
        {error ? <Banner tone="danger">{error}</Banner> : null}
        {mode === 'choose' ? (
          <p className="onboarding__fine">Nothing connects anywhere until you add an account.</p>
        ) : null}
      </div>
      <Toasts />
      <Pickers />
    </main>
  );
}
