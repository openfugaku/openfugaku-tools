import { createMemo, createSignal, For, onSettled, Show } from 'solid-js';
import { setReleaseBodies } from '../bodies/routes';
import { ReleaseNotes } from '../cameras/ReleaseNotes';
import { validateCatalog, type Catalog } from '../catalog';
import { releaseCameras } from '../home/sd-boot-v2/plan';
import { SdBootV2Download } from '../home/sd-boot-v2/SdBootV2Download';
import { loadRelease, loadReleaseFiles, type ReleaseFiles } from '../patch/release';
import { loadLiveReleases, releaseHistory, releaseDate } from '../release-data';
import type { SiteRelease } from '../site-releases';
import { Breadcrumb } from '../ui/Breadcrumb';
import { SiteFrame } from '../ui/SiteFrame';
import '../home/site.css';
import {
  buildDownloadPath,
  dailyNotes,
  groupReleases,
  releaseDay,
  type ReleaseGroup,
} from './days';
import './release.css';

declare const __FUJIMOD_INITIAL_CATALOG__: Catalog;
const catalog = validateCatalog(__FUJIMOD_INITIAL_CATALOG__).firmwares;

function Installation(props: {
  files: ReleaseFiles;
  version?: string;
  onChange: (models: readonly string[]) => void;
}) {
  const params = new URLSearchParams(location.search);
  onSettled(() => {
    if (location.hash === '#installation')
      document.getElementById('installation')?.scrollIntoView();
  });
  return (
    <section id="installation" aria-labelledby="installation-title">
      <h2 id="installation-title">Download &amp; install{props.version && ' ' + props.version}</h2>
      <SdBootV2Download
        selection={{ params, onChange: props.onChange }}
        release={props.files}
        catalog={catalog}
      />
    </section>
  );
}

const buildTime = new Intl.DateTimeFormat('en-US', {
  timeZone: 'America/New_York',
  hour: 'numeric',
  minute: '2-digit',
  timeZoneName: 'short',
});

function Builds(props: { group: ReleaseGroup }) {
  return (
    <section class="release-builds" id="builds" aria-labelledby="builds-title">
      <h2 id="builds-title">Builds</h2>
      <ol>
        <For each={props.group.builds}>
          {(build) => (
            <li id={'build-' + build.version}>
              <div>
                <div class="build-stamp">
                  <a href={'#build-' + build.version}>{build.version}</a>
                  <time datetime={build.publishedAt}>
                    {buildTime.format(new Date(build.publishedAt))}
                  </time>
                </div>
                <Show when={build.models?.length}>
                  <p>{build.models?.join(', ')}</p>
                </Show>
              </div>
              <a
                class="build-download"
                href={buildDownloadPath(build)}
                aria-label={'Download ' + build.version}
              >
                <svg viewBox="0 0 20 20" aria-hidden="true">
                  <path d="M10 2v10m-4-4 4 4 4-4M3 13v4h14v-4" />
                </svg>
                Download
              </a>
            </li>
          )}
        </For>
      </ol>
    </section>
  );
}

export default function ReleasePage(props: { tag: string }) {
  const { tag } = props;
  const [latest, setLatest] = createSignal<SiteRelease>();
  const currentTag = () => (tag === 'latest' ? latest()?.version : tag);
  const entry = createMemo(() => {
    const requested = currentTag();
    if (!requested) return;
    const history = releaseHistory();
    const current = latest();
    const releases =
      current && !history.some((build) => build.version === current.version)
        ? [current, ...history]
        : history;
    const day = releaseDay(requested) ?? requested;
    return groupReleases(releases).find(
      (group) =>
        group.version === day &&
        (day === requested || group.builds.some((build) => build.version === requested)),
    );
  });
  const [status, setStatus] = createSignal('Loading release…');
  const [files, setFiles] = createSignal<ReleaseFiles>();
  const [error, setError] = createSignal('');
  const [installHref, setInstallHref] = createSignal('');
  function updateSelection(models: readonly string[]) {
    const url = new URL(location.href);
    setReleaseBodies(url.searchParams, models);
    setInstallHref(url.pathname + url.search + '#installation');
    if (url.href !== location.href) history.replaceState(history.state, '', url);
  }
  async function load() {
    setInstallHref(location.pathname + location.search + '#installation');
    const url = new URL(location.href);
    if (tag === 'latest') {
      const [current] = await Promise.all([loadRelease(document.baseURI), loadLiveReleases()]);
      if (!current) return setStatus('No release is available yet.');
      setLatest({
        version: current.tag,
        publishedAt: current.published_at,
        notes: current.notesText ?? '',
        models: current.firmwares.map((firmware) => firmware.model),
      });
      setFiles(current);
      return;
    }
    await loadLiveReleases();
    const group = entry();
    if (!group) return setStatus('Release not found.');
    const day = releaseDay(tag);
    const build = url.searchParams.get('build');
    if (
      day === tag &&
      build === null &&
      !url.searchParams.has('body') &&
      url.hash !== '#installation'
    ) {
      if (url.hash.startsWith('#build'))
        document.getElementById(url.hash.slice(1))?.scrollIntoView();
      return;
    }
    // A historical download always uses just the selected tag, never the latest files.
    const exact = build ?? tag;
    if (!group.builds.some((item) => item.version === exact)) {
      setError('Build not found.');
      return;
    }
    setFiles(await loadReleaseFiles(document.baseURI, exact));
  }
  onSettled(() => {
    void load().catch(() => {
      const message = 'Couldn’t load the release files.';
      if (entry()) setError(message);
      else setStatus(message);
    });
  });
  return (
    <SiteFrame>
      <main class="release-page">
        <Show
          when={entry()}
          fallback={
            <p role="status">
              {status()} <a href="/releases">All releases ›</a>
            </p>
          }
        >
          {(info) => {
            const daily = () => Boolean(releaseDay(info().version));
            const install = createMemo(() => {
              const release = files();
              if (!release) return;
              const cameras = releaseCameras(
                release.firmwares,
                catalog,
                release.sd_card_files ?? [],
              );
              return cameras.length ? release : undefined;
            });
            return (
              <>
                <Breadcrumb
                  parent={{ href: '/releases', label: 'Releases' }}
                  current={info().version}
                />
                <div class="release-heading">
                  <div>
                    <h1>Fujimod {info().version}</h1>
                    <div class="release-date">
                      <time datetime={info().date}>
                        {releaseDate.format(new Date(info().date))}
                      </time>
                      <Show when={daily()}>
                        <a href="#builds">
                          {info().builds.length} {info().builds.length === 1 ? 'build' : 'builds'}
                        </a>
                      </Show>
                    </div>
                  </div>
                  <Show when={install() && (!daily() || tag === 'latest')}>
                    <a href={installHref()}>Download &amp; install ↓</a>
                  </Show>
                </div>
                <article class={['home-release-notes', daily() && 'daily-notes']}>
                  <Show when={!daily()}>
                    <h2>Release notes</h2>
                  </Show>
                  <ReleaseNotes
                    title={'Fujimod ' + info().version}
                    text={daily() ? dailyNotes(info()) : info().builds[0].notes}
                  />
                </article>
                <Show when={daily()}>
                  <Builds group={info()} />
                </Show>
                <Show when={error() || (daily() && files() && !install())}>
                  <p role="status">{error() || 'This build has no compatible SD card files.'}</p>
                </Show>
                <Show keyed when={install()}>
                  {(release) => (
                    <Installation
                      files={release}
                      version={daily() && tag !== 'latest' ? release.release : undefined}
                      onChange={updateSelection}
                    />
                  )}
                </Show>
              </>
            );
          }}
        </Show>
      </main>
    </SiteFrame>
  );
}
