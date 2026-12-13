import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/components/layout/PanelBoundary.tsx', import.meta.url), 'utf8');
const start = source.indexOf('export class PanelBoundary');
const end = source.indexOf('\nfunction PanelError', start);
assert.ok(start >= 0 && end > start);
// Exercise the boundary lifecycle without a browser renderer. React owns the
// scheduling; this harness applies the same state patches synchronously.
const harness = `class Component {
  constructor(props) { this.props = props; }
  setState(patch) { this.state = { ...this.state, ...patch }; }
}
${source.slice(start, end)}`;
const { outputText } = ts.transpileModule(harness, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext, jsx: ts.JsxEmit.React },
});
const { PanelBoundary } = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

test('healthy conversation changes retain the transcript instance', () => {
  const transcript = { id: 'retained child' };
  const boundary = new PanelBoundary({ resetKey: 'first', children: transcript });
  const previous = boundary.props;
  boundary.props = { resetKey: 'second', children: transcript };
  boundary.componentDidUpdate(previous);
  assert.equal(boundary.render(), transcript);
  assert.equal(boundary.state.failed, false);
});

test('failed panels recover on context change and stay failed in the same context', () => {
  const boundary = new PanelBoundary({ resetKey: 'first' });
  boundary.state = PanelBoundary.getDerivedStateFromError();
  boundary.componentDidUpdate({ resetKey: 'first' });
  assert.equal(boundary.state.failed, true);
  boundary.props = { resetKey: 'second' };
  boundary.componentDidUpdate({ resetKey: 'first' });
  assert.equal(boundary.state.failed, false);
});
