import type { AiSettings, ConversationDetail, Draft } from '@offtray/contracts';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiRequestError, setCsrfToken } from '../src/api/client';
import { setTransport } from '../src/api/transport';
import { AiPanel } from '../src/features/ai/AiPanel';
import { AiReplySuggest } from '../src/features/ai/AiReplySuggest';
import { aiErrorMessage } from '../src/features/ai/api';
import { apiError, bodyOf, json, type Recorded, recordingTransport } from './fakeFetch';

const ON: AiSettings = {
  enabled: true,
  endpoint: 'http://127.0.0.1:11434',
  model: 'synthetic-model:8b',
};
const OFF: AiSettings = { enabled: false, endpoint: 'http://127.0.0.1:11434', model: null };

const detail = {
  conversation: {
    id: 'conv_synthetic01',
    accountId: 'acc_synthetic01',
    subject: 'Venue',
    mailboxIds: [],
  },
  messages: [],
} as unknown as ConversationDetail;

const draft = {
  id: 'dr_synthetic01',
  kind: 'reply',
  conversationId: 'conv_synthetic01',
} as unknown as Draft;

type Answer = (url: string, init: RequestInit) => Response | Promise<Response>;

function setup(settings: AiSettings, run?: Answer) {
  const { transport, calls } = recordingTransport((url, init) => {
    if (url.endsWith('/ai/settings')) return json(200, settings);
    if (url.endsWith('/ai/tasks') && run) return run(url, init);
    if (url.includes('/cancel')) return new Response(null, { status: 204 });
    return apiError(404, 'not_found');
  });
  setTransport(transport);
  setCsrfToken('tok');
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrap = (node: ReactNode) => <QueryClientProvider client={qc}>{node}</QueryClientProvider>;
  return { calls, wrap };
}

const result = (body: Record<string, unknown>) => () =>
  json(200, { model: 'synthetic-model:8b', inputTruncated: false, ...body });

/** A run that waits until its request is aborted. */
const hanging: Answer = (_url, init) =>
  new Promise((_resolve, reject) => {
    init.signal?.addEventListener('abort', () => reject(new DOMException('aborted', 'AbortError')));
  });

const taskCalls = (calls: Recorded[]) => calls.filter((c) => c.url.endsWith('/ai/tasks'));

afterEach(() => {
  cleanup();
  setCsrfToken(null);
});

describe('reader AI tools', () => {
  it('render nothing and request nothing while AI is off', async () => {
    const { calls, wrap } = setup(OFF);
    const { container } = render(wrap(<AiPanel detail={detail} />));
    await waitFor(() => expect(calls.some((c) => c.url.endsWith('/ai/settings'))).toBe(true));
    await act(() => new Promise((r) => setTimeout(r, 20)));
    expect(container.innerHTML).toBe('');
    expect(taskCalls(calls)).toHaveLength(0);
  });

  it('stay hidden while no model is chosen', async () => {
    const { calls, wrap } = setup({ ...ON, model: null });
    const { container } = render(wrap(<AiPanel detail={detail} />));
    await waitFor(() => expect(calls.length).toBeGreaterThan(0));
    await act(() => new Promise((r) => setTimeout(r, 20)));
    expect(container.innerHTML).toBe('');
  });

  it('show model output as plain text, never as markup', async () => {
    const hostile =
      '<img src=x onerror="alert(1)"><script>alert(2)</script><a href="https://exfil.invalid">click</a>';
    const { calls, wrap } = setup(ON, result({ task: 'summarize', summary: hostile }));
    const { container } = render(wrap(<AiPanel detail={detail} />));
    fireEvent.click(await screen.findByRole('button', { name: 'Summarize' }));
    const card = await screen.findByTestId('ai-result');
    expect(card.textContent).toContain(hostile);
    expect(container.querySelector('img, script, a, iframe')).toBeNull();
    const body = bodyOf<{ task: string; conversationId: string; taskId: string }>(
      taskCalls(calls)[0]?.init,
    );
    expect(body.task).toBe('summarize');
    expect(body.conversationId).toBe('conv_synthetic01');
    expect(body.taskId).toMatch(/^op_/);
  });

  it('lists action items', async () => {
    const { wrap } = setup(
      ON,
      result({
        task: 'action_items',
        items: [
          { text: 'Send the floor plan', due: 'Friday' },
          { text: 'Book the room', due: null },
        ],
      }),
    );
    render(wrap(<AiPanel detail={detail} />));
    fireEvent.click(await screen.findByRole('button', { name: 'Action items' }));
    expect(await screen.findByText('Send the floor plan')).toBeTruthy();
    expect(screen.getByText('Due: Friday')).toBeTruthy();
    expect(screen.getByText('Book the room')).toBeTruthy();
  });

  it('cancel stops the request and tells the server', async () => {
    const { calls, wrap } = setup(ON, hanging);
    render(wrap(<AiPanel detail={detail} />));
    fireEvent.click(await screen.findByRole('button', { name: 'Summarize' }));
    expect(await screen.findByText('Summarizing…')).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Action items' })).toHaveProperty('disabled', true);
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(calls.some((c) => c.url.includes('/cancel'))).toBe(true));
    const taskId = bodyOf<{ taskId: string }>(taskCalls(calls)[0]?.init).taskId;
    expect(calls.find((c) => c.url.includes('/cancel'))?.url).toBe(
      `/api/v1/ai/tasks/${taskId}/cancel`,
    );
    expect(taskCalls(calls)[0]?.init.signal?.aborted).toBe(true);
    expect(screen.queryByText('Summarizing…')).toBeNull();
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('shows a fixed error message and can retry', async () => {
    let n = 0;
    const { wrap } = setup(ON, () => {
      n += 1;
      return n === 1
        ? json(503, {
            error: {
              code: 'unavailable',
              message: 'The local model server is not reachable.',
              requestId: 'req_1',
            },
          })
        : json(200, {
            task: 'summarize',
            model: 'synthetic-model:8b',
            inputTruncated: true,
            summary: 'Fine now.',
          });
    });
    render(wrap(<AiPanel detail={detail} />));
    fireEvent.click(await screen.findByRole('button', { name: 'Summarize' }));
    expect((await screen.findByRole('alert')).textContent).toContain(
      'The local model server is not reachable.',
    );
    fireEvent.click(screen.getByRole('button', { name: 'Try again' }));
    expect(await screen.findByText('Fine now.')).toBeTruthy();
    expect(screen.getByText(/Only the most recent part/)).toBeTruthy();
  });

  it('maps busy to a friendly message', () => {
    expect(
      aiErrorMessage(new ApiRequestError({ status: 429, code: 'rate_limited', message: 'x' })),
    ).toMatch(/busy/);
  });
});

describe('composer reply suggestion', () => {
  it('is hidden for new messages and while AI is off', async () => {
    const onInsert = vi.fn();
    const a = setup(OFF);
    const off = render(a.wrap(<AiReplySuggest draft={draft} onInsert={onInsert} />));
    await act(() => new Promise((r) => setTimeout(r, 30)));
    expect(off.container.innerHTML).toBe('');
    cleanup();
    const b = setup(ON);
    const fresh = render(
      b.wrap(
        <AiReplySuggest
          draft={{ ...draft, kind: 'new', conversationId: null }}
          onInsert={onInsert}
        />,
      ),
    );
    await act(() => new Promise((r) => setTimeout(r, 30)));
    expect(fresh.container.innerHTML).toBe('');
  });

  it('inserts only when Insert is clicked', async () => {
    const onInsert = vi.fn();
    const { calls, wrap } = setup(
      ON,
      result({ task: 'draft_reply', body: 'Friday works. <b>Thanks</b>' }),
    );
    render(wrap(<AiReplySuggest draft={draft} onInsert={onInsert} />));
    fireEvent.click(await screen.findByRole('button', { name: 'Suggest reply' }));
    const text = await screen.findByTestId('ai-reply-text');
    expect(text.textContent).toBe('Friday works. <b>Thanks</b>');
    expect(text.querySelector('b')).toBeNull();
    // Shown for review only: nothing inserted, nothing else requested.
    expect(onInsert).not.toHaveBeenCalled();
    expect(calls.filter((c) => c.init.method !== 'GET')).toHaveLength(1);
    fireEvent.click(screen.getByRole('button', { name: 'Insert' }));
    expect(onInsert).toHaveBeenCalledExactlyOnceWith('Friday works. <b>Thanks</b>');
    expect(screen.getByRole('button', { name: 'Suggest reply' })).toBeTruthy();
  });

  it('discard drops the suggestion', async () => {
    const onInsert = vi.fn();
    const { wrap } = setup(ON, result({ task: 'draft_reply', body: 'Sure.' }));
    render(wrap(<AiReplySuggest draft={draft} onInsert={onInsert} />));
    fireEvent.click(await screen.findByRole('button', { name: 'Suggest reply' }));
    await screen.findByText('Sure.');
    fireEvent.click(screen.getByRole('button', { name: 'Discard' }));
    expect(screen.queryByText('Sure.')).toBeNull();
    expect(onInsert).not.toHaveBeenCalled();
  });
});
