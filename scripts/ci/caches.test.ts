import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import test from 'node:test';

const github = new URL('../../.github/', import.meta.url);
const main = "github.ref == 'refs/heads/main'";

/** A file below .github, with the line endings of a Windows checkout made the same. */
function read(file: string): string {
  return readFileSync(new URL(file, github), 'utf8').replaceAll('\r\n', '\n');
}

/** The steps of a workflow or action file: each list item with the lines below it. */
function steps(text: string): string[] {
  return text.split(/\n(?= *- )/).slice(1);
}

/** Why a step can save a cache outside main, or undefined. */
function savesOutsideMain(step: string): string | undefined {
  const uses = /^\s*(?:- )?uses: (?:&\S+ )?(\S+)@/m.exec(step)?.[1];
  const onMain = new RegExp(`^\\s*(?:- )?if: .*${main.replaceAll('.', '\\.')}`, 'm').test(step);
  const input = (name: string) => step.includes(`${name}: \${{ ${main} }}`);
  if (uses === 'jdx/mise-action')
    return input('cache_save') || step.includes('cache: false') ? undefined : uses;
  if (uses === 'Swatinem/rust-cache') return input('save-if') ? undefined : uses;
  if (uses === 'actions/cache' || uses === 'actions/cache/save') return onMain ? undefined : uses;
  return undefined;
}

await test('only main saves the caches that every pull request shares', () => {
  const files = [
    'actions/setup/action.yml',
    ...readdirSync(new URL('workflows/', github))
      // Populate firmware cache runs on main only: its job says so.
      .filter((name) => name.endsWith('.yml') && name !== 'firmware-cache.yml')
      .map((name) => `workflows/${name}`),
  ];
  const found = files.flatMap((file) =>
    steps(read(file))
      .map(savesOutsideMain)
      .filter((uses) => uses !== undefined)
      .map((uses) => `${file}: ${uses}`),
  );
  assert.deepEqual(found, []);
});

await test('hosted jobs keep incremental state out of the compiler bundle', () => {
  const setup = read('actions/setup/action.yml');
  const hosted = /== github-hosted \]\]; then\n([\s\S]*?)\n *fi\n/.exec(setup)?.[1] ?? '';
  assert.match(hosted, /^ *echo MBX_SHARED_INCREMENTAL=0$/m);
});

await test('the Linux package jobs share no tool archive that only they would use', () => {
  const setup = steps(read('actions/setup/action.yml')).filter((step) =>
    step.includes('uses: jdx/mise-action@'),
  );
  assert.equal(setup.length, 2);
  for (const step of setup) assert.match(step, /^ *cache: \$\{\{ inputs\.tool-cache \}\}$/m);
  const jobs = read('workflows/ci.yml')
    .split(/\n(?= {2}[\w-]+:\n)/)
    .filter((job) => job.includes('uses: ./.github/actions/setup'));
  assert.equal(jobs.length, 2);
  for (const job of jobs) {
    assert.match(job, /ubuntu-24\.04/);
    // The macOS archive stays: the native job on it is the slowest.
    const wanted = job.includes('macos')
      ? /^ *tool-cache: \$\{\{ runner\.os == 'macOS' \}\}$/m
      : /^ *tool-cache: 'false'$/m;
    assert.match(job, wanted);
  }
});

await test('main builds its compiler bundle without an older one', () => {
  const restore = steps(read('actions/setup/action.yml')).find((step) =>
    step.includes('id: compiler-cache'),
  );
  const [, key] = /^ *key: (\S+-)\$\{\{ hashFiles\(/m.exec(restore ?? '') ?? [];
  assert.ok(key);
  const fallback = `restore-keys: \${{ github.ref != 'refs/heads/main' && '${key}' || '' }}`;
  assert.ok(restore?.includes(fallback));
});
