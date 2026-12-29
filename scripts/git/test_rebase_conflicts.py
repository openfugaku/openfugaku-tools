"""Conflicts a rebase holds for a person, and rebases whose process died."""

import json
import shutil
import subprocess
import sys
from collections.abc import Callable
from pathlib import Path

import pytest
import rebase_progress
import sync
from commit import Repository as Committer
from rebase_progress import Resolution
from repository import Failure, Repository

TOPIC = "someone/topic"
EDIT = "ONE\ntwo\nthree\nfour\nfive\n"


@pytest.fixture(autouse=True)
def git_identity(monkeypatch: pytest.MonkeyPatch) -> None:
    for role in ("AUTHOR", "COMMITTER"):
        monkeypatch.setenv(f"GIT_{role}_NAME", "Test")
        monkeypatch.setenv(f"GIT_{role}_EMAIL", "test@example.invalid")


def git(*arguments: str, cwd: Path) -> str:
    return subprocess.run(
        ["git", *arguments], cwd=cwd, check=True, capture_output=True, text=True
    ).stdout.strip()


def commit(checkout: Path, files: dict[str, str | bytes | None], message: str) -> str:
    for name, content in files.items():
        file = checkout / name
        file.parent.mkdir(parents=True, exist_ok=True)
        if content is None:
            file.unlink()
        elif isinstance(content, bytes):
            file.write_bytes(content)
        else:
            file.write_text(content)
        git("add", "-A", "--", name, cwd=checkout)
    git("commit", "-qm", message, cwd=checkout)
    return git("rev-parse", "HEAD", cwd=checkout)


def wiring(*names: str) -> str:
    """A list two topics extend at the same place."""
    entries = ["aspect", *names, "zoom"]
    return json.dumps({name: {"at": name} for name in entries}, indent=2) + "\n"


@pytest.fixture
def repos(tmp_path: Path) -> tuple[Path, Path, Path]:
    """A remote, a shared checkout on a topic, and another machine on main."""
    remote = tmp_path / "remote.git"
    git("init", "-q", "--bare", "-b", "main", str(remote), cwd=tmp_path)
    other = tmp_path / "other"
    git("clone", "-q", str(remote), str(other), cwd=tmp_path)
    commit(
        other,
        {
            "a.txt": "one\ntwo\nthree\nfour\nfive\n",
            "gone.txt": "gone\n",
            "image.bin": b"\0base",
            "wiring/first.json": wiring(),
            "wiring/second.json": wiring(),
        },
        "base",
    )
    git("push", "-q", "origin", "main", cwd=other)
    shared = tmp_path / "shared"
    git("clone", "-q", str(remote), str(shared), cwd=tmp_path)
    git("switch", "-q", "-c", TOPIC, cwd=shared)
    return remote, shared, other


def land(other: Path, files: dict[str, str | bytes | None], message: str) -> str:
    head = commit(other, files, message)
    git("push", "-q", "origin", "main", cwd=other)
    return head


def both_add_wiring(shared: Path, other: Path) -> str:
    """Both sides add an entry at the same place in two files; origin's main."""
    commit(
        shared,
        {
            "wiring/first.json": wiring("crop"),
            "wiring/second.json": wiring("crop"),
            "topic.txt": "topic\n",
        },
        "Add crop",
    )
    git("push", "-q", "origin", TOPIC, cwd=shared)
    return land(
        other,
        {
            "wiring/first.json": wiring("grain"),
            "wiring/second.json": wiring("grain"),
            "a.txt": "one\ntwo\nthree\nfour\nFIVE\n",
            "gone.txt": None,
            "new.txt": "new\n",
        },
        "Add grain",
    )


def stop(checkout: Path, base: str | None = "main") -> Path:
    """Rebase into a conflict; the folder its files are resolved in."""
    with pytest.raises(Failure, match="does not apply"):
        sync.rebase(Repository(checkout), base)
    return held(checkout)


def held(checkout: Path) -> Path:
    progress = rebase_progress.current(Repository(checkout))
    assert progress and progress.waiting
    return Path(progress.waiting.folder, "files")


def resolve_wiring(files: Path) -> None:
    for name in ("first", "second"):
        (files / f"wiring/{name}.json").write_text(wiring("crop", "grain"))


def resume(checkout: Path, keep: str = "", add: str = "") -> sync.Rebased:
    return sync.rebase(
        Repository(checkout),
        None,
        resolution=Resolution(frozenset(keep.split()), frozenset(add.split())),
    )


def assert_nothing_waits(checkout: Path) -> None:
    assert rebase_progress.current(Repository(checkout)) is None
    assert not (checkout / rebase_progress.FOLDER).exists()
    assert git("for-each-ref", "refs/fujimod-rebase", cwd=checkout) == ""


def test_entries_both_sides_added_are_resolved_beside_other_peoples_edits(
    repos: tuple[Path, Path, Path],
) -> None:
    remote, shared, other = repos
    main = both_add_wiring(shared, other)
    before = git("rev-parse", "HEAD", cwd=shared)
    (shared / "a.txt").write_text(EDIT)
    (shared / "notes.txt").write_text("untracked\n")
    files = stop(shared)

    # The branch, its files and origin are as they were; the folder ignores itself.
    assert git("rev-parse", "HEAD", cwd=shared) == before
    assert git("rev-parse", TOPIC, cwd=remote) == before
    assert (shared / "wiring/first.json").read_text() == wiring("crop")
    assert git("status", "--porcelain", cwd=shared).splitlines() == [
        "M a.txt",
        "?? notes.txt",
    ]
    assert sorted(rebase_progress.folder_files(files)) == [
        "wiring/first.json",
        "wiring/second.json",
    ]
    assert "<<<<<<<" in (files / "wiring/first.json").read_text()
    versions = files.parent / "versions"
    for side, expected in {
        "before": wiring(),
        "commit": wiring("crop"),
        "new-base": wiring("grain"),
    }.items():
        assert (versions / side / "wiring/first.json").read_text() == expected

    resolve_wiring(files)
    # Someone starts another edit while the conflict waits.
    (shared / "topic.txt").write_text("topic\nmore\n")
    rebased = resume(shared)

    assert rebased.pushed and rebased.replayed == 1
    assert git("rev-parse", "HEAD^", cwd=shared) == main
    assert git("rev-parse", TOPIC, cwd=remote) == rebased.head
    assert git("log", "-1", "--format=%s", cwd=shared) == "Add crop"
    for name in ("first", "second"):
        content = (shared / f"wiring/{name}.json").read_text()
        assert content == wiring("crop", "grain")
    assert (shared / "a.txt").read_text() == "ONE\ntwo\nthree\nfour\nFIVE\n"
    assert (shared / "topic.txt").read_text() == "topic\nmore\n"
    assert (shared / "notes.txt").read_text() == "untracked\n"
    assert not (shared / "gone.txt").exists()
    assert git("status", "--porcelain", cwd=shared).splitlines() == [
        "M a.txt",
        " M topic.txt",
        "?? notes.txt",
    ]
    assert_nothing_waits(shared)


def test_each_conflict_waits_in_turn_against_the_base_it_started_with(
    repos: tuple[Path, Path, Path],
) -> None:
    _, shared, other = repos
    main = both_add_wiring(shared, other)
    commit(shared, {"a.txt": "one\ntwo\nthree\nfour\ntopic\n"}, "Edit a")
    first = stop(shared)
    # Main moves on; the resolution is for the main the rebase started with.
    land(other, {"wiring/first.json": wiring("sepia")}, "Add sepia")
    resolve_wiring(first)
    with pytest.raises(Failure, match="'Edit a' does not apply"):
        resume(shared)
    second = held(shared)
    assert not first.exists()
    assert list(rebase_progress.folder_files(second)) == ["a.txt"]
    # Someone commits to the topic meanwhile; that commit is replayed too.
    commit(shared, {"later.txt": "later\n"}, "Later")
    (second / "a.txt").write_text("one\ntwo\nthree\nfour\nboth\n")
    rebased = resume(shared)
    assert rebased.replayed == 3
    assert git("rev-parse", "HEAD~3", cwd=shared) == main
    assert (shared / "wiring/first.json").read_text() == wiring("crop", "grain")
    assert (shared / "a.txt").read_text() == "one\ntwo\nthree\nfour\nboth\n"
    assert (shared / "later.txt").read_text() == "later\n"
    assert_nothing_waits(shared)


def test_unresolved_files_are_refused_and_keep_what_was_done(
    repos: tuple[Path, Path, Path],
) -> None:
    _, shared, other = repos
    both_add_wiring(shared, other)
    files = stop(shared)
    (files / "wiring/first.json").write_text(wiring("crop", "grain"))
    (files / "wiring/second.json.orig").write_text("an editor's backup\n")
    with pytest.raises(Failure) as refused:
        resume(shared)
    assert "wiring/second.json: still has conflict markers" in str(refused.value)
    assert "pass --add wiring/second.json.orig" in str(refused.value)
    assert "first.json" not in str(refused.value)
    # Asking again without --continue says what is waiting and writes nothing.
    assert stop(shared) == files
    assert (files / "wiring/first.json").read_text() == wiring("crop", "grain")
    # Only a separator is left of the markers.
    (files / "wiring/second.json").write_text("{}\n=======\n")
    with pytest.raises(Failure, match="second.json: still has conflict markers"):
        resume(shared)


def test_files_without_markers_need_a_decision(
    repos: tuple[Path, Path, Path],
) -> None:
    _, shared, other = repos
    commit(
        shared,
        {"image.bin": b"\0topic", "gone.txt": "kept\n", "a.txt": "topic\n"},
        "Change all",
    )
    land(other, {"image.bin": b"\0main", "gone.txt": None, "a.txt": None}, "Main")
    files = stop(shared)
    with pytest.raises(Failure) as refused:
        resume(shared)
    for name in ("image.bin", "gone.txt", "a.txt"):
        assert f"{name}: unchanged" in str(refused.value)
    with pytest.raises(Failure, match="topic.txt: not a conflicted file"):
        resume(shared, keep="topic.txt")
    (files / "image.bin").write_bytes(
        (files.parent / "versions/commit/image.bin").read_bytes()
    )
    (files / "a.txt").unlink()
    (files / "extra.txt").write_text("needed by the resolution\n")
    resume(shared, keep="gone.txt", add="extra.txt")
    assert (shared / "image.bin").read_bytes() == b"\0topic"
    assert (shared / "gone.txt").read_text() == "kept\n"
    assert not (shared / "a.txt").exists()
    assert (shared / "extra.txt").read_text() == "needed by the resolution\n"
    assert git("status", "--porcelain", cwd=shared) == ""


def test_abort_leaves_the_branch_and_edits_and_the_next_rebase_starts_over(
    repos: tuple[Path, Path, Path],
) -> None:
    remote, shared, other = repos
    both_add_wiring(shared, other)
    before = git("rev-parse", "HEAD", cwd=shared)
    (shared / "a.txt").write_text(EDIT)
    stop(shared)
    sync.abort_rebase(Repository(shared))
    assert git("rev-parse", "HEAD", cwd=shared) == before
    assert git("rev-parse", TOPIC, cwd=remote) == before
    assert (shared / "a.txt").read_text() == EDIT
    assert git("status", "--porcelain", cwd=shared) == "M a.txt"
    assert_nothing_waits(shared)
    with pytest.raises(Failure, match="no rebase"):
        resume(shared)
    with pytest.raises(Failure, match="no rebase"):
        sync.abort_rebase(Repository(shared))
    main = land(other, {"later.txt": "later\n"}, "Later")
    resolve_wiring(stop(shared))
    resume(shared)
    assert git("rev-parse", "HEAD^", cwd=shared) == main


class Died(BaseException):
    """The process was killed."""


CHANGES = {"update-ref", "checkout", "reset", "push"}


def dying(
    monkeypatch: pytest.MonkeyPatch, step: int, after: bool, run: Callable[[], object]
) -> bool:
    """Run ``run``, killed around its ``step``-th change through Git; whether it was."""
    original = Repository.git
    count = 0

    def patched(
        self: Repository,
        *arguments: str,
        env: dict[str, str] | None = None,
        input: str | None = None,
        check: bool = True,
    ) -> subprocess.CompletedProcess[str]:
        nonlocal count
        dies = False
        if arguments[0] in CHANGES:
            dies = count == step
            count += 1
        if dies and not after:
            raise Died
        result = original(self, *arguments, env=env, input=input, check=check)
        if dies:
            raise Died
        return result

    with monkeypatch.context() as patch:
        patch.setattr(Repository, "git", patched)
        try:
            run()
        except Died:
            return True
    return False


@pytest.mark.parametrize("after", [False, True])
def test_a_continue_killed_at_any_change_is_finished_by_the_next_run(
    tmp_path: Path,
    repos: tuple[Path, Path, Path],
    monkeypatch: pytest.MonkeyPatch,
    after: bool,
) -> None:
    _, shared, other = repos
    main = both_add_wiring(shared, other)
    (shared / "a.txt").write_text(EDIT)
    resolve_wiring(stop(shared))
    step = 0
    while True:
        # A fresh copy of the repositories for each place to die.
        trial = tmp_path / f"trial-{step}"
        for name in ("remote.git", "shared"):
            shutil.copytree(tmp_path / name, trial / name, symlinks=True)
        checkout = trial / "shared"
        git("remote", "set-url", "origin", str(trial / "remote.git"), cwd=checkout)
        died = dying(monkeypatch, step, after, lambda at=checkout: resume(at))
        if died:
            assert "ONE\n" in (checkout / "a.txt").read_text()
            progress = rebase_progress.current(Repository(checkout))
            if progress and progress.waiting:
                resume(checkout)
            elif progress:
                sync.rebase(Repository(checkout), None)
        head = git("rev-parse", "HEAD", cwd=checkout)
        assert git("rev-parse", "HEAD^", cwd=checkout) == main
        assert git("rev-parse", TOPIC, cwd=trial / "remote.git") == head
        assert git("show", "HEAD:wiring/first.json", cwd=checkout) == (
            wiring("crop", "grain").strip()
        )
        assert (checkout / "a.txt").read_text() == "ONE\ntwo\nthree\nfour\nFIVE\n"
        assert git("status", "--porcelain", cwd=checkout) == "M a.txt"
        assert sync.load_conflicts(Repository(checkout)) == {}
        assert rebase_progress.current(Repository(checkout)) is None
        if not died:
            break
        step += 1
    assert step >= 8


def refuse_pushes(remote: Path, refuse: bool) -> None:
    hook = remote / "hooks" / "pre-receive"
    hook.parent.mkdir(exist_ok=True)
    hook.write_text("#!/bin/sh\nexit 1\n" if refuse else "#!/bin/sh\n")
    hook.chmod(0o755)


@pytest.mark.parametrize("give_up", [False, True])
def test_a_rebase_that_could_not_push_is_pushed_later_or_taken_back(
    repos: tuple[Path, Path, Path], give_up: bool
) -> None:
    remote, shared, other = repos
    commit(shared, {"topic.txt": "topic\n"}, "Topic")
    git("push", "-q", "origin", TOPIC, cwd=shared)
    before = git("rev-parse", "HEAD", cwd=shared)
    main = land(
        other,
        {"a.txt": "main\ntwo\nthree\nfour\nfive\n", "gone.txt": None, "new.txt": "n\n"},
        "Main",
    )
    # Overlaps main's change, so the edit is kept and recorded as a conflict.
    (shared / "a.txt").write_text(EDIT)
    refuse_pushes(remote, True)
    with pytest.raises(Failure, match="push failed"):
        sync.rebase(Repository(shared), "main")
    assert git("rev-parse", "HEAD^", cwd=shared) == main
    assert list(sync.load_conflicts(Repository(shared))) == ["a.txt"]
    with pytest.raises(Failure, match="finish it with `mise run rebase`"):
        sync.sync(Repository(shared))
    refuse_pushes(remote, False)
    if give_up:
        sync.abort_rebase(Repository(shared))
        assert git("rev-parse", "HEAD", cwd=shared) == before
        assert sync.load_conflicts(Repository(shared)) == {}
        assert (shared / "gone.txt").is_file() and not (shared / "new.txt").exists()
    else:
        rebased = sync.rebase(Repository(shared), "main")
        assert rebased.pushed and rebased.replayed == 1
        assert git("rev-parse", "HEAD^", cwd=shared) == main
    assert (shared / "a.txt").read_text() == EDIT
    assert git("status", "--porcelain", cwd=shared) == "M a.txt"
    head = git("rev-parse", "HEAD", cwd=shared)
    assert git("rev-parse", TOPIC, cwd=remote) == head
    assert_nothing_waits(shared)


def test_origins_newer_commits_are_never_pushed_over(
    repos: tuple[Path, Path, Path],
) -> None:
    remote, shared, other = repos
    commit(shared, {"topic.txt": "topic\n"}, "Topic")
    git("push", "-q", "origin", TOPIC, cwd=shared)
    land(other, {"new.txt": "new\n"}, "Main")
    refuse_pushes(remote, True)
    with pytest.raises(Failure, match="push failed"):
        sync.rebase(Repository(shared), "main")
    refuse_pushes(remote, False)
    git("fetch", "-q", "origin", cwd=other)
    git("switch", "-q", TOPIC, cwd=other)
    theirs = commit(other, {"theirs.txt": "theirs\n"}, "Theirs")
    git("push", "-q", "origin", TOPIC, cwd=other)
    with pytest.raises(Failure, match="moved to"):
        sync.rebase(Repository(shared), "main")
    assert git("rev-parse", TOPIC, cwd=remote) == theirs
    sync.abort_rebase(Repository(shared))
    rebased = sync.rebase(Repository(shared), "main")
    assert rebased.replayed == 2
    assert (shared / "theirs.txt").read_text() == "theirs\n"


def test_another_checkout_of_the_branch_goes_on_with_the_resolved_files(
    tmp_path: Path, repos: tuple[Path, Path, Path]
) -> None:
    _, shared, other = repos
    both_add_wiring(shared, other)
    files = stop(shared)
    (files / "wiring/first.json").write_text(wiring("crop", "grain"))
    git("switch", "-q", "--detach", cwd=shared)
    second = tmp_path / "second"
    git("worktree", "add", "-q", str(second), TOPIC, cwd=shared)
    moved = stop(second)
    assert moved.is_relative_to(second) and not files.exists()
    assert (moved / "wiring/first.json").read_text() == wiring("crop", "grain")
    resolve_wiring(moved)
    assert resume(second).pushed
    assert_nothing_waits(second)


def test_a_branch_rewritten_while_a_conflict_waits_is_refused(
    repos: tuple[Path, Path, Path],
) -> None:
    _, shared, other = repos
    both_add_wiring(shared, other)
    commit(shared, {"later.txt": "later\n"}, "Later")
    resolve_wiring(stop(shared))
    git("reset", "-q", "--hard", "HEAD^", cwd=shared)
    with pytest.raises(Failure, match="was rewritten"):
        resume(shared)
    sync.abort_rebase(Repository(shared))
    assert_nothing_waits(shared)


def test_pins_that_diverged_are_resolved_as_text(
    repos: tuple[Path, Path, Path],
) -> None:
    _, shared, other = repos
    base, main, topic = ("1" * 40, "2" * 40, "3" * 40)

    def pin(checkout: Path, commit_id: str) -> None:
        git(
            *("update-index", "--add", "--cacheinfo", f"160000,{commit_id},lib"),
            cwd=checkout,
        )
        git("commit", "-qm", f"Pin {commit_id[:4]}", cwd=checkout)

    pin(other, base)
    git("push", "-q", "origin", "main", cwd=other)
    git("fetch", "-q", "origin", cwd=shared)
    git("reset", "-q", "--hard", "origin/main", cwd=shared)
    pin(shared, topic)
    pin(other, main)
    git("push", "-q", "origin", "main", cwd=other)
    files = stop(shared)
    text = (files / "lib").read_text()
    assert main in text and topic in text
    with pytest.raises(Failure, match="lib: still has conflict markers"):
        resume(shared)
    (files / "lib").write_text("the newer one\n")
    with pytest.raises(Failure, match="full ID"):
        resume(shared)
    (files / "lib").write_text(f"{topic}\n")
    resume(shared)
    assert git("rev-parse", "HEAD:lib", cwd=shared) == topic


@pytest.mark.parametrize("give_up", [False, True])
def test_a_rebase_without_a_push_is_pushed_later_or_taken_back(
    repos: tuple[Path, Path, Path], give_up: bool
) -> None:
    remote, shared, other = repos
    commit(shared, {"topic.txt": "topic\n"}, "Topic")
    git("push", "-q", "origin", TOPIC, cwd=shared)
    before = git("rev-parse", "HEAD", cwd=shared)
    main = land(other, {"new.txt": "n\n"}, "Main")

    def rebase(*arguments: str) -> str:
        script = Path(__file__).with_name("rebase.py")
        return subprocess.run(
            [sys.executable, str(script), "--repo", str(shared), *arguments],
            capture_output=True,
            text=True,
            check=True,
        ).stdout

    # Again without a push changes nothing.
    for _ in range(2):
        assert "not pushed" in rebase("--base", "main", "--no-push")
        assert git("rev-parse", "HEAD^", cwd=shared) == main
        assert git("rev-parse", TOPIC, cwd=remote) == before
    if give_up:
        rebase("--abort")
        assert git("rev-parse", "HEAD", cwd=shared) == before
    else:
        # A fix found by testing the rebased tree goes along.
        (shared / "topic.txt").write_text("fixed\n")
        Committer(shared).commit(["topic.txt"], None, "Fix\n", push=False)
        assert git("rev-parse", TOPIC, cwd=remote) == before
        rebase("--base", "main")
        assert git("rev-parse", "HEAD~2", cwd=shared) == main
        assert git("show", f"{TOPIC}:topic.txt", cwd=remote) == "fixed"
    assert git("rev-parse", TOPIC, cwd=remote) == git("rev-parse", "HEAD", cwd=shared)
    assert_nothing_waits(shared)


def test_the_command_continues_and_aborts(repos: tuple[Path, Path, Path]) -> None:
    _, shared, other = repos

    def rebase(*arguments: str) -> subprocess.CompletedProcess[str]:
        script = Path(__file__).with_name("rebase.py")
        return subprocess.run(
            [sys.executable, str(script), "--repo", str(shared), *arguments],
            capture_output=True,
            text=True,
            check=False,
        )

    nothing = rebase("--continue")
    assert nothing.returncode == 1 and "no rebase is waiting" in nothing.stderr
    both_add_wiring(shared, other)
    stopped = rebase("--base", "main")
    assert stopped.returncode == 1
    assert "CONFLICT (content): Merge conflict in wiring/first.json" in stopped.stderr
    assert str(held(shared)) in stopped.stderr
    assert "mise run rebase -- --continue" in stopped.stderr
    aborted = rebase("--abort")
    assert aborted.returncode == 0 and "gave up the rebase" in aborted.stdout
    rebase("--base", "main")
    resolve_wiring(held(shared))
    continued = rebase("--continue")
    assert continued.returncode == 0, continued.stderr
    assert "replayed 1 commits onto origin/main" in continued.stdout
    assert_nothing_waits(shared)


def test_an_overlapping_edit_is_recorded_before_the_branch_moves(
    tmp_path: Path, repos: tuple[Path, Path, Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    _, shared, other = repos
    git("switch", "-q", "main", cwd=shared)
    main = land(other, {"a.txt": "main\ntwo\nthree\nfour\nfive\n"}, "Main")
    (shared / "a.txt").write_text(EDIT)
    moved = 0
    for step in range(20):
        checkout = tmp_path / f"trial-{step}"
        shutil.copytree(shared, checkout, symlinks=True)
        if not dying(
            monkeypatch, step, True, lambda at=checkout: sync.sync(Repository(at))
        ):
            break
        if git("rev-parse", "HEAD", cwd=checkout) == main:
            moved += 1
            # Unrecorded, committing the file would undo origin's change.
            assert list(sync.load_conflicts(Repository(checkout))) == ["a.txt"]
    assert moved


def test_a_submodule_and_its_superproject_each_wait_for_their_conflict(
    tmp_path: Path, repos: tuple[Path, Path, Path], monkeypatch: pytest.MonkeyPatch
) -> None:
    remote, shared, other = repos
    for key, value in {
        "GIT_CONFIG_COUNT": "1",
        "GIT_CONFIG_KEY_0": "protocol.file.allow",
        "GIT_CONFIG_VALUE_0": "always",
    }.items():
        monkeypatch.setenv(key, value)
    library = tmp_path / "library.git"
    git("init", "-q", "--bare", "-b", "main", str(library), cwd=tmp_path)
    source = tmp_path / "library"
    git("clone", "-q", str(library), str(source), cwd=tmp_path)
    land(source, {"lib.json": wiring()}, "Library")
    git("submodule", "add", "-q", str(library), "lib", cwd=other)
    git("commit", "-qm", "Add lib", cwd=other)
    git("push", "-q", "origin", "main", cwd=other)
    git("pull", "-q", "origin", "main", cwd=shared)
    git("submodule", "update", "-q", "--init", cwd=shared)

    lib = shared / "lib"
    git("switch", "-q", "-c", TOPIC, cwd=lib)
    commit(lib, {"lib.json": wiring("crop")}, "Crop in lib")
    git("push", "-q", "origin", TOPIC, cwd=lib)
    git("add", "lib", cwd=shared)
    commit(shared, {"a.txt": "topic\n"}, "Pin lib and edit a")
    land(source, {"lib.json": wiring("grain")}, "Grain in lib")
    git("pull", "-q", "origin", "main", cwd=other / "lib")
    git("add", "lib", cwd=other)
    land(other, {"a.txt": "main\n"}, "Pin lib's main and edit a")

    def rebase(*arguments: str) -> str:
        script = Path(__file__).with_name("rebase.py")
        ran = subprocess.run(
            [sys.executable, str(script), "--repo", str(shared), *arguments],
            capture_output=True,
            text=True,
            check=False,
        )
        return ran.stderr if ran.returncode else ""

    assert "'Crop in lib' does not apply" in rebase("--base", "main")
    assert rebase_progress.current(Repository(shared)) is None
    (held(lib) / "lib.json").write_text(wiring("crop", "grain"))
    # The library is done; without a pull request to ask about, name the base again.
    stopped = rebase("--continue", "--base", "main")
    assert "'Pin lib and edit a' does not apply" in stopped
    assert "lib" not in rebase_progress.folder_files(held(shared))
    library_head = git("rev-parse", "HEAD", cwd=lib)
    # The library's main moves on; its finished rebase is not done again.
    land(source, {"later.txt": "later\n"}, "Later in lib")
    (held(shared) / "a.txt").write_text("both\n")
    assert rebase("--continue") == ""
    assert git("rev-parse", "HEAD", cwd=lib) == library_head
    assert git("rev-parse", "HEAD:lib", cwd=shared) == library_head
    assert (lib / "lib.json").read_text() == wiring("crop", "grain")
    assert (shared / "a.txt").read_text() == "both\n"
    assert git("status", "--porcelain", cwd=shared) == ""
    assert git("rev-parse", TOPIC, cwd=remote) == git("rev-parse", "HEAD", cwd=shared)
    assert_nothing_waits(shared)
    assert_nothing_waits(lib)
