import { languageForPath } from '../../../presentation/primitives/file-language';
import { binaryDocumentPath, matchingDocumentPreviews, type DocumentPreviewDefinition } from './registry';
export type Viewer = 'markdown' | 'html' | 'image' | 'pdf' | 'excel' | 'office' | 'geometry' | 'code' | 'text';
const definitions: DocumentPreviewDefinition[] = [
  { id: 'geometry', extensions: ['glb','stl','step','stp','iges','igs','brep'], binaryExtensions: ['glb','stl','step','stp','iges','igs','brep'], loading: 'bytes-complete', wrap: false },
  { id: 'markdown', extensions: ['md', 'markdown'], loading: 'text-pages', wrap: false },
  { id: 'html', extensions: ['html', 'htm'], loading: 'bytes-complete', wrap: false },
  { id: 'image', extensions: ['png','jpg','jpeg','gif','webp','bmp','avif','svg'], binaryExtensions: ['png','jpg','jpeg','gif','webp','bmp','avif'], loading: 'bytes-complete', wrap: false },
  { id: 'pdf', extensions: ['pdf'], binaryExtensions: ['pdf'], loading: 'bytes-complete', wrap: false },
  { id: 'office', extensions: ['docx','pptx'], binaryExtensions: ['docx','pptx'], loading: 'renderer', wrap: false },
  { id: 'excel', extensions: ['xlsx','csv','tsv'], binaryExtensions: ['xlsx'], loading: 'bytes-complete', wrap: false },
];
const unsupported = new Set('mp4 mov avi mkv webm flv wmv m4v mp3 wav flac ogg m4a aac wma opus zip gz tgz bz2 xz zst 7z rar tar jar doc xls ppt odt ods odp pages numbers exe dll so dylib bin o class pyc wasm ttf otf woff woff2 eot dmg iso img sqlite db psd ai sketch tiff tif heic heif ico'.split(' '));
export function viewersForPath(path: string): Viewer[] {
  const specialized = matchingDocumentPreviews(definitions, path).map(value => value.id as Viewer);
  if (!specialized.length && unsupported.has(path.split('.').at(-1)?.toLowerCase() ?? '')) return [];
  return binaryDocumentPath(definitions,path) ? specialized : [...specialized, ...(languageForPath(path) ? ['code' as const] : []), 'text'];
}
export function isSvgImage(name: string, mime?: string) {
  return mime?.startsWith('image/') ? mime === 'image/svg+xml' : name.toLowerCase().endsWith('.svg');
}
/** Managed media types override display-name suffixes; delivered files use paths. */
export function viewersForArtifact(artifact: { source: { kind: string }; name: string; image: boolean; mimeType?: string }): Viewer[] {
  const managed = artifact.source.kind === 'artifact';
  const mime = managed ? artifact.mimeType?.split(';')[0].trim().toLowerCase() : undefined;
  if (managed && (artifact.image || mime?.startsWith('image/'))) return isSvgImage(artifact.name, mime) ? ['image', 'code', 'text'] : ['image'];
  if (mime === 'text/markdown') return ['markdown', 'code', 'text'];
  if (mime === 'text/html') return ['html', 'code', 'text'];
  return viewersForPath(artifact.name);
}
export const loadsBytes = (viewer: Viewer) => viewer === 'geometry' || viewer === 'html' || viewer === 'image' || viewer === 'pdf' || viewer === 'excel';
