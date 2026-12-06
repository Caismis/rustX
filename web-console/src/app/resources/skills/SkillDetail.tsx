import { useEffect, useId, useRef, useState, type ChangeEvent } from 'react';
import type { PluginProvenance, SkillDisplay, SkillDisplayWrite, SkillIconMediaType, SkillIconUpload, SourceScope, SourceTarget } from '../../../../../protocol/app-server/v87';
import type { AppServerClient } from '../../../client/app-server';
import { useTranslation } from '../../../locale/react';
import { Button } from '../../../presentation/primitives/Button';
import { IconTrashOutline16 } from '../../../presentation/primitives/icons';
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
import { Input as TextInput } from '@/presentation/primitives/Input';
import { Textarea } from '@/components/ui/textarea';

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

/** In-page skill detail: native instructions are read-only, while the display
 * metadata (name, short description, icon) stages into the page transaction
 * and commits through the shared page footer. */
export function SkillDetail({ client, target, executionSession, name, display, owner, write, onDelete, close, bodyDisabled = false, provenance, openPlugin }: {
  client: AppServerClient; target: SourceTarget; executionSession?: string; name: string;
  display?: SkillDisplay | null; owner: SourceScope;
  write?: SkillDisplayWriter;
  onDelete?: () => void; close: () => void; bodyDisabled?: boolean;
  provenance?: PluginProvenance | null; openPlugin?: (focus: PluginFocus) => void;
}) {
  const tx = useTranslation();
  const guard = useNavigationGuard();
  const page = usePageTransaction();
  const setLocal = page?.setLocal;
  const [content, setContent] = useState<{ text: string; path: string; description: string; owner: SourceScope; plugin?: PluginProvenance | null }>();
  const [error, setError] = useState('');
  useEffect(() => {
    setError(''); setContent(undefined);
    let alive = true;
    const generation = client.getSnapshot().generation;
    const current = () => alive && client.getSnapshot().generation === generation;
    void (async () => {
      let offset = '0', revision: string | undefined, text = '';
      const decoder = new TextDecoder();
      do {
        const { content } = await client.request({ method: 'skills/read', params: { target, execution_session: executionSession, name, kind: 'instructions', offset, max_bytes: 65536, expected_revision: revision } }, 'skill_content', undefined, current);
        if (!current()) return;
        const bytes = Uint8Array.from(atob(content.data_base64), char => char.charCodeAt(0));
        text += decoder.decode(bytes, { stream: content.next_offset != null });
        revision = content.revision;
        if (content.next_offset == null) {
          const { location, description } = content.skill.catalog;
          setContent({ text: splitFrontmatter(text)?.body ?? text, path: location, description, owner: content.skill.provenance.source, plugin: content.skill.provenance.plugin });
          return;
        }
        offset = content.next_offset;
      } while (current());
    })().catch(error => { if (current()) setError(String(error)); });
    return () => { alive = false; };
  }, [client, target, executionSession, name]);

  // After acknowledgement the catalog can still show the pre-save revision.
  // Keep subsequent field edits separate so the matching listing can supply
  // all untouched fields, including the path generated for an uploaded icon.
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
    return setLocal?.(editable && changed,
      editable ? async () => {
        if (!changed || saving || reading) return;
        setSaving(true);
        try {
          let fields = display.revision === expected_revision ? display.authored : base.authored;
          if (pending?.uploaded && display.revision !== expected_revision) {
            // Save was pressed again before the catalog caught up. Read the
            // descriptor for normalized fields; the write still uses our fence.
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
      editable ? () => {
        if (display !== pending?.catalog) { setBase(display); setPending(undefined); }
        setEdits({}); setSelectedImage(undefined); setFailure('');
      } : undefined);
  }, [setLocal, base, pending, edits, selectedImage, display, changed, write, saving, reading, client, target, name, tx]);

  const title = display?.authored.display_name ?? name;
  const plugin = provenance ?? content?.plugin;
  const editable = !plugin && !!write && !!display?.revision;
  return <SettingsPageShell title={title} className={`${settingsContentCss.settings} ${settingsContentCss.page} min-w-0 [&_input:not([type=checkbox])]:min-w-[180px]`}
    bodyDisabled={bodyDisabled}
    breadcrumb={<SettingsBackButton label={tx('resources:skills.title')} current={title} onClick={() => guard.guard(close)} />}
    footer={editable ? <PageTransactionFooter /> : null}>
    <div className="flex items-center gap-[14px] min-w-0">
      <SkillIcon icon={preview ?? display?.icon} size={48} />
      <div className="flex-1 min-w-0 flex flex-wrap items-baseline gap-x-[12px] gap-y-[4px] [&_code]:min-w-0 [&_code]:wrap-anywhere [&_code]:[font:12px/18px_var(--ds-font-family-code)] [&_code]:[color:var(--dsw-alias-label-secondary)]">
        <span className="flex-none px-[8px] py-[2px] rounded-[var(--dsw-radius-md)] bg-[var(--dsw-alias-bg-layer-3)] [color:var(--dsw-alias-label-secondary)] text-[12px] leading-[18px]">{tx(owner === 'user' ? 'resources:scope.global' : 'resources:scope.workspace')}</span>
        {content?.path && <code>{content.path}</code>}
      </div>
      {!plugin && onDelete && <Button variant="outline" size="sm" icon={<IconTrashOutline16 />} onClick={onDelete}>{tx('resources:skills.delete')}</Button>}
    </div>
    {plugin && <PluginProvenanceLink provenance={plugin} open={openPlugin} />}
    {editable && <SettingsGroup title={tx('resources:skills.edit-display')}>
      <SettingsRow label={tx('resources:skills.display-name')}>
        <TextInput value={draft.display_name ?? ''} maxLength={128} aria-label={tx('resources:skills.display-name')} disabled={saving}
          onChange={event => update('display_name', event.target.value)} />
      </SettingsRow>
      <SettingsRow label={tx('resources:skills.short-description')} vertical>
        <Textarea value={draft.short_description ?? ''} rows={2} maxLength={1024} aria-label={tx('resources:skills.short-description')} disabled={saving}
          onChange={event => update('short_description', event.target.value)} />
      </SettingsRow>
      <SettingsRow label={tx('resources:skills.icon')} vertical description={iconLabel}>
        <div className="flex items-center flex-wrap gap-[6px]">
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
        <div className="grid gap-[10px] [&_label]:grid [&_label]:gap-[4px] [&_label]:text-[13px]" id={iconSectionId}>
          <label>{tx('resources:skills.small-icon-path')}
            <TextInput value={draft.icon_small ?? ''} spellCheck={false} maxLength={1024} disabled={saving}
              onChange={event => update('icon_small', event.target.value)} /></label>
          <label>{tx('resources:skills.large-icon-path')}
            <TextInput value={draft.icon_large ?? ''} spellCheck={false} maxLength={1024} disabled={saving}
              onChange={event => update('icon_large', event.target.value)} /></label>
        </div>
      </SettingsRow>
      {failure && <p role="alert" className="[color:var(--dsw-alias-state-error-primary)] text-[13px]">{failure}</p>}
    </SettingsGroup>}
    <SettingsGroup title={tx('resources:skills.instructions')}>
      <div className="px-[16px] py-[14px]">
        {error ? <p role="alert">{error}</p> : content ? <>
          {!!content.description && <p className="mt-0 mx-0 mb-[8px] text-[13px] leading-[20px]">{content.description}</p>}
          {content.text.trim() ? <MarkdownText text={content.text} /> : <p>{tx('resources:skills.empty-instructions')}</p>}
        </> : <DocumentLinesSkeleton label={tx('resources:loading')} />}
      </div>
    </SettingsGroup>
  </SettingsPageShell>;
}
