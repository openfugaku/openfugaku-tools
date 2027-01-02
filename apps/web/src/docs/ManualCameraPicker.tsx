import { For, Show, onSettled } from 'solid-js';
import { illustration } from '../ui/cameras';
import { manualCameras } from './manual-data';
import { chooseManualCamera, manualCamera, restoreManualCamera } from './manual-camera';

export function ManualCameraPicker() {
  onSettled(restoreManualCamera);
  return (
    <label class="manual-camera">
      <Show when={manualCamera()}>{(model) => <img src={illustration(model())} alt="" />}</Show>
      <span>Camera</span>
      <select onChange={(event) => chooseManualCamera(event.currentTarget.value || undefined)}>
        <option value="" selected={!manualCamera()}>
          All cameras
        </option>
        <For each={manualCameras}>
          {(model) => (
            <option value={model} selected={manualCamera() === model}>
              {model}
            </option>
          )}
        </For>
      </select>
    </label>
  );
}
