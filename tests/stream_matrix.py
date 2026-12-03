#!/usr/bin/env python3
"""Run the actual oblazes video/audio pipeline against local RTMP receivers."""
import argparse
import contextlib
import json
import math
import pathlib
import socket
import struct
import subprocess
import tempfile
import time

PROFILES = {
    "720p30": (1280, 720, 30),
    "1080p30": (1920, 1080, 30),
    "1080p60": (1920, 1080, 60),
    "1440p60": (2560, 1440, 60),
}

def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]

@contextlib.contextmanager
def process(args, log):
    with log.open("wb") as output, subprocess.Popen(args, stdout=output, stderr=subprocess.STDOUT) as proc:
        try:
            yield proc
        finally:
            if proc.poll() is None:
                proc.kill()

def receiver(port, output):
    return ["ffmpeg", "-y", "-hide_banner", "-listen", "1", "-timeout", "22",
            "-i", f"rtmp://127.0.0.1:{port}/live/oblazes-test",
            "-c", "copy", str(output)]

def sender(binary, port, profile, *extra):
    return [str(binary), "--self-test", f"rtmp://127.0.0.1:{port}/live", profile, *extra]

def probe(output, *args):
    return json.loads(subprocess.check_output(["ffprobe", "-v", "error", *args, "-of", "json", str(output)]))

def media(output, seek, *options):
    return subprocess.check_output(["ffmpeg", "-v", "error", "-ss", str(seek), "-i", str(output),
                                    *options, "pipe:1"])

def rgb(output, seek):
    frame = media(output, seek, "-frames:v", "1", "-vf", "scale=1:1", "-pix_fmt", "rgb24", "-f", "rawvideo")
    assert len(frame) == 3, (seek, len(frame))
    return tuple(frame)

def rms(output, seek, seconds):
    pcm = media(output, seek, "-t", str(seconds), "-vn", "-ac", "1", "-f", "f32le")
    samples = [sample[0] for sample in struct.iter_unpack("<f", pcm)]
    assert len(samples) >= 20_000, (seek, len(samples))
    return math.sqrt(sum(sample ** 2 for sample in samples) / len(samples))

def validate_file(output, profile):
    facts = probe(output, "-show_streams", "-show_format")
    video = next(track for track in facts["streams"] if track["codec_type"] == "video")
    audio = next(track for track in facts["streams"] if track["codec_type"] == "audio")
    width, height, fps = PROFILES[profile]
    assert (video["codec_name"], video["width"], video["height"], video["r_frame_rate"]) == (
        "h264", width, height, f"{fps}/1"), video
    assert (video["color_space"], video["color_range"]) == ("bt709", "tv"), video
    assert (audio["codec_name"], audio["channels"], audio["sample_rate"]) == ("aac", 2, "44100"), audio
    assert float(facts["format"]["duration"]) >= 5.5, facts["format"]
    keyframes = probe(output, "-select_streams", "v:0", "-show_packets", "-show_entries", "packet=pts_time,flags")["packets"]
    keys = [float(frame["pts_time"]) for frame in keyframes if "K" in frame["flags"]]
    assert len(keys) >= 3, keys
    assert all(1.8 <= b - a <= 2.2 for a, b in zip(keys, keys[1:])), keys
    red = rgb(output, 0.8)
    blue = rgb(output, 4.5)
    assert red[0] > 210 and max(red[1:]) < 40, red
    assert blue[2] > 210 and max(blue[:2]) < 40, blue
    before, muted, after = (rms(output, second, 0.55) for second in (0.8, 2.35, 4.1))
    assert before > 0.02 and after > 0.02 and muted < 0.01, (before, muted, after)

def normal(binary, profile, directory, soak=False):
    port = free_port()
    case = f"{profile}-soak" if soak else profile
    output = directory / f"{case}.flv"
    log = directory / f"{case}-sender.log"
    with process(receiver(port, output), directory / f"{case}-receiver.log") as recv:
        time.sleep(0.25)
        with process(sender(binary, port, profile, *(["soak"] if soak else [])), log) as send:
            assert send.wait(timeout=80 if soak else 25) == 0, log.read_text()
        assert recv.wait(timeout=10) == 0
    text = log.read_text()
    assert "vt_encoder_id          com.apple.videotoolbox.videoencoder.ave.avc" in text, text
    assert "rate_control:          CBR" in text, text
    assert "Double destroy" not in text, text
    validate_file(output, profile)
    if soak:
        verify_timeline(output)
    print(f"PASS {case} H.264 VideoToolbox / AAC, keyframes, cut/fade, mute", flush=True)

def verify_timeline(output):
    for stream, fps in (("v:0", 60), ("a:0", 44100 / 1024)):
        packets = probe(output, "-select_streams", stream, "-show_packets",
                        "-show_entries", "packet=pts_time")["packets"]
        times = sorted(float(packet["pts_time"]) for packet in packets)
        span = times[-1] - times[0]
        assert span > 59 and len(times) / span > fps * 0.97, (stream, span, len(times))
        assert max(second - first for first, second in zip(times, times[1:])) < 0.2
        if stream == "v:0":
            video_start, video_end = times[0], times[-1]
        else:
            assert abs(times[0] - video_start) < 0.15
            assert abs(times[-1] - video_end) < 0.25
    assert rms(output, 58, 0.7) > 0.02


def restart(binary, directory):
    port, second_port = free_port(), free_port()
    while second_port == port:
        second_port = free_port()
    first, second = directory / "restart-first.flv", directory / "restart-second.flv"
    log = directory / "restart-sender.log"
    with process(receiver(port, first), directory / "restart-first.log") as old:
        with process(receiver(second_port, second), directory / "restart-second.log") as new:
            time.sleep(0.25)
            with process(sender(binary, port, "1080p60", "restart",
                                f"rtmp://127.0.0.1:{second_port}/live"), log) as send:
                assert send.wait(timeout=28) == 0, log.read_text()
            assert old.wait(timeout=5) == new.wait(timeout=5) == 0
    validate_file(first, "1080p60")
    resumed = probe(second, "-select_streams", "v:0", "-show_streams")["streams"][0]
    assert (resumed["width"], resumed["height"], resumed["r_frame_rate"]) == (1920, 1080, "30/1")
    print("PASS stop and restart with a different profile in the same process", flush=True)


def rejected(binary, directory):
    port = free_port()
    log = directory / "closed-port.log"
    with process(sender(binary, port, "1080p60"), log) as send:
        assert send.wait(timeout=18) != 0
    text = log.read_text()
    assert "RTMP output failed" in text, text
    print("PASS refused connection exits with terminal error", flush=True)

def reconnect(binary, directory):
    port = free_port()
    first = directory / "first.flv"
    resumed = directory / "resumed.flv"
    log = directory / "reconnect-sender.log"
    with process(receiver(port, first), directory / "first-receiver.log") as old:
        time.sleep(0.25)
        with process(sender(binary, port, "1080p60", "reconnect"), log) as send:
            deadline = time.monotonic() + 10
            while not first.exists() or first.stat().st_size < 300_000:
                assert send.poll() is None and time.monotonic() < deadline, log.read_text()
                time.sleep(0.05)
            old.kill()
            old.wait(timeout=5)
            with process(receiver(port, resumed), directory / "resumed-receiver.log") as new:
                assert send.wait(timeout=32) == 0, log.read_text()
                assert new.wait(timeout=10) == 0
    assert "Output reconnected and resumed" in log.read_text()
    tracks = probe(resumed, "-show_streams", "-show_format")
    assert {track["codec_name"] for track in tracks["streams"]} == {"h264", "aac"}
    assert float(tracks["format"]["duration"]) > 2.0
    print("PASS dropped connection reconnects and resumes audio/video", flush=True)

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=pathlib.Path, default=pathlib.Path("target/release/oblazes"))
    parser.add_argument("--logs", type=pathlib.Path)
    parser.add_argument("cases", nargs="*", default=[*PROFILES, "rejected", "reconnect", "restart", "soak"])
    args = parser.parse_args()
    with contextlib.ExitStack() as stack:
        directory = args.logs or pathlib.Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="oblazes-matrix-")))
        directory.mkdir(parents=True, exist_ok=True)
        for case in args.cases:
            if case in PROFILES:
                normal(args.binary, case, directory)
            elif case == "rejected":
                rejected(args.binary, directory)
            elif case == "reconnect":
                reconnect(args.binary, directory)
            elif case == "restart":
                restart(args.binary, directory)
            elif case == "soak":
                normal(args.binary, "1080p60", directory, soak=True)
            else:
                parser.error(f"unknown case: {case}")

if __name__ == "__main__":
    main()
