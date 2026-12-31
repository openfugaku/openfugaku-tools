import os
import stat
import sys
import zipfile
from pathlib import Path

import native
import pytest
from native import emulator_profiles


def test_unpack_preserves_executable_permissions(tmp_path: Path) -> None:
    wheel = tmp_path / "commands.whl"
    with zipfile.ZipFile(wheel, "w") as archive:
        info = zipfile.ZipInfo("bin/fujimod-mcp")
        info.external_attr = (stat.S_IFREG | 0o755) << 16
        archive.writestr(info, b"#!/bin/sh\nexit 0\n")
        archive.writestr("build.json", b"{}\n")
    output = tmp_path / "output"
    native.unpack(wheel, output)
    assert os.access(output / "bin/fujimod-mcp", os.X_OK)
    assert (output / "build.json").read_text() == "{}\n"


def test_notices_keep_nested_upstream_attribution(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    root = tmp_path / "source"
    expected = {
        "LICENSE": "FujiMod license",
        "bindings/python/NOTICE": "Python notices",
        "crates/emulator-cpu-unicorn/vendor/unicorn/COPYING.LGPL2": "Unicorn license",
        "crates/emulator-cpu-dynarmic/vendor/dynarmic/LICENSE.txt": "Dynarmic license",
        "crates/emulator-cpu-dynarmic/vendor/dynarmic/externals/fmt/LICENSE": "fmt license",
    }
    for name, content in expected.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)
    monkeypatch.setattr(native, "ROOT", root)
    destination = tmp_path / "licenses"
    native.notices(destination)
    assert {
        path.relative_to(destination).as_posix(): path.read_text()
        for path in destination.rglob("*")
        if path.is_file()
    } == expected


def test_build_refuses_a_different_host_before_running_tools(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(native.platform, "system", lambda: "Linux")
    monkeypatch.setattr(native.platform, "machine", lambda: "aarch64")
    with pytest.raises(ValueError, match="requires host Linux x86_64"):
        native.build(tmp_path / "dist", "linux-x64", "a" * 40)
    assert not (tmp_path / "dist").exists()


@pytest.mark.parametrize("sha", ["main", "abc123", "A" * 40, "a" * 41])
def test_build_refuses_an_ambiguous_revision(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, sha: str
) -> None:
    monkeypatch.setattr(native.platform, "system", lambda: "Linux")
    monkeypatch.setattr(native.platform, "machine", lambda: "aarch64")
    with pytest.raises(ValueError, match="full lowercase Git commit SHA"):
        native.build(tmp_path / "dist", "linux-arm64", sha)
    assert not (tmp_path / "dist").exists()


def test_build_refuses_misattributed_checkout(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(native.platform, "system", lambda: "Linux")
    monkeypatch.setattr(native.platform, "machine", lambda: "aarch64")

    def revision(*args: object, **kwargs: object) -> str:
        return "b" * 40 + "\n"

    monkeypatch.setattr(native.subprocess, "check_output", revision)
    with pytest.raises(ValueError, match="does not match"):
        native.build(tmp_path / "dist", "linux-arm64", "a" * 40)
    assert not (tmp_path / "dist").exists()


@pytest.mark.parametrize("has_camera_tool", [True, False])
def test_mcp_smoke_completes_protocol_and_requires_camera_tools(
    tmp_path: Path, has_camera_tool: bool
) -> None:
    server = tmp_path / "mcp"
    server.write_text(
        f"#!{sys.executable}\n"
        "import json, sys\n"
        "request = json.loads(sys.stdin.readline())\n"
        "assert request['method'] == 'initialize'\n"
        "assert request['params']['clientInfo']['name'] == 'fujimod-distribution-smoke'\n"
        "print(json.dumps({'jsonrpc':'2.0','id':request['id'],'result':{'capabilities':{'tools':{}}}}),flush=True)\n"
        "notification = json.loads(sys.stdin.readline())\n"
        "assert notification['method'] == 'notifications/initialized'\n"
        "request = json.loads(sys.stdin.readline())\n"
        "assert request['method'] == 'tools/list'\n"
        f"tools = [{{'name':'camera_open'}}] if {has_camera_tool} else []\n"
        "print(json.dumps({'jsonrpc':'2.0','id':request['id'],'result':{'tools':tools}}),flush=True)\n"
        "assert sys.stdin.read() == ''\n"
    )
    server.chmod(0o755)
    if has_camera_tool:
        native.smoke_mcp(server, tmp_path, os.environ.copy())
    else:
        with pytest.raises(ValueError, match="camera tools missing"):
            native.smoke_mcp(server, tmp_path, os.environ.copy())


def test_python_wheel_revision_is_consistent_and_keeps_payload(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    wheel = tmp_path / "fujimod.whl"
    with zipfile.ZipFile(wheel, "w") as archive:
        archive.writestr("fujimod/_native.abi3.so", b"native payload")
        archive.writestr(
            "fujimod-0.1.0.dist-info/METADATA",
            "Metadata-Version: 2.4\nName: fujimod\nVersion: 0.1.0\n\nDescription\n",
        )
    version = "0.1.0.dev0+g" + "a" * 40

    def pack(directory: Path, output: Path) -> Path:
        metadata = directory / f"fujimod-{version}.dist-info"
        assert f"\nVersion: {version}\n" in (metadata / "METADATA").read_text()
        assert (metadata / "METADATA").read_text().endswith("\n\nDescription\n")
        assert (metadata / "licenses/native/LICENSE").is_file()
        assert not (directory / "fujimod-0.1.0.dist-info").exists()
        assert (directory / "fujimod/_native.abi3.so").read_bytes() == b"native payload"
        assert (directory / "fujimod/assets/default-scene.raf").read_bytes() == b"scene"
        return output / f"fujimod-{version}-cp310-abi3-linux_aarch64.whl"

    def stage_scene(directory: Path) -> None:
        asset = directory / "fujimod/assets/default-scene.raf"
        asset.parent.mkdir(parents=True)
        asset.write_bytes(b"scene")

    monkeypatch.setattr(native, "pack", pack)
    monkeypatch.setattr(native, "stage_default_scene", stage_scene)
    result = native.prepare_python_wheel(wheel, tmp_path, version)
    assert version in result.name


HOST = "x86_64-unknown-linux-gnu"


def bundle(tmp_path: Path, *, llvm: str = "23.1.3") -> None:
    rust = tmp_path / "merged.profdata"
    rust.write_bytes(b"llvm profile")
    gcc = tmp_path / "gcc"
    gcc.mkdir()
    (gcc / "gcc-version").write_text("13")
    (gcc / "unicorn.gcda").write_bytes(b"native profile")
    emulator_profiles.write_bundle(
        emulator_profiles.Toolchain(HOST, llvm), tmp_path / "bundles", rust, gcc
    )


@pytest.fixture
def toolchain(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    detected = emulator_profiles.Toolchain(HOST, "23.1.3")
    monkeypatch.setattr(emulator_profiles.Toolchain, "detect", lambda: detected)
    monkeypatch.setattr(emulator_profiles, "ROOT", tmp_path)
    monkeypatch.setattr(emulator_profiles, "PROFILE_DIR", tmp_path / "bundles")
    monkeypatch.setenv("CARGO_TARGET_DIR", str(tmp_path / "target"))
    monkeypatch.delenv("RUSTFLAGS", raising=False)
    monkeypatch.delenv("CARGO_ENCODED_RUSTFLAGS", raising=False)
    return tmp_path


@pytest.mark.parametrize(
    ("state", "reason"),
    [
        ("missing", f"no profile for {HOST}"),
        ("pointer", "could not fetch the Git LFS profile"),
        ("old-llvm", "trained with LLVM 22.0.0, and rustc has LLVM 23.1.3"),
        ("damaged", "could not read"),
        ("other-platform", "linux-arm64 packages do not use one"),
    ],
)
def test_packages_without_a_usable_profile_keep_the_release_build(
    toolchain: Path, monkeypatch: pytest.MonkeyPatch, state: str, reason: str
) -> None:
    path = toolchain / "bundles" / f"{HOST}.tar.zst"
    if state != "missing":
        bundle(toolchain, llvm="22.0.0" if state == "old-llvm" else "23.1.3")
    if state == "damaged":
        path.write_bytes(path.read_bytes()[:40])
    if state == "pointer":
        path.write_bytes(emulator_profiles.LFS_POINTER_HEADER + b"\n")

        def no_lfs(*args: object, **kwargs: object) -> None:
            raise FileNotFoundError("git")

        monkeypatch.setattr(emulator_profiles.subprocess, "run", no_lfs)
    monkeypatch.setenv("CARGO_PROFILE_TEST_MARKER", "kept")
    selected = native.cargo_build(
        "linux-arm64" if state == "other-platform" else "linux-x64"
    )
    assert selected.options == ["--release"]
    assert selected.directory == toolchain / "target/release"
    assert selected.profile is None
    assert reason in selected.reason
    assert selected.env["CARGO_PROFILE_TEST_MARKER"] == "kept"
    assert "CARGO_ENCODED_RUSTFLAGS" not in selected.env
    assert selected.env["CARGO_PROFILE_RELEASE_STRIP"] == "symbols"
    assert len(native.command_builds(selected)) == 1
    status = native.profile_status(selected)
    assert status.startswith("PGO skipped: ") and reason in status


@pytest.mark.parametrize("gcc_matches", [True, False])
def test_packages_use_the_host_profile_and_say_how_much_of_it(
    toolchain: Path, monkeypatch: pytest.MonkeyPatch, gcc_matches: bool
) -> None:
    bundle(toolchain)
    selected = native.cargo_build("linux-x64")
    assert selected.profile is not None and selected.profile.unicorn is not None
    assert selected.options == ["--profile", "release-emulator", "--target", HOST]
    assert selected.directory == toolchain / "target" / HOST / "release-emulator"
    # A Cargo profile setting would rename every function the counters are for.
    assert not [name for name in selected.env if name.startswith("CARGO_PROFILE_")]
    assert selected.env["CARGO_ENCODED_RUSTFLAGS"].split("\x1f") == [
        selected.profile.rust_flag,
        "-Cstrip=symbols",
    ]
    emulator, server = native.command_builds(selected)
    assert "fujimod-mcp" not in emulator and "fujimod-mcp" in server
    unicorn = str(selected.profile.unicorn)
    assert selected.env["FUJIMOD_UNICORN_GCC_PROFILE_USE"] == unicorn

    # Unicorn's build script decides about the C half; its CMake cache shows it.
    for build, flags, age in (
        ("old", "" if gcc_matches else f'"-fprofile-use={unicorn}"', 100),
        ("new", f'"-fprofile-use={unicorn}"' if gcc_matches else "", 200),
    ):
        cache = (
            selected.directory
            / f"build/fujimod-unicorn-sys/{build}/out/build/CMakeCache.txt"
        )
        cache.parent.mkdir(parents=True)
        cache.write_text(f"CMAKE_C_FLAGS:STRING=-O2 {flags}\n")
        os.utime(cache, (age, age))
    monkeypatch.setattr(native, "counted_functions", lambda _: (3, 9))
    status = native.profile_status(selected)
    assert "3 of 9 emulator functions have counters" in status
    if gcc_matches:
        assert status.startswith("PGO used: Rust and Unicorn")
    else:
        assert status.startswith("PGO partly used: Rust only")
        assert "trained with GCC 13" in status
    monkeypatch.setattr(native, "counted_functions", lambda _: (0, 9))
    assert native.profile_status(selected).startswith("PGO not used: ")


def test_counters_are_compared_with_the_newest_emulator_library(
    toolchain: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    bundle(toolchain)
    tools = toolchain / "llvm"
    tools.mkdir()
    for name, output in (
        ("llvm-profdata", "Counters:\n  _Rrun:\n    Hash: 0x1\n  _Rold:\nTotal: 2"),
        ("llvm-nm", "_Rrun\n_Rnew\n"),
    ):
        tool = tools / name
        tool.write_text(
            f"#!{sys.executable}\nimport sys\n"
            f"assert sys.argv[-1].endswith(('new.rlib', 'rust.profdata')), sys.argv\n"
            f"sys.stdout.write({output!r})\n"
        )
        tool.chmod(0o755)
    monkeypatch.setattr(
        emulator_profiles.Toolchain, "profdata", lambda _: tools / "llvm-profdata"
    )
    selected = native.cargo_build("linux-x64")
    with pytest.raises(ValueError, match="no emulator library"):
        native.counted_functions(selected)
    for age, name in ((200, "new"), (100, "old")):
        library = selected.directory / f"deps/libfujimod_emulator-{name}.rlib"
        library.parent.mkdir(parents=True, exist_ok=True)
        library.touch()
        os.utime(library, (age, age))
    assert native.counted_functions(selected) == (1, 2)


def test_an_incomplete_profile_is_a_warning_on_github(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    monkeypatch.setenv("GITHUB_ACTIONS", "true")
    native.report_profile("wheel", "PGO skipped: no profile")
    native.report_profile("wheel", "PGO used: Rust and Unicorn")
    assert capsys.readouterr().out.splitlines() == [
        "::warning::wheel: PGO skipped: no profile",
        "wheel: PGO used: Rust and Unicorn",
    ]
