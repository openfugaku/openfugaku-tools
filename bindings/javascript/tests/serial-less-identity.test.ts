// A camera without a USB serial number cannot be told apart from another of
// its model, so a returning one never takes an absent owner's place. This
// exercises production Wasm/nusb, with no USB hardware.
import { readFile } from 'node:fs/promises';
import assert from 'node:assert/strict';
import test from 'node:test';
import { initialize, usb } from '../dist/index.js';
import { installWebUsb } from './webusb-fixture.ts';
await initialize({
  module_or_path: await readFile(new URL('../pkg/fujimod_bg.wasm', import.meta.url)),
});
const fixture = installWebUsb();
try {
  await test('a camera without a serial number never takes an absent owner', async () => {
    Reflect.deleteProperty(fixture.device, 'serialNumber');
    const [held] = await usb.discover(usb.DeviceFilter.Diagnostic);
    assert.equal(held.serialNumber, undefined);
    const states = held.watch();
    fixture.presence(false);
    let state = await states.next();
    while (state?.present) state = await states.next();
    // Another camera of the same model, or the same one: nothing tells them apart.
    fixture.presence(true);
    const [returned] = await usb.discover(usb.DeviceFilter.Diagnostic);
    assert.notEqual(returned.id, held.id);
    assert.equal(held.status.present, false);
    states.close();
    states.free();
    await returned.close();
    returned.free();
    held.free();
  });
} finally {
  fixture.restore();
}
