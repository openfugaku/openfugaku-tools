"""Pack the `pixel-shift` programs that CI built and tested for download.

Runs on a Mac: the program for Apple silicon and the one for Intel become one
file. PROGRAMS holds a folder per platform with the program in it. The version
is only known when a release is made.
"""

import argparse
import json
import re
import subprocess
import tarfile
import tempfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CRATE = ROOT / "crates/pixel-shift"
PACKAGE = "fujimod-pixel-shift"
REPOSITORY = "https://github.com/openfugaku/openfugaku-tools"
TARGETS = (
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu",
)
# The folder in every download, and what people double-click in it.
NAME = "pixel-shift"
MIT = "Permission is hereby granted, free of charge"
# jpeg-encoder is also under the IJG licence, which asks a program for this.
IJG = "This software is based in part on the work of the Independent JPEG Group."


def cargo(*arguments: str) -> str:
    command = ["cargo", *arguments, "--locked"]
    return subprocess.run(
        command, cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True
    ).stdout


def linked() -> list[tuple[str, str]]:
    """Name and version of every library in a program, not of what only builds it."""
    found: set[tuple[str, str]] = set()
    for target in TARGETS:
        tree = cargo(
            "tree",
            "--package",
            PACKAGE,
            "--edges=normal,no-proc-macro",
            # Without code: it only makes the workspace share builds.
            "--prune=fujimod-workspace-hack",
            "--target",
            target,
            "--prefix=none",
            "--format={p}",
        )
        for line in filter(None, tree.splitlines()):
            name, version = line.split()[:2]
            if not name.startswith("fujimod-"):
                found.add((name, version.removeprefix("v")))
    return sorted(found)


def license_texts(name: str, version: str, folder: Path, terms: str) -> list[str]:
    """The MIT text where there is a choice: with it a library goes with GPL-2.0."""
    if not re.search(r"\bMIT\b", terms) or (
        " AND " in terms.replace("(MIT OR Apache-2.0)", "MIT")
        and name != "jpeg-encoder"
    ):
        raise ValueError(f"{name} {version}: look at its licence first: {terms}")
    files = sorted(
        file
        for file in folder.iterdir()
        if file.is_file() and re.match(r"(?i)(licen[cs]e|copying)", file.name)
    )
    texts = [file.read_text(encoding="utf-8", errors="replace") for file in files]
    return [text.strip() for text in texts if MIT in " ".join(text.split())]


def standard_text(authors: str) -> str:
    text = (CRATE / "package/MIT.txt").read_text(encoding="utf-8")
    return text.replace("@AUTHORS@", authors).strip()


def third_party() -> str:
    metadata = json.loads(cargo("metadata", "--format-version=1"))
    packages = {(p["name"], p["version"]): p for p in metadata["packages"]}
    names = {
        standard_text("The Rust Project Contributors"): ["The Rust standard library"]
    }
    for name, version in linked():
        package = packages[name, version]
        folder = Path(package["manifest_path"]).parent
        texts = license_texts(name, version, folder, package["license"] or "")
        if not texts:
            # A few say MIT and hold no text: the standard one, with who wrote it.
            authors = ", ".join(
                re.sub(r"\s*<[^>]*>", "", author) for author in package["authors"]
            )
            who = authors or f"the authors of {name}, {package['repository']}"
            texts = [standard_text(who)]
        for text in texts:
            names.setdefault(text, []).append(f"{name} {version}")
    parts = [
        "The program contains these libraries, under the licences below. The "
        "program itself is\nunder the GNU General Public License, version 2 "
        f"(LICENSE.txt).\n\n{IJG}"
    ]
    for text, users in sorted(names.items(), key=lambda item: item[1]):
        parts.append("-" * 78 + "\n" + ", ".join(users) + "\n\n" + text)
    return "\n\n".join(parts) + "\n"


def instructions(commit: str, version: str) -> str:
    if not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise ValueError("the commit must be a full lowercase Git commit SHA")
    if version and not re.fullmatch(r"\d+\.\d+\.\d+", version):
        raise ValueError(f"not a version: {version}")
    text = (CRATE / "package/README.txt").read_text(encoding="utf-8")
    title = f"Version {version}" if version else "Test build"
    build = f"{title}, built from\n{REPOSITORY}/tree/{commit}"
    if text.count("@BUILD@") != 1:
        raise ValueError("README.txt has no place for the version")
    return text.replace("@BUILD@", build)


def pack(program: Path, texts: dict[str, str], archive: Path) -> None:
    """One folder with the program, which stays executable, and the texts."""
    windows = program.suffix == ".exe"
    with tempfile.TemporaryDirectory() as temporary:
        folder = Path(temporary) / NAME
        folder.mkdir()
        (folder / program.name).write_bytes(program.read_bytes())
        (folder / program.name).chmod(0o755)
        for name, text in texts.items():
            newline = "\r\n" if windows else "\n"
            (folder / name).write_text(text, encoding="utf-8", newline=newline)
            (folder / name).chmod(0o644)
        files = [folder, *sorted(folder.iterdir())]
        if archive.suffix == ".zip":
            with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as out:
                for file in files:
                    out.write(file, file.relative_to(temporary))
        else:
            with tarfile.open(archive, "w:gz") as out:
                for file in files:
                    name = str(file.relative_to(temporary))
                    out.add(file, name, recursive=False, filter=nobody)


def nobody(entry: tarfile.TarInfo) -> tarfile.TarInfo:
    entry.uid = entry.gid = 0
    entry.uname = entry.gname = "root"
    return entry


def one_for_all_macs(programs: Path, to: Path) -> Path:
    both = [str(programs / f"macos-{cpu}" / NAME) for cpu in ("arm64", "x64")]
    subprocess.run(["lipo", "-create", "-output", str(to), *both], check=True)
    # Apple silicon runs nothing without a signature; this one names nobody.
    subprocess.run(["codesign", "--force", "--sign", "-", str(to)], check=True)
    subprocess.run(["codesign", "--verify", "--strict", str(to)], check=True)
    return to


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("programs", type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--commit", required=True)
    parser.add_argument("--version", default="")
    args = parser.parse_args()
    texts = {
        "README.txt": instructions(args.commit, args.version),
        "LICENSE.txt": (ROOT / "LICENSE").read_text(encoding="utf-8"),
        "THIRD-PARTY.txt": third_party(),
    }
    args.out.mkdir(parents=True)
    with tempfile.TemporaryDirectory() as temporary:
        mac = one_for_all_macs(args.programs, Path(temporary) / NAME)
        pack(mac, texts, args.out / f"{NAME}-mac.zip")
    pack(
        args.programs / "windows-x64" / f"{NAME}.exe",
        texts,
        args.out / f"{NAME}-windows.zip",
    )
    pack(args.programs / "linux-x64" / NAME, texts, args.out / f"{NAME}-linux.tar.gz")


if __name__ == "__main__":
    main()
