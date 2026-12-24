/** Checks a pull request that changes a community page, without checking it out.
 *
 * Prints `result=other` when it changes anything else, `result=failed` with the
 * problems in the step summary, or `result=passed`, for GITHUB_OUTPUT. */
import { appendFile } from 'node:fs/promises';
import { changesOnlyPages, submissionProblems } from '../src/community/submission.ts';

const setting = (name: string) => {
  const value = process.env[name];
  if (!value) throw Error(`${name} is not set.`);
  return value;
};
const repository = setting('REPO');
const base = setting('BASE');
const head = setting('SHA');
const author = setting('AUTHOR');
const token = setting('GH_TOKEN');

async function github<T>(path: string, missing?: T): Promise<T> {
  const response = await fetch(`https://api.github.com/repos/${repository}/${path}`, {
    headers: {
      Accept: 'application/vnd.github+json',
      Authorization: `Bearer ${token}`,
      'User-Agent': 'fujimod-community-page',
    },
  });
  if (response.status === 404 && missing !== undefined) return missing;
  if (!response.ok) throw Error(`GitHub answered ${response.status} for ${path}`);
  return (await response.json()) as T;
}

interface Changed {
  filename: string;
  previous_filename?: string;
}
interface Commit {
  sha: string;
  parents: unknown[];
}
interface Entry {
  path: string;
  type: string;
  mode: string;
  sha: string;
}
const paths = (files: Changed[]) =>
  files.flatMap((file) => [file.filename, file.previous_filename ?? file.filename]);

const filesPerChange = 60;
const tooMany = `Change at most ${filesPerChange} files.`;

async function check(): Promise<string[] | undefined> {
  // Both ends are commits, so a push during the check changes nothing here.
  const comparison = await github<{ files: Changed[]; commits: Commit[]; total_commits: number }>(
    `compare/${base}...${head}`,
  );
  if (!changesOnlyPages(paths(comparison.files))) return undefined;
  // GitHub lists at most 300 files, so a longer list could hide some.
  if (comparison.files.length > filesPerChange) return [tooMany];
  if (comparison.total_commits > 30) return ['Use at most 30 commits.'];
  // A rebase lands every commit, so each one has to stay in the folder too.
  const changed = paths(comparison.files);
  for (const commit of comparison.commits) {
    if (commit.parents.length !== 1) return ['Rebase onto main instead of merging it.'];
    const { files } = await github<{ files: Changed[] }>(`commits/${commit.sha}`);
    if (files.length > filesPerChange) return [tooMany];
    changed.push(...paths(files));
  }
  const { tree } = await github<{ tree: Entry[] }>(
    `git/trees/${head}:community/${encodeURIComponent(author)}?recursive=1`,
    { tree: [] },
  );
  const entries = tree.filter((entry) => entry.type !== 'tree');
  if (entries.some((entry) => entry.mode !== '100644'))
    return ['Only regular files are allowed: no links, submodules or executable files.'];
  return submissionProblems({
    author,
    changed: [...new Set(changed)],
    files: entries.map((entry) => entry.path),
    read: async (file) => {
      const { sha } = entries.find((entry) => entry.path === file)!;
      const blob = await github<{ content: string }>(`git/blobs/${sha}`);
      return new Uint8Array(Buffer.from(blob.content, 'base64'));
    },
  });
}

const problems = await check();
const result = problems === undefined ? 'other' : problems.length ? 'failed' : 'passed';
console.log(`result=${result}`);
if (problems?.length && process.env.GITHUB_STEP_SUMMARY)
  await appendFile(
    process.env.GITHUB_STEP_SUMMARY,
    `The community page needs changes:\n\n${problems.map((line) => `- \`${line.replaceAll('`', "'")}\``).join('\n')}\n`,
  );
for (const problem of problems ?? []) console.error(problem);
