import { createSignal, For, onSettled, Show } from 'solid-js';
import { validateCatalog, type Catalog } from '../catalog';
import { SdBootV2Download } from '../home/sd-boot-v2/SdBootV2Download';
import { loadRelease, type LoadedRelease } from '../patch/release';
import { releasePath } from '../patch/releases';
import { loadLiveReleases, releaseHistory, releaseDate } from '../release-data';
import { SiteFrame } from '../ui/SiteFrame';
import './releases.css';

declare const __FUJIMOD_INITIAL_CATALOG__: Catalog;
const catalog = validateCatalog(__FUJIMOD_INITIAL_CATALOG__).firmwares;

export default function Releases() {
  const [current, setCurrent] = createSignal<LoadedRelease>();
  onSettled(() => {
    void loadLiveReleases();
    // The release list stays usable when the current release can't be loaded.
    void loadRelease(document.baseURI)
      .then(setCurrent)
      .catch(() => undefined);
  });
  return (
    <SiteFrame>
      <main class="releases-page">
        <h1>Releases</h1>
        <Show when={current()}>
          {(release) => <SdBootV2Download release={release()} catalog={catalog} />}
        </Show>
        <ol>
          <For each={releaseHistory()} fallback={<li>No releases yet.</li>}>
            {(entry, index) => (
              <li>
                <a href={releasePath(entry.version)}>
                  <span class="release-title">
                    <strong>Fujimod {entry.version}</strong>
                    <Show when={index() === 0}>
                      <span class="release-latest">Latest</span>
                    </Show>
                  </span>
                  <time datetime={entry.publishedAt}>
                    {releaseDate.format(new Date(entry.publishedAt))}
                  </time>
                  <Show when={entry.models?.length}>
                    <span class="release-models">
                      <For each={entry.models}>
                        {(model, i) => (
                          <>
                            {i() ? ', ' : ''}
                            <span>{model}</span>
                          </>
                        )}
                      </For>
                      {entry.version === '0.0.0' && ' (emulator only)'}
                    </span>
                  </Show>
                </a>
              </li>
            )}
          </For>
        </ol>
      </main>
    </SiteFrame>
  );
}
