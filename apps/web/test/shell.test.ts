import { afterEach, describe, expect, it, vi } from 'vitest';
import { claimRemoteImages, isMacShell, openExternal, postToShell } from '../src/lib/shell';

afterEach(() => {
  delete window.__OFFTRAY_SHELL__;
  vi.restoreAllMocks();
});

const install = () => {
  const post = vi.fn();
  window.__OFFTRAY_SHELL__ = { platform: 'macos', version: '0.1.0', post };
  return post;
};

describe('desktop shell bridge', () => {
  it('is absent in a browser', () => {
    expect(isMacShell()).toBe(false);
    expect(postToShell({ type: 'ui_ready' })).toBe(false);
  });

  it('posts only messages that match the contract', () => {
    const post = install();
    expect(isMacShell()).toBe(true);
    expect(postToShell({ type: 'ui_ready' })).toBe(true);
    expect(postToShell({ type: 'open_external', url: 'not a url' })).toBe(false);
    expect(postToShell({ type: 'nope' } as never)).toBe(false);
    expect(post.mock.calls).toEqual([[{ type: 'ui_ready' }]]);
  });

  it('survives a shell that throws', () => {
    window.__OFFTRAY_SHELL__ = {
      platform: 'macos',
      version: '1',
      post: () => {
        throw new Error('gone');
      },
    };
    expect(postToShell({ type: 'ui_ready' })).toBe(false);
  });

  it('opens links through the shell, or in a new browsing context with noopener', () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null);
    openExternal(new URL('https://example.com/a'));
    expect(open).toHaveBeenCalledWith('https://example.com/a', '_blank', 'noopener,noreferrer');
    const post = install();
    openExternal(new URL('https://example.com/b'));
    expect(post).toHaveBeenCalledWith({ type: 'open_external', url: 'https://example.com/b' });
    expect(open).toHaveBeenCalledTimes(1);
    openExternal(new URL('javascript:alert(1)'));
    expect(post).toHaveBeenCalledTimes(1);
  });

  it('remote images: on with the first claim, off when the last one goes, never left on', () => {
    const post = install();
    const a = claimRemoteImages();
    const b = claimRemoteImages();
    a();
    a();
    expect(post.mock.calls).toEqual([[{ type: 'remote_images', enabled: true }]]);
    b();
    expect(post.mock.calls.at(-1)).toEqual([{ type: 'remote_images', enabled: false }]);
    const c = claimRemoteImages();
    window.dispatchEvent(new Event('pagehide'));
    expect(post.mock.calls.at(-1)).toEqual([{ type: 'remote_images', enabled: false }]);
    c();
    expect(post).toHaveBeenCalledTimes(4);
  });
});
