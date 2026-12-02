import { createContext, useContext, type ReactNode } from 'react';
import { httpsUrl } from './url-policy';
/** A document owner may map images to workspace bytes or links to local files.
 * Without one, only explicit remote HTTPS images load directly. */
export const DocumentResources = createContext<{
  image: (url: string, alt: string) => ReactNode;
  link: (url: string, children: ReactNode) => ReactNode | undefined;
} | undefined>(undefined);
export function DocumentImage({url,alt}: {url:string;alt:string}) {
  const resources=useContext(DocumentResources);
  if (resources) return resources.image(url,alt);
  const src=httpsUrl(url);
  return src ? <img src={src} alt={alt} loading="lazy" referrerPolicy="no-referrer" style={{maxWidth:'100%'}}/> : <span>{alt}</span>;
}
export function DocumentLink({url,children,fallback}: {url:string;children:ReactNode;fallback:ReactNode}) {
  const resources=useContext(DocumentResources);
  return resources?.link(url,children) ?? fallback;
}
