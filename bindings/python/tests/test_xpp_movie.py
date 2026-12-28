"""Optional end-to-end XPP movie check with a local update and FFmpeg."""

import json
import os
import shutil
import subprocess
from pathlib import Path

import pytest
from fujimod.emulator import Board


def press_shutter(camera: Board) -> None:
    gpio = camera.native.xpp_gpio_input
    gpio("gpio", 0, 0, False)
    camera.run(20_000_000)
    gpio("gpio", 0, 1, False)
    camera.run(50_000_000)
    gpio("gpio", 0, 1, True)
    gpio("gpio", 0, 0, True)


@pytest.mark.parametrize(
    ("firmware", "directory"),
    [("xt20-211", "xt20/2.11"), ("xt2-441", "x-t2/4.41"), ("xh1-215", "xh1/2.15")],
)
def test_stock_movie(firmware: str, directory: str, tmp_path: Path) -> None:
    """Drive MOVIE and the shutter. The camera must create and close the file."""
    root = Path(os.environ.get("FUJIMOD_FIRMWARE_LIBRARY", "."))
    record = root / "firmware" / directory / "firmware.json"
    if not record.is_file():
        pytest.skip(f"no {firmware} source record")
    update = root / str(json.loads(record.read_text())["source"]["path"])
    if not update.is_file():
        pytest.skip(f"no {firmware} update")
    if not shutil.which("ffmpeg") or not shutil.which("ffprobe"):
        pytest.skip("ffmpeg and ffprobe required")

    settings = {"setup": "done", "language": "en"}
    if firmware == "xh1-215":
        settings["pairing"] = "done"
    movie = tmp_path / "clip.MOV"
    with Board.open_camera(
        body=firmware.split("-")[0],
        firmware=firmware,
        firmware_files={"update": str(update)},
        execution_policy="exact",
        boot_cache=False,
        run_to_rec=False,
        settings=settings,
        picture="bars",
    ) as camera:
        camera.run(550_000_000)
        camera.native.xpp_adc_input("adc", 1, 108)  # DRIVE to MOVIE
        camera.run(165_000_000)
        press_shutter(camera)
        camera.run(180_000_000)
        camera.native.set_scene_ev(-5.0)
        camera.run(160_000_000)
        press_shutter(camera)
        camera.run(250_000_000)
        movie.write_bytes(camera.native.card_read("sd", "/DCIM/100_FUJI/DSCF0001.MOV"))

    streams = json.loads(
        subprocess.check_output([
            "ffprobe",
            "-v",
            "error",
            "-show_streams",
            "-of",
            "json",
            str(movie),
        ])
    )["streams"]
    tracks = {stream["codec_type"]: stream for stream in streams}
    video = tracks["video"]
    assert (video["codec_name"], video["profile"]) == ("h264", "High")
    assert (video["width"], video["height"]) == (1920, 1080)
    assert video["r_frame_rate"] == "60000/1001"
    assert (tracks["audio"]["sample_rate"], tracks["audio"]["channels"]) == ("48000", 2)

    # Decode both tracks. The bars are a still input to the film pipeline.
    # Dimming the scene must change the recorded picture.
    pixels = subprocess.check_output([
        "ffmpeg",
        "-nostdin",
        "-v",
        "error",
        "-xerror",
        "-i",
        str(movie),
        "-map",
        "0:v:0",
        "-vf",
        "scale=16:9:flags=area",
        "-fps_mode",
        "passthrough",
        "-pix_fmt",
        "gray",
        "-f",
        "rawvideo",
        "-",
        "-map",
        "0:a:0",
        "-f",
        "null",
        "-",
    ])
    size = 16 * 9
    assert len(pixels) == size * int(video["nb_frames"]) >= size * 60
    first = pixels[:size]
    assert max(first) - min(first) > 100
    assert any(
        sum(pixels[i : i + size]) < sum(first) - 20 * size
        for i in range(size, len(pixels), size)
    )
