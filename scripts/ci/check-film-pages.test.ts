import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const script = fileURLToPath(new URL('./check-film-pages.ts', import.meta.url));

function check(samples: unknown[], ...args: string[]) {
  return spawnSync(process.execPath, [script, ...args], {
    input: samples.map((sample) => JSON.stringify(sample)).join('\r\n'),
    encoding: 'utf8',
  });
}

function snapshot(cursor: number, counter: string | null, statuses = [0, 3, 1, 2, 0]) {
  return {
    menu: {
      raw_items: [20, 17, 10, 40, 30].map((value, index) => ({ index, value })),
      item_statuses: statuses,
      visible_indices: [cursor],
      cursor,
    },
    counter,
  };
}

await test('recounts the full picker after moving back and changing availability', () => {
  const result = check([
    snapshot(4, '3/3'),
    snapshot(2, '2/3'),
    snapshot(0, '1/3'),
    snapshot(4, '4/4', [0, 0, 1, 2, 0]),
  ]);
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /Checked 4 observations, 0 mismatches/);
});

await test('unnumbered films and adjacent filters use the supplied picker rules', () => {
  const all = [0, 0, 0, 0, 0];
  const result = check(
    [
      snapshot(0, null, all),
      snapshot(1, '1/2', all),
      snapshot(2, '1/2', all),
      snapshot(3, '2/2', all),
      snapshot(4, '2/2', all),
    ],
    '--skip',
    '20',
    '--group',
    '17,10',
    '--group',
    '40,30',
  );
  assert.equal(result.status, 0, result.stderr);
});

await test('reports every incorrect numerator, denominator and unexpected counter', () => {
  const result = check(
    [snapshot(4, '1/2'), snapshot(2, '1/3'), snapshot(0, '1/2')],
    '--skip',
    '20',
  );
  assert.equal(result.status, 1);
  assert.match(result.stderr, /Line 1: expected 2\/2, saw "1\/2"/);
  assert.match(result.stderr, /Line 2: expected 1\/2, saw "1\/3"/);
  assert.match(result.stderr, /Line 3: expected null/);
});

await test('empty input, stale cursors, incomplete rows and overlapping rules are errors', () => {
  assert.equal(check([]).status, 2);
  assert.equal(check([snapshot(1, null)]).status, 2);
  assert.equal(check([snapshot(5, null)]).status, 2);
  assert.equal(check([snapshot(0, '1/1', [0])]).status, 2);
  assert.equal(check([snapshot(0, null)], '--skip', '20', '--group', '20,10').status, 2);
});

await test('a stale selected_item cannot certify the counter of another film', () => {
  const { menu, counter } = snapshot(2, '2/3');
  const sample = (index: number) => ({
    menu: { ...menu, selected_item: menu.raw_items[index] },
    counter,
  });
  const result = check([sample(2), sample(4)]);
  assert.equal(result.status, 2);
  assert.match(result.stderr, /Line 2: Picker selection disagrees with cursor/);
});
