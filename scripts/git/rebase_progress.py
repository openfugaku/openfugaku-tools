"""The saved progress of a rebase, and the files of a commit that waits to be resolved.

A rebase replays commits as Git objects, so a commit that does not apply leaves
the branch, index and working tree alone. What was replayed so far is saved
under the branch's name in the common Git directory
(``fujimod-rebase/<branch>.json``), so any checkout of the branch can go on
with it after a crash or in a later session. ``refs/fujimod-rebase/<branch>``
keeps the replayed commits and the half-merged tree from ``git gc``.

The conflicted files are written to ``.rebase/<commit>-onto-<head>/`` in the
checkout, which ignores itself. ``files/`` holds what the commit will contain,
with conflict markers where text overlaps; ``versions/`` holds each file before
the commit, as the commit made it, and on the new base. A submodule pin is a
text file holding the pinned commit.

The progress is saved before anything it describes happens and cleared only once
origin has the result. A process that dies in between is finished by running the
rebase again.
"""

import json
import os
import re
import shutil
import tempfile
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import cast

from repository import GITLINK, Entry, Failure, Repository, blob, entry, hash_blob

PROGRESS = "fujimod-rebase"
FOLDER = ".rebase"
SYMLINK = "120000"
EXECUTABLE = "100755"
REGULAR = "100644"
CONTINUE = "mise run rebase -- --continue"
ABORT = "mise run rebase -- --abort"


@dataclass(frozen=True)
class Resolution:
    """What ``--continue`` was told about the files a person resolved."""

    keep: frozenset[str] = frozenset()
    add: frozenset[str] = frozenset()


@dataclass
class Waiting:
    """One commit that did not apply, and the folder its files are resolved in."""

    commit: str
    folder: str
    tree: str
    paths: list[str]
    messages: list[str]


@dataclass
class Progress:
    branch: str
    base: str
    onto: str
    fork: str
    # The branch commit the replayed commits were read from.
    start: str
    # The last replayed commit, or ``onto`` before the first.
    head: str
    # Old commit to its replayed one; empty when the base already had its change.
    done: dict[str, str] = field(default_factory=dict)
    pin_maps: dict[str, dict[str, str]] = field(default_factory=dict)
    waiting: Waiting | None = None
    # Set just before the branch moves to ``head``: where it was, and origin's copy.
    moved_from: str = ""
    pushed: str = ""
    # The checkout's sync conflicts at that moment, for giving the move up.
    conflicts: dict[str, dict[str, str]] = field(default_factory=dict)


def progress_path(repository: Repository, branch: str) -> Path:
    common = repository.output(
        "rev-parse", "--path-format=absolute", "--git-common-dir"
    )
    return Path(common, PROGRESS, f"{branch}.json")


def progress_ref(branch: str) -> str:
    return f"refs/{PROGRESS}/{branch}"


def load(repository: Repository, branch: str) -> Progress | None:
    path = progress_path(repository, branch)
    try:
        loaded = cast(dict[str, object], json.loads(path.read_text()))
    except FileNotFoundError:
        return None
    waiting = loaded.pop("waiting")
    progress = Progress(**loaded)  # ty: ignore[invalid-argument-type]
    if waiting is not None:
        progress.waiting = Waiting(**cast(dict[str, object], waiting))  # ty: ignore[invalid-argument-type]
    return progress


def current(repository: Repository) -> Progress | None:
    """The saved progress of the checked-out branch; None when detached or not rebasing."""
    ref = repository.git("symbolic-ref", "-q", "HEAD", check=False).stdout.strip()
    return load(repository, ref.removeprefix("refs/heads/")) if ref else None


def save(repository: Repository, progress: Progress) -> None:
    kept = progress.head
    if progress.waiting:
        kept = repository.git(
            "commit-tree", progress.waiting.tree, "-p", kept, input="Unresolved\n"
        ).stdout.strip()
    repository.git("update-ref", progress_ref(progress.branch), kept)
    path = progress_path(repository, progress.branch)
    path.parent.mkdir(parents=True, exist_ok=True)
    partial = path.with_name(f"{path.name}.{os.getpid()}")
    partial.write_text(json.dumps(asdict(progress), indent=2) + "\n")
    partial.replace(path)


def clear(repository: Repository, progress: Progress) -> None:
    if progress.waiting:
        remove_folder(Path(progress.waiting.folder))
    progress_path(repository, progress.branch).unlink(missing_ok=True)
    repository.git("update-ref", "-d", progress_ref(progress.branch))


def remove_folder(folder: Path) -> None:
    shutil.rmtree(folder, ignore_errors=True)
    parent = folder.parent
    for unfinished in parent.glob("building-*"):
        shutil.rmtree(unfinished, ignore_errors=True)
    if parent.name == FOLDER and [file.name for file in parent.glob("*")] in (
        [],
        [".gitignore"],
    ):
        shutil.rmtree(parent, ignore_errors=True)


def tree_with(
    repository: Repository, tree: str, changes: dict[str, Entry | None]
) -> str:
    """``tree`` with entries replaced, or removed where None, in a private index."""
    if not changes:
        return tree
    lines = [f"0 {'0' * len(tree)}\t{path}" for path in changes]
    lines += [f"{new[0]} {new[1]}\t{path}" for path, new in changes.items() if new]
    with tempfile.TemporaryDirectory(prefix="fujimod-rebase-index-") as scratch:
        env = dict(os.environ, GIT_INDEX_FILE=str(Path(scratch, "index")))
        repository.git("read-tree", tree, env=env)
        repository.git(
            "update-index", "-z", "--index-info", env=env, input="\0".join(lines) + "\0"
        )
        return repository.git("write-tree", env=env).stdout.strip()


def hold(
    repository: Repository,
    progress: Progress,
    commit: str,
    tree: str,
    paths: list[str],
    messages: list[str],
) -> None:
    """Save ``commit`` as waiting for a person and write its conflicted files."""
    name = f"{commit[:10]}-onto-{progress.head[:10]}"
    folder = Path(repository.root, FOLDER, name)
    copies = 1
    while folder.exists():
        # Someone's files from an earlier attempt; never write over them.
        copies += 1
        folder = folder.with_name(f"{name}-{copies}")
    progress.waiting = Waiting(commit, str(folder), tree, paths, messages)
    save(repository, progress)
    write_folder(repository, progress)


def write_folder(repository: Repository, progress: Progress) -> None:
    """Have the waiting commit's folder in this checkout, complete or not at all.

    One that is here is left alone. One in the checkout that had the branch
    before moves here with the files resolved so far.
    """
    waiting = progress.waiting
    if waiting is None:
        return
    before = Path(waiting.folder)
    folder = Path(repository.root, FOLDER, before.name)
    if folder.exists():
        if before != folder:
            # The checkout was moved, or a move of the folder died before it was saved.
            waiting.folder = str(folder)
            save(repository, progress)
        return
    folder.parent.mkdir(exist_ok=True)
    Path(folder.parent, ".gitignore").write_text("*\n")
    building = Path(tempfile.mkdtemp(prefix="building-", dir=folder.parent))
    if before.is_dir():
        shutil.copytree(before, building, symlinks=True, dirs_exist_ok=True)
        building.rename(folder)
        waiting.folder = str(folder)
        save(repository, progress)
        remove_folder(before)
        return
    sides = {
        "before": f"{waiting.commit}^",
        "commit": waiting.commit,
        "new-base": progress.head,
    }
    for side, revision in sides.items():
        for path in waiting.paths:
            write_entry(
                repository,
                building / "versions" / side / path,
                entry(repository, revision, path),
            )
    (building / "files").mkdir()
    for path in waiting.paths:
        if is_pin(repository, progress, path):
            (building / "files" / path).parent.mkdir(parents=True, exist_ok=True)
            (building / "files" / path).write_text(
                pin_conflict(repository, progress, path)
            )
        else:
            write_entry(
                repository,
                building / "files" / path,
                entry(repository, waiting.tree, path),
            )
    building.rename(folder)
    if waiting.folder != str(folder):
        waiting.folder = str(folder)
        save(repository, progress)


def write_entry(repository: Repository, file: Path, found: Entry | None) -> None:
    if found is None:
        return
    mode, obj = found
    file.parent.mkdir(parents=True, exist_ok=True)
    if mode == GITLINK:
        file.write_text(f"{obj}\n")
    elif mode == SYMLINK:
        file.symlink_to(os.fsdecode(blob(repository, obj)))
    else:
        file.write_bytes(blob(repository, obj))
        file.chmod(0o755 if mode == EXECUTABLE else 0o644)


def is_pin(repository: Repository, progress: Progress, path: str) -> bool:
    waiting = progress.waiting
    return waiting is not None and any(
        found is not None and found[0] == GITLINK
        for found in (
            entry(repository, revision, path)
            for revision in (progress.head, waiting.commit)
        )
    )


def pin_conflict(repository: Repository, progress: Progress, path: str) -> str:
    waiting = cast(Waiting, progress.waiting)
    ours = entry(repository, progress.head, path)
    theirs = entry(repository, waiting.commit, path)
    return (
        f"<<<<<<< {progress.head}\n"
        + (f"{ours[1]}\n" if ours else "")
        + "=======\n"
        + (f"{theirs[1]}\n" if theirs else "")
        + f">>>>>>> {waiting.commit}\n"
    )


def has_markers(content: bytes, progress: Progress, sides: list[bytes]) -> bool:
    """Whether conflict markers this merge wrote are still in ``content``."""
    waiting = cast(Waiting, progress.waiting)
    labels = (
        rb"^(<{7,} "
        + progress.head.encode()
        + rb"|>{7,} "
        + waiting.commit.encode()
        + rb")"
    )
    if re.search(labels, content, re.MULTILINE):
        return True
    # A bare separator counts only when no version of the file has such a line.
    separator = re.compile(rb"^(={7}|\|{7}.*)\r?$", re.MULTILINE)
    return bool(separator.search(content)) and not any(map(separator.search, sides))


def folder_files(folder: Path) -> dict[str, Path]:
    found = {}
    for root, directories, names in os.walk(folder):
        links = [name for name in directories if Path(root, name).is_symlink()]
        for name in names + links:
            file = Path(root, name)
            found[file.relative_to(folder).as_posix()] = file
    return found


def store(repository: Repository, path: str, file: Path) -> Entry:
    """Save a resolved file as ``path`` would be committed, filters included."""
    if file.is_symlink():
        return SYMLINK, hash_blob(repository, os.fsencode(file.readlink()))
    obj = repository.output("hash-object", "-w", f"--path={path}", "--", str(file))
    return (EXECUTABLE if os.access(file, os.X_OK) else REGULAR), obj


def read_pin(repository: Repository, path: str, file: Path) -> Entry:
    pinned = file.read_text().strip()
    if not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", pinned):
        raise Failure(f"{path}: leave only the full ID of the commit to pin")
    root = Path(repository.root, path)
    if Path(root, ".git").exists():
        submodule = Repository(root)
        exists = ("cat-file", "-e", f"{pinned}^{{commit}}")
        if submodule.git(*exists, check=False).returncode:
            submodule.git("fetch", "-q", "origin", pinned, check=False)
            if submodule.git(*exists, check=False).returncode:
                raise Failure(f"{path}: neither it nor its origin has commit {pinned}")
    return GITLINK, pinned


def resolved_tree(
    repository: Repository, progress: Progress, resolution: Resolution
) -> str:
    """The waiting commit's tree with the files a person left in its folder."""
    waiting = cast(Waiting, progress.waiting)
    files = folder_files(Path(waiting.folder, "files"))
    problems = [
        f"{path}: not a conflicted file, so --keep does not apply"
        for path in sorted(resolution.keep.difference(waiting.paths))
    ]
    problems += [
        f"{path}: --add names a file that is not in {waiting.folder}/files"
        for path in sorted(resolution.add.difference(files))
    ]
    problems += [
        f"{path}: not a conflicted file; pass --add {path} to put it in the commit"
        for path in sorted(files.keys() - set(waiting.paths) - resolution.add)
    ]
    changes: dict[str, Entry | None] = {}
    for path in waiting.paths:
        file = files.get(path)
        if file is None:
            changes[path] = None
            continue
        merged = entry(repository, waiting.tree, path)
        pin = is_pin(repository, progress, path)
        if not file.is_symlink():
            sides = [
                blob(repository, found[1])
                for found in (
                    entry(repository, revision, path)
                    for revision in (progress.head, waiting.commit)
                )
                if found and found[0] != GITLINK
            ]
            if has_markers(file.read_bytes(), progress, sides):
                problems.append(f"{path}: still has conflict markers")
                continue
        try:
            changes[path] = (read_pin if pin else store)(repository, path, file)
        except Failure as error:
            problems.append(str(error))
            continue
        if not pin and changes[path] == merged and path not in resolution.keep:
            problems.append(
                f"{path}: unchanged; edit or delete it, or accept it with --keep {path}"
            )
    if problems:
        raise Failure(
            f"{waiting.folder}/files is not resolved; nothing was changed:\n"
            + "\n".join(f"  {problem}" for problem in problems)
        )
    for path in resolution.add.difference(waiting.paths):
        changes[path] = store(repository, path, files[path])
    return tree_with(repository, waiting.tree, changes)


def instructions(repository: Repository, progress: Progress) -> str:
    """What a person has to do about the waiting commit."""
    waiting = cast(Waiting, progress.waiting)
    subject = repository.output("log", "-1", "--format=%s", waiting.commit)
    return "\n".join([
        f"{waiting.commit[:10]} {subject!r} does not apply onto origin/{progress.base} "
        f"{progress.onto[:10]}; the branch and the checkout's files were not changed.",
        *(f"  {message}" for message in waiting.messages),
        f"Resolve the files in {waiting.folder}/files",
        "  (delete one to delete it in the commit; ../versions has each side), then run",
        f"    {CONTINUE}",
        f"or give up the rebase with {ABORT}",
    ])


def add_commit(
    repository: Repository, progress: Progress, commit: str, tree: str
) -> None:
    """Record ``commit`` as replayed with ``tree``, or dropped when that changes nothing."""
    if tree == repository.output("rev-parse", f"{progress.head}^{{tree}}"):
        progress.done[commit] = ""
        return
    fields = repository.output(
        "log", "-1", "--format=%an%x00%ae%x00%ad", "--date=raw", commit
    ).split("\0")
    env = dict(
        os.environ,
        GIT_AUTHOR_NAME=fields[0],
        GIT_AUTHOR_EMAIL=fields[1],
        GIT_AUTHOR_DATE=fields[2],
    )
    message = repository.git("log", "-1", "--format=%B", commit).stdout
    progress.head = repository.git(
        "commit-tree", tree, "-p", progress.head, env=env, input=message
    ).stdout.strip()
    progress.done[commit] = progress.head


def merge_commit(
    repository: Repository, head: str, commit: str, parent: str
) -> tuple[str, list[str], list[str]]:
    """Merge ``commit``'s change into ``head``: the tree, conflicted paths and messages."""
    merged = repository.git(
        "merge-tree",
        "--write-tree",
        "-z",
        f"--merge-base={parent}",
        head,
        commit,
        check=False,
    )
    tokens = merged.stdout.split("\0")
    if merged.returncode not in (0, 1) or not tokens[0]:
        raise Failure(f"git merge-tree failed on {commit[:10]}:\n{merged.stderr}")
    if merged.returncode == 0:
        return tokens[0], [], []
    # <tree>, then "<mode> <object> <stage>\t<path>" entries, an empty token, and
    # messages as <path count> <paths...> <kind> <text>.
    index = 1
    paths: list[str] = []
    while index < len(tokens) and tokens[index]:
        path = tokens[index].split("\t", 1)[1]
        if path not in paths:
            paths.append(path)
        index += 1
    index += 1
    messages = []
    while index < len(tokens) and tokens[index]:
        index += int(tokens[index]) + 1
        if tokens[index].startswith("CONFLICT"):
            messages.append(tokens[index + 1].strip())
        index += 2
    return tokens[0], paths, messages
