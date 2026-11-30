import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { Backend } from '../src/api';
import { App, initialRoute } from '../src/App';
import { BackendContext } from '../src/components';
import { createMockBackend, simulateCheck, type Scenario } from '../src/mock';
import { errorTitle } from '../src/screens/RemoteSetup';
import { uptime } from '../src/screens/SettingsScreen';

function mount(scenario: Scenario, overrides: Partial<Backend> = {}) {
  const backend = { ...createMockBackend(scenario, { latency: 0 }), ...overrides };
  render(
    <BackendContext.Provider value={backend}>
      <App />
    </BackendContext.Provider>,
  );
  return backend;
}

describe('routing', () => {
  it('starts with the welcome screen when nothing is set up', async () => {
    mount('welcome');
    expect(await screen.findByRole('heading', { level: 1, name: 'Offtray' })).toBeTruthy();
    const group = screen.getByRole('group', { name: /Where does your Offtray server run/ });
    expect(
      within(group)
        .getAllByRole('button')
        .map((b) => b.textContent),
    ).toEqual([
      expect.stringContaining('On this Mac'),
      expect.stringContaining('On a server I host'),
      expect.stringContaining("I don't have a server yet"),
    ]);
  });

  it('picks the first screen from the state', async () => {
    const backend = createMockBackend('starting');
    const s = await backend.state();
    expect(initialRoute({ ...s, route: null })).toBe('status');
    expect(initialRoute({ ...s, route: 'settings' })).toBe('settings');
    expect(initialRoute({ ...s, route: 'nonsense', connections: [] })).toBe('welcome');
  });
});

describe('connect to a server I host', () => {
  it('shows a specific error, then the server facts, then saves', async () => {
    const addRemote = vi.fn(() => Promise.resolve());
    mount('welcome', { addRemote });
    fireEvent.click(await screen.findByRole('button', { name: /On a server I host/ }));
    const field = screen.getByLabelText('Server address');
    fireEvent.change(field, { target: { value: 'https://expired.example.com' } });
    fireEvent.click(screen.getByRole('button', { name: 'Check server' }));
    const alert = await screen.findByRole('alert');
    expect(alert.textContent).toContain('Certificate problem');
    expect(alert.textContent).toContain('never connects with an invalid certificate');

    fireEvent.change(field, { target: { value: 'new.example.com' } });
    fireEvent.click(screen.getByRole('button', { name: 'Check server' }));
    const found = await screen.findByText('Offtray server found');
    const card = found.closest('.found') as HTMLElement;
    expect(within(card).getByText(/setup code from the server/)).toBeTruthy();
    expect(within(card).getByText('Setup code')).toBeTruthy();
    expect(within(card).queryByText('Passkey')).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: 'Save and open' }));
    await waitFor(() =>
      expect(addRemote).toHaveBeenCalledWith('https://new.example.com', 'new.example.com'),
    );
  });

  it('maps every error kind to a title', () => {
    for (const kind of [
      'address',
      'unreachable',
      'timeout',
      'certificate',
      'tls',
      'redirected',
      'not_offtray',
      'incompatible_version',
    ]) {
      expect(errorTitle(kind)).not.toBe('Could not check the server');
    }
    expect(errorTitle('something-new')).toBe('Could not check the server');
  });

  it('simulated checks cover the error states', () => {
    const kind = (a: string) => {
      const r = simulateCheck(a);
      return 'kind' in r ? r.kind : 'ok';
    };
    expect(kind('')).toBe('address');
    expect(kind('http://mail.example.com')).toBe('address');
    expect(kind('http://localhost:8080')).toBe('ok');
    expect(kind('unreachable.example.com')).toBe('unreachable');
    expect(kind('notofftray.example.com')).toBe('not_offtray');
    expect(kind('old.example.com')).toBe('incompatible_version');
  });
});

describe('removing the local server', () => {
  it('keeps the data by default and asks separately before deleting it', async () => {
    const remove = vi.fn(() => Promise.resolve());
    mount('servers', { remove });
    fireEvent.click(await screen.findByRole('button', { name: 'Remove This Mac' }));
    fireEvent.click(screen.getByRole('button', { name: 'Stop and remove…' }));
    const keep = screen.getByRole('dialog');
    expect(keep.textContent).toContain('Keep the encrypted data?');
    // The default (focused) action keeps the data.
    expect(document.activeElement?.textContent).toBe('Keep data and remove');
    fireEvent.click(within(keep).getByRole('button', { name: 'Delete data…' }));
    const danger = screen.getByRole('dialog');
    expect(danger.textContent).toContain('cannot be undone');
    expect(document.activeElement?.textContent).toBe('Cancel');
    fireEvent.click(within(danger).getByRole('button', { name: 'Delete permanently' }));
    await waitFor(() => expect(remove).toHaveBeenCalledWith('local', true));
  });

  it('removing a remote server deletes only local connection data', async () => {
    const remove = vi.fn(() => Promise.resolve());
    mount('servers', { remove });
    fireEvent.click(await screen.findByRole('button', { name: 'Remove Home server' }));
    const d = screen.getByRole('dialog');
    expect(d.textContent).toContain('The server and your mail are not touched');
    fireEvent.click(within(d).getByRole('button', { name: 'Remove' }));
    await waitFor(() => expect(remove).toHaveBeenCalledWith('home', false));
  });

  it('Escape closes a dialog without removing', async () => {
    const remove = vi.fn(() => Promise.resolve());
    mount('servers', { remove });
    fireEvent.click(await screen.findByRole('button', { name: 'Remove Home server' }));
    act(() => {
      fireEvent.keyDown(window, { key: 'Escape' });
    });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(remove).not.toHaveBeenCalled();
  });
});

describe('settings and status', () => {
  it('formats uptime', () => {
    const now = 10 * 86400_000;
    expect(uptime(null, now)).toBe('—');
    expect(uptime(now - 20_000, now)).toBe('less than a minute');
    expect(uptime(now - 5 * 60_000, now)).toBe('5 min');
    expect(uptime(now - (3 * 3600 + 12 * 60) * 1000, now)).toBe('3 h 12 min');
    expect(uptime(now - (2 * 86400 + 4 * 3600) * 1000, now)).toBe('2 d 4 h');
  });

  it('shows the server state and never toggles login items on its own', async () => {
    const setLoginItem = vi.fn(() => Promise.resolve('enabled' as const));
    mount('running', { setLoginItem });
    expect(await screen.findByRole('heading', { name: 'Settings' })).toBeTruthy();
    expect(screen.getByText('http://127.0.0.1:48123')).toBeTruthy();
    expect(setLoginItem).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('switch', { name: 'Open at login' }));
    await waitFor(() => expect(setLoginItem).toHaveBeenCalledWith(true));
  });

  it('crash screen offers Retry and Show Logs', async () => {
    const host = vi.fn(() => Promise.resolve());
    const showLogs = vi.fn(() => Promise.resolve());
    mount('crashed', { host, showLogs });
    expect(await screen.findByRole('heading', { name: 'The server keeps stopping' })).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    fireEvent.click(screen.getByRole('button', { name: 'Show Logs' }));
    await waitFor(() => {
      expect(host).toHaveBeenCalledWith('start');
      expect(showLogs).toHaveBeenCalled();
    });
  });
});
