"""Keep a shared checkout's branch at origin without disturbing anyone's edits.

    python sync.py [--repo PATH]
    python sync.py --onto main [--repo PATH]
    python sync.py --resolved PATH...
    python sync.py --install-service [--repo PATH] [--interval SECONDS]

When origin is ahead, the branch and working tree move to origin's commit and
the shared index is reset to it. The index of a shared checkout only mirrors
HEAD: commits are built in a private index, so nobody stages here, and an entry
that differs from HEAD is stale. A file someone has edited that origin also
changed is merged three ways with ``git merge-file``: the old commit's version
is the base, the file on disk is ours and origin's version is theirs, so the edit
survives on top of the new commit. Only a file whose merge overlaps, or that is
binary, LFS, added or deleted on one side, keeps its local content untouched;
it is recorded as a sync conflict, reported, and refused by the commit tool
until its owner merges it and runs ``--resolved``.

``--onto main`` rebases a topic branch: after catching up with the branch's
own ``origin`` copy, each commit not on ``origin/main`` is replayed onto it
with ``git merge-tree`` (nothing touches the working tree until every commit
applies), the working tree moves to the result carrying uncommitted edits the
same three-way way, and the branch is pushed with ``--force-with-lease``. A
commit that does not apply cleanly is held for a person with nothing changed
(``rebase_progress``); ``rebase.py`` continues or gives up from there. Commits
of a base that was itself rebased since the topic forked from it are left
behind, found through the base's remote-tracking reflog as ``git rebase`` does.

``--install-service`` installs a macOS launchd agent that runs the sync every
``--interval`` seconds; a run with origin unchanged costs one ``ls-remote``.
"""

import argparse
import fcntl
import json
import os
import plistlib
import subprocess
import sys
import tempfile
from collections.abc import Generator
from contextlib import contextmanager
from dataclasses import dataclass, field
from pathlib import Path
from typing import cast

import rebase_progress
from rebase_progress import Progress, Resolution
from repository import GITLINK, Failure, Repository, blob, entry, hash_blob

CONFLICTS = "fujimod-sync-conflicts.json"
LOCK = "fujimod-sync.lock"


@dataclass
class Result:
    head: str
    merged: list[str] = field(default_factory=list)
    conflicts: list[str] = field(default_factory=list)


@contextmanager
def locked(repository: Repository) -> Generator[None]:
    """Serialize syncs and commits in one checkout."""
    path = Path(repository.root, repository.output("rev-parse", "--git-path", LOCK))
    with path.open("w") as handle:
        fcntl.flock(handle, fcntl.LOCK_EX)
        try:
            yield
        finally:
            fcntl.flock(handle, fcntl.LOCK_UN)


def conflicts_path(repository: Repository) -> Path:
    return Path(
        repository.root, repository.output("rev-parse", "--git-path", CONFLICTS)
    )


def load_conflicts(repository: Repository) -> dict[str, dict[str, str]]:
    path = conflicts_path(repository)
    if not path.exists():
        return {}
    loaded: object = json.loads(path.read_text())
    if not isinstance(loaded, dict):
        raise Failure(f"{path} is not a JSON object")
    return {
        str(name): {str(key): str(value) for key, value in dict(record).items()}
        for name, record in loaded.items()
    }


def save_conflicts(
    repository: Repository, conflicts: dict[str, dict[str, str]]
) -> None:
    path = conflicts_path(repository)
    if conflicts:
        path.write_text(json.dumps(conflicts, indent=2, sort_keys=True) + "\n")
    else:
        path.unlink(missing_ok=True)


def resolve(repository: Repository, paths: list[str]) -> None:
    conflicts = load_conflicts(repository)
    unknown = [path for path in paths if path not in conflicts]
    if unknown:
        raise Failure("not recorded as sync conflicts: " + ", ".join(unknown))
    for path in paths:
        del conflicts[path]
    save_conflicts(repository, conflicts)


NULL_MODE = "000000"


def diff_entries(
    repository: Repository, old_tree: str, new_tree: str
) -> dict[str, tuple[tuple[str, str] | None, tuple[str, str] | None]]:
    """Changed paths between two trees -> ``(old, new)`` ``(mode, object)`` pairs in one git call."""
    raw = repository.git(
        "diff-tree",
        "-r",
        "--raw",
        "--no-renames",
        "--no-abbrev",
        "-z",
        old_tree,
        new_tree,
    ).stdout
    if not raw:
        return {}
    tokens = raw.rstrip("\0").split("\0")
    if len(tokens) % 2:
        raise Failure(
            f"unexpected diff-tree output between {old_tree[:10]} and {new_tree[:10]}"
        )
    out: dict[str, tuple[tuple[str, str] | None, tuple[str, str] | None]] = {}
    for index in range(0, len(tokens), 2):
        meta = tokens[index].lstrip(":").split()
        path = tokens[index + 1]
        old_mode, new_mode, old_oid, new_oid = meta[0], meta[1], meta[2], meta[3]
        old = None if old_mode == NULL_MODE else (old_mode, old_oid)
        new = None if new_mode == NULL_MODE else (new_mode, new_oid)
        out[path] = (old, new)
    return out


def is_text(repository: Repository, path: str, *contents: bytes) -> bool:
    attribute = repository.output("check-attr", "filter", "--", path)
    if attribute.endswith(": lfs"):
        return False
    return all(b"\0" not in content[:8000] for content in contents)


def merge(base: bytes, ours: bytes, theirs: bytes) -> bytes | None:
    """Three-way merge; None when the edits overlap."""
    with tempfile.TemporaryDirectory() as scratch:
        files = []
        for name, content in (("ours", ours), ("base", base), ("theirs", theirs)):
            file = Path(scratch, name)
            file.write_bytes(content)
            files.append(str(file))
        result = subprocess.run(
            ["git", "merge-file", "-p", *files], capture_output=True, check=False
        )
    if result.returncode < 0 or result.returncode > 127:
        raise Failure(f"git merge-file failed: {result.stderr.decode().strip()}")
    return None if result.returncode else result.stdout


def ancestor(repository: Repository, older: str, newer: str) -> bool:
    return (
        repository.git(
            "merge-base", "--is-ancestor", older, newer, check=False
        ).returncode
        == 0
    )


def remote_head(repository: Repository, ref: str) -> str:
    output = repository.output("ls-remote", "origin", ref)
    if not output:
        raise Failure(f"origin has no {ref}")
    return output.split()[0]


def sync(repository: Repository) -> Result:
    with locked(repository):
        return update(repository)


def fetch(repository: Repository, name: str) -> str | None:
    """Origin's commit for branch ``name``, or None when origin has no such branch."""
    fetched = repository.git(
        "fetch",
        "-q",
        "origin",
        f"+refs/heads/{name}:refs/remotes/origin/{name}",
        check=False,
    )
    if fetched.returncode:
        if not repository.output("ls-remote", "origin", f"refs/heads/{name}"):
            return None
        raise Failure(f"git fetch origin {name} failed:\n{fetched.stderr.strip()}")
    return repository.output("rev-parse", f"refs/remotes/origin/{name}")


def update(repository: Repository) -> Result:
    """Bring the branch to origin; the caller holds the sync lock.

    A branch origin does not have yet (a topic not pushed) is left as it is.
    """
    ref = repository.branch()
    name = ref.removeprefix("refs/heads/")
    current = repository.output("rev-parse", "HEAD")
    remote = fetch(repository, name)
    if remote is None:
        return Result(current)
    if remote == current or ancestor(repository, remote, current):
        return Result(current)
    if not ancestor(repository, current, remote):
        progress = rebase_progress.load(repository, name)
        if (
            progress
            and progress.moved_from
            and ancestor(repository, progress.head, current)
        ):
            raise Failure(
                f"{name} was rebased here but not pushed; finish it with `mise run rebase`"
            )
        raise Failure(
            f"local {name} {current[:10]} and origin {remote[:10]} have diverged; "
            "resolve that before syncing"
        )
    return advance(repository, ref, current, remote)


@dataclass
class Rebased:
    head: str
    replayed: int
    pushed: bool
    moved: Result | None = None
    dropped: int = 0
    commits: dict[str, str] = field(default_factory=dict)
    landed: bool = False
    """Origin lacks the branch and its base has every commit: nothing to push."""
    held: bool = False
    """The caller asked not to push."""


def replay(
    repository: Repository,
    progress: Progress,
    commits: list[str],
    resolution: Resolution | None = None,
) -> None:
    """Copy ``commits`` (oldest first) onto ``progress.head`` without touching any checkout.

    A commit whose change the base already has, such as a stacked base's commit
    that landed on main by rebase, is dropped. ``progress`` records each commit's
    copy, so a submodule's superproject can follow its pins. ``resolution`` applies
    to the commit that waits. The next one that does not apply is held with
    ``rebase_progress.hold`` and raises.
    """
    if progress.waiting and resolution is None:
        rebase_progress.write_folder(repository, progress)
        raise Failure(rebase_progress.instructions(repository, progress))
    parents: dict[str, str] = {}
    for commit in commits:
        found = repository.output("rev-list", "--parents", "-n", "1", commit).split()
        if len(found) != 2:
            raise Failure(f"{commit[:10]} is a merge; rebase it by hand")
        parents[commit] = found[1]
    if progress.waiting and resolution is not None:
        rebase_progress.write_folder(repository, progress)
        waiting = progress.waiting
        tree = rebase_progress.resolved_tree(repository, progress, resolution)
        rebase_progress.add_commit(repository, progress, waiting.commit, tree)
        progress.waiting = None
        rebase_progress.save(repository, progress)
        rebase_progress.remove_folder(Path(waiting.folder))
    cache: dict[tuple[str, str], str | None] = {}
    for commit in commits:
        if commit in progress.done:
            continue
        parent = parents[commit]
        pins = moved_pins(repository, commit, parent, cache, progress.pin_maps)
        tree, conflicts, messages = rebase_progress.merge_commit(
            repository, progress.head, commit, parent
        )
        unresolved = []
        for path in conflicts:
            pinned = resolved_pin(repository, progress, commit, parent, path, cache)
            if pinned is None:
                unresolved.append(path)
            else:
                pins[path] = pinned
        tree = tree_with_pins(repository, tree, pins)
        if unresolved:
            rebase_progress.hold(
                repository, progress, commit, tree, unresolved, messages
            )
            raise Failure(rebase_progress.instructions(repository, progress))
        rebase_progress.add_commit(repository, progress, commit, tree)


def patch_id(repository: Repository, commit: str) -> str | None:
    """The stable patch id of one commit, or None when it carries no diff."""
    shown = repository.git(
        "show", "--no-color", "--no-ext-diff", "--format=", commit, check=False
    )
    if shown.returncode or not shown.stdout.strip():
        return None
    shown = shown.stdout
    identified = subprocess.run(
        ["git", "patch-id", "--stable"],
        cwd=repository.root,
        input=shown,
        capture_output=True,
        text=True,
        check=False,
    )
    if identified.returncode or not identified.stdout.strip():
        return None
    return identified.stdout.split()[0]


def rebased_pin(
    submodule: Repository,
    pinned: str,
    cache: dict[tuple[str, str], str | None],
    mapping: dict[str, str] | None = None,
) -> str | None:
    """The submodule commit with ``pinned``'s patch id on its current branch."""
    if mapping is not None and pinned in mapping:
        return mapping[pinned]
    key = (str(submodule.root), pinned)
    if key in cache:
        return cache[key]
    found = None
    if submodule.git("cat-file", "-e", f"{pinned}^{{commit}}", check=False).returncode:
        # A pin from a merged and deleted branch: fetch it to find its twin.
        submodule.git("fetch", "-q", "origin", pinned, check=False)
    if (
        submodule.git("cat-file", "-e", f"{pinned}^{{commit}}", check=False).returncode
        == 0
        and submodule.git(
            "merge-base", "--is-ancestor", pinned, "HEAD", check=False
        ).returncode
        == 0
    ):
        found = pinned
    if found is None:
        wanted = patch_id(submodule, pinned)
        if wanted is not None:
            subject = submodule.output("log", "-1", "--format=%s", pinned)
            candidates = submodule.git(
                "log",
                "--format=%H",
                "--fixed-strings",
                "--grep",
                subject,
                "HEAD",
                check=False,
            ).stdout.split()
            for candidate in candidates:
                if patch_id(submodule, candidate) == wanted:
                    found = candidate
                    break
            if found is None:
                # A replay that resolved a conflict changes the patch id but
                # keeps the subject, author and author time.
                identity = "%an%x00%ae%x00%at%x00%s"
                original = submodule.output("log", "-1", f"--format={identity}", pinned)
                twins = [
                    candidate
                    for candidate in candidates
                    if submodule.output("log", "-1", f"--format={identity}", candidate)
                    == original
                ]
                if len(twins) == 1:
                    found = twins[0]
    cache[key] = found
    return found


def moved_pins(
    repository: Repository,
    commit: str,
    parent: str,
    cache: dict[tuple[str, str], str | None],
    pin_maps: dict[str, dict[str, str]] | None = None,
) -> dict[str, str]:
    """Pins this commit moves to commits no longer on the submodule's branch.

    A submodule checked out on a branch is rebased first; its old commits have
    new twins. A pin the commit moves is rewritten to the twin with the same
    patch id. A detached submodule follows the superproject's pin and is left
    alone.
    """
    targets: dict[str, str] = {}
    for path, (old, new) in diff_entries(repository, parent, commit).items():
        if (
            old is None
            or new is None
            or old[0] != GITLINK
            or new[0] != GITLINK
            or old[1] == new[1]
        ):
            continue
        root = Path(repository.root, path)
        if not Path(root, ".git").exists():
            continue
        submodule = Repository(root)
        if submodule.git("symbolic-ref", "-q", "HEAD", check=False).returncode:
            continue
        target = rebased_pin(submodule, new[1], cache, (pin_maps or {}).get(path))
        if target is None:
            raise Failure(
                f"{commit[:10]} pins {path} at {new[1]}, but no commit on its branch "
                "has the same patch id; rebase the submodule first, then this branch"
            )
        if target != new[1]:
            targets[path] = target
    return targets


def tree_with_pins(repository: Repository, tree: str, pins: dict[str, str]) -> str:
    """``tree`` with submodule gitlinks replaced."""
    return rebase_progress.tree_with(
        repository, tree, {path: (GITLINK, pinned) for path, pinned in pins.items()}
    )


def resolved_pin(
    repository: Repository,
    progress: Progress,
    commit: str,
    parent: str,
    path: str,
    cache: dict[tuple[str, str], str | None],
) -> str | None:
    """The pin a conflicted ``path`` gets without asking, or None when a person decides.

    A pin the commit moves is mapped to the rebased submodule commit with the
    same patch id; a pin it leaves alone keeps the new base's value.
    """
    old = entry(repository, parent, path)
    new = entry(repository, commit, path)
    if old is None or new is None or old[0] != GITLINK or new[0] != GITLINK:
        return None
    if new[1] == old[1]:
        onto = entry(repository, progress.head, path)
        return onto[1] if onto and onto[0] == GITLINK else None
    root = Path(repository.root, path)
    if not Path(root, ".git").exists():
        return None
    return rebased_pin(Repository(root), new[1], cache, progress.pin_maps.get(path))


def start_rebase(
    repository: Repository,
    name: str,
    base: str,
    pin_maps: dict[str, dict[str, str]] | None,
) -> Progress:
    """A rebase of the checked-out branch onto origin's ``base`` as it is now."""
    onto = fetch(repository, base)
    if onto is None:
        raise Failure(f"origin has no {base}")
    current = repository.output("rev-parse", "HEAD")
    # A base rewritten since the topic forked from it (itself rebased)
    # leaves its old commits under the topic. The remote-tracking ref's
    # reflog still names the commit the topic forked from, as
    # `git rebase` finds it; everything up to it belongs to the base.
    fork = repository.git(
        "merge-base",
        "--fork-point",
        f"refs/remotes/origin/{base}",
        current,
        check=False,
    ).stdout.strip()
    return Progress(name, base, onto, fork, current, onto, pin_maps=pin_maps or {})


def rebase(
    repository: Repository,
    base: str | None,
    pin_maps: dict[str, dict[str, str]] | None = None,
    resolution: Resolution | None = None,
    push: bool = True,
) -> Rebased:
    """Rebase the checked-out topic branch onto origin's ``base`` and push it.

    Without ``push`` it stops before the push, as after one that failed: the
    saved progress stays, so the next rebase pushes and an abort takes it back.

    ``pin_maps`` passes each submodule's own rebase mapping (path to old-to-new
    commits) into ``replay`` so its pins follow the replayed commits. A rebase
    that stopped, on a conflict or because its process died, goes on from its
    saved progress and the base commit it started with; ``resolution`` says the
    conflict it waits on is resolved.
    """
    ref = repository.branch()
    name = ref.removeprefix("refs/heads/")
    with locked(repository):
        progress = rebase_progress.load(repository, name)
        if progress is None:
            if resolution is not None:
                raise Failure(f"no rebase of {name} is waiting")
            if base is None:
                raise Failure("name the branch to rebase onto")
            if name == base:
                raise Failure(
                    f"{name} is the base branch; check out a topic branch to rebase"
                )
        elif base not in (None, progress.base):
            raise Failure(
                f"{name} is already being rebased onto {progress.base}; finish that "
                f"with `mise run rebase`, or give it up with `{rebase_progress.ABORT}`"
            )
        current = repository.output("rev-parse", "HEAD")
        if (
            progress
            and progress.moved_from
            and ancestor(repository, progress.head, current)
        ):
            # The branch moved, but the process died before origin had it, and
            # maybe before the index followed.
            repository.reset_index()
            if not push:
                return unpushed(progress, current, None)
            pushed = push_rebased(repository, progress, current)
            return finished(repository, progress, current, pushed, None)
        update(repository)
        pushed_before = fetch(repository, name)
        current = repository.output("rev-parse", "HEAD")
        if progress is None:
            progress = start_rebase(repository, name, cast(str, base), pin_maps)
        else:
            if not ancestor(repository, progress.start, current):
                raise Failure(
                    f"{name} was rewritten since its rebase stopped; give that up with "
                    f"`{rebase_progress.ABORT}`, then rebase again"
                )
            progress.start = current
            for path, commits in (pin_maps or {}).items():
                progress.pin_maps.setdefault(path, {}).update(commits)
        moved = None
        if ancestor(repository, progress.onto, current):
            if progress.waiting:
                raise Failure(
                    f"{name} already has {progress.onto[:10]} of {progress.base}; give "
                    f"the stopped rebase up with `{rebase_progress.ABORT}`"
                )
            progress.head = current
        else:
            replay(
                repository,
                progress,
                commits_to_replay(repository, progress),
                resolution,
            )
            if not progress.moved_from:
                progress.conflicts = load_conflicts(repository)
            progress.moved_from = current
        progress.pushed = pushed_before or ""
        if progress.moved_from:
            rebase_progress.save(repository, progress)
            moved = advance(repository, ref, current, progress.head)
            if not push:
                return unpushed(progress, progress.head, moved)
        elif not push:
            # Already on the base: no move to save, and none to take back.
            return unpushed(progress, progress.head, None)
        pushed = push_rebased(repository, progress, progress.head)
        return finished(repository, progress, progress.head, pushed, moved)


def unpushed(progress: Progress, head: str, moved: Result | None) -> Rebased:
    """A rebase that stopped before its push; its progress stays saved."""
    copies = {old: new for old, new in progress.done.items() if new}
    return Rebased(head, len(copies), False, moved, commits=copies, held=True)


def landed_commits(repository: Repository, progress: Progress) -> set[str]:
    """Topic commits whose patch the base already has under another ID.

    Such as a stacked base merged by rebase. They are dropped before replaying:
    replaying an early commit of a landed series onto its final state conflicts.
    """
    return {
        line.split()[1]
        for line in repository.output(
            "cherry", progress.onto, progress.start
        ).splitlines()
        if line.startswith("- ")
    }


def topic_commits(repository: Repository, progress: Progress) -> list[str]:
    excluded = [f"^{progress.fork}"] if progress.fork else []
    return repository.output(
        "rev-list",
        "--reverse",
        "--topo-order",
        f"{progress.onto}..{progress.start}",
        *excluded,
    ).split()


def commits_to_replay(repository: Repository, progress: Progress) -> list[str]:
    landed = landed_commits(repository, progress)
    return [
        commit for commit in topic_commits(repository, progress) if commit not in landed
    ]


def finished(
    repository: Repository,
    progress: Progress,
    head: str,
    pushed: bool,
    moved: Result | None,
) -> Rebased:
    """Clear the progress of a rebase origin has, and count what it did."""
    rebase_progress.clear(repository, progress)
    copies = {old: new for old, new in progress.done.items() if new}
    dropped = 0
    if progress.moved_from:
        landed = landed_commits(repository, progress)
        dropped = len(progress.done) - len(copies)
        dropped += sum(
            commit in landed for commit in topic_commits(repository, progress)
        )
        if progress.fork:
            dropped += int(
                repository.output(
                    "rev-list", "--count", f"{progress.onto}..{progress.fork}"
                )
            )
    landed = not (pushed or progress.pushed) and ancestor(
        repository, head, progress.onto
    )
    return Rebased(head, len(copies), pushed, moved, dropped, copies, landed)


def push_rebased(repository: Repository, progress: Progress, head: str) -> bool:
    """Push ``head`` over the copy origin had when the branch moved.

    False when origin has it already, or lacks the branch while the base has every
    commit of it: pushing would bring back a merged branch that origin deleted.
    """
    name = progress.branch
    remote = fetch(repository, name) or ""
    if remote == head:
        return False
    if not (remote or progress.pushed) and ancestor(repository, head, progress.onto):
        return False
    if remote != progress.pushed and not (
        remote and ancestor(repository, remote, head)
    ):
        raise Failure(
            f"origin's {name} moved to {remote[:10] or 'nothing'} during the rebase, so "
            f"it was not pushed. `{rebase_progress.ABORT}` puts the branch back; then "
            "rebase again"
        )
    pushed = repository.git(
        "push",
        "-q",
        f"--force-with-lease=refs/heads/{name}:{remote}",
        "origin",
        f"{head}:refs/heads/{name}",
        check=False,
    )
    if pushed.returncode:
        raise Failure(
            f"rebased {name} locally to {head[:10]} but the push failed; once it can "
            "succeed, `mise run rebase` pushes it:\n" + pushed.stderr.strip()
        )
    repository.git("update-ref", f"refs/remotes/origin/{name}", head)
    return True


def abort_rebase(repository: Repository) -> str:
    """Give up the branch's stopped rebase; the branch and edits are as before it.

    Returns what was done. A branch that already moved, but was not pushed,
    moves back, carrying uncommitted edits as every move does.
    """
    ref = repository.branch()
    name = ref.removeprefix("refs/heads/")
    with locked(repository):
        progress = rebase_progress.load(repository, name)
        if progress is None:
            raise Failure(f"no rebase of {name} is waiting")
        done = f"gave up the rebase of {name} onto {progress.base}"
        if progress.moved_from:
            current = repository.output("rev-parse", "HEAD")
            remote = fetch(repository, name)
            if remote and ancestor(repository, progress.head, remote):
                done = f"the rebase of {name} was already pushed; nothing to give up"
            elif current not in (progress.moved_from, progress.head):
                raise Failure(
                    f"{name} has commits on top of the rebase; finish it with "
                    "`mise run rebase`"
                )
            else:
                recorded = load_conflicts(repository).keys()
                # Files may have moved already even when the branch has not.
                if current == progress.moved_from:
                    advance(repository, ref, current, progress.head)
                advance(repository, ref, progress.head, progress.moved_from)
                # Edits are back on the version they were made against.
                save_conflicts(
                    repository,
                    {
                        path: conflict
                        for path, conflict in progress.conflicts.items()
                        if path in recorded
                    },
                )
        rebase_progress.clear(repository, progress)
        return done


def advance(repository: Repository, ref: str, current: str, remote: str) -> Result:
    # Compare files on disk with the current commit, not with stale index entries.
    repository.reset_index()
    entries = diff_entries(repository, current, remote)
    changed = list(entries)
    edited = set(repository.names("diff", "--no-renames", current)).intersection(
        changed
    )
    # Untracked files where origin adds a path.
    present = {
        path
        for path, (old, _new) in entries.items()
        if old is None and Path(repository.root, path).exists()
    }
    conflicts = load_conflicts(repository)
    result = Result(remote)
    clean_present: list[str] = []
    clean_deleted: list[str] = []

    for path, (old, new) in entries.items():
        if GITLINK in (old or ("",))[0] or GITLINK in (new or ("",))[0]:
            follow_pin(repository, path, old, new)
            continue
        if path not in edited and path not in present:
            (clean_present if new else clean_deleted).append(path)
            continue
        if merge_path(repository, path, old, new):
            result.merged.append(path)
        else:
            result.conflicts.append(path)
            conflicts[path] = {
                "base": old[1] if old else "",
                "theirs": new[1] if new else "",
                "commit": remote,
            }

    if clean_present:
        repository.git(
            "checkout",
            remote,
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
            input="\0".join(clean_present) + "\0",
        )
    for path in clean_deleted:
        Path(repository.root, path).unlink(missing_ok=True)
    # Recorded before the branch moves: an unrecorded one could be committed over
    # origin's change if this process died in between.
    save_conflicts(repository, conflicts)
    if repository.git("update-ref", ref, remote, current, check=False).returncode:
        raise Failure(
            f"{ref} moved during sync; files were updated to {remote[:10]} but the "
            "branch was not. Run the sync again."
        )
    repository.reset_index()
    # A recorded conflict whose file now matches the branch needs no merge.
    for path in list(conflicts):
        head = entry(repository, remote, path)
        file = Path(repository.root, path)
        if head and file.is_file() and repository.file_object(path) == head[1]:
            del conflicts[path]
    save_conflicts(repository, conflicts)
    return result


def follow_pin(
    repository: Repository,
    path: str,
    old: tuple[str, str] | None,
    new: tuple[str, str] | None,
) -> None:
    """Move a pinned submodule checkout to origin's pin.

    A submodule on a branch syncs itself. A detached checkout still at the old
    pin, with no edits, follows the new pin; anything else is someone's work and
    stays as it is.
    """
    checkout = Repository(Path(repository.root, path))
    if old is None or new is None or not Path(checkout.root, ".git").exists():
        return
    if checkout.git("symbolic-ref", "-q", "HEAD", check=False).returncode == 0:
        return
    if checkout.output("rev-parse", "HEAD") != old[1] or checkout.output(
        "status", "--porcelain"
    ):
        return
    if checkout.git("cat-file", "-e", f"{new[1]}^{{commit}}", check=False).returncode:
        checkout.git("fetch", "-q", "origin", new[1])
    checkout.git("checkout", "-q", "--detach", new[1])


def follows_superproject(repository: Repository) -> bool:
    """A detached submodule checkout moves with its superproject's pin, not a branch."""
    if repository.git("symbolic-ref", "-q", "HEAD", check=False).returncode == 0:
        return False
    return bool(repository.output("rev-parse", "--show-superproject-working-tree"))


def merge_path(
    repository: Repository,
    path: str,
    old: tuple[str, str] | None,
    new: tuple[str, str] | None,
) -> bool:
    """Merge one locally changed file onto origin's version; False leaves it untouched."""
    file = Path(repository.root, path)
    if old is None or new is None or not file.is_file():
        # Added or deleted on one side: someone has to decide, unless both agree.
        if new is None:
            return not os.path.lexists(file)
        return file.is_file() and repository.file_object(path) == new[1]
    base, theirs = blob(repository, old[1]), blob(repository, new[1])
    ours = file.read_bytes()
    if not is_text(repository, path, base, theirs, ours):
        return repository.file_object(path) == new[1]
    merged = merge(base, ours, theirs)
    if merged is None:
        return False
    if file.read_bytes() != ours:
        return False  # Edited again while merging; leave it for the next sync.
    file.write_bytes(merged)
    os.chmod(file, 0o755 if new[0] == "100755" else 0o644)
    return True


def install_service(repository: Repository, interval: int) -> Path:
    digest = hash_blob(repository, str(repository.root).encode())[:12]
    label = f"dev.fujimod.git-sync.{repository.root.name}.{digest}"
    plist = Path.home() / "Library/LaunchAgents" / f"{label}.plist"
    logs = Path.home() / "Library/Logs" / f"{label}.log"
    plist.parent.mkdir(parents=True, exist_ok=True)
    plist.write_bytes(
        plistlib.dumps({
            "Label": label,
            "ProgramArguments": [
                sys.executable,
                str(Path(__file__).resolve()),
                "--repo",
                str(repository.root),
                "--quiet",
            ],
            "StartInterval": interval,
            "RunAtLoad": True,
            "StandardOutPath": str(logs),
            "StandardErrorPath": str(logs),
            "EnvironmentVariables": {"PATH": os.environ.get("PATH", "/usr/bin:/bin")},
        })
    )
    domain = f"gui/{os.getuid()}"
    subprocess.run(
        ["launchctl", "bootout", domain, str(plist)], capture_output=True, check=False
    )
    subprocess.run(["launchctl", "bootstrap", domain, str(plist)], check=True)
    return plist


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument(
        "--repo",
        type=Path,
        action="append",
        help="checkout to sync (repeatable, in order; default: the current one)",
    )
    parser.add_argument("--resolved", nargs="+", metavar="PATH")
    parser.add_argument(
        "--onto", metavar="BRANCH", help="rebase the topic branch onto origin's BRANCH"
    )
    parser.add_argument("--install-service", action="store_true")
    parser.add_argument("--interval", type=int, default=30)
    parser.add_argument(
        "--quiet", action="store_true", help="print only when something changed"
    )
    args = parser.parse_args()
    if (args.resolved or args.install_service) and len(args.repo or []) > 1:
        parser.error("--resolved and --install-service take one --repo")
    for repo in args.repo or [Path.cwd()]:
        run(args, repo)


def run(args: argparse.Namespace, repo: Path) -> None:
    try:
        repository = Repository(Repository.toplevel(repo))
        repository.clear_stale_index_lock()
        if args.resolved:
            resolve(repository, args.resolved)
            return
        if args.install_service:
            print(f"installed {install_service(repository, args.interval)}")
            return
        if follows_superproject(repository):
            if not args.quiet:
                print("sync: detached submodule; the superproject's sync moves its pin")
            return
        if args.onto:
            rebase_and_report(repository, args.onto)
            return
        ref = repository.branch()
        if args.quiet and remote_head(repository, ref) == repository.output(
            "rev-parse", "HEAD"
        ):
            return
        result = sync(repository)
    except (Failure, subprocess.CalledProcessError) as error:
        print(f"sync: {error}", file=sys.stderr)
        sys.exit(1)
    if result.merged or result.conflicts or not args.quiet:
        print(f"sync: at {result.head[:10]}")
    report(result)


def rebase_and_report(
    repository: Repository,
    base: str,
    pin_maps: dict[str, dict[str, str]] | None = None,
    resolution: Resolution | None = None,
    push: bool = True,
) -> Rebased:
    rebased = rebase(repository, base, pin_maps, resolution, push)
    report(rebased.moved)
    if rebased.replayed or rebased.dropped:
        dropped = (
            f", dropped {rebased.dropped} it already has" if rebased.dropped else ""
        )
        print(f"sync: replayed {rebased.replayed} commits onto origin/{base}{dropped}")
    if rebased.pushed:
        outcome = "pushed"
    elif rebased.held:
        outcome = "not pushed; `mise run rebase` pushes it"
    elif rebased.landed:
        outcome = f"origin/{base} has all its commits, so it was not pushed"
    else:
        outcome = "origin already has it"
    print(f"sync: at {rebased.head[:10]}; {outcome}")
    return rebased


def report(result: Result | None) -> None:
    if result is None:
        return
    for path in result.merged:
        print(f"  merged local edits onto origin: {path}")
    for path in result.conflicts:
        print(f"  CONFLICT, local content kept, merge by hand then --resolved: {path}")


if __name__ == "__main__":
    main()
