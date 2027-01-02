"""Integration tests with synthetic files only. Run: python3 packaging/hardware-test/test_clip.py"""
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("clip.py")


@unittest.skipUnless(shutil.which("ffmpeg") and shutil.which("ffprobe"), "FFmpeg tools required")
class ClipTool(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.temp.cleanup)
        cls.folder = Path(cls.temp.name)
        cls.marker = cls.folder / "example (private).mp4"
        cls.cli("fixture", cls.marker, check=True)

    @staticmethod
    def cli(*args, check=False):
        return subprocess.run([sys.executable, str(SCRIPT), *args], capture_output=True, check=check)

    def test_decodes_both_tracks_and_omits_paths(self):
        report = self.cli("check", self.marker, check=True).stdout
        row = json.loads(report)
        self.assertEqual(row["clip"], 1)
        self.assertEqual(row["decode"], "ok")
        self.assertEqual([s["codec_type"] for s in row["streams"]], ["video", "audio"])
        self.assertEqual(len(row["sha256"]), 64)
        self.assertNotIn(b"private", report)

    def test_fixture_refuses_overwrite(self):
        before = self.marker.read_bytes()
        self.assertNotEqual(self.cli("fixture", self.marker).returncode, 0)
        self.assertEqual(before, self.marker.read_bytes())

    def test_corrupt_file_does_not_hide_later_success(self):
        bad = self.folder / "short.mp4"
        bad.write_bytes(self.marker.read_bytes()[:512])
        result = self.cli("check", bad, self.marker)
        self.assertNotEqual(result.returncode, 0)
        rows = [json.loads(s) for s in result.stdout.splitlines()]
        self.assertEqual([(r["clip"], r["decode"]) for r in rows], [(1, "failed"), (2, "ok")])

    def test_damaged_packet_fails_full_decode_with_intact_index(self):
        # Corrupt compressed bytes, not the container headers. A metadata-only
        # validation would still recognize both streams here.
        packets = json.loads(subprocess.check_output([
            "ffprobe", "-v", "error", "-select_streams", "v:0", "-show_packets",
            "-show_entries", "packet=pos,size", "-of", "json", str(self.marker)]))
        first = packets["packets"][0]
        pos, size = int(first["pos"]), int(first["size"])
        damaged = bytearray(self.marker.read_bytes())
        damaged[pos:pos + size] = bytes([255]) * size
        path = self.folder / "bad-packet.mp4"
        path.write_bytes(damaged)
        result = self.cli("check", path)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(json.loads(result.stdout)["reason"], "full decode failed")

    def test_audio_expectation(self):
        silent = self.folder / "video-only.mp4"
        subprocess.run(["ffmpeg", "-v", "error", "-i", str(self.marker), "-c:v", "copy",
                        "-an", str(silent)], check=True)
        self.assertNotEqual(self.cli("check", silent).returncode, 0)
        self.cli("check", "--min-audio-tracks", "0", silent, check=True)
        self.assertNotEqual(self.cli("check", "--min-audio-tracks", "2", self.marker).returncode, 0)

    def test_source_has_visible_and_audible_markers(self):
        # Decode the square's center and a 10 ms audio slice inside and outside
        # the marker at each end. This validates the fixture, not Lith capture.
        from array import array
        for sec, on in [(0.8, False), (1.03, True), (18.8, False), (19.03, True)]:
            cmd = ["ffmpeg", "-v", "error", "-ss", str(sec), "-i", str(self.marker)]
            pixel = subprocess.check_output(cmd + ["-an", "-frames:v", "1", "-vf",
                "crop=4:4:22:22,format=gray", "-f", "rawvideo", "-"])
            self.assertEqual(len(pixel), 16)
            self.assertTrue(min(pixel) > 200 if on else max(pixel) < 30)
            samples = array("h", subprocess.check_output(cmd + ["-vn", "-t", "0.01", "-ac", "1",
                "-ar", "48000", "-f", "s16le", "-"]))
            if sys.byteorder != "little":
                samples.byteswap()
            peak = max(map(abs, samples))
            self.assertTrue(peak > 1000 if on else peak < 100)


if __name__ == "__main__":
    unittest.main()
