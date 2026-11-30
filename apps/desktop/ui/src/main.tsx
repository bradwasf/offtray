import '@offtray/ui/tokens.css';
import '@offtray/ui/primitives.css';
import './styles.css';
import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { type Backend, tauriBackend } from './api';
import { App } from './App';
import { BackendContext } from './components';

async function pickBackend(): Promise<Backend> {
  // Outside the app (vite dev, screenshots) there is no Tauri IPC: use the
  // in-memory mock. It is only bundled when VITE_DESKTOP_MOCK=1.
  if (import.meta.env.VITE_DESKTOP_MOCK === '1') {
    const { createMockBackend } = await import('./mock');
    const params = new URLSearchParams(window.location.search);
    const theme = params.get('theme');
    if (theme === 'light' || theme === 'dark') document.documentElement.dataset.theme = theme;
    return createMockBackend(
      (params.get('scenario') ?? 'welcome') as Parameters<typeof createMockBackend>[0],
    );
  }
  return tauriBackend;
}

const root = document.getElementById('root');
if (root) {
  void pickBackend().then((backend) => {
    createRoot(root).render(
      <StrictMode>
        <BackendContext.Provider value={backend}>
          <App />
        </BackendContext.Provider>
      </StrictMode>,
    );
  });
}
