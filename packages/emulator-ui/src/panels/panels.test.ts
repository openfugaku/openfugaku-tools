import type { PhysicalControls } from 'fujimod';
import { expect, test } from 'vite-plus/test';
import { exportDevicePanel, importDevicePanel } from '../ui/layout';
import { BODY_PANELS, bodyPanel } from './index';

const documents = import.meta.glob<PhysicalControls>('../../../../catalog/bodies/*/controls.json', {
  eager: true,
  import: 'default',
});

test('each body panel is valid, named for its body and binds only that body’s controls', () => {
  expect(Object.keys(BODY_PANELS).length).toBeGreaterThan(0);
  for (const [body, panel] of Object.entries(BODY_PANELS)) {
    const controls = documents[`../../../../catalog/bodies/${body}/controls.json`];
    expect(controls, `catalog/bodies/${body}/controls.json`).toBeDefined();
    // Input ids such as `selector.up` name a part of the catalog control `selector`.
    const { unknownInputIds } = importDevicePanel(exportDevicePanel(panel), body, []);
    const unknown = unknownInputIds.filter((id) => !(id.split('.')[0] in controls!.controls));
    expect(unknown, body).toEqual([]);
  }
});

test('bodyPanel looks a panel up by catalog body id', () => {
  expect(bodyPanel('x70')?.body).toBe('x70');
  expect(bodyPanel('no-such-body')).toBeUndefined();
});

test('X-E5 keeps film selection separate from both command dials and the focus stick', () => {
  const panel = bodyPanel('xe5');
  expect(panel).toBeDefined();
  const nodes = panel!.layout.flatMap((group) => group.children ?? []);
  const control = (id: string) => nodes.find((node) => node.id === id);
  const ids = nodes.flatMap((node) =>
    node.kind === 'control' ? [node.id] : Object.values(node.bindings ?? {}),
  );
  expect(ids).toHaveLength(26);
  expect(new Set(ids).size).toBe(ids.length);
  expect(control('bluetooth_button')?.variant).toBe('key');
  expect(control('aperture_ring')?.variant).toBe('dial');
  expect(control('film_simulation_dial')?.variant).toBe('dial');
  for (const id of ['front_command_dial', 'rear_command_dial']) {
    expect(control(id)?.variant).toBe('ticks');
  }
  expect(control('focus_stick')?.bindings).toEqual({
    center: 'focus_stick',
    up: 'focus_stick.up',
    down: 'focus_stick.down',
    left: 'focus_stick.left',
    right: 'focus_stick.right',
  });
});
