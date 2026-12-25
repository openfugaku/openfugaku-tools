import { createSignal, For, onSettled, Show } from 'solid-js';
import { bodyPath } from '../bodies/routes';
import { Markdown } from '../docs/Markdown';
import { SdBootV2Download } from '../home/sd-boot-v2/SdBootV2Download';
import { validateIndex } from '../patch/catalog';
import type { ReleaseFiles } from '../patch/release';
import { Breadcrumb } from '../ui/Breadcrumb';
import { illustration } from '../ui/cameras';
import { SiteFrame } from '../ui/SiteFrame';
import {
  age,
  branchBuild,
  buildsOf,
  builtModels,
  communityPeople,
  farBehind,
  type CommunityBuild,
  type CommunityData,
  type CommunityPerson,
} from './data';
import {
  avatarPath,
  branchPath,
  buildAssets,
  buildPath,
  cameraSlug,
  communityPath,
  personPath,
  profileFilePath,
  type CommunityPage,
} from './routes';
import '../home/site.css';
import '../releases/release.css';
import './community.css';

const profileFolder = 'https://github.com/openfugaku/openfugaku-tools/tree/main/community';
const shortDate = new Intl.DateTimeFormat('en-US', { dateStyle: 'medium' });

function Avatar(props: { login: string; small?: boolean }) {
  const [failed, setFailed] = createSignal(false);
  return (
    <span class={['community-avatar', { small: !!props.small }]} aria-hidden="true">
      <Show when={!failed()} fallback={props.login[0].toUpperCase()}>
        <img src={avatarPath(props.login)} alt="" onError={() => setFailed(true)} />
      </Show>
    </span>
  );
}

function Cameras(props: { models: readonly string[] }) {
  return (
    <ul class="community-cameras" aria-label="Cameras">
      <For each={props.models}>
        {(model) => (
          <li>
            <Show when={illustration(model)}>
              {(source) => <img src={source()} alt="" width="34" height="25" />}
            </Show>
            {model}
          </li>
        )}
      </For>
    </ul>
  );
}

function Stats(props: { build: CommunityBuild }) {
  const built = () => age(props.build.published_at);
  return (
    <dl class="community-stats">
      <div class={{ old: built().old }}>
        <dd>{built().text}</dd>
        <dt>since build</dt>
      </div>
      <div>
        <dd>{props.build.ahead} ahead</dd>
        <dt>of main</dt>
      </div>
      <div class={{ old: farBehind(props.build) }}>
        <dd>{props.build.behind} behind</dd>
        <dt>main</dt>
      </div>
    </dl>
  );
}

const models = (person: CommunityPerson) => [
  ...new Set([
    ...(person.profile?.cameras ?? []),
    ...[...person.current, ...person.untested].flatMap((build) =>
      build.cameras.map((camera) => camera.model),
    ),
  ]),
];

function People(props: { data: CommunityData }) {
  const wanted = new URLSearchParams(location.search).get('camera');
  const filters = builtModels(props.data);
  const [camera, setCamera] = createSignal(filters.find((model) => cameraSlug(model) === wanted));
  const forCamera = (builds: readonly CommunityBuild[]) => {
    const model = camera();
    return builds.filter((build) => !model || build.cameras.some((item) => item.model === model));
  };
  const people = () =>
    communityPeople(props.data).filter(
      (person) => !camera() || forCamera([...person.current, ...person.untested]).length,
    );
  function choose(model?: string) {
    setCamera(model);
    const url = new URL(location.href);
    if (model) url.searchParams.set('camera', cameraSlug(model));
    else url.searchParams.delete('camera');
    history.replaceState(history.state, '', url);
  }
  return (
    <>
      <div class="community-heading">
        <h1>Community</h1>
        <a href={`${communityPath}${camera() ? `cameras/${cameraSlug(camera()!)}/` : ''}feed.xml`}>
          Follow (RSS)
        </a>
      </div>
      <p class="community-dim">
        People making and testing builds. Their builds are not reviewed or supported by Fujimod.
      </p>
      <Show when={filters.length}>
        <div class="community-filters" role="group" aria-label="Camera">
          <button type="button" aria-pressed={camera() ? 'false' : 'true'} onClick={() => choose()}>
            All cameras
          </button>
          <For each={filters}>
            {(model) => (
              <button
                type="button"
                aria-pressed={camera() === model ? 'true' : 'false'}
                onClick={() => choose(model)}
              >
                {model}
              </button>
            )}
          </For>
        </div>
      </Show>
      <For each={people()} fallback={<p class="community-empty">No one has published yet.</p>}>
        {(person) => (
          <article class="community-person">
            <Avatar login={person.login} />
            <div>
              <h2>
                <a href={personPath(person.login)}>@{person.login}</a>
              </h2>
              <Show when={person.profile?.intro}>{(intro) => <p>{intro()}</p>}</Show>
              <Cameras models={models(person)} />
              <Show
                when={forCamera(person.current).length}
                fallback={
                  <Show when={forCamera(person.untested).length}>
                    <p class="community-dim">Untested builds only</p>
                  </Show>
                }
              >
                <ul class="community-rows">
                  <For each={forCamera(person.current)}>
                    {(build) => (
                      <li>
                        <a class="community-branch" href={branchPath(build.user, build.slug)}>
                          {build.branch}
                        </a>
                        <span class={{ old: age(build.published_at).old }}>
                          {age(build.published_at).text} ago
                        </span>
                      </li>
                    )}
                  </For>
                </ul>
              </Show>
            </div>
          </article>
        )}
      </For>
    </>
  );
}

/** A contact is a link when its author wrote an address, and plain text otherwise. */
function Contact(props: { name: string; value: string }) {
  return (
    <Show
      when={props.value.startsWith('https://')}
      fallback={<span>{`${props.name}: ${props.value}`}</span>}
    >
      <a href={props.value} rel="noopener noreferrer nofollow">
        {props.name}
      </a>
    </Show>
  );
}

function Person(props: { person: CommunityPerson }) {
  const { login, profile, current, untested, past } = props.person;
  const [page, setPage] = createSignal('');
  onSettled(() => {
    if (!profile?.page) return;
    void fetch(profileFilePath(profile.login, 'page.md'))
      .then(async (response) => {
        if (response.ok) setPage(await response.text());
      })
      .catch(() => undefined);
  });
  return (
    <>
      <Breadcrumb parent={{ href: communityPath, label: 'Community' }} current={`@${login}`} />
      <div class="community-title">
        <Avatar login={login} />
        <div>
          <h1>@{login}</h1>
          <div class="community-links">
            <a href={`https://github.com/${login}`}>GitHub</a>
            <Show when={profile?.filament}>
              {(value) => <Contact name="Filament" value={value()} />}
            </Show>
            <Show when={profile?.discord}>
              {(value) => <Contact name="Discord" value={value()} />}
            </Show>
            <Show when={profile?.website}>
              {(value) => <Contact name="Website" value={value()} />}
            </Show>
          </div>
        </div>
      </div>
      <Show when={profile?.intro}>{(intro) => <p>{intro()}</p>}</Show>
      <Show when={profile?.testers}>
        {(testers) => (
          <p>
            <strong>Testers wanted:</strong> {testers()}
          </p>
        )}
      </Show>
      <div class="community-heading">
        <h2>Current builds</h2>
        <a href={`${personPath(login)}feed.xml`}>Follow (RSS)</a>
      </div>
      <For each={current} fallback={<p class="community-empty">No current builds.</p>}>
        {(build) => (
          <article class="community-build">
            <div>
              <h3 class="community-branch">
                <a href={branchPath(login, build.slug)}>{build.branch}</a>
              </h3>
              <p>
                <Markdown inline text={build.new[0] ?? ''} />
              </p>
              <Stats build={build} />
              <Cameras models={build.cameras.map((camera) => camera.model)} />
            </div>
            <a class="community-button" href={branchPath(login, build.slug)}>
              View build
            </a>
          </article>
        )}
      </For>
      <Show when={untested.length}>
        <section>
          <h2>Untested builds</h2>
          <BuildRows builds={untested} name={(build) => build.branch} />
        </section>
      </Show>
      <Show when={page()}>
        <section class="community-markdown">
          <Markdown
            text={page()}
            imageHref={(path) =>
              path.startsWith('images/') ? profileFilePath(login, path) : undefined
            }
          />
        </section>
      </Show>
      <Show when={past.length}>
        <section>
          <h2>Past builds</h2>
          <BuildRows builds={past} name={(build) => build.branch} />
        </section>
      </Show>
      <section>
        <a
          class="community-dim"
          href={profile ? `${profileFolder}/${profile.login}` : profileFolder}
        >
          Edit this page on GitHub
        </a>
      </section>
    </>
  );
}

const labels: Partial<Record<CommunityBuild['status'], string>> = {
  current: 'Current',
  untested: 'Untested',
};

function BuildRows(props: {
  builds: readonly CommunityBuild[];
  name: (build: CommunityBuild) => string;
  status?: boolean;
}) {
  return (
    <ul class="community-rows">
      <For each={props.builds}>
        {(build) => (
          <li>
            <Show
              when={build.status !== 'withdrawn'}
              fallback={<span class="community-branch">{props.name(build)}</span>}
            >
              <a class="community-branch" href={buildPath(build)}>
                {props.name(build)}
              </a>
            </Show>
            <span>
              {build.status === 'withdrawn'
                ? 'Withdrawn'
                : `${props.status && labels[build.status] ? `${labels[build.status]} · ` : ''}${shortDate.format(new Date(build.published_at))}`}
            </span>
          </li>
        )}
      </For>
    </ul>
  );
}

function Notes(props: { title: string; lines: readonly string[] }) {
  return (
    <Show when={props.lines.length}>
      <section>
        <h2>{props.title}</h2>
        <ul>
          <For each={props.lines}>
            {(line) => (
              <li>
                <Markdown inline text={line} />
              </li>
            )}
          </For>
        </ul>
      </section>
    </Show>
  );
}

function Installation(props: { build: CommunityBuild }) {
  const { build } = props;
  const [files, setFiles] = createSignal<ReleaseFiles>();
  const [status, setStatus] = createSignal('Loading files…');
  async function load() {
    const assetBase = new URL(buildAssets(build.tag), location.origin).href;
    const response = await fetch(new URL('patches.json', assetBase));
    if (!response.ok) throw Error('Unavailable');
    const index = validateIndex(await response.json());
    if (index.release !== build.version) throw Error('Another build');
    setFiles({ ...index, assetBase });
  }
  onSettled(() => {
    void load().catch(() => setStatus('Couldn’t load the files of this build.'));
  });
  return (
    <section id="installation" aria-labelledby="installation-title">
      <h2 id="installation-title">Prepare SD card</h2>
      <Show when={files()} fallback={<p role="status">{status()}</p>}>
        {(release) => (
          <SdBootV2Download
            selection={{ params: new URLSearchParams(location.search), onChange: () => undefined }}
            release={release()}
            catalog={release().firmwares}
            communityBuild={build.tag}
          />
        )}
      </Show>
    </section>
  );
}

function Build(props: { build: CommunityBuild; older: readonly CommunityBuild[] }) {
  const { build } = props;
  return (
    <>
      <Breadcrumb
        parent={{ href: personPath(build.user), label: `@${build.user}` }}
        current={build.branch}
      />
      <span class="community-tag">UNOFFICIAL BUILD</span>
      <h1 class="community-branch">{build.branch}</h1>
      <p class="community-by">
        <Avatar login={build.user} small />
        <a href={personPath(build.user)}>@{build.user}</a>
        <span class="community-dim">{build.sha.slice(0, 7)}</span>
      </p>
      <Stats build={build} />
      <div class="community-warning">
        <strong>Not reviewed or supported by Fujimod</strong>
        <Show when={build.status === 'untested'}>
          <p>Untested: @{build.user} has not marked this build as current.</p>
        </Show>
        <Show when={build.status === 'past'}>
          <p>This is a past build.</p>
        </Show>
        <Show when={build.autoloader}>
          <p>
            This build includes the SD boot autoloader. Back up your camera’s internal storage
            before installing it.
          </p>
        </Show>
      </div>
      <Show
        when={build.status !== 'withdrawn'}
        fallback={<p role="status">This build was withdrawn.</p>}
      >
        <section>
          <h2>Cameras</h2>
          <table class="community-table">
            <tbody>
              <For each={build.cameras}>
                {(camera) => (
                  <tr>
                    <th scope="row">
                      <a href={bodyPath(camera.model)}>{camera.model}</a>
                    </th>
                    <td>Firmware {camera.version}</td>
                    <td>{camera.tested ? 'Tested on a camera' : 'Not tested on a camera'}</td>
                  </tr>
                )}
              </For>
            </tbody>
          </table>
          <div class="community-actions">
            <a class="community-button primary" href="#installation">
              Prepare SD card
            </a>
            <a
              class="community-button"
              href={`/bug/?build=${encodeURIComponent(buildPath(build))}`}
            >
              Report a problem
            </a>
            <a class="community-button" href={`${personPath(build.user)}feed.xml`}>
              Follow (RSS)
            </a>
          </div>
        </section>
        <Notes title="What’s new" lines={build.new} />
        <Notes title="What to test" lines={build.test} />
        <Notes title="Known problems" lines={build.problems} />
        <Installation build={build} />
      </Show>
      <Show when={props.older.length}>
        <section>
          <h2>Other builds of this branch</h2>
          <BuildRows builds={props.older} name={(item) => item.sha.slice(0, 7)} status />
        </section>
      </Show>
    </>
  );
}

function Missing(props: { text: string }) {
  return (
    <p role="status">
      {props.text} <a href={communityPath}>Community ›</a>
    </p>
  );
}

function Content(props: { page: CommunityPage; data: CommunityData }) {
  const { page, data } = props;
  if (page.kind === 'people') return <People data={data} />;
  if (page.kind === 'person') {
    const person = communityPeople(data).find(
      ({ login }) => login.toLowerCase() === page.login.toLowerCase(),
    );
    return person ? (
      <Person person={person} />
    ) : (
      <Missing text={`@${page.login} has no page yet.`} />
    );
  }
  const builds = buildsOf(data, page.login, page.slug);
  const build = page.sha
    ? builds.find(({ sha }) => sha.startsWith(page.sha!))
    : branchBuild(builds);
  return build ? (
    <Build build={build} older={builds.filter((item) => item !== build)} />
  ) : (
    <Missing text="Build not found." />
  );
}

export default function Community(props: { page: CommunityPage }) {
  const [data, setData] = createSignal<CommunityData>();
  const [status, setStatus] = createSignal('Loading…');
  onSettled(() => {
    const { page } = props;
    if (page.kind !== 'people')
      document.title = `${page.kind === 'build' ? `${page.slug} by ` : ''}@${page.login} · Fujimod community`;
    void fetch('/community/data')
      .then(async (response) => {
        if (!response.ok) throw Error('Unavailable');
        setData((await response.json()) as CommunityData);
      })
      .catch(() => setStatus('Couldn’t load the community builds. Try again later.'));
  });
  return (
    <SiteFrame>
      <main class="release-page community-page">
        <Show when={data()} fallback={<p role="status">{status()}</p>}>
          {(loaded) => <Content page={props.page} data={loaded()} />}
        </Show>
      </main>
    </SiteFrame>
  );
}
