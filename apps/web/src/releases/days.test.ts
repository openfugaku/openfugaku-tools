import { expect, test } from 'vite-plus/test';
import { cameraHistory } from './days';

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
