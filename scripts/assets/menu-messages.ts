/** Look up a label seen on camera in a Fujimod WebExtension message catalog. */
import { readFileSync } from 'node:fs';
import { parseArgs } from 'node:util';

const usage = `Usage: node scripts/assets/menu-messages.ts LOCALE QUERY [--source SOURCE]
       node scripts/assets/menu-messages.ts LOCALE --source SOURCE --missing [QUERY]

Search stable keys and translated text. For example, with openfugaku-mods alongside:
  node scripts/assets/menu-messages.ts ../openfugaku-mods/decomp/mods/locales/messages/zh-Hans.json 取景框

Pass a build's fm_i18n_source.json to restrict results to that build and
search its English labels too. --missing lists keys absent from LOCALE.
Print one JSON object per match. Exit 1 for no matches, 2 for invalid input.`;

function isObject(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function messages(path: string): Map<string, string> {
  const catalog: unknown = JSON.parse(readFileSync(path, 'utf8'));
  if (!isObject(catalog)) throw Error(`${path}: expected a message catalog`);
  const entries = new Map<string, string>();
  for (const [key, entry] of Object.entries(catalog)) {
    if (!isObject(entry) || typeof entry.message !== 'string' || !entry.message.trim())
      throw Error(`${path}: ${key} needs a non-empty message`);
    entries.set(key, entry.message);
  }
  return entries;
}

// A camera line break may split a Chinese phrase or separate English words.
function searchable(text: string): string {
  return text.normalize('NFKC').toLowerCase().replace(/\s+/gu, '');
}

function run(): number {
  const { values, positionals } = parseArgs({
    options: {
      source: { type: 'string' },
      missing: { type: 'boolean' },
      help: { type: 'boolean' },
    },
    allowPositionals: true,
  });
  if (values.help) {
    console.log(usage);
    return 0;
  }
  const [locale, query = ''] = positionals;
  const needle = searchable(query);
  if (!locale || positionals.length > 2 || (!needle && !values.missing)) throw Error(usage);
  if (values.missing && !values.source) throw Error('--missing requires --source');

  const translations = messages(locale);
  const source = values.source === undefined ? undefined : messages(values.source);
  let found = false;
  for (const key of (source ?? translations).keys()) {
    const translation = translations.get(key) ?? null;
    if (values.missing && translation !== null) continue;
    const english = source?.get(key);
    if (![key, english, translation].some((text) => text && searchable(text).includes(needle)))
      continue;
    console.log(JSON.stringify({ key, english, translation }));
    found = true;
  }
  return found ? 0 : 1;
}

try {
  process.exitCode = run();
} catch (error) {
  console.error(error instanceof Error ? error.message : String(error));
  process.exitCode = 2;
}
