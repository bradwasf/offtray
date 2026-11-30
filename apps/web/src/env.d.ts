/// <reference types="vite/client" />

/** Display name from project.config.json, injected at build time. */
declare const __APP_NAME__: string;

interface ImportMetaEnv {
  /** "1" enables the in-memory fake API harness (dev and e2e builds only). */
  readonly VITE_FAKE_API?: string;
}

interface ImportMeta {
  readonly env: ImportMetaEnv;
}

interface ShellInfo {
  platform: 'macos';
  version?: string;
}

interface Window {
  /** Set by the native macOS shell before the page loads. */
  __OFFTRAY_SHELL__?: ShellInfo;
  webkit?: { messageHandlers?: { shell?: { postMessage: (message: unknown) => void } } };
}
