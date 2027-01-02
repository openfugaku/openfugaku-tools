import manual from './manual.generated.json' with { type: 'json' };
import type { Credits } from '../home/catalog.ts';
import type { PhotoFrame } from './PhotoComparison.tsx';
import { manualMenus, manualPagePath, manualRoot } from './manual-routes.ts';

export type ManualSection = {
  title: string;
  anchor: string;
  cameras: readonly string[];
  path?: readonly string[];
  paths?: readonly (readonly string[])[];
  summary?: string | null;
  options?: readonly {
    label: string;
    summary: string | null;
    stock?: boolean;
    credits: Credits | null;
  }[];
  credits?: Credits;
  media?: { card: string; options: readonly string[]; frame?: PhotoFrame } | null;
  markdown?: string;
};

export type ManualPage = {
  title: string;
  summary: string;
  introduction: string;
  /** Introductions for cameras whose settings the shared one doesn't describe. */
  introductions?: readonly { cameras: readonly string[]; text: string }[];
  /** The cameras the page is for, when that isn't every camera. */
  cameras?: readonly string[];
  sections: readonly ManualSection[];
};

const pages: Readonly<Partial<Record<string, ManualPage>>> = manual.pages;
const featureLinks: Readonly<Partial<Record<string, { page: string; anchor?: string }>>> =
  manual.feature_links;
const releaseFeatures: Readonly<Partial<Record<string, { credits: Credits }>>> = manual.features;

export function releaseNoteFeature(id: string) {
  const destination = Object.hasOwn(featureLinks, id) ? featureLinks[id] : undefined;
  return destination ? { ...destination, credits: releaseFeatures[id]?.credits } : undefined;
}

export const manualMenuRows = manual.menus;

/** Cameras the manual covers, in name order. */
export const manualCameras = [
  ...new Set(
    Object.values(pages).flatMap((page) => page?.sections.flatMap((s) => s.cameras) ?? []),
  ),
].sort((a, b) => a.localeCompare(b, 'en', { numeric: true }));

/** Text without a camera list applies to every camera. */
export function coversCamera(cameras: readonly string[] | undefined, camera?: string) {
  return !camera || !cameras?.length || cameras.includes(camera);
}

/** The page as one camera's owner reads it, or undefined when nothing on it applies. */
export function manualPageFor(page: ManualPage, camera?: string): ManualPage | undefined {
  if (!camera) return page;
  if (!coversCamera(page.cameras, camera)) return undefined;
  const sections = page.sections.filter((section) => coversCamera(section.cameras, camera));
  if (page.sections.length && !sections.length) return undefined;
  const own = page.introductions?.find(({ cameras }) => cameras.includes(camera));
  return { ...page, introduction: own?.text ?? page.introduction, sections };
}

/** The contents for one camera, without the pages and chapters that don't apply to it. */
export function manualChaptersFor(camera?: string) {
  return manual.chapters.flatMap((chapter) => {
    const list = chapter.pages.flatMap((slug) => {
      const page = pages[slug] && manualPageFor(pages[slug], camera);
      return page ? [{ title: page.title, summary: page.summary, href: manualPagePath(slug) }] : [];
    });
    return list.length ? [{ title: chapter.title, pages: list }] : [];
  });
}

export function manualRoutes() {
  return [manualRoot, manualMenus, ...Object.keys(pages).map(manualPagePath)];
}

export function manualChapters() {
  return manual.chapters.map((chapter) => ({
    title: chapter.title,
    pages: chapter.pages.map((slug) => {
      const page = pages[slug];
      if (!page) throw Error(`Unknown manual page "${slug}" in "${chapter.title}"`);
      return { title: page.title, summary: page.summary, href: manualPagePath(slug) };
    }),
  }));
}

export function manualPageTitle(path: string) {
  const canonical = path.endsWith('/') ? path : path + '/';
  if (canonical === manualMenus) return 'Menu index';
  return manualPageAt(canonical)?.title ?? 'Manual';
}

export function manualPageAt(path: string) {
  if (!path.startsWith(manualRoot)) return;
  const slug = path.slice(manualRoot.length).replace(/\/$/, '');
  return Object.hasOwn(pages, slug) ? pages[slug] : undefined;
}
