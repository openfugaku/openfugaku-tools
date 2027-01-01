import { For, Show } from 'solid-js';
import { bodyPath } from '../bodies/routes';
import { releaseDay } from '../releases/days';
import { highlights } from './highlights';

export function ReleaseHighlights(props: { version: string }) {
  return (
    <Show when={releaseDay(props.version) === highlights.release}>
      <section class="home-highlights" aria-labelledby="release-highlights">
        <h3 id="release-highlights">Highlights</h3>
        <ul>
          <For each={highlights.items}>
            {(item) => (
              <li>
                <b>{item.title}</b>
                <span class="home-highlight-models">
                  <For each={item.models}>{(model) => <a href={bodyPath(model)}>{model}</a>}</For>
                </span>
                <p>{item.text}</p>
              </li>
            )}
          </For>
        </ul>
      </section>
    </Show>
  );
}
