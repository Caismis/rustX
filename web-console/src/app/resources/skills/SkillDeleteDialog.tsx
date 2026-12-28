import { useRef, useState } from 'react';
import { useTranslation } from '../../../locale/react';
import { Button } from '@/components/ui/button';
import { Modal } from '../../../presentation/primitives/Modal';

export function SkillDeleteDialog({ name, scope, path, inheritedPath, remove, close }: {
  name: string; scope: string; path: string; inheritedPath?: string; remove: () => Promise<void>; close: () => void;
}) {
  const tx = useTranslation();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const submitting = useRef(false);
  const dismiss = () => { if (!submitting.current) close(); };
  const submit = async () => {
    if (submitting.current || failed) return;
    submitting.current = true;
    setBusy(true);
    try {
      await remove();
      close();
    } catch {
      setFailed(true);
    } finally {
      submitting.current = false;
      setBusy(false);
    }
  };
  return <Modal open onClose={dismiss} title={tx(inheritedPath ? 'resources:skills.restore-title' : 'resources:skills.delete-title')} closeLabel={tx('resources:close')}
    description={tx('resources:skills.delete-body', { p0: name, p1: scope })}
    footer={<div className="flex items-center gap-2">
      <Button variant="outline" size="sm" disabled={busy} onClick={dismiss}>{tx('resources:cancel')}</Button>
      <Button variant="destructive" size="sm" disabled={busy || failed} onClick={() => void submit()}>{tx(inheritedPath ? 'resources:skills.restore' : 'resources:skills.delete')}</Button>
    </div>}>
    <div className="grid min-w-0 gap-2">
      <code className="font-mono text-[13px] text-muted-foreground wrap-anywhere">{path}</code>
      {inheritedPath && <>
        <span className="text-sm font-medium">{tx('resources:skills.restore-body')}</span>
        <code className="font-mono text-[13px] text-muted-foreground wrap-anywhere">{inheritedPath}</code>
      </>}
      {failed && <p role="alert" className="m-0 text-xs text-destructive-foreground">{tx('resources:skills.delete-failed')}</p>}
    </div>
  </Modal>;
}
