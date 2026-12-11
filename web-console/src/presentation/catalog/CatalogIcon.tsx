import { useState, type ReactNode } from 'react';
type ImageSource = { src: string; theme?: 'light' | 'dark' | null };

function imageSource(icon: ImageSource) {
  if (/^data:image\/(?:png|jpeg|gif|webp|avif|svg\+xml)[;,]/i.test(icon.src)) return icon.src;
  if (!URL.canParse(icon.src)) return;
  const url = new URL(icon.src);
  if (url.protocol === 'https:' && !url.username && !url.password) return url.href;
}

function CatalogImage({ src, size, fallback }: { src?: string; size: number; fallback?: ReactNode }) {
  const [failed, setFailed] = useState(false);
  return src && !failed ? <img src={src} alt="" width={size} height={size} decoding="async"
    referrerPolicy="no-referrer" className="shrink-0 object-contain" onError={() => setFailed(true)} /> : fallback;
}

/** Catalog images are decorative because the service or tool name is adjacent. */
export function CatalogIcon({ icons, size = 16, fallback }: { icons?: readonly ImageSource[] | null; size?: number; fallback?: ReactNode }) {
  const images = icons?.map(icon => ({ src: imageSource(icon), theme: icon.theme })).filter(icon => icon.src) ?? [];
  const common = images.find(icon => !icon.theme)?.src;
  const light = images.find(icon => icon.theme === 'light')?.src ?? common;
  const dark = images.find(icon => icon.theme === 'dark')?.src ?? common;
  if (light === dark) return <CatalogImage key={light} src={light} size={size} fallback={fallback} />;
  return <>
    <span className="contents dark:hidden"><CatalogImage key={light} src={light} size={size} fallback={fallback} /></span>
    <span className="hidden dark:contents"><CatalogImage key={dark} src={dark} size={size} fallback={fallback} /></span>
  </>;
}
