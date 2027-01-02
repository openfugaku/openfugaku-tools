import { createSignal } from 'solid-js';
import { releaseBody } from '../bodies/routes';
import { manualCameras } from './manual-data';

const key = 'fujimod-manual-camera';
const known = (id: string | null) =>
  manualCameras.find((model) => id && releaseBody(model) === releaseBody(id));

const [camera, setCamera] = createSignal<string>();
/** The camera the manual is read for; undefined shows every camera. */
export const manualCamera = camera;

function remembered() {
  try {
    return localStorage.getItem(key);
  } catch {
    return null; // The browser blocks storage.
  }
}

function remember(model: string | undefined) {
  try {
    if (model) localStorage.setItem(key, releaseBody(model));
    else localStorage.removeItem(key);
  } catch {
    // The choice still applies to this page.
  }
}

/** A link's camera wins over the remembered one. Call once the page runs in the browser. */
export function restoreManualCamera() {
  const linked = known(new URLSearchParams(location.search).get('body'));
  if (linked) remember(linked);
  const model = linked ?? known(remembered());
  setCamera(() => model);
}

export function chooseManualCamera(model: string | undefined) {
  const chosen = known(model ?? null);
  remember(chosen);
  const url = new URL(location.href);
  if (chosen) url.searchParams.set('body', releaseBody(chosen));
  else url.searchParams.delete('body');
  history.replaceState(history.state, '', url);
  setCamera(() => chosen);
}
