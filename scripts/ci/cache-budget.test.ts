import assert from 'node:assert/strict';
import test from 'node:test';
import { kept, problems, table, type Cache } from './cache-budget.ts';

const hash = (digit: string) => digit.repeat(64);
const cache = (key: string, gigabytes: number, day = 1, ref = 'refs/heads/main'): Cache => ({
  key,
  ref,
  size_in_bytes: gigabytes * 1e9,
  created_at: `2026-01-0${day}T00:00:00Z`,
});
const firmware = cache(`firmware-library-${hash('f')}`, 0.023);

await test('each cache of main counts once, with its newest archive', () => {
  const found = kept([
    cache(`mbx-v2-linux-x64-${hash('a')}`, 3, 1),
    cache(`mbx-v3-linux-x64-${hash('b')}`, 4, 2),
    cache(`mise-v1-linux-x64-ubuntu24-2026.9.15-p692-${hash('a')}`, 2, 1),
    cache(`mise-v1-linux-x64-ubuntu24-2026.9.15-p693-${hash('a')}`, 1, 2),
    cache(`mise-v1-linux-x64-ubuntu26-2026.9.15-p693-${hash('a')}`, 2, 1),
    // One archive for each job's compiler settings, the first hash.
    cache('v1-rust-crates-Linux-x64-b462f564-a303b57c', 0.5, 1),
    cache('v1-rust-crates-Linux-x64-80d3bd6c-a303b57c', 0.4, 1),
    cache(`mbx-v3-linux-x64-${hash('c')}`, 9, 3, 'refs/pull/1/merge'),
  ]);
  assert.deepEqual(
    found.map(({ size_in_bytes }) => size_in_bytes / 1e9),
    [4, 2, 1, 0.5, 0.4],
  );
  assert.match(table(found), /\| mbx-linux-x64 \| 4\.00 GB \|/);
});

await test('caches near the limit or a missing firmware library are reported', () => {
  assert.deepEqual(problems([cache('a', 8.9), firmware]), []);
  assert.match(problems([cache('a', 9), firmware]).join(), /keeps 9\.0 GB .* may keep 9 GB/);
  assert.match(problems([cache('a', 1)]).join(), /Populate firmware cache/);
});
