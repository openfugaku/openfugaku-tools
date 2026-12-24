import { expect, test } from 'vite-plus/test';
import { changesOnlyPages, submissionProblems, type Submission } from './submission.ts';

const bytes = (value: string) => Uint8Array.from(value, (character) => character.charCodeAt(0));
function submit(contents: Record<string, string>, more: Partial<Submission> = {}) {
  return submissionProblems({
    author: 'mina',
    changed: Object.keys(contents).map((file) => `community/mina/${file}`),
    files: Object.keys(contents),
    read: async (file) => bytes(contents[file]),
    ...more,
  });
}
const png = '\x89PNG\r\n\x1a\n';

test('an author can change or remove their own page', async () => {
  expect(
    await submit({ 'profile.toml': 'intro = "Hello"', 'page.md': '# Hi', 'images/a.png': png }),
  ).toEqual([]);
  expect(await submit({}, { changed: ['community/mina/profile.toml'] })).toEqual([]);
});

test('a page change outside the rules says what to fix', async () => {
  const profile = { 'profile.toml': '' };
  expect(await submit(profile, { changed: ['community/tomas/profile.toml'] })).toEqual([
    'community/tomas/profile.toml is outside community/mina/',
  ]);
  expect(await submit({ 'page.md': 'x' })).toEqual(['community/mina/profile.toml is missing.']);
  expect(await submit({ ...profile, 'page.html': 'x' })).toEqual([
    'community/mina/page.html is not an allowed file.',
  ]);
  expect(await submit({ ...profile, 'images/a.png': '<svg/>' })).toEqual([
    'community/mina/images/a.png is not a PNG, JPEG or WebP image.',
  ]);
  expect(await submit({ ...profile, 'page.md': 'x'.repeat(40_000) })).toEqual([
    'community/mina/page.md is larger than 32 KB.',
  ]);
  expect(await submit({ 'profile.toml': 'color = "red"' })).toEqual([
    'community/mina/profile.toml: Unknown field: color',
  ]);
  expect((await submit({ 'profile.toml': 'intro = ' }))[0]).toContain('profile.toml: ');
});

test('only pull requests about pages alone take the short check', () => {
  expect(changesOnlyPages(['community/mina/page.md'])).toBe(true);
  expect(changesOnlyPages(['community/README.md'])).toBe(false);
  expect(changesOnlyPages(['community/mina/page.md', 'apps/web/worker.ts'])).toBe(false);
  expect(changesOnlyPages([])).toBe(false);
});
