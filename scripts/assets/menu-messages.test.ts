import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test, { type TestContext } from 'node:test';
import { fileURLToPath } from 'node:url';

const script = fileURLToPath(new URL('./menu-messages.ts', import.meta.url));

function fixture(t: TestContext) {
  const cwd = mkdtempSync(join(tmpdir(), 'menu-messages-'));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  function write(name: string, catalog: unknown) {
    writeFileSync(join(cwd, name), JSON.stringify(catalog));
  }
  write('zh-Hans.json', {
    'guide/grid.label': { message: '构图\n线' },
    'other/grid.label': { message: '构图线' },
  });
  write('source.json', {
    'guide/grid.label': { message: 'FRAMING GUIDE', description: 'Overlay' },
    'guide/exit.label': { message: 'EXIT' },
  });
  write('broken.json', { 'guide/grid.label': { message: 'GRID' }, 'guide/bad.label': {} });
  return (...args: string[]) =>
    spawnSync(process.execPath, [script, 'zh-Hans.json', ...args], { cwd, encoding: 'utf8' });
}

await test('a phrase across a line break finds both keys and preserves the camera text', (t) => {
  const run = fixture(t);
  const result = run('构图线');
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(
    result.stdout
      .trim()
      .split('\n')
      .map((line) => JSON.parse(line)),
    [
      { key: 'guide/grid.label', translation: '构图\n线' },
      { key: 'other/grid.label', translation: '构图线' },
    ],
  );
  assert.equal(run('OTHER/grid').status, 0);
  assert.equal(run('其他').status, 1);
});

await test('source keys scope the search and distinguish untranslated labels', (t) => {
  const run = fixture(t);
  const result = run('--source', 'source.json', 'framing guide');
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(JSON.parse(result.stdout), {
    key: 'guide/grid.label',
    english: 'FRAMING GUIDE',
    translation: '构图\n线',
  });
  assert.equal(run('--source', 'source.json', 'other/grid').status, 1);
  const missing = run('--source', 'source.json', '--missing');
  assert.equal(missing.status, 0, missing.stderr);
  assert.deepEqual(JSON.parse(missing.stdout), {
    key: 'guide/exit.label',
    english: 'EXIT',
    translation: null,
  });
});

await test('bad inputs fail before printing any matches', (t) => {
  const run = fixture(t);
  assert.equal(run('--missing').status, 2);
  assert.equal(run('   ').status, 2);
  const invalid = run('--source', 'broken.json', 'grid');
  assert.equal(invalid.status, 2);
  assert.match(invalid.stderr, /broken\.json: guide\/bad.label/);
  assert.equal(invalid.stdout, '');
});
