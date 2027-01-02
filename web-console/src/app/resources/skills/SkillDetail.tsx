import { useEffect, useId, useRef, useState, type ReactNode, type ChangeEvent } from 'react';
import { Modal } from '../../../presentation/primitives/Modal';
import { useCopyFeedback } from '../../../presentation/primitives/use-copy-feedback';
import { CheckIcon, CopyIcon, FileTextIcon, XIcon, Trash2Icon } from 'lucide-react';
import type { PluginProvenance, SkillDescriptor, SkillDisplay, SkillDisplayWrite, SkillIconMediaType, SkillIconUpload, SourceScope, SourceTarget } from '../../../../../protocol/app-server/v109';
import type { AppServerClient } from '../../../client/app-server';
import { useTranslation } from '../../../locale/react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Textarea } from '@/components/ui/textarea';
import { MarkdownText } from '../../../presentation/markdown/MarkdownText';
import { DocumentLinesSkeleton } from '../../../presentation/primitives/Skeleton';
import { SettingsBackButton, SettingsPageShell, SettingsGroup, SettingsRow } from '../../../presentation/settings/SettingsPageShell';
import { settingsContentCss } from '../../../presentation/settings/settingsContentCss';
import { splitFrontmatter } from '../../components/workbench-documents/frontmatter';
import { PageTransactionFooter, usePageTransaction } from '../../settings/forms/bridge';
import { useNavigationGuard } from '../../settings/forms/guard';
import { IconPicker } from '../../workflows/ui/WorkflowIcon';
import { SkillIcon, skillAssetUrl } from './SkillIcon';
import { PluginProvenanceLink } from '../plugins/PluginProvenanceLink';
import type { PluginFocus } from '../types';

/** The display write fences its own compare-and-set: `expected_revision` is
 * the authoritative revision the draft was seeded from — supplied per call,
 * never captured at bind time, so a second save fences the post-write
 * revision and an external advance surfaces as a CAS conflict instead of
 * being silently overwritten. */
export type SkillDisplayWriter = (authored: SkillDisplayWrite, upload: SkillIconUpload | undefined,
  transaction: { expected_revision: string; committed: (revision: string) => void }) => Promise<void>;

function cleanDisplay(draft: SkillDisplayWrite): SkillDisplayWrite {
  return Object.fromEntries(Object.entries(draft).flatMap(([key, value]) => {
    const text = value?.trim();
    return text ? [[key, text]] : [];
  }));
}

const MAX_ICON_BYTES = 32 * 1024;
const IMAGE_TYPES: Readonly<Record<string, SkillIconMediaType>> = {
  png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', webp: 'image/webp', svg: 'image/svg+xml',
};

type SkillRead = { client: AppServerClient; target: SourceTarget; executionSession?: string; name: string };

// The instruction revision only fences pagination. A name can resolve to a
// different package between discovery and the first read.
export function skillPreviewIdentity(skill?: SkillDescriptor) {
  if (!skill) return '';
  const { catalog, provenance, metadata_revision, operation_revision, display } = skill;
  return JSON.stringify([catalog.name, catalog.location, provenance.source, provenance.location,
    provenance.plugin, metadata_revision, operation_revision, display?.revision]);
}

// A standalone file has no package revision. Each completed list publishes a
// new array, even when the frontmatter is identical and only the body changed.
type CatalogObservation = readonly SkillDescriptor[];

function useSkillContent({ client, target, executionSession, name }: SkillRead, expected?: string, observation?: CatalogObservation) {
  const tx = useTranslation();
  const [changed, setChanged] = useState(false);
  const [content, setContent] = useState<{ expected?: string; observation?: CatalogObservation; text: string; path: string; description: string; owner: SourceScope; plugin?: PluginProvenance | null }>();
  const [error, setError] = useState('');
  const directory = target.kind === 'workspace' ? target.directory : undefined;
  useEffect(() => {
    const target: SourceTarget = directory === undefined ? { kind: 'user' } : { kind: 'workspace', directory };
    setError(''); setContent(undefined); setChanged(false);
    let alive = true;
    const generation = client.getSnapshot().generation;
    const current = () => alive && client.getSnapshot().generation === generation;
    void (async () => {
      let offset = '0', revision: string | undefined, text = '';
      const decoder = new TextDecoder();
      do {
        const { content } = await client.request({ method: 'skills/read', params: { target, execution_session: executionSession, name, kind: 'instructions', offset, max_bytes: 65536, expected_revision: revision } }, 'skill_content', undefined, current);
        if (!current()) return;
        if (expected !== undefined && (!expected || skillPreviewIdentity(content.skill) !== expected)) {
          setChanged(true);
          return;
        }
        const bytes = Uint8Array.from(atob(content.data_base64), char => char.charCodeAt(0));
        text += decoder.decode(bytes, { stream: content.next_offset != null });
        revision = content.revision;
        if (content.next_offset == null) {
          const { location, description } = content.skill.catalog;
          setContent({ expected, observation, text: splitFrontmatter(text)?.body ?? text, path: location, description, owner: content.skill.provenance.source, plugin: content.skill.provenance.plugin });
          return;
        }
        offset = content.next_offset;
      } while (current());
    })().catch(error => { if (current()) setError(String(error)); });
    return () => { alive = false; };
  }, [client, directory, executionSession, name, expected, observation]);

  return { content: content?.expected === expected && content?.observation === observation ? content : undefined, error: changed ? tx('resources:skills.preview-changed') : error };
}

export function SkillPreview({ identity, observation, title, scope, display, controls, close, references, ...read }: SkillRead & {
  references: string[]; identity: string; observation?: CatalogObservation; title: string; scope: string; display?: SkillDisplay | null; controls: ReactNode; close: () => void;
}) {
  const tx = useTranslation();
  const { content, error } = useSkillContent(read, identity, observation);
  const { copied, onCopy } = useCopyFeedback(content?.path ?? '');
  const copyLabel = tx(copied ? 'trajectory:copied' : 'trajectory:copy.copy-path');
  return <Modal open headless title={title} onClose={close} className="w-[min(580px,100%)]! gap-4! rounded-2xl! p-4! sm:p-6!">
    <div className="flex shrink-0 items-start justify-between gap-2">
      <span className="flex size-11 shrink-0 items-center justify-center rounded-xl border border-border">
        <SkillIcon icon={display?.icon} size={24} />
      </span>
      <div className="flex min-w-0 flex-wrap items-center justify-end gap-1">
        {content && controls}
        <Button type="button" variant="ghost" size="icon-sm" data-modal-autofocus aria-label={tx('resources:close')} onClick={close}><XIcon /></Button>
      </div>
    </div>
    <div className="min-h-0 overflow-y-auto wrap-anywhere">
      <div className="flex flex-wrap items-baseline gap-x-2">
        <h2 className="m-0 text-xl font-semibold">{title}</h2>
        <span className="text-sm text-muted-foreground">{scope}</span>
      </div>
      {content && references.length > 0 && <p className="mt-2 mb-0 text-sm text-muted-foreground">
        {tx('resources:skills.references', { p0: references.join(', ') })}
      </p>}
      {content?.description && <p className="mt-2 mb-0 text-sm leading-6 text-muted-foreground">{content.description}</p>}
      {error ? <p role="alert">{error}</p> : content ?
        <div className="mt-4 max-h-[min(310px,45dvh)] overflow-auto rounded-xl border border-border bg-muted/50 p-4 text-sm">
          {content.text.trim() ? <MarkdownText text={content.text} /> : <p className="m-0 text-sm text-muted-foreground">{tx('resources:skills.empty-instructions')}</p>}
        </div> : <DocumentLinesSkeleton label={tx('resources:loading')} />}
    </div>
    {content?.path && <div className="flex shrink-0 items-center gap-2 text-xs text-muted-foreground">
      <FileTextIcon className="size-4 shrink-0" aria-hidden="true" />
      <span className="min-w-0 flex-1 truncate" dir="rtl" title={content.path}><bdi>{content.path}</bdi></span>
      <Button type="button" size="icon-sm" variant="ghost" title={copyLabel} aria-label={copyLabel} onClick={onCopy}>
        {copied ? <CheckIcon /> : <CopyIcon />}
      </Button>
    </div>}
  </Modal>;
}

/** In-page skill detail: native instructions are read-only, while the display
 * metadata (name, short description, icon) stages into the page transaction
 * and commits through the shared page footer. */
export function SkillDetail({ identity, client, target, executionSession, name, display, owner, write, onDelete, close, bodyDisabled = false, provenance, openPlugin }: {
  client: AppServerClient; target: SourceTarget; executionSession?: string; name: string;
  identity: string; display?: SkillDisplay | null; owner: SourceScope;
  write?: SkillDisplayWriter;
  onDelete?: () => void; close: () => void; bodyDisabled?: boolean;
  provenance?: PluginProvenance | null; openPlugin?: (focus: PluginFocus) => void;
}) {
  const tx = useTranslation();
  const guard = useNavigationGuard();
  const page = usePageTransaction();
  const setLocal = page?.setLocal;
  const { content, error } = useSkillContent({ client, target, executionSession, name }, identity);
  const [base, setBase] = useState<SkillDisplay | null | undefined>(display);
  const [pending, setPending] = useState<{ catalog: SkillDisplay; uploaded: boolean }>();
  const [edits, setEdits] = useState<SkillDisplayWrite>({});
  const authored = base?.authored;
  const draft = { ...authored, ...edits };
  const [selectedImage, setSelectedImage] = useState<{ name: string; upload: SkillIconUpload }>();
  const [reading, setReading] = useState(false);
  const [failure, setFailure] = useState('');
  const fileInput = useRef<HTMLInputElement>(null);
  const [saving, setSaving] = useState(false);
  const iconSectionId = useId();

  const update = (key: keyof SkillDisplayWrite, value: string) => {
    setEdits(current => ({ ...current, [key]: value }));
    if (key === 'icon_small' || key === 'icon_large') { setSelectedImage(undefined); setFailure(''); }
  };
  const clean = cleanDisplay(draft);
  const changed = !!selectedImage || (Object.keys(edits) as (keyof SkillDisplayWrite)[])
    .some(key => (authored?.[key] ?? undefined) !== clean[key]);
  useEffect(() => {
    if (saving || !display?.revision || base === display) return;
    if (base?.revision !== display.revision) {
      if (changed || display === pending?.catalog) return;
      setEdits({});
      setFailure('');
    }
    setBase(display);
    setPending(undefined);
  }, [display, base, pending, changed, saving]);
  const pathsChanged = clean.icon_small !== authored?.icon_small || clean.icon_large !== authored?.icon_large;
  const assetPath = clean.icon_small ?? clean.icon_large;
  const preview = selectedImage ? { kind: 'asset' as const, ...selectedImage.upload }
    : !pathsChanged && display?.icon?.kind === 'asset' ? display.icon
      : clean.icon ? { kind: 'iconify' as const, name: clean.icon } : undefined;
  const iconLabel = selectedImage ? selectedImage.name
    : assetPath ? tx('resources:skills.asset-icon') : clean.icon ?? tx('resources:skills.default-icon');
  const setIcon = (iconName?: string) => {
    setEdits(current => ({ ...current, icon: iconName, icon_small: undefined, icon_large: undefined }));
    setSelectedImage(undefined); setFailure('');
  };
  const chooseImage = async (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.currentTarget.files?.[0];
    event.currentTarget.value = '';
    if (!file) return;
    const extension = file.name.split('.').at(-1)?.toLowerCase() ?? '';
    const mediaType = Object.hasOwn(IMAGE_TYPES, extension) ? IMAGE_TYPES[extension] : undefined;
    if (!mediaType || !file.size || file.size > MAX_ICON_BYTES) { setFailure(tx('resources:skills.upload-invalid')); return; }
    setReading(true); setFailure('');
    try {
      const bytes = new Uint8Array(await file.arrayBuffer());
      let binary = '';
      for (let offset = 0; offset < bytes.length; offset += 8192) {
        binary += String.fromCharCode(...bytes.subarray(offset, offset + 8192));
      }
      const upload = { media_type: mediaType, data_base64: btoa(binary) };
      const image = new Image();
      image.src = skillAssetUrl(upload);
      await image.decode();
      setSelectedImage({ name: file.name, upload });
    } catch { setFailure(tx('resources:skills.upload-invalid')); }
    finally { setReading(false); }
  };

  useEffect(() => {
    const expected_revision = base?.revision;
    const editable = !!write && !!display?.revision && !!expected_revision;
    return setLocal?.(changed,
      editable ? async () => {
        if (!changed || saving || reading) return;
        setSaving(true);
        try {
          let fields = display.revision === expected_revision ? display.authored : base.authored;
          if (pending?.uploaded && display.revision !== expected_revision) {
            const generation = client.getSnapshot().generation;
            const current = () => client.getSnapshot().generation === generation;
            const { content } = await client.request({ method: 'skills/read', params: {
              target, execution_session: executionSession, name, kind: 'metadata', offset: '0', max_bytes: 1,
            } }, 'skill_content', undefined, current);
            if (!current()) throw new Error(tx('resources:scope.unavailable'));
            if (content.skill.display?.revision !== expected_revision) throw new Error(tx('settings:unsaved.save-conflict'));
            fields = content.skill.display.authored;
          }
          const submitted = cleanDisplay({ ...fields, ...edits });
          await write(submitted, selectedImage?.upload, { expected_revision, committed: revision => {
            setBase({ revision, authored: submitted });
            setPending({ catalog: display, uploaded: !!selectedImage });
            setEdits({});
            setSelectedImage(undefined);
            setFailure('');
          } });
        } catch (error) { setFailure(String(error)); }
        finally { setSaving(false); }
      } : undefined,
      () => {
        if (display !== pending?.catalog) { setBase(display); setPending(undefined); }
        setEdits({}); setSelectedImage(undefined); setFailure('');
      });
  }, [setLocal, base, pending, edits, selectedImage, display, changed, write, saving, reading, client, target, name, tx]);

  const title = display?.authored.display_name ?? name;
  const plugin = provenance ?? content?.plugin;
  const editable = !plugin && !!write && !!display?.revision;
  const retainDraft = changed && !editable;
  return <SettingsPageShell title={title} className={`${settingsContentCss.settings} ${settingsContentCss.page} min-w-0`}
    bodyDisabled={bodyDisabled}
    breadcrumb={<SettingsBackButton label={tx('resources:skills.title')} current={title} onClick={() => guard.guard(close)} />}
    footer={editable || retainDraft ? <PageTransactionFooter /> : null}>
    <div className="flex flex-wrap items-center gap-3.5 min-w-0">
      <SkillIcon icon={preview ?? display?.icon} size={48} />
      <div className="flex-1 min-w-0 flex flex-wrap items-center gap-x-3 gap-y-1">
        <Badge variant="outline" size="sm">{tx(owner === 'user' ? 'resources:scope.global' : 'resources:scope.workspace')}</Badge>
        {content?.path && <code className="min-w-0 wrap-anywhere font-mono text-xs text-muted-foreground">{content.path}</code>}
      </div>
      {!plugin && onDelete && <Button variant="outline" size="sm" onClick={onDelete}>
        <Trash2Icon className="size-3.5" aria-hidden="true" />
        <span>{tx('resources:skills.delete')}</span>
      </Button>}
    </div>
    {plugin && <PluginProvenanceLink provenance={plugin} open={openPlugin} />}
    {retainDraft && <p role="alert">{tx('settings:unsaved.save-conflict')}</p>}
    {(editable || retainDraft) && <SettingsGroup title={tx('resources:skills.edit-display')}>
      <SettingsRow label={tx('resources:skills.display-name')} vertical>
        <Input value={draft.display_name ?? ''} maxLength={128} aria-label={tx('resources:skills.display-name')} disabled={saving}
          onChange={event => update('display_name', event.target.value)} />
      </SettingsRow>
      <SettingsRow label={tx('resources:skills.short-description')} vertical>
        <Textarea value={draft.short_description ?? ''} rows={2} maxLength={1024} aria-label={tx('resources:skills.short-description')} disabled={saving}
          onChange={event => update('short_description', event.target.value)} />
      </SettingsRow>
      <SettingsRow label={tx('resources:skills.icon')} vertical description={iconLabel}>
        <div className="flex items-center flex-wrap gap-2">
          <input ref={fileInput} type="file" hidden accept=".png,.jpg,.jpeg,.webp,.svg"
            aria-label={tx('resources:skills.upload-image')} onChange={event => void chooseImage(event)} />
          <Button variant="outline" size="sm" disabled={reading || saving} onClick={() => fileInput.current?.click()}>
            {tx('resources:skills.upload-image')}
          </Button>
          <IconPicker value={clean.icon ?? ''} label={tx('resources:skills.choose-iconify')}
            onChange={setIcon} disabled={reading || saving} />
          {(selectedImage || assetPath || clean.icon) && <Button variant="ghost" size="sm" disabled={saving} onClick={() => setIcon()}>
            {tx('resources:skills.clear-icon')}
          </Button>}
        </div>
      </SettingsRow>
      <SettingsRow label={tx('resources:skills.asset-paths')} vertical>
        <div className="grid gap-2.5" id={iconSectionId}>
          <label className="grid gap-1.5 text-[13px] font-medium text-foreground">{tx('resources:skills.small-icon-path')}
            <Input value={draft.icon_small ?? ''} spellCheck={false} maxLength={1024} disabled={saving}
              onChange={event => update('icon_small', event.target.value)} /></label>
          <label className="grid gap-1.5 text-[13px] font-medium text-foreground">{tx('resources:skills.large-icon-path')}
            <Input value={draft.icon_large ?? ''} spellCheck={false} maxLength={1024} disabled={saving}
              onChange={event => update('icon_large', event.target.value)} /></label>
        </div>
      </SettingsRow>
      {failure && <p role="alert" className="m-0 text-destructive-foreground text-[13px]">{failure}</p>}
    </SettingsGroup>}
    <SettingsGroup title={tx('resources:skills.instructions')}>
      <div className="py-2">
        {error ? <p role="alert" className="m-0 text-destructive-foreground text-sm">{error}</p> : content ? <>
          {!!content.description && <p className="mt-0 mx-0 mb-2 text-[13px] leading-5 text-muted-foreground">{content.description}</p>}
          {content.text.trim() ? <MarkdownText text={content.text} /> : <p className="m-0 text-sm text-muted-foreground">{tx('resources:skills.empty-instructions')}</p>}
        </> : <DocumentLinesSkeleton label={tx('resources:loading')} />}
      </div>
    </SettingsGroup>
  </SettingsPageShell>;
}
