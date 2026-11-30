import { ShellCommand } from '@offtray/contracts';
import { useQueryClient } from '@tanstack/react-query';
import { createContext, type ReactNode, useContext, useEffect, useMemo, useRef } from 'react';
import { useAccounts, usePrefs } from '../../api/queries';
import { createMatcher, isEditableTarget } from '../../lib/keyboard';
import {
  buildCommands,
  type Command,
  type CommandContext,
  type CommandId,
  SHELL_TO_COMMAND,
} from './commands';

interface Registry {
  commands: Command[];
  run: (id: CommandId) => void;
  byId: Map<CommandId, Command>;
  ctx: CommandContext;
  /** Feeds a key event from outside the main document (the mail frame). */
  handleKey: (e: KeyboardEvent) => void;
}

const CommandsContext = createContext<Registry | null>(null);

export function useCommands(): Registry {
  const r = useContext(CommandsContext);
  if (!r) throw new Error('CommandsProvider missing');
  return r;
}

/** True while a modal surface owns the keyboard (dialogs, menus, pickers). */
function modalOpen(target: EventTarget | null): boolean {
  const el = target as Element | null;
  if (
    el?.closest?.(
      '[role="dialog"], [role="menu"], [role="listbox"][data-own-keys], [data-own-keys]',
    )
  )
    return true;
  return document.querySelector('[role="dialog"][aria-modal="true"], [role="menu"]') !== null;
}

export function CommandsProvider({ children }: { children: ReactNode }) {
  const qc = useQueryClient();
  const { data: accounts } = useAccounts();
  const prefs = usePrefs();
  const live = useRef({ accounts: accounts ?? [], afterTriage: prefs.afterTriage });
  live.current = { accounts: accounts ?? [], afterTriage: prefs.afterTriage };

  const registry = useMemo<Registry>(() => {
    const ctx: CommandContext = {
      qc,
      accounts: () => live.current.accounts,
      afterTriage: () => live.current.afterTriage,
    };
    const commands = buildCommands(ctx);
    const byId = new Map(commands.map((c) => [c.id, c]));
    const matcher = createMatcher(
      commands.map((c) => ({ command: c.id, keys: c.keys, allowInEditable: c.allowInEditable })),
    );
    const run = (id: CommandId) => {
      const c = byId.get(id);
      if (c?.available()) c.run();
    };
    const handleKey = (e: KeyboardEvent) => {
      const editable = isEditableTarget(e.target);
      if (!editable && modalOpen(e.target) && !(e.metaKey || e.ctrlKey)) return;
      const id = matcher.match(e);
      if (!id) return;
      const c = byId.get(id);
      if (!c) return;
      if (modalOpen(e.target) && id !== 'palette') return;
      e.preventDefault();
      if (c.available()) c.run();
    };
    return { commands, byId, run, ctx, handleKey };
  }, [qc]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => registry.handleKey(e);
    const onShell = (e: Event) => {
      const parsed = ShellCommand.safeParse((e as CustomEvent<unknown>).detail);
      if (parsed.success) registry.run(SHELL_TO_COMMAND[parsed.data]);
    };
    window.addEventListener('keydown', onKey);
    window.addEventListener('shell-command', onShell);
    return () => {
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('shell-command', onShell);
    };
  }, [registry]);

  return <CommandsContext.Provider value={registry}>{children}</CommandsContext.Provider>;
}
