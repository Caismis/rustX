import { createContext, useContext, type ReactNode } from 'react';
/** A document owner may map images to workspace bytes or links to local files.
 * Without one, images load from their own URL like any other remote resource. */
export const DocumentResources = createContext<{
  image: (url: string, alt: string) => ReactNode;
  link: (url: string, children: ReactNode) => ReactNode | undefined;
} | undefined>(undefined);
export function DocumentImage({url,alt}: {url:string;alt:string}) {
  const resources=useContext(DocumentResources);
  return resources?.image(url,alt) ?? (url ? <img src={url} alt={alt} loading="lazy" referrerPolicy="no-referrer" style={{maxWidth:'100%'}}/> : <span>{alt}</span>);
}
export function DocumentLink({url,children,fallback}: {url:string;children:ReactNode;fallback:ReactNode}) {
  const resources=useContext(DocumentResources);
  return resources?.link(url,children) ?? fallback;
}
