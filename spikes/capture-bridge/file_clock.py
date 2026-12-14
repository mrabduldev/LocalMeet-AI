"""Resolve a device file clock against the observed screen sample clock."""

import json


def screen_media(directory):
    movie = directory / "fixture.mov"
    return movie if movie.is_file() else directory / "fixture.mp4"


def mic_media(directory):
    wav = directory / "microphone.wav"
    return wav if wav.is_file() else directory / "microphone.m4a"


def device_origin(directory, filename, source):
    playback = directory / "playback-clock.json"
    if playback.exists():
        clock = json.loads(playback.read_text())
        return clock["originOffsetsSeconds"][source]
    trace = json.loads((directory / "timing.json").read_text())
    screen_start = trace["screen"]["firstHostPTS"]
    anchors_file = directory / "file-anchors.json"
    if not anchors_file.exists():
        # Earlier probe recordings have callback timing only.
        return trace[source]["firstHostPTS"] - screen_start
    anchors = json.loads(anchors_file.read_text())
    anchor = next(entry for entry in anchors if entry["file"] == filename)
    return anchor["firstWrittenHostPTS"] - screen_start
