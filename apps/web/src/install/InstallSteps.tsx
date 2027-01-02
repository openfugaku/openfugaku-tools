import {
  lazy,
  Loading,
  For,
  Show,
  createEffect,
  createMemo,
  createSignal,
  onSettled,
} from 'solid-js';
import type { JSX } from '@solidjs/web';
import { catalog, initialize, type PhysicalControls } from 'fujimod';
import { PowerComboKeys } from '@fujimod/emulator-ui/ui/power-combo';
import { shownError } from '@fujimod/emulator-ui/ui/shown-error';
import { BatteryCycleIcon } from '../ui/battery-cycle';
import type { FirmwareDownloadFormat } from '../firmware-download';
import { Steps, Step, FileList } from './Steps';
import { FormatGuide } from './FormatGuide';
import './install-steps.css';

/** How a FujiMod download reaches the camera: SD boot v1, SD boot v2 or an installable update. */
export type InstallKind =
  | Exclude<FirmwareDownloadFormat, 'sd-card-recovery' | 'sd-card-rescue' | 'green-led'>
  | 'sd-boot-v2';

export interface InstallCamera {
  /** Catalog firmware id, any case: `x70-110`. */
  firmwareId: string;
  /** Model and version as the step text names them: `X70 version 1.10`. */
  name: string;
}

const CameraBootChord = lazy(() => import('../ui/camera-views/BootChord'));

interface CameraControls {
  camera: InstallCamera;
  controls: PhysicalControls;
}

/** The steps from download to a running FujiMod; `download` fills the download step. */
export function InstallSteps(props: {
  kind: InstallKind;
  cameras: readonly InstallCamera[];
  /** Names unzipped onto the SD card's top level. */
  files: readonly string[];
  /**
   * SD boot v2's root files: the one automatic boot starts, and those to delete to remove FujiMod.
   * `rescue`: the Recovery page makes a rescue SD card for this camera. `holdUntilShooting`: the
   * buttons are held until the shooting screen shows, and the mods show as an F in its corner.
   */
  boot?: {
    automatic: string | null;
    remove: readonly string[];
    rescue?: boolean;
    holdUntilShooting?: boolean;
  };
  download: JSX.Element;
  /** Called with a message when a camera lacks boot instructions. */
  onError?: (message: string) => void;
}) {
  const [loaded, setLoaded] = createSignal(false);
  const [loadError, setLoadError] = createSignal('');
  const installable = () => props.kind === 'installable';
  const v2 = () => props.kind === 'sd-boot-v2';
  onSettled(() => {
    let disposed = false;
    initialize()
      .then(() => {
        if (!disposed) setLoaded(true);
      })
      .catch((reason: unknown) => {
        if (!disposed) setLoadError(shownError(reason));
      });
    return () => {
      disposed = true;
    };
  });
  /** Each camera's boot controls once the catalog has loaded, or the first camera without them. */
  const found = createMemo((): { controls: readonly CameraControls[]; error: string } => {
    if (loadError()) return { controls: [], error: loadError() };
    if (!loaded()) return { controls: [], error: '' };
    const controls: CameraControls[] = [];
    for (const camera of props.cameras) {
      const physical = catalog
        .selections()
        .find(
          (entry) => entry.firmware.id.toLowerCase() === camera.firmwareId.toLowerCase(),
        )?.physical_controls;
      if (!physical?.boot?.sd || (installable() && !physical.boot.firmware_update))
        return { controls, error: `Boot instructions are unavailable for the ${camera.name}.` };
      controls.push({ camera, controls: physical });
    }
    return { controls, error: '' };
  });
  const controls = () => found().controls;
  const error = () => found().error;
  createEffect(error, (message) => {
    if (message) props.onError?.(message);
  });
  const combos = (mode: 'sd' | 'firmware_update') => (
    <For each={controls()}>
      {(entry) => (
        <div class="install-combo">
          <Show when={controls().length > 1}>
            <b>{entry.camera.name}</b>
          </Show>
          <PowerComboKeys controls={entry.controls} modes={[mode]} />
          <Show when={mode === 'sd'}>
            <Loading>
              <CameraBootChord controls={entry.controls} />
            </Loading>
          </Show>
        </div>
      )}
    </For>
  );
  return (
    <>
      <Steps>
        <Show when={v2()}>
          <Step title="Check camera firmware version">
            <p>
              Turn off camera, remove and re-insert the battery, then turn on camera while holding
              DISP/BACK. FujiMod requires{' '}
              <For each={props.cameras}>
                {(camera, index) => (
                  <>
                    {index() ? ', ' : ''}
                    <strong>
                      <em>{camera.name}</em>
                    </strong>
                  </>
                )}
              </For>
              .
            </p>
          </Step>
        </Show>
        <Show when={props.download}>
          <Step title={installable() ? 'Download the files' : 'Download the SD card files'}>
            <p class="install-disclaimer">
              <strong>
                <em>No custom firmware is completely safe</em>. FujiMod is tested in our emulator
                and spot-checked on real camera hardware before each release, and we believe SD card
                dual boot is very low risk. We still do not guarantee this software for any purpose
                expressed or implied.
              </strong>
            </p>
            <p>
              <a href="/recovery/">Recovery tools</a> are available in the very unlikely event this
              bricks your camera.
            </p>
            {props.download}
          </Step>
        </Show>
        <Step title="Copy the files to a FAT32 SD card">
          <p>
            The camera formats SD cards <strong>over 32 GB</strong> as exFAT, which prevents SD
            boot. If your SD card uses exFAT, back up your files and format it as{' '}
            <strong>FAT32 on your computer</strong>.
          </p>
          <details class="install-format">
            <summary>How to format an SD card as FAT32</summary>
            <FormatGuide />
          </details>
          <p>
            Unzip the download to the SD card’s top level (<FileList files={props.files} />
            ).
          </p>
          <Show when={props.files.includes('FUJIMOD')}>
            <p>
              If the SD card already has a <code>FUJIMOD</code> folder, merge the new one into it.
              Replacing the folder deletes your settings, recipes and films.
            </p>
          </Show>
          <Show when={props.boot?.holdUntilShooting}>
            <p>
              Delete any firmware update (<code>.DAT</code>) file from the SD card.
            </p>
          </Show>
        </Step>
        <Step title={installable() ? 'Try it from the SD card first' : 'Boot from the SD card'}>
          <p>
            Insert the SD card. Switch the camera OFF, then remove and reinsert the battery{' '}
            <BatteryCycleIcon />. This guarantees the camera is fully off even if you use HIGH
            PERFORMANCE.
          </p>
          <p>
            <Show
              when={props.boot?.holdUntilShooting}
              fallback="Hold these only while turning the power switch on. Once the switch is in the ON position, release them. The screen lights while the SD card starts:"
            >
              Unplug the USB cable. Hold these while turning the power switch on, and release them
              once the shooting screen shows:
            </Show>
          </p>
          {combos('sd')}
          <Show when={error()}>
            <p class="install-error" role="alert">
              {error()}
            </p>
          </Show>
          <p>
            {installable()
              ? 'Shoot as you normally would until you’re satisfied.'
              : 'Power on normally to start stock firmware.'}
          </p>
        </Step>
        <Show when={v2()}>
          <Step title="Check FujiMod is running">
            <Show
              when={props.boot?.holdUntilShooting}
              fallback={
                <p>
                  You should see FujiMod on the LCD screen in the top-left corner. This overlay can
                  be disabled in <strong>SET-UP → DEVTOOLS → BUILD OVERLAY</strong>.
                </p>
              }
            >
              <p>
                A few seconds after the shooting screen, you should see a small F in its corner.
              </p>
            </Show>
          </Step>
        </Show>
        <Show when={installable()}>
          <Step title="Install it">
            <p>
              Switch the camera OFF, then remove and reinsert the battery <BatteryCycleIcon />.
            </p>
            <p>
              Hold these only while turning the power switch on. Once the switch is in the ON
              position, release them, then follow the camera’s firmware update prompts:
            </p>
            {combos('firmware_update')}
          </Step>
          <Step title="Hide the FujiMod overlay">
            <p>
              Optional: choose <strong>SET-UP → DEVTOOLS → BUILD OVERLAY → OFF</strong>.
            </p>
          </Step>
        </Show>
      </Steps>
      <Show when={v2() && props.boot?.automatic !== null}>
        <aside class="install-aside">
          <h3>Start FujiMod without holding buttons</h3>
          <p>To avoid needing to hold these buttons when starting the camera:</p>
          <ul class="install-options">
            <Show when={!props.boot?.rescue}>
              <li>
                Turn on <strong>SET-UP → POWER MANAGEMENT → HIGH PERFORMANCE</strong> or{' '}
                <strong>QUICK START</strong>. In these modes, your camera sleeps instead of powering
                off so that it can start faster. FujiMod will remain active while the camera is
                sleeping.
              </li>
            </Show>
            <li>
              <strong>SET-UP → FUJIMOD SET-UP → BOOT SETUP</strong> → choose{' '}
              <strong>AUTOMATIC</strong>. This modifies the camera firmware to automatically boot{' '}
              <code>{props.boot?.automatic}</code> from the SD card if present. Modifying firmware
              is risky, so{' '}
              {props.boot?.rescue
                ? 'the camera first backs up its internal data to the SD card.'
                : 'a complete backup will be performed first.'}{' '}
              <em>
                If you change SD cards or remove FUJIMOD files, your camera will start the original
                firmware.
              </em>
            </li>
          </ul>
          <Show when={props.boot?.rescue}>
            <p class="install-rescue">
              Use a full battery, and do not switch the camera off until its message clears. If the
              change is interrupted and the camera no longer starts, make a{' '}
              <a href="/recovery/#rescue">rescue SD card</a>.
            </p>
          </Show>
        </aside>
        <aside class="install-aside">
          <h3>Remove FujiMod</h3>
          <p>
            Make sure <strong>SET-UP → FUJIMOD SET-UP → BOOT SETUP</strong> is set to{' '}
            <strong>MANUAL</strong>. Then, delete <FileList files={props.boot?.remove ?? []} /> from
            the SD card.
          </p>
        </aside>
      </Show>
      <Show when={v2() && props.boot?.automatic === null}>
        <aside class="install-aside">
          <h3>Remove Fujimod</h3>
          <p>
            Delete <FileList files={props.boot?.remove ?? []} /> from the SD card.
          </p>
        </aside>
      </Show>
    </>
  );
}
