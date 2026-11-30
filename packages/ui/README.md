# @offtray/ui

Design tokens and a small set of reusable, dependency-free React primitives
for the web UI. It depends on nothing but React (peer dependency).

## Tokens

`src/tokens.ts` is the single source of truth:

- **Themes:** `dark` (default), `oled` (pure black) and `light`. The app
  resolves the `system` preference to one of these and sets
  `<html data-theme>`. Before any script runs, an element without
  `data-theme` follows the OS.
- **Accents:** `indigo`, `blue`, `teal`, `green`, `amber`, `rose`,
  `graphite` (`<html data-accent>`), each tuned separately for dark and light
  tones. Selection tints are derived from the accent.
- **Density:** `comfortable` / `compact` (`<html data-density>`).
- **Account ramp:** 8 colours (`--acct-0` … `--acct-7`) for `Account.colorIndex`.
- **Scales:** 4/8 px spacing, 4–8 px radii, a type scale with a 13 px base,
  motion durations of 120–200 ms.

Components reference only semantic custom properties (`--bg`, `--text`,
`--text-muted`, `--accent`, `--focus-ring`, `--bg-selected`, …), never raw
colours.

`src/tokens.css` is **generated**: run `pnpm --filter @offtray/ui generate:css`
after changing `tokens.ts`. A test fails when the two drift.

## Contrast (WCAG 2.2 AA)

`test/contrast.test.ts` checks the actual token values for every theme ×
accent: body, secondary and muted text ≥ 4.5:1 on every surface they are used
on (including hover and selected rows); accent text and text on accent fills
≥ 4.5:1; focus ring, unread indicator and form-control boundaries ≥ 3:1;
semantic colours on their own tints ≥ 4.5:1; every account colour ≥ 3:1 as a
graphic. Disabled labels are exempt under 1.4.3 but are held to 3:1.

## Primitives

`Button`, `IconButton` (accessible name doubles as a CSS-only tooltip),
`Kbd`, `Spinner`, `AccountDot`, `Avatar` (initials, Unicode-aware), `Switch`
(`role="switch"`), `SegmentedControl` (radio group with arrow keys),
`TextField` (label, hint, error wired with `aria-describedby`), `Banner`,
`Count`, `VisuallyHidden`. Styles live in `src/primitives.css`.

```ts
import '@offtray/ui/tokens.css';
import '@offtray/ui/primitives.css';
import { Button, IconButton, resolveColors } from '@offtray/ui';
```

## Scripts

```sh
pnpm --filter @offtray/ui typecheck
pnpm --filter @offtray/ui test
pnpm --filter @offtray/ui generate:css
```
