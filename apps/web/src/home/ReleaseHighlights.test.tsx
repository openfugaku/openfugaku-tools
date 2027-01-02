import { render } from '@solidjs/web';
import { afterEach, expect, test } from 'vite-plus/test';
import { bodyPages } from '../bodies/routes';
import { highlights } from './highlights';
import { ReleaseHighlights } from './ReleaseHighlights';

let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
});
function show(
  version: string,
  options: Omit<Parameters<typeof ReleaseHighlights>[0], 'version'> = {},
) {
  const host = document.createElement('div');
  document.body.append(host);
  dispose = render(() => <ReleaseHighlights version={version} {...options} />, host);
  return host;
}

test('every build of the release day shows the highlights', () => {
  const host = show(highlights.release + '.5');
  expect(host.querySelectorAll('li')).toHaveLength(highlights.items.length);
});

test('a later release does not show old highlights', () => {
  expect(show('2027.01.02').textContent).toBe('');
});

test('the home page keeps the last list, and names its release', () => {
  const heading = (version: string) => show(version, { keep: true }).querySelector('h3');
  expect(heading('2027.01.02')?.textContent).toBe('Highlights of ' + highlights.release);
  dispose?.();
  expect(heading(highlights.release)?.textContent).toBe('Highlights');
  dispose?.();
  expect(heading('2026.01.02')).toBeNull();
});

test('a camera page shows only the highlights that name the camera', () => {
  const items = highlights.items.filter(({ models }) => models.includes('X-T20'));
  const host = show(highlights.release, { model: 'X-T20' });
  expect([...host.querySelectorAll('b')].map((el) => el.textContent)).toEqual(
    items.map(({ title }) => title),
  );
});

test('a release’s own highlights replace the list', () => {
  const published = [{ models: ['X-T20'], title: 'RAW editor', text: 'Edit RAW photos.' }];
  for (const version of ['2028.01.04', highlights.release])
    expect(show(version, { published, model: 'X-T20' }).querySelector('b')?.textContent).toBe(
      'RAW editor',
    );
  expect(show('2028.01.04', { published, model: 'X70' }).textContent).toBe('');
});

test('highlights name cameras that have a page', () => {
  const models = new Set(bodyPages.map(({ model }) => model));
  for (const item of highlights.items)
    for (const model of item.models) expect(models).toContain(model);
});
