/// <reference types="vite/client" />

/** Display name from project.config.json, injected at build time. Use `PRODUCT_NAME` from app/identity. */
declare const __APP_NAME__: string;
/** Version from project.config.json, injected at build time. */
declare const __APP_VERSION__: string;

interface ImportMetaEnv {
  /** "1" enables the in-memory fake API harness (dev and e2e builds only). */
  readonly VITE_FAKE_API?: string;
}

interface ImportMeta {
  readonly env: ImportMetaEnv;
}

/**
 * Set by the desktop app (Tauri) before the page loads. `post` delivers one
 * `WebToShell` message; the shell validates it again on its side.
 */
interface OfftrayShell {
  platform: 'macos';
  version: string;
  post: (message: unknown) => void;
  /**
   * The session token (`SessionInfo.csrfToken`) of the session the app
   * created with its bootstrap exchange. Sent as `X-CSRF-Token` on every
   * request; the cookie alone never authenticates.
   */
  sessionToken?: string;
}

interface Window {
  __OFFTRAY_SHELL__?: OfftrayShell;
}
