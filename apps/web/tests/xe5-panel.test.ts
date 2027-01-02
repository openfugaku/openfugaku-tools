import { expect, test } from 'vite-plus/test';
import { bodyPanel } from '@fujimod/emulator-ui/panels';
import type { DevicePanel } from '@fujimod/emulator-ui/ui/layout';

test('the web device loader discovers the shared X-E5 panel', async () => {
  const adapters = import.meta.glob<{ panel: DevicePanel }>('../devices/*/index.ts');
  const device = await adapters['../devices/xe5/index.ts']!();
  expect(device.panel.body).toBe('xe5');
  expect(device.panel).toEqual(bodyPanel('xe5'));
});
