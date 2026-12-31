"""Build the native emulator, or train its host's PGO profile on public firmware."""

import argparse
import hashlib
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import cast

from emulator_profiles import (
    CARGO_PROFILE,
    EMULATOR,
    GCC_VERSION,
    PROFILE_HOSTS,
    Toolchain,
    is_published,
    load_profile,
    write_bundle,
)

ROOT = Path(__file__).resolve().parents[1]
FLEET = ROOT / "configurations/emulator-training.json"
BINARY = "fujimod-emulator"
FAMILIES = frozenset({"exr2", "xpp", "xp4", "xp5"})


@dataclass(frozen=True)
class Workload:
    body: str
    firmware: str
    family: str
    camera: dict[str, object]
    seconds: int | None
    instructions: int | None

    def camera_json(self, *, native_boot: bool) -> str:
        camera = self.camera.copy()
        if native_boot and self.family != "exr2":
            for name in ("boot", "boot_cache", "run_to_rec"):
                camera.pop(name, None)
        else:
            camera["boot_cache"] = False
            camera["run_to_rec"] = self.family == "exr2"
        return json.dumps(camera)


def _object(value: object, where: Path | str) -> dict[str, object]:
    if not isinstance(value, dict) or any(not isinstance(key, str) for key in value):
        raise ValueError(f"{where} must be a JSON object")
    return cast("dict[str, object]", value)


def _positive_integer(value: object, field: str, where: str) -> int | None:
    if value is None:
        return None
    if not isinstance(value, int) or isinstance(value, bool) or value <= 0:
        raise ValueError(f"{where}: {field} must be a positive integer")
    return value


def hypervisor_available(host: str) -> bool:
    """Whether this machine runs guests in Apple's Hypervisor; a cloud Mac may not."""
    if host != "aarch64-apple-darwin":
        return False
    supported = subprocess.run(
        ["sysctl", "-n", "kern.hv_support"], capture_output=True, text=True, check=False
    )
    return supported.stdout.strip() == "1"


def load_fleet(manifest: Path, *, xp5_engine: str) -> list[Workload]:
    document: object = json.loads(manifest.read_text())
    if not isinstance(document, list):
        raise ValueError(f"{manifest} must list training workloads")

    workloads = []
    for entry in document:
        recipe = _object(entry, manifest)
        if extra := recipe.keys() - {"camera", "seconds", "instructions"}:
            raise ValueError(f"{manifest}: unknown workload fields {sorted(extra)}")
        camera = _object(recipe.get("camera"), manifest).copy()
        body, version = camera.get("body"), camera.get("firmware")
        if not isinstance(body, str) or not re.fullmatch(r"[a-z0-9-]+", body):
            raise ValueError(f"{manifest}: expected a catalog body ID")
        if not isinstance(version, str) or not re.fullmatch(r"[0-9.]+", version):
            raise ValueError(f"{manifest}: {body} needs a firmware version")
        reference = ROOT / "catalog" / "bodies" / body / "body.json"
        if not reference.is_file():
            raise ValueError(f"{manifest}: unknown body {body!r}")
        family = _object(json.loads(reference.read_text()), reference).get("soc_id")
        if not isinstance(family, str) or family not in FAMILIES:
            raise ValueError(f"no native boot workload for {body} ({family})")

        seconds = _positive_integer(recipe.get("seconds"), "seconds", body)
        instructions = _positive_integer(
            recipe.get("instructions"), "instructions", body
        )
        if family == "exr2":
            if seconds is not None or instructions is not None:
                raise ValueError(f"{body}: EXR II trains through its catalog REC check")
        elif family == "xp5":
            if seconds is None or instructions is not None:
                raise ValueError(f"{body}: XP5 needs seconds")
            camera["engine"] = xp5_engine
            camera["execution_policy"] = (
                "interactive" if xp5_engine == "hypervisor" else "exact"
            )
        elif instructions is None or seconds is not None:
            raise ValueError(f"{body}: application startup needs instructions")

        workloads.append(
            Workload(
                body,
                f"{body}-{version.replace('.', '')}",
                family,
                camera,
                seconds,
                instructions,
            )
        )
    if missing := FAMILIES - {workload.family for workload in workloads}:
        raise ValueError(
            f"{manifest}: missing training workloads for {', '.join(sorted(missing))}"
        )
    return workloads


def cargo_environment(
    profile_flag: str | None,
    *,
    unicorn_profile_generate: Path | None = None,
    unicorn_profile_use: Path | None = None,
) -> dict[str, str]:
    env = os.environ.copy()
    for key, profile in (
        ("FUJIMOD_UNICORN_GCC_PROFILE_GENERATE", unicorn_profile_generate),
        ("FUJIMOD_UNICORN_GCC_PROFILE_USE", unicorn_profile_use),
    ):
        env.pop(key, None)
        if profile is not None:
            env[key] = str(profile)
    if profile_flag is not None:
        # An explicit Cargo target keeps these flags off build scripts and proc macros.
        flags = env.get("CARGO_ENCODED_RUSTFLAGS", "").split("\x1f")
        if "CARGO_ENCODED_RUSTFLAGS" not in env:
            flags = shlex.split(env.get("RUSTFLAGS", ""))
        env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join([
            *filter(None, flags),
            profile_flag,
        ])
    return env


def compile_emulator(
    host: str | None,
    target: Path,
    profile_flag: str | None,
    unicorn_profile_generate: Path | None = None,
    unicorn_profile_use: Path | None = None,
    *,
    include_extension: bool = False,
) -> Path:
    profile_options = (
        ["--target", host, "--profile", CARGO_PROFILE]
        if host is not None
        else ["--release"]
    )
    subprocess.run(
        [
            "cargo",
            "build",
            "--locked",
            "--target-dir",
            str(target),
            *profile_options,
            *EMULATOR,
            *(["-p", "fujimod-python-module", "--lib"] if include_extension else []),
        ],
        cwd=ROOT,
        env=cargo_environment(
            profile_flag,
            unicorn_profile_generate=unicorn_profile_generate,
            unicorn_profile_use=unicorn_profile_use,
        ),
        check=True,
    )
    directory = (
        target / host / CARGO_PROFILE if host is not None else target / "release"
    )
    return directory / BINARY


def sign_for_hypervisor(binary: Path) -> None:
    entitlements = ROOT / "crates/emulator-cli/entitlements.plist"
    subprocess.run(
        [
            "codesign",
            "--sign",
            "-",
            "--force",
            "--entitlements",
            str(entitlements),
            str(binary),
        ],
        check=True,
    )


def receipt(output: str) -> dict[str, object]:
    decoder = json.JSONDecoder()
    candidates = reversed([match.start() for match in re.finditer(r"(?m)^\{", output)])
    for offset in candidates:
        try:
            value, _ = decoder.raw_decode(output[offset:])
            return _object(value, "boot receipt")
        except ValueError:
            continue
    raise ValueError("the emulator returned no boot receipt")


def shows_picture(rgba: bytes) -> bool:
    """Whether a frame is more than a blank or single-color screen."""
    return len(set(memoryview(rgba).cast("I"))) > 16


def png_shows_picture(path: Path) -> bool:
    from PIL import Image

    with Image.open(path) as png:
        return shows_picture(png.convert("RGBA").tobytes())


def check_boot(
    workload: Workload, report: dict[str, object], *, displayed: bool
) -> None:
    """Accept a run that did the whole workload.

    It compares no pixels: a change to what the emulator draws must not stop
    unattended training. The boot tests own correctness.
    """
    if workload.family == "exr2":
        if report.get("stage") != "REC" or report.get("cached"):
            raise ValueError("an uncached EXR II boot to REC is required")
        return

    state = _object(report.get("state"), "boot state")
    if not state.get("counts_as_boot") or state.get("failure"):
        raise ValueError("the board did not complete a strict boot")
    if workload.seconds is not None and (
        report.get("stop_reason") != "guest-time-limit"
        or report.get("now") != workload.seconds * 1_000_000_000
    ):
        raise ValueError("the XP5 boot did not reach its guest-time limit")
    if workload.instructions is not None:
        counts = report.get("instructions")
        if (
            not isinstance(counts, list)
            or not all(isinstance(count, int) for count in counts)
            or sum(counts) < workload.instructions
        ):
            raise ValueError("the application boot did not reach its instruction limit")
    if not displayed:
        raise ValueError("the boot displayed no picture")


def training_boot(
    command: Sequence[str], run: Path, env: dict[str, str]
) -> dict[str, object]:
    with (run / "boot.log").open("w+") as log:
        subprocess.run(
            command,
            cwd=ROOT,
            env=env,
            stdout=log,
            stderr=subprocess.STDOUT,
            timeout=180,
            check=True,
        )
        log.seek(0)
        return receipt(log.read())


def cli_launcher(host: str, binary: Path, _work: Path) -> Launcher:
    if host == "aarch64-apple-darwin":
        sign_for_hypervisor(binary)

    def launch(workload: Workload, run: Path, env: dict[str, str]) -> None:
        camera = workload.camera_json(native_boot=True)
        if workload.family == "exr2":
            report = training_boot([str(binary), "open", "--camera", camera], run, env)
            check_boot(workload, report, displayed=True)
            return
        frames = run / "frames"
        command = [str(binary), "boot", "--camera", camera, "--output", str(frames)]
        if workload.seconds is not None:
            command.extend(["--seconds", str(workload.seconds)])
        if workload.instructions is not None:
            command.extend(["--instruction-limit", str(workload.instructions)])
        report = training_boot(command, run, env)
        check_boot(
            workload,
            report,
            displayed=any(map(png_shows_picture, frames.rglob("bank*-*.png"))),
        )

    return launch


type Launcher = Callable[[Workload, Path, dict[str, str]], None]


def collect_profiles(
    workloads: Sequence[Workload],
    launch: Launcher,
    work: Path,
    library: Path,
    unicorn_profile: Path | None,
) -> tuple[list[Path], Path | None]:
    work.mkdir(exist_ok=True)
    profiles: list[Path] = []
    for index, workload in enumerate(workloads, 1):
        accepted = 0
        attempts = 5 if workload.camera.get("engine") == "hypervisor" else 3
        for attempt in range(1, attempts + 1):
            run = work / f"{index}-{workload.body}-{attempt}"
            run.mkdir()
            print(
                f"Training on {workload.body} ({workload.family}), attempt {attempt}",
                flush=True,
            )
            env = {
                name: value
                for name, value in os.environ.items()
                if not name.startswith("FUJIMOD_")
                and name not in {"GCOV_PREFIX", "GCOV_PREFIX_STRIP"}
            }
            env["LLVM_PROFILE_FILE"] = str(run / "%m-%p.profraw")
            env["FUJIMOD_FIRMWARE_LIBRARY"] = str(library)
            env["FUJIMOD_STATE_DIR"] = str(run / "state")
            next_unicorn = run / "unicorn-profile"
            if unicorn_profile is not None:
                # GCC training has to execute Unicorn when the A53 defaults to Dynarmic.
                env["FUJIMOD_XP5_DYNARMIC_A64"] = "0"
                # GCC merges at process exit. Rejected attempts must contribute no counts.
                shutil.copytree(unicorn_profile, next_unicorn)
                env["FUJIMOD_UNICORN_GCOV_DIR"] = str(next_unicorn)
            try:
                launch(workload, run, env)
                raw = sorted(run.glob("*.profraw"))
                if not raw:
                    raise ValueError("the boot produced no Rust profiles")
            except (
                ValueError,
                OSError,
                subprocess.CalledProcessError,
                subprocess.TimeoutExpired,
            ) as error:
                print(
                    f"{workload.body}: {error}. Boot log: {run / 'boot.log'}",
                    file=sys.stderr,
                )
                if (log := run / "boot.log").is_file():
                    with log.open("rb") as handle:
                        handle.seek(max(0, log.stat().st_size - 4096))
                        print(handle.read().decode(errors="replace"), file=sys.stderr)
                continue
            profiles.extend(raw)
            if unicorn_profile is not None:
                unicorn_profile = next_unicorn
            accepted += 1
            if accepted == 2:
                break
        if accepted < 2:
            raise ValueError(
                f"{workload.body} passed {accepted} of 2 required training boots"
            )

    if unicorn_profile is not None and not any(unicorn_profile.glob("*.gcda")):
        raise ValueError("the training fleet produced no Unicorn profiles")
    return profiles, unicorn_profile


def fetch_firmware(
    binary: Path, workloads: Sequence[Workload], library: Path, work: Path
) -> None:
    """Download the fleet's public updates; the emulator checks them against the catalog."""
    library.mkdir(parents=True, exist_ok=True)
    env = {**os.environ, "LLVM_PROFILE_FILE": str(work / "firmware-fetch.discarded")}
    command = [str(binary), "firmware", "fetch", "--library", str(library)]
    command.extend(workload.firmware for workload in workloads)
    for attempt in range(3):
        if subprocess.run(command, env=env, check=False).returncode == 0:
            return
        time.sleep(20 * (attempt + 1))
    raise ValueError("could not download the training firmware")


def train(
    manifest: Path,
    output: Path,
    target: Path,
    *,
    library: Path | None,
    training_engine: str | None,
) -> Path:
    from python_extension import python_launcher

    toolchain = Toolchain.detect()
    host = toolchain.host
    if host not in PROFILE_HOSTS:
        raise ValueError(f"Profile training is unavailable for {host}")
    profdata = toolchain.tool("llvm-profdata")
    engine = training_engine or (
        "hypervisor" if hypervisor_available(host) else "unicorn"
    )
    workloads = load_fleet(manifest, xp5_engine=engine)
    target.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(
        prefix=".emulator-training-", dir=target
    ) as scratch:
        work = Path(scratch)
        native = work / "unicorn-profile" if "-linux-" in host else None
        binary = compile_emulator(
            host,
            work / "instrumented",
            f"-Cprofile-generate={work}",
            native,
            include_extension=True,
        )
        if native is not None and not (native / GCC_VERSION).is_file():
            raise ValueError("Linux profile training requires GCC for Unicorn")
        firmware = library or work / "firmware-library"
        fetch_firmware(binary, workloads, firmware, work)
        suffix = ".dylib" if sys.platform == "darwin" else ".so"
        extension = binary.with_name(f"lib_native{suffix}")
        cli, native_profile = collect_profiles(
            workloads,
            cli_launcher(host, binary, work),
            work / "cli",
            firmware,
            native,
        )
        python, native_profile = collect_profiles(
            workloads,
            python_launcher(host, extension, work),
            work / "python-boots",
            firmware,
            native_profile,
        )
        merged = work / "merged.profdata"
        subprocess.run(
            [profdata, "merge", "--sparse", "-o", merged, *cli, *python], check=True
        )
        return write_bundle(toolchain, output, merged, native_profile)


def build(target: Path, *, use_pgo: bool = False) -> Path:
    toolchain = Toolchain.detect()
    profile = load_profile(toolchain, target) if use_pgo else None
    binary = compile_emulator(
        toolchain.host if profile else None,
        target,
        profile.rust_flag if profile else None,
        unicorn_profile_use=profile.unicorn if profile else None,
    )
    destination = target / CARGO_PROFILE / BINARY
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=destination.parent) as scratch:
        candidate = Path(scratch) / BINARY
        shutil.copy2(binary, candidate)
        if toolchain.host == "aarch64-apple-darwin":
            sign_for_hypervisor(candidate)
        candidate.replace(destination)
    return destination


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--pgo", action="store_true", help="build with ThinLTO and the host PGO profile"
    )
    commands = parser.add_subparsers(dest="command")
    commands.add_parser(
        "profile-published",
        help="exit 0 when the profile this source needs is published, 3 when it is not",
    )
    training = commands.add_parser("train", help="train a profile on public firmware")
    training.add_argument("output", type=Path, help="directory for the trained bundle")
    training.add_argument(
        "--fleet", type=Path, default=FLEET, help="training fleet JSON"
    )
    training.add_argument(
        "--library",
        type=Path,
        help="keep the downloaded firmware here, and use what is already there",
    )
    training.add_argument(
        "--training-engine",
        choices=("unicorn", "hypervisor"),
        help="XP5 host engine (defaults to Hypervisor where the machine has it, else Unicorn)",
    )
    args = parser.parse_args()
    if sys.platform not in {"linux", "darwin"}:
        parser.error("Native PGO builds are supported on Linux and macOS")
    target = (ROOT / os.environ.get("CARGO_TARGET_DIR", "target")).resolve()
    try:
        if args.command == "profile-published":
            toolchain = Toolchain.detect()
            published = is_published(toolchain)
            print(
                f"{toolchain.bundle}: {'published' if published else 'not published'}"
            )
            sys.exit(0 if published else 3)
        elif args.command == "train":
            bundle = train(
                args.fleet.resolve(),
                args.output.resolve(),
                target,
                library=args.library.resolve() if args.library else None,
                training_engine=args.training_engine,
            )
            with bundle.open("rb") as data:
                digest = hashlib.file_digest(data, "sha256").hexdigest()
            print(f"{bundle}  {bundle.stat().st_size} bytes  SHA-256 {digest}")
        else:
            print(f"Built {build(target, use_pgo=args.pgo)}")
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        raise SystemExit(f"Emulator build failed: {error}") from error


if __name__ == "__main__":
    main()
