import { capabilities as uploadCapabilities } from './fixture';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { AgentComposer } from '../src/app/agent/AgentComposer';
import { composerPreferences, COMPOSER_PREFERENCE_KEY } from '../src/app/composer/preferences';
beforeEach(() => { localStorage.clear(); composerPreferences().setBusyEnter('queue'); });
afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.useRealTimers(); });
const props = () => ({ disabled: false, busy: false, active: false, onSend: vi.fn(async () => false), onUpload: vi.fn(async () => []), onCancel: vi.fn(), onCommand: vi.fn() });

it('shows native acceptance pending without allowing duplicate sends and restores an unsent draft', async () => {
  let finish!: (accepted: boolean) => void;
  const p = props(), onSend = vi.fn(() => new Promise<boolean>(resolve => { finish = resolve; }));
  render(<AgentComposer {...p} onSend={onSend}/>);
  const input = screen.getByLabelText('Message');
  fireEvent.change(input, { target: { value: 'Keep this draft until accepted' } });
  fireEvent.click(screen.getByRole('button', { name: 'Send' }));
  const sending = screen.getByRole('button', { name: 'Sending…' });
  expect(sending).toHaveProperty('disabled', true);
  expect(sending.getAttribute('aria-busy')).toBe('true');
  fireEvent.keyDown(input, { key: 'Enter' });
  expect(onSend).toHaveBeenCalledOnce();
  await act(async () => finish(false));
  expect(screen.getByRole('button', { name: 'Send' })).toHaveProperty('disabled', false);
  expect(input).toHaveProperty('value', 'Keep this draft until accepted');
});

it.each(['button', 'Enter', 'Control', 'Meta'])('resolves %s through the same message policy, preserving failed drafts', async gesture => {
  const p = props(); const ui = render(<AgentComposer uploadPolicy={uploadCapabilities.upload_policy} {...p} active />);
  const input = screen.getByLabelText('Message');
  expect(screen.getByRole('button', { name: 'Stop' })).toBeTruthy();
  // Enter over the Stop seat never cancels work.
  fireEvent.keyDown(input, { key: 'Enter' }); expect(p.onCancel).not.toHaveBeenCalled();
  fireEvent.change(input, { target: { value: 'Keep the native contract' } });
  expect(screen.queryByRole('button', { name: 'Stop' })).toBeNull();
  expect(ui.container.querySelectorAll('[data-composer-primary]')).toHaveLength(1);
  expect(screen.queryByLabelText('Delivery')).toBeNull();
  await act(async () => {
    if (gesture === 'button') fireEvent.click(screen.getByRole('button', { name: 'Queue' }));
    else fireEvent.keyDown(input, { key: 'Enter', ctrlKey: gesture === 'Control', metaKey: gesture === 'Meta' });
  });
  expect(p.onSend).toHaveBeenCalledExactlyOnceWith('Keep the native contract', [], ['Control', 'Meta'].includes(gesture) ? 'steer' : 'send', expect.any(Function));
  expect(input).toHaveProperty('value', 'Keep the native contract');
  ui.rerender(<AgentComposer uploadPolicy={uploadCapabilities.upload_policy} {...p} />);
  expect(screen.getByRole('button', { name: 'Send' })).toBeTruthy();
});
it('keeps one disabled Stop after cancellation request until native running changes', () => {
  const p = props(); const ui = render(<AgentComposer uploadPolicy={uploadCapabilities.upload_policy} {...p} active />);
  fireEvent.click(screen.getByRole('button', { name: 'Stop' })); expect(p.onCancel).toHaveBeenCalledTimes(1);
  ui.rerender(<AgentComposer uploadPolicy={uploadCapabilities.upload_policy} {...p} active cancellationAvailable={false} />);
  expect(screen.getByRole('button', { name: 'Stop' })).toHaveProperty('disabled', true);
  ui.rerender(<AgentComposer uploadPolicy={uploadCapabilities.upload_policy} {...p} active disabled cancellationAvailable />);
  expect(screen.getByRole('button', { name: 'Stop' })).toHaveProperty('disabled', false);
});
it.each(['button', 'Enter'])('running command %s uses the selected typed command, never Queue or Steer', async gesture => {
  const p = props(); render(<AgentComposer uploadPolicy={uploadCapabilities.upload_policy} {...p} active />);
  const input = screen.getByLabelText('Message');
  fireEvent.change(input, { target: { value: '/mdl' } });
  expect(screen.queryByRole('button', { name: 'Queue' })).toBeNull();
  await act(async () => gesture === 'button' ? fireEvent.click(screen.getByRole('button', { name: 'Run command' })) : fireEvent.keyDown(input, { key: 'Enter' }));
  expect(p.onCommand).toHaveBeenCalledExactlyOnceWith('model'); expect(p.onSend).not.toHaveBeenCalled();
  expect(input).toHaveProperty('value', '/mdl');
  fireEvent.change(input, { target: { value: '/unknown' } });
  fireEvent.click(screen.getByRole('button', { name: 'Review command' }));
  expect((await screen.findByRole('alert')).textContent).toContain('Unsupported command');
  expect(input).toHaveProperty('value', '/unknown'); expect(p.onSend).not.toHaveBeenCalled();
});
it('IME, keyCode 229 and Shift+Enter cannot submit, including the command discovery path', () => {
  const p = props(); render(<AgentComposer uploadPolicy={uploadCapabilities.upload_policy} {...p} active />);
  const input = screen.getByLabelText('Message');
  for (const draft of ['text', '/mdl']) {
    fireEvent.change(input, { target: { value: draft } });
    fireEvent.keyDown(input, { key: 'Enter', isComposing: true });
    fireEvent.keyDown(input, { key: 'Enter', keyCode: 229 });
    fireEvent.keyDown(input, { key: 'Enter', shiftKey: true });
  }
  expect(p.onSend).not.toHaveBeenCalled(); expect(p.onCommand).not.toHaveBeenCalled();
});
it('an uploaded attachment cannot be discarded by command selection', async () => {
  const p = props(); const receipt = { session_id: 'A', batch_id: 'batch', name: 'note.txt', token: 'receipt' };
  render(<AgentComposer uploadPolicy={uploadCapabilities.upload_policy} {...p} active onUpload={async () => [{ receipt, file: { batch_id: 'batch', name: 'note.txt' }, path: '/note.txt' }]} />);
  await act(async () => fireEvent.change(screen.getByLabelText('Attach files'), { target: { files: [new File(['note'], 'note.txt')] } }));
  fireEvent.change(screen.getByLabelText('Message'), { target: { value: '/model' } });
  fireEvent.click(screen.getByRole('button', { name: 'Run command' }));
  expect((await screen.findByRole('alert')).textContent).toContain('Remove draft attachments');
  expect(screen.getByRole('button', { name: 'Remove note.txt' })).toBeTruthy();
  expect(p.onCommand).not.toHaveBeenCalled(); expect(p.onSend).not.toHaveBeenCalled();
});

// General Settings owns the persistent preference; the composer subscribes.
const preferSteer = () => {
  expect(screen.queryByRole('button', { name: /Enter while running/ })).toBeNull();
  act(() => composerPreferences().setBusyEnter('steer'));
};
it.each(['button', 'Enter', 'Control', 'Meta'])('Steer preference resolves %s and persists across remounts', async gesture => {
  const p = props(); const ui = render(<AgentComposer uploadPolicy={uploadCapabilities.upload_policy} {...p} active />); preferSteer();
  expect(localStorage.getItem(COMPOSER_PREFERENCE_KEY)).toBe('steer');
  ui.unmount(); render(<AgentComposer uploadPolicy={uploadCapabilities.upload_policy} {...p} active />);
  const input = screen.getByLabelText('Message'); fireEvent.change(input, { target: { value: 'exact draft' } });
  expect(screen.getByRole('button', { name: 'Steer' }).title).toBe('Steer · Enter (Ctrl/Cmd+Enter to Queue)');
  await act(async () => gesture === 'button' ? fireEvent.click(screen.getByRole('button', { name: 'Steer' }))
    : fireEvent.keyDown(input, { key: 'Enter', ctrlKey: gesture === 'Control', metaKey: gesture === 'Meta' }));
  expect(p.onSend).toHaveBeenCalledExactlyOnceWith('exact draft', [], ['Control', 'Meta'].includes(gesture) ? 'send' : 'steer', expect.any(Function));
});
it.each(['button', 'Enter', 'Control', 'Meta'])('idle %s stays Send with Steer preference', async gesture => {
  const p = props(); render(<AgentComposer uploadPolicy={uploadCapabilities.upload_policy} {...p} />); preferSteer();
  const input = screen.getByLabelText('Message'); fireEvent.change(input, { target: { value: 'idle' } });
  await act(async () => gesture === 'button' ? fireEvent.click(screen.getByRole('button', { name: 'Send' }))
    : fireEvent.keyDown(input, { key: 'Enter', ctrlKey: gesture === 'Control', metaKey: gesture === 'Meta' }));
  expect(p.onSend).toHaveBeenCalledExactlyOnceWith('idle', [], 'send', expect.any(Function));
});
it('Steer preference never turns a command or IME Enter into a prompt', () => {
  const p = props(); render(<AgentComposer uploadPolicy={uploadCapabilities.upload_policy} {...p} active />); preferSteer();
  const input = screen.getByLabelText('Message'); fireEvent.change(input, { target: { value: '/mdl' } });
  fireEvent.keyDown(input, { key: 'Enter', isComposing: true }); fireEvent.keyDown(input, { key: 'Enter', shiftKey: true });
  expect(p.onCommand).not.toHaveBeenCalled(); fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true });
  expect(p.onCommand).toHaveBeenCalledExactlyOnceWith('model'); expect(p.onSend).not.toHaveBeenCalled();
});
it.each(['busy', 'disabled', 'submitDisabled', 'upload'] as const)('Steer preference preserves the %s admission gate', async gate => {
  const p = props(); const ui = render(<AgentComposer uploadPolicy={uploadCapabilities.upload_policy} {...p} active />); preferSteer();
  const input = screen.getByLabelText('Message'); fireEvent.change(input, { target: { value: 'gated' } });
  let complete!: (value: []) => void;
  if (gate === 'upload') {
    ui.rerender(<AgentComposer uploadPolicy={uploadCapabilities.upload_policy} {...p} active onUpload={() => new Promise(resolve => { complete = resolve; })} />);
    fireEvent.change(screen.getByLabelText('Attach files'), { target: { files: [new File(['x'], 'gated.txt')] } });
  } else ui.rerender(<AgentComposer uploadPolicy={uploadCapabilities.upload_policy} {...p} active {...{ [gate]: true }} />);
  fireEvent.keyDown(input, { key: 'Enter' }); fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true });
  fireEvent.keyDown(input, { key: 'Enter', metaKey: true });
  expect(p.onSend).not.toHaveBeenCalled(); expect(input).toHaveProperty('value', 'gated');
  if (gate === 'upload') await act(async () => complete([]));
});
it('denied preference writes keep the Composer usable', async () => {
  const p = props(); render(<AgentComposer uploadPolicy={uploadCapabilities.upload_policy} {...p} active />);
  vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw Error('denied'); }); preferSteer();
  fireEvent.change(screen.getByLabelText('Message'), { target: { value: 'usable' } });
  await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Steer' })));
  expect(p.onSend).toHaveBeenCalledExactlyOnceWith('usable', [], 'steer', expect.any(Function));
});


it('prepares Send without locking the draft or admitting any submission gesture', async () => {
  const p = props();
  const ui = render(<AgentComposer {...p} submitPending/>);
  const input = screen.getByLabelText('Message');
  const preparing = screen.getByRole('button', { name: 'Preparing to send…' });
  expect(preparing).toHaveProperty('disabled', true);
  expect(preparing.getAttribute('aria-busy')).toBe('true');
  expect(preparing.getAttribute('data-sending')).toBeNull();
  expect(input).toHaveProperty('readOnly', false);
  expect(input).toHaveProperty('disabled', false);
  fireEvent.change(input, { target: { value: 'Editable pending draft' } });
  await act(async () => {
    fireEvent.click(preparing);
    fireEvent.keyDown(input, { key: 'Enter' });
    fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true });
    fireEvent.keyDown(input, { key: 'Enter', metaKey: true });
  });
  expect(p.onSend).not.toHaveBeenCalled();
  ui.rerender(<AgentComposer {...p}/>);
  expect(screen.getByRole('button', { name: 'Send' })).toHaveProperty('disabled', false);
  expect(input).toHaveProperty('value', 'Editable pending draft');
  expect(p.onSend).not.toHaveBeenCalled();
  ui.rerender(<AgentComposer {...p} submitPending active/>);
  expect(screen.getByRole('button', { name: 'Stop' })).toHaveProperty('disabled', false);
  expect(screen.queryByRole('button', { name: 'Preparing to send…' })).toBeNull();
  ui.rerender(<AgentComposer {...p} submitPending busy/>);
  expect(screen.getByRole('button', { name: 'Sending…' }).getAttribute('data-sending')).toBe('true');
});

it('advertises and executes empty-draft Ctrl/Cmd+Enter steer-all only when eligible', async () => {
  const p = props();
  const onSteerQueue = vi.fn();
  const ui = render(<AgentComposer {...p} active hasQueuedMessages onSteerQueue={onSteerQueue}/>);
  const input = screen.getByLabelText('Message');
  expect(input.getAttribute('placeholder')).toBe('Cmd/Ctrl+Enter steers all queued messages');

  // Repeat Enter is ignored; Ctrl/Cmd+Enter steers all queued messages instead of sending.
  fireEvent.keyDown(input, { key: 'Enter', metaKey: true, repeat: true });
  expect(onSteerQueue).not.toHaveBeenCalled();
  fireEvent.keyDown(input, { key: 'Enter', metaKey: true });
  fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true });
  expect(onSteerQueue).toHaveBeenCalledTimes(2);
  expect(p.onSend).not.toHaveBeenCalled();

  // Plain Enter never steers the queue, even under Steer busyEnterBehavior.
  ui.rerender(<AgentComposer {...p} active hasQueuedMessages busyEnterBehavior="steer" onSteerQueue={onSteerQueue}/>);
  fireEvent.keyDown(input, { key: 'Enter' });
  expect(onSteerQueue).toHaveBeenCalledTimes(2);
  expect(p.onSend).not.toHaveBeenCalled();

  // An open command menu withholds both the contextual hint and the gesture.
  fireEvent.click(screen.getByRole('button', { name: 'Add' }));
  expect(input.getAttribute('placeholder')).toBe('Give this Session a task…');
  fireEvent.keyDown(input, { key: 'Enter', metaKey: true });
  expect(onSteerQueue).toHaveBeenCalledTimes(2);
  fireEvent.keyDown(input, { key: 'Escape' });
  expect(input.getAttribute('placeholder')).toBe('Cmd/Ctrl+Enter steers all queued messages');

  // Explicit placeholder overrides the hint; idle/no-queue/disabled/submitDisabled withhold both.
  ui.rerender(<AgentComposer {...p} active hasQueuedMessages onSteerQueue={onSteerQueue} placeholder="Custom hint"/>);
  expect(input.getAttribute('placeholder')).toBe('Custom hint');

  for (const override of [
    { active: false, hasQueuedMessages: true },
    { active: true, hasQueuedMessages: false },
    { active: true, hasQueuedMessages: true, disabled: true },
    { active: true, hasQueuedMessages: true, submitDisabled: true },
    { active: true, hasQueuedMessages: true, onSteerQueue: undefined },
  ]) {
    ui.rerender(<AgentComposer {...p} onSteerQueue={onSteerQueue} {...override}/>);
    expect(input.getAttribute('placeholder')).toBe('Give this Session a task…');
    fireEvent.keyDown(input, { key: 'Enter', metaKey: true });
  }
  expect(onSteerQueue).toHaveBeenCalledTimes(2);
  expect(p.onSend).not.toHaveBeenCalled();
});

it('draft content and attachments outrank the queue on Ctrl/Cmd+Enter', async () => {
  const p = props();
  const onSteerQueue = vi.fn();
  render(<AgentComposer {...p} uploadPolicy={uploadCapabilities.upload_policy} active hasQueuedMessages onSteerQueue={onSteerQueue}/>);
  const input = screen.getByLabelText('Message');
  fireEvent.change(input, { target: { value: 'Steer this draft' } });
  expect(input.getAttribute('placeholder')).toBe('Give this Session a task…');
  await act(async () => { fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true }); });
  expect(p.onSend).toHaveBeenCalledExactlyOnceWith('Steer this draft', [], 'steer', expect.any(Function));
  expect(onSteerQueue).not.toHaveBeenCalled();
});

it('keeps Stop beside the sending control while a running draft waits for acceptance', async () => {
  let finish!: (accepted: boolean) => void;
  const p = props();
  const onSend = vi.fn(() => new Promise<boolean>(resolve => { finish = resolve; }));
  render(<AgentComposer {...p} active onSend={onSend}/>);
  fireEvent.change(screen.getByLabelText('Message'), { target: { value: 'Queue this' } });
  fireEvent.click(screen.getByRole('button', { name: 'Queue' }));
  const sending = screen.getByRole('button', { name: 'Sending…' });
  expect(sending).toHaveProperty('disabled', true);
  expect(screen.getByRole('button', { name: 'Stop' })).toHaveProperty('disabled', false);
  fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
  expect(p.onCancel).toHaveBeenCalledTimes(1);
  expect(onSend).toHaveBeenCalledOnce();
  await act(async () => finish(false));
  expect(screen.queryByRole('button', { name: 'Stop' })).toBeNull();
  expect(screen.getByRole('button', { name: 'Queue' })).toHaveProperty('disabled', false);
});

it('explains Enter while draft uploads are unresolved and does not send', async () => {
  const p = props();
  let complete!: (value: []) => void;
  render(<AgentComposer uploadPolicy={uploadCapabilities.upload_policy} {...p} active onUpload={() => new Promise(resolve => { complete = resolve; })}/>);
  fireEvent.change(screen.getByLabelText('Message'), { target: { value: 'with file' } });
  fireEvent.change(screen.getByLabelText('Attach files'), { target: { files: [new File(['x'], 'note.txt')] } });
  fireEvent.keyDown(screen.getByLabelText('Message'), { key: 'Enter' });
  expect((await screen.findByRole('alert')).textContent).toContain('Resolve draft uploads before sending');
  expect(p.onSend).not.toHaveBeenCalled();
  await act(async () => complete([]));
});
