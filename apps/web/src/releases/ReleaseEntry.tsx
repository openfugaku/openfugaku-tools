import { createMemo, createSignal, Show } from 'solid-js';
import { ReleaseNotes } from '../cameras/ReleaseNotes';
import { ReleaseHighlights } from '../home/ReleaseHighlights';
import { highlights } from '../home/highlights';
import { entryNotes, type ReleaseGroup } from './days';

/** One release as the home page and the release page show it: the written part, then
 * every change in one closed row. The home page folds the long introductions too. */
export function ReleaseEntry(props: { entry: ReleaseGroup; foldIntroductions?: boolean }) {
  const notes = createMemo(() => entryNotes(props.entry));
  const title = () => 'Fujimod ' + props.entry.version;
  // The home page's list is picked by hand; the release page shows the release's own.
  const published = () => (props.foldIntroductions ? [] : notes().highlights);
  const written = () =>
    !!notes().lead ||
    !!published().length ||
    props.entry.version === highlights.release ||
    (!props.foldIntroductions && !!notes().introductions);
  const folded = () =>
    props.foldIntroductions && notes().introductions
      ? [
          notes().introductions,
          notes().changes && '# Changes since the last release',
          notes().changes,
        ]
          .filter(Boolean)
          .join('\n\n')
      : notes().changes;
  // A release's notes can run to thousands of lines, so they render only once opened.
  const [opened, setOpened] = createSignal(false);
  return (
    <>
      <Show when={notes().lead}>{(text) => <ReleaseNotes text={text()} />}</Show>
      <Show when={!notes().lead || published().length}>
        <ReleaseHighlights
          version={props.entry.version}
          published={published()}
          keep={props.foldIntroductions}
        />
      </Show>
      <Show when={!props.foldIntroductions && notes().introductions}>
        {(text) => <ReleaseNotes text={text()} />}
      </Show>
      <Show when={folded()}>
        {(text) => (
          <Show
            when={written() || props.foldIntroductions}
            fallback={<ReleaseNotes title={title()} text={text()} />}
          >
            <details
              class="all-changes"
              onToggle={(e) => {
                if (e.currentTarget.open) setOpened(true);
              }}
            >
              <summary>All changes</summary>
              <Show when={opened()}>
                <ReleaseNotes title={title()} text={text()} />
              </Show>
            </details>
          </Show>
        )}
      </Show>
    </>
  );
}
