import { Show } from 'solid-js';
import '../ui/release-personal-note.css';

/** A personal note from the people who brought Fujimod to a camera, on that camera's page. */
export function CameraNote(props: { model: string }) {
  return (
    <Show when={props.model === 'X-T20'}>
      <article class="release-personal-note camera-note" aria-label="A note from Marian">
        <time datetime="2027-01-02">January 2, 2027</time>
        <p>
          The X-T20 is now officially available on Fujimod! Featuring most of the mods that are
          available on the X70, it also debuts a completely reworked playback, RAW and recipe
          editors that show adjustments live, and other UI refinements.
        </p>
        <p>
          Thank you to wuglenn, who polished the menus and playback, wrote many of the on-camera
          guides and fixed a long list of bugs. Thank you to Jake for starting Fujimod, to
          Christopher, heytchap and rockmanx7 for their work on it, and to everyone who tested the
          early builds: sawd, bara, AJ, MattyK, m_hapiss, alan_tta, xanflorp, Eloren1, Flozam and
          funnydem0n.
        </p>
        <p class="note-signature">
          Happy new year!
          <br />
          Marian
        </p>
      </article>
    </Show>
  );
}
