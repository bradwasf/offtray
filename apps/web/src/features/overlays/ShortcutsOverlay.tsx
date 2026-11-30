import * as Dialog from '@radix-ui/react-dialog';
import { IconButton, Kbd } from '@offtray/ui';
import { X } from 'lucide-react';
import { keyLabel } from '../../lib/keyboard';
import { setUi, useUi } from '../../state/app';
import type { CommandSection } from '../commands/commands';
import { useCommands } from '../commands/CommandsProvider';

const SECTIONS: CommandSection[] = ['Conversation', 'Navigate', 'Go to', 'App'];

const LIST_KEYS: [string, string][] = [
  ['arrowdown', 'Next in list'],
  ['arrowup', 'Previous in list'],
  ['shift+arrowdown', 'Extend selection'],
  ['space', 'Select'],
  ['enter', 'Open'],
  ['mod+a', 'Select all (list focused)'],
];

function Keys({ spec }: { spec: string }) {
  return (
    <span className="shortcut-keys">
      {spec.split(' ').map((part, i) => (
        <span key={i} className="shortcut-keys__group">
          {i > 0 ? <span className="shortcut-keys__then">then</span> : null}
          {keyLabel(part).map((k, j) => (
            <Kbd key={`${k}${j}`}>{k}</Kbd>
          ))}
        </span>
      ))}
    </span>
  );
}

export function ShortcutsOverlay() {
  const open = useUi((s) => s.shortcuts);
  const { commands } = useCommands();
  return (
    <Dialog.Root open={open} onOpenChange={(o) => setUi({ shortcuts: o })}>
      <Dialog.Portal>
        <Dialog.Overlay className="dialog-scrim" />
        <Dialog.Content className="dialog dialog--shortcuts" aria-describedby={undefined}>
          <div className="dialog__header">
            <Dialog.Title className="dialog__title">Keyboard shortcuts</Dialog.Title>
            <Dialog.Close asChild>
              <IconButton label="Close">
                <X />
              </IconButton>
            </Dialog.Close>
          </div>
          <p className="dialog__body">Single-key shortcuts never fire while you type in a field.</p>
          <div className="shortcuts-grid">
            {SECTIONS.map((section) => (
              <section
                key={section}
                className="shortcuts-section"
                aria-labelledby={`sc-${section}`}
              >
                <h3 id={`sc-${section}`}>{section}</h3>
                <dl>
                  {commands
                    .filter((c) => c.section === section && c.keys.length > 0)
                    .map((c) => (
                      <div key={c.id} className="shortcut-row">
                        <dt>{c.label}</dt>
                        <dd>
                          <Keys spec={c.keys[0] ?? ''} />
                        </dd>
                      </div>
                    ))}
                  {section === 'Navigate'
                    ? LIST_KEYS.map(([k, label]) => (
                        <div key={k} className="shortcut-row">
                          <dt>{label}</dt>
                          <dd>
                            <Keys spec={k} />
                          </dd>
                        </div>
                      ))
                    : null}
                </dl>
              </section>
            ))}
          </div>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
