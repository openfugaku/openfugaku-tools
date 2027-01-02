import xe5Controls from '../../../../catalog/bodies/xe5/controls.json';
import { bodyPanel } from '../panels';
import type { PhysicalControls } from 'fujimod';
import x70 from '../../../../catalog/bodies/x70/controls.json';
import { render } from '@solidjs/web';
import { flush } from 'solid-js';
import { beforeAll, afterEach, describe, expect, test, vi } from 'vite-plus/test';
import { ControlSession, Controls } from './controls';
import { LayoutEditor } from './layout-editor';
import { LayoutInspector } from './LayoutInspector';
import type { Engine } from '../engine/api';
import type { ControlInput } from 'fujimod/emulator';
import type { DevicePanel } from './layout';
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
function mount(
  inputs: ControlInput[],
  data: DevicePanel,
  onLayoutChange?: (panel: DevicePanel) => void | Promise<void>,
  physicalControls?: PhysicalControls,
) {
  const host = document.createElement('div');
  document.body.append(host);
  const engine = {
    rotate: vi.fn(async () => {}),
    setPosition: vi.fn(async () => {}),
    power: vi.fn(async () => {}),
    press: vi.fn(async () => {}),
    release: vi.fn(async () => {}),
  };
  const viewer = {
    pressFeedback: vi.fn(),
  };
  const combo = vi.fn(async () => {});
  const session = new ControlSession(
    viewer,
    (error) => {
      throw error;
    },
    combo,
  );
  session.physicalControls = physicalControls;
  session.render(inputs, engine as unknown as Engine, data);
  session.ready = true;
  const editor = new LayoutEditor({ runtime: { panel: session }, onLayoutChange });
  dispose = render(
    () => (
      <>
        <Controls session={session} editor={editor} />
        <LayoutInspector session={session} editor={editor} />
      </>
    ),
    host,
  );
  flush();
  return { host, engine, viewer, session, editor, combo };
}
test('every segment selects through the engine and remains synchronized after power off and rollback', async () => {
  const { host, engine, session } = mount(
    [
      {
        id: 'power',
        label: 'Power',
        kind: 'switch',
        supported: true,
        positions: [
          { id: 'OFF', label: 'OFF' },
          { id: 'ON', label: 'ON' },
        ],
        initial: 'ON',
      },
      {
        id: 'focus_mode',
        label: 'Focus',
        kind: 'switch',
        supported: true,
        positions: [
          { id: 'manual', label: 'M' },
          { id: 'single', label: 'S' },
          { id: 'continuous', label: 'C' },
        ],
      },
      { id: 'q', label: 'Q', kind: 'button', supported: true },
    ],
    {
      schema: 1,
      body: 'x70',
      layout: [
        { kind: 'control', id: 'power', operation: 'power', variant: 'segment' },
        { kind: 'control', id: 'focus_mode', variant: 'segment' },
        { kind: 'control', id: 'q', variant: 'key' },
      ],
      combos: [],
    },
  );
  for (const value of ['single', 'continuous', 'manual']) {
    (
      host.querySelector(
        `[data-id="focus_mode"] button[data-value="${value}"]`,
      ) as HTMLButtonElement
    ).click();
    flush();
    expect(engine.setPosition).toHaveBeenLastCalledWith('focus_mode', value);
    expect(host.querySelector(`[data-value="${value}"]`)?.getAttribute('aria-pressed')).toBe(
      'true',
    );
  }
  (host.querySelector('[data-id="power"] [data-value="OFF"]') as HTMLButtonElement).click();
  flush();
  expect((host.querySelector('button[data-id="q"]') as HTMLButtonElement).disabled).toBe(true);
  expect((host.querySelector('[data-id="focus_mode"] button') as HTMLButtonElement).disabled).toBe(
    true,
  );
  (host.querySelector('[data-id="power"] [data-value="ON"]') as HTMLButtonElement).click();
  await vi.waitFor(() => expect(session.ready).toBe(true));
  flush();
  expect(engine.power).toHaveBeenLastCalledWith(true);
  expect((host.querySelector('button[data-id="q"]') as HTMLButtonElement).disabled).toBe(false);
  session.disable();
  flush();
  expect((host.querySelector('button[data-id="q"]') as HTMLButtonElement).disabled).toBe(true);
  session.resume();
  session.synchronize({ focus_mode: 'single' });
  flush();
  expect(host.querySelector('[data-value="single"]')?.getAttribute('aria-pressed')).toBe('true');
});
test('keyboard dials stop at their physical limits and relative dials preserve detent counts', () => {
  const { host, engine, session } = mount(
    [
      {
        id: 'aperture',
        label: 'Aperture',
        kind: 'ring',
        supported: true,
        positions: [
          { id: '2.8', label: '2.8' },
          { id: '4', label: '4' },
        ],
      },
      { id: 'control_ring', label: 'Command', kind: 'dial', supported: true, relative: true },
    ],
    {
      schema: 1,
      body: 'x70',
      layout: [
        { kind: 'control', id: 'aperture', variant: 'dial' },
        { kind: 'control', id: 'control_ring', variant: 'ticks' },
      ],
      combos: [],
    },
  );
  const aperture = host.querySelector('[role="slider"][data-id="aperture"]')!;
  aperture.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
  flush();
  expect(engine.setPosition).toHaveBeenLastCalledWith('aperture', '4');
  expect(aperture.getAttribute('aria-valuetext')).toBe('4');
  const calls = engine.setPosition.mock.calls.length;
  aperture.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
  flush();
  expect(engine.setPosition.mock.calls.length).toBe(calls);
  const command = host.querySelector('[role="slider"][data-id="control_ring"]')!;
  for (const key of ['ArrowRight', 'ArrowRight', 'ArrowLeft'])
    command.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true }));
  flush();
  expect(engine.rotate.mock.calls).toEqual([
    ['control_ring', 1],
    ['control_ring', 1],
    ['control_ring', -1],
  ]);
  expect(session.relativeSteps.get('control_ring')).toBe(1);
  expect((command.querySelector('.vals') as HTMLElement).style.backgroundPositionX).toBe('16px');
});
test('a tap or Enter presses only a relative dial that has a press, and a drag only turns it', async () => {
  const relative = { supported: true, relative: true };
  const { host, engine, session } = mount(
    [
      // The dial's own contact shares its id.
      { id: 'rear_command_dial', label: 'Rear', kind: 'button', ...relative },
      // The contact is an input of its own, which the emulator resolves from the dial's id.
      { id: 'front_command_dial', label: 'Front', kind: 'rotary', ...relative },
      { id: 'front_command_dial.press', label: 'Front press', kind: 'button', supported: true },
      { id: 'control_ring', label: 'Ring', kind: 'rotary', ...relative },
    ],
    {
      schema: 1,
      body: 'fixture',
      layout: ['rear_command_dial', 'front_command_dial', 'control_ring'].map((id) => ({
        kind: 'control',
        id,
        variant: 'ticks',
      })),
      combos: [],
    },
  );
  const slider = (id: string) => {
    const dial = host.querySelector<HTMLElement>(`[role="slider"][data-id="${id}"]`)!;
    dial.setPointerCapture = vi.fn();
    dial.hasPointerCapture = () => false;
    return dial;
  };
  const gesture = (id: string, travel: number, end = 'pointerup') => {
    slider(id).dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, clientX: 100 }));
    if (travel) window.dispatchEvent(new MouseEvent('pointermove', { clientX: 100 + travel }));
    window.dispatchEvent(new MouseEvent(end, { clientX: 100 + travel }));
  };
  const key = (id: string, init: KeyboardEventInit) =>
    slider(id).dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, ...init }));

  for (const id of ['rear_command_dial', 'front_command_dial']) {
    engine.press.mockClear();
    engine.release.mockClear();
    gesture(id, 0);
    key(id, { key: 'Enter' });
    key(id, { key: ' ' });
    key(id, { key: 'Enter', repeat: true });
    await vi.waitFor(() => expect(engine.release).toHaveBeenCalledTimes(3));
    expect(engine.press.mock.calls).toEqual([[id], [id], [id]]);
    expect(engine.rotate).not.toHaveBeenCalled();
  }
  engine.press.mockClear();

  // A drag turns one step per 16 px, right is positive, and the marks follow the pointer.
  for (const id of ['rear_command_dial', 'control_ring']) {
    engine.rotate.mockClear();
    gesture(id, 40);
    flush();
    expect(engine.rotate.mock.calls).toEqual([
      [id, 1],
      [id, 1],
    ]);
    expect(slider(id).querySelector<HTMLElement>('.vals')!.style.backgroundPositionX).toBe('32px');
    engine.rotate.mockClear();
    gesture(id, -20);
    expect(engine.rotate.mock.calls).toEqual([[id, -1]]);
  }
  engine.rotate.mockClear();
  // Neither a turn short of a detent nor a canceled touch is a tap.
  gesture('rear_command_dial', 8);
  gesture('rear_command_dial', 0, 'pointercancel');
  gesture('control_ring', 0);
  key('control_ring', { key: 'Enter' });
  session.setPowered(false);
  key('rear_command_dial', { key: 'Enter' });
  await Promise.resolve();
  expect(engine.press).not.toHaveBeenCalled();
  expect(engine.rotate).not.toHaveBeenCalled();
});

describe('holding a relative dial down', () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });
  function dials() {
    vi.useFakeTimers();
    const relative = { supported: true, relative: true };
    const panel = mount(
      [
        { id: 'rear_command_dial', label: 'Rear', kind: 'button', ...relative },
        { id: 'front_command_dial', label: 'Front', kind: 'rotary', ...relative },
        { id: 'front_command_dial.press', label: 'Front press', kind: 'button', supported: true },
        { id: 'control_ring', label: 'Ring', kind: 'rotary', ...relative },
        {
          id: 'aperture',
          label: 'Aperture',
          kind: 'ring',
          supported: true,
          positions: [
            { id: '2.8', label: '2.8' },
            { id: '4', label: '4' },
          ],
        },
      ],
      {
        schema: 1,
        body: 'fixture',
        layout: ['rear_command_dial', 'front_command_dial', 'control_ring', 'aperture'].map(
          (id) => ({ kind: 'control', id, variant: id === 'aperture' ? 'dial' : 'ticks' }),
        ),
        combos: [],
      },
    );
    const { engine } = panel;
    const slider = (id: string) =>
      panel.host.querySelector<HTMLElement>(`[role="slider"][data-id="${id}"]`)!;
    const down = (id: string) => {
      const dial = slider(id);
      dial.setPointerCapture = vi.fn();
      dial.hasPointerCapture = () => false;
      dial.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, clientX: 100 }));
      return dial;
    };
    const send = (type: string, clientX = 100, target: EventTarget = window) =>
      target.dispatchEvent(new MouseEvent(type, { clientX }));
    /** Presses, releases and turns the camera got, once queued taps have gone out. */
    const sent = async () => {
      await vi.advanceTimersByTimeAsync(0);
      return [engine.press, engine.release, engine.rotate].map((call) => call.mock.calls.length);
    };
    return { ...panel, stop: panel.session.listen(), slider, down, send, sent };
  }

  test.each(['rear_command_dial', 'front_command_dial'])(
    '%s stays pressed until it is let go',
    async (id) => {
      const { engine, down, send, sent } = dials();
      down(id);
      vi.advanceTimersByTime(2000);
      expect(engine.press.mock.calls).toEqual([[id, undefined]]);
      expect(await sent()).toEqual([1, 0, 0]);
      send('pointerup');
      expect(engine.release.mock.calls).toEqual([[id]]);
      expect(await sent()).toEqual([1, 1, 0]);
    },
  );

  test('moving a dial that is held down neither turns it nor lets go of it', async () => {
    const { down, send, sent } = dials();
    down('rear_command_dial');
    vi.advanceTimersByTime(1000);
    send('pointermove', 180);
    expect(await sent()).toEqual([1, 0, 0]);
    send('pointerup', 180);
    expect(await sent()).toEqual([1, 1, 0]);
  });

  test('a drag that comes to rest does not press', async () => {
    const { down, send, sent } = dials();
    down('rear_command_dial');
    send('pointermove', 120);
    vi.advanceTimersByTime(2000);
    send('pointerup', 120);
    expect(await sent()).toEqual([0, 0, 1]);
  });

  test('a drag that starts slowly does not press', async () => {
    const { down, send, sent } = dials();
    down('rear_command_dial');
    for (let x = 101; x <= 116; x++) {
      vi.advanceTimersByTime(200);
      send('pointermove', x);
    }
    send('pointerup', 116);
    expect(await sent()).toEqual([0, 0, 1]);
  });

  test.each<[string, (panel: ReturnType<typeof dials>) => void]>([
    ['a canceled pointer', ({ send }) => send('pointercancel')],
    [
      'lost capture',
      ({ send, slider }) => send('lostpointercapture', 100, slider('rear_command_dial')),
    ],
    ['the window losing focus', ({ send }) => send('blur')],
    ['the supply going off', ({ session }) => session.setPowered(false)],
    ['the emulator stopping', ({ session }) => session.disable()],
    ['the session ending', ({ stop }) => stop()],
  ])('%s lets go of a held dial, once', async (_, end) => {
    const panel = dials();
    panel.down('rear_command_dial');
    vi.advanceTimersByTime(1000);
    end(panel);
    expect(await panel.sent()).toEqual([1, 1, 0]);
    panel.send('pointerup');
    expect(await panel.sent()).toEqual([1, 1, 0]);
  });

  test('a finger that rests still holds while its pressure changes', async () => {
    const { down, send, sent } = dials();
    down('rear_command_dial');
    for (let n = 0; n < 10; n++) {
      vi.advanceTimersByTime(100);
      send('pointermove');
    }
    expect(await sent()).toEqual([1, 0, 0]);
  });

  test('a gesture that has ended does not press later', async () => {
    const { down, send, sent } = dials();
    down('rear_command_dial');
    send('pointercancel');
    vi.advanceTimersByTime(2000);
    expect(await sent()).toEqual([0, 0, 0]);
  });

  test('a dial without a press and a dial with positions do not press', async () => {
    vi.stubGlobal(
      'DOMMatrixReadOnly',
      class {
        m41 = 0;
      },
    );
    const { engine, down, send, sent } = dials();
    for (const id of ['control_ring', 'aperture']) {
      down(id);
      vi.advanceTimersByTime(2000);
      send('pointerup');
    }
    expect(await sent()).toEqual([0, 0, 0]);
    expect(engine.setPosition.mock.calls).toEqual([['aperture', '4']]);
  });

  test('a long touch opens the context menu only on a dial without a press', () => {
    const { slider } = dials();
    const menu = (id: string) =>
      slider(id).dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    expect(menu('front_command_dial')).toBe(false);
    expect(menu('control_ring')).toBe(true);
  });
});

test('a mounted empty panel reacts to the guest input inventory arriving later', () => {
  const host = document.createElement('div');
  document.body.append(host);
  const viewer = { pressFeedback: vi.fn() };
  const session = new ControlSession(
    viewer,
    (error) => {
      throw error;
    },
    async () => {},
  );
  dispose = render(() => <Controls session={session} />, host);
  flush();
  expect(host.querySelectorAll('button').length).toBe(0);
  session.render([{ id: 'q', label: 'Q', kind: 'button', supported: true }], {} as Engine, {
    schema: 1,
    body: 'x70',
    layout: [{ kind: 'control', id: 'q', variant: 'key' }],
    combos: [],
  });
  flush();
  expect(host.querySelectorAll('button[data-id="q"]').length).toBe(1);
});

function change(host: HTMLElement, label: string, value: string, type = 'change') {
  const field = host.querySelector<HTMLInputElement | HTMLSelectElement>(
    `[aria-label="${label}"]`,
  )!;
  field.value = value;
  field.dispatchEvent(new Event(type, { bubbles: true }));
  flush();
}

const qAndFocus: ControlInput[] = [
  { id: 'q', label: 'Q (quick menu) button', kind: 'button', supported: true },
  {
    id: 'focus',
    label: 'Focus mode selector',
    kind: 'switch',
    supported: true,
    positions: [
      { id: 'manual', label: 'M' },
      { id: 'single', label: 'S' },
    ],
  },
];

test('Edit Controls selects a control and its sheet edits name, style and input without sending input', () => {
  const onLayoutChange = vi.fn();
  const { host, engine, session } = mount(
    qAndFocus,
    { schema: 1, body: 'x70', layout: [{ kind: 'control', id: 'q', variant: 'key' }], combos: [] },
    onLayoutChange,
  );
  host.querySelector<HTMLButtonElement>('.edit-controls')!.click();
  flush();
  expect(host.querySelector('.edit-controls')).toBeNull();
  host.querySelector<HTMLButtonElement>('[data-layout-path="0"] [data-id="q"]')!.click();
  flush();
  expect(host.querySelector('[data-layout-path="0"]')?.getAttribute('data-layout-selected')).toBe(
    'true',
  );
  expect(host.querySelector<HTMLSelectElement>('[aria-label="Input"]')?.value).toBe('q');

  change(host, 'Name', 'Focus mode');
  change(host, 'Input', 'focus');
  change(host, 'Style', 'segment');

  expect(session.data?.layout[0]).toMatchObject({
    kind: 'control',
    id: 'focus',
    variant: 'segment',
    caption: 'Focus mode',
  });
  expect(host.querySelector('[data-id="focus"].control-node .seg button')).not.toBeNull();
  expect(engine.press).not.toHaveBeenCalled();
  expect(onLayoutChange).toHaveBeenLastCalledWith(session.data);
});

test('the minus badge removes a control and Done leaves editing', () => {
  const onLayoutChange = vi.fn();
  const { host, session, editor } = mount(
    qAndFocus,
    {
      schema: 1,
      body: 'x70',
      layout: [
        { kind: 'control', id: 'q', variant: 'key' },
        { kind: 'control', id: 'focus', variant: 'segment' },
      ],
      combos: [],
    },
    onLayoutChange,
  );
  editor.begin();
  flush();
  host.querySelector<HTMLButtonElement>('[aria-label="Remove Q (quick menu) button"]')!.click();
  flush();
  expect(session.data?.layout.map((node) => node.id)).toEqual(['focus']);
  expect(onLayoutChange).toHaveBeenLastCalledWith(session.data);
  host.querySelector<HTMLButtonElement>('[aria-label="Done"]')!.click();
  flush();
  expect(editor.editing()).toBe(false);
  expect(host.querySelector('.layout-remove')).toBeNull();
});

test('a D-pad sheet binds each direction to an input', () => {
  const { host, session, editor, engine } = mount(
    [
      ...['up', 'down', 'left', 'right'].map((direction): ControlInput => ({
        id: `selector.${direction}`,
        label: `Selector / ${direction}`,
        kind: 'button',
        supported: true,
      })),
      { id: 'menu_ok', label: 'MENU/OK button', kind: 'button', supported: true },
    ],
    {
      schema: 1,
      body: 'x70',
      layout: [
        {
          kind: 'dpad',
          face: ['MENU', 'OK'],
          bindings: {
            up: 'selector.up',
            down: 'selector.down',
            left: 'selector.left',
            right: 'selector.right',
          },
        },
      ],
      combos: [],
    },
  );
  editor.begin();
  flush();
  host.querySelector<HTMLElement>('.dpad .a.u')!.click();
  flush();
  expect(editor.selected()).toEqual([0]);
  change(host, 'Center', 'menu_ok');
  expect(session.data?.layout[0]?.bindings?.center).toBe('menu_ok');
  expect(engine.press).not.toHaveBeenCalled();
});

test('importing a layout lists ids this camera does not have', async () => {
  const onLayoutChange = vi.fn();
  const { host, session, editor } = mount(
    qAndFocus,
    { schema: 1, body: 'x70', layout: [{ kind: 'control', id: 'q', variant: 'key' }], combos: [] },
    onLayoutChange,
  );
  editor.begin();
  flush();
  const imported: DevicePanel = {
    schema: 1,
    body: 'x70',
    layout: [{ kind: 'control', id: 'missing-input', variant: 'key', caption: 'Missing' }],
    combos: [],
  };
  const file = new File([JSON.stringify(imported)], 'layout.json', { type: 'application/json' });
  Object.defineProperty(file, 'text', { value: async () => JSON.stringify(imported) });
  const picker = host.querySelector<HTMLInputElement>('[aria-label="Layout file"]')!;
  Object.defineProperty(picker, 'files', { configurable: true, value: [file] });
  picker.dispatchEvent(new Event('change', { bubbles: true }));
  await vi.waitFor(() => {
    flush();
    expect(host.querySelector('.layout-notice')?.textContent).toContain('missing-input');
  });
  expect(host.querySelector('[data-id="missing-input"] .cap')?.textContent).toBe('Missing');
  expect(session.data).toEqual(imported);
  expect(onLayoutChange).toHaveBeenLastCalledWith(imported);
});

test("a device panel's explicit face wins over the catalog marking", () => {
  const { host } = mount(
    [{ id: 'quick_menu_button', label: 'Q (quick menu) button', kind: 'button', supported: true }],
    {
      schema: 1,
      body: 'x70',
      layout: [{ kind: 'control', id: 'quick_menu_button', variant: 'key', face: ['QM'] }],
      combos: [],
    },
    undefined,
    x70 as PhysicalControls,
  );
  expect(host.querySelector('button[data-id="quick_menu_button"]')?.textContent).toBe('QM');
});

test('the live panel uses catalog markings and runs combos through the session', () => {
  const item = {
    label: 'SD card boot',
    modes: ['sd'] as import('fujimod').BootMode[],
    inputs: [{ id: 'command_control.press' }, { id: 'movie_record_button' }],
  };
  const { host, combo, session } = mount(
    [{ id: 'playback_button', label: 'Unrelated manual name', kind: 'button', supported: true }],
    {
      schema: 1,
      body: 'x70',
      layout: [{ kind: 'control', id: 'playback_button', variant: 'key' }],
      combos: [item],
    },
    undefined,
    x70 as PhysicalControls,
  );
  expect(host.querySelector('button[data-id="playback_button"] .key svg')).not.toBeNull();
  expect(host.querySelector('.combo .rocker-drawing .drawing-arrow.push')).not.toBeNull();
  expect(host.querySelector('.combo .control-short-name')?.textContent).toBe('COMMAND');
  const button = host.querySelector<HTMLButtonElement>('.combo')!;
  button.dispatchEvent(new Event('pointerenter'));
  expect(session.active).toEqual(item.inputs.map((input) => input.id));
  button.click();
  expect(combo).toHaveBeenCalledWith(item);
});

test('rocker halves and tab send separate native contact presses and releases', async () => {
  const ids = ['command_control.decrease', 'command_control.press', 'command_control.increase'];
  const { host, engine, session } = mount(
    ids.map((id) => ({ id, label: id, kind: 'button', supported: true })),
    {
      schema: 1,
      body: 'x70',
      combos: [],
      layout: [{ kind: 'rocker', bindings: { left: ids[0]!, center: ids[1]!, right: ids[2]! } }],
    },
    undefined,
    x70 as PhysicalControls,
  );
  const stop = session.listen();
  session.powered = true;
  flush();
  expect(host.querySelector('[data-part="rocker"] .knurl')).toBeTruthy();
  for (const [index, id] of ids.entries()) {
    const button = host.querySelector<HTMLButtonElement>(`button[data-id="${id}"]`)!;
    button.setPointerCapture = vi.fn();
    button.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0 }));
    expect(engine.press).toHaveBeenLastCalledWith(id, undefined);
    button.dispatchEvent(new MouseEvent('pointerup', { bubbles: true, button: 0 }));
    expect(engine.release).toHaveBeenLastCalledWith(id);
    session.feedback([id], true);
    flush();
    expect(host.querySelectorAll('[data-part="rocker"] .glow')).toHaveLength(1);
    expect(host.querySelector('[data-part="rocker"] .glow')?.getAttribute('data-id')).toBe(
      ids[index],
    );
  }
  expect(engine.rotate).not.toHaveBeenCalled();
  stop();
});

test('supply loss disables controls without changing the physical power-switch position', () => {
  const viewer = { pressFeedback: vi.fn() };
  const session = new ControlSession(viewer, vi.fn(), async () => {});
  session.powerID = 'power_switch';
  session.positions.set('power_switch', 'ON');
  session.ready = true;
  session.setPowered(false);
  expect(session.powered).toBe(false);
  expect(session.positions.get('power_switch')).toBe('ON');
  expect(session.disabled('shutter_button')).toBe(true);
  expect(session.disabled('power_switch')).toBe(false);
});

test('a catalog power switch sends positions and waits for the modeled supply state', () => {
  const id = 'main_switch';
  const { host, engine, session } = mount(
    [
      {
        id,
        label: 'Power',
        kind: 'switch',
        supported: true,
        initial: 'RUN',
        power_on_position: 'RUN',
        positions: [
          { id: 'STOP', label: 'Off' },
          { id: 'RUN', label: 'On' },
        ],
      },
    ],
    {
      schema: 1,
      body: 'fixture',
      combos: [],
      layout: [{ kind: 'control', id, variant: 'segment' }],
    },
  );
  const stop = host.querySelector<HTMLButtonElement>('[data-value="STOP"]')!;
  const run = host.querySelector<HTMLButtonElement>('[data-value="RUN"]')!;
  stop.click();
  expect(engine.setPosition).toHaveBeenLastCalledWith(id, 'STOP');
  expect(session.powered).toBe(true);

  session.setPowered(false);
  flush();
  expect(run.disabled).toBe(false);
  run.click();
  expect(engine.setPosition).toHaveBeenLastCalledWith(id, 'RUN');
  expect(session.powered).toBe(false);
  expect(engine.power).not.toHaveBeenCalled();
});

test('X-E5 film, aperture, command dials and buttons reach the engine independently', () => {
  const film = xe5Controls.controls.film_simulation_dial;
  const ring = xe5Controls.controls.aperture_ring;
  const commands = ['front_command_dial', 'rear_command_dial'];
  const buttons = [
    ...xe5Controls.ladders.flatMap((ladder) => ladder.rungs.map((band) => band.control_id)),
    'control_lever.toward_lens',
    'control_lever.toward_grip',
  ];
  const { host, engine, session } = mount(
    [
      {
        id: 'film_simulation_dial',
        label: film.name,
        kind: 'dial',
        supported: true,
        positions: film.positions,
        initial: film.positions[0]!.id,
      },
      {
        id: 'aperture_ring',
        label: ring.name,
        kind: 'dial',
        supported: true,
        positions: ring.positions,
        initial: 'A',
      },
      ...commands.map((id) => ({
        id,
        label: id,
        kind: 'dial' as const,
        supported: true,
        relative: true,
      })),
      ...buttons.map((id) => ({ id, label: id, kind: 'button' as const, supported: true })),
    ],
    bodyPanel('xe5')!,
  );
  const stop = session.listen();
  session.powered = true;
  flush();
  const turn = (id: string, key: string) => {
    const slider = host.querySelector('[role="slider"][data-id="' + id + '"]')!;
    slider.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true }));
    flush();
    return slider.getAttribute('aria-valuetext');
  };
  expect(turn('aperture_ring', 'ArrowRight')).toBe(ring.positions[1]!.id);
  expect(engine.setPosition).toHaveBeenLastCalledWith('aperture_ring', ring.positions[1]!.id);
  expect(turn('aperture_ring', 'ArrowLeft')).toBe('A');
  expect(engine.setPosition).toHaveBeenLastCalledWith('aperture_ring', 'A');
  expect(buttons).toContain('bluetooth_button');
  for (const p of film.positions.slice(1)) {
    expect(turn('film_simulation_dial', 'ArrowRight')).toBe(p.id);
    expect(engine.setPosition).toHaveBeenLastCalledWith('film_simulation_dial', p.id);
  }
  for (const p of film.positions.slice(0, -1).reverse()) {
    expect(turn('film_simulation_dial', 'ArrowLeft')).toBe(p.id);
    expect(engine.setPosition).toHaveBeenLastCalledWith('film_simulation_dial', p.id);
  }
  for (const id of commands) {
    turn(id, 'ArrowRight');
    turn(id, 'ArrowLeft');
  }
  expect(engine.rotate.mock.calls).toEqual(
    commands.flatMap((id) => [
      [id, 1],
      [id, -1],
    ]),
  );
  for (const id of buttons) {
    const button = host.querySelector<HTMLButtonElement>('button[data-id="' + id + '"]');
    expect(button, id).toBeTruthy();
    button!.setPointerCapture = vi.fn();
    button!.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0 }));
    expect(engine.press).toHaveBeenLastCalledWith(id, undefined);
    button!.dispatchEvent(new MouseEvent('pointerup', { bubbles: true, button: 0 }));
    expect(engine.release).toHaveBeenLastCalledWith(id);
  }
  stop();
});

test('X-E5 without a ring keeps Bluetooth active and cannot send aperture changes', () => {
  const { host, engine, session } = mount(
    [{ id: 'bluetooth_button', label: 'Bluetooth', kind: 'button', supported: true }],
    bodyPanel('xe5')!,
  );
  session.powered = true;
  flush();
  const ring = host.querySelector('[role="slider"][data-id="aperture_ring"]')!;
  expect(ring.getAttribute('aria-disabled')).toBe('true');
  ring.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
  expect(engine.setPosition).not.toHaveBeenCalled();
  expect(engine.rotate).not.toHaveBeenCalled();
  expect(
    host.querySelector<HTMLButtonElement>('button[data-id="bluetooth_button"]')!.disabled,
  ).toBe(false);
});
