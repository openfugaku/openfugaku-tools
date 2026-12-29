"""The downloads of `pixel-shift`: what is in them, and how they are published."""

import json
import os
import subprocess
import tarfile
import zipfile
from pathlib import Path

import pixel_shift
import pytest

ROOT = Path(__file__).resolve().parents[2]
COMMIT = "a" * 40


def test_instructions_name_the_build() -> None:
    text = pixel_shift.instructions(COMMIT, "1.2.3")
    assert f"Version 1.2.3, built from\n{pixel_shift.REPOSITORY}/tree/{COMMIT}" in text
    assert "Test build, built from" in pixel_shift.instructions(COMMIT, "")
    assert "@" not in text
    assert max(map(len, text.splitlines())) <= 100
    for commit, version in ((COMMIT[1:], ""), (COMMIT, "1.2"), (COMMIT, "v1.2.3")):
        with pytest.raises(ValueError):
            pixel_shift.instructions(commit, version)


@pytest.mark.parametrize("archive", ["a.zip", "a.tar.gz"])
def test_the_program_stays_executable(tmp_path: Path, archive: str) -> None:
    program = tmp_path / "pixel-shift"
    program.write_bytes(b"program")
    program.chmod(0o600)
    out = tmp_path / archive
    pixel_shift.pack(program, {"README.txt": "one\ntwo\n"}, out)
    modes: dict[str, int] = {}
    if out.suffix == ".zip":
        with zipfile.ZipFile(out) as zipped:
            for entry in zipped.infolist():
                modes[entry.filename.rstrip("/")] = entry.external_attr >> 16 & 0o777
            assert zipped.read("pixel-shift/README.txt") == b"one\ntwo\n"
    else:
        with tarfile.open(out) as packed:
            for entry in packed:
                modes[entry.name] = entry.mode
                assert (entry.uid, entry.uname) == (0, "root")
    assert modes.pop("pixel-shift") & 0o755 == 0o755
    assert modes == {
        "pixel-shift/README.txt": 0o644,
        "pixel-shift/pixel-shift": 0o755,
    }


def test_windows_gets_its_line_ends(tmp_path: Path) -> None:
    program = tmp_path / "pixel-shift.exe"
    program.write_bytes(b"program")
    out = tmp_path / "a.zip"
    pixel_shift.pack(program, {"README.txt": "one\ntwo\n"}, out)
    with zipfile.ZipFile(out) as zipped:
        assert zipped.read("pixel-shift/README.txt") == b"one\r\ntwo\r\n"


def test_licences_are_looked_at(tmp_path: Path) -> None:
    (tmp_path / "LICENSE-MIT").write_text(f"{pixel_shift.MIT},\nto any person")
    (tmp_path / "LICENSE-APACHE").write_text("Apache License")

    def texts(name: str, terms: str) -> list[str]:
        return pixel_shift.license_texts(name, "1.0.0", tmp_path, terms)

    assert len(texts("a", "MIT OR Apache-2.0")) == 1
    assert len(texts("jpeg-encoder", "(MIT OR Apache-2.0) AND IJG")) == 1
    for terms in ("", "Apache-2.0", "(MIT OR Apache-2.0) AND IJG", "LIMITED"):
        with pytest.raises(ValueError):
            texts("a", terms)


def test_a_version_is_published_once(tmp_path: Path) -> None:
    gh = tmp_path / "gh"
    gh.write_text("""#!/usr/bin/env bash
set -euo pipefail
op=$2
shift 3
case "$op" in
  view)
    [[ -e "$REMOTE/draft" ]] || exit 1
    for file in "$REMOTE"/assets/*; do
      [[ -f "$file" ]] || continue
      jq -n --arg name "${file##*/}" --arg sha "$(sha256sum "$file" | cut -d' ' -f1)" \
        '{name:$name,digest:("sha256:"+$sha)}'
    done | jq -s --arg commit "$GITHUB_SHA" --argjson draft "$(cat "$REMOTE/draft")" \
      '{targetCommitish:$commit,isDraft:$draft,assets:.}'
    ;;
  create) mkdir -p "$REMOTE/assets"; echo true > "$REMOTE/draft" ;;
  upload)
    shift 3
    cp "$@" "$REMOTE/assets"
    [[ -z "${DAMAGE:-}" ]] || echo damaged > "$REMOTE/assets/pixel-shift-mac.zip"
    ;;
  edit) echo false > "$REMOTE/draft" ;;
  *) exit 1 ;;
esac
""")
    gh.chmod(0o755)
    remote, packages = tmp_path / "remote", tmp_path / "packages"
    remote.mkdir()
    packages.mkdir()
    for name in ("mac.zip", "windows.zip", "linux.tar.gz"):
        (packages / f"pixel-shift-{name}").write_text(name)

    def publish(version: str, damage: str = "") -> int:
        environment = {
            **os.environ,
            "PATH": f"{tmp_path}:{os.environ['PATH']}",
            "REMOTE": str(remote),
            "DAMAGE": damage,
            "GITHUB_REPOSITORY": "owner/repository",
            "GITHUB_SHA": COMMIT,
        }
        script = ROOT / "scripts/distribution/publish-pixel-shift.sh"
        command = ["bash", str(script), str(packages), version]
        return subprocess.run(command, env=environment, check=False).returncode

    assert publish("latest") != 0
    assert not (remote / "draft").exists()
    # What arrived isn't what was sent: it stays a draft, and can be sent again.
    assert publish("1.0.0", damage="1") != 0
    assert json.loads((remote / "draft").read_text()) is True
    assert publish("1.0.0") == 0
    assert json.loads((remote / "draft").read_text()) is False
    assert publish("1.0.0") != 0
