// Only for `vite preview` of the built site; the build itself is configured
// in src/build.ts. A multi-page app: no SPA fallback, unknown paths are 404s.
import { defineConfig } from 'vite';

export default defineConfig({
  appType: 'mpa',
});
