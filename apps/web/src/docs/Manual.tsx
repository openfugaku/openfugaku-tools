import { getRequestEvent } from '@solidjs/web';
import { For, Show, createMemo } from 'solid-js';
import { SiteFrame } from '../ui/SiteFrame';
import { DocsLayout } from './DocsLayout';
import { ManualSearch } from './ManualSearch';
import { ManualFeature } from './ManualFeature';
import { ManualMenus } from './ManualMenus';
import { manualChaptersFor, manualPageAt, manualPageFor } from './manual-data';
import { manualMenus, manualRoot } from './manual-routes';
import { ManualCameraPicker } from './ManualCameraPicker';
import { chooseManualCamera, manualCamera } from './manual-camera';
import './manual.css';

function MissingPage(props: { title: string }) {
  return (
    <article class="manual-feature">
      <h1>{props.title}</h1>
      <p>This page doesn’t apply to the {manualCamera()}.</p>
      <button type="button" class="release-options" onClick={() => chooseManualCamera(undefined)}>
        Show it for all cameras
      </button>
    </article>
  );
}

function ManualOutline() {
  return (
    <>
      <h1>{manualCamera() ? `${manualCamera()} manual` : 'Manual'}</h1>
      <p class="manual-lede">
        Looking for a menu item? See the <a href={manualMenus}>menu index</a>.
      </p>
      <div class="manual-chapters">
        <For each={manualChaptersFor(manualCamera())}>
          {(chapter, index) => (
            <section>
              <h2>
                <span>{index() + 1}</span>
                {chapter.title}
              </h2>
              <ul>
                <For each={chapter.pages}>
                  {(page) => (
                    <li>
                      <a href={page.href}>{page.title}</a>
                      <span>{page.summary}</span>
                    </li>
                  )}
                </For>
              </ul>
            </section>
          )}
        </For>
      </div>
    </>
  );
}

export default function Manual() {
  const path = new URL(getRequestEvent()?.request.url ?? window.location.href).pathname;
  const canonical = path.endsWith('/') ? path : path + '/';
  const page = manualPageAt(canonical);
  const sidebar = createMemo(() =>
    manualChaptersFor(manualCamera()).map((chapter, index) => ({
      title: `${index + 1} · ${chapter.title}`,
      pages: chapter.pages,
    })),
  );
  const chapter = () =>
    sidebar().find((group) => group.pages.some((link) => link.href === canonical));
  return (
    <SiteFrame class="manual">
      <DocsLayout
        home={{ title: 'Manual', href: manualRoot }}
        sections={[{ chapters: sidebar() }]}
        path={canonical}
        index={{ title: 'Menu index', href: manualMenus }}
        search={
          <>
            <ManualCameraPicker />
            <ManualSearch label="Search the manual" />
          </>
        }
      >
        {canonical === manualMenus ? (
          <ManualMenus />
        ) : page ? (
          <Show
            when={manualPageFor(page, manualCamera())}
            fallback={<MissingPage title={page.title} />}
          >
            {(shown) => (
              <ManualFeature
                page={shown()}
                path={canonical}
                chapter={chapter()?.title}
                camera={manualCamera()}
                others={page.sections.filter((section) => !shown().sections.includes(section))}
              />
            )}
          </Show>
        ) : (
          <ManualOutline />
        )}
      </DocsLayout>
    </SiteFrame>
  );
}
