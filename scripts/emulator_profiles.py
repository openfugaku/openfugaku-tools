"""Publish, download and read the native emulator's per-host PGO bundles.

A counter applies to the function with the same symbol name. Cargo hashes a
crate's dependencies, features and build settings into its names, so a bundle
fits only builds that agree on all of them. `Toolchain.key` identifies them, and
a bundle is published under its key: a build downloads the bundle that fits it
or finds none.
"""

import hashlib
import json
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.error
import urllib.request
from dataclasses import dataclass
from functools import cached_property
from io import BytesIO
from pathlib import Path
from typing import TypedDict

ROOT = Path(__file__).resolve().parents[1]
RELEASE = "emulator-profiles"
DOWNLOADS = (
    f"https://github.com/openfugaku/openfugaku-tools/releases/download/{RELEASE}"
)
PROFILE_HOSTS = frozenset({
    "aarch64-apple-darwin",
    "aarch64-unknown-linux-gnu",
    "x86_64-unknown-linux-gnu",
})
CARGO_PROFILE = "release-emulator"
EMULATOR = ("-p", "fujimod-emulator-cli", "--bin", "fujimod-emulator")
RUST_PROFILE = "rust.profdata"
UNICORN_DIR = "unicorn"
GCC_VERSION = "gcc-version"
ZSTD_MAGIC = b"\x28\xb5\x2f\xfd"


class ProfileUnavailable(Exception):
    """Why a build can't use a PGO profile."""


class Dependency(TypedDict):
    index: int


class Target(TypedDict):
    name: str
    src_path: str | None


class Unit(TypedDict):
    """The parts of a Cargo unit this file reads; the key covers every field."""

    target: Target
    dependencies: list[Dependency]


class UnitGraph(TypedDict):
    units: list[Unit]


def symbol_key(graph: UnitGraph, compiler: str) -> str:
    """Identify what Cargo hashes into the emulator crates' symbol names.

    Covers the emulator library and everything it is built from. Units are named
    instead of numbered, because a change elsewhere renumbers Cargo's graph.
    """
    units = graph["units"]

    def described(unit: Unit) -> str:
        record = {key: value for key, value in unit.items() if key != "dependencies"}
        # Where the source lies on this machine is no part of a name.
        record["target"] = {**unit["target"], "src_path": None}
        return json.dumps(record, sort_keys=True).replace(ROOT.as_uri(), "")

    pending = [
        index
        for index, unit in enumerate(units)
        if unit["target"]["name"] == "fujimod_emulator"
    ]
    if not pending:
        raise ValueError("Cargo's unit graph has no emulator library")
    found: set[int] = set()
    lines = [compiler]
    while pending:
        index = pending.pop()
        if index in found:
            continue
        found.add(index)
        needs = [edge["index"] for edge in units[index]["dependencies"]]
        pending.extend(needs)
        lines.append(
            described(units[index])
            + "".join(sorted(described(units[need]) for need in needs))
        )
    return hashlib.sha256("\n".join(sorted(lines)).encode()).hexdigest()[:16]


@dataclass(frozen=True)
class Toolchain:
    host: str
    compiler: str

    @classmethod
    def detect(cls) -> Toolchain:
        version = subprocess.check_output(["rustc", "-vV"], text=True, cwd=ROOT)
        fields = dict(
            line.split(": ", 1) for line in version.splitlines() if ": " in line
        )
        return cls(fields["host"], version)

    @cached_property
    def key(self) -> str:
        graph = subprocess.check_output(
            [
                *("cargo", "build", "--locked", "--profile", CARGO_PROFILE),
                *("--target", self.host, *EMULATOR),
                *("--unit-graph", "-Z", "unstable-options"),
            ],
            cwd=ROOT,
        )
        return symbol_key(json.loads(graph), self.compiler)

    def tool(self, name: str) -> Path:
        libdir = subprocess.check_output(
            ["rustc", "--print", "target-libdir", "--target", self.host],
            text=True,
            cwd=ROOT,
        ).strip()
        tool = Path(libdir).parent / "bin" / name
        if not tool.is_file():
            raise ValueError("Install the Rust llvm-tools component with mise install")
        return tool

    @property
    def bundle(self) -> str:
        return f"{self.host}-{self.key}.tar.zst"


@dataclass(frozen=True)
class Profile:
    directory: Path

    @property
    def rust_flag(self) -> str:
        return f"-Cprofile-use={self.directory / RUST_PROFILE}"

    @property
    def unicorn(self) -> Path | None:
        directory = self.directory / UNICORN_DIR
        return directory if directory.is_dir() else None


def write_bundle(
    toolchain: Toolchain, output: Path, rust: Path, unicorn: Path | None
) -> Path:
    from compression import zstd

    output.mkdir(parents=True, exist_ok=True)
    destination = output / toolchain.bundle
    with tempfile.TemporaryDirectory(dir=output) as scratch:
        work = Path(scratch)
        files = {RUST_PROFILE: rust}
        if unicorn is not None:
            counters = [unicorn / GCC_VERSION, *sorted(unicorn.glob("*.gcda"))]
            files.update({f"{UNICORN_DIR}/{path.name}": path for path in counters})
        archive = work / destination.name
        with (
            zstd.open(archive, "wb", level=19) as compressed,
            tarfile.open(fileobj=compressed, mode="w|") as bundle,
        ):
            for name, path in files.items():
                member = bundle.gettarinfo(str(path), arcname=name)
                member.mtime = member.uid = member.gid = 0
                member.uname = member.gname = ""
                member.mode = 0o644
                with path.open("rb") as data:
                    bundle.addfile(member, data)
        archive.replace(destination)
    return destination


def _unpack(bundle: tarfile.TarFile, directory: Path) -> None:
    for member in bundle:
        path = Path(member.name)
        if member.name != RUST_PROFILE and not (
            path.parent == Path(UNICORN_DIR)
            and (path.name == GCC_VERSION or path.suffix == ".gcda")
        ):
            raise ValueError(f"unexpected profile entry {member.name!r}")
        if not member.isfile():
            raise ValueError(f"profile entry {member.name!r} is not a file")
        file = bundle.extractfile(member)
        if file is None:
            raise ValueError(f"profile entry {member.name!r} has no data")
        destination = directory / path
        destination.parent.mkdir(exist_ok=True)
        with file, destination.open("xb") as output:
            shutil.copyfileobj(file, output)


def _download(bundle: str) -> bytes | None:
    """The published bundle, or None when nobody has published it."""
    try:
        with urllib.request.urlopen(f"{DOWNLOADS}/{bundle}", timeout=60) as response:
            data = response.read()
            assert isinstance(data, bytes)
            return data
    except urllib.error.HTTPError as error:
        if error.code == 404:
            return None
        raise


def is_published(toolchain: Toolchain) -> bool:
    return _download(toolchain.bundle) is not None


def open_profile(toolchain: Toolchain, target: Path) -> Profile:
    """Download the bundle that fits this build, or raise ProfileUnavailable."""
    if toolchain.host not in PROFILE_HOSTS:
        raise ProfileUnavailable(f"there is no profile for {toolchain.host}")
    name = toolchain.bundle
    # The path is part of Cargo's fingerprint, so another profile recompiles
    # code built with these counters.
    cache = target / "emulator-profiles"
    destination = cache / name.removesuffix(".tar.zst")
    if destination.is_dir():
        return Profile(destination)
    try:
        data = _download(name)
    except (OSError, EOFError) as error:
        raise ProfileUnavailable(f"could not download {name}: {error}") from error
    if data is None:
        raise ProfileUnavailable(
            f"{name} is not published yet; the Emulator profiles workflow trains it"
        )
    try:
        if not data.startswith(ZSTD_MAGIC):
            raise ProfileUnavailable(f"{name} is not a Zstandard bundle")
        cache.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=cache) as scratch:
            extracted = Path(scratch) / "unpacked"
            extracted.mkdir()
            with tarfile.open(fileobj=BytesIO(data), mode="r|zst") as bundle:
                _unpack(bundle, extracted)
            if not (extracted / RUST_PROFILE).is_file():
                raise ProfileUnavailable(f"{name} has no {RUST_PROFILE}")
            try:
                extracted.rename(destination)
            except OSError:
                if not destination.is_dir():
                    raise
    except (OSError, ValueError, EOFError, tarfile.TarError) as error:
        raise ProfileUnavailable(f"could not read {name}: {error}") from error
    return Profile(destination)


def load_profile(toolchain: Toolchain, target: Path) -> Profile | None:
    try:
        return open_profile(toolchain, target)
    except ProfileUnavailable as error:
        print(f"warning: {error}. Building unprofiled.", file=sys.stderr)
        return None
