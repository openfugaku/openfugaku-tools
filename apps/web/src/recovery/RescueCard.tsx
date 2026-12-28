import { For, Show, createMemo, createSignal, onSettled } from 'solid-js';
import { catalog as reference, initialize } from 'fujimod';
import { zipBlob } from '@fujimod/emulator-ui/archive';
import { downloadBlob } from '@fujimod/emulator-ui/ui/download';
import { PowerComboKeys } from '@fujimod/emulator-ui/ui/power-combo';
import { shownError } from '@fujimod/emulator-ui/ui/shown-error';
import { validateCatalog, type Catalog } from '../catalog';
import { firmwareDownloadName } from '../firmware-download';
import { FormatGuide } from '../install/FormatGuide';
import { FileList, Step, Steps } from '../install/Steps';
import { loadRelease, type LoadedRelease } from '../patch/release';
import { BatteryCycleIcon } from '../ui/battery-cycle';
import { FileDrop } from '../ui/file-drop';
import { buildRescueCard, rescueCameras, rescueTopLevel } from './rescue';

declare const __FUJIMOD_BUILD_SHA__: string;
declare const __FUJIMOD_INITIAL_CATALOG__: Catalog;

/** Makes the SD card that repairs an interrupted BOOT SETUP change; hidden while no release has one. */
export function RescueCard() {
  const [release, setRelease] = createSignal<LoadedRelease>();
  const [ready, setReady] = createSignal(false);
  const [chosenId, setChosenId] = createSignal('');
  const [update, setUpdate] = createSignal<File>();
  const [building, setBuilding] = createSignal(false);
  const [loadError, setLoadError] = createSignal('');
  const [error, setError] = createSignal('');
  const cameras = createMemo(() => {
    const loaded = release();
    return loaded
      ? rescueCameras(loaded, validateCatalog(__FUJIMOD_INITIAL_CATALOG__).firmwares)
      : [];
  });
  /** The only camera needs no choice. */
  const camera = createMemo(() =>
    cameras().length === 1 ? cameras()[0] : cameras().find(({ id }) => id === chosenId()),
  );
  const controls = createMemo(() => {
    const id = camera()?.id;
    return ready() && id
      ? (reference.selections().find((entry) => entry.firmware.id === id)?.physical_controls ??
          undefined)
      : undefined;
  });

  onSettled(() => {
    const linked = location.hash === '#rescue';
    void (async () => {
      await initialize();
      const loaded = await loadRelease(document.baseURI);
      setReady(true);
      setRelease(loaded);
      if (linked) requestAnimationFrame(() => document.getElementById('rescue')?.scrollIntoView());
    })().catch((caught: unknown) => {
      // The rest of the page works without a release; only a link to this section needs a reason.
      if (linked) setLoadError(shownError(caught));
    });
  });

  async function download() {
    const loaded = release(),
      firmware = camera(),
      file = update();
    if (!loaded || !firmware || !file || building()) return;
    setError('');
    setBuilding(true);
    try {
      const files = await buildRescueCard(loaded, firmware, file);
      downloadBlob(
        await zipBlob(files.map(({ path, bytes }) => ({ path, data: new Blob([bytes.slice()]) }))),
        firmwareDownloadName('recovery', 'sd-card-rescue', firmware, __FUJIMOD_BUILD_SHA__),
      );
    } catch (caught) {
      setError(shownError(caught));
    } finally {
      setBuilding(false);
    }
  }

  return (
    <>
      <Show when={loadError()}>
        <p class="recovery-error" role="alert">
          The rescue SD card could not be loaded. {loadError()}
        </p>
      </Show>
      <Show when={cameras().length}>
        <section class="recovery-rescue" id="rescue" aria-labelledby="rescue-title">
          <h2 id="rescue-title">Rescue SD card</h2>
          <p class="recovery-lead">
            Use this if a change in <strong>FUJIMOD SET-UP → BOOT SETUP</strong> was interrupted,
            for example by an empty battery, and the camera no longer starts. The rescue SD card
            puts back the part of the official firmware that BOOT SETUP changes.
          </p>
          <Steps>
            <Step title="Format an SD card as FAT32">
              <FormatGuide />
            </Step>
            <Step title="Choose your camera and its official firmware">
              <div class="recovery-firmware">
                <Show when={cameras().length > 1}>
                  <div class="recovery-mirror">
                    <select
                      aria-label="Camera to rescue"
                      value={chosenId()}
                      disabled={building()}
                      onChange={(event) => {
                        setChosenId(event.currentTarget.value);
                        setError('');
                      }}
                    >
                      <option value="">Choose a camera</option>
                      <For each={cameras()}>
                        {(firmware) => (
                          <option value={firmware.id}>
                            {firmware.model} · {firmware.version}
                          </option>
                        )}
                      </For>
                    </select>
                  </div>
                </Show>
                <Show when={camera()}>
                  {(firmware) => (
                    <>
                      <FileDrop
                        inputId="rescue-file"
                        title={
                          update()?.name ?? `Add ${firmware().model} firmware ${firmware().version}`
                        }
                        prompt="Drop the Fujifilm .DAT file here, or"
                        accept=".dat,.DAT,application/octet-stream"
                        label={`Choose official ${firmware().model} firmware`}
                        highlighted={!update()}
                        disabled={building()}
                        onFile={(file) => {
                          if (!file) return;
                          setUpdate(file);
                          setError('');
                        }}
                      />
                      <p class="recovery-dim">
                        The file stays in your browser.{' '}
                        <a href={firmware().download_url}>
                          {firmware().model} firmware on fujifilm.com ↗
                        </a>
                      </p>
                    </>
                  )}
                </Show>
              </div>
            </Step>
            <Step title="Copy the rescue files onto the SD card" pending={!camera() || !update()}>
              <button
                type="button"
                class="launcher-button recovery-download"
                disabled={!camera() || !update() || building()}
                onClick={() => void download()}
              >
                {building() ? 'Building…' : 'Download rescue SD card files'}
              </button>
              <Show when={error()}>
                <p class="recovery-error" role="alert">
                  {error()}
                </p>
              </Show>
              <p>
                Unzip onto the SD card’s top level: <FileList files={rescueTopLevel} />.
              </p>
            </Step>
            <Step title="Start the camera from the SD card" pending={!camera() || !update()}>
              <p>
                <BatteryCycleIcon />
                Switch the camera OFF, then remove the battery and insert a full one. Insert the SD
                card.
              </p>
              <p>
                Hold these only while turning the power switch on. Once the switch is in the ON
                position, release them:
              </p>
              <Show
                when={controls()}
                fallback={<p class="recovery-dim">Choose a camera above to see its buttons.</p>}
              >
                {(physical) => <PowerComboKeys controls={physical()} modes={['sd']} />}
              </Show>
              <p>
                The camera shows <strong>RESTORING FLASH</strong>, then{' '}
                <strong>FLASH RESTORED</strong>. Do not switch it off before that.
              </p>
            </Step>
            <Step title="Start the camera normally" pending={!camera() || !update()}>
              <p>
                Switch the camera OFF, remove the SD card and switch it on again. It starts the
                official firmware. Delete the rescue files before you use the SD card for FujiMod.
              </p>
            </Step>
          </Steps>
        </section>
      </Show>
    </>
  );
}
