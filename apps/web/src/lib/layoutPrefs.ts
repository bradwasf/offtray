/**
 * Per-device layout preferences (pane widths, collapsed sidebar). These are
 * the only things this app keeps in localStorage: never mail content, tokens
 * or credentials.
 */
export interface LayoutPrefs {
  sidebarWidth: number;
  listWidth: number;
  sidebarCollapsed: boolean;
}

const KEY = 'offtray.layout.v1';
export const LAYOUT_DEFAULTS: LayoutPrefs = {
  sidebarWidth: 232,
  listWidth: 400,
  sidebarCollapsed: false,
};
export const LIMITS = { sidebar: [180, 340], list: [300, 640] } as const;

export const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

export function loadLayout(): LayoutPrefs {
  try {
    const raw = localStorage.getItem(KEY);
    if (!raw) return LAYOUT_DEFAULTS;
    const v = JSON.parse(raw) as Partial<LayoutPrefs>;
    return {
      sidebarWidth: clamp(
        Number(v.sidebarWidth) || LAYOUT_DEFAULTS.sidebarWidth,
        ...LIMITS.sidebar,
      ),
      listWidth: clamp(Number(v.listWidth) || LAYOUT_DEFAULTS.listWidth, ...LIMITS.list),
      sidebarCollapsed: v.sidebarCollapsed === true,
    };
  } catch {
    return LAYOUT_DEFAULTS;
  }
}

export function saveLayout(p: LayoutPrefs): void {
  try {
    localStorage.setItem(KEY, JSON.stringify(p));
  } catch {
    // Storage may be unavailable (private mode); layout simply is not remembered.
  }
}
