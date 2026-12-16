import { createHash } from 'node:crypto';
import ts from 'typescript';

export function enclosingOwnerName(node: ts.Node): string {
  let current: ts.Node | undefined = node.parent;
  while (current) {
    if (ts.isFunctionDeclaration(current) && current.name) return current.name.text;
    if (ts.isMethodDeclaration(current) && ts.isIdentifier(current.name)) return current.name.text;
    if ((ts.isArrowFunction(current) || ts.isFunctionExpression(current)) && current.parent && ts.isVariableDeclaration(current.parent) && ts.isIdentifier(current.parent.name)) {
      return current.parent.name.text;
    }
    if ((ts.isArrowFunction(current) || ts.isFunctionExpression(current)) && current.parent && ts.isPropertyAssignment(current.parent) && ts.isIdentifier(current.parent.name)) {
      return current.parent.name.text;
    }
    current = current.parent;
  }
  return '<module>';
}

const printer = ts.createPrinter({ removeComments: true });

export function siteHash(sf: ts.SourceFile, node: ts.Node): string {
  const normalized = printer.printNode(ts.isExpression(node) ? ts.EmitHint.Expression : ts.EmitHint.Unspecified, node, sf);
  return createHash('sha256').update(normalized).digest('hex').slice(0, 12);
}
