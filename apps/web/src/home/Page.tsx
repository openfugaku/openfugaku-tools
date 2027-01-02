import { downloadableModels } from '../bodies/availability';
import { Show, onSettled, createMemo } from 'solid-js';
import { CameraSession } from './CameraSession';
import { ReleasePersonalNote } from '../ui/ReleasePersonalNote';
import { CameraTable, ReleasedCameras } from '../ui/cameras';
import { cameraProgress } from '../ui/catalog-progress';
import generations from '../../devices/generations.generated.json';
import releaseBodies from '../../devices/release-bodies.generated.json';
import { loadLiveReleases, releaseData, releaseDate, releaseHistory } from '../release-data';
import { groupReleases } from '../releases/days';
import { ReleaseEntry } from '../releases/ReleaseEntry';
import { manualMenus } from '../docs/manual-routes';
import { releasePath } from '../patch/releases';
import { FeatureReels } from './FeatureReels';
import { SdBootV2Download } from './sd-boot-v2/SdBootV2Download';
import { recipeCatalog } from './sd-boot-v2/plan';

/** Firmware IDs of the bodies the next release ships; the camera table outlines them. */
const nextRelease: ReadonlySet<string> = new Set(releaseBodies);

export default function Home() {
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
            <ReleasedCameras columns={generations} downloadable={downloads()} />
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
              <SdBootV2Download
                direct
                selection={{ params: new URLSearchParams(), onChange: () => undefined }}
                release={state.release}
                catalog={state.catalog.firmwares}
              />
              <Show when={latest()}>
                {(release) => (
                  <article class="home-release-notes">
                    <ReleaseEntry entry={release()} foldIntroductions />
                    <p class="home-release-scope">
                      <a href={releasePath(release().version)}>Read the full release notes</a>,{' '}
                      <a href="/releases">see all releases</a>, or{' '}
                      <a href={manualMenus}>see the full features list in the manual</a>.
                    </p>
                  </article>
                )}
              </Show>
            </section>
            <FeatureReels recipeCount={recipeCatalog(state.release?.sd_card_files).length} />
            <CameraTable
              downloadable={downloads()}
              allBodies
              title="Progress by camera"
              columns={generations}
              progress={cameraProgress}
              nextRelease={nextRelease}
            />
            {emulator}
          </>
        );
      }}
    </CameraSession>
  );
}
