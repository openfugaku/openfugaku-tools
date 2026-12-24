import { parse } from 'smol-toml';
import { validateProfile } from './data.ts';
import { communityLogin } from './routes.ts';

/** A change to somebody's community page, read from GitHub. */
export interface Submission {
  author: string;
  /** Repository paths the pull request touches, with the old paths of renames. */
  changed: string[];
  /** Paths below `community/<author>/` once merged. */
  files: string[];
  read(file: string): Promise<Uint8Array>;
}

const allowed =
  /^(?:profile\.toml|page\.md|images\/[A-Za-z0-9][A-Za-z0-9_-]*\.(?:png|jpe?g|webp))$/;
const textLimit = 32_768;
const imageLimit = 1_048_576;
const fileLimit = 22;

const starts = (bytes: Uint8Array, at: number, value: string) =>
  Array.from({ length: value.length }, (_, index) => index).every(
    (index) => bytes[at + index] === value.charCodeAt(index),
  );
const isImage = (bytes: Uint8Array) =>
  starts(bytes, 0, '\x89PNG\r\n\x1a\n') ||
  starts(bytes, 0, '\xff\xd8\xff') ||
  (starts(bytes, 0, 'RIFF') && starts(bytes, 8, 'WEBP'));

const isPagePath = (path: string) => /^community\/[^/]+\/./.test(path);
/** Whether a pull request changes people's pages and nothing else. */
export const changesOnlyPages = (changed: readonly string[]) =>
  changed.length > 0 && changed.every(isPagePath);

/** What the author has to fix before the change can land; empty when it can. */
export async function submissionProblems(submission: Submission): Promise<string[]> {
  const { author, changed, files } = submission;
  if (!communityLogin.test(author)) return [`${author} cannot have a community page.`];
  const folder = `community/${author}/`;
  const outside = changed.filter((path) => !path.startsWith(folder));
  if (outside.length) return outside.map((path) => `${path} is outside ${folder}`);
  // Removing the whole folder removes the page.
  if (!files.length) return [];
  if (files.length > fileLimit) return [`${folder} can have at most ${fileLimit} files.`];
  const refused = files.filter((file) => !allowed.test(file));
  if (refused.length) return refused.map((file) => `${folder}${file} is not an allowed file.`);
  if (!files.includes('profile.toml')) return [`${folder}profile.toml is missing.`];

  const problems: string[] = [];
  for (const file of files) {
    const bytes = await submission.read(file);
    const image = file.startsWith('images/');
    const limit = image ? imageLimit : textLimit;
    if (bytes.length > limit) problems.push(`${folder}${file} is larger than ${limit / 1024} KB.`);
    else if (image) {
      if (!isImage(bytes)) problems.push(`${folder}${file} is not a PNG, JPEG or WebP image.`);
    } else {
      try {
        const source = new TextDecoder('utf-8', { fatal: true }).decode(bytes);
        if (file === 'profile.toml') validateProfile(author, parse(source), false);
      } catch (error) {
        problems.push(`${folder}${file}: ${(error as Error).message.split('\n')[0]}`);
      }
    }
  }
  return problems;
}
