import { expect, test, vi } from 'vite-plus/test';
import type { ControlInput } from 'fujimod/emulator';
import type { Engine } from '../engine/api';
import { LCDViewer } from './lcd';

// The experimental X-M5 1.30 manifest exposes this named input only when wired.
const xm5Touch: ControlInput = {
  id: 'touchscreen',
  label: 'Touch screen',
  kind: 'touch',
  supported: true,
  width: 720,
  height: 480,
};

function withViewer(run: (context: ReturnType<typeof fixture>) => void) {
  vi.stubGlobal('cancelAnimationFrame', vi.fn());
  const f = fixture();
  try {
    run(f);
  } finally {
    f.viewer.dispose();
    f.host.remove();
    vi.unstubAllGlobals();
  }
}

function fixture() {
  const host = document.createElement('div'),
    lcd = document.createElement('canvas');
  lcd.width = 720;
  lcd.height = 480;
  host.append(lcd);
  document.body.append(host);
  let captured: number | undefined;
  Object.assign(lcd, {
    getBoundingClientRect: () => new DOMRect(10, 20, 360, 300),
    setPointerCapture: (id: number) => {
      captured = id;
    },
    hasPointerCapture: (id: number) => captured === id,
    releasePointerCapture: (id: number) => {
      if (captured === id) captured = undefined;
    },
  });
  const touch = vi.fn<Engine['touch']>(async () => {});
  const error = vi.fn();
  const engine = { touch } as unknown as Engine;
  const viewer = new LCDViewer(host, lcd);
  const pointer = (type: string, x: number, y: number, id = 1) => {
    lcd.dispatchEvent(
      new PointerEvent(type, {
        pointerId: id,
        clientX: x,
        clientY: y,
        button: 0,
        cancelable: true,
      }),
    );
  };
  const configure = (inputs: ControlInput[]) => viewer.configureTouch(inputs, engine, error);
  return { host, lcd, viewer, touch, error, pointer, configure, captured: () => captured };
}

test('X-M5 named touch uses the contained LCD coordinates and forwards the native gesture phases', () => {
  withViewer(({ viewer, touch, error, pointer, configure, captured }) => {
    configure([xm5Touch]);
    pointer('pointerdown', 70, 30); // top letterbox, ignored
    expect(touch).not.toHaveBeenCalled();
    pointer('pointerdown', 72.5, 225); // (125,350)
    expect(captured()).toBe(1);
    pointer('pointerdown', 120, 130, 2); // second pointer, ignored
    pointer('pointermove', 130, 150, 2); // unrelated pointer, ignored
    pointer('pointermove', 130, 150); // (240,200)
    pointer('pointerup', 130, 150);
    expect(captured()).toBeUndefined();
    expect(touch.mock.calls).toEqual([
      ['touchscreen', 'press', 125, 350],
      ['touchscreen', 'drag', 240, 200],
      ['touchscreen', 'release', 240, 200],
    ]);
    expect(error).not.toHaveBeenCalled();
    viewer.clearTouch();
  });
});

test('X-M5 LCD touch remains opt-in, clips drag and releases once on cancellation and power-off', () => {
  withViewer(({ viewer, lcd, touch, pointer, configure, captured }) => {
    configure([]);
    pointer('pointerdown', 72.5, 225);
    configure([{ ...xm5Touch, supported: false }]);
    pointer('pointerdown', 72.5, 225);
    expect(touch).not.toHaveBeenCalled();
    configure([xm5Touch]);
    pointer('pointerdown', 72.5, 225);
    pointer('pointermove', 400, 340); // outside canvas: clamp, never exceed native bounds
    pointer('pointercancel', 400, 340);
    pointer('lostpointercapture', 400, 340);
    expect(touch.mock.calls).toEqual([
      ['touchscreen', 'press', 125, 350],
      ['touchscreen', 'drag', 719, 479],
      ['touchscreen', 'release', 719, 479],
    ]);
    expect(captured()).toBeUndefined();
    pointer('pointerdown', 72.5, 225);
    viewer.powered(false);
    pointer('pointerdown', 72.5, 225);
    expect(touch.mock.calls.slice(3)).toEqual([
      ['touchscreen', 'press', 125, 350],
      ['touchscreen', 'release', 125, 350],
    ]);
    expect(lcd.style.visibility).toBe('hidden');
    viewer.powered(true);
    configure([]);
    pointer('pointerdown', 72.5, 225);
    expect(touch).toHaveBeenCalledTimes(5);
  });
});
