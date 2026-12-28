/* Copyright (c) 2026 DeepSeek. MIT. MarkdownBody and ImageBody adapted; see PROVENANCE.md. */
import { LoadingIndicator } from '../../../presentation/primitives/LoadingIndicator';
import { lazy, Suspense, useEffect, useMemo, useRef, useState, useSyncExternalStore, type ComponentProps } from 'react';
import { MarkdownBody } from './MarkdownBody';
import { useLocale, useTranslation } from '../../../locale/react';
import { ImagePreview, svgImageUrl } from '../documents/ImagePreview';
import { excelFormat } from './excel/format';
import { en, zh } from '../../../locale/dictionaries/workbench-excel';
import { HtmlBody } from './html/HtmlBody';
import { DocumentResources } from '../../../presentation/markdown/DocumentResources';
import { httpsUrl } from '../../../presentation/markdown/url-policy';
import { relativeDocumentPath, WorkspaceImage } from './resources';
import type { FileTabView, WorkbenchCall } from '../WorkbenchFiles';
import { isSvgImage, type Viewer } from './definitions';
import { FILE_PREVIEW_LIMITS } from '../../../../shared/file-preview.ts';
import { validateRaster } from '../../../client/raster';
import { DocumentDependencies } from './dependencies';
import { GeometryDocument } from '../documents/GeometryDocument';
const Excel = lazy(() => import('./excel/excel').then(m => ({ default: m.ExcelBody })));
const Pdf = lazy(() => import('../documents/PdfPreview'));
const limits = { maxBytes: FILE_PREVIEW_LIMITS.spreadsheetBytes, maxCells: FILE_PREVIEW_LIMITS.spreadsheetCells, timeoutMs: FILE_PREVIEW_LIMITS.parserTimeoutMs };
export function DocumentBody({ streaming, pending, mode, text, bytes, path, view, signal, retry, call, onOpen, visible = true }: {streaming?: boolean;pending?: boolean;visible?: boolean;mode: Viewer;text: string;bytes: Uint8Array<ArrayBuffer>;path: string;view: FileTabView;signal: AbortSignal;retry: () => void; call:WorkbenchCall;onOpen:(path:string)=>void}) {
  const tx = useTranslation(), locale = useLocale();
  const automaticRefresh = view.preview?.owner.automaticRefresh;
  const dependencies = useMemo(() => new DocumentDependencies(
    automaticRefresh ? call : (request, signal) => call(request, signal),
    () => view.preview?.owner.refresh(), mode === 'html' ? bytes.byteLength : 0,
  ), [call, path, mode, automaticRefresh]);
  useEffect(() => () => dependencies.dispose(), [dependencies]);
  const [state,setState] = useState(view.document ?? {});
  const change = (patch: typeof state) => { view.document = {...view.document,...patch}; setState(view.document); };

  const loading = <LoadingIndicator label={tx('artifacts:workbench.loading')}/>;
  const geometryStarted = useRef(false);
  if (mode === 'geometry' && visible) geometryStarted.current = true;
  if (mode === 'geometry') {
    if (!geometryStarted.current) return loading;
    const owner = view.preview!.owner, snapshot = owner.getSnapshot();
    const sameCopy = () => view.current() && view.preview?.owner === owner && owner.getSnapshot().revision === snapshot.revision && (snapshot.source ? owner.getSnapshot().source === snapshot.source : owner.getSnapshot().version === snapshot.version && owner.getSnapshot().data === snapshot.data);
    return <GeometryDocument visible={visible} bytes={snapshot.source ? undefined : snapshot.data} source={snapshot.source} name={path} previewFormat={snapshot.nativeStep ? 'glb' : undefined} copyId={`${snapshot.revision}:${snapshot.source ? 'stream' : snapshot.version}`} signal={signal} current={() => !signal.aborted && sameCopy()} takeSource={() => snapshot.data && sameCopy() ? owner.takeGeometryBytes(snapshot.data) : undefined} releaseSource={() => { if (snapshot.data && sameCopy()) owner.releaseGeometryBytes(snapshot.data); }} viewState={state} onViewStateChange={patch => { if (!signal.aborted && sameCopy()) change(patch); }} onGeometryRetire={geometry => { if (sameCopy()) view.document = { ...view.document, geometry }; }}/>
  }
  if (mode === 'markdown') return <DocumentResources.Provider value={{image:(url,alt)=>{const resolved=relativeDocumentPath(path,url);if(resolved)return <WorkspaceImage key={resolved} path={resolved} alt={alt} dependencies={dependencies}/>;const src=httpsUrl(url);return src?<img src={src} alt={alt} loading="lazy" referrerPolicy="no-referrer" style={{maxWidth:'100%'}}/>:<span>{alt}</span>;},link:(url,children)=>{const resolved=relativeDocumentPath(path,url);return resolved?<a href={url} onClick={event=>{event.preventDefault();onOpen(resolved);}}>{children}</a>:undefined;}}}><MarkdownBody text={text} streaming={streaming}/></DocumentResources.Provider>;
  if (mode === 'html') return <HtmlBody data={bytes} path={path} call={call} signal={signal} dependencies={dependencies}/>;
  if (mode === 'image') return <ImageBody bytes={bytes} path={path} view={view} signal={signal}/>;
  if (mode === 'office' && !visible) return null;
  if (mode === 'office') return <OfficePreview pending={pending} bytes={bytes} maxBytes={FILE_PREVIEW_LIMITS.convertedPdfBytes} signal={signal} retry={retry} viewState={state} onViewStateChange={change}/>;
  if (mode === 'pdf') return <Suspense fallback={loading}><Pdf bytes={bytes} signal={signal} retry={retry} viewState={state} onViewStateChange={change}/></Suspense>;
  if (mode === 'excel') {
    const dict = locale.active === 'zh' ? zh : en;
    return <Suspense fallback={loading}><Excel content={{kind:'bytes',data:bytes}} format={excelFormat(path)} limits={limits} loading={loading} signal={signal} activeSheet={state.workbookSheet} onActiveSheetChange={workbookSheet => change({ ...state, workbookSheet })} t={(key,params) => Object.entries(params ?? {}).reduce((value,[name,replacement])=>value.replaceAll(`{${name}}`,String(replacement)),dict[key])}/></Suspense>;
  }
  return null;
}
function ImageBody({bytes,path,view,signal}: {bytes:Uint8Array<ArrayBuffer>;path:string;view:FileTabView;signal:AbortSignal}) {
  const tx = useTranslation(), [url,setUrl] = useState(''), [metadata, setMetadata] = useState(view.document ?? {});
  const [error, setError] = useState(false);
  useEffect(() => {
    setError(false);
    try {
      if (isSvgImage(path)) {
        setUrl(svgImageUrl(bytes));
        return;
      }
      validateRaster(bytes);
      const next = URL.createObjectURL(new Blob([bytes], { type: `image/${path.split('.').at(-1)}` }));
      setUrl(next);
      return () => URL.revokeObjectURL(next);
    } catch { setError(true); }
  }, [bytes, path]);
  if (error) return <p role="alert">{tx('artifacts:document.malformed')}</p>;
  return url ? <ImagePreview url={url} name={path} signal={signal} decodeError={() => setError(true)} viewState={metadata} onViewStateChange={patch => { view.document = { ...view.document, ...patch }; setMetadata(view.document); }}/> : <LoadingIndicator label={tx('artifacts:document.loading')}/>;
}

type PdfModule = typeof import('../documents/PdfPreview');

function officeRenderer() {
  let snapshot: { Preview: PdfModule['default']; prepared: ReturnType<PdfModule['preparePdfWorker']> } | 'failed' | undefined;
  return {
    getSnapshot: () => snapshot,
    subscribe(notify: () => void) {
      let active = true;
      const publish = (result: PdfModule | 'failed') => {
        if (!active) return;
        snapshot = result === 'failed' ? result : { Preview: result.default, prepared: result.preparePdfWorker() };
        notify();
      };
      void import('../documents/PdfPreview').then(publish, () => publish('failed'));
      return () => {
        active = false;
        if (snapshot && snapshot !== 'failed') snapshot.prepared?.dispose();
      };
    },
  };
}

function OfficePreview({ pending, ...props }: ComponentProps<typeof Pdf> & { pending?: boolean }) {
  const tx = useTranslation();
  const [renderer] = useState(officeRenderer);
  const rendererState = useSyncExternalStore(renderer.subscribe, renderer.getSnapshot);
  if (rendererState === 'failed') return <div role="alert">{tx('artifacts:document.viewer_load_failure')}</div>;
  if (!rendererState || pending) return <LoadingIndicator label={tx('artifacts:workbench.loading')}/>;
  const { Preview, prepared } = rendererState;
  return <Preview {...props} prepared={prepared}/>;
}
