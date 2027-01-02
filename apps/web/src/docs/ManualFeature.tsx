import { For, Show, createEffect, createMemo, createSignal, onCleanup, onSettled } from 'solid-js';
import { Dynamic, type JSX } from '@solidjs/web';
import type { Credits } from '../home/catalog';
import { Rich } from '../home/catalog-parts';
import { featureMedia, type Media, type Photo } from '../home/feature-media';
import { Markdown } from './Markdown';
import { PhotoComparison } from './PhotoComparison';
import type { ManualPage, ManualSection } from './manual-data';
import { chooseManualCamera } from './manual-camera';
import { manualRoot } from './manual-routes';

const mediaForCard = featureMedia();
const mediaRoot = '/artifacts/docs/';

function sectionMedia(section: ManualSection) {
  return section.media ? mediaForCard(section.media.card) : null;
}

/** One comparison per scene, in the order the scenes first appear. */
function SectionPhotos(props: { section: ManualSection }) {
  const scenes = () => {
    const groups = new Map<string | undefined, Photo[]>();
    for (const photo of sectionMedia(props.section)?.photos ?? [])
      groups.set(photo.scene, [...(groups.get(photo.scene) ?? []), photo]);
    return [...groups.values()];
  };
  return (
    <For each={scenes()}>
      {(photos) => <PhotoComparison photos={photos} frame={props.section.media?.frame} />}
    </For>
  );
}

function hasCredits(credits: Credits) {
  return credits.premiere || credits.inspired.length > 0 || credits.thanks.length > 0;
}

function ManualCredits(props: { credits: Credits }) {
  return (
    <Show when={hasCredits(props.credits)}>
      <ul class="manual-credits">
        <Show when={props.credits.premiere}>
          <li>World premiere</li>
        </Show>
        <For each={props.credits.inspired}>
          {(line) => (
            <li>
              <b>Inspired by</b> <Rich inline={line} />
            </li>
          )}
        </For>
        <For each={props.credits.thanks}>
          {(line) => (
            <li>
              <b>Thanks</b> <Rich inline={line} />
            </li>
          )}
        </For>
      </ul>
    </Show>
  );
}

function WalkthroughClip(props: { media: Media; label: string; range?: [number, number] }) {
  const fragment = () => (props.range ? `#t=${props.range.join(',')}` : '');
  return (
    <video
      class="manual-video"
      aria-label={props.label}
      src={mediaRoot + props.media.video + fragment()}
      poster={mediaRoot + props.media.still}
      controls
      muted
      playsinline
      preload="none"
    />
  );
}

type ManualRow = { section: ManualSection; children: ManualRow[] };
type MenuPath = readonly string[];

function manualLayout(page: ManualPage) {
  const own: ManualSection[] = [];
  const rows: ManualRow[] = [];
  const byPath = new Map<string, ManualRow>();
  for (const section of page.sections) {
    if (section.title === page.title && section.path?.length) {
      own.push(section);
      continue;
    }
    const row = { section, children: [] };
    rows.push(row);
    if (section.path) byPath.set(JSON.stringify([...section.path, section.title]), row);
  }
  const top: ManualRow[] = [];
  for (const row of rows) {
    let path = row.section.path;
    let parent: ManualRow | undefined;
    while (path?.length && !parent) {
      parent = byPath.get(JSON.stringify(path));
      path = path.slice(0, -1);
    }
    (parent?.children ?? top).push(row);
  }
  return {
    own,
    top,
    base: own[0] ? [...own[0].path!, own[0].title] : [],
    cameras: [...new Set(page.sections.flatMap((section) => section.cameras))].sort(),
  };
}

function AlternatePaths(props: { section: ManualSection; base: MenuPath }) {
  const paths = () => [
    ...new Set(
      props.section.paths
        ?.filter(
          (path) => !props.base.length || !props.base.every((name, index) => path[index] === name),
        )
        .map((path) => path.slice(0, -1).join(' › '))
        .filter(Boolean),
    ),
  ];
  return <For each={paths()}>{(path) => <p class="manual-also">Also in {path}</p>}</For>;
}

function ManualOptions(props: { section: ManualSection }) {
  const options = () => props.section.options ?? [];
  return (
    <Show when={options().length}>
      <Show
        when={options().some((option) => option.summary)}
        fallback={
          <>
            <p class="manual-choices">
              <For each={options()}>
                {(option, index) => (
                  <>
                    {index() ? ' · ' : ''}
                    <span class={{ 'manual-original': !!option.stock }}>{option.label}</span>
                  </>
                )}
              </For>
            </p>
            <For each={options()}>
              {(option) => (
                <Show when={option.credits && hasCredits(option.credits) && option.credits}>
                  {(credits) => (
                    <div class="manual-choice-credits">
                      <b>{option.label}</b>
                      <ManualCredits credits={credits()} />
                    </div>
                  )}
                </Show>
              )}
            </For>
          </>
        }
      >
        <dl class="manual-options">
          <For each={options()}>
            {(option) => (
              <div class={{ 'manual-original': !!option.stock }}>
                <dt>{option.label}</dt>
                <dd>
                  {option.summary}
                  <Show when={option.credits}>
                    {(credits) => <ManualCredits credits={credits()} />}
                  </Show>
                </dd>
              </div>
            )}
          </For>
        </dl>
      </Show>
    </Show>
  );
}

function ManualRowContent(props: { section: ManualSection }) {
  return (
    <>
      <Show when={props.section.markdown}>{(text) => <Markdown text={text()} />}</Show>
      <ManualOptions section={props.section} />
      <Show when={props.section.credits}>{(credits) => <ManualCredits credits={credits()} />}</Show>
      <Show when={sectionMedia(props.section)}>
        {(recording) => (
          <>
            <WalkthroughClip media={recording()} label={props.section.title} />
            <For each={props.section.media?.options}>
              {(label) => (
                <Show when={recording().clips[label]}>
                  {(range) => (
                    <>
                      <p class="manual-clip-title">{label}</p>
                      <WalkthroughClip media={recording()} label={label} range={range()} />
                    </>
                  )}
                </Show>
              )}
            </For>
          </>
        )}
      </Show>
    </>
  );
}

const rowHeadings = ['h2', 'h3', 'h4', 'h5', 'h6'] as const;

/** A heading that copies a link to itself when clicked. */
function CopyLinkHeading(props: {
  level: 'h1' | (typeof rowHeadings)[number];
  /** The page's path, and the heading's anchor on it. */
  path: string;
  anchor?: string;
  children: JSX.Element;
}) {
  const [copied, setCopied] = createSignal(false);
  let timer: ReturnType<typeof setTimeout> | undefined;
  const href = () => (props.anchor ? `${props.path}#${props.anchor}` : props.path);
  const copy = async (event: MouseEvent) => {
    event.preventDefault();
    const url = new URL(href(), location.origin);
    history.replaceState(history.state, '', url);
    await navigator.clipboard.writeText(url.href);
    setCopied(true);
    clearTimeout(timer);
    timer = setTimeout(() => setCopied(false), 1500);
  };
  onCleanup(() => clearTimeout(timer));
  return (
    <Dynamic component={props.level} class="manual-heading">
      <a href={href()} onClick={copy}>
        {props.children}
      </a>
      <span
        class={{ 'manual-link-copied': true, shown: copied() }}
        role="status"
        aria-hidden={copied() ? undefined : 'true'}
      >
        Link copied
      </span>
    </Dynamic>
  );
}

/** Camera names that set the manual to that camera. The section they belong to stays in place. */
function CameraNames(props: { cameras: readonly string[]; anchor?: string }) {
  const choose = (camera: string) => {
    const top = () =>
      props.anchor ? document.getElementById(props.anchor)?.getBoundingClientRect().top : undefined;
    const before = top();
    chooseManualCamera(camera);
    requestAnimationFrame(() => {
      const after = top();
      if (before !== undefined && after !== undefined) scrollBy(0, after - before);
    });
  };
  return (
    <For each={props.cameras}>
      {(camera, index) => (
        <>
          {index() ? ' · ' : ''}
          <button type="button" title={`Show the ${camera} manual`} onClick={() => choose(camera)}>
            {camera}
          </button>
        </>
      )}
    </For>
  );
}

function ManualEntry(props: {
  row: ManualRow;
  path: string;
  base: MenuPath;
  /** The page's cameras, or undefined when it is read for one. */
  cameras?: readonly string[];
  depth: number;
}) {
  const section = () => props.row.section;
  const camerasDiffer = () =>
    props.cameras && section().cameras.length && section().cameras.length !== props.cameras.length;
  return (
    <section class={['manual-entry', { 'manual-subentry': props.depth > 0 }]} id={section().anchor}>
      <CopyLinkHeading
        level={rowHeadings[Math.min(props.depth, rowHeadings.length - 1)]}
        path={props.path}
        anchor={section().anchor}
      >
        {section().title}
      </CopyLinkHeading>
      <AlternatePaths section={section()} base={props.base} />
      <Show when={section().summary}>
        <p class="manual-summary">{section().summary}</p>
      </Show>
      <SectionPhotos section={section()} />
      <ManualRowContent section={section()} />
      <Show when={camerasDiffer()}>
        <p class="manual-cameras">
          <CameraNames cameras={section().cameras} anchor={section().anchor} /> only
        </p>
      </Show>
      <For each={props.row.children}>
        {(child) => (
          <ManualEntry
            row={child}
            path={props.path}
            base={props.base}
            cameras={props.cameras}
            depth={props.depth + 1}
          />
        )}
      </For>
    </section>
  );
}

/** Says that other cameras have more on this page. A link to one of those sections opens them. */
function OtherCameras(props: { sections: readonly ManualSection[]; path: string }) {
  const [opened, setOpened] = createSignal(false);
  const [linked, setLinked] = createSignal('');
  onSettled(() => {
    setLinked(decodeURIComponent(location.hash.slice(1)));
  });
  const target = () => props.sections.find((section) => section.anchor === linked())?.anchor;
  const open = () => opened() || !!target();
  createEffect(target, (anchor) => {
    if (anchor) requestAnimationFrame(() => document.getElementById(anchor)?.scrollIntoView());
  });
  return (
    <div class="manual-others">
      <p>
        {props.sections.length} more {props.sections.length === 1 ? 'setting' : 'settings'} on other
        cameras
        <Show when={!open()}>
          {' · '}
          <button type="button" onClick={() => setOpened(true)}>
            Show
          </button>
        </Show>
      </p>
      <Show when={open()}>
        <For each={props.sections}>
          {(section) => (
            <ManualEntry
              row={{ section, children: [] }}
              path={props.path}
              base={[]}
              cameras={[]}
              depth={0}
            />
          )}
        </For>
      </Show>
    </div>
  );
}

export function ManualFeature(props: {
  page: ManualPage;
  path: string;
  chapter?: string;
  /** Read for one camera: every section applies, so none needs a camera list. */
  camera?: string;
  /** The page's sections that camera doesn't have. */
  others?: readonly ManualSection[];
}) {
  const layout = createMemo(() => manualLayout(props.page));
  return (
    <article class="manual-feature" id={layout().own[0]?.anchor}>
      <For each={layout().own.slice(1)}>
        {(section) => <span class="manual-page-anchor" id={section.anchor} />}
      </For>
      <p class="manual-crumb">
        <a href={manualRoot}>Manual</a>
        <Show when={props.chapter}>
          {' › '}
          {props.chapter}
        </Show>
      </p>
      <CopyLinkHeading level="h1" path={props.path}>
        {props.page.title}
      </CopyLinkHeading>
      <Show when={layout().base.length}>
        <p class="manual-page-path">
          {layout().base.slice(0, -1).join(' › ')} {' › '}
          <b>{props.page.title}</b>
        </p>
      </Show>
      <div class="manual-introduction">
        <Markdown
          text={props.page.introduction || layout().own[0]?.summary || props.page.summary}
        />
        <For each={layout().own}>
          {(section) => (
            <>
              <AlternatePaths section={section} base={layout().base} />
              <SectionPhotos section={section} />
              <ManualRowContent section={section} />
            </>
          )}
        </For>
      </div>
      <Show when={!props.camera && layout().cameras.length}>
        <p class="manual-cameras">
          <CameraNames cameras={layout().cameras} />
        </p>
      </Show>
      <Show when={layout().top.length}>
        <nav class="manual-entry-links" aria-label="On this page">
          <For each={layout().top}>
            {({ section }) => <a href={`${props.path}#${section.anchor}`}>{section.title}</a>}
          </For>
        </nav>
      </Show>
      <For each={layout().top}>
        {(row) => (
          <ManualEntry
            row={row}
            path={props.path}
            base={layout().base}
            cameras={props.camera ? undefined : layout().cameras}
            depth={0}
          />
        )}
      </For>
      <Show when={props.others?.length ? props.others : undefined}>
        {(sections) => <OtherCameras sections={sections()} path={props.path} />}
      </Show>
    </article>
  );
}
