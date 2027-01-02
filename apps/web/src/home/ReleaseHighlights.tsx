import { For, Show } from 'solid-js';
import { bodyPath } from '../bodies/routes';
import { releaseDay, type Highlight } from '../releases/days';
import { highlights } from './highlights';

export function ReleaseHighlights(props: {
  version: string;
  model?: string;
  /** The release's own highlights. They replace the home page's list. */
  published?: readonly Highlight[];
  /** Keep the last list after a newer release, and say which release it describes. */
  keep?: boolean;
}) {
  const current = () => releaseDay(props.version) === highlights.release;
  const published = () => !!props.published?.length;
  const shown = () =>
    published() ||
    current() ||
    (props.keep && highlights.release < (releaseDay(props.version) ?? ''));
  const items = () =>
    (published() ? props.published! : highlights.items).filter(
      (item) => !props.model || item.models.includes(props.model),
    );
  return (
    <Show when={shown() && items().length}>
      <section class="home-highlights" aria-label="Highlights">
        {/* On a camera's page the release's own title is right above. */}
        <Show when={!props.model}>
          <h3>{published() || current() ? 'Highlights' : 'Highlights of ' + highlights.release}</h3>
        </Show>
        <ul>
          <For each={items()}>
            {(item) => (
              <li>
                <b>{item.title}</b>
                <Show when={!props.model}>
                  <span class="home-highlight-models">
                    <For each={item.models}>{(model) => <a href={bodyPath(model)}>{model}</a>}</For>
                  </span>
                </Show>
                <p>{item.text}</p>
              </li>
            )}
          </For>
        </ul>
      </section>
    </Show>
  );
}
