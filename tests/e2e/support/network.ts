/**
 * Nothing leaves the machine. Every request of a browser context is routed:
 * the server's own origin passes through, everything else is recorded and
 * answered locally (an aborted request, or a tiny image for hosts a test
 * deliberately serves, such as the demo newsletter's image hosts after
 * "Load images"). Dialogs and popups are recorded and dismissed.
 */
import type { BrowserContext, Page } from '@playwright/test';

export interface OffOriginRequest {
  url: string;
  host: string;
  resourceType: string;
  /** The request was answered with a local image (an allowed remote image host). */
  served: boolean;
}

/** A 1x1 transparent PNG. */
const PIXEL = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=',
  'base64',
);

export class NetworkLog {
  readonly offOrigin: OffOriginRequest[] = [];
  readonly dialogs: string[] = [];
  readonly popups: string[] = [];
  /** Hosts whose image requests are answered with a local pixel instead of being aborted. */
  readonly imageHosts = new Set<string>();

  /** Origins that pass through: the server's (and, for some tests, `http://localhost:<port>`). */
  readonly allowed = new Set<string>();

  constructor(readonly origin: string) {
    this.allowed.add(new URL(origin).origin);
  }

  async attach(context: BrowserContext): Promise<void> {
    await context.route('**/*', async (route) => {
      const req = route.request();
      let url: URL;
      try {
        url = new URL(req.url());
      } catch {
        return route.abort('blockedbyclient');
      }
      if (this.allowed.has(url.origin)) return route.continue();
      const serve = req.resourceType() === 'image' && this.imageHosts.has(url.hostname);
      this.offOrigin.push({
        url: req.url(),
        host: url.hostname,
        resourceType: req.resourceType(),
        served: serve,
      });
      if (serve) return route.fulfill({ status: 200, contentType: 'image/png', body: PIXEL });
      return route.abort('blockedbyclient');
    });
    context.on('page', (p) => {
      // The first page is the test's own; later ones are popups.
      if (context.pages().length > 1) this.popups.push(p.url());
      this.watch(p);
    });
    for (const p of context.pages()) this.watch(p);
  }

  private watch(page: Page): void {
    page.on('dialog', (d) => {
      this.dialogs.push(`${d.type()}: ${d.message()}`);
      void d.dismiss().catch(() => undefined);
    });
  }

  requestsTo(host: string | RegExp): OffOriginRequest[] {
    return this.offOrigin.filter((r) =>
      typeof host === 'string' ? r.host === host || r.host.endsWith(`.${host}`) : host.test(r.host),
    );
  }
}
