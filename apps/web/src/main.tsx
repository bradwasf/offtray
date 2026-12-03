import '@offtray/ui/tokens.css';
import '@offtray/ui/primitives.css';
import './styles/base.css';
import './styles/layout.css';
import './styles/sidebar.css';
import './styles/list.css';
import './styles/reader.css';
import './styles/screens.css';
import './styles/touch.css';
import { createRoot } from 'react-dom/client';
import { App } from './app/App';
import { applyInitialAppearance } from './app/appearance';
import { watchInputMode } from './lib/inputMode';
import { watchVisualViewport } from './lib/viewport';
import { watchInstallState } from './pwa/install';
import { registerServiceWorker } from './pwa/register';

async function start(): Promise<void> {
  // The fake API is compiled in only when VITE_FAKE_API=1 at build time; this
  // whole branch, and the src/dev chunk it loads, is dropped from production.
  if (import.meta.env.VITE_FAKE_API === '1') {
    const [{ installFakeApi }, { setTransport }] = await Promise.all([
      import('./dev/fakeServer'),
      import('./api/transport'),
    ]);
    installFakeApi(setTransport);
  }
  applyInitialAppearance();
  watchInputMode();
  watchVisualViewport();
  watchInstallState();
  registerServiceWorker();
  const root = document.getElementById('root');
  if (root) createRoot(root).render(<App />);
}

void start();
