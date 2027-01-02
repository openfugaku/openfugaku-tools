import type { PhysicalControls } from 'fujimod';
import controls from '../../../../catalog/bodies/xm5/controls.json';
import { render } from '@solidjs/web';
import { flush } from 'solid-js';
import { afterEach, beforeAll, expect, test, vi } from 'vite-plus/test';
import { bodyPanel } from '../panels';
import { ControlSession, Controls } from './controls';
import type { Engine } from '../engine/api';
import { defaultLayout } from './default-layout';
import { exportDevicePanel, importDevicePanel, type ControlNode } from './layout';
import { xm5Inputs } from './fixtures/xm5-inputs';

const physical = controls as PhysicalControls;
const panel = bodyPanel('xm5')!;
const walk = (nodes: ControlNode[]): ControlNode[] =>
  nodes.flatMap((node) => [node, ...walk(node.children ?? [])]);

let dispose: (() => void) | undefined;
beforeAll(() => {
  globalThis.ResizeObserver = class {
    observe() {}
    disconnect() {}
    unobserve() {}
  };
});
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
});

test('X-M5 panel binds every modeled non-touch input once', () => {
  expect(importDevicePanel(exportDevicePanel(panel), 'xm5', xm5Inputs).unknownInputIds).toEqual([]);
  const nodes = walk(panel.layout);
  const ids = nodes.flatMap((node) => [
    ...(node.kind === 'control' && node.id ? [node.id] : []),
    ...Object.values(node.bindings ?? {}),
  ]);
  expect(ids.sort()).toEqual(xm5Inputs.map((input) => input.id).sort());
  expect(nodes.find((node) => node.kind === 'dpad')?.bindings?.center).toBe('focus_stick');
  expect(nodes.find((node) => node.id === 'menu_ok_button')?.variant).toBe('key');
  expect(panel.combos).toEqual([]);
});

test('X-M5 default fallback also retains the bare focus-stick center and separate MENU/OK', () => {
  const inputs = xm5Inputs.filter((input) => input.id !== 'aperture_ring');
  const nodes = walk(defaultLayout(inputs, physical).layout);
  const ids = nodes.flatMap((node) => [
    ...(node.kind === 'control' && node.id ? [node.id] : []),
    ...Object.values(node.bindings ?? {}),
  ]);
  expect(ids.sort()).toEqual(inputs.map((input) => input.id).sort());
  expect(nodes.find((node) => node.kind === 'dpad')?.bindings?.center).toBe('focus_stick');
  expect(nodes.find((node) => node.id === 'menu_ok_button')?.variant).toBe('key');
});

test('X-M5 panel sends mode/film, focus center, MENU/OK and shutter commands independently', async () => {
  const host = document.createElement('div');
  document.body.append(host);
  const engine = {
    rotate: vi.fn(async () => {}),
    setPosition: vi.fn(async () => {}),
    power: vi.fn(async () => {}),
    press: vi.fn(async () => {}),
    release: vi.fn(async () => {}),
  };
  const session = new ControlSession(
    { pressFeedback: vi.fn() },
    (error) => {
      throw error;
    },
    async () => {},
  );
  session.physicalControls = physical;
  session.render(xm5Inputs, engine as unknown as Engine, panel);
  dispose = render(() => <Controls session={session} />, host);
  flush();

  for (const [id, initial, key, next] of [
    ['film_simulation_dial', 'PROVIA/STANDARD', 'ArrowRight', 'C'],
    ['mode_dial', 'Vlog', 'ArrowLeft', 'F'],
  ] as const) {
    const dial = host.querySelector<HTMLElement>(`[data-id="${id}"][role="slider"]`)!;
    expect(dial.getAttribute('aria-valuetext')).toBe(initial);
    dial.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true }));
    flush();
    expect(engine.setPosition).toHaveBeenLastCalledWith(id, next);
  }

  for (const id of ['focus_stick', 'menu_ok_button', 'front_command_dial.press']) {
    const button = host.querySelector<HTMLButtonElement>(`button[data-id="${id}"]`)!;
    expect(button.disabled).toBe(false);
    button.click();
    await vi.waitFor(() => expect(engine.press).toHaveBeenLastCalledWith(id));
    await vi.waitFor(() => expect(engine.release).toHaveBeenLastCalledWith(id));
  }

  engine.press.mockClear();
  engine.release.mockClear();
  const full = host.querySelector<HTMLButtonElement>(
    '[data-id="shutter_button"] [data-value="full"]',
  )!;
  full.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
  await vi.waitFor(() =>
    expect(engine.press.mock.calls).toEqual([
      ['shutter_button', 'half'],
      ['shutter_button', 'full'],
    ]),
  );
  full.dispatchEvent(new KeyboardEvent('keyup', { key: 'Enter', bubbles: true }));
  await vi.waitFor(() => expect(engine.release).toHaveBeenLastCalledWith('shutter_button'));
});
