import { useLayoutEffect, useEffect, useId, useMemo, useRef, useState } from 'react';
import type { Box3, Object3D } from 'three';
import { useLocale } from '../../../../locale/react';
import { en, zh } from '../../../../locale/dictionaries/geometry';
import type { PreviewViewState, PreviewViewStateProps } from '../../../../presentation/right-panel/preview-view-state';
import { geometryFormat } from './format';
import { importGlb } from './glb';
import type { GeometrySource } from '../../../../../shared/geometry-source';
import { parseGeometry, parseGeometryStream } from './parse';
import { disposeScene } from './scene-resources';
import { sectionAxes, sectionCenter, type Section } from './section';
import { GeometryError, type GeometryFailure } from './limits';
import type { GeometryImportStage } from './stages';
import { GeometryLoading } from '../GeometryLoading';
import { mountGeometry, prepareGeometryGraphics, type Part, type Projection, type StandardView, type NavigationMode } from './viewport';
import type { Inspection } from './structure';
import type { OutlineStatus } from './outlines';
import { GeometryCubeGlyph, GeometryViewGlyph } from './GeometryViewGlyph';
import { cameraFromPose, progressivePresentation } from './progressive';
import { PartsTree } from './PartsTree';
import { Button } from '@/components/ui/button';
import { Menu } from '../../../../presentation/primitives/Menu';
import { Tooltip } from '../../../../presentation/primitives/Tooltip';
import { IconChecklistOutline14, IconCloseOutline16, IconLoadingOutline16, IconRefreshOutline16 } from '../../../../presentation/primitives/icons';
import { geometryPreviewCss } from './geometryPreviewCss';

export interface GeometryPreviewProps extends PreviewViewStateProps { visible?: boolean; bytes?: Uint8Array<ArrayBuffer>; source?: GeometrySource; name: string; previewFormat?: 'glb'; copyId: string; signal: AbortSignal; current: () => boolean; takeSource?: () => Uint8Array<ArrayBuffer> | undefined; releaseSource?: () => void; onGeometryRetire: (geometry: NonNullable<PreviewViewState['geometry']>) => void }
export default function GeometryPreview({ bytes, source, name, previewFormat, copyId, signal, current, takeSource, releaseSource, viewState, onViewStateChange, onGeometryRetire, visible = true }: GeometryPreviewProps) {
  const locale = useLocale(), t = locale.active === 'zh' ? zh : en;
  const container = useRef<HTMLDivElement>(null), active = useRef<ReturnType<typeof mountGeometry>>(undefined), outlineAction = useRef(0);
  const latest = useRef({ viewState, onViewStateChange, t, visible }); latest.current = { viewState, onViewStateChange, t, visible };
  const presentation = useRef<((visible: boolean) => void) | undefined>(undefined), deferredOutlines = useRef<boolean | undefined>(undefined), pendingOutlines = useRef<number | undefined>(undefined);
  useLayoutEffect(() => {
    presentation.current?.(visible);
    if (!visible) setMenu(false);
    if (visible && deferredOutlines.current !== undefined && pendingOutlines.current === undefined) requestOutlines(deferredOutlines.current);
  }, [visible]);
  const [state, setState] = useState<{ stage?: GeometryImportStage; preview?: boolean; parts?: Part[]; dimensions?: number[]; section?: Section; sectionBounds?: Box3; error?: GeometryFailure; sourceFailed?: boolean; selected?: string; hidden?: string[]; isolation?: string; projection?: Projection; navigationMode?: NavigationMode; inspection?: Inspection; outlineStatus?: OutlineStatus | 'loading' }>({});
  const [menu, setMenu] = useState(false);
  const [partsOpen, setPartsOpen] = useState(false), partsId = useId();
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(new Set());
  const sourceFormat = geometryFormat(name), format = previewFormat ?? sourceFormat;
  useEffect(() => {
    const controller = new AbortController(); let roots: Object3D[] = [], mounted: ReturnType<typeof mountGeometry> | undefined;
    let graphics: ReturnType<typeof prepareGeometryGraphics> | undefined, release: (() => void) | undefined;
    let progressive: ReturnType<typeof progressivePresentation> | undefined, provisional: ReturnType<typeof mountGeometry> | undefined;
    let selection: { selected?: string; hidden?: string[]; isolation?: string; projection: Projection; navigationMode: NavigationMode } = { projection: 'orthographic', navigationMode: 'orbit' };
    let lastSection: Section | undefined;
    // Capture this copy's predicate, rather than adopting a later render's
    // permission while an earlier import is still completing.
    const ownsCopy = current;
    const live = () => !controller.signal.aborted && !signal.aborted && ownsCopy();
    const stage = (stage: GeometryImportStage) => { if (live()) setState(value => value.stage === stage ? value : { ...value, stage }); };
    const present = (shown: boolean) => { progressive?.setVisible(shown); mounted?.setVisible(shown); };
    presentation.current = present;
    const retire = () => {
      if (presentation.current === present) { presentation.current = undefined; deferredOutlines.current = undefined; pendingOutlines.current = undefined; }
      if (mounted && active.current === mounted) outlineAction.current++;
      // The visible-body signal may already be aborted. Only the owner can
      // authorize saving inert metadata for this exact retained content copy.
      mounted?.flush(patch => onGeometryRetire({ copyId, ...patch }));
      controller.abort(); mounted?.dispose(); progressive?.dispose(); progressive = undefined; graphics?.dispose(); graphics = undefined;
      if (active.current === mounted || active.current === provisional) active.current = undefined; mounted = provisional = undefined;
      if (release) { release(); release = undefined; } else disposeScene(roots); roots = [];
    };
    signal.addEventListener('abort', retire, { once: true }); setState({}); setPartsOpen(false); setExpanded(new Set()); setMenu(false);
    if (!live()) { retire(); return; }
    const failed = (error: unknown) => {
      const publish = live(); retire();
      if (publish) setState({ error: error instanceof GeometryError ? error.code : 'invalid' });
    };
    void (async () => {
      let object: Object3D, bounds: Box3, displayStart: number, prepared = Promise.resolve(), startPreview: (() => void) | undefined;
      const retained = latest.current.viewState.geometry;
      // A whole-model approximation has no section-boundary error bound.
      // Wait for originals when reopening a retained, already sectioned copy.
      const sectioned = retained?.copyId === copyId && retained.section?.enabled;
      const graphicsLost = () => { const publish = live(); retire(); if (publish) setState({ error: 'webgl' }); };
      if (format === 'glb') stage('importing');
      const streaming = source && format === 'stl';
      const pending = streaming ? parseGeometryStream(source, controller.signal, stage) : format === 'glb' ? importGlb(bytes!, controller.signal, previewFormat === 'glb')
        : parseGeometry(bytes!, format, controller.signal, stage, () => live() ? takeSource?.() : undefined, format === 'stl' || sectioned ? undefined : lod => {
          if (live() && progressive) progressive.add(lod); else lod.dispose();
        });
      void pending.catch(() => {});
      try { graphics = prepareGeometryGraphics(format !== 'glb', graphicsLost, { visible: latest.current.visible }); }
      catch (error) { void pending.then(value => value.dispose(), () => {}); throw error; }
      if (format !== 'glb' && format !== 'stl' && !sectioned) {
        const props = latest.current;
        progressive = progressivePresentation({ visible: latest.current.visible, container: container.current!, graphics, current: live, copyId, labels: () => latest.current.t,
          saved: props.viewState.geometry?.copyId === copyId ? props.viewState.geometry : undefined,
          mounted: view => { provisional = view; active.current = view ?? mounted; if (view) setState(value => ({ ...value, navigationMode: view.navigationMode })); },
          displayed: () => { if (live()) setState(value => ({ ...value, preview: true })); }, failed,
        });
      }
      const loaded = await pending.catch(error => {
        if (!streaming || error instanceof GeometryError) throw error;
        // The content owner publishes the source error or refreshes the copy.
        const publish = live(); retire();
        if (publish) setState({ sourceFailed: true });
      });
      if (!loaded) return;
      object = loaded.scene; bounds = loaded.bounds; release = loaded.dispose;
      if ('scenes' in loaded) { roots = loaded.scenes; displayStart = performance.now(); }
      else {
        roots = [object]; displayStart = loaded.prepareStart; prepared = loaded.ready;
        if (loaded.pendingPreview) startPreview = () => { if (live()) loaded.startPreview(); };
      }
      if (!live()) { retire(); return; }
      const lodSeed = progressive ? await progressive.complete() : undefined;
      if (!live()) { retire(); return; }
      releaseSource?.();
      stage('preparing');
      const props = latest.current;let saved = props.viewState.geometry?.copyId === copyId ? props.viewState.geometry : undefined;
      if (lodSeed?.navigationMode) saved = { ...saved, copyId, navigationMode: lodSeed.navigationMode };
      if (lodSeed?.pose) saved = { ...saved, copyId, camera: cameraFromPose(lodSeed.pose, bounds, lodSeed.viewportSize, lodSeed.projection) };
      mounted = mountGeometry(container.current!, object, bounds, saved, props.t, patch => {
        if (!live()) return;
        latest.current.onViewStateChange({ geometry: { copyId, ...patch } });
        const sectionChanged = lastSection !== patch.section;
        lastSection = patch.section;
        const projection = patch.camera?.projection ?? selection.projection, navigationMode = patch.navigationMode === 'pan' ? 'pan' : 'orbit';
        if (selection.selected !== patch.selected || !sameHidden(selection.hidden, patch.hidden) || selection.isolation !== patch.isolation?.target || selection.projection !== projection || selection.navigationMode !== navigationMode) {
          selection = { selected: patch.selected, hidden: patch.hidden, isolation: patch.isolation?.target, projection, navigationMode };
          const inspection = mounted?.inspect();
          setState(value => ({ ...value, ...selection, inspection, section: patch.section }));
        } else if (sectionChanged) setState(value => ({ ...value, section: patch.section }));
      }, graphicsLost, { visible: latest.current.visible, generated: format !== 'glb', pendingPreview: !!startPreview, onFirstGpuReady:()=>{if(live())startPreview?.();}, graphics,
        materialPrimitives: 'scenes' in loaded ? loaded.materialPrimitives : undefined });
      const ownerDocument = container.current!.ownerDocument;
      if (latest.current.visible && lodSeed?.focusedAxis && ownerDocument.activeElement === ownerDocument.body) mounted.focusAxis(lodSeed.focusedAxis);
      progressive?.dispose(); progressive = undefined;
      // Keep only the latest measurement per supported format, rather than an
      // unbounded browser-lifetime history of preview openings.
      const measure = `geometry:display-prepare:${format}`;
      performance.clearMeasures(measure); performance.measure(measure, { start: displayStart });
      active.current = mounted;
      setState(value => ({ ...value, preview: false, parts: mounted!.parts, projection: mounted!.projection, navigationMode: mounted!.navigationMode, inspection: mounted!.inspect(), section: mounted!.section, sectionBounds: bounds, dimensions: [bounds.max.x - bounds.min.x, bounds.max.y - bounds.min.y, bounds.max.z - bounds.min.z] }));
      if (saved?.outlines !== false) requestOutlines(true);
      void prepared.then(() => { if (!live() || !mounted) return; mounted.refreshPreview(); });
    })().catch(failed);
    return () => { signal.removeEventListener('abort', retire); retire(); };
  }, [bytes, source, format, previewFormat, copyId, signal]);
  // Names/labels do not own the renderer lifetime.
  useEffect(() => { active.current?.relabel(t); }, [t]);
  const views: StandardView[] = ['isometric', 'front', 'back', 'left', 'right', 'top', 'bottom'];
  const number = useMemo(() => new Intl.NumberFormat(locale.active, { maximumSignificantDigits: 6 }), [locale.active]);
  const dimensions = useMemo(() => state.dimensions?.map(value => number.format(value)).join(' × '), [state.dimensions, number]);
  const units = format === 'glb' ? t.meter : format === 'step' || format === 'iges' ? t.millimeter : t.unknown;
  const partCount = useMemo(() => state.parts?.filter(part => part.kind === 'mesh').length, [state.parts]);
  const closeParts = () => { setPartsOpen(false); container.current?.querySelector<HTMLButtonElement>('[data-geometry-parts-toggle]')?.focus(); };
  function requestOutlines(enabled: boolean) {
    const action = ++outlineAction.current;
    deferredOutlines.current = enabled; pendingOutlines.current = undefined;
    setState(value => ({ ...value, outlineStatus: enabled ? 'loading' : 'off' }));
    if (!latest.current.visible) return;
    const owner = active.current; if (!owner) return;
    pendingOutlines.current = action;
    void owner.setOutlines(enabled).catch((): OutlineStatus => 'failed').then(status => {
      if (active.current !== owner || outlineAction.current !== action) return;
      pendingOutlines.current = undefined;
      // A visible request can suspend while waiting for surface preparation.
      // Keep its demand until it finishes, and avoid restarting running work
      // when the body is shown before that wait has settled.
      deferredOutlines.current = enabled && status === 'off' ? true : undefined;
      if (deferredOutlines.current) { if (latest.current.visible) requestOutlines(true); return; }
      setState(value => ({ ...value, outlineStatus: status }));
    });
  }
  function changeNavigationMode(mode: NavigationMode) {
    const owner = active.current; if (!owner) return;
    owner.setNavigationMode(mode);
    setState(value => value.navigationMode === owner.navigationMode ? value : { ...value, navigationMode: owner.navigationMode });
  }
  return <section className={geometryPreviewCss.root} style={state.sourceFailed ? { display: 'none' } : undefined} data-geometry-format={sourceFormat} data-geometry-preview-format={format} aria-label={t.preview} onKeyDown={event => {
    if (!partsOpen || event.key !== 'Escape' || event.defaultPrevented || event.nativeEvent.isComposing || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    event.preventDefault(); event.stopPropagation(); closeParts();
  }}>
    <div className={geometryPreviewCss.viewport} ref={container}>
      {state.error ? <div className={geometryPreviewCss.message} role="alert"><GeometryCubeGlyph/><p>{t[state.error]}</p></div>
        : !state.parts && (state.preview ? <p className={geometryPreviewCss.previewStatus} role="status" aria-live="polite">{t.refining}</p> : <div className={geometryPreviewCss.loading} role="status" aria-live="polite"><span aria-hidden="true"><IconLoadingOutline16 size={20} className={geometryPreviewCss.loader} /></span><GeometryLoading stage={state.stage ?? 'loading'}/></div>)}
      {!state.error && <>
        <div className={geometryPreviewCss.rail} role="toolbar" aria-label={t.controls} aria-orientation="vertical">
          <Tooltip label={t.pan} side="right" delayMs={500}><button type="button" className={`${geometryPreviewCss.control} ${state.navigationMode === 'pan' ? geometryPreviewCss.controlActive : ''}`} disabled={!state.navigationMode} aria-label={t.pan} aria-pressed={state.navigationMode === 'pan'} onClick={() => changeNavigationMode(state.navigationMode === 'pan' ? 'orbit' : 'pan')}><PanGlyph/></button></Tooltip>
          <span className={geometryPreviewCss.divider} aria-hidden="true"/>
          <Tooltip label={t.fit} side="right" delayMs={500}><button type="button" className={geometryPreviewCss.control} disabled={!state.parts} aria-label={t.fit} aria-keyshortcuts="Home" onClick={() => active.current?.fit()}><FitGlyph/></button></Tooltip>
          <Menu open={menu} onClose={() => setMenu(false)} side="right" align="start" dense autoFocus selectedId={state.projection ?? 'orthographic'}
            items={[{ id: 'reset', label: t.reset, icon: <IconRefreshOutline16/> }, { id: 'isometric', label: t.isometric, icon: <GeometryCubeGlyph/> }, { id: 'directions', type: 'separator' }, ...views.filter(view => view !== 'isometric').map(view => ({ id: view, label: t[view], icon: <GeometryViewGlyph view={view}/> })), { id: 'projection-divider', type: 'separator' }, { id: 'projection-label', type: 'label', text: t.projection }, { id: 'perspective', label: t.perspective }, { id: 'orthographic', label: t.orthographic }]} onSelect={view => { if (view === 'reset') active.current?.reset(); else if (view === 'perspective' || view === 'orthographic') active.current?.setProjection(view); else active.current?.fit(view as StandardView); setMenu(false); }}
            anchor={<Tooltip label={t.view} side="right" delayMs={500}><button type="button" className={`${geometryPreviewCss.control} ${menu ? geometryPreviewCss.controlActive : ''}`} disabled={!state.parts} aria-label={t.view} aria-haspopup="menu" aria-expanded={menu} onClick={() => setMenu(value => !value)}><GeometryCubeGlyph/></button></Tooltip>}/>
          <span className={geometryPreviewCss.divider} aria-hidden="true"/>
          <Tooltip label={t.outlines} side="right" delayMs={500}><button type="button" className={`${geometryPreviewCss.control} ${state.outlineStatus === 'on' ? geometryPreviewCss.controlActive : ''}`} disabled={!state.parts} aria-label={t.outlines} aria-pressed={state.outlineStatus === 'on'} aria-busy={state.outlineStatus === 'loading'} onClick={() => requestOutlines(state.outlineStatus !== 'on' && state.outlineStatus !== 'loading')}><OutlineGlyph/></button></Tooltip>
          <Tooltip label={t.section} side="right" delayMs={500}>
            <button type="button" className={`${geometryPreviewCss.control} ${state.section?.enabled ? geometryPreviewCss.controlActive : ''}`} disabled={!state.sectionBounds}
              aria-label={t.section} aria-pressed={state.section?.enabled ?? false} onClick={() => {
                const owner = active.current;
                if (owner) owner.updateSection({ ...owner.section, enabled: !owner.section.enabled });
              }}><SectionGlyph/></button>
          </Tooltip>
          <Tooltip label={t.parts} side="right" delayMs={500}><button type="button" className={`${geometryPreviewCss.control} ${partsOpen ? geometryPreviewCss.controlActive : ''}`} disabled={!state.parts} aria-label={t.parts} aria-expanded={partsOpen} aria-controls={partsId} data-geometry-parts-toggle onClick={() => setPartsOpen(value => !value)}><IconChecklistOutline14 size={16}/></button></Tooltip>
        </div>
        {state.outlineStatus === 'limit' || state.outlineStatus === 'failed' ? <p className={geometryPreviewCss.outlineStatus} role="status">{state.outlineStatus === 'limit' ? t.outlineLimit : t.outlineFailed}</p> : null}
        {state.parts && partsOpen && <div className={geometryPreviewCss.partsPanel} id={partsId}>
          <header className={geometryPreviewCss.partsHeader}><span>{t.parts}<span className={geometryPreviewCss.count}>{number.format(partCount!)}</span></span><Button variant="ghost" size="sm" className={geometryPreviewCss.panelClose} aria-label={t.closeParts} onClick={closeParts}><IconCloseOutline16/></Button></header>
          <div className={geometryPreviewCss.structureActions}>
            <Button variant="ghost" size="sm" className={state.isolation ? geometryPreviewCss.controlActive : undefined} disabled={!state.selected && !state.isolation} aria-pressed={!!state.isolation} onClick={() => active.current?.toggleIsolation()}>{t.isolate}</Button>
            <Button variant="ghost" size="sm" onClick={() => active.current?.showAll()}>{t.showAll}</Button>
            <Button variant="ghost" size="sm" disabled={!state.selected || !state.inspection?.visibleTriangles} onClick={() => active.current?.focus()}>{t.focus}</Button>
          </div>
          <PartsTree key={copyId} parts={state.parts} selected={state.selected} hidden={state.hidden} expanded={expanded} onExpandedChange={setExpanded} onSelect={id => active.current?.select(id)} onVisibility={(id, visible) => active.current?.visibility(id, visible)} labels={t}/>
          {state.inspection && <section className={geometryPreviewCss.properties} aria-label={t.properties}>
            <strong title={state.inspection.name}>{state.selected ? state.inspection.name || `${t.part} ${(state.parts.findIndex(part => part.id === state.selected) + 1)}` : t.model}</strong>
            <span>{t.mesh} · {units}</span>
            <dl><dt>{t.triangles}</dt><dd>{number.format(state.inspection.triangles)}</dd>{!state.section?.enabled && <><dt>{t.renderedTriangles}</dt><dd>{number.format(state.inspection.visibleTriangles)}</dd></>}</dl>
            {!!state.inspection.min.length && <><span>{t.worldBounds}</span><dl>
              <dt>{t.minimum}</dt><dd>{state.inspection.min.map(value => number.format(value)).join(', ')}</dd>
              <dt>{t.maximum}</dt><dd>{state.inspection.max.map(value => number.format(value)).join(', ')}</dd>
              <dt>{t.bounds}</dt><dd>{state.inspection.dimensions.map(value => number.format(value)).join(' × ')}</dd>
            </dl></>}
          </section>}
        </div>}
      </>}
    </div>
    {state.section?.enabled && state.sectionBounds && <SectionControls value={state.section} bounds={state.sectionBounds} update={value => active.current?.updateSection(value)} t={t} number={number} units={units}/>}
    <footer className={geometryPreviewCss.footer}>
      {dimensions && <p className={geometryPreviewCss.metadata} title={`${t.bounds}: ${dimensions} · ${units}`}>{dimensions}<span className={geometryPreviewCss.units}>{units}</span></p>}
      <span className={geometryPreviewCss.format}>{sourceFormat.toUpperCase()}</span>
    </footer>
  </section>;
}

function SectionControls({ value, bounds, update, t, number, units }: { value: Section; bounds: Box3; update(value?: Section): void; t: typeof en | typeof zh; number: Intl.NumberFormat; units: string }) {
  const { axis, offset, reversed } = value;
  const min = bounds.min[axis], span = bounds.max[axis] - min;
  const precision = Number.EPSILON * Math.max(Math.abs(min), Math.abs(bounds.max[axis]));
  const steps = precision ? Math.max(1, Math.min(1000, Math.floor(span / precision))) : 1000;
  const offsetLabel = `${number.format(offset)}${units === t.unknown ? '' : ` ${units}`}`;
  return <div className={geometryPreviewCss.sectionControls} role="group" aria-label={t.section}>
    <label>{t.sectionAxis}
      <select value={axis} onChange={event => {
        const next = event.currentTarget.value as Section['axis'];
        update({ ...value, axis: next, offset: sectionCenter(bounds, next) });
      }}>{sectionAxes.map(axis => <option key={axis} value={axis}>{axis.toUpperCase()}</option>)}</select>
    </label>
    <label className={geometryPreviewCss.sectionOffset}>{t.sectionOffset}
      <input type="range" min={0} max={steps} disabled={!span} aria-valuetext={offsetLabel}
        value={span ? Math.round(steps * (offset - min) / span) : 0}
        onChange={event => update({ ...value, offset: min + span * (event.currentTarget.valueAsNumber / steps) })}/>
      <output aria-hidden="true">{offsetLabel}</output>
    </label>
    <Button variant="ghost" size="sm" className={reversed ? geometryPreviewCss.controlActive : undefined} aria-pressed={reversed} onClick={() => update({ ...value, reversed: !reversed })}>{t.sectionReverse}</Button>
    <Button variant="ghost" size="sm" onClick={() => update()}>{t.sectionReset}</Button>
    <span className={geometryPreviewCss.sectionHelp}>{t.sectionHelp}</span>
  </div>;
}

function SectionGlyph() {
  return <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M2.5 4h11v8h-11zM4 14l8-12M8 9l2 1.5M9.5 6.5l2 1.5"/></svg>;
}

function sameHidden(left: string[] | undefined, right: string[] | undefined) { return (left?.length ?? 0) === (right?.length ?? 0) && (left ?? []).every((id, index) => id === right?.[index]); }

function FitGlyph() {
  return <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M2.5 6V2.5H6m4 0h3.5V6M2.5 10v3.5H6m7.5-3.5v3.5H10"/></svg>;
}
function OutlineGlyph() {
  return <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M2.5 5V2.5H5M11 2.5h2.5V5M13.5 11v2.5H11M5 13.5H2.5V11M7 2.5h2M13.5 7v2M9 13.5H7M2.5 9V7"/></svg>;
}

function PanGlyph() {
  return <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M8 1.5v13M1.5 8h13M5.5 4 8 1.5 10.5 4M5.5 12 8 14.5 10.5 12M4 5.5 1.5 8 4 10.5M12 5.5 14.5 8 12 10.5"/></svg>;
}
