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


class LoopTests(unittest.TestCase):
    # Loops measured on Recording-29 (December 17, 2026, Urdu Sukhan).
    def test_repeated_phrase_is_cut_to_one_copy(self):
        text = "دوزر تین اسٹارٹ ڈیٹا اکتیس تین " + "اسٹارٹ ڈیٹا اکتیس تین " * 9 + "اسٹارٹ ڈ"
        built = build_segment({"text": text, "start": 0, "end": 30}, "You")
        self.assertEqual(built["text"], "دوزر تین اسٹارٹ ڈیٹا اکتیس تین اسٹارٹ ڈ")

    def test_loop_is_cut_from_words_too(self):
        spoken = ["میں", "کلوز"] + ["سنگھ", "پڑ"] * 6
        words = [{"word": " " + word, "start": index, "end": index + 0.5} for index, word in enumerate(spoken)]
        built = build_segment({"text": " ".join(spoken), "start": 0, "end": 14, "words": words}, "You")
        self.assertEqual(built["text"], "میں کلوز سنگھ پڑ")
        self.assertEqual([word["text"] for word in built["words"]], ["میں", "کلوز", "سنگھ", "پڑ"])

    def test_punctuation_and_case_with_and_without_timings(self):
        text = "Wait, wait wait wait wait. اب کیا؟ اب کیا اب کیا پھر"
        words = [{"word": token, "start": i, "end": i + 1} for i, token in enumerate(text.split())]
        for timings in [[], words]:
            built = build_segment({"text": text, "words": timings, "start": 0, "end": 12}, None)
            self.assertEqual(built["text"], "Wait, اب کیا؟ پھر")
            if timings:
                self.assertEqual([word["startUs"] for word in built["words"]],
                                 [0, 5_000_000, 6_000_000, 11_000_000])

    def test_only_collapsed_duplicate_tail_is_removed(self):
        phrase = "آج ہم سب مل کر کام کریں گے"
        text = phrase + " " + phrase
        words = [{"word": token, "start": i, "end": i + 1} for i, token in enumerate(text.split())]
        raw = {"text": text, "start": 0, "end": 16}
        self.assertEqual(build_segment(raw, None)["text"], text)
        raw["words"] = words
        self.assertEqual(build_segment(raw, None)["text"], text)
        for i, word in enumerate(words[8:]):
            word.update(start=8 + max(0, i - 6) * 0.2, end=8 + max(0, i - 5) * 0.2)
        built = build_segment(raw, None)
        self.assertEqual(built["text"], phrase)
        self.assertEqual(len(built["words"]), 8)
        self.assertEqual(built["endUs"], 16_000_000)

    def test_partial_timings_do_not_erase_untimed_speech(self):
        text = "go go go go go home"
        words = [{"word": "go", "start": i, "end": i + 1} for i in range(5)]
        built = build_segment({"text": text, "words": words, "start": 0, "end": 6}, None)
        self.assertEqual(built["text"], text)
        self.assertEqual(len(built["words"]), 5)

    def test_natural_repeats_are_kept(self):
        for text in ["نہیں نہیں نہیں ہمجھے ہوتا", "اکتیس تین دو دل بھائی سے اکتیس تین دو دل بھائی", "no, no, no, no"]:
            self.assertEqual(build_segment({"text": text, "start": 0, "end": 3}, None)["text"], text)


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
