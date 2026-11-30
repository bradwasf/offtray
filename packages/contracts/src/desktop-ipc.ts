import { z } from 'zod';

/**
 * Protocol between the macOS shell (parent) and the bundled server (child).
 *
 * Transport: newline-delimited JSON, one message per line, UTF-8. The shell
 * writes to the child's stdin and reads its stdout. stderr carries logs only.
 * Secrets travel over this private pipe and are never passed in argv or the
 * environment. When stdin reaches EOF the server shuts down gracefully, so an
 * orphaned server cannot outlive a crashed shell.
 *
 * The desktop app launches the server as `offtray-server desktop-host` with a
 * minimal environment (PATH, HOME, TMPDIR).
 */
export const DESKTOP_IPC_PROTOCOL = 1;

/** Secret-store keys the server may ask the shell to hold in the Keychain. */
export const SecretKey = z.string().regex(/^[a-z0-9][a-z0-9._/-]{0,127}$/);
export type SecretKey = z.infer<typeof SecretKey>;

const base64Key = z.string().regex(/^[A-Za-z0-9+/_-]{43,88}={0,2}$/);

/* shell -> server */
export const ShellToServer = z.discriminatedUnion('type', [
  z.object({
    type: z.literal('init'),
    protocol: z.literal(DESKTOP_IPC_PROTOCOL),
    /** Absolute path of the per-install data directory. */
    dataDir: z.string().min(1),
    /** `embedded` to serve the UI built into the server, or a directory path (development only). */
    webRoot: z.string().min(1),
    /** 256-bit database key from the Keychain, base64. */
    databaseKey: base64Key,
    /** Independent 256-bit key for the attachment and raw-message store, base64. */
    blobKey: base64Key,
    /** Per-launch secret the shell later exchanges for its session cookie. */
    bootstrapSecret: z.string().min(43).max(256),
    /** Preferred loopback port from the previous run, or 0 to pick a free one. */
    preferredPort: z.number().int().min(0).max(65535),
    /** Start on synthetic demo data with no real accounts. */
    demo: z.boolean(),
  }),
  z.object({
    type: z.literal('secret.result'),
    id: z.number().int(),
    ok: z.boolean(),
    /** Present for a successful `secret.get` of an existing key; null when the key does not exist. A request with an invalid key is answered with `ok: false`. */
    value: z.string().nullable(),
  }),
  z.object({ type: z.literal('shutdown') }),
]);
export type ShellToServer = z.infer<typeof ShellToServer>;

/* server -> shell */
export const ServerToShell = z.discriminatedUnion('type', [
  z.object({
    type: z.literal('ready'),
    protocol: z.literal(DESKTOP_IPC_PROTOCOL),
    port: z.number().int().min(1).max(65535),
    /** Exact origin the shell must load and restrict navigation to: always `http://127.0.0.1:<port>`. */
    origin: z.string().url(),
    serverVersion: z.string(),
  }),
  z.object({
    type: z.literal('fatal'),
    code: z.enum([
      'bad_init',
      'database_key_rejected',
      'migration_failed',
      'port_unavailable',
      'internal',
    ]),
    /** Display-safe explanation. */
    message: z.string(),
  }),
  z.object({ type: z.literal('secret.get'), id: z.number().int(), key: SecretKey }),
  z.object({
    type: z.literal('secret.set'),
    id: z.number().int(),
    key: SecretKey,
    value: z.string().max(65536),
  }),
  z.object({ type: z.literal('secret.delete'), id: z.number().int(), key: SecretKey }),
  /** Coarse activity for the menu-bar item. Never carries account or mail detail. */
  z.object({ type: z.literal('activity'), state: z.enum(['idle', 'syncing', 'attention']) }),
  /** Unread inbox count for the Dock badge. */
  z.object({ type: z.literal('badge'), count: z.number().int().nonnegative() }),
  /** Request a native notification. `body` is empty unless the owner opted into sender display. */
  z.object({ type: z.literal('notify'), title: z.string().max(120), body: z.string().max(240) }),
]);
export type ServerToShell = z.infer<typeof ServerToShell>;

/**
 * Messages the web UI may post to the shell through the single WKWebView
 * script-message handler (`window.webkit.messageHandlers.shell`). The shell
 * accepts them only from the main frame at the trusted origin and validates
 * every field. There is no file, process or generic network bridge.
 */
export const WebToShell = z.discriminatedUnion('type', [
  /** Open an http(s) or mailto link in the system browser after an explicit user action. */
  z.object({ type: z.literal('open_external'), url: z.string().url().max(8192) }),
  /** The UI has rendered; the shell may show the window. */
  z.object({ type: z.literal('ui_ready') }),
  /** Ask the shell to open its native settings / server-status window. */
  z.object({ type: z.literal('show_host_settings') }),
  /**
   * The owner explicitly chose "Load images" for the message on screen. While
   * enabled the shell permits `https:` image subresources (nothing else);
   * the UI disables it again when that message is left. Off by default.
   */
  z.object({ type: z.literal('remote_images'), enabled: z.boolean() }),
]);
export type WebToShell = z.infer<typeof WebToShell>;

/** Commands the shell dispatches into the web UI (menu items, shortcuts) via a `shell-command` CustomEvent. */
export const ShellCommand = z.enum([
  'compose',
  'search',
  'command_palette',
  'reply',
  'reply_all',
  'forward',
  'done',
  'toggle_read',
  'undo',
  'next',
  'previous',
  'settings',
  'shortcuts',
  'toggle_sidebar',
  'refresh',
]);
export type ShellCommand = z.infer<typeof ShellCommand>;
