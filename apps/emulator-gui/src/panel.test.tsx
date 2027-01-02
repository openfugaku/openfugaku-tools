import type { PhysicalControls } from 'fujimod';
import type { ControlInput } from 'fujimod/emulator';
import { expect, test } from 'vite-plus/test';
import catalog from '../../../packages/emulator-ui/src/ui/fixtures/catalog-inputs.json';
import controls from '../../../catalog/bodies/x70/controls.json';
import x100viControls from '../../../catalog/bodies/x100vi/controls.json';
import x100viPanel from '@fujimod/emulator-ui/panels/x100vi.json';
import xh2Controls from '../../../catalog/bodies/xh2/controls.json';
import xh2Panel from '@fujimod/emulator-ui/panels/xh2.json';
import xs20Controls from '../../../catalog/bodies/xs20/controls.json';
import xs20Panel from '@fujimod/emulator-ui/panels/xs20.json';
import xt30iiControls from '../../../catalog/bodies/xt30ii/controls.json';
import xt30iiPanel from '@fujimod/emulator-ui/panels/xt30ii.json';
import x70Panel from '@fujimod/emulator-ui/panels/x70.json';
import { nativePanel } from './panel';
import { xm5Inputs } from '../../../packages/emulator-ui/src/ui/fixtures/xm5-inputs';
import xm5Controls from '../../../catalog/bodies/xm5/controls.json';
import xm5Panel from '@fujimod/emulator-ui/panels/xm5.json';

const inputs = (catalog as Record<string, ControlInput[]>)['x70-110'];
const physical = controls as unknown as PhysicalControls;

test("a body's hand-arranged panel is used when the session has every input it names", () => {
  expect(nativePanel('x70', inputs, physical).layout).toEqual(x70Panel.layout);
});

test('a session missing an input the panel names falls back to the default layout', () => {
  const panel = nativePanel('x70', inputs.slice(1), physical);
  expect(panel.body).toBe('x70');
  expect(panel.layout).not.toEqual(x70Panel.layout);
});

test('a body without a hand-arranged panel gets the default layout', () => {
  expect(nativePanel('xa1', [], physical)).toEqual({
    schema: 1,
    body: 'xa1',
    combos: [],
    layout: [],
  });
});

test('the X100VI panel keeps controls the session has yet to wire', () => {
  const panel = nativePanel('x100vi', [], x100viControls as PhysicalControls);
  expect(panel.layout).toEqual(x100viPanel.layout);
});

test('the X-H2 panel keeps controls the session has yet to wire', () => {
  const panel = nativePanel('xh2', [], xh2Controls as PhysicalControls);
  expect(panel.layout).toEqual(xh2Panel.layout);
});

test('the X-S20 panel keeps controls the session has yet to wire', () => {
  const panel = nativePanel('xs20', [], xs20Controls as PhysicalControls);
  expect(panel.layout).toEqual(xs20Panel.layout);
});

test('the X-T30 II panel keeps controls the session has yet to wire', () => {
  const panel = nativePanel('xt30ii', [], xt30iiControls as PhysicalControls);
  expect(panel.layout).toEqual(xt30iiPanel.layout);
});

test('X-M5 uses its hand-arranged panel with the modeled session input inventory', () => {
  expect(nativePanel('xm5', xm5Inputs, xm5Controls as PhysicalControls)).toEqual(xm5Panel);
});

test('X-M5 falls back if the mounted lens does not expose its aperture ring', () => {
  const inputs = xm5Inputs.filter((input) => input.id !== 'aperture_ring');
  const result = nativePanel('xm5', inputs, xm5Controls as PhysicalControls);
  expect(result.body).toBe('xm5');
  expect(result.layout).not.toEqual(xm5Panel.layout);
});
