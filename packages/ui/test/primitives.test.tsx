// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { IconButton, initialsOf, SegmentedControl, Switch } from '../src/primitives';

afterEach(cleanup);

describe('primitives', () => {
  it('derives initials from names and bare addresses, including non-Latin scripts', () => {
    expect(initialsOf('Ada Example')).toBe('AE');
    expect(initialsOf('Ada Example <ada@example.com>')).toBe('AE');
    expect(initialsOf('<ada@example.com> Ada <x> Example')).toBe('AE');
    // Linear in the length of a hostile name (the old pattern was quadratic).
    expect(initialsOf(`${'<'.repeat(300_000)}Ada Example`).length).toBeGreaterThan(0);
    expect(initialsOf('noreply@example.com')).toBe('N');
    expect(initialsOf('first.last@example.org')).toBe('FL');
    expect(initialsOf('سارة أحمد')).toBe('سأ');
    expect(initialsOf('')).toBe('?');
  });

  it('icon buttons expose their label as the accessible name', () => {
    render(
      <IconButton label="Done" shortcut="E">
        <svg />
      </IconButton>,
    );
    expect(screen.getByRole('button', { name: 'Done' })).toHaveProperty('dataset.tip', 'Done  E');
  });

  it('switch toggles and reports its state', () => {
    const onChange = vi.fn();
    render(<Switch checked={false} onCheckedChange={onChange} label="Mark read on open" />);
    const sw = screen.getByRole('switch', { name: 'Mark read on open' });
    expect(sw.getAttribute('aria-checked')).toBe('false');
    fireEvent.click(sw);
    expect(onChange).toHaveBeenCalledWith(true);
  });

  it('segmented control is a radio group navigable with arrow keys', () => {
    const onChange = vi.fn();
    render(
      <SegmentedControl
        label="Density"
        value="comfortable"
        onChange={onChange}
        options={[
          { value: 'comfortable', label: 'Comfortable' },
          { value: 'compact', label: 'Compact' },
        ]}
      />,
    );
    const group = screen.getByRole('radiogroup', { name: 'Density' });
    fireEvent.keyDown(group, { key: 'ArrowRight' });
    expect(onChange).toHaveBeenCalledWith('compact');
    expect(screen.getByRole('radio', { name: 'Comfortable' }).tabIndex).toBe(0);
  });
});
