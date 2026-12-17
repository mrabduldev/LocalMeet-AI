"""Checks for the separate-track merge. Run: python3 -m unittest services/ai-engine/test_transcribe.py"""
import pathlib
import sys
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).parent))
from transcribe import build_segment, is_echo, silent  # noqa: E402

THEM = [{"startUs": 0, "endUs": 5_000_000, "text": "we could exclude projects that begin in the nine thousands"}]


def mic(start, end, text):
    return {"startUs": start, "endUs": end, "text": text}


class EchoTests(unittest.TestCase):
    def test_repeat_of_meeting_audio_is_echo(self):
        self.assertTrue(is_echo(mic(500_000, 4_800_000, "We could exclude projects that begin in the nine thousands."), THEM))

    def test_short_reply_is_kept(self):
        self.assertFalse(is_echo(mic(1_000_000, 1_400_000, "Yeah."), THEM))

    def test_own_speech_over_theirs_is_kept(self):
        self.assertFalse(is_echo(mic(2_000_000, 4_000_000, "I remember you don't want those in Salesforce."), THEM))

    def test_same_words_much_later_are_kept(self):
        self.assertFalse(is_echo(mic(20_000_000, 24_000_000, "we could exclude projects that begin in the nine thousands"), THEM))


class SegmentTests(unittest.TestCase):
    def test_speaker_label_is_attached(self):
        raw = {"text": " Hello ", "start": 1.0, "end": 2.0, "words": [{"word": " Hello", "start": 1.1, "end": 1.6}]}
        self.assertEqual(build_segment(raw, "You")["speaker"], "You")
        self.assertNotIn("speaker", build_segment(raw, None))

    def test_silent_repetitive_window_is_dropped(self):
        raw = {"text": "no, no, no", "start": 0, "end": 1, "no_speech_prob": 0.9, "compression_ratio": 3.0}
        self.assertIsNone(build_segment(raw, "You"))


class SilenceTests(unittest.TestCase):
    def test_measured_hallucinations_are_silent(self):
        # (peak, RMS) of "Thank you." windows measured on a real microphone track.
        self.assertTrue(silent((-35.4, -69.7)))
        self.assertTrue(silent((-50.2, -77.7)))

    def test_measured_speech_is_kept(self):
        self.assertFalse(silent((-12.0, -31.6)))
        self.assertFalse(silent((-28.2, -50.2)))


if __name__ == "__main__":
    unittest.main()
