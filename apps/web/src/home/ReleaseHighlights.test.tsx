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
function show(version: string) {
  const host = document.createElement('div');
  document.body.append(host);
  dispose = render(() => <ReleaseHighlights version={version} />, host);
  return host;
}

test('every build of the release day shows the highlights', () => {
  const host = show(highlights.release + '.5');
  expect(host.querySelectorAll('li')).toHaveLength(highlights.items.length);
});

test('a later release does not show old highlights', () => {
  expect(show('2027.01.02').textContent).toBe('');
});

test('highlights name cameras that have a page', () => {
  const models = new Set(bodyPages.map(({ model }) => model));
  for (const item of highlights.items)
    for (const model of item.models) expect(models).toContain(model);
});
