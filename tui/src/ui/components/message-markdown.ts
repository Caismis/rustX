import { Markdown, type Component, type DefaultTextStyle, getCapabilities, hyperlink } from "@earendil-works/pi-tui";
import { render } from "lovely-mermaid";
import { Marked } from "marked";
import { sanitizeField } from "../../sanitize.ts";
import { markdownTheme, role } from "../theme.ts";

const parser = new Marked();
const colors = {
  border: role.chrome,
  text: role.user,
  edgeLabel: role.user,
  edge: role.accent,
  title: markdownTheme.heading,
  none: (text: string) => text,
};

// A code span keeps spaces and literal Markdown in labels. CommonMark strips
// one padding space from each side, separating any backticks from the fence.
function literal(row: string): string {
  const fence = "`".repeat(1 + (row.match(/`+/g) ?? []).reduce((n, run) => Math.max(n, run.length), 0));
  return `${fence} ${row || "\u00a0"} ${fence}`;
}

function diagrams(markdown: string, width: number, streaming: boolean): string {
  return parser.lexer(markdown).map((token, index, tokens) => {
    if (token.type !== "code" || token.lang?.trim().split(/\s+/, 1)[0]?.toLowerCase() !== "mermaid") {
      return token.raw;
    }
    const art = render(token.text);
    if (!art) return token.raw;
    const [first, ...more] = art.warnings;
    const warning = !streaming && first
      ? first + (more.length ? ` (+${more.length} more)` : "")
      : art.width > width ? `needs ${art.width} columns, ${width} available` : undefined;
    if (warning) {
      if (streaming) return token.raw;
      const message = role.warning(`Mermaid diagram not rendered: ${sanitizeField(warning)}`);
      // The final message can end mid-fence. Keep the warning outside the source.
      const fence = token.raw.trimStart().match(/^`+|^~+/)?.[0];
      return `${fence}${token.lang}\n${token.text}\n${fence}\n${literal(message)}\n`;
    }
    const links = getCapabilities().hyperlinks;
    const rows = art.styled.map(row => literal(row.map(span => {
      const text = colors[span.role](sanitizeField(span.text));
      return links && span.role === "text" && span.href
        ? hyperlink(text, sanitizeField(span.href)) : text;
    }).join("")));
    const before = index === 0 || tokens[index - 1]?.type === "space" ? "" : "\n";
    const after = index === tokens.length - 1 ? "" : "\n\n";
    return before + rows.join("  \n") + after;
  }).join("");
}

export function messageMarkdown(
  source: string,
  padding: number,
  mode: "final" | "streaming" | undefined,
  style?: DefaultTextStyle,
): Component {
  const markdown = new Markdown(source, padding, 0, markdownTheme, style);
  if (!mode || !/mermaid/i.test(source)) return markdown;
  let lastWidth: number | undefined;
  return {
    invalidate: () => markdown.invalidate(),
    render(width) {
      if (width !== lastWidth) {
        markdown.setText(diagrams(source, Math.max(1, width - 2 * padding), mode === "streaming"));
        lastWidth = width;
      }
      return markdown.render(width);
    },
  };
}
