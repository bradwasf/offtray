import { expect, it } from 'vitest';
import { loadIdentity } from '../src/data/repo';
import redirect from '../src/redirect';
import http from '../wrangler.https.json';
import site from '../wrangler.json';

const origin = loadIdentity().websiteUrl;
const { hostname } = new URL(origin);

it('publishes the build at the canonical domain only', () => {
  expect(origin).toBe(`https://${hostname}`);
  expect(site.assets.directory).toBe('./dist');
  expect(site.routes).toEqual([{ pattern: hostname, custom_domain: true }]);
  expect(http.routes).toEqual([{ pattern: `http://${hostname}/*`, zone_name: hostname }]);
  for (const config of [site, http]) {
    expect(config.workers_dev).toBe(false);
    expect(config.preview_urls).toBe(false);
  }
});

it('redirects to the configured HTTPS origin and preserves the path and query', () => {
  for (const path of ['/', '/download/?a=b%20c', '//example.invalid/path']) {
    const response = redirect.fetch(new Request(`http://example.test${path}`));
    expect(response.status).toBe(308);
    expect(response.headers.get('location')).toBe(origin + path);
  }
});
