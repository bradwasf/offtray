import { type KeyboardEvent, useState } from 'react';

/** Arrow keys move through a picker's options; Enter chooses the active one. */
export function useListKeys(count: number, onEnter: (i: number) => void) {
  const [index, setIndex] = useState(0);
  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key === 'ArrowDown') setIndex((i) => Math.min(count - 1, i + 1));
    else if (e.key === 'ArrowUp') setIndex((i) => Math.max(0, i - 1));
    else if (e.key === 'Enter' && (e.target as HTMLElement).tagName !== 'BUTTON') onEnter(index);
    else return;
    e.preventDefault();
  };
  return { index, setIndex, onKeyDown };
}
