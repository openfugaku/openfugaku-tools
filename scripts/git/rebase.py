"""Rebase the checked-out topic branch onto its pull request's base and push it.

    mise run rebase [-- --base BRANCH] [--no-push]
    mise run rebase -- --continue [--keep PATH...] [--add PATH...]
    mise run rebase -- --abort

The base is the branch the topic's open pull request targets: ``main``, or
another topic when the pull request is stacked on it; ``main`` when the branch
has no pull request yet. ``--base`` names it instead of asking GitHub. The
rebase is ``sync.py --onto BASE``: each commit not on ``origin/BASE`` is
replayed onto it (commits it already has, such as a landed stacked base's, are
dropped), uncommitted edits are carried, and the branch is pushed with
``--force-with-lease``. A branch that origin lacks and that has no commits of
its own is not pushed, so a merged branch that origin deleted stays deleted. Submodule checkouts on branches are rebased first, each
onto its own pull request's base (or ``--base``), so the superproject's pin
commits map to the rebased submodule commits. A detached submodule checkout is
skipped.

A commit that does not apply is held for a person. The branch, the index and the
checkout's files stay as they were, so other people keep working in a shared
checkout meanwhile. The conflicted files are written to a folder under
``.rebase/``, which this prints. Edit those in its ``files/`` (or delete one to
delete it in the commit), then ``--continue``: the commit gets those files, the
rest is replayed, and only then does the branch move and get pushed. A file
without conflict markers, such as a binary one or one that a side deleted, has to
change, or be accepted as it is with ``--keep``. ``--add`` puts another file from
``files/`` into the commit. Commits made on the branch meanwhile are replayed
too. ``--abort`` gives the rebase up.

``--no-push`` stops before the push, so the result can be tested first. Run
``mise run rebase`` to push it, or ``--abort`` to put the branch back.

Progress is saved as it goes. When the process dies, or the push fails, run
``mise run rebase`` again: it goes on from there, against the same base commit.

Plain ``sync.py`` never rebases; it only catches up with the branch's own
``origin`` copy, which is safe to run in the background.
"""

import argparse
import json
import subprocess
import sys
from pathlib import Path
from typing import cast

from rebase_progress import Resolution, current
from repository import Failure, Repository
from sync import abort_rebase, follows_superproject, rebase_and_report

DEFAULT_BASE = "main"


def pull_request_base(repository: Repository, branch: str) -> str:
    """The base branch of ``branch``'s open pull request, or main without one."""
    try:
        listed = subprocess.run(
            [
                "gh",
                "pr",
                "list",
                "--head",
                branch,
                "--state",
                "open",
                "--json",
                "baseRefName,number",
            ],
            cwd=repository.root,
            capture_output=True,
            text=True,
            check=False,
        )
    except FileNotFoundError:
        raise Failure("gh is not installed; pass --base BRANCH") from None
    if listed.returncode:
        raise Failure(
            "could not ask GitHub for the pull request's base; pass --base BRANCH:\n"
            + listed.stderr.strip()
        )
    pulls = json.loads(listed.stdout or "[]")
    if not isinstance(pulls, list):
        raise Failure("GitHub returned an unexpected pull request list")
    if len(pulls) > 1:
        numbers = ", ".join(
            f"#{cast(dict[str, object], pull)['number']}" for pull in pulls
        )
        raise Failure(
            f"{branch} has several open pull requests ({numbers}); pass --base BRANCH"
        )
    return (
        cast(str, cast(dict[str, object], pulls[0])["baseRefName"])
        if pulls
        else DEFAULT_BASE
    )


def branch_submodules(repository: Repository) -> list[tuple[str, Repository]]:
    """Initialized submodule checkouts whose HEAD is a branch, in path order."""
    listed = repository.git(
        "config",
        "-f",
        ".gitmodules",
        "--get-regexp",
        r"^submodule\..*\.path$",
        check=False,
    )
    if listed.returncode:
        return []
    found = []
    for line in listed.stdout.splitlines():
        _, _, path = line.partition(" ")
        root = Path(repository.root, path.strip())
        if not path.strip() or not Path(root, ".git").exists():
            continue
        checkout = Repository(root)
        if checkout.git("symbolic-ref", "-q", "HEAD", check=False).returncode:
            continue
        found.append((path.strip(), checkout))
    return found


def rebase_tree(
    repository: Repository,
    base: str | None,
    seen: set[Path],
    pin_maps: dict[Path, dict[str, str]],
    resolution: Resolution | None = None,
    push: bool = True,
) -> None:
    """Rebase branch submodules first, then ``repository`` itself."""
    root = repository.root.resolve()
    if root in seen:
        return
    seen.add(root)
    stopped = current(repository)
    maps: dict[str, dict[str, str]] = {}
    for path, submodule in branch_submodules(repository):
        if stopped and current(submodule) is None:
            # Rebased before this one stopped, which saved its commits.
            continue
        rebase_tree(submodule, base, seen, pin_maps, resolution, push)
        if pin_maps.get(submodule.root.resolve()):
            maps[path] = pin_maps[submodule.root.resolve()]
    if follows_superproject(repository):
        return
    branch = repository.branch().removeprefix("refs/heads/")
    target = base or (
        stopped.base if stopped else pull_request_base(repository, branch)
    )
    print(f"rebase: {repository.root.name} {branch} onto origin/{target}")
    rebased = rebase_and_report(
        repository, target, maps or None, resolution if stopped else None, push
    )
    if rebased.commits:
        pin_maps[root] = rebased.commits


def stopped_rebases(repositories: list[Repository]) -> list[Repository]:
    """The given checkouts and their submodules on branches whose rebase stopped."""
    found: dict[Path, Repository] = {}
    for repository in repositories:
        found |= {
            each.root.resolve(): each
            for each in stopped_rebases([
                submodule for _, submodule in branch_submodules(repository)
            ])
        }
        if current(repository):
            found[repository.root.resolve()] = repository
    return list(found.values())


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument(
        "--repo",
        type=Path,
        action="append",
        help="checkout to rebase (repeatable, in order; default: the current one)",
    )
    parser.add_argument(
        "--base", help="rebase onto this branch instead of the pull request's base"
    )
    parser.add_argument(
        "--continue",
        dest="resume",
        action="store_true",
        help="go on with the files resolved in the folder the rebase printed",
    )
    parser.add_argument(
        "--keep",
        nargs="+",
        action="extend",
        default=[],
        metavar="PATH",
        help="with --continue: accept conflicted files left as they were written",
    )
    parser.add_argument(
        "--add",
        nargs="+",
        action="extend",
        default=[],
        metavar="PATH",
        help="with --continue: put files that had no conflict into the commit",
    )
    parser.add_argument(
        "--abort", action="store_true", help="give up a rebase that stopped"
    )
    parser.add_argument(
        "--no-push",
        action="store_true",
        help="stop before the push; `mise run rebase` pushes, --abort takes it back",
    )
    args = parser.parse_args()
    if args.resume and args.abort:
        parser.error("give either --continue or --abort")
    if (args.keep or args.add) and not args.resume:
        parser.error("--keep and --add go with --continue")
    resolution = (
        Resolution(frozenset(args.keep), frozenset(args.add)) if args.resume else None
    )
    seen: set[Path] = set()
    pin_maps: dict[Path, dict[str, str]] = {}
    try:
        repositories = [
            Repository(Repository.toplevel(repo)) for repo in args.repo or [Path.cwd()]
        ]
        if args.resume or args.abort:
            stopped = stopped_rebases(repositories)
            if not stopped:
                raise Failure("no rebase is waiting")
            if args.abort:
                for repository in stopped:
                    print(f"rebase: {abort_rebase(repository)}")
                return
        for repository in repositories:
            rebase_tree(
                repository, args.base, seen, pin_maps, resolution, not args.no_push
            )
    except (Failure, subprocess.CalledProcessError) as error:
        print(f"rebase: {error}", file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    main()
