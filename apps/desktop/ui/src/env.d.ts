/// <reference types="vite/client" />

/** Display name from project.config.json, injected at build time. */
declare const __APP_NAME__: string;

interface ImportMetaEnv {
  /** "1" bundles the in-memory mock backend (dev, tests, screenshots only). */
  readonly VITE_DESKTOP_MOCK?: string;
}

interface ImportMeta {
  readonly env: ImportMetaEnv;
}
