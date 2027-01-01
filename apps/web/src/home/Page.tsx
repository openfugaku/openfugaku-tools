import { downloadableModels } from '../bodies/availability';
import { Show, onSettled, createMemo, createSignal } from 'solid-js';
import { CameraSession } from './CameraSession';
import { ReleasePersonalNote } from '../ui/ReleasePersonalNote';
import { CameraTable } from '../ui/cameras';
import { cameraProgress } from '../ui/catalog-progress';
import generations from '../../devices/generations.generated.json';
import releaseBodies from '../../devices/release-bodies.generated.json';
import { ReleaseNotes } from '../cameras/ReleaseNotes';
import { loadLiveReleases, releaseData, releaseDate, releaseHistory } from '../release-data';
import { groupNotes, groupReleases } from '../releases/days';
import { manualMenus } from '../docs/manual-routes';
import { releasePath } from '../patch/releases';
import { FeatureReels } from './FeatureReels';
import { ReleaseHighlights } from './ReleaseHighlights';
import { SdBootV2Download } from './sd-boot-v2/SdBootV2Download';
import { recipeCatalog } from './sd-boot-v2/plan';

/** Firmware IDs of the bodies the next release ships; the camera table outlines them. */
const nextRelease: ReadonlySet<string> = new Set(releaseBodies);

export default function Home() {
  // A release's notes can run to thousands of lines, so they render only once opened.
  const [notesOpened, setNotesOpened] = createSignal(false);
  // The same entry as the release page: every build of the newest release's day.
  const latest = createMemo(() => {
    const current = releaseData().current;
    return (
      current &&
      groupReleases(releaseHistory()).find((group) =>
        group.builds.some((build) => build.version === current.version),
      )
    );
  });
  onSettled(() => {
    void loadLiveReleases();
  });
  return (
    <CameraSession>
      {(state, emulator) => {
        const downloads = createMemo(() => downloadableModels(state));
        return (
          <>
            <ReleasePersonalNote />
            <FeatureReels recipeCount={recipeCatalog(state.release?.sd_card_files).length} />
            <section class="home-release">
              <Show when={latest()}>
                {(release) => (
                  <h2 class="home-release-title">
                    Fujimod {release().version}
                    <time datetime={release().date}>
                      {releaseDate.format(new Date(release().date))}
                    </time>
                  </h2>
                )}
              </Show>
              <SdBootV2Download release={state.release} catalog={state.catalog.firmwares} />
              <Show when={latest()}>
                {(release) => (
                  <article class="home-release-notes">
                    <ReleaseHighlights version={release().version} />
                    <details
                      onToggle={(e) => {
                        if (e.currentTarget.open) setNotesOpened(true);
                      }}
                    >
                      <summary>Changes since the last release</summary>
                      <Show when={notesOpened()}>
                        <ReleaseNotes
                          title={`Fujimod ${release().version}`}
                          text={groupNotes(release())}
                        />
                      </Show>
                    </details>
                    <p class="home-release-scope">
                      <a href={releasePath(release().version)}>Read the full release notes</a>,{' '}
                      <a href="/releases">see all releases</a>, or{' '}
                      <a href={manualMenus}>see the full features list in the manual</a>.
                    </p>
                  </article>
                )}
              </Show>
            </section>
            {emulator}
            <CameraTable
              downloadable={downloads()}
              allBodies
              columns={generations}
              progress={cameraProgress}
              nextRelease={nextRelease}
            />
          </>
        );
      }}
    </CameraSession>
  );
}
