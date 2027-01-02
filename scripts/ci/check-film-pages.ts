/** Compare observed Q film information counters with walkthrough picker snapshots. */
import { readFileSync } from 'node:fs';
import { parseArgs } from 'node:util';

const usage = `Usage: node scripts/ci/check-film-pages.ts [--skip KEYS] [--group KEYS]... [FILE]

Supply JSON Lines via FILE or stdin. For each Q information page, pair the
film picker's camera.menu() snapshot with the counter read from the display.
For example, this picker has a hidden first row and two selectable films:

{"menu":{"raw_items":[{"value":7},{"value":4},{"value":9}],"item_statuses":[3,0,1],"cursor":2},"counter":"2/2"}

Use --skip 7,9 for selectable values with no numbered page (counter: null).
Use --group 10,11,12 for consecutive filters sharing a page. Repeat for
other families. Keys are decimal row values, not cursor positions.
Exit 0 on agreement, 1 on a mismatch or 2 on invalid input.`;

function keys(list: string): number[] {
  return list.split(',').map((s) => {
    if (!/^\d+$/.test(s) || !Number.isSafeInteger(Number(s))) throw Error(`Invalid key: ${s}`);
    return Number(s);
  });
}

function isObject(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function expected(menu: unknown, skip: Set<number>, groups: Map<number, number>) {
  if (!isObject(menu)) throw Error('Expected a picker snapshot');
  const { cursor, raw_items: rows, item_statuses: statuses } = menu;
  if (!Array.isArray(rows) || !Array.isArray(statuses) || rows.length !== statuses.length)
    throw Error('Expected one item_statuses entry per raw_items row');
  if (
    typeof cursor !== 'number' ||
    !Number.isInteger(cursor) ||
    cursor < 0 ||
    cursor >= rows.length ||
    menu.focus === 'tabs' ||
    menu.selected_item === null
  )
    throw Error('Expected a cursor on a film row');

  // visible_indices covers only the viewport. The counter covers the whole picker.
  let total = 0;
  let page = 0;
  let previous: number | undefined;
  for (const [index, row] of rows.entries()) {
    const status: unknown = statuses[index];
    if (typeof status !== 'number' || ![0, 1, 2, 3].includes(status))
      throw Error(`Invalid status at row ${index}`);
    if (status >= 2) {
      if (index === cursor) throw Error('Cursor on a disabled or hidden film');
      continue;
    }
    if (
      !isObject(row) ||
      typeof row.value !== 'number' ||
      !Number.isSafeInteger(row.value) ||
      row.value < 0
    )
      throw Error(`Invalid film value at row ${index}`);
    if (index === cursor && menu.selected_item !== undefined) {
      const selected = menu.selected_item;
      if (
        !isObject(selected) ||
        selected.value !== row.value ||
        (selected.index !== undefined && selected.index !== row.index)
      )
        throw Error('Picker selection disagrees with cursor');
    }
    if (skip.has(row.value)) continue;
    const group = groups.get(row.value);
    if (group === undefined || group !== previous) total++;
    previous = group;
    if (index === cursor) page = total;
  }
  return page ? `${page}/${total}` : null;
}

function run(): number {
  const { values, positionals } = parseArgs({
    options: {
      skip: { type: 'string' },
      group: { type: 'string', multiple: true },
      help: { type: 'boolean' },
    },
    allowPositionals: true,
  });
  if (values.help) {
    console.log(usage);
    return 0;
  }
  if (positionals.length > 1) throw Error(usage);
  const skip = new Set(values.skip === undefined ? [] : keys(values.skip));
  const groups = new Map<number, number>();
  for (const list of values.group ?? []) {
    const family = keys(list);
    for (const key of family) {
      if (skip.has(key) || groups.has(key)) throw Error(`Conflicting rules for film ${key}`);
      groups.set(key, family[0]);
    }
  }

  const lines = readFileSync(positionals[0] ?? 0, 'utf8').split('\n');
  let checked = 0;
  let mismatches = 0;
  for (const [index, line] of lines.entries()) {
    if (!line.trim()) continue;
    try {
      const sample: unknown = JSON.parse(line);
      if (!isObject(sample) || (sample.counter !== null && typeof sample.counter !== 'string'))
        throw Error('Include the observed counter as a string or null');
      const wanted = expected(sample.menu, skip, groups);
      if (sample.counter !== wanted) {
        console.error(
          `Line ${index + 1}: expected ${wanted}, saw ${JSON.stringify(sample.counter)}`,
        );
        mismatches++;
      }
      checked++;
    } catch (error) {
      throw Error(`Line ${index + 1}: ${error instanceof Error ? error.message : String(error)}`);
    }
  }
  if (!checked) throw Error('No Q film page observations');
  console.log(`Checked ${checked} observations, ${mismatches} mismatches`);
  return mismatches ? 1 : 0;
}

try {
  process.exitCode = run();
} catch (error) {
  console.error(error instanceof Error ? error.message : String(error));
  process.exitCode = 2;
}
