import { render, type JSX } from '@solidjs/web';
import { afterEach, expect, test, vi } from 'vite-plus/test';
import firmwareVersions from '../../../../catalog/firmware-versions.generated.json';
import { cameraProgress } from '../ui/catalog-progress';
import BodyPage from './Page';
import { bodyPages } from './routes';

// The page without a Fujimod release, an emulator or saved cameras.
vi.mock('../home/CameraSession', () => ({
  CameraSession: (props: { children: (state: object) => JSX.Element }) =>
    props.children({ catalogReady: true, cameras: [] }),
}));

let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
});
function mount(model: string) {
  dispose?.();
  const root = document.createElement('div');
  document.body.replaceChildren(root);
  dispose = render(() => <BodyPage body={bodyPages.find((b) => b.model === model)!} />, root);
  const row = [...root.querySelectorAll('.body-specs > div')].find(
    (entry) => entry.querySelector('dt')?.textContent === 'Stock firmware',
  );
  return {
    stock: row?.querySelector('dd')?.textContent,
    headings: [...root.querySelectorAll('.body-results h2')].map((heading) => heading.textContent),
  };
}

const models = [...new Set(firmwareVersions.releases.map((r) => r.product))];

test.each(models)('the %s page shows the newest stock firmware in the catalog', (model) => {
  const newest = firmwareVersions.releases
    .filter((r) => r.product === model)
    .map((r) => r.version)
    .reduce((a, b) => (Number(b) > Number(a) ? b : a));
  expect(mount(model).stock).toBe(newest + ' ↗');
});

test('recorded results name their own firmware, which can be older than the newest', () => {
  for (const model of models) {
    const version = cameraProgress[model]?.version;
    const [progress, emulator] = mount(model).headings;
    expect(progress, model).toBe(
      'Development progress' + (version ? ' for firmware ' + version : ''),
    );
    if (emulator) expect(emulator, model).toBe('Stock firmware ' + version + ' in the emulator');
  }
});
