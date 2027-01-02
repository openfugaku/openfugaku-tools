import xe5Controls from '../../../catalog/bodies/xe5/controls.json';
import xe5Panel from '@fujimod/emulator-ui/panels/xe5.json';
import { unknownDevicePanelInputIds, type DevicePanel } from '@fujimod/emulator-ui/ui/layout';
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

test('X-E5 accepts a missing lens ring but still checks required body inputs', () => {
  const physical = xe5Controls as PhysicalControls;
  const ids = unknownDevicePanelInputIds(xe5Panel as DevicePanel, []);
  const inputs = ids.map((id): ControlInput => ({
    id,
    label: id,
    kind: 'button',
    supported: true,
  }));
  expect(ids).toContain('aperture_ring');
  expect(ids).toContain('bluetooth_button');
  expect(nativePanel('xe5', inputs, physical).layout).toEqual(xe5Panel.layout);
  const bare = inputs.filter(({ id }) => id !== 'aperture_ring');
  expect(nativePanel('xe5', bare, physical).layout).toEqual(xe5Panel.layout);
  expect(
    nativePanel(
      'xe5',
      bare.filter(({ id }) => id !== 'bluetooth_button'),
      physical,
    ).layout,
  ).not.toEqual(xe5Panel.layout);
});
