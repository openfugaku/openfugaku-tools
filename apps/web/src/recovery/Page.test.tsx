import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { render } from '@solidjs/web';
import { initialize } from 'fujimod';
import { flush } from 'solid-js';
import { beforeAll, expect, test, vi } from 'vite-plus/test';
import type { FirmwareLibrary } from '../cameras/firmware-library';
import { RecoveryForm } from './Page';

beforeAll(async () => {
  await initialize({
    module_or_path: await readFile(resolve('../../bindings/javascript/pkg/fujimod_bg.wasm')),
  });
});

/** A camera page's recovery text and how many controls each button group holds. */
async function instructions(model: string) {
  const library: Partial<FirmwareLibrary> = {
    ready: () => true,
    busy: () => false,
    selected: () => undefined,
    chosen: () => undefined,
  };
  const host = document.createElement('div');
  const dispose = render(
    () => <RecoveryForm library={library as FirmwareLibrary} model={model} />,
    host,
  );
  try {
    return await vi.waitFor(() => {
      flush();
      const groups = [...host.querySelectorAll('.power-combo-keys')];
      expect(groups).not.toHaveLength(0);
      return {
        text: host.textContent,
        held: groups.map((group) => group.querySelectorAll('[data-part]').length),
      };
    });
  } finally {
    dispose();
  }
}

test('X-Processor 5 recovery says that a green LED with a dark screen is normal', async () => {
  const { text, held } = await instructions('X-T5');
  expect(text).toContain('The green LED lights while the SD card starts:');
  expect(text).toContain('The screen stays dark while the SD card loads.');
  // Both command dials and DISP/BACK, held together.
  expect(held).toEqual([3]);
});

test('X-Processor 4 recovery asks for DISP/BACK after the LED lights', async () => {
  const { text, held } = await instructions('X-S10');
  expect(text).toContain('Then hold this until the screen lights');
  expect(text).not.toContain('The screen stays dark');
  expect(held).toEqual([2, 1]);
});
