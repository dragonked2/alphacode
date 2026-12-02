import assert from 'node:assert/strict';
import { readFile, readdir } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

// Accessibility names are checked with the TypeScript AST (not regex) so
// arrow functions and nested JSX in props cannot hide a button or control.
//
// Rules enforced:
//  1. An icon-only <button> (no text in its children) must carry aria-label
//     or aria-labelledby. `title` alone is not an accessible name: it is not
//     announced reliably by screen readers and never appears on touch.
//  2. Every <input>/<textarea>/<select> must be programmatically labelled:
//     aria-label, aria-labelledby, an id a <label htmlFor> can target, or
//     wrapping in a <label>. A placeholder is not a label.

async function walk(dir) {
  const out = [];
  for (const e of await readdir(dir, { withFileTypes: true })) {
    const p = new URL(e.name + (e.isDirectory() ? '/' : ''), dir);
    if (e.isDirectory()) out.push(...(await walk(p)));
    else if (e.name.endsWith('.tsx')) out.push(p);
  }
  return out;
}

const NON_TEXT_IDENTIFIERS = new Set(['icon', 'Icon']);

function expressionHasText(node) {
  let hasJsx = false;
  let hasText = false;
  const scan = n => {
    if (ts.isJsxElement(n) || ts.isJsxSelfClosingElement(n)) { hasJsx = true; return; }
    if (
      ts.isStringLiteral(n) ||
      ts.isNoSubstitutionTemplateLiteral(n) ||
      ts.isTemplateExpression(n) ||
      ts.isCallExpression(n)
    ) hasText = true;
    if (ts.isIdentifier(n) && !NON_TEXT_IDENTIFIERS.has(n.text)) hasText = true;
    if (ts.isPropertyAccessExpression(n) && NON_TEXT_IDENTIFIERS.has(n.name.text)) {
      // `{tab.icon}` renders a stored element, not text; skip its subtree.
      return;
    }
    ts.forEachChild(n, scan);
  };
  scan(node);
  if (hasJsx) {
    // Element conditionals such as {open ? <ChevronUp/> : <ChevronDown/>}:
    // only text inside the elements' children counts.
    let inner = false;
    const scanChildren = n => {
      if (ts.isJsxElement(n)) inner = inner || n.children.some(childHasText);
      ts.forEachChild(n, scanChildren);
    };
    scanChildren(node);
    return inner;
  }
  return hasText;
}

function childHasText(child) {
  if (ts.isJsxText(child)) return child.text.trim().length > 0;
  if (ts.isJsxExpression(child)) return child.expression ? expressionHasText(child.expression) : false;
  if (ts.isJsxElement(child)) return child.children.some(childHasText);
  return false; // self-closing elements (icons) carry no text
}

function attrNames(opening) {
  return new Set(
    opening.attributes.properties.filter(p => p.name).map(p => p.name.text),
  );
}

function attrString(opening, name) {
  const attr = opening.attributes.properties.find(
    p => p.name && p.name.text === name,
  );
  return attr && attr.initializer && ts.isStringLiteral(attr.initializer)
    ? attr.initializer.text
    : '';
}

async function collect() {
  const files = await walk(new URL('../src/', import.meta.url));
  const buttonOffenders = [];
  const controlOffenders = [];
  for (const f of files) {
    const src = await readFile(f, 'utf8');
    const sf = ts.createSourceFile(f.pathname, src, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
    const rel = f.pathname.split('/ui/')[1] || f.pathname;
    const visit = (node, inLabel) => {
      let labelled = inLabel;
      if (ts.isJsxElement(node)) {
        const opening = node.openingElement;
        const tag = opening.tagName.text;
        labelled = inLabel || tag === 'label';
        if (tag === 'button') {
          const attrs = attrNames(opening);
          if (
            !node.children.some(childHasText) &&
            !attrs.has('aria-label') &&
            !attrs.has('aria-labelledby')
          ) {
            const line = sf.getLineAndCharacterOfPosition(node.getStart()).line + 1;
            buttonOffenders.push(`${rel}:${line}`);
          }
        }
        if (['input', 'textarea', 'select'].includes(tag)) {
          const attrs = attrNames(opening);
          if (
            !attrs.has('aria-label') &&
            !attrs.has('aria-labelledby') &&
            !attrs.has('id') &&
            !labelled
          ) {
            const line = sf.getLineAndCharacterOfPosition(node.getStart()).line + 1;
            controlOffenders.push(`${rel}:${line} <${tag}>`);
          }
        }
      }
      if (ts.isJsxSelfClosingElement(node)) {
        const tag = node.tagName.text;
        if (['input', 'textarea', 'select'].includes(tag)) {
          const attrs = attrNames(node);
          if (
            attrString(node, 'type') !== 'hidden' &&
            !attrs.has('hidden') &&
            !attrs.has('aria-label') &&
            !attrs.has('aria-labelledby') &&
            !attrs.has('id') &&
            !inLabel
          ) {
            const line = sf.getLineAndCharacterOfPosition(node.getStart()).line + 1;
            controlOffenders.push(`${rel}:${line} <${tag}>`);
          }
        }
      }
      ts.forEachChild(node, child => visit(child, labelled));
    };
    visit(sf, false);
  }
  return { buttonOffenders, controlOffenders };
}

test('icon-only buttons have an accessible name', async () => {
  const { buttonOffenders } = await collect();
  assert.deepEqual(buttonOffenders, []);
});

test('form controls have a programmatic label', async () => {
  const { controlOffenders } = await collect();
  assert.deepEqual(controlOffenders, []);
});
