// SPDX-License-Identifier: MIT
// Run from the repository root with Node and the GitHub Actions evaluator:
// npm install --no-save --package-lock=false --ignore-scripts @actions/expressions@0.3.62
// node scripts/check-release-gate.mjs

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { Lexer, Parser, Evaluator, data } from '@actions/expressions';

const workflow = readFileSync(new URL('../.github/workflows/release.yml', import.meta.url), 'utf8');
const job = workflow.split(/^  publish:\s*$/m)[1]?.split(/^  \S/m)[0];
const condition = job?.match(/^    if: (.+)$/m)?.[1];
assert.ok(condition, 'missing publish job condition');
const expression = new Parser(new Lexer(condition).lex().tokens, ['github'], []).parse();

for (const [ref, release] of [
  ['refs/heads/main', false],
  ['refs/heads/v5', false],
  ['refs/tags/test', false],
  ['refs/tags/v5.0.1', true],
  ['refs/tags/v5.0.2-rc1', true],
  ])
  {
  for (const event of ['push', 'workflow_dispatch'])
    {
    const github = new data.Dictionary(
      { key: 'ref', value: new data.StringData(ref) },
      { key: 'event_name', value: new data.StringData(event) });
    const context = new data.Dictionary({ key: 'github', value: github });
    const result = new Evaluator(expression, context).evaluate();
    assert.equal(result.coerceString(), String(event === 'push' && release), event + ' ' + ref);
    }
  }
