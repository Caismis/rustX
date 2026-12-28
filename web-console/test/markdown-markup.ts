// Each mount gets fresh Base UI tooltip trigger IDs, even for identical Markdown.
export function markdownMarkup(container: HTMLElement) {
  return container.innerHTML.replace(/ id="base-ui-_r_[a-z0-9]+_"(?= data-base-ui-tooltip-trigger)/g, ' id="base-ui-trigger"');
}
