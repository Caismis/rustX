import { createContext, useEffect, useState, useSyncExternalStore } from 'react';
import { useTranslation } from '../../locale/react';
import type { FilePreviewLease, PreviewSource } from '../../client/session-files';
import { validateRaster } from '../../client/raster';
import { ArtifactPreview as Preview } from '../../presentation/right-panel/ArtifactPreview';
import { documentKind } from '../../../shared/documents.ts';
import { DocumentPreview } from './documents/DocumentPreview';
import type { PreviewViewStateProps } from '../../presentation/right-panel/preview-view-state';
import { isSvgImage, viewersForArtifact, loadsBytes } from './workbench-documents/definitions';
import { ImagePreview, svgImageUrl } from './documents/ImagePreview';
import { languageForPath } from '../../presentation/primitives/file-language';
import { ViewerMenu } from './workbench-documents/ViewerMenu';
import { MarkdownBody } from './workbench-documents/MarkdownBody';
import { documentFailure } from './documents/errors';
import { GeometryDocument, preloadGeometry } from './documents/GeometryDocument';
import { GeometryLoading } from './documents/GeometryLoading';
export interface PreviewArtifact { source: PreviewSource; name: string; image: boolean; mimeType?: string }
export interface PreviewIntents { openPreview: (artifact: PreviewArtifact) => void; download: (artifact: PreviewArtifact) => void }
export const PreviewContext = createContext<PreviewIntents | undefined>(undefined);
export function ArtifactPreview({ artifact, resources, viewState, onViewStateChange, onDownload, visible = true }: PreviewViewStateProps & { visible?: boolean; artifact: PreviewArtifact; resources: FilePreviewLease; onDownload: () => void }) {
  const tx = useTranslation();
  const managed = artifact.source.kind === 'artifact', mime = managed ? artifact.mimeType?.split(';')[0].trim().toLowerCase() : undefined;
  const typedMarkdown = mime === 'text/markdown';
  const choices = viewersForArtifact(artifact);
  const mode = viewState.viewer && choices.includes(viewState.viewer) ? viewState.viewer : choices[0];
  const kind = mode === 'html' ? 'html' : loadsBytes(mode) || mode === 'office' ? documentKind(artifact.name) : undefined;
  const svg = isSvgImage(artifact.name, mime);
  const office = mode === 'office' && (kind === 'docx' || kind === 'pptx');
  const paged = mode !== undefined && !loadsBytes(mode) && !office;
  const owner = resources.content!, content = useSyncExternalStore(owner.subscribe, owner.getSnapshot);
  const [image, setImage] = useState<{ url?: string; error?: string }>({});
  const saveViewState: PreviewViewStateProps['onViewStateChange'] = patch => { if (resources.current()) onViewStateChange(patch); };
  const sameGeometryCopy = () => owner.getSnapshot().revision === content.revision && (content.source ? owner.getSnapshot().source === content.source : owner.getSnapshot().version === content.version && owner.getSnapshot().data === content.data);
  useEffect(() => { if (mode === 'geometry') preloadGeometry(artifact.name); if (mode) owner.ensure(mode === 'geometry' ? 'geometry' : office ? kind : paged ? 'pages' : 'bytes', viewState.textLoadedLines, viewState.textFirstLine); }, [owner, kind, office, paged, mode, artifact.name]);
  useEffect(() => {
    if (content.text !== undefined) saveViewState({ textLoadedLines: content.loadedLines, textFirstLine: content.page?.offset });
  }, [owner, content.text, content.loadedLines]);
  useEffect(() => {
    setImage({});
    if (mode !== 'image' || !content.data || !resources.current()) return;
    try {
      if (svg) {
        setImage({ url: svgImageUrl(content.data) });
        return;
      }
      validateRaster(content.data);
      const url = resources.retain(content.data, artifact.mimeType); setImage({ url });
      return () => resources.release(url);
    } catch { setImage({ error: tx('artifacts:document.malformed') }); }
  }, [resources, content.data, mode, svg, artifact.mimeType]);
  const markdown = mode === 'markdown' && (!content.page || content.page.offset === 1);
  const initialLoading = content.loading && content.text === undefined && content.data === undefined && content.source === undefined;
  const retry = () => owner.retry();
  const decodeError = () => setImage(value => ({ ...value, error: tx('artifacts:copy.image-could-not-be-decoded') }));
  const failure = content.error === undefined ? undefined : documentFailure(content.error);
  const error = failure === undefined ? image.error : tx(`artifacts:document.${failure}`);
  return <Preview name={artifact.name} path={artifact.source.kind === 'session_file' ? artifact.source.file.path : artifact.name} image={false} markdown={markdown}
    viewers={<ViewerMenu choices={choices} mode={mode} select={viewer => saveViewState({ viewer })}/>}
    sourceLanguage={mode === 'code' ? typedMarkdown ? 'markdown' : mime === 'text/html' ? 'html' : mime === 'image/svg+xml' ? 'xml' : languageForPath(artifact.name) ?? '' : undefined}
    renderText={markdown ? text => <MarkdownBody text={text} streaming={content.page !== undefined && !content.page.eof}/> : undefined}
    text={paged ? content.text : undefined} error={error} retryable={!['source_missing','source_unavailable','authorization_revoked','obsolete'].includes(failure ?? '') && !(failure === 'too_large' && content.text === undefined)} loading={initialLoading} loadingLabel={mode === 'geometry' ? <GeometryLoading stage="reading"/> : undefined}
    notice={mode !== 'geometry' && !owner.automaticRefresh ? tx('artifacts:document.manual-refresh') : undefined}
    firstLine={content.page?.offset} onPrevious={() => owner.previous()}
    hasMore={paged && content.page !== undefined && !content.page.eof} moreLoading={content.loading} onLoadMore={appendOnly => owner.more(appendOnly)}
    viewState={viewState} onViewStateChange={saveViewState} onDownload={() => { if (resources.current()) onDownload(); }}
    refresh={() => owner.refresh()} retry={retry}>
    {mode === 'geometry' ? <GeometryDocument visible={visible} bytes={content.source ? undefined : content.data} source={content.source} name={artifact.name} copyId={`${content.revision}:${content.source ? 'stream' : content.version}`} signal={resources.signal} current={() => resources.current() && sameGeometryCopy()} takeSource={() => content.data && sameGeometryCopy() ? owner.takeGeometryBytes(content.data) : undefined} releaseSource={() => { if (content.data && sameGeometryCopy()) owner.releaseGeometryBytes(content.data); }} viewState={viewState} onViewStateChange={saveViewState} onGeometryRetire={geometry => { if (resources.sourceCurrent() && sameGeometryCopy()) onViewStateChange({ geometry }); }}/>
      : mode === 'image' ? image.url && !error ? <ImagePreview url={image.url} name={artifact.name} signal={resources.signal} decodeError={decodeError} viewState={viewState} onViewStateChange={saveViewState}/> : undefined
      : kind && content.data ? <DocumentPreview kind={kind === 'docx' || kind === 'pptx' ? 'pdf' : kind} derived={office} bytes={content.data} resources={resources} viewState={viewState} onViewStateChange={saveViewState} retry={retry}/> : undefined}
  </Preview>;
}
