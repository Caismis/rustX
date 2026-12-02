import { useState } from 'react';
import { Modal } from '../src/presentation/primitives/Modal';
import { afterEach, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { Menu } from '../src/presentation/primitives/Menu';
import { DisclosureRow } from '../src/presentation/primitives/DisclosureRow';
import { Tooltip } from '../src/presentation/primitives/Tooltip';
afterEach(cleanup);
it('a tooltip shows shortcut keycaps and withdraws when its action changes the label', () => {
  function Control() {
    const [fullscreen, setFullscreen] = useState(false);
    return <Tooltip label={fullscreen ? 'Exit fullscreen' : 'Fullscreen'} shortcutKeys={['Ctrl', '+', 'Alt', '+', 'Enter']}>
      <button onClick={() => setFullscreen(value => !value)}>Mode</button>
    </Tooltip>;
  }
  render(<Control />);
  const button = screen.getByRole('button', { name: 'Mode' });
  fireEvent.focus(button);
  expect(screen.getByRole('tooltip').textContent).toContain('Fullscreen');
  expect(screen.getByRole('tooltip').querySelectorAll('kbd')).toHaveLength(5);
  fireEvent.click(button);
  expect(screen.queryByRole('tooltip')).toBeNull();
  fireEvent.mouseEnter(button);
  expect(screen.getByRole('tooltip').textContent).toContain('Exit fullscreen');
});
it('a delayed tooltip reopens on hover after its trigger was clicked', async () => {
  render(<Tooltip label="Wrap lines" delayMs={50}><button>Wrap</button></Tooltip>);
  const trigger = screen.getByRole('button', { name: 'Wrap' });
  fireEvent.mouseEnter(trigger);
  await screen.findByRole('tooltip');
  fireEvent.click(trigger);
  expect(screen.queryByRole('tooltip')).toBeNull();
  fireEvent.mouseLeave(trigger);
  fireEvent.mouseEnter(trigger);
  expect(screen.queryByRole('tooltip')).toBeNull();
  expect((await screen.findByRole('tooltip')).textContent).toContain('Wrap lines');
});
it('a nested tooltip suppresses its ancestor bubble', () => {
  render(<Tooltip label="Outer tip" side="bottom">
    <span tabIndex={0}>Outer<Tooltip label="Inner tip" side="bottom"><button>Inner</button></Tooltip></span>
  </Tooltip>);
  const outer = screen.getByText('Outer');
  const inner = screen.getByRole('button', { name: 'Inner' });
  fireEvent.focus(outer);
  expect(screen.getByRole('tooltip').textContent).toContain('Outer tip');
  fireEvent.focus(inner);
  expect(screen.queryByRole('tooltip', { name: /Outer tip/ })).toBeNull();
  expect(screen.getByRole('tooltip').textContent).toContain('Inner tip');
});

it('Harness Menu never dispatches a disabled entry', () => {
  const select = vi.fn();
  const view = render(<Menu open anchor={<button>Actions</button>} items={[{ id: 'a', label: 'A', disabled: true }]} onClose={() => {}} onSelect={select} />);
  fireEvent.click(view.getByRole('menuitem', { name: 'A' }));
  expect(select).not.toHaveBeenCalled();
});
it('walks from the trigger into the first menu row on ArrowDown', async () => {
  function TriggerMenu() {
    const [open, setOpen] = useState(false);
    return <Menu open={open} onClose={() => setOpen(false)} onSelect={() => setOpen(false)}
      items={[{ id: 'a', label: 'A' }, { id: 'b', label: 'B' }]}
      anchor={<button aria-haspopup="menu" onClick={() => setOpen(value => !value)}>Actions</button>} />;
  }
  const view = render(<TriggerMenu />);
  const trigger = view.getByRole('button', { name: 'Actions' });
  trigger.focus(); fireEvent.click(trigger);
  const first = await view.findByRole('menuitem', { name: 'A' });
  fireEvent.keyDown(trigger, { key: 'ArrowDown' });
  await waitFor(() => expect(document.activeElement).toBe(first));
});
it('a split-button Menu hands the keyboard back to the control that opened it after a selection', async () => {
  function Split() {
    const [open, setOpen] = useState(false);
    return <Menu open={open} autoFocus onClose={() => setOpen(false)} onSelect={() => setOpen(false)} items={[{ id: 'a', label: 'A' }]}
      anchor={<div><button>Primary</button><button onClick={() => setOpen(value => !value)}>More</button></div>} />;
  }
  const view = render(<Split />);
  const more = view.getByRole('button', { name: 'More' });
  more.focus(); fireEvent.click(more);
  fireEvent.click(await view.findByRole('menuitem', { name: 'A' }));
  await Promise.resolve();
  expect(document.activeElement).toBe(more);
});
it('a split-button Menu opened from outside its anchor closes onto its own menu button', async () => {
  function Split() {
    const [open, setOpen] = useState(false);
    return <><button onClick={() => setOpen(true)}>Retry</button>
      <Menu open={open} autoFocus onClose={() => setOpen(false)} onSelect={() => setOpen(false)} items={[{ id: 'a', label: 'A' }]}
        anchor={<div><button>Primary</button><button aria-haspopup="menu" onClick={() => setOpen(value => !value)}>More</button></div>} /></>;
  }
  const view = render(<Split />);
  const retry = view.getByRole('button', { name: 'Retry' });
  retry.focus(); fireEvent.click(retry);
  fireEvent.keyDown(await view.findByRole('menuitem', { name: 'A' }), { key: 'Escape' });
  expect(document.activeElement).toBe(view.getByRole('button', { name: 'More' }));
});
it('icon-only disclosure has an accessible name and a controlled content target', () => {
  const toggle = vi.fn();
  const view = render(<DisclosureRow icon={null} title="Details" open={false} expandable onToggle={toggle}>Body</DisclosureRow>);
  const button = view.getByRole('button', { name: 'Details' });
  const target = document.getElementById(button.getAttribute('aria-controls')!);
  expect(target?.hidden).toBe(true); fireEvent.click(button); expect(toggle).toHaveBeenCalledOnce();
});

it('closing a nested modal keeps its parent isolated and Escape settles only one presentation layer', () => {
  const root = document.createElement('div'); root.id = 'root'; document.body.append(root);
  function Nested() {
    const [outer, setOuter] = useState(true), [inner, setInner] = useState(false);
    return <><Modal open={outer} title="Outer" closeLabel="Close outer" onClose={() => setOuter(false)}><button onClick={() => setInner(true)}>Open inner</button></Modal>
      <Modal open={inner} title="Inner" closeLabel="Close inner" onClose={() => setInner(false)}><button>Inside</button></Modal></>;
  }
  const view = render(<Nested />, { container: root });
  expect(root.inert).toBe(true);
  fireEvent.click(screen.getByRole('button', { name: 'Open inner' }));
  fireEvent.keyDown(document, { key: 'Escape' });
  expect(screen.queryByRole('dialog', { name: 'Inner' })).toBeNull();
  expect(screen.getByRole('dialog', { name: 'Outer' })).toBeTruthy();
  expect(root.inert).toBe(true);
  fireEvent.keyDown(document, { key: 'Escape' });
  expect(root.inert).toBe(false);
  view.unmount(); root.remove();
});
