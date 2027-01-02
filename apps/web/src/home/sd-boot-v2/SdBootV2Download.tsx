import { For, Show, createEffect, createMemo, createSignal } from 'solid-js';
import { Icon } from '@fujimod/emulator-ui/ui/icons';
import { formatBytes } from '@fujimod/emulator-ui/ui/file-list';
import { downloadBlob } from '@fujimod/emulator-ui/ui/download';
import { reportDownload } from '../../downloads/report.ts';
import { shownError } from '@fujimod/emulator-ui/ui/shown-error';
import type { Firmware } from '../../catalog';
import { xp4ImageMode } from '../../patch/catalog';
import type { ReleaseFiles } from '../../patch/release';
import { loadOtaRelease, sdBootV2AssetBase, type SdBootV2Release } from '../../ota/release';
import {
  sdBootV2Files,
  sdBootV2For,
  sdBootV2Plan,
  conflicting,
  offered,
  recipeCatalog,
  releaseCameras,
  rootFilesOnly,
  type CardCamera,
} from './plan';
import { buildCard } from './build';
import { InstallSteps } from '../../install/InstallSteps';
import { initialCameraSelection } from './selection';
import { latestReleasePath } from '../../bodies/routes';
import '../../releases/release.css';
import './sd-card.css';

export function SdBootV2Download(props: {
  selection?: { params: URLSearchParams; onChange: (models: readonly string[]) => void };
  /** Download on the page itself: recipes and installation steps stay folded. */
  direct?: boolean;
  release?: ReleaseFiles & {
    firmwareTags?: Record<string, string>;
    processorTags?: Record<string, string>;
    releaseBases?: Record<string, string>;
  };
  catalog: readonly Firmware[];
  /** Names a community build's download, which the release counter leaves out. */
  communityBuild?: string;
}) {
  const card = () => props.release?.sd_card_files ?? [];
  const cameras = createMemo(() => {
    // Only FujiMod's own releases have rescue SD cards, so community builds stay manual.
    const firmwares = (props.release?.firmwares ?? []).filter(
      (entry) => !props.communityBuild || entry.image_mode !== xp4ImageMode,
    );
    return releaseCameras(firmwares, props.catalog, card());
  });
  const [editedIds, setEditedIds] = createSignal<ReadonlySet<string>>();
  /** The home page starts without a camera, and lists only the ones picked. */
  const picking = () => !!props.direct && !props.selection?.params.has('body');
  const [adding, setAdding] = createSignal(false);
  const initial = createMemo(() =>
    picking()
      ? { ids: new Set<string>(), error: undefined }
      : initialCameraSelection(cameras(), card(), props.selection?.params),
  );
  const chosenIds = () => editedIds() ?? initial().ids;
  const [excluded, setExcludedPaths] = createSignal<ReadonlySet<string>>(new Set());
  const [customizing, setCustomizing] = createSignal(false);
  const [releases, setReleases] = createSignal<ReadonlyMap<string, SdBootV2Release | Error>>(
    new Map(),
  );
  const [busy, setBusy] = createSignal(false);
  const [progress, setProgress] = createSignal('');
  const [error, setError] = createSignal('');

  const chosen = createMemo(() => cameras().filter((camera) => chosenIds().has(camera.id)));
  const blocked = createMemo(() => conflicting(cameras(), chosen(), card()));
  /** Cameras of different processors never share an SD card, so the first one's files apply. */
  const boot = createMemo(() => sdBootV2For(chosen()[0]?.processor ?? '', chosen()[0]?.image_mode));
  const rootFiles = createMemo(() => [
    ...new Set(
      chosen().flatMap((camera) =>
        sdBootV2Files(card(), camera.processor, camera.id, camera.image_mode).files.map(
          (file) => file.path,
        ),
      ),
    ),
  ]);
  const recipes = createMemo(() => {
    const supported = chosen().length ? chosen() : cameras();
    return recipeCatalog(card()).filter((recipe) => offered(recipe, supported));
  });
  const included = createMemo(
    () => recipes().filter((recipe) => !excluded().has(recipe.path)).length,
  );
  const [recipeToggle, setRecipeToggle] = createSignal<HTMLInputElement>();
  createEffect(
    () => [recipeToggle(), included() > 0 && included() < recipes().length] as const,
    ([input, mixed]) => {
      if (input) input.indeterminate = mixed;
    },
  );
  const loaded = createMemo(() => {
    const map = new Map<string, SdBootV2Release>();
    for (const [id, value] of releases()) if (!(value instanceof Error)) map.set(id, value);
    return map;
  });
  const plan = createMemo(() =>
    sdBootV2Plan({
      cameras: chosen(),
      card: card(),
      releases: loaded(),
      excluded: excluded(),
      firmwareTags: props.release?.firmwareTags,
      processorTags: props.release?.processorTags,
    }),
  );
  const pending = () =>
    chosen().some((camera) => !rootFilesOnly(camera) && !releases().has(camera.id));
  function choose(camera: CardCamera, checked: boolean) {
    const next = new Set(chosenIds());
    if (checked) next.add(camera.id);
    else next.delete(camera.id);
    setEditedIds(next);
    props.selection?.onChange(
      cameras()
        .filter((c) => next.has(c.id))
        .map((c) => c.model),
    );
    setError('');
  }
  const requested = new Set<string>();
  const wanted = () => {
    const { release } = props;
    if (!props.selection || !release) return [];
    return chosen()
      .filter((camera) => !rootFilesOnly(camera))
      .map(({ id }) => ({ id, base: sdBootV2AssetBase(release, id) }));
  };
  createEffect(wanted, (cameras) => {
    for (const { id, base } of cameras) {
      if (requested.has(id)) continue;
      requested.add(id);
      void loadOtaRelease(base, id)
        .catch((reason: unknown) => Error(shownError(reason)))
        .then((value) => setReleases((map) => new Map(map).set(id, value)));
    }
  });
  function setExcluded(paths: readonly string[], value: boolean) {
    setExcludedPaths((set) => {
      const next = new Set(set);
      for (const path of paths) {
        if (value) next.add(path);
        else next.delete(path);
      }
      return next;
    });
  }
  async function download() {
    const release = props.release;
    if (!release || !chosen().length || pending() || problem() || busy()) return;
    setBusy(true);
    setError('');
    try {
      const zip = await buildCard(plan().files, {
        assetBase: release.assetBase,
        releaseBases: release.releaseBases,
        progress: (done, total) => setProgress(`${formatBytes(done)} of ${formatBytes(total)}`),
      });
      downloadBlob(zip, `fujimod-sd-card-${props.communityBuild ?? release.release}.zip`);
      if (!props.communityBuild)
        reportDownload({ release: release.release, kind: 'sd-card', cameras: chosen().length });
    } catch (reason) {
      setError(shownError(reason));
    } finally {
      setBusy(false);
      setProgress('');
    }
  }

  const problem = () => {
    if (!chosen().length || pending()) return '';
    const failed = chosen()
      .map((camera) => releases().get(camera.id))
      .find((value): value is Error => value instanceof Error);
    return failed?.message ?? plan().problems[0] ?? '';
  };

  /** On a camera's page, leave out the cameras that can't share its SD card. */
  const sharing = () => cameras().filter((camera) => !blocked().has(camera.id));
  const listed = () => (!props.direct ? cameras() : picking() && !adding() ? chosen() : sharing());
  const byModel = () =>
    [...cameras()].sort((a, b) => a.model.localeCompare(b.model, 'en', { numeric: true }));
  const choices = () => (
    <>
      <fieldset disabled={busy()}>
        <legend>{picking() && !adding() ? 'Your camera' : 'Cameras'}</legend>
        <Show
          when={cameras().length}
          fallback={<p role="status">No SD card downloads available.</p>}
        >
          <Show when={picking() && !chosen().length}>
            <select
              class="sd-pick"
              aria-label="Your camera"
              onChange={(event) => {
                const camera = cameras().find(({ id }) => id === event.currentTarget.value);
                if (camera) choose(camera, true);
              }}
            >
              <option value="">Choose your camera</option>
              <For each={byModel()}>
                {(camera) => <option value={camera.id}>{camera.model}</option>}
              </For>
            </select>
          </Show>
          <For each={picking() && !chosen().length ? [] : listed()} keyed={(camera) => camera.id}>
            {(camera) => (
              <label class="sd-camera">
                <input
                  type="checkbox"
                  checked={chosenIds().has(camera().id)}
                  disabled={blocked().has(camera().id)}
                  onChange={(event) => choose(camera(), event.currentTarget.checked)}
                />
                <span>{camera().model}</span>
                <small>
                  {blocked().has(camera().id)
                    ? 'Separate SD card required'
                    : 'Requires firmware ' + camera().version}
                </small>
              </label>
            )}
          </For>
          <Show when={picking() && chosen().length && sharing().length > 1}>
            <button
              type="button"
              class="release-options sd-add"
              aria-expanded={adding() ? 'true' : 'false'}
              onClick={() => setAdding(!adding())}
            >
              {adding() ? 'Done' : 'Add another camera'}
            </button>
            <Show when={adding() && blocked().size}>
              <p class="sd-separate">{blocked().size} other cameras need their own SD card.</p>
            </Show>
          </Show>
        </Show>
      </fieldset>
      <Show when={!editedIds() && initial().error}>
        {(message) => (
          <p class="firmware-error" role="alert">
            {message()}
          </p>
        )}
      </Show>
    </>
  );
  const recipeOptions = () => (
    <Show when={recipes().length}>
      <button
        type="button"
        class="release-options"
        aria-controls="sd-options"
        aria-expanded={customizing() ? 'true' : 'false'}
        onClick={() => setCustomizing(!customizing())}
      >
        Customize recipes
      </button>
      <div id="sd-options" hidden={!customizing()}>
        <fieldset aria-label="Recipes" disabled={busy()}>
          <label>
            <input
              type="checkbox"
              checked={included() === recipes().length}
              ref={setRecipeToggle}
              onChange={(event) =>
                setExcluded(
                  recipes().map((recipe) => recipe.path),
                  !event.currentTarget.checked,
                )
              }
            />
            <span>Recipes</span>
            <small>{recipes().length}</small>
          </label>
          <div class="home-recipe-list">
            <For each={recipes()}>
              {(recipe) => (
                <label>
                  <input
                    type="checkbox"
                    checked={!excluded().has(recipe.path)}
                    onChange={(event) => setExcluded([recipe.path], !event.currentTarget.checked)}
                  />
                  <span class="home-recipe">
                    <span>{recipe.title ?? recipe.path.split('/').at(-1)}</span>
                    <Show when={recipe.author}>
                      {(author) => (
                        <Show when={recipe.source} fallback={<small>{author()}</small>}>
                          {(source) => (
                            <a
                              class="sd-source"
                              href={source()}
                              target="_blank"
                              rel="noopener noreferrer"
                            >
                              {author()}
                            </a>
                          )}
                        </Show>
                      )}
                    </Show>
                  </span>
                </label>
              )}
            </For>
          </div>
        </fieldset>
      </div>
    </Show>
  );
  const downloadButton = () => (
    <>
      <button
        type="button"
        class="home-download-button"
        disabled={!chosen().length || pending() || !!problem() || busy()}
        onClick={() => void download()}
      >
        <Icon name="download" />
        {busy() ? progress() || 'Preparing…' : 'Download SD card files'}
      </button>
      <Show when={problem() || error()}>
        <p class="firmware-error" role="alert">
          {error() || problem()}
        </p>
      </Show>
    </>
  );
  const steps = () => (
    <InstallSteps
      kind="sd-boot-v2"
      cameras={chosen().map((camera) => ({
        firmwareId: camera.id,
        name: `${camera.model} version ${camera.version}`,
      }))}
      files={boot()?.rootOnly ? rootFiles() : ['FUJIMOD', ...rootFiles()]}
      boot={boot()}
      download={undefined}
    />
  );
  return (
    <section class="home-download" id="download" aria-label="SD card download">
      <Show
        when={props.selection}
        fallback={
          <>
            <div class="home-sd-card">
              <img src="/brand.png" alt="Fujimod" width="88" height="22" />
              <p>
                Fujimod lives on your SD card. Running Fujimod does not change the firmware on your
                camera’s built-in storage.
              </p>
              {choices()}
            </div>
            <a
              class="home-release-link"
              aria-disabled={chosen().length ? 'false' : 'true'}
              href={
                chosen().length ? latestReleasePath(...chosen().map((c) => c.model)) : undefined
              }
            >
              Download &amp; install ›
            </a>
          </>
        }
      >
        <div class="home-sd-card">
          <Show when={props.direct}>
            <img src="/brand.png" alt="Fujimod" width="88" height="22" />
            <p>Runs from your SD card. Your camera’s own firmware stays unchanged.</p>
          </Show>
          {choices()}
          {recipeOptions()}
        </div>
        {downloadButton()}
        <div class="home-download-disclaimer">
          <p>
            Please read <a href="/safety">safety</a> so you can make an informed decision about
            using Fujimod.
          </p>
          <p>
            Fujimod is not approved or endorsed by Fujifilm in any way, and using it will probably
            void your warranty. We are not responsible for any damages to your camera.
          </p>
        </div>
        <Show when={chosen().length}>
          <Show when={props.direct} fallback={steps()}>
            <a
              class="home-release-link"
              href={latestReleasePath(...chosen().map((c) => c.model)) + '#installation'}
            >
              Installation steps ›
            </a>
          </Show>
        </Show>
      </Show>
    </section>
  );
}
