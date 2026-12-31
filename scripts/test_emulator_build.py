import json
import subprocess
import sys
from pathlib import Path

import emulator_build
import emulator_profiles
import pytest
import python_extension


@pytest.fixture
def manifest(tmp_path: Path) -> Path:
    budgets: dict[tuple[str, str], dict[str, int]] = {
        ("x70", "1.10"): {},
        ("xt20", "2.11"): {"instructions": 40},
        ("xt3", "5.11"): {"instructions": 150},
        ("xt5", "4.31"): {"seconds": 2},
    }
    fleet = tmp_path / "fleet.json"
    fleet.write_text(
        json.dumps([
            {"camera": {"body": body, "firmware": firmware}, **budget}
            for (body, firmware), budget in budgets.items()
        ])
    )
    return fleet


@pytest.mark.parametrize("engine", ["hypervisor", "unicorn"])
def test_fleet_trains_on_the_native_defaults(manifest: Path, engine: str) -> None:
    x70, xt20, xt3, xt5 = emulator_build.load_fleet(manifest, xp5_engine=engine)
    assert [x70.family, xt20.family, xt3.family, xt5.family] == [
        "exr2",
        "xpp",
        "xp4",
        "xp5",
    ]
    assert x70.firmware == "x70-110"
    assert "engine" not in xt20.camera and "engine" not in xt3.camera
    assert xt5.camera["engine"] == engine
    exr2 = json.loads(x70.camera_json(native_boot=True))
    assert exr2["run_to_rec"] and not exr2["boot_cache"]
    python_camera = json.loads(xt5.camera_json(native_boot=False))
    assert not python_camera["run_to_rec"] and not python_camera["boot_cache"]


def test_the_checked_in_fleet_trains_on_firmware_with_a_public_download() -> None:
    fleet = emulator_build.load_fleet(emulator_build.FLEET, xp5_engine="unicorn")
    downloads = json.loads(
        (emulator_build.ROOT / "configurations/firmware-downloads.json").read_text()
    )
    assert {workload.firmware for workload in fleet} <= downloads.keys()


def test_fleet_must_cover_every_bootable_family(manifest: Path) -> None:
    recipes = json.loads(manifest.read_text())
    manifest.write_text(json.dumps(recipes[:-1]))
    with pytest.raises(ValueError, match="missing training workloads for xp5"):
        emulator_build.load_fleet(manifest, xp5_engine="unicorn")


def test_receipt_ignores_emulator_messages_and_checks_the_whole_run(
    manifest: Path,
) -> None:
    *_, xp5 = emulator_build.load_fleet(manifest, xp5_engine="unicorn")
    report = emulator_build.receipt(
        'scanout message\n{\n"now":2000000000, "stop_reason":"guest-time-limit",'
        '"state":{"counts_as_boot":true, "failure":null}}\nend message'
    )
    blank, picture = bytes(4 * 64), bytes(range(256))
    assert emulator_build.shows_picture(picture)
    assert not emulator_build.shows_picture(blank)
    emulator_build.check_boot(xp5, report, displayed=True)
    with pytest.raises(ValueError, match="displayed no picture"):
        emulator_build.check_boot(xp5, report, displayed=False)
    report["now"] = 1
    with pytest.raises(ValueError, match="guest-time limit"):
        emulator_build.check_boot(xp5, report, displayed=True)


@pytest.mark.parametrize("last_family_fails", [False, True])
def test_collect_keeps_only_accepted_boots_from_the_complete_fleet(
    manifest: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    last_family_fails: bool,
) -> None:
    cases = emulator_build.load_fleet(manifest, xp5_engine="unicorn")
    native = tmp_path / "unicorn-profile"
    native.mkdir()
    monkeypatch.setenv("FUJIMOD_XP5_PARALLEL_WINDOWS", "1")
    monkeypatch.setenv("GCOV_PREFIX", "/ignored")

    def launch(case: emulator_build.Workload, run: Path, env: dict[str, str]) -> None:
        assert "FUJIMOD_XP5_PARALLEL_WINDOWS" not in env
        assert "GCOV_PREFIX" not in env
        assert env["FUJIMOD_XP5_DYNARMIC_A64"] == "0"
        assert env["FUJIMOD_FIRMWARE_LIBRARY"] == str(tmp_path / "library")
        assert env["FUJIMOD_STATE_DIR"] == str(run / "state")
        raw = run / "fujimod.profraw"
        raw.touch()
        gcda = Path(env["FUJIMOD_UNICORN_GCOV_DIR"]) / "counters.gcda"
        old = gcda.read_text() if gcda.exists() else ""
        gcda.write_text(old + run.name + "\n")
        if case.family == "xpp" and run.name.endswith("-1"):
            raise ValueError("transient failure")
        if case.family == "xp5" and last_family_fails:
            raise ValueError("bad screen")

    if last_family_fails:
        with pytest.raises(ValueError, match="xt5 passed 0 of 2"):
            emulator_build.collect_profiles(
                cases, launch, tmp_path, tmp_path / "library", native
            )
        return
    raw, native_profile = emulator_build.collect_profiles(
        cases, launch, tmp_path, tmp_path / "library", native
    )
    assert native_profile is not None
    accepted = [path.parent.name for path in raw]
    assert accepted == [
        "1-x70-1",
        "1-x70-2",
        "2-xt20-2",
        "2-xt20-3",
        "3-xt3-1",
        "3-xt3-2",
        "4-xt5-1",
        "4-xt5-2",
    ]
    assert (native_profile / "counters.gcda").read_text().splitlines() == accepted


@pytest.mark.parametrize(
    ("use_pgo", "has_profile", "build_passes"),
    [
        (False, False, True),
        (True, False, True),
        (True, True, True),
        (True, True, False),
    ],
)
def test_only_a_completed_build_replaces_the_installed_emulator(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    use_pgo: bool,
    has_profile: bool,
    build_passes: bool,
) -> None:
    target = tmp_path / "build"
    destination = target / emulator_build.CARGO_PROFILE / emulator_build.BINARY
    destination.parent.mkdir(parents=True)
    destination.write_text("previous build")
    toolchain = emulator_profiles.Toolchain("aarch64-apple-darwin", "23.1.3")
    profile = emulator_profiles.Profile(tmp_path / "profile") if has_profile else None
    builds = 0

    def load_profile(
        host: emulator_profiles.Toolchain, work: Path
    ) -> emulator_profiles.Profile | None:
        assert use_pgo
        assert host == toolchain and work == target
        return profile

    def compile_emulator(
        host: str | None,
        work: Path,
        flag: str | None,
        *,
        unicorn_profile_use: Path | None,
    ) -> Path:
        nonlocal builds
        builds += 1
        assert host == (toolchain.host if profile else None) and work == target
        assert flag == (profile.rust_flag if profile else None)
        assert unicorn_profile_use is None
        if not build_passes:
            raise ValueError("compile failed")
        artifact = work / "emulator"
        artifact.write_text("new build")
        return artifact

    def sign(binary: Path) -> None:
        assert destination.read_text() == "previous build"
        binary.write_text(binary.read_text() + ", signed")

    monkeypatch.setattr(emulator_profiles.Toolchain, "detect", lambda: toolchain)
    monkeypatch.setattr(emulator_build, "load_profile", load_profile)
    monkeypatch.setattr(emulator_build, "compile_emulator", compile_emulator)
    monkeypatch.setattr(emulator_build, "sign_for_hypervisor", sign)
    if build_passes:
        result = (
            emulator_build.build(target, use_pgo=True)
            if use_pgo
            else emulator_build.build(target)
        )
        assert result == destination
        assert destination.read_text() == "new build, signed"
    else:
        with pytest.raises(ValueError, match="compile failed"):
            emulator_build.build(target, use_pgo=True)
        assert destination.read_text() == "previous build"
    assert builds == 1


@pytest.mark.parametrize(
    ("arguments", "profile", "directory"),
    [
        ([], ["--release"], "release"),
        (["--cargo-profile", "ci"], ["--profile", "ci"], "ci"),
    ],
)
def test_python_build_uses_the_requested_cargo_profile(
    monkeypatch: pytest.MonkeyPatch,
    arguments: list[str],
    profile: list[str],
    directory: str,
) -> None:
    artifact = Path(f"/target/{directory}/lib_native.dylib")

    def run(
        command: list[str],
        *,
        cwd: Path,
        env: dict[str, str] | None,
        check: bool,
        stdout: int,
        text: bool,
    ) -> subprocess.CompletedProcess[str]:
        assert command == [
            "cargo",
            "build",
            "--locked",
            *profile,
            "--manifest-path",
            "bindings/python/module/Cargo.toml",
            "--lib",
            "--message-format=json-render-diagnostics",
        ]
        assert cwd == python_extension.ROOT
        assert env is None and check and stdout == subprocess.PIPE and text
        message = {
            "reason": "compiler-artifact",
            "target": {"crate_types": ["cdylib"]},
            "filenames": [str(artifact)],
        }
        return subprocess.CompletedProcess(command, 0, json.dumps(message))

    installed: list[Path] = []
    monkeypatch.setattr(sys, "argv", ["python_extension.py", *arguments])
    monkeypatch.setattr(python_extension.subprocess, "run", run)
    monkeypatch.setattr(python_extension, "install", installed.append)
    python_extension.main()
    assert installed == [artifact]


def unit(name: str, version: str, needs: list[int], **profile: str) -> object:
    return {
        "pkg_id": f"registry+index#{name}@{version}",
        "target": {"name": name, "src_path": f"/somewhere/{name}/src/lib.rs"},
        "profile": profile,
        "features": ["default"],
        "dependencies": [{"index": need, "extern_crate_name": "x"} for need in needs],
    }


def test_the_key_changes_with_everything_that_renames_the_emulators_functions() -> None:
    def key(units: list[object], compiler: str = "rustc 1") -> str:
        return emulator_profiles.symbol_key(
            json.loads(json.dumps({"units": units})), compiler
        )

    emulator = unit("fujimod_emulator", "1", [1])
    board, leaf = unit("board", "1", [2]), unit("leaf", "1", [])
    first = key([emulator, board, leaf])
    # Neither renames anything: a crate the emulator is not built from, with the
    # new numbers it gives the others, and another checkout or registry folder.
    renumbered = [unit("cli", "1", [1]), unit("fujimod_emulator", "1", [2])]
    assert key([*renumbered, unit("board", "1", [3]), leaf]) == first
    moved = json.loads(json.dumps(leaf).replace("/somewhere", "/elsewhere"))
    assert key([emulator, board, moved]) == first

    assert (
        len({
            first,
            key([emulator, board, leaf], "rustc 2"),
            key([emulator, board, unit("leaf", "2", [])]),
            key([emulator, board, unit("leaf", "1", [], opt_level="3")]),
            key([emulator, unit("board", "1", []), leaf]),
        })
        == 5
    )
    with pytest.raises(ValueError, match="no emulator library"):
        key([board, unit("x", "1", []), leaf])


@pytest.fixture
def published(monkeypatch: pytest.MonkeyPatch) -> dict[str, bytes]:
    """The release's assets, in place of the network."""
    assets: dict[str, bytes] = {}
    monkeypatch.setattr(emulator_profiles, "_download", assets.get)
    monkeypatch.setattr(
        emulator_profiles.Toolchain, "key", property(lambda self: self.compiler)
    )
    return assets


def test_a_build_loads_only_the_bundle_published_for_it(
    tmp_path: Path, published: dict[str, bytes], capsys: pytest.CaptureFixture[str]
) -> None:
    toolchain = emulator_profiles.Toolchain("aarch64-unknown-linux-gnu", "a1")
    target = tmp_path / "target"
    assert emulator_profiles.load_profile(toolchain, target) is None
    assert not emulator_profiles.is_published(toolchain)
    assert "a1.tar.zst is not published yet" in capsys.readouterr().err

    rust = tmp_path / "merged.profdata"
    rust.write_bytes(b"llvm profile")
    native = tmp_path / "gcc"
    native.mkdir()
    (native / "gcc-version").write_text("15")
    (native / "unicorn.gcda").write_bytes(b"native profile")
    bundle = emulator_profiles.write_bundle(toolchain, tmp_path, rust, native)
    assert bundle.name == "aarch64-unknown-linux-gnu-a1.tar.zst"
    published[bundle.name] = bundle.read_bytes()
    assert emulator_profiles.is_published(toolchain)
    first = emulator_profiles.load_profile(toolchain, target)
    assert first is not None and first.unicorn is not None
    assert (first.unicorn / "unicorn.gcda").read_bytes() == b"native profile"
    assert (first.directory / "rust.profdata").read_bytes() == b"llvm profile"
    other = emulator_profiles.Toolchain(toolchain.host, "b2")
    assert emulator_profiles.load_profile(other, target) is None

    # Unpacked once, it needs no network.
    published.clear()
    assert emulator_profiles.load_profile(toolchain, target) == first


def test_a_failed_download_builds_unprofiled(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    def refused(*_: object, **__: object) -> None:
        raise emulator_profiles.urllib.error.URLError("no route to host")

    monkeypatch.setattr(emulator_profiles.urllib.request, "urlopen", refused)
    monkeypatch.setattr(emulator_profiles.Toolchain, "key", "a1")
    toolchain = emulator_profiles.Toolchain("aarch64-apple-darwin", "rustc 1")
    assert emulator_profiles.load_profile(toolchain, tmp_path) is None
    assert "could not download" in capsys.readouterr().err
