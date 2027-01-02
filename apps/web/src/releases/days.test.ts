import { expect, test } from 'vite-plus/test';
import { cameraHistory, entryNotes, groupReleases } from './days';

const build = (version: string, models: string[], notes: string) => ({
  version,
  publishedAt: version.slice(0, 10).replaceAll('.', '-') + 'T19:00:00.000Z',
  models,
  notes,
});
const history = [
  build(
    '2028.01.03',
    ['X70', 'X-T20'],
    "## What's new\n\n- Grids. (X70)\n\n## Fixed\n\n- Settings persist.\n- Focus works. (X-T20)",
  ),
  build('2028.01.02', ['X70'], '## Fixed\n\n- Dials work.'),
];

test('a camera’s history keeps its own builds and changes', () => {
  expect(cameraHistory(history, 'X-T20').map(({ version, changes }) => [version, changes])).toEqual(
    [['2028.01.03', '## Fixed\n\n- Settings persist.\n- Focus works.']],
  );
  expect(cameraHistory(history, 'X70').map(({ version, changes }) => [version, changes])).toEqual([
    ['2028.01.03', "## What's new\n\n- Grids.\n\n## Fixed\n\n- Settings persist."],
    ['2028.01.02', '## Fixed\n\n- Dials work.'],
  ]);
});

test('a camera without a release has no history', () => {
  expect(cameraHistory(history, 'X-H1')).toEqual([]);
});

// As the release tool publishes a day with highlights and a camera's first release.
const published = build(
  '2028.01.04',
  ['X70', 'X-T20', 'X-E3'],
  [
    '# Fujimod 2028.01.04',
    'Cameras: X70, X-T20, X-E3.',
    '## New camera: X-E3',
    'Fujimod comes to the X-E3.',
    '## Before you start',
    'Charge the battery.',
    '## Highlights',
    '- **RAW editor** Edit RAW photos in the camera. (X-T20)\n- **Grids** Line up a shot.',
    "## What's new",
    '- Added a RAW editor. (X-T20)\n- Added grids.',
  ].join('\n\n') + '\n',
);

test('a release’s highlights and new cameras are taken out of its changes', () => {
  const notes = entryNotes(groupReleases([published])[0]);
  expect(notes.highlights).toEqual([
    { models: ['X-T20'], title: 'RAW editor', text: 'Edit RAW photos in the camera.' },
    { models: ['X70', 'X-E3', 'X-T20'], title: 'Grids', text: 'Line up a shot.' },
  ]);
  expect(notes.introductions).toBe(
    '# New camera: X-E3\n\nFujimod comes to the X-E3.\n\n## Before you start\n\nCharge the battery.',
  );
  expect(notes.changes).toBe("## What's new\n\n- Added a RAW editor. (X-T20)\n- Added grids.");
});

test('the same highlight in two builds of a day is shown once', () => {
  const again = { ...published, version: '2028.01.04.2', models: ['X-E2'] };
  again.notes = 'Cameras: X-E2.\n\n## Highlights\n\n- **Grids** Line up a shot.\n';
  const { highlights } = entryNotes(groupReleases([again, published])[0]);
  expect(highlights.map(({ title }) => title)).toEqual(['Grids', 'RAW editor']);
  expect(highlights[0].models).toEqual(['X70', 'X-E2', 'X-E3', 'X-T20']);
});

test('only the new camera’s own history has its introduction', () => {
  expect(cameraHistory([published], 'X70')[0].introductions).toBe('');
  expect(cameraHistory([published], 'X-E3')[0].introductions).toContain('Charge the battery.');
});

test('a highlights section in another format stays in the changes', () => {
  const other = { ...published, notes: '## Highlights\n\nA lot is new.\n' };
  const notes = entryNotes(groupReleases([other])[0]);
  expect(notes.highlights).toEqual([]);
  expect(notes.changes).toContain('A lot is new.');
});
