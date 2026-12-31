import { siteOrigin } from '../site-origin.ts';
import type { CommunityBuild } from './data.ts';
import { buildPath, cameraSlug, communityPath, personPath } from './routes.ts';

const entities: Record<string, string> = {
  '&': '&amp;',
  '<': '&lt;',
  '>': '&gt;',
  '"': '&quot;',
  "'": '&#39;',
};
const escape = (value: string) => value.replace(/[&<>"']/g, (character) => entities[character]);

/** The builds last marked current, by one person, for one camera, or by everyone, as an Atom feed. */
export function communityFeed(
  builds: readonly CommunityBuild[],
  filter: { login?: string; camera?: string },
): string {
  const listed = builds
    .flatMap((build) => (build.current_at ? [{ ...build, current_at: build.current_at }] : []))
    .filter(
      (build) =>
        build.status !== 'withdrawn' &&
        (!filter.login || build.user.toLowerCase() === filter.login.toLowerCase()) &&
        (!filter.camera ||
          build.cameras.some((camera) => cameraSlug(camera.model) === filter.camera)),
    )
    .sort((a, b) => Date.parse(b.current_at) - Date.parse(a.current_at))
    .slice(0, 50);
  const camera = listed[0]?.cameras.find((item) => cameraSlug(item.model) === filter.camera)?.model;
  const subject = filter.login
    ? ` by @${filter.login}`
    : filter.camera
      ? ` for ${camera ?? filter.camera}`
      : '';
  const page = siteOrigin + (filter.login ? personPath(filter.login) : communityPath);
  const self =
    siteOrigin +
    (filter.login
      ? `${personPath(filter.login)}feed.xml`
      : filter.camera
        ? `${communityPath}cameras/${filter.camera}/feed.xml`
        : `${communityPath}feed.xml`);
  const entries = listed.map((build) => {
    const url = siteOrigin + buildPath(build);
    const cameras = build.cameras.map((item) => item.model).join(', ');
    return `  <entry>
    <id>${escape(url)}</id>
    <title>${escape(`${build.branch} (${cameras})`)}</title>
    <link href="${escape(url)}"/>
    <author><name>@${escape(build.user)}</name></author>
    <updated>${new Date(build.current_at).toISOString()}</updated>
    <content type="text">${escape(build.new.map((line) => `• ${line}`).join('\n'))}</content>
  </entry>`;
  });
  return `<?xml version="1.0" encoding="utf-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <id>${escape(self)}</id>
  <title>${escape(`Fujimod community builds${subject}`)}</title>
  <link href="${escape(page)}"/>
  <link rel="self" href="${escape(self)}"/>
  <updated>${new Date(listed[0]?.current_at ?? 0).toISOString()}</updated>
${entries.join('\n')}
</feed>
`;
}
