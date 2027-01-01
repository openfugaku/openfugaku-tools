import { render } from '@solidjs/web';
import { afterEach, expect, test } from 'vite-plus/test';
import { groupReleases } from './days';
import { ReleaseEntry } from './ReleaseEntry';

let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
});
const list = '## Fixed\n\n- Settings persist.';
function show(notes: string, foldIntroductions = false) {
  const builds = ['', '.2'].map((build, i) => ({
    version: '2028.01.02' + build,
    publishedAt: '2028-01-02T19:00:00.000Z',
    models: [i ? 'X-T20' : 'X70'],
    notes: i ? notes : list,
  }));
  const host = document.createElement('div');
  document.body.append(host);
  const [entry] = groupReleases(builds.reverse());
  dispose = render(
    () => <ReleaseEntry entry={entry} foldIntroductions={foldIntroductions} />,
    host,
  );
  return host;
}

test('a written lead stays visible and the changes wait in a closed row', async () => {
  const host = show('Cameras: X-T20.\n\nNow for the X-T20.\n\n' + list);
  expect(host.querySelector('p')?.textContent).toBe('Now for the X-T20.');
  const row = host.querySelector('details')!;
  expect(row.open).toBe(false);
  expect(host.querySelector('li')).toBeNull();
  row.open = true;
  await expect.poll(() => host.querySelector('li')?.textContent).toBe('Settings persist.');
});

test('an introduction is visible on the release page and folded on the home page', () => {
  const introduction = '# First release\n\nHello.\n\n## Features\n\n- LUTs';
  expect(show(introduction).textContent).toContain('LUTs');
  dispose?.();
  const home = show(introduction, true);
  expect(home.textContent).not.toContain('LUTs');
  expect(home.querySelector('details')).not.toBeNull();
});

test('a release page without a written part shows its changes', () => {
  const host = show(list);
  expect(host.querySelector('details')).toBeNull();
  expect(host.querySelector('li')?.textContent).toBe('Settings persist.');
});
