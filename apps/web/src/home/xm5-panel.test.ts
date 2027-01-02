import { expect, test } from 'vite-plus/test';
import type { DevicePanel } from '@fujimod/emulator-ui/ui/layout';
import { bodyPanel } from '@fujimod/emulator-ui/panels';

const adapters = import.meta.glob<{ panel: DevicePanel }>('../../devices/*/index.ts');

test('web device adapter loads the shared X-M5 panel', async () => {
  const load = adapters['../../devices/xm5/index.ts'];
  expect(load).toBeDefined();
  const { panel } = await load!();
  expect(panel.body).toBe('xm5');
  expect(panel).toEqual(bodyPanel('xm5'));
  expect(panel.layout.length).toBeGreaterThan(0);
});
