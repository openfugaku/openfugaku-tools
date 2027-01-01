import { expect, test } from 'vite-plus/test';
import { buildDownloadPath, entryNotes, groupReleases, releaseDay } from '../src/releases/days';
import { releasePath } from '../src/patch/releases';
import type { SiteRelease } from '../src/site-releases';

const day = '2026.12.31';
const first: SiteRelease = {
  version: day,
  publishedAt: '2026-12-31T19:00:00.000Z',
  models: ['X70', 'X-E2'],
  notes:
    '# Fujimod 2026.12.31\n\nCameras: X70, X-E2.\n\n## What to test\n\n- Take a photo.\n\n## Fixed\n\n- Settings persist.\n- **Playback** works. (X70)',
};
const second: SiteRelease = {
  version: day + '.2',
  publishedAt: '2027-01-01T06:00:00.000Z',
  models: ['X-E2S'],
  notes:
    "# Fujimod 2026.12.31.2\r\n\r\nCameras: X-E2S.\r\n\r\n## What's new\r\n\r\n- Try [Crop](feature:crop).\r\n\r\n## Fixed\r\n\r\n- Settings persist.\r\n- **Playback** works. (X-E2S)\r\n- Save (RAW).",
};

test('one entry per build date, even if a build publishes after midnight', () => {
  const groups = groupReleases([second, { ...first, version: day + '.10' }, first]);
  expect(groups).toHaveLength(1);
  expect(groups[0].version).toBe(day);
  expect(groups[0].date.slice(0, 10)).toBe('2026-12-31');
  expect(groups[0].builds.map((r) => r.version)).toEqual([day + '.10', day + '.2', day]);
  expect(groups[0].models).toEqual(['X70', 'X-E2', 'X-E2S']);
});

test('build notes are merged by section, preserving scope, formatting and test instructions', () => {
  expect(entryNotes(groupReleases([second, first])[0]).changes).toBe(
    [
      "## What's new",
      '- Try [Crop](feature:crop). (X-E2S)',
      '## Fixed',
      '- Settings persist.\n- **Playback** works. (X70, X-E2S)\n- Save (RAW). (X-E2S)',
      '## What to test',
      '- Take a photo. (X70, X-E2)',
    ].join('\n\n'),
  );
});

test('preserves free-form notes and does not combine earlier numbered releases', () => {
  const prose = { ...second, notes: 'An introduction.\n\n## Details\n\nMore here.' };
  expect(entryNotes(groupReleases([prose, first])[0]).changes).toContain(prose.notes);
  expect(groupReleases(['0.2.5', '0.2.6'].map((version) => ({ ...first, version })))).toHaveLength(
    2,
  );
  for (const tag of [
    '0.3.1',
    '2026.12.31.1',
    '2026.12.31.03',
    '2026.02.29',
    'latest',
    '2026.13.01',
  ]) {
    expect(releaseDay(tag)).toBeUndefined();
  }
  expect(releaseDay('2028.02.29.2')).toBe('2028.02.29');
});

test('timeline links select exact builds without redirecting asset URLs to the first build', () => {
  expect(buildDownloadPath(first)).toBe('/releases/2026.12.31/?build=2026.12.31#installation');
  expect(buildDownloadPath(second)).toBe('/releases/2026.12.31/?build=2026.12.31.2#installation');
  expect(releasePath(second.version)).toBe('/releases/2026.12.31.2/');
});

test('an introduction with its own title stays apart from the changes', () => {
  const introduction = {
    ...second,
    version: day + '.3',
    models: ['X-T20'],
    notes: '# First release for the X-T20\n\n## Features\n\n- LUTs',
  };
  const notes = entryNotes(groupReleases([second, introduction, first])[0]);
  expect(notes.introductions).toBe(introduction.notes);
  expect(notes.changes).toContain('- Settings persist. (X70, X-E2, X-E2S)');
  expect(notes.changes).not.toContain('LUTs');
  expect(entryNotes(groupReleases([introduction])[0]).changes).toBe('');
});

test('text before the first list is the lead, and the lists still merge', () => {
  const written = {
    ...second,
    notes: second.notes.replace('X-E2S.\r\n', 'X-E2S.\r\n\r\nNow for the X-E2S.\r\n'),
  };
  const notes = entryNotes(groupReleases([written, first])[0]);
  expect(notes.lead).toBe('Now for the X-E2S.');
  expect(notes.changes).toBe(entryNotes(groupReleases([second, first])[0]).changes);
});
