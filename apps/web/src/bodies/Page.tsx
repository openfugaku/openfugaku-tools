import { SegmentedControl } from '@fujimod/emulator-ui/ui/SegmentedControl';
import firmwareVersions from '../../../../catalog/firmware-versions.generated.json';
import { createMemo, createSignal, For, lazy, Loading, onSettled, Show } from 'solid-js';
import generations from '../../devices/generations.generated.json';
import releaseBodies from '../../devices/release-bodies.generated.json';
import { Breadcrumb } from '../ui/Breadcrumb';
import { CameraSession } from '../home/CameraSession';
import { downloadableModels, releaseStatus } from './availability';
import type { FirmwareLibrary } from '../cameras/firmware-library';
import { FeatureIcon } from '../home/FeatureIcon';
import { catalog } from '../home/catalog';
import { manualRoot } from '../docs/manual-routes';
import { manualCameras, manualChaptersFor } from '../docs/manual-data';
import { cameraProgress } from '../ui/catalog-progress';
import { phases, stepPassed, outcomeLabel, type FirmwareProgress } from '../ui/camera-progress';
import { illustration } from '../ui/cameras';
import '../ui/feature-hover-card.css';
import { CameraNote } from './CameraNote';
import { bodyFeatures, features } from './features';
import { releaseBody, type Body } from './routes';
import { SdBootV2Download } from '../home/sd-boot-v2/SdBootV2Download';
import { ReleaseHighlights } from '../home/ReleaseHighlights';
import { ReleaseNotes } from '../cameras/ReleaseNotes';
import { cameraHistory } from '../releases/days';
import { loadLiveReleases, releaseDate, releaseHistory } from '../release-data';
import './body.css';

const RecoveryForm = lazy(async () => ({
  default: (await import('../recovery/Page')).RecoveryForm,
}));
const Explorer = lazy(async () => ({
  default: (await import('../ui/camera-views/Explorer')).Explorer,
}));

function Portrait(props: {
  body: Body;
  progress?: FirmwareProgress;
  requiredVersion?: string;
  ready: boolean;
  explore: () => void;
}) {
  const { model, width, height, depth } = props.body;
  const generation = generations.flat().find((group) => group.models.includes(model));
  const firmware = firmwareVersions.releases.find((r) => r.product === model);
  const planned = props.progress && releaseBodies.includes(props.progress.firmware_id);
  return (
    <div class="body-portrait">
      <div class="body-identity">
        <h1 class={{ 'long-model': model.length > 6 }}>{model}</h1>
        <button
          type="button"
          class="body-art"
          aria-label={'Explore ' + model + ' controls'}
          aria-controls="body-controls"
          onClick={props.explore}
        >
          <img src={illustration(model)} alt="" width="348" height="252" />
        </button>
      </div>
      <dl class="body-specs">
        <Show when={generation}>
          <div>
            <dt>Processor</dt>
            <dd>{generation?.name}</dd>
          </div>
        </Show>
        <Show when={firmware || props.progress || props.requiredVersion}>
          <div>
            <dt>{props.requiredVersion ? 'Required firmware' : 'Stock firmware'}</dt>
            <dd>
              <Show when={firmware} fallback={props.requiredVersion ?? props.progress?.version}>
                {(f) => (
                  <a href={f().download_url}>
                    {props.requiredVersion ?? props.progress?.version ?? f().version} ↗
                  </a>
                )}
              </Show>
            </dd>
          </div>
        </Show>
        <div>
          <dt>Dimensions</dt>
          <dd>
            {width} × {height} × {depth} mm
          </dd>
        </div>
        <div>
          <dt>Status</dt>
          <dd
            class="body-release"
            data-status={props.requiredVersion ? 'available' : planned ? 'planned' : 'unplanned'}
          >
            <Show when={props.ready}>
              {releaseStatus(!!props.requiredVersion, !!planned, props.progress)}
            </Show>
          </dd>
        </div>
      </dl>
    </div>
  );
}

function CameraTools(props: {
  model: string;
  library: FirmwareLibrary;
  controlsRef: (el: HTMLDetailsElement) => void;
}) {
  const { model } = props;
  const firmware = firmwareVersions.releases.some((r) => r.product === model);
  // Only load the drawings and recovery runtime on demand. Keep selections when folded.
  const [explored, setExplored] = createSignal(false);
  const [recovering, setRecovering] = createSignal(false);
  return (
    <>
      <details
        id="body-controls"
        ref={props.controlsRef}
        onToggle={(e) => {
          if (e.currentTarget.open) setExplored(true);
        }}
      >
        <summary>Camera controls</summary>
        <Show when={explored()}>
          <Loading>
            <Explorer model={model} />
          </Loading>
        </Show>
      </details>
      <Show when={firmware}>
        <details
          id="recovery"
          onToggle={(e) => {
            if (e.currentTarget.open) setRecovering(true);
          }}
        >
          <summary>Recovery image</summary>
          <Show when={recovering()}>
            <div class="recovery">
              <Loading>
                <RecoveryForm model={model} library={props.library} />
              </Loading>
            </div>
          </Show>
        </details>
      </Show>
    </>
  );
}

function Progress(props: { progress?: FirmwareProgress }) {
  const groups = props.progress ? phases(props.progress) : [];
  return (
    <section class="body-progress">
      <h2 class="section-heading">Development progress</h2>
      <Show when={groups.length} fallback={<p>No progress recorded yet.</p>}>
        <For each={groups}>
          {(group) => (
            <details style={{ '--phase': 'var(--phase-' + group.id + ')' }}>
              <summary>
                <span>{group.label}</span>
                <progress aria-label={group.label} value={group.passed} max={group.steps.length} />
                <small>
                  {group.passed} / {group.steps.length}
                </small>
              </summary>
              <ul>
                <For each={group.steps}>
                  {(step) => {
                    const mod = step.id.startsWith('mod-build/')
                      ? features.find((f) => f.mod === step.id.slice('mod-build/'.length))
                      : undefined;
                    return (
                      <li class={{ passed: stepPassed(step) }}>
                        <span>{mod ? mod.title + ' builds' : step.label}</span>
                        <small>{outcomeLabel(step)}</small>
                      </li>
                    );
                  }}
                </For>
              </ul>
            </details>
          )}
        </For>
      </Show>
    </section>
  );
}

function EmulatorResults(props: { progress: FirmwareProgress }) {
  const { stock, tracks } = props.progress;
  const tests = tracks
    .flatMap((t) => t.steps)
    .flatMap((step) => {
      if (!step.id.startsWith('stock/')) return [];
      const result = stock[step.id.slice('stock/'.length)];
      if (!result?.total) return [];
      const label =
        step.id === 'stock/sd'
          ? 'SD card'
          : step.id === 'stock/card-slots'
            ? 'SD card slots'
            : step.label;
      return [{ label, ...result }];
    });
  return (
    <Show when={tests.length}>
      <section class="body-tests">
        <h2 class="section-heading">Stock firmware in the emulator</h2>
        <dl>
          <For each={tests}>
            {(test) => (
              <div>
                <dt>{test.label}</dt>
                <dd>
                  {test.passed ?? 0} / {test.total} · {outcomeLabel(test)}
                </dd>
              </div>
            )}
          </For>
        </dl>
      </section>
    </Show>
  );
}
function FeatureList(props: {
  model: string;
  mods: readonly string[];
  progress?: FirmwareProgress;
}) {
  const [query, setQuery] = createSignal('');
  const list = createMemo(() => bodyFeatures(props.model, props.mods, props.progress));
  const [showReleased, setShowReleased] = createSignal(true);
  const included = createMemo(() => list().filter((f) => f.released).length);
  const pending = () => list().length - included();
  const both = () => !!(included() && pending());
  const matches = createMemo(() =>
    list()
      .filter((f) => !both() || f.released === showReleased())
      .filter((f) =>
        (f.title + ' ' + f.summary + ' ' + f.group)
          .toLowerCase()
          .includes(query().trim().toLowerCase()),
      ),
  );
  return (
    <section class="body-features" id="features">
      <div class="body-feature-heading">
        <h2>
          Features{' '}
          <Show when={list().length && (!both() || query().trim())}>
            <small>{matches().length}</small>
          </Show>
        </h2>
        <Show when={both()}>
          <SegmentedControl
            label="Feature status"
            options={[
              { value: true, label: 'In download (' + included() + ')' },
              { value: false, label: 'In development (' + pending() + ')' },
            ]}
            value={showReleased()}
            onSelect={setShowReleased}
          />
        </Show>
        <Show when={list().length > 10}>
          <input
            type="search"
            placeholder="Search features"
            aria-label="Search features"
            value={query()}
            onInput={(e) => setQuery(e.currentTarget.value)}
          />
        </Show>
      </div>
      <Show
        when={matches().length}
        fallback={
          <p>{list().length ? 'No matching features.' : 'No documented Fujimod features yet.'}</p>
        }
      >
        <For each={catalog.groups}>
          {(group) => {
            const rows = () => matches().filter((f) => f.group === group);
            return (
              <Show when={rows().length}>
                <h3 class="section-heading">{group}</h3>
                <div class="body-feature-grid">
                  <For each={rows()}>
                    {(feature) => (
                      <a
                        href={feature.href?.replace(/(?=#|$)/, '?body=' + releaseBody(props.model))}
                      >
                        <div>
                          <FeatureIcon name={feature.icon} />
                        </div>
                        <div>
                          <strong>{feature.title}</strong>
                          <Show when={!both() && !feature.released}>
                            <small>In development</small>
                          </Show>
                          <p>{feature.summary}</p>
                        </div>
                      </a>
                    )}
                  </For>
                </div>
              </Show>
            );
          }}
        </For>
      </Show>
    </section>
  );
}

type CameraRelease = ReturnType<typeof cameraHistory>[number];

function VersionNotes(props: { release: CameraRelease }) {
  return (
    <>
      <Show when={props.release.introductions}>{(text) => <ReleaseNotes text={text()} />}</Show>
      <Show
        when={props.release.changes}
        fallback={
          <Show when={!props.release.introductions}>
            <p>No changes listed for this camera.</p>
          </Show>
        }
      >
        {(text) => <ReleaseNotes text={text()} />}
      </Show>
    </>
  );
}

function VersionDate(props: { release: CameraRelease }) {
  return (
    <time datetime={props.release.date}>{releaseDate.format(new Date(props.release.date))}</time>
  );
}

const EARLIER = 2;

/** The newest release with its own highlights and changes, then a closed row per earlier one. */
function VersionHistory(props: { model: string }) {
  const releases = createMemo(() => cameraHistory(releaseHistory(), props.model));
  const [all, setAll] = createSignal(false);
  const earlier = () => releases().slice(1, all() ? undefined : 1 + EARLIER);
  onSettled(() => {
    void loadLiveReleases();
  });
  return (
    <article class="home-release-notes body-versions">
      <h2 class="body-versions-title">Version history</h2>
      <Show when={releases()[0]} fallback={<p>No release for this camera yet.</p>}>
        {(latest) => (
          <section class="body-latest" aria-labelledby="latest-version">
            <header>
              <h3 id="latest-version">{latest().version}</h3>
              <span class="body-latest-label">Latest</span>
              <VersionDate release={latest()} />
            </header>
            <ReleaseHighlights version={latest().version} model={props.model} />
            <details>
              <summary>All changes in {latest().version}</summary>
              <VersionNotes release={latest()} />
            </details>
          </section>
        )}
      </Show>
      <Show when={earlier().length}>
        <h3 class="body-earlier">Earlier versions</h3>
        <For each={earlier()}>
          {(release) => (
            <details>
              <summary>
                {release.version}
                <VersionDate release={release} />
              </summary>
              <VersionNotes release={release} />
            </details>
          )}
        </For>
        <Show when={!all() && releases().length > 1 + EARLIER}>
          <button type="button" class="body-versions-all" onClick={() => setAll(true)}>
            Show all {releases().length} versions
          </button>
        </Show>
      </Show>
    </article>
  );
}

/** This camera's manual: its chapters, with links that open the manual for this camera. */
function CameraManual(props: { model: string }) {
  const query = () => '?body=' + releaseBody(props.model);
  return (
    <section class="body-manual" id="manual">
      <div class="body-feature-heading">
        <h2>Manual</h2>
        <a href={manualRoot + query()}>Open the {props.model} manual ›</a>
      </div>
      <div class="body-manual-chapters">
        <For each={manualChaptersFor(props.model)}>
          {(chapter) => (
            <section>
              <h3>{chapter.title}</h3>
              <ul>
                <For each={chapter.pages}>
                  {(page) => (
                    <li>
                      <a href={page.href + query()}>{page.title}</a>
                    </li>
                  )}
                </For>
              </ul>
            </section>
          )}
        </For>
      </div>
    </section>
  );
}

export default function BodyPage(props: { body: Body }) {
  const { model } = props.body;
  const progress = cameraProgress[model];
  let controls!: HTMLDetailsElement;
  function explore() {
    controls.open = true;
    controls.querySelector('summary')?.focus({ preventScroll: true });
    controls.scrollIntoView({ block: 'start' });
  }
  return (
    <CameraSession model={model}>
      {(state, emulator, library) => {
        const available = createMemo(() => downloadableModels(state)?.has(model));
        const release = () =>
          available() ? state.release?.firmwares.find((f) => f.model === model) : undefined;
        return (
          <div class="body-page" data-body={model}>
            <div class="body-navigation">
              <Breadcrumb parent={{ href: '/#camera-table', label: 'Cameras' }} current={model} />
              <Show when={available()}>
                <nav class="body-jumps" aria-label="On this page">
                  <a href={props.body.path + '#download'}>Download</a>
                  <a href={props.body.path + '#versions'}>Versions</a>
                  <Show when={manualCameras.includes(model)}>
                    <a href={props.body.path + '#manual'}>Manual</a>
                  </Show>
                  <a href={props.body.path + '#features'}>Features</a>
                </nav>
              </Show>
            </div>
            <div class="body-overview">
              <div class="body-information">
                <Portrait
                  explore={explore}
                  body={props.body}
                  progress={progress}
                  ready={state.catalogReady}
                  requiredVersion={release()?.version}
                />
              </div>
              <section class="home-release body-release-section" id="versions">
                <Show when={available()}>
                  <SdBootV2Download
                    direct
                    selection={{
                      params: new URLSearchParams({ body: releaseBody(model) }),
                      onChange: () => undefined,
                    }}
                    release={state.release}
                    catalog={state.catalog.firmwares}
                  />
                </Show>
                <CameraNote model={model} />
                <VersionHistory model={model} />
              </section>
              <Show when={manualCameras.includes(model)}>
                <CameraManual model={model} />
              </Show>
              {emulator}
              <div class="body-results">
                <Progress progress={progress} />
                <Show
                  when={
                    progress &&
                    state.catalogReady &&
                    !available() &&
                    !state.cameras.some((c) => c.emu && c.firmware.model === model)
                  }
                >
                  <EmulatorResults progress={progress} />
                </Show>
              </div>
              <div class="body-tools">
                <CameraTools
                  model={model}
                  library={library}
                  controlsRef={(el) => {
                    controls = el;
                  }}
                />
              </div>
            </div>
            <FeatureList model={model} mods={release()?.mods ?? []} progress={progress} />
          </div>
        );
      }}
    </CameraSession>
  );
}
