// Fail when the caches that main keeps come close to GitHub's limit, or when
// one that nothing recreates is gone. All caches of the repository share 10 GB.
// Above that GitHub deletes those unused the longest, whatever they cost to
// make: the firmware library of the Rust test shards is 23 MB and only a person
// can put it back. This reads the caches from standard input, one JSON object a
// line, and prints them as Markdown for the job summary.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

export type Cache = { key: string; ref: string; size_in_bytes: number; created_at: string };

const GB = 1e9;
/** Room for the pull requests' caches and for an old and a new archive side by side for a while. */
export const budget = 9 * GB;
/** Caches that no build recreates, with the workflow that does. */
const required = { 'firmware-library-': 'Populate firmware cache' };

/**
 * The key without the parts that a newer archive changes: our version number,
 * mise's cache period and the hash of the content at the end.
 */
function family(key: string): string {
  return key.replace(/-v\d+(?=-)/, '').replace(/(?:-p\d+)?-[0-9a-f]{8,}$/, '');
}

/** The newest cache of each family on main. An older one is unused, so GitHub deletes it first. */
export function kept(caches: Cache[]): Cache[] {
  const newest = new Map<string, Cache>();
  for (const cache of caches) {
    if (cache.ref !== 'refs/heads/main') continue;
    const other = newest.get(family(cache.key));
    if (!other || other.created_at < cache.created_at) newest.set(family(cache.key), cache);
  }
  return [...newest.values()].sort((a, b) => b.size_in_bytes - a.size_in_bytes);
}

/** What is wrong with main's caches, as sentences for a person. */
export function problems(caches: Cache[]): string[] {
  const found = [];
  const total = caches.reduce((sum, cache) => sum + cache.size_in_bytes, 0);
  if (total > budget)
    found.push(
      `main keeps ${(total / GB).toFixed(1)} GB of caches and may keep ${budget / GB} GB. ` +
        'Make the largest smaller, or GitHub deletes caches that are still needed.',
    );
  for (const [prefix, workflow] of Object.entries(required))
    if (!caches.some(({ key }) => key.startsWith(prefix)))
      found.push(`No ${prefix}* cache on main. Run the workflow "${workflow}" on main.`);
  return found;
}

export function table(caches: Cache[]): string {
  const rows = caches.map(
    (cache) => `| ${family(cache.key)} | ${(cache.size_in_bytes / GB).toFixed(2)} GB |`,
  );
  return ['| Cache on main | Size |', '|---|---|', ...rows].join('\n');
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const lines = readFileSync(0, 'utf8').split('\n').filter(Boolean);
  const caches = kept(lines.map((line) => JSON.parse(line) as Cache));
  console.log(table(caches));
  for (const problem of problems(caches)) {
    console.error(`::error::${problem}`);
    process.exitCode = 1;
  }
}
