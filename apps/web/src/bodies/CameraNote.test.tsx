import { render } from '@solidjs/web';
import { expect, test } from 'vite-plus/test';
import { CameraNote } from './CameraNote';

test.each([
  ['X-T20', 1],
  ['X70', 0],
  ['X-T2', 0],
])('the X-T20 note on the %s page: %i', (model, count) => {
  const host = document.createElement('div');
  const dispose = render(() => <CameraNote model={model} />, host);
  try {
    expect(host.querySelectorAll('.camera-note').length).toBe(count);
    if (count) expect(host.textContent).toContain('X-T20 is now officially available');
  } finally {
    dispose();
  }
});
