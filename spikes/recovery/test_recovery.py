import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

PROGRAM = Path(__file__).with_name("recovery.py")


class RecoveryTest(unittest.TestCase):
    def invoke(self, *arguments, check=True):
        return subprocess.run(
            [sys.executable, PROGRAM, *arguments], capture_output=True, check=check
        )

    def recover(self, root):
        return json.loads(self.invoke("recover", root).stdout)

    def test_interrupted_uncommitted_bytes_are_quarantined(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            self.assertEqual(self.invoke("write", root, "mid_write", check=False).returncode, 70)
            self.assertEqual(self.recover(root), {"state": "empty"})
            self.assertEqual(self.recover(root), {"state": "empty"})
            self.assertTrue((root / "segment-0001.quarantine").is_file())
            self.assertFalse((root / "manifest.json").exists())

    def test_interrupted_published_segments_are_adopted_once(self):
        for interruption in ("after_link", "after_publish", "after_manifest"):
            with self.subTest(interruption=interruption), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                self.assertEqual(self.invoke("write", root, interruption, check=False).returncode, 70)
                segment = root / "segment-0001.bin"
                original = segment.read_bytes()
                inode = segment.stat().st_ino
                first = self.recover(root)
                self.assertEqual(first["state"], "ready")
                self.assertEqual(self.recover(root), first)
                self.assertEqual(segment.read_bytes(), original)
                self.assertEqual(segment.stat().st_ino, inode)
                self.assertFalse((root / "segment-0001.pending.json").exists())
                self.assertFalse((root / "segment-0001.part").exists())

    def test_prepared_but_unpublished_segment_is_quarantined(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            self.assertEqual(self.invoke("write", root, "before_publish", check=False).returncode, 70)
            self.assertEqual(self.recover(root), {"state": "empty"})
            self.assertTrue((root / "segment-0001.quarantine").is_file())
            self.assertFalse((root / "segment-0001.pending.json").exists())

    def test_corrupt_segment_is_not_accepted(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            self.invoke("write", root, "none")
            (root / "segment-0001.bin").write_bytes(b"corrupt")
            self.assertEqual(self.recover(root), {"state": "integrity_error"})


if __name__ == "__main__":
    unittest.main()
