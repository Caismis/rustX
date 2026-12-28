import { Suspense, use, useMemo, useState } from 'react'
import { Eye } from 'lucide-react'
import { IconCodeOutline16 } from '../primitives/icons'
import { CodeAction } from './CodeToolbar'
import { useTranslation } from '../../locale/react'
import { CodeBlock } from './CodeBlock'
import type { MarkdownCodeLabels } from './render'

type MermaidProps = MarkdownCodeLabels & { code: string }

async function renderDiagram(code: string) {
  try {
    const { renderAsync } = await import('pele/lazy')
    const { svg } = await renderAsync(code, { links: false, images: false })
    return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`
  } catch {
    return null
  }
}

export function MermaidBlock(props: MermaidProps) {
  const image = useMemo(() => renderDiagram(props.code), [props.code])
  return (
    <Suspense fallback={<CodeBlock {...props} lang="mermaid" />}>
      <MermaidView key={props.code} {...props} image={image} />
    </Suspense>
  )
}

function MermaidView({ image, ...props }: MermaidProps & { image: Promise<string | null> }) {
  const src = use(image)
  const tx = useTranslation()
  const [view, setView] = useState<'diagram' | 'code' | 'failed'>('diagram')
  if (!src || view === 'failed') return (
    <CodeBlock {...props} lang="mermaid" viewToggle={
      <span role="status" className="text-muted-foreground">{tx('common:markdown.diagram-error')}</span>
    } />
  )

  return (
    <CodeBlock
      {...props}
      lang="mermaid"
      viewToggle={
        <CodeAction label={view === 'code' ? tx('common:markdown.show-diagram') : tx('common:markdown.show-code')}
          onClick={() => setView(view === 'code' ? 'diagram' : 'code')}>
          {view === 'code' ? <Eye size={14} aria-hidden /> : <IconCodeOutline16 size={14} />}
        </CodeAction>
      }
      preview={view === 'code' ? null : (
        <img className="mx-auto block max-w-full p-3 dark:invert dark:hue-rotate-180"
          src={src} alt={tx('common:markdown.mermaid')} onError={() => setView('failed')} />
      )}
    />
  )
}
