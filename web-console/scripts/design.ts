import { readdirSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { parse } from 'postcss';
import ts from 'typescript';

const src = resolve(import.meta.dirname, '../src');
const theme = 'components/ui/coss.css';
const fonts = 'presentation/theme/base.css';
const blockStyles = 'presentation/agent/blockCss.ts';
const disclosure = 'presentation/primitives/DisclosureRow.tsx';
const owners = new Map<string, string>();
for (const file of [theme, fonts, 'presentation/theme/typography.css', 'presentation/theme/reset.css']) {
  parse(readFileSync(resolve(src, file), 'utf8')).walkDecls(/^--/, declaration => {
    const previous = owners.get(declaration.prop);
    if (previous && previous !== file) throw Error(`${declaration.prop} belongs to ${previous}, also declared in ${file}`);
    owners.set(declaration.prop, file);
  });
}

export function designViolations(path: string, source: string): string[] {
  const file = path.replaceAll('\\', '/');
  if (file.startsWith('presentation/markdown/vendor/')) return [];
  const errors: string[] = [];
  const report = (line: number, message: string) => errors.push(`src/${file}:${line} ${message}`);
  function check(name: string, line: number) {
    const owner = owners.get(name);
    if (owner && owner !== file) report(line, `Use var(${name}) from ${owner} instead of overriding it.`);
  }
  if (file.endsWith('.css')) {
    const css = parse(source, { from: file });
    css.walkDecls(/^--/, declaration => {
      check(declaration.prop, declaration.source!.start!.line);
    });
    css.walkAtRules(/^font-face$/i, rule => {
      if (file !== fonts) report(rule.source!.start!.line, `Register local fonts in ${fonts}.`);
    });
    return errors;
  }

  if (/^presentation\/primitives\/(Button|MenuSurface)\.tsx$/.test(file)) {
    report(1, 'Use components/ui/button or presentation/primitives/Menu.');
  }
  const tree = ts.createSourceFile(file, source, ts.ScriptTarget.Latest, true);
  const agent = /^(app|presentation)\/agent\//.test(file);
  const messageBlock = agent && tree.statements.some(statement => ts.isImportDeclaration(statement)
    && ts.isStringLiteral(statement.moduleSpecifier) && /\/(blockCss|DisclosureRow|toolCss|messageCss)$/.test(statement.moduleSpecifier.text));
  function visit(node: ts.Node) {
    const line = () => tree.getLineAndCharacterOfPosition(node.getStart(tree)).line + 1;
    if (ts.isPropertyAssignment(node)) {
      const key = ts.isComputedPropertyName(node.name) ? node.name.expression : node.name;
      if (ts.isStringLiteralLike(key)) check(key.text, line());
    }
    if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression)) {
      const method = node.expression.name.text;
      const key = node.arguments[0];
      if (key && ts.isStringLiteralLike(key)) {
        if (method === 'setProperty') check(key.text, line());
        if (['setAttribute', 'toggleAttribute'].includes(method) && key.text === 'data-ds-dark-theme' && file !== 'app/appearance.ts') {
          report(line(), 'Apply the body theme through app/appearance.ts.');
        }
      }
    }
    if (ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node)) {
      const tag = node.tagName.getText(tree);
      if (tag === 'dialog') report(line(), 'Use presentation/primitives/Modal for blocking decisions.');
      for (const attr of node.attributes.properties) {
        if (!ts.isJsxAttribute(attr)) continue;
        const name = attr.name.getText(tree);
        if ((name === 'data-disclosure-header' || name === 'data-disclosure-row') && file !== disclosure) {
          report(line(), 'Use DisclosureRow for message expansion, keyboard activation and focus.');
        }
        if (name === 'data-assistant-message' && file !== 'presentation/agent/Message.tsx') {
          report(line(), 'Use AssistantMessage for visible block spacing and response actions.');
        }
        if (name === 'data-ds-dark-theme') report(line(), 'Inherit the body theme from app/appearance.ts.');
        const value = attr.initializer && ts.isJsxExpression(attr.initializer) ? attr.initializer.expression : attr.initializer;
        if (name === 'role' && value && ts.isStringLiteralLike(value) && value.text === 'button' && (tag === 'div' || tag === 'span')) {
          const attribute = (key: string) => node.attributes.properties.find((prop): prop is ts.JsxAttribute =>
            ts.isJsxAttribute(prop) && prop.name.getText(tree) === key)?.initializer;
          const index = attribute('tabIndex');
          const stop = index && ts.isJsxExpression(index) ? index.expression : index;
          if ((!stop || !(ts.isNumericLiteral(stop) || ts.isStringLiteralLike(stop)) || stop.text !== '0')
            || !(attribute('onKeyDown') || attribute('onKeyUp'))) {
            report(line(), 'Use components/ui/button. Custom button roles need a tab stop and keyboard activation.');
          }
        }
        if (name === 'aria-modal' && (!value || value.kind === ts.SyntaxKind.TrueKeyword || (ts.isStringLiteralLike(value) && value.text === 'true'))) {
          report(line(), 'Use presentation/primitives/DialogSurface for focus containment and return.');
        }
      }
    }
    if (ts.isStringLiteralLike(node) || ts.isTemplateHead(node) || ts.isTemplateMiddle(node) || ts.isTemplateTail(node)) {
      if (agent && file !== blockStyles && node.text.includes('--dsh-content-font-size-secondary')) {
        report(line(), 'Use blockCss.rowText, detail or caption for secondary message text.');
      }
      if ((messageBlock || file === disclosure) && /(?:^|\s)(?:text-\[\d+(?:\.\d+)?px\]|\[font-size:|text-(?:xs|sm|base|lg)\b|(?:h|pl|ml)-\[calc\((?:22|24)px\+var\(--dsh-content-font-delta)/.test(node.text)) {
        report(line(), 'Use blockCss typography and row geometry so message blocks scale together.');
      }
      for (const match of node.text.matchAll(/\[(--[\w-]+):/g)) check(match[1], line());
    }
    ts.forEachChild(node, visit);
  }
  visit(tree);
  return errors;
}

if (import.meta.main) {
  const files = readdirSync(src, { recursive: true, encoding: 'utf8' }).filter(file => /\.(css|tsx?)$/.test(file));
  const errors = files.flatMap(file => designViolations(file, readFileSync(resolve(src, file), 'utf8')));
  if (errors.length) {
    console.error(errors.join('\n'));
    process.exitCode = 1;
  } else {
    console.log(`Verified design ownership for ${owners.size} shared tokens and the application theme and modal.`);
  }
}
